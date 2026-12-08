//! The strip beside a file's lines that marks those changed since the last
//! commit. The file as the commit has it is read when the file opens, and
//! again when HEAD moves; which lines differ is worked out on a thread each
//! time the text changes, saved or not.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::Task;
use termroost_core::Machine;
use termroost_core::git::{Committed, LineChange, line_changes};

use super::{DocId, DocKind, EditorMsg};
use crate::app::{App, Message};

/// What a file's text is compared with, and what came of it.
#[derive(Debug, Default)]
pub struct Compared {
    /// The file as the last commit has it; `None` until it is read, and
    /// outside a repository.
    base: Option<Arc<Committed>>,
    /// The lines that differ, in order.
    pub lines: Vec<(usize, LineChange)>,
    /// Being worked out now, on a thread.
    running: bool,
}

impl Compared {
    /// The commit the file is compared with.
    fn commit(&self) -> Option<&str> {
        self.base.as_deref().map(|base| base.commit.as_str())
    }
}

/// The file at `path` on `machine` as the last commit of its repository has it.
fn committed(machine: &Machine, path: &Path) -> Option<Committed> {
    machine.repo_of(path.parent()?)?.committed(path)
}

impl App {
    /// Reads an open file as the last commit has it, on a thread.
    pub(super) fn read_base(&self, id: DocId) -> Task<Message> {
        let Some((_, doc)) = self.doc(id) else { return Task::none() };
        let path = doc.path.clone();
        let machine = self.doc_machine(id);
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(vec![(id, committed(&machine, &path))]);
        });
        Task::perform(async move { rx.recv().await.unwrap_or_default() }, |bases| {
            Message::Editor(EditorMsg::Bases(bases))
        })
    }

    /// Looks at whether HEAD moved under the files open in the built-in
    /// editor (a commit, a checkout), on a thread, and reads those it moved
    /// under again as it has them now.
    pub(super) fn poll_bases(&self) -> Task<Message> {
        let files: Vec<(DocId, Machine, PathBuf, Option<String>)> = self
            .editors
            .iter()
            .map(|(tab, f)| (self.core.tab_machine(*tab), f))
            // A host that isn't connected isn't asked (nor connected to) for this.
            .filter(|(machine, _)| self.machine_up(machine))
            .flat_map(|(machine, f)| f.open.iter().map(move |d| (machine.clone(), d)))
            .filter_map(|(machine, d)| match &d.kind {
                DocKind::Text(t) => Some((d.id, machine, d.path.clone(), t.compared.commit().map(str::to_owned))),
                _ => None,
            })
            .collect();
        if files.is_empty() {
            return Task::none();
        }
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let moved = files.into_iter().filter_map(|(id, machine, path, known)| {
                // Only files under `.git` are read to see where HEAD is.
                let repo = path.parent().and_then(|dir| machine.repo_of(dir));
                let head = repo.as_ref().and_then(|repo| repo.head_id());
                (head != known).then(|| (id, repo.and_then(|repo| repo.committed(&path))))
            });
            let _ = tx.send_blocking(moved.collect::<Vec<_>>());
        });
        Task::perform(async move { rx.recv().await.unwrap_or_default() }, |bases| {
            Message::Editor(EditorMsg::Bases(bases))
        })
    }

    /// A file was read as the last commit has it (`None` outside a
    /// repository): what differs from that is worked out.
    pub(super) fn set_base(&mut self, id: DocId, base: Option<Committed>) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        doc.compared.base = base.map(Arc::new);
        self.compare(id)
    }

    /// Works out which lines of an open file differ from the last commit,
    /// on a thread. While that runs it isn't started again: it is, for the
    /// text as it is then, once it ends.
    pub(super) fn compare(&mut self, id: DocId) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        let Some(base) = doc.compared.base.clone().filter(|base| base.lines.is_some()) else {
            // A new file, or one git doesn't keep: nothing to compare with.
            doc.compared.lines.clear();
            return Task::none();
        };
        if doc.compared.running {
            return Task::none();
        }
        doc.compared.running = true;
        let now: Vec<String> = doc.content.lines().map(|line| line.text.into_owned()).collect();
        let version = doc.version;
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let lines = line_changes(base.lines.as_deref().unwrap_or_default(), &now);
            let _ = tx.send_blocking((base.commit.clone(), lines));
        });
        Task::perform(async move { rx.recv().await.unwrap_or_default() }, move |(commit, lines)| {
            Message::Editor(EditorMsg::Compared(id, version, commit, lines))
        })
    }

    /// The lines of an open file that differ from commit `commit` were
    /// worked out, for its text at `version`.
    pub(super) fn compared(
        &mut self,
        id: DocId,
        version: u64,
        commit: String,
        lines: Vec<(usize, LineChange)>,
    ) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        doc.compared.running = false;
        let current = doc.compared.commit() == Some(commit.as_str());
        if current {
            doc.compared.lines = lines;
        }
        // The text or the commit changed meanwhile.
        if !current || doc.version != version { self.compare(id) } else { Task::none() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_compared_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x\n").unwrap();
        // The folder for temporary files may itself be in a repository.
        if termroost_core::git::Repo::discover(dir.path()).is_none() {
            assert_eq!(committed(&Machine::Local, &file), None);
        }
    }
}
