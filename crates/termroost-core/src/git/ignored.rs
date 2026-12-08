//! Changes the user ignored: a file's change not staged, such as a setting
//! pointed at a local server, that is never meant to be committed. While it
//! is exactly the change ignored it is kept apart from the unstaged changes
//! (so staging all of them leaves it), by its fingerprint: the blobs on both
//! sides. Changing the file again, or what it is compared with (staging some
//! of it, a pull), makes another change, which is not ignored, and is marked
//! as having been until it is ignored again or forgotten.
//!
//! What is ignored is kept per working tree, in its git directory, as JSON
//! (path to fingerprint): git leaves files it doesn't know there alone, and
//! a linked worktree's goes with it when it is removed.

use std::collections::{BTreeMap, HashSet};
use std::io::ErrorKind;
use std::path::PathBuf;

use super::diff::{FileDiff, FileStatus, WorkingChanges};
use super::{Repo, StatusEntry};
use crate::remote::wire::GitOp;

/// The file in a working tree's git directory.
const FILE: &str = "terminalrooster-ignored.json";

/// The fingerprint of each ignored change, by path.
pub(super) type Ignored = BTreeMap<String, String>;

impl Repo {
    /// Ignores the change of `file`, a file of the unstaged changes, as
    /// `file` has it: what the user saw, even if it changed since.
    pub fn ignore_change(&self, file: &FileDiff) -> Result<(), String> {
        if let Some(out) = self.on_host(GitOp::IgnoreChange(Box::new(file.clone())), Err) {
            return out;
        }
        let fingerprint = match file.status {
            FileStatus::Conflicted | FileStatus::Untracked => None,
            _ => file.fingerprint(),
        };
        let fingerprint = fingerprint.ok_or_else(|| format!("The change to {} can't be ignored.", file.path))?;
        let mut ignored = self.ignored()?;
        ignored.insert(file.path.clone(), fingerprint);
        self.save_ignored(&ignored)
    }

    /// Stops ignoring these files' changes, or marking them as ignored before.
    pub fn stop_ignoring<'a>(&self, paths: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
        if self.machine.is_remote() {
            let paths = paths.into_iter().map(str::to_owned).collect();
            return self.on_host(GitOp::StopIgnoring(paths), Err).expect("remote");
        }
        let mut ignored = self.ignored()?;
        let before = ignored.len();
        for path in paths {
            ignored.remove(path);
        }
        if ignored.len() == before {
            return Ok(());
        }
        self.save_ignored(&ignored)
    }

    fn ignored_file(&self) -> PathBuf {
        self.git_dir.join(FILE)
    }

    /// What is ignored in this working tree.
    pub(super) fn ignored(&self) -> Result<Ignored, String> {
        let path = self.ignored_file();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("Could not read the ignored changes in {}: {e}", path.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Ignored::new()),
            Err(e) => Err(format!("Could not read the ignored changes in {}: {e}", path.display())),
        }
    }

    /// The paths of git's status `entries` that are a change ignored,
    /// exactly as it is, and nothing else: with something staged too, the
    /// file still has a change to commit. A list that can't be read ignores
    /// nothing here; the changes themselves say what is wrong with it.
    pub(super) fn ignored_among(&self, entries: &[StatusEntry<'_>]) -> HashSet<String> {
        let Ok(ignored) = self.ignored() else { return HashSet::new() };
        let listed = |e: &&StatusEntry<'_>| e.staged == ' ' && e.unstaged != ' ' && ignored.contains_key(e.path);
        let paths: Vec<&str> = entries.iter().filter(listed).map(|e| e.path).collect();
        if paths.is_empty() {
            return HashSet::new();
        }
        let files = self.unstaged_of(&paths).unwrap_or_default();
        files.into_iter().filter(|f| holds(&ignored, f)).map(|f| f.path).collect()
    }

    fn save_ignored(&self, ignored: &Ignored) -> Result<(), String> {
        let path = self.ignored_file();
        let failed = |e: std::io::Error| format!("Could not save the ignored changes in {}: {e}", path.display());
        if ignored.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(failed(e)),
                _ => Ok(()),
            };
        }
        let json = serde_json::to_vec_pretty(ignored).map_err(|e| e.to_string())?;
        // Written whole beside it, then put in its place: a crash leaves the
        // old list or the new one, never half of one.
        let fresh = self.git_dir.join(format!("{FILE}.new"));
        std::fs::write(&fresh, json).and_then(|()| std::fs::rename(&fresh, &path)).map_err(failed)
    }
}

/// Whether `file`, a change not staged, is ignored exactly as it is.
fn holds(ignored: &Ignored, file: &FileDiff) -> bool {
    file.status != FileStatus::Conflicted && file.fingerprint().is_some_and(|p| ignored.get(&file.path) == Some(&p))
}

/// Moves the unstaged changes that are ignored, exactly as they are, into
/// `changes.ignored`, and marks the other staged or unstaged files that
/// were ignored.
pub(super) fn set_aside(changes: &mut WorkingChanges, ignored: &Ignored) {
    if ignored.is_empty() {
        return;
    }
    let (aside, kept) = std::mem::take(&mut changes.unstaged).into_iter().partition(|f| holds(ignored, f));
    changes.unstaged = kept;
    changes.ignored = aside;
    let still = |path: &String| changes.ignored.iter().any(|f| &f.path == path);
    let was = changes.staged.iter().chain(&changes.unstaged).map(|f| &f.path);
    changes.was_ignored = was.filter(|p| ignored.contains_key(*p) && !still(p)).cloned().collect();
}

#[cfg(test)]
mod tests {
    use super::super::diff::tests::{repo, run, write};
    use super::*;

    fn paths(files: &[FileDiff]) -> Vec<&str> {
        files.iter().map(|f| f.path.as_str()).collect()
    }

    #[test]
    fn ignored_changes_stay_apart_until_they_change_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        write(&repo, "app.cfg", "url = prod\nretries = 3\n");
        write(&repo, "main.rs", "fn main() {}\n");
        repo.stage_paths(["app.cfg", "main.rs"]).unwrap();
        repo.commit("first", false).unwrap();
        write(&repo, "app.cfg", "url = local\nretries = 3\n");
        write(&repo, "main.rs", "fn main() { run() }\n");

        let changes = repo.working_changes().unwrap();
        let cfg = changes.unstaged.iter().find(|f| f.path == "app.cfg").unwrap();
        repo.ignore_change(cfg).unwrap();
        let changes = repo.working_changes().unwrap();
        assert_eq!(paths(&changes.unstaged), vec!["main.rs"]);
        assert_eq!(paths(&changes.ignored), vec!["app.cfg"]);
        assert!(changes.was_ignored.is_empty());

        // Changed again: no longer ignored, and marked.
        write(&repo, "app.cfg", "url = local\nretries = 9\n");
        let changes = repo.working_changes().unwrap();
        assert_eq!(paths(&changes.unstaged), vec!["app.cfg", "main.rs"]);
        assert!(changes.ignored.is_empty());
        assert_eq!(changes.was_ignored.iter().collect::<Vec<_>>(), vec!["app.cfg"]);

        // Back as it was ignored: ignored again.
        write(&repo, "app.cfg", "url = local\nretries = 3\n");
        assert_eq!(paths(&repo.working_changes().unwrap().ignored), vec!["app.cfg"]);

        // Staged (from a terminal): marked among the staged changes.
        repo.stage_paths(["app.cfg"]).unwrap();
        let changes = repo.working_changes().unwrap();
        assert_eq!(paths(&changes.staged), vec!["app.cfg"]);
        assert!(changes.ignored.is_empty());
        assert!(changes.was_ignored.contains("app.cfg"));
        repo.unstage_paths(["app.cfg"]).unwrap();

        // What is ignored holds while other files are committed.
        repo.stage_paths(["main.rs"]).unwrap();
        repo.commit("second", false).unwrap();
        assert_eq!(paths(&repo.working_changes().unwrap().ignored), vec!["app.cfg"]);

        // Forgotten, it is an unstaged change like any other.
        repo.stop_ignoring(["app.cfg"]).unwrap();
        let changes = repo.working_changes().unwrap();
        assert_eq!(paths(&changes.unstaged), vec!["app.cfg"]);
        assert!(changes.was_ignored.is_empty());
        assert!(!repo.ignored_file().exists(), "an empty list leaves no file");
    }

    #[test]
    fn a_change_ignored_as_it_was_shown_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        write(&repo, "app.cfg", "url = prod\n");
        repo.stage_paths(["app.cfg"]).unwrap();
        repo.commit("first", false).unwrap();
        write(&repo, "app.cfg", "url = local\n");
        let shown = repo.working_changes().unwrap().unstaged[0].clone();
        // It changed after it was read, before it was ignored.
        write(&repo, "app.cfg", "url = local2\n");
        repo.ignore_change(&shown).unwrap();
        let changes = repo.working_changes().unwrap();
        assert_eq!(paths(&changes.unstaged), vec!["app.cfg"]);
        assert!(changes.was_ignored.contains("app.cfg"));

        // Ignored, then staged and changed further: another change.
        write(&repo, "app.cfg", "url = local\nnew = 1\n");
        let file = repo.working_changes().unwrap().unstaged[0].clone();
        repo.ignore_change(&file).unwrap();
        assert_eq!(paths(&repo.working_changes().unwrap().ignored), vec!["app.cfg"]);
        run(&repo, &["add", "app.cfg"]);
        write(&repo, "app.cfg", "url = local\nnew = 1\nlocal = 1\n");
        let changes = repo.working_changes().unwrap();
        assert!(changes.ignored.is_empty());
        assert!(changes.was_ignored.contains("app.cfg"));
    }

    #[test]
    fn ignored_changes_are_counted_apart_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let counts = |repo: &Repo| {
            let n = repo.changed().unwrap().count();
            (n.changes, n.ignored, n.waiting())
        };
        write(&repo, "app.cfg", "url = prod\n");
        write(&repo, "main.rs", "fn main() {}\n");
        repo.stage_paths(["app.cfg", "main.rs"]).unwrap();
        repo.commit("first", false).unwrap();
        assert_eq!(counts(&repo), (0, 0, 0));

        write(&repo, "app.cfg", "url = local\n");
        write(&repo, "main.rs", "fn main() { run() }\n");
        write(&repo, "new folder/notes.txt", "a note\n");
        assert_eq!(counts(&repo), (3, 0, 3));
        assert_eq!(repo.changes(&repo.worktree), Ok(3), "counted as the other count does");

        let ignore = |repo: &Repo| {
            let changes = repo.working_changes().unwrap();
            let cfg = changes.unstaged.iter().chain(&changes.ignored).find(|f| f.path == "app.cfg").unwrap();
            repo.ignore_change(cfg).unwrap();
        };
        ignore(&repo);
        assert_eq!(counts(&repo), (3, 1, 2));

        // Changed again: another change, which waits like the rest.
        write(&repo, "app.cfg", "url = local2\n");
        assert_eq!(counts(&repo), (3, 0, 3));

        // Some of the file staged, the rest ignored: it has a change to commit.
        run(&repo, &["add", "app.cfg"]);
        write(&repo, "app.cfg", "url = local2\nlocal = 1\n");
        ignore(&repo);
        assert_eq!(paths(&repo.working_changes().unwrap().ignored), vec!["app.cfg"]);
        assert_eq!(counts(&repo), (3, 0, 3));

        // Everything else committed: only the ignored change is left.
        repo.stage_paths(["main.rs", "new folder/notes.txt"]).unwrap();
        repo.commit("second", false).unwrap();
        ignore(&repo);
        assert_eq!(counts(&repo), (1, 1, 0));
    }

    #[test]
    fn untracked_files_and_conflicts_are_not_ignored() {
        let file = FileDiff {
            path: "new.txt".into(),
            old_path: None,
            status: FileStatus::Untracked,
            binary: false,
            large: false,
            mode: None,
            blobs: Some(("0000000".into(), "1111111".into())),
            hunks: Vec::new(),
            lossy: false,
        };
        let repo = Repo {
            machine: Default::default(),
            worktree: "/w".into(),
            git_dir: "/nowhere".into(),
            common_dir: "/nowhere".into(),
        };
        assert!(repo.ignore_change(&file).is_err());
        let file = FileDiff { status: FileStatus::Conflicted, ..file };
        assert!(repo.ignore_change(&file).is_err());
    }
}
