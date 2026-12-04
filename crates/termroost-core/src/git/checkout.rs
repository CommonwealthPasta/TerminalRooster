//! Moving a working tree to another commit or branch, and finding where a
//! detached HEAD stands against the branch it was checked out from.

use std::collections::HashSet;

use super::{Head, Repo, git, joined};

/// How many entries of HEAD's reflog are searched for the branch it left.
const REFLOG_DEPTH: &str = "--max-count=500";

/// How many branches the reflog names are looked up, at most, before giving up.
const BRANCHES_TRIED: usize = 5;

/// Where a detached HEAD stands against the branch it was checked out from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detached {
    /// The branch the working tree was on before HEAD was detached, when
    /// that is known and the branch is still there.
    pub branch: Option<String>,
    /// Commits on the branch after HEAD: newer ones, not checked out.
    pub behind: usize,
    /// Commits at HEAD that are not on the branch: made since it was
    /// checked out, or on another line of history.
    pub ahead: usize,
    /// The ids of the newest commits `behind` counts, as many as asked for.
    pub later: HashSet<String>,
}

impl Repo {
    /// Checks out commit `id`, leaving HEAD detached at it. Uncommitted
    /// changes come along, unless git would have to overwrite them; then
    /// nothing changes. Returns what happened, in a sentence.
    pub fn check_out_commit(&self, id: &str) -> Result<String, String> {
        git(&self.worktree, &["switch", "--detach", id])?;
        Ok(format!("Checked out {}.", short(id)))
    }

    /// Checks out `branch`, as [`Repo::check_out_commit`] does a commit.
    pub fn check_out_branch(&self, branch: &str) -> Result<String, String> {
        git(&self.worktree, &["switch", branch])?;
        Ok(format!("Switched to {branch}."))
    }

    /// The branch the working tree was on before HEAD was detached: the one
    /// being rebased, else the latest checkout in HEAD's reflog that moved
    /// away from a branch that is still there. `None` on a branch, or when
    /// that is not known.
    pub fn detached_from(&self) -> Option<String> {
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

    /// Where HEAD stands against the branch it was checked out from, the
    /// newest `limit` commits after it listed. `None` on a branch.
    pub fn detached(&self, limit: usize) -> Result<Option<Detached>, String> {
        if !matches!(self.head(), Some(Head::Detached(_))) {
            return Ok(None);
        }
        let Some(branch) = self.detached_from() else { return Ok(Some(Detached::default())) };
        let tip = format!("refs/heads/{branch}");
        let (both, after, max) = (format!("HEAD...{tip}"), format!("HEAD..{tip}"), format!("--max-count={limit}"));
        let (counts, later) = std::thread::scope(|s| {
            let later = s.spawn(|| git(&self.worktree, &["rev-list", &max, &after, "--"]));
            (git(&self.worktree, &["rev-list", "--left-right", "--count", &both, "--"]), joined(later))
        });
        let counts = counts?;
        let mut counts = counts.split_whitespace().map(|n| n.parse().unwrap_or(0));
        let (ahead, behind) = (counts.next().unwrap_or(0), counts.next().unwrap_or(0));
        let later = later?.lines().map(str::trim).filter(|l| !l.is_empty()).map(Into::into).collect();
        Ok(Some(Detached { branch: Some(branch), behind, ahead, later }))
    }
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
fn is_commit_id(s: &str) -> bool {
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
        assert_eq!(repo.detached(50).unwrap(), None, "on a branch");
        assert_eq!(repo.detached_from(), None);

        // Two commits back: those two are after it.
        assert_eq!(repo.check_out_commit(&ids[1]).unwrap(), format!("Checked out {}.", &ids[1][..7]));
        assert_eq!(repo.head(), Some(Head::Detached(ids[1][..7].to_owned())));
        assert_eq!(repo.detached_from().as_deref(), Some("main"));
        let d = repo.detached(50).unwrap().unwrap();
        assert_eq!((d.branch.as_deref(), d.behind, d.ahead), (Some("main"), 2, 0));
        assert_eq!(d.later, HashSet::from([ids[2].clone(), ids[3].clone()]));
        assert_eq!(repo.detached(1).unwrap().unwrap().later.len(), 1, "as many as asked for");
        // The log still lists the branch's newer commits, HEAD among them.
        let log = repo.log(false, 50).unwrap();
        let subjects: Vec<&str> = log.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects.len(), 4);
        assert!(log.iter().find(|c| c.id == ids[1]).unwrap().head);
        assert_eq!(log.iter().find(|c| c.id == ids[3]).unwrap().branches, ["main"]);
        // Every branch, as before.
        assert_eq!(repo.log(true, 50).unwrap().len(), 4);

        // Another commit from there, and one made there.
        repo.check_out_commit(&ids[0]).unwrap();
        assert_eq!(repo.detached_from().as_deref(), Some("main"), "past the last detached checkout");
        let made = commit(5);
        let d = repo.detached(50).unwrap().unwrap();
        assert_eq!((d.behind, d.ahead), (3, 1));
        assert!(repo.log(false, 50).unwrap().iter().any(|c| c.id == made && c.head));

        // Uncommitted changes git would overwrite keep it where it is.
        write(&repo, "4.txt", "mine\n");
        assert!(repo.check_out_commit(&ids[3]).is_err());
        assert_eq!(repo.head(), Some(Head::Detached(made[..7].to_owned())));
        std::fs::remove_file(repo.worktree.join("4.txt")).unwrap();

        assert_eq!(repo.check_out_branch("main").unwrap(), "Switched to main.");
        assert_eq!(repo.head(), Some(Head::Branch("main".into())));
        assert_eq!(repo.detached(50).unwrap(), None);

        // A branch since deleted is not where HEAD came from.
        run(&repo, &["switch", "-q", "-c", "gone"]);
        repo.check_out_commit(&ids[0]).unwrap();
        run(&repo, &["branch", "-q", "-D", "gone"]);
        assert_eq!(repo.detached_from().as_deref(), Some("main"));
    }
}
