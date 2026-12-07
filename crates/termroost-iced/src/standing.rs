//! Where the work in each listed session stands: how many changes are not
//! committed in its working tree. For the mark beside a session's branch.
//! They are read in the background at every git poll, a few working trees
//! at a time: the one on screen, those never read, and of the others the
//! one read longest ago. So a project of many working trees starts no more
//! git than one of two, and what shows for a session out of view is a few
//! polls old at most.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use iced::Task;
use termroost_core::Tab;
use termroost_core::git::{Repo, Uncommitted};

use crate::app::{App, Message};

/// Where the work in a working tree stands, as last read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// What is not committed; `None` when git could not tell.
    pub uncommitted: Option<Uncommitted>,
}

/// A working tree's [`Standing`], and when it was read.
struct Kept {
    standing: Standing,
    read: Instant,
}

/// What a round read of a working tree.
#[derive(Clone, Debug)]
pub struct StandingRead {
    worktree: PathBuf,
    uncommitted: Option<Uncommitted>,
}

/// The standings kept, by working tree.
#[derive(Default)]
pub struct Standings {
    known: HashMap<PathBuf, Kept>,
    /// A round is reading.
    reading: bool,
    /// Something changed while a round was reading: another follows it.
    again: bool,
}

impl Standings {
    /// Where the work in a working tree stands, as last read.
    pub fn of(&self, worktree: &Path) -> Option<&Standing> {
        self.known.get(worktree).map(|k| &k.standing)
    }

    /// Forgets the working trees not among `kept`.
    pub fn keep(&mut self, kept: &HashSet<PathBuf>) {
        self.known.retain(|worktree, _| kept.contains(worktree));
    }

    /// Takes in what a round read.
    fn take(&mut self, read: StandingRead, now: Instant) {
        let StandingRead { worktree, uncommitted } = read;
        self.known.insert(worktree, Kept { standing: Standing { uncommitted }, read: now });
    }
}

/// Reads where the work in `repo` stands.
fn read(repo: &Repo) -> StandingRead {
    let failed = |e: String| tracing::debug!(repo = %repo.worktree.display(), error = %e, "reading a standing failed");
    StandingRead { worktree: repo.worktree.clone(), uncommitted: repo.uncommitted().map_err(failed).ok() }
}

/// The count shown for `n` changes: three figures at most.
pub fn count_text(n: usize) -> String {
    if n > 99 { "99+".to_owned() } else { n.to_string() }
}

/// "1 uncommitted change", "3 uncommitted changes".
pub fn uncommitted_label(n: usize) -> String {
    format!("{n} uncommitted change{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// Where the work of a session stands, as last read.
    pub(crate) fn standing_of(&self, tab: &Tab) -> Option<&Standing> {
        self.standings.of(&self.git_of(tab)?.repo.worktree)
    }

    /// The working trees the next round reads (see the module), of those
    /// the sessions list shows.
    fn standing_round(&self) -> Vec<Repo> {
        let s = self.core.state();
        let Some(project) = s.selected_project else { return Vec::new() };
        let on_screen = self.active_repo().map(|r| &r.worktree);
        let mut seen = HashSet::new();
        let listed: Vec<&Repo> = s
            .tabs_of(project)
            .filter_map(|t| self.git_of(t))
            .map(|g| &g.repo)
            .filter(|r| seen.insert(&r.worktree))
            .collect();
        let kept = |r: &Repo| self.standings.known.get(&r.worktree);
        let oldest = listed
            .iter()
            .filter(|r| Some(&r.worktree) != on_screen)
            .filter_map(|r| Some((kept(r)?.read, &r.worktree)))
            .min_by_key(|(read, _)| *read)
            .map(|(_, worktree)| worktree);
        let due = |r: &Repo| Some(&r.worktree) == on_screen || Some(&r.worktree) == oldest || kept(r).is_none();
        listed.into_iter().filter(|r| due(r)).cloned().collect()
    }

    /// Reads a round of standings, unless one is being read still. The
    /// thread starts with the task: one never run reads nothing.
    pub(crate) fn read_standings(&mut self) -> Task<Message> {
        if self.standings.reading {
            return Task::none();
        }
        let round = self.standing_round();
        if round.is_empty() {
            return Task::none();
        }
        self.standings.reading = true;
        let reads = async move {
            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                // Every working tree at once: starting git is most of what each costs.
                let reads: Vec<StandingRead> = std::thread::scope(|s| {
                    let threads: Vec<_> = round.iter().map(|repo| s.spawn(move || read(repo))).collect();
                    threads.into_iter().filter_map(|t| t.join().ok()).collect()
                });
                let _ = tx.send_blocking(reads);
            });
            rx.recv().await.unwrap_or_default()
        };
        Task::perform(reads, Message::Standings)
    }

    /// Reads them again now that something changed them (a commit, a
    /// stash): at once, or after the round being read, which may have
    /// looked before the change.
    pub(crate) fn reread_standings(&mut self) -> Task<Message> {
        self.standings.again = self.standings.reading;
        self.read_standings()
    }

    /// Keeps what a round read.
    pub(crate) fn standings_read(&mut self, reads: Vec<StandingRead>) -> Task<Message> {
        let now = Instant::now();
        for read in reads {
            self.standings.take(read, now);
        }
        self.standings.reading = false;
        if std::mem::take(&mut self.standings.again) { self.read_standings() } else { Task::none() }
    }
}
