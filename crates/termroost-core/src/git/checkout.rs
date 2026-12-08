//! Moving a working tree to another commit or branch, finding where a
//! detached HEAD stands against the branch it was checked out from, and
//! reverting commits.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Commit, Head, Repo, command, git, joined, let_ask, outcome, spawn_error};
use crate::remote::wire::GitOp;

/// How many entries of HEAD's reflog are searched for the branch it left.
const REFLOG_DEPTH: &str = "--max-count=500";

/// How many branches the reflog names are looked up, at most, before giving up.
const BRANCHES_TRIED: usize = 5;

/// Where a detached HEAD stands against the branch it was checked out from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detached {
    /// The branch the working tree was on before HEAD was detached, when
    /// that is known and the branch is still there.
    pub branch: Option<String>,
    /// Commits on the branch after HEAD: newer ones, not checked out.
    pub behind: usize,
    /// Commits at HEAD that are not on the branch: made since it was
    /// checked out, or on another line of history.
    pub ahead: usize,
    /// The newest commits `behind` counts, as many as asked for, newest
    /// first. HEAD's log leaves them out.
    pub later: Vec<Commit>,
    /// Commits at HEAD that no branch, tag or other ref has: checking out
    /// anything else leaves them to git's reflog only.
    pub orphaned: usize,
    /// A rebase (of `branch`) is under way: git checks nothing else out
    /// until it is done.
    pub rebasing: bool,
}

impl Repo {
    /// Checks out commit `id`, leaving HEAD detached at it. Uncommitted
    /// changes come along, unless git would have to overwrite them; then
    /// nothing changes. From a detached HEAD with commits no ref has,
    /// nothing changes either unless `leave_behind`. Returns what
    /// happened, in a sentence.
    pub fn check_out_commit(&self, id: &str, leave_behind: bool) -> Result<String, String> {
        if let Some(out) = self.on_host(GitOp::CheckOutCommit { id: id.to_owned(), leave_behind }, Err) {
            return out;
        }
        self.may_leave(leave_behind, short(id))?;
        git(&self.worktree, &["switch", "--detach", id])?;
        Ok(format!("Checked out {}.", short(id)))
    }

    /// Checks out `branch`, as [`Repo::check_out_commit`] does a commit.
    pub fn check_out_branch(&self, branch: &str, leave_behind: bool) -> Result<String, String> {
        if let Some(out) = self.on_host(GitOp::CheckOutBranch { branch: branch.to_owned(), leave_behind }, Err) {
            return out;
        }
        self.may_leave(leave_behind, branch)?;
        git(&self.worktree, &["switch", branch])?;
        Ok(format!("Switched to {branch}."))
    }

    /// Whether checking out `target` may go ahead: it would leave no commit
    /// behind, or that was agreed to.
    fn may_leave(&self, leave_behind: bool, target: &str) -> Result<(), String> {
        match if leave_behind { 0 } else { self.orphaned()? } {
            0 => Ok(()),
            1 => Err(format!("The commit at HEAD is on no branch: checking out {target} would leave it behind.")),
            n => Err(format!("{n} commits at HEAD are on no branch: checking out {target} would leave them behind.")),
        }
    }

    /// How many commits at a detached HEAD no ref has (none on a branch):
    /// git warns of leaving them behind, and only its reflog keeps them.
    fn orphaned(&self) -> Result<usize, String> {
        if !matches!(self.head(), Some(Head::Detached(_))) {
            return Ok(0);
        }
        // Every ref but HEAD.
        let count = git(&self.worktree, &["rev-list", "--count", "HEAD", "--not", "--glob=*"])?;
        Ok(count.trim().parse().unwrap_or(0))
    }

    /// Commits the opposite of commit `id` (of HEAD's history) on top of
    /// HEAD, with git's message; a merge is undone against its first parent,
    /// the branch it was merged into. Not while a merge, revert, cherry-pick or rebase is
    /// under way here, nor with changes staged. When that conflicts with
    /// changes made since, or the commit fails (as when it can't be
    /// signed), nothing is left changed. Returns what happened, in a
    /// sentence.
    pub fn revert(&self, id: &str) -> Result<String, String> {
        if let Some(out) = self.on_host(GitOp::Revert(id.to_owned()), Err) {
            return out;
        }
        // Its conflicts would be taken for this one's, and aborted.
        if let Some(what) = self.in_progress() {
            return Err(format!("Can't revert during {what}: finish or abort it first."));
        }
        // git refuses too; and what is staged after it fails is its own.
        if self.anything_staged()? {
            return Err("Can't revert with changes staged: commit or unstage them first.".into());
        }
        // Such as one of another branch, in the log of every branch.
        if !self.is_ancestor(id)? {
            return Err(format!("{} is not in the history of HEAD: there is nothing of it to revert.", short(id)));
        }
        let message_file = self.git_dir.join("MERGE_MSG");
        let had_message = message_file.exists();
        let merge = git(&self.worktree, &["rev-parse", "-q", "--verify", &format!("{id}^2")]).is_ok();
        let mut args = vec!["revert", "--no-edit"];
        if merge {
            args.extend(["-m", "1"]);
        }
        args.push(id);
        // Signing the commit may need a key's passphrase. (In English, as
        // what it says is read.)
        let out = let_ask(command(&self.worktree, &args)).env("LC_ALL", "C").output().map_err(spawn_error)?;
        if let Err(e) = outcome(&args, out.status, &out.stdout, &out.stderr, false) {
            // Stopped at conflicts, for them to be resolved: back out. (No
            // revert was under way before, so this one is.)
            if git(&self.worktree, &["rev-parse", "-q", "--verify", "REVERT_HEAD"]).is_ok() {
                git(&self.worktree, &["revert", "--abort"])?;
                return Err(format!(
                    "Reverting {} conflicts with changes made after it, so nothing was changed.",
                    short(id)
                ));
            }
            // Undone already: git says so on its output, and fails.
            if out.status.code() == Some(1) && String::from_utf8_lossy(&out.stdout).contains("nothing to commit") {
                if !had_message {
                    let _ = std::fs::remove_file(&message_file);
                }
                return Err(format!("Reverting {} changes nothing: its changes are undone already.", short(id)));
            }
            // The commit failed: what it undoes is staged, with its message.
            if self.anything_staged()? {
                git(&self.worktree, &["reset", "--merge"])?;
                if !had_message {
                    let _ = std::fs::remove_file(&message_file);
                }
                return Err(format!("Committing the revert failed, so nothing was changed: {e}"));
            }
            return Err(e);
        }
        let made = git(&self.worktree, &["log", "-1", "--format=%h"]).unwrap_or_default();
        Ok(format!("Reverted {} in a new commit, {}.", short(id), made.trim()))
    }

    /// Whether the index differs from HEAD.
    fn anything_staged(&self) -> Result<bool, String> {
        self.yes_or_no(&["diff", "--cached", "--quiet"]).map(|same| !same)
    }

    /// Whether commit `id` is in HEAD's history (or HEAD itself).
    fn is_ancestor(&self, id: &str) -> Result<bool, String> {
        self.yes_or_no(&["merge-base", "--is-ancestor", id, "HEAD"])
    }

    /// git's answer to a question it answers by succeeding (yes) or
    /// failing with 1 (no); any other failure is an error.
    fn yes_or_no(&self, args: &[&str]) -> Result<bool, String> {
        let out = command(&self.worktree, args).output().map_err(spawn_error)?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => outcome(args, out.status, &out.stdout, &out.stderr, false).map(|_| false),
        }
    }

    /// The operation under way in this working tree, stopped for conflicts
    /// or between its steps, if any: "a merge", "a rebase"…
    fn in_progress(&self) -> Option<&'static str> {
        let has = |name: &str| self.git_dir.join(name).exists();
        if has("rebase-merge") || has("rebase-apply") {
            Some("a rebase")
        } else if has("MERGE_HEAD") {
            Some("a merge")
        } else if has("REVERT_HEAD") {
            Some("a revert")
        } else if has("CHERRY_PICK_HEAD") {
            Some("a cherry-pick")
        } else if has("sequencer") {
            // Between the commits of a series of them.
            Some("a revert or cherry-pick")
        } else {
            None
        }
    }

    /// The branch the working tree was on before HEAD was detached: the one
    /// being rebased, else the latest checkout in HEAD's reflog that moved
    /// away from a branch that is still there. `None` on a branch, or when
    /// that is not known.
    pub fn detached_from(&self) -> Option<String> {
        if let Some(out) = self.on_host(GitOp::DetachedFrom, |_| None) {
            return out;
        }
        if !matches!(self.head()?, Head::Detached(_)) {
            return None;
        }
        for dir in ["rebase-merge", "rebase-apply"] {
            if let Ok(name) = std::fs::read_to_string(self.git_dir.join(dir).join("head-name"))
                && let Some(branch) = name.trim().strip_prefix("refs/heads/")
            {
                return Some(branch.to_owned());
            }
        }
        let reflog = git(&self.worktree, &["reflog", "show", "--format=%gs", REFLOG_DEPTH, "HEAD"]).ok()?;
        left_branches(&reflog)
            // Moving on from a detached HEAD names a commit: not a branch.
            .filter(|from| !is_commit_id(from))
            .take(BRANCHES_TRIED)
            .find(|from| {
                git(&self.worktree, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{from}")]).is_ok()
            })
            .map(str::to_owned)
    }

    /// Where HEAD stands against `left`, the branch it was checked out from
    /// (as [`Repo::detached_from`] finds it, for the caller to pass on to
    /// [`Repo::tracking`] too), with the newest `limit` commits after it.
    /// `None` on a branch.
    pub fn detached(&self, left: Option<&str>, limit: usize) -> Result<Option<Detached>, String> {
        if let Some(out) = self.on_host(GitOp::Detached { left: left.map(str::to_owned), limit }, Err) {
            return out;
        }
        if !matches!(self.head(), Some(Head::Detached(_))) {
            return Ok(None);
        }
        let tip = left.map(|branch| format!("refs/heads/{branch}"));
        let (orphaned, counts, later) = std::thread::scope(|s| {
            let against = tip.as_ref().map(|tip| {
                let (both, after) = (format!("HEAD...{tip}"), format!("HEAD..{tip}"));
                let later = s.spawn(move || self.commits(&[&after], limit));
                let counts =
                    s.spawn(move || git(&self.worktree, &["rev-list", "--left-right", "--count", &both, "--"]));
                (counts, later)
            });
            let orphaned = self.orphaned();
            let (counts, later) = against.map(|(c, l)| (joined(c), joined(l))).unzip();
            (orphaned, counts, later)
        });
        let orphaned = orphaned?;
        let rebasing = self.in_progress() == Some("a rebase");
        let Some(branch) = left else { return Ok(Some(Detached { orphaned, rebasing, ..Detached::default() })) };
        let counts = counts.transpose()?.unwrap_or_default();
        let mut counts = counts.split_whitespace().map(|n| n.parse().unwrap_or(0));
        let (ahead, behind) = (counts.next().unwrap_or(0), counts.next().unwrap_or(0));
        let later = later.transpose()?.unwrap_or_default();
        Ok(Some(Detached { branch: Some(branch.to_owned()), behind, ahead, later, orphaned, rebasing }))
    }
}

impl Detached {
    /// Whether commit `id` is one of the newest after HEAD (as listed in
    /// [`Detached::later`]).
    pub fn is_later(&self, id: &str) -> bool {
        self.later.iter().any(|c| c.id == id)
    }
}

impl Repo {
    /// The branches the repository's other working trees have checked out,
    /// or are rebasing or bisecting: git checks none of them out here. Read
    /// from their files, without git.
    pub fn branches_elsewhere(&self) -> HashSet<String> {
        if let Some(out) = self.on_host(GitOp::BranchesElsewhere, |_| HashSet::new()) {
            return out;
        }
        let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
        let here = canonical(&self.git_dir);
        let mut dirs = Vec::new();
        // A bare repository's HEAD has nothing checked out.
        if !is_bare(&self.common_dir) {
            dirs.push(self.common_dir.clone());
        }
        if let Ok(entries) = std::fs::read_dir(self.common_dir.join("worktrees")) {
            dirs.extend(entries.flatten().map(|e| e.path()));
        }
        dirs.iter().filter(|d| canonical(d) != here).flat_map(|d| branches_used_in(d)).collect()
    }
}

/// The branches the working tree of git directory `dir` has checked out,
/// is rebasing, or is bisecting from.
fn branches_used_in(dir: &Path) -> Vec<String> {
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let mut used = Vec::new();
    if let Some(b) = read("HEAD").trim().strip_prefix("ref:").and_then(|r| r.trim().strip_prefix("refs/heads/")) {
        used.push(b.to_owned());
    }
    for name in ["rebase-merge/head-name", "rebase-apply/head-name"] {
        if let Some(b) = read(name).trim().strip_prefix("refs/heads/") {
            used.push(b.to_owned());
        }
    }
    // The branch a bisect started on, or the commit when detached.
    let start = read("BISECT_START");
    if !start.trim().is_empty() && !is_commit_id(start.trim()) {
        used.push(start.trim().to_owned());
    }
    // The reftable backend keeps HEAD elsewhere and leaves this stub.
    used.retain(|b| b != ".invalid");
    used
}

/// Whether the repository of git directory `common_dir` is bare, as its
/// config says.
fn is_bare(common_dir: &Path) -> bool {
    std::fs::read_to_string(common_dir.join("config"))
        .is_ok_and(|c| c.lines().any(|l| l.replace([' ', '\t'], "").eq_ignore_ascii_case("bare=true")))
}

/// The branches (or commits) checkouts in a reflog moved away from, newest
/// first, from `git reflog --format=%gs` output.
fn left_branches(reflog: &str) -> impl Iterator<Item = &str> {
    reflog.lines().filter_map(|l| {
        // "checkout: moving from main to 1a2b3c…": branch names have no spaces.
        let (from, _) = l.trim().strip_prefix("checkout: moving from ")?.split_once(' ')?;
        Some(from)
    })
}

/// Whether `s` is a whole commit id (SHA-1 or SHA-256).
pub(super) fn is_commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The abbreviated form of commit id `id`.
pub(super) fn short(id: &str) -> &str {
    id.get(..7).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::super::diff::tests::{repo, run, write};
    use super::*;

    #[test]
    fn finds_the_branches_checkouts_left() {
        let reflog = "checkout: moving from 1111111111111111111111111111111111111111 to HEAD~1\n\
                      commit: Add: a thing\n\
                      checkout: moving from fix/a to 1111111\n\
                      rebase (finish): returning to refs/heads/main\n\
                      checkout: moving from main to fix/a\n";
        let left: Vec<&str> = left_branches(reflog).collect();
        assert_eq!(left, ["1111111111111111111111111111111111111111", "fix/a", "main"]);
        assert!(is_commit_id(left[0]) && !is_commit_id("fix/a") && !is_commit_id("1111111"));
    }

    /// Checking out an older commit and coming back, with git installed.
    #[test]
    fn checks_out_commits_and_tells_where_they_stand_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let commit = |n: u32| {
            write(&repo, &format!("{n}.txt"), "x\n");
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-q", "-m", &format!("c{n}")]);
            run(&repo, &["rev-parse", "HEAD"]).trim().to_owned()
        };
        let ids: Vec<String> = (1..=4).map(commit).collect();
        let detached = |limit| repo.detached(repo.detached_from().as_deref(), limit);
        assert_eq!(detached(50).unwrap(), None, "on a branch");
        assert_eq!(repo.detached_from(), None);

        // Two commits back: those two are after it.
        assert_eq!(repo.check_out_commit(&ids[1], false).unwrap(), format!("Checked out {}.", &ids[1][..7]));
        assert_eq!(repo.head(), Some(Head::Detached(ids[1][..7].to_owned())));
        assert_eq!(repo.detached_from().as_deref(), Some("main"));
        let d = detached(50).unwrap().unwrap();
        assert_eq!((d.branch.as_deref(), d.behind, d.ahead), (Some("main"), 2, 0));
        let later: Vec<&str> = d.later.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(later, [ids[3].as_str(), ids[2].as_str()], "newest first");
        assert_eq!(d.later[0].branches, ["main"]);
        assert!(d.is_later(&ids[2]) && !d.is_later(&ids[1]));
        let newest: Vec<String> = detached(1).unwrap().unwrap().later.into_iter().map(|c| c.id).collect();
        assert_eq!(newest, [ids[3].clone()], "as many as asked for");
        // HEAD's log has HEAD on top, however far behind it is.
        let log = repo.log(false, 1).unwrap();
        assert!(log[0].head && log[0].id == ids[1]);
        assert_eq!(repo.log(false, 50).unwrap().len(), 2);
        // Every branch, as before.
        assert_eq!(repo.log(true, 50).unwrap().len(), 4);

        // Another commit from there, and one made there.
        assert_eq!(d.orphaned, 0, "every commit at HEAD is on main");
        repo.check_out_commit(&ids[0], false).unwrap();
        assert_eq!(repo.detached_from().as_deref(), Some("main"), "past the last detached checkout");
        let made = commit(5);
        let d = detached(50).unwrap().unwrap();
        assert_eq!((d.behind, d.ahead, d.orphaned), (3, 1, 1));
        assert!(repo.log(false, 50).unwrap().iter().any(|c| c.id == made && c.head));

        // Uncommitted changes git would overwrite keep it where it is.
        write(&repo, "4.txt", "mine\n");
        assert!(repo.check_out_commit(&ids[3], true).is_err());
        assert_eq!(repo.head(), Some(Head::Detached(made[..7].to_owned())));
        std::fs::remove_file(repo.worktree.join("4.txt")).unwrap();

        // The commit made there is on no branch: leaving it behind is asked.
        let err = repo.check_out_branch("main", false).unwrap_err();
        assert_eq!(err, "The commit at HEAD is on no branch: checking out main would leave it behind.");
        assert_eq!(repo.head(), Some(Head::Detached(made[..7].to_owned())));
        assert!(repo.check_out_commit(&ids[3], false).is_err(), "nor another commit");
        assert_eq!(repo.check_out_branch("main", true).unwrap(), "Switched to main.");
        assert_eq!(repo.head(), Some(Head::Branch("main".into())));
        assert_eq!(detached(50).unwrap(), None);

        // A branch since deleted is not where HEAD came from (made last, as
        // it leaves HEAD detached).
        run(&repo, &["switch", "-q", "-c", "gone"]);
        repo.check_out_commit(&ids[0], false).unwrap();
        run(&repo, &["branch", "-q", "-D", "gone"]);
        assert_eq!(repo.detached_from().as_deref(), Some("main"));
    }

    /// Reverting commits, merges, and one that conflicts, with git installed.
    #[test]
    fn reverts_commits_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let commit = |path: &str, text: &str, msg: &str| {
            write(&repo, path, text);
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-q", "-m", msg]);
            run(&repo, &["rev-parse", "HEAD"]).trim().to_owned()
        };
        let read = |path: &str| std::fs::read_to_string(repo.worktree.join(path)).ok();
        let first = commit("a.txt", "one\n", "first");
        let second = commit("b.txt", "two\n", "second");
        commit("a.txt", "one, changed\n", "third");

        let done = repo.revert(&second).unwrap();
        assert!(done.starts_with(&format!("Reverted {} in a new commit, ", &second[..7])), "{done}");
        assert_eq!(read("b.txt"), None);
        assert_eq!(run(&repo, &["log", "-1", "--format=%s"]).trim(), "Revert \"second\"");

        // Again: there is nothing left of it to undo.
        let err = repo.revert(&second).unwrap_err();
        assert_eq!(err, format!("Reverting {} changes nothing: its changes are undone already.", &second[..7]));
        assert!(!repo.git_dir.join("MERGE_MSG").exists());
        assert_eq!(run(&repo, &["status", "--porcelain"]), "");

        // A commit of another branch is not HEAD's to undo.
        run(&repo, &["switch", "-q", "-c", "other", &first]);
        let other = commit("other.txt", "other\n", "on other");
        run(&repo, &["switch", "-q", "main"]);
        let err = repo.revert(&other).unwrap_err();
        assert_eq!(err, format!("{} is not in the history of HEAD: there is nothing of it to revert.", &other[..7]));

        // Its change was changed again since: nothing happens.
        let head = run(&repo, &["rev-parse", "HEAD"]);
        let err = repo.revert(&first).unwrap_err();
        assert!(err.contains("conflicts"), "{err}");
        assert_eq!(run(&repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(run(&repo, &["status", "--porcelain"]), "");
        assert_eq!(read("a.txt").as_deref(), Some("one, changed\n"));

        // Changes staged would go into its commit: git refuses, and so does it.
        write(&repo, "staged.txt", "mine\n");
        run(&repo, &["add", "staged.txt"]);
        let err = repo.revert(&second).unwrap_err();
        assert_eq!(err, "Can't revert with changes staged: commit or unstage them first.");
        assert_eq!(run(&repo, &["status", "--porcelain"]), "A  staged.txt\n");
        run(&repo, &["rm", "-q", "--cached", "staged.txt"]);
        std::fs::remove_file(repo.worktree.join("staged.txt")).unwrap();

        // Its commit fails, as it can't be signed: nothing is left changed.
        let first_txt = commit("first.txt", "1\n", "add first.txt");
        run(&repo, &["config", "commit.gpgsign", "true"]);
        run(&repo, &["config", "gpg.program", "no-such-gpg-program"]);
        let err = repo.revert(&first_txt).unwrap_err();
        assert!(err.starts_with("Committing the revert failed, so nothing was changed: "), "{err}");
        assert_eq!(run(&repo, &["status", "--porcelain"]), "");
        assert_eq!(read("first.txt").as_deref(), Some("1\n"));
        assert!(!repo.git_dir.join("MERGE_MSG").exists(), "its message is gone too");
        run(&repo, &["config", "commit.gpgsign", "false"]);

        // A merge is undone against the branch it was merged into.
        run(&repo, &["switch", "-q", "-c", "side"]);
        commit("c.txt", "side\n", "on side");
        run(&repo, &["switch", "-q", "main"]);
        run(&repo, &["merge", "-q", "--no-ff", "--no-edit", "side"]);
        let merge = run(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        assert_eq!(read("c.txt").as_deref(), Some("side\n"));
        repo.revert(&merge).unwrap();
        assert_eq!(read("c.txt"), None);
    }

    /// The branch each other working tree has, with git installed.
    #[test]
    fn finds_the_branches_other_worktrees_have_with_git() {
        let Some((dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        write(&repo, "a.txt", "one\n");
        run(&repo, &["add", "-A"]);
        run(&repo, &["commit", "-q", "-m", "first"]);
        run(&repo, &["branch", "-q", "free"]);
        assert_eq!(repo.branches_elsewhere(), HashSet::new(), "no other working tree");
        let linked = dir.path().join("linked");
        run(&repo, &["worktree", "add", "-q", "-b", "other", &linked.to_string_lossy()]);
        let linked = Repo::discover(&linked).unwrap();

        assert_eq!(repo.branches_elsewhere(), HashSet::from(["other".to_owned()]));
        assert_eq!(linked.branches_elsewhere(), HashSet::from(["main".to_owned()]));
        // Detached, it has no branch.
        run(&linked, &["switch", "-q", "--detach"]);
        assert_eq!(repo.branches_elsewhere(), HashSet::new());
    }

    /// Where HEAD is during a rebase stopped at a conflict, with git
    /// installed.
    #[test]
    fn tells_a_rebase_is_under_way_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let commit = |text: &str, msg: &str| {
            write(&repo, "a.txt", text);
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-q", "-m", msg]);
            run(&repo, &["rev-parse", "HEAD"]).trim().to_owned()
        };
        let first = commit("one\n", "first");
        commit("main\n", "on main");
        run(&repo, &["switch", "-q", "-c", "side", &first]);
        commit("side\n", "on side");
        assert!(git(&repo.worktree, &["rebase", "main"]).is_err(), "conflicts");

        let left = repo.detached_from();
        assert_eq!(left.as_deref(), Some("side"), "the branch rebased");
        assert!(repo.detached(left.as_deref(), 50).unwrap().unwrap().rebasing);
        assert_eq!(repo.revert(&first).unwrap_err(), "Can't revert during a rebase: finish or abort it first.");
        run(&repo, &["rebase", "--abort"]);
        assert_eq!(repo.detached(repo.detached_from().as_deref(), 50).unwrap(), None, "back on side");
    }

    /// A revert started by hand, its conflict being resolved, is left as it
    /// is, with git installed.
    #[test]
    fn leaves_a_revert_under_way_alone_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let commit = |text: &str, msg: &str| {
            write(&repo, "a.txt", text);
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-q", "-m", msg]);
            run(&repo, &["rev-parse", "HEAD"]).trim().to_owned()
        };
        let first = commit("one\n", "first");
        let second = commit("two\n", "second");
        commit("three\n", "third");
        assert!(git(&repo.worktree, &["revert", "--no-edit", &second]).is_err(), "conflicts");
        write(&repo, "a.txt", "resolved\n");
        run(&repo, &["add", "a.txt"]);

        let err = repo.revert(&first).unwrap_err();
        assert_eq!(err, "Can't revert during a revert: finish or abort it first.");
        assert_eq!(std::fs::read_to_string(repo.worktree.join("a.txt")).unwrap(), "resolved\n");
        assert!(repo.git_dir.join("REVERT_HEAD").exists(), "still under way");
        assert_eq!(run(&repo, &["diff", "--cached", "--name-only"]).trim(), "a.txt", "still staged");
    }
}
