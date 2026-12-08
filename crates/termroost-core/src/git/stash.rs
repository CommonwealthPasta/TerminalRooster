//! Setting the uncommitted changes aside in git's stash, and bringing them
//! back. The stash belongs to the repository: every working tree of it
//! shares one.

use super::checkout::is_commit_id;
use serde::{Deserialize, Serialize};

use super::{Repo, git, git_in_english};
use crate::remote::wire::GitOp;

/// Changes set aside in the stash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stash {
    /// The id of the commit git keeps them in.
    pub id: String,
    /// Where it is in the stash, the newest first: `stash@{0}`.
    pub index: usize,
    /// The message it was given; `None` for git's own ("WIP on main: …").
    pub message: Option<String>,
    /// The branch it was made on; `None` on a detached HEAD.
    pub branch: Option<String>,
    /// When it was made, in seconds since the epoch.
    pub time: i64,
}

/// How a stash came back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unstashed {
    /// What happened, in a sentence.
    pub said: String,
    /// What was staged in it came back unstaged: it no longer applied to
    /// the index.
    pub unstaged: bool,
}

impl Repo {
    /// What is in the stash, the newest first.
    pub fn stashes(&self) -> Result<Vec<Stash>, String> {
        if let Some(out) = self.on_host(GitOp::Stashes, Err) {
            return out;
        }
        // A repository that never stashed has no stash ref: nothing in it.
        if git(&self.worktree, &["rev-parse", "-q", "--verify", "refs/stash"]).is_err() {
            return Ok(Vec::new());
        }
        let out = git(&self.worktree, &["stash", "list", "--format=%H%x1f%gs%x1f%ct"])?;
        Ok(parse_stashes(&out))
    }

    /// Sets every uncommitted change aside in the stash, new files too
    /// (but ignored ones), leaving the working tree as the last commit left
    /// it. Returns what happened, in a sentence.
    pub fn stash(&self) -> Result<String, String> {
        if let Some(out) = self.on_host(GitOp::Stash, Err) {
            return out;
        }
        let top = || git(&self.worktree, &["rev-parse", "-q", "--verify", "refs/stash"]).ok();
        let before = top();
        git(&self.worktree, &["stash", "push", "--include-untracked"])?;
        // git says so, and succeeds, when there is nothing to stash.
        if top() == before {
            return Err("There are no changes to stash.".into());
        }
        Ok("Stashed the uncommitted changes.".into())
    }

    /// Brings the changes of stash `id` back into the working tree, staged
    /// again where they were (when they still can be), and takes them out
    /// of the stash unless `keep`. When they conflict with the changes
    /// here, the conflicts are left to resolve and the stash is kept.
    pub fn unstash(&self, id: &str, keep: bool) -> Result<Unstashed, String> {
        if let Some(out) = self.on_host(GitOp::Unstash { id: id.to_owned(), keep }, Err) {
            return out;
        }
        // Applied by its id: where it is in the stash moves as stashes are
        // made and taken out, by any working tree. Then dropped by id.
        if !self.stashes()?.iter().any(|s| s.id == id) {
            return Err(GONE.into());
        }
        let conflicted = || git(&self.worktree, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
        let before = conflicted();
        let mut unstaged = false;
        let result = match git_in_english(&self.worktree, &["stash", "apply", "--index", id]) {
            // What was staged no longer applies to the index: the changes
            // still can, unstaged. git changed nothing yet.
            Err(e) if e.contains("Try without --index") => {
                unstaged = true;
                git(&self.worktree, &["stash", "apply", id])
            }
            result => result,
        };
        if let Err(e) = result {
            if before.trim().is_empty() && !conflicted().trim().is_empty() {
                return Err("The stash conflicts with the changes here: resolve the conflicts under Uncommitted \
                            changes. The stash was kept."
                    .into());
            }
            return Err(e);
        }
        if !keep {
            self.drop_stash(id).map_err(|e| format!("Applied the stash, but it is still in the stash: {e}"))?;
        }
        let done = if keep { "Applied the stash; it is kept too" } else { "Popped the stash" };
        let said = if unstaged {
            format!("{done}. What was staged in it no longer stages here, so it came back unstaged.")
        } else {
            format!("{done}.")
        };
        Ok(Unstashed { said, unstaged })
    }

    /// Deletes stash `id`, and the changes in it.
    pub fn drop_stash(&self, id: &str) -> Result<(), String> {
        if let Some(out) = self.on_host(GitOp::DropStash(id.to_owned()), Err) {
            return out;
        }
        // git drops a stash by where it is only, which moves as stashes are
        // made and taken out: found right before, and should another be
        // dropped (one made in between), that one is put back.
        for _ in 0..DROP_TRIES {
            let entry = self.stash_ref(id)?;
            let said = git(&self.worktree, &["stash", "drop", &entry])?;
            match dropped(&said) {
                Some(other) if other != id => self.restore_stash(other)?,
                _ => return Ok(()),
            }
        }
        Err("The stash kept changing, so it was not deleted: try again.".into())
    }

    /// `stash@{n}` for stash `id`, where it is now: git only takes those
    /// for dropping, and they move as the stash changes.
    fn stash_ref(&self, id: &str) -> Result<String, String> {
        let index = self.stashes()?.into_iter().find(|s| s.id == id).map(|s| s.index);
        index.map(|n| format!("stash@{{{n}}}")).ok_or_else(|| GONE.into())
    }

    /// Puts stash `id`, dropped, back in the stash (on top), with the
    /// message it had.
    fn restore_stash(&self, id: &str) -> Result<(), String> {
        // A stash's commit has its message.
        let message = git(&self.worktree, &["log", "-1", "--format=%s", id])?;
        git(&self.worktree, &["stash", "store", "-m", message.trim(), id]).map(drop)
    }
}

/// What a stash taken out by someone else is.
const GONE: &str = "That stash is gone.";

/// How many times a stash is dropped, as the stash changes meanwhile.
const DROP_TRIES: usize = 3;

/// The id of the stash git says it dropped: "Dropped stash@{1} (<id>)".
fn dropped(said: &str) -> Option<&str> {
    said.split(|c: char| c == '(' || c == ')' || c.is_whitespace()).find(|w| is_commit_id(w))
}

/// Parses `git stash list --format=%H%x1f%gs%x1f%ct` output.
fn parse_stashes(out: &str) -> Vec<Stash> {
    out.lines()
        .filter_map(|line| {
            let mut f = line.trim_end_matches('\r').split('\u{1f}');
            let id = f.next().filter(|id| !id.is_empty())?.to_owned();
            let subject = f.next()?;
            let time = f.next()?.trim().parse().unwrap_or(0);
            // "WIP on main: 1a2b3c4 Last commit's subject", or "On main: the
            // message given"; branch names have no colons.
            let (branch, message) =
                if let Some((branch, _)) = subject.strip_prefix("WIP on ").and_then(|s| s.split_once(": ")) {
                    (Some(branch), None)
                } else if let Some((branch, message)) = subject.strip_prefix("On ").and_then(|s| s.split_once(": ")) {
                    (Some(branch), Some(message.to_owned()))
                } else {
                    (None, Some(subject.to_owned()))
                };
            let branch = branch.filter(|b| *b != "(no branch)").map(str::to_owned);
            Some(Stash { id, index: 0, message, branch, time })
        })
        .enumerate()
        .map(|(index, s)| Stash { index, ..s })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::diff::tests::{repo, run, write};
    use super::*;

    #[test]
    fn parses_the_stash() {
        let out = "aaaa\u{1f}WIP on main: 1a2b3c4 Fix: a thing\u{1f}1700000000\n\
                   bbbb\u{1f}On fix/x: before: the rebase\u{1f}1690000000\n\
                   cccc\u{1f}WIP on (no branch): 1a2b3c4 x\u{1f}1680000000\n\
                   dddd\u{1f}autostash\u{1f}1670000000\n";
        let stashes = parse_stashes(out);
        let brief: Vec<_> =
            stashes.iter().map(|s| (s.index, s.branch.as_deref(), s.message.as_deref(), s.time)).collect();
        assert_eq!(
            brief,
            [
                (0, Some("main"), None, 1_700_000_000),
                (1, Some("fix/x"), Some("before: the rebase"), 1_690_000_000),
                (2, None, None, 1_680_000_000),
                (3, None, Some("autostash"), 1_670_000_000),
            ]
        );
        assert_eq!(stashes[1].id, "bbbb");
        assert!(parse_stashes("").is_empty());
    }

    /// Stashing and popping, applying and dropping, with git installed.
    #[test]
    fn stashes_changes_and_brings_them_back_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let read = |path: &str| std::fs::read_to_string(repo.worktree.join(path)).ok();
        let status = || run(&repo, &["status", "--porcelain"]);
        write(&repo, "a.txt", "one\n");
        write(&repo, "b.txt", "two\n");
        run(&repo, &["add", "-A"]);
        run(&repo, &["commit", "-q", "-m", "first"]);
        assert_eq!(repo.stashes().unwrap(), Vec::new());
        assert!(repo.stash().is_err(), "nothing to stash");

        // A staged change, one that is not, and a new file.
        write(&repo, "a.txt", "one, staged\n");
        run(&repo, &["add", "a.txt"]);
        write(&repo, "b.txt", "two, not staged\n");
        write(&repo, "new.txt", "new\n");
        let changed = status();
        assert_eq!(repo.stash().unwrap(), "Stashed the uncommitted changes.");
        assert_eq!(status(), "");
        let stashes = repo.stashes().unwrap();
        assert_eq!(stashes.len(), 1);
        assert_eq!(
            (stashes[0].index, stashes[0].branch.as_deref(), stashes[0].message.as_deref()),
            (0, Some("main"), None)
        );

        // Back as they were, staged or not; and out of the stash.
        let stamp = repo.ref_stamp();
        let popped = Unstashed { said: "Popped the stash.".into(), unstaged: false };
        assert_eq!(repo.unstash(&stashes[0].id, false).unwrap(), popped);
        assert_eq!(status(), changed);
        assert_eq!(read("new.txt").as_deref(), Some("new\n"));
        assert_eq!(repo.stashes().unwrap(), Vec::new());
        assert_ne!(repo.ref_stamp(), stamp);
        assert!(repo.unstash(&stashes[0].id, false).is_err(), "gone");

        // Applied, it stays; an older one is dropped by its id.
        repo.stash().unwrap();
        write(&repo, "b.txt", "two, again\n");
        repo.stash().unwrap();
        let stashes = repo.stashes().unwrap();
        assert_eq!(stashes.len(), 2);
        let (newer, older) = (&stashes[0], &stashes[1]);
        assert_eq!(repo.unstash(&newer.id, true).unwrap().said, "Applied the stash; it is kept too.");
        assert_eq!(read("b.txt").as_deref(), Some("two, again\n"));
        assert_eq!(repo.stashes().unwrap().len(), 2);
        run(&repo, &["checkout", "--", "b.txt"]);
        // Dropping one but the newest moves no ref, only the stash's log.
        let stamp = repo.ref_stamp();
        repo.drop_stash(&older.id).unwrap();
        assert_ne!(repo.ref_stamp(), stamp);
        let left: Vec<String> = repo.stashes().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(left, [newer.id.as_str()]);

        // The stash is not a branch: the log of every branch leaves it out.
        let all = repo.log(true, 50).unwrap();
        assert_eq!(all.len(), 1);

        // Changed since in a way that conflicts: resolved here, and kept.
        write(&repo, "b.txt", "two, committed\n");
        run(&repo, &["commit", "-q", "-am", "second"]);
        let err = repo.unstash(&newer.id, false).unwrap_err();
        assert!(err.contains("conflicts"), "{err}");
        assert!(run(&repo, &["diff", "--name-only", "--diff-filter=U"]).contains("b.txt"));
        assert_eq!(repo.stashes().unwrap().len(), 1);
    }

    #[test]
    fn reads_which_stash_git_dropped() {
        let id = "a307be49dc9f4d81625e8d16820bd220b234731d";
        assert_eq!(dropped(&format!("Dropped stash@{{1}} ({id})\n")), Some(id));
        assert_eq!(dropped(&format!("Verworfen stash@{{1}} ({id})")), Some(id), "in another language");
        assert_eq!(dropped("Dropped stash@{1}"), None);
    }

    /// Popping one under the newest, and putting a dropped one back, with
    /// git installed.
    #[test]
    fn pops_and_puts_back_stashes_by_id_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let read = |path: &str| std::fs::read_to_string(repo.worktree.join(path)).ok();
        write(&repo, "a.txt", "one\n");
        run(&repo, &["add", "-A"]);
        run(&repo, &["commit", "-q", "-m", "first"]);
        write(&repo, "older.txt", "older\n");
        repo.stash().unwrap();
        write(&repo, "newer.txt", "newer\n");
        repo.stash().unwrap();
        let ids: Vec<String> = repo.stashes().unwrap().into_iter().map(|s| s.id).collect();
        let (newer, older) = (&ids[0], &ids[1]);

        assert_eq!(repo.unstash(older, false).unwrap().said, "Popped the stash.");
        assert_eq!((read("older.txt").as_deref(), read("newer.txt")), (Some("older\n"), None));
        let left: Vec<String> = repo.stashes().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(left, [newer.as_str()]);

        // Dropped by someone else, then put back as it was.
        let message = repo.stashes().unwrap()[0].clone();
        run(&repo, &["stash", "drop", "-q"]);
        assert_eq!(repo.stashes().unwrap(), Vec::new());
        repo.restore_stash(newer).unwrap();
        assert_eq!(repo.stashes().unwrap(), [message]);
    }

    /// Ten lines, but those given.
    fn lines(changed: &[(usize, &str)]) -> String {
        (1..=10)
            .map(|i| changed.iter().find(|(n, _)| *n == i).map_or_else(|| format!("{i}\n"), |(_, t)| format!("{t}\n")))
            .collect()
    }

    /// A staged change that no longer applies to the index comes back
    /// unstaged, with git installed.
    #[test]
    fn brings_back_unstaged_what_no_longer_stages_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        write(&repo, "a.txt", &lines(&[]));
        run(&repo, &["add", "-A"]);
        run(&repo, &["commit", "-q", "-m", "first"]);
        write(&repo, "a.txt", &lines(&[(5, "five")]));
        run(&repo, &["add", "a.txt"]);
        repo.stash().unwrap();
        // A line in its context changes: the patch of what was staged no
        // longer applies, but the change still merges.
        write(&repo, "a.txt", &lines(&[(3, "three")]));
        run(&repo, &["commit", "-q", "-am", "second"]);

        let id = repo.stashes().unwrap()[0].id.clone();
        let done = repo.unstash(&id, false).unwrap();
        assert!(done.unstaged);
        assert_eq!(
            done.said,
            "Popped the stash. What was staged in it no longer stages here, so it came back unstaged."
        );
        let read = std::fs::read_to_string(repo.worktree.join("a.txt")).unwrap();
        assert_eq!(read, lines(&[(3, "three"), (5, "five")]));
        assert_eq!(run(&repo, &["status", "--porcelain"]), " M a.txt\n", "unstaged");
        assert_eq!(repo.stashes().unwrap(), Vec::new());
    }
}
