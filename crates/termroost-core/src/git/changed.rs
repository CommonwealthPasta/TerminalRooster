//! What is not committed in a working tree, file by file, as `git status`
//! tells it: for a count of the changes, and for a file tree that marks the
//! files that changed and the folders they are in.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::diff::FileStatus;
use super::{Repo, StatusEntry, Uncommitted, git, status_entries};
use crate::remote::wire::GitOp;

/// How a file (or a new folder) differs from the last commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub status: FileStatus,
    /// It is a change the user ignored and nothing else (see
    /// [`Repo::ignore_change`]): it does not wait to be committed.
    pub ignored: bool,
}

/// What is not committed in a working tree (see [`Repo::changed`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    count: Uncommitted,
    /// Its paths are kept in small letters, as the computer the working
    /// tree is on takes names that differ in case for one file (see [`key`]).
    folds_case: bool,
    /// Each changed file, or new folder, by its full path (as [`key`] has it).
    files: HashMap<PathBuf, Change>,
    /// How many changes wait to be committed under each folder, by its full
    /// path. The top of the working tree is not among them.
    folders: HashMap<PathBuf, usize>,
}

/// A path as the changes are kept by. Windows takes names that differ in
/// case for one file (`folds_case`), and git may know a file by another
/// case than its folder shows (after it was renamed to the same name in
/// another case).
fn key(path: &Path, folds_case: bool) -> Cow<'_, Path> {
    if folds_case { Cow::Owned(PathBuf::from(path.to_string_lossy().to_lowercase())) } else { Cow::Borrowed(path) }
}

impl Changed {
    /// The changes in the working tree at `worktree`, each with its path
    /// from there as git writes it: `src/main.rs`, and `docs/` for a new
    /// folder.
    pub fn of<'a>(worktree: &Path, changes: impl IntoIterator<Item = (&'a str, Change)>) -> Changed {
        // As this computer takes names: the one the working tree is on.
        let folds_case = cfg!(windows);
        let mut changed = Changed { folds_case, ..Changed::default() };
        let top = key(worktree, folds_case);
        let mut new_folders = false;
        for (path, change) in changes {
            new_folders |= path.ends_with('/');
            let path = key(&worktree.join(path.trim_end_matches('/')), folds_case).into_owned();
            changed.count.changes += 1;
            if change.ignored {
                changed.count.ignored += 1;
            } else {
                for dir in path.ancestors().skip(1).take_while(|dir| *dir != top) {
                    *changed.folders.entry(dir.to_path_buf()).or_default() += 1;
                }
            }
            // A file taken out of git but left in its folder comes twice,
            // as deleted and as new. It is there: it is new.
            let there = changed.files.get(&path).is_some_and(|c| c.status != FileStatus::Deleted);
            if !(there && change.status == FileStatus::Deleted) {
                changed.files.insert(path, change);
            }
        }
        // Or it comes once, as deleted, when its whole folder was taken out:
        // git names the folder as new, and nothing of what is in it.
        if new_folders {
            let new = |dir: &Path| changed.files.get(dir).is_some_and(|c| c.status == FileStatus::Untracked);
            let in_new = |path: &Path| path.ancestors().skip(1).take_while(|dir| *dir != top).any(new);
            let deleted = changed.files.iter().filter(|(_, c)| c.status == FileStatus::Deleted);
            let there: Vec<PathBuf> = deleted.filter(|(path, _)| in_new(path)).map(|(path, _)| path.clone()).collect();
            for path in there {
                changed.files.entry(path).and_modify(|c| c.status = FileStatus::Untracked);
            }
        }
        changed
    }

    /// How much is not committed.
    pub fn count(&self) -> Uncommitted {
        self.count
    }

    /// How the file at `path` changed, if it did. A new folder is one change
    /// too, which stands for all that is in it: git names none of it.
    pub fn at(&self, path: &Path) -> Option<Change> {
        self.files.get(key(path, self.folds_case).as_ref()).copied()
    }

    /// How many changes wait to be committed in the folder at `dir`, however
    /// deep: those the user ignored are not among them, and files that were
    /// deleted are. Nothing for a new folder, which is one change itself.
    pub fn within(&self, dir: &Path) -> usize {
        self.folders.get(key(dir, self.folds_case).as_ref()).copied().unwrap_or(0)
    }
}

/// What git's two letters for a file, for what is staged of it and for what
/// is not, come to against the last commit.
fn status_of(entry: &StatusEntry<'_>) -> FileStatus {
    match (entry.staged, entry.unstaged) {
        ('?', '?') => FileStatus::Untracked,
        // Both sides of a merge added it, or deleted it, or one changed what
        // the other did.
        ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => FileStatus::Conflicted,
        // Gone from its folder, whatever was staged of it before.
        (_, 'D') | ('D', _) => FileStatus::Deleted,
        ('A', _) | (_, 'A') => FileStatus::Added,
        ('R', _) | (_, 'R') => FileStatus::Renamed,
        ('C', _) | (_, 'C') => FileStatus::Copied,
        _ => FileStatus::Modified,
    }
}

impl Repo {
    /// What is not committed in this working tree, file by file, counted as
    /// [`Repo::changes`] counts it but for files that only look changed (see
    /// `unchanged_among`), and which of it the user ignored. Like
    /// it, it never takes the index lock.
    pub fn changed(&self) -> Result<Changed, String> {
        if let Some(out) = self.on_host(GitOp::Changed, Err) {
            return out;
        }
        let out = git(&self.worktree, &["--no-optional-locks", "status", "--porcelain", "-z"])?;
        let mut entries = status_entries(&out);
        let unchanged = self.unchanged_among(&entries);
        entries.retain(|e| !unchanged.contains(e.path));
        let ignored = self.ignored_among(&entries);
        let changes = entries.iter().map(|e| {
            let ignored = ignored.contains(e.path);
            (e.path, Change { status: status_of(e), ignored })
        });
        Ok(Changed::of(&self.worktree, changes))
    }

    /// The paths of git's status `entries` that it calls changed, and not
    /// staged, though they hold just what the index does. Such a file was
    /// written again with the line endings git turns back into its own
    /// (with `core.autocrlf`), as a generator does over a checkout: `status`
    /// takes its new size for a change without reading it, `diff` reads it.
    /// The Changes page shows what `diff` does (see [`Repo::working_changes`]).
    /// Nothing when git fails: the count is then status's.
    fn unchanged_among<'a>(&self, entries: &[StatusEntry<'a>]) -> HashSet<&'a str> {
        let listed: Vec<&str> =
            entries.iter().filter(|e| e.staged == ' ' && e.unstaged == 'M').map(|e| e.path).collect();
        if listed.is_empty() {
            return HashSet::new();
        }
        let specs: Vec<String> = listed.iter().map(|p| format!(":(literal){p}")).collect();
        let mut args = vec!["--no-optional-locks", "diff", "--name-only", "-z", "--no-renames", "--no-relative"];
        // A Windows command line holds some 32,000 characters: past half of
        // that, the whole working tree.
        if specs.iter().map(|s| s.len() + 3).sum::<usize>() < 16_000 {
            args.extend(["--end-of-options", "--"]);
            args.extend(specs.iter().map(String::as_str));
        }
        let Ok(out) = git(&self.worktree, &args) else { return HashSet::new() };
        let changed: HashSet<&str> = out.split('\0').collect();
        listed.into_iter().filter(|p| !changed.contains(p)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::diff::tests::{repo, run, write};
    use super::*;

    fn change(status: FileStatus) -> Change {
        Change { status, ignored: false }
    }

    #[test]
    fn the_two_letters_of_a_file_come_to_one_status() {
        let out = "R  new.rs\0old.rs\0 M a.rs\0MM b.rs\0A  c.rs\0AM d.rs\0 A e.rs\0 D f.rs\0D  g.rs\0MD h.rs\0AD i.rs\0\
                   UU j.rs\0AA k.rs\0DD l.rs\0DU m.rs\0RM n.rs\0was.rs\0T  o.rs\0C  p.rs\0from.rs\0?? docs/\0";
        let statuses: Vec<(&str, FileStatus)> = status_entries(out).iter().map(|e| (e.path, status_of(e))).collect();
        use FileStatus::*;
        let expected = [
            ("new.rs", Renamed),
            ("a.rs", Modified),
            ("b.rs", Modified),
            ("c.rs", Added),
            ("d.rs", Added),
            ("e.rs", Added),
            ("f.rs", Deleted),
            ("g.rs", Deleted),
            ("h.rs", Deleted),
            ("i.rs", Deleted),
            ("j.rs", Conflicted),
            ("k.rs", Conflicted),
            ("l.rs", Conflicted),
            ("m.rs", Conflicted),
            ("n.rs", Renamed),
            ("o.rs", Modified),
            ("p.rs", Copied),
            ("docs/", Untracked),
        ];
        assert_eq!(statuses, expected);
    }

    #[test]
    fn folders_count_the_changes_that_wait_in_them() {
        let top = Path::new("/w");
        let ignored = Change { status: FileStatus::Modified, ignored: true };
        let changed = Changed::of(
            top,
            [
                ("src/main.rs", change(FileStatus::Modified)),
                ("src/git/log.rs", change(FileStatus::Deleted)),
                ("src/git/local.cfg", ignored),
                ("docs/", change(FileStatus::Untracked)),
                ("notes.md", change(FileStatus::Untracked)),
            ],
        );
        assert_eq!(changed.count(), Uncommitted { changes: 5, ignored: 1 });
        assert_eq!(changed.at(&top.join("src/main.rs")), Some(change(FileStatus::Modified)));
        assert_eq!(changed.at(&top.join("src/git/local.cfg")), Some(ignored));
        assert_eq!(changed.at(&top.join("docs")), Some(change(FileStatus::Untracked)), "without its slash");
        assert_eq!(changed.at(&top.join("docs/guide.md")), None, "git says nothing of what is in a new folder");
        assert_eq!(changed.at(&top.join("src")), None, "a folder that holds changes did not change itself");

        let within = |dir: &str| changed.within(&top.join(dir));
        assert_eq!(within("src"), 2, "a deleted file is a change; an ignored one doesn't wait");
        assert_eq!(within("src/git"), 1);
        assert_eq!(within("docs"), 0, "one change itself");
        assert_eq!((within("tests"), within("src/main.rs")), (0, 0));
        assert_eq!(changed.within(top), 0, "the top is no folder of the tree");
        assert_eq!(Changed::default().count(), Uncommitted::default());
    }

    #[test]
    fn a_file_out_of_git_but_still_there_is_new() {
        let top = Path::new("/w");
        let path = top.join("src/old.rs");
        let (deleted, new) = (change(FileStatus::Deleted), change(FileStatus::Untracked));
        for order in [[deleted, new], [new, deleted]] {
            let changed = Changed::of(top, order.map(|c| ("src/old.rs", c)));
            assert_eq!(changed.at(&path), Some(new));
            assert_eq!((changed.count().changes, changed.within(&top.join("src"))), (2, 2), "as git counts them");
        }
    }

    #[test]
    fn files_of_a_folder_out_of_git_but_still_there_are_new() {
        let top = Path::new("/w");
        let (deleted, new) = (change(FileStatus::Deleted), change(FileStatus::Untracked));
        let changes = [
            ("gone.rs", deleted),
            ("vendor/lib.rs", deleted),
            ("vendor/deep/er.rs", deleted),
            ("vendored/gone.rs", deleted),
            ("vendor/", new),
        ];
        let changed = Changed::of(top, changes);
        let at = |path: &str| changed.at(&top.join(path));
        assert_eq!((at("vendor"), at("vendor/lib.rs"), at("vendor/deep/er.rs")), (Some(new), Some(new), Some(new)));
        assert_eq!((at("gone.rs"), at("vendored/gone.rs")), (Some(deleted), Some(deleted)), "not in the new folder");
        assert_eq!(changed.count().changes, 5, "as git counts them");
    }

    #[test]
    fn names_that_differ_in_case_are_one_file_where_the_system_says_so() {
        let top = Path::new("/w/Repo");
        let changed = Changed::of(top, [("Docs/readme.md", change(FileStatus::Modified))]);
        let folded = Path::new("/w/repo/docs/README.md");
        assert_eq!(changed.at(folded).is_some(), cfg!(windows));
        assert_eq!(changed.within(folded.parent().unwrap()), usize::from(cfg!(windows)));
        assert_eq!(changed.within(Path::new("/w/repo")), 0, "the top, in any case");
    }

    #[test]
    fn changed_files_are_known_by_their_path_with_git() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        let committed =
            ["src/main.rs", "src/git/log.rs", "src/git/app.cfg", "src/old name.rs", "Cargo.toml", "vendor/x/lib.rs"];
        for path in committed {
            write(&repo, path, "one\n");
        }
        run(&repo, &["add", "-A"]);
        repo.commit("first", false).unwrap();
        let top = repo.worktree.clone();
        assert_eq!(repo.changed().unwrap(), Changed::of(&top, []));

        write(&repo, "src/main.rs", "two\n");
        write(&repo, "src/git/app.cfg", "local\n");
        write(&repo, "src/git/new.rs", "new\n");
        write(&repo, "docs/guide/intro.md", "new\n");
        std::fs::remove_file(top.join("src/git/log.rs")).unwrap();
        run(&repo, &["mv", "src/old name.rs", "src/new name.rs"]);
        let cfg = repo.working_changes().unwrap().unstaged.into_iter().find(|f| f.path == "src/git/app.cfg").unwrap();
        repo.ignore_change(&cfg).unwrap();

        let changed = repo.changed().unwrap();
        assert_eq!(changed.count(), Uncommitted { changes: 6, ignored: 1 });
        let at = |path: &str| changed.at(&top.join(path)).map(|c| (c.status, c.ignored));
        assert_eq!(at("src/main.rs"), Some((FileStatus::Modified, false)));
        assert_eq!(at("src/git/app.cfg"), Some((FileStatus::Modified, true)));
        assert_eq!(at("src/git/new.rs"), Some((FileStatus::Untracked, false)));
        assert_eq!(at("src/git/log.rs"), Some((FileStatus::Deleted, false)));
        assert_eq!(at("src/new name.rs"), Some((FileStatus::Renamed, false)));
        assert_eq!(at("src/old name.rs"), None, "where it was");
        assert_eq!(at("docs"), Some((FileStatus::Untracked, false)), "a new folder, as one");
        assert_eq!((at("docs/guide"), at("Cargo.toml"), at("src")), (None, None, None));
        let within = |dir: &str| changed.within(&top.join(dir));
        assert_eq!((within("src"), within("src/git"), within("docs")), (4, 2, 0));

        // Out of git but still in their folder: a file, and a whole folder.
        run(&repo, &["rm", "--cached", "-q", "Cargo.toml"]);
        run(&repo, &["rm", "--cached", "-q", "-r", "vendor"]);
        let changed = repo.changed().unwrap();
        for path in ["Cargo.toml", "vendor", "vendor/x/lib.rs"] {
            assert_eq!(changed.at(&top.join(path)), Some(change(FileStatus::Untracked)), "{path}");
        }
    }

    #[test]
    fn a_file_written_again_with_other_line_endings_is_no_change() {
        let Some((_dir, repo)) = repo() else { return eprintln!("git not available; skipping") };
        run(&repo, &["config", "core.autocrlf", "true"]);
        run(&repo, &["config", "core.safecrlf", "false"]);
        write(&repo, "generated.cc", "one\ntwo\n");
        write(&repo, "main.rs", "one\n");
        run(&repo, &["add", "-A"]);
        repo.commit("first", false).unwrap();
        // The same text with other line endings: a new size.
        write(&repo, "generated.cc", "one\r\ntwo\r\n");
        write(&repo, "main.rs", "two\n");
        let status = run(&repo, &["--no-optional-locks", "status", "--porcelain"]);
        assert_eq!(status, " M generated.cc\n M main.rs\n", "git status calls both changed");
        let page = repo.working_changes().unwrap();
        assert_eq!(page.unstaged.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["main.rs"], "the Changes page");

        let changed = repo.changed().unwrap();
        assert_eq!(changed.count(), Uncommitted { changes: 1, ignored: 0 });
        assert_eq!(changed.at(&repo.worktree.join("generated.cc")), None);
        assert_eq!(changed.at(&repo.worktree.join("main.rs")), Some(change(FileStatus::Modified)));
    }
}
