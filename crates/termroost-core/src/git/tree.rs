//! The files of a commit, without checking it out.

use super::diff::git_bytes;
use super::{Repo, git};

/// A commit, or the one before it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Rev {
    /// By its whole id.
    Commit(String),
    /// The first parent of the one with this id.
    Before(String),
}

impl Repo {
    /// Every file of a commit: its path from the top of the repository, and
    /// the id of its contents, for [`Repo::blobs`]. Links and submodules are
    /// left out. None before the first commit.
    pub fn files_at(&self, rev: &Rev) -> Result<Vec<(String, String)>, String> {
        if self.machine.is_remote() {
            return Err("the repository is on another computer".into());
        }
        let (Rev::Commit(id) | Rev::Before(id)) = rev;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{id} is no commit"));
        }
        let name = match rev {
            Rev::Commit(_) => id.clone(),
            Rev::Before(_) => {
                let parents = git(&self.worktree, &["rev-list", "--parents", "--max-count=1", id, "--"])?;
                match parents.split_whitespace().nth(1) {
                    Some(parent) => parent.to_owned(),
                    None => return Ok(Vec::new()),
                }
            }
        };
        let out = git_bytes(&self.worktree, &["ls-tree", "-r", "-z", "--full-tree", &name, "--"])?;
        Ok(out.split(|b| *b == 0).filter_map(file_of).collect())
    }
}

/// Reads an entry of `git ls-tree`: `<mode> blob <id>\t<path>`.
fn file_of(entry: &[u8]) -> Option<(String, String)> {
    let entry = std::str::from_utf8(entry).ok()?;
    let (about, path) = entry.split_once('\t')?;
    let mut about = about.split(' ');
    let (mode, kind, id) = (about.next()?, about.next()?, about.next()?);
    (kind == "blob" && mode != "120000").then(|| (path.to_owned(), id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_read() {
        let one = |entry: &str| file_of(entry.as_bytes());
        assert_eq!(one("100644 blob 1a2b\tsrc/a b.rs"), Some(("src/a b.rs".into(), "1a2b".into())));
        assert_eq!(one("120000 blob 1a2b\tlink"), None);
        assert_eq!(one("160000 commit 1a2b\tmodule"), None);
        assert_eq!(one(""), None);
    }
}
