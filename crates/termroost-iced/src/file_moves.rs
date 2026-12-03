//! Moving and copying files and folders into a folder, for the Files tab.
//!
//! Nothing is replaced: an entry whose name is taken in the folder stays
//! where it is, and says so.

use std::io;
use std::path::{Path, PathBuf};

/// What to do with files another app dropped on a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Move,
    Copy,
}

/// Copies each of `paths` into the folder `into`. Returns the copies, and
/// why the others weren't made.
pub fn copy_all(paths: &[PathBuf], into: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let mut copies = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        match copy_into(path, into) {
            Ok(to) => copies.push(to),
            Err(e) => errors.push(e),
        }
    }
    (copies, errors)
}

/// Copies `path` (a file, or a folder and all in it) into the folder
/// `into`, returning the copy.
pub fn copy_into(path: &Path, into: &Path) -> Result<PathBuf, String> {
    if into.starts_with(path) {
        return Err(format!("{} can't go inside itself", name(path)));
    }
    let to = place(path, into)?;
    if let Err(e) = copy_tree(path, &to) {
        // What was copied so far; nothing was there before.
        let _ = remove(&to);
        return Err(format!("Can't copy {}: {e}", name(path)));
    }
    Ok(to)
}

/// Moves each of `paths` into the folder `into`. Returns where each one
/// that moved went (`(from, to)`), and why the others didn't.
pub fn move_all(paths: &[PathBuf], into: &Path) -> (Vec<(PathBuf, PathBuf)>, Vec<String>) {
    let mut moved = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        match move_into(path, into) {
            Ok(to) => moved.push((path.clone(), to)),
            Err(e) => errors.push(e),
        }
    }
    (moved, errors)
}

/// Moves `path` into the folder `into`, returning where it went. Across
/// drives it is copied, then deleted.
pub fn move_into(path: &Path, into: &Path) -> Result<PathBuf, String> {
    if into.starts_with(path) {
        return Err(format!("{} can't go inside itself", name(path)));
    }
    let to = place(path, into)?;
    match std::fs::rename(path, &to) {
        Ok(()) => Ok(to),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            if let Err(e) = copy_tree(path, &to) {
                // What was copied so far; nothing was there before.
                let _ = remove(&to);
                return Err(format!("Can't move {}: {e}", name(path)));
            }
            remove(path)
                .map_err(|e| format!("{} was copied to {}, but can't be deleted: {e}", name(path), name(into)))?;
            Ok(to)
        }
        Err(e) => Err(format!("Can't move {}: {e}", name(path))),
    }
}

/// Where `path` is now that `from` moved to `to`, if it is `from` or inside it.
pub fn moved_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    // Joining "" would end the path with a separator.
    Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
}

/// Where `path` goes in the folder `into`, if its name is free there.
fn place(path: &Path, into: &Path) -> Result<PathBuf, String> {
    // A drive, say.
    let file_name = path.file_name().ok_or_else(|| format!("{} can't go into a folder", path.display()))?;
    let to = into.join(file_name);
    // `rename` would replace a file there (and an empty folder, outside Windows).
    if to.symlink_metadata().is_ok() {
        return Err(format!("{} is already in {}", name(path), name(into)));
    }
    Ok(to)
}

/// The name `path` goes by in messages.
fn name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Copies `from` (a file, or a folder and all in it) to `to`, which isn't there yet.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_symlink() {
        return copy_link(from, to);
    }
    if kind.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    std::fs::copy(from, to).map(drop)
}

/// A link is made again, pointing where it did.
#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
}

/// A link to a file is copied as the file (making links can take Developer
/// Mode); a link to a folder is made again, pointing where it did.
#[cfg(windows)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        std::os::windows::fs::symlink_dir(std::fs::read_link(from)?, to)
    } else {
        std::fs::copy(from, to).map(drop)
    }
}

/// Deletes a file, or a folder and all in it. A link is deleted, not what
/// it points to.
fn remove(path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_dir() || path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_folders_move_into_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("notes.md"), "n").unwrap();
        std::fs::write(root.join("src/deep/lib.rs"), "l").unwrap();

        assert_eq!(move_into(&root.join("notes.md"), &root.join("src")), Ok(root.join("src/notes.md")));
        assert_eq!(std::fs::read_to_string(root.join("src/notes.md")).unwrap(), "n");
        assert!(!root.join("notes.md").exists());
        // Out of a folder, with what is in it.
        assert_eq!(move_into(&root.join("src/deep"), root), Ok(root.join("deep")));
        assert_eq!(std::fs::read_to_string(root.join("deep/lib.rs")).unwrap(), "l");
    }

    #[test]
    fn nothing_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("empty/src")).unwrap();
        std::fs::write(root.join("a.txt"), "new").unwrap();
        std::fs::write(root.join("src/a.txt"), "old").unwrap();

        assert_eq!(move_into(&root.join("a.txt"), &root.join("src")), Err("a.txt is already in src".into()));
        assert_eq!(std::fs::read_to_string(root.join("src/a.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "new");
        assert!(move_into(&root.join("src"), &root.join("empty")).is_err(), "an empty folder of that name");
        assert!(root.join("src/a.txt").exists());
    }

    #[test]
    fn a_folder_cannot_go_inside_itself() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        assert_eq!(move_into(&root.join("a"), &root.join("a/b")), Err("a can't go inside itself".into()));
        assert_eq!(move_into(&root.join("a"), &root.join("a")), Err("a can't go inside itself".into()));
        assert!(root.join("a/b").is_dir());
    }

    #[test]
    fn each_path_says_how_it_went() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("to")).unwrap();
        std::fs::write(root.join("a"), "").unwrap();
        std::fs::write(root.join("to/b"), "").unwrap();
        std::fs::write(root.join("b"), "").unwrap();
        let (moved, errors) = move_all(&[root.join("a"), root.join("b"), root.join("gone")], &root.join("to"));
        assert_eq!(moved, [(root.join("a"), root.join("to/a"))]);
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0], "b is already in to");
        assert!(errors[1].starts_with("Can't move gone: "), "{}", errors[1]);
    }

    #[test]
    fn copies_go_beside_the_originals_without_replacing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("outside/pics")).unwrap();
        std::fs::create_dir_all(root.join("project")).unwrap();
        std::fs::write(root.join("outside/pics/a.png"), "a").unwrap();
        std::fs::write(root.join("outside/notes.md"), "new").unwrap();
        std::fs::write(root.join("project/notes.md"), "old").unwrap();

        let (copies, errors) =
            copy_all(&[root.join("outside/pics"), root.join("outside/notes.md")], &root.join("project"));
        assert_eq!(copies, [root.join("project/pics")]);
        assert_eq!(errors, ["notes.md is already in project"]);
        assert_eq!(std::fs::read_to_string(root.join("project/pics/a.png")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(root.join("project/notes.md")).unwrap(), "old");
        assert!(root.join("outside/pics/a.png").exists(), "the original stays");
        assert_eq!(
            copy_into(&root.join("project"), &root.join("project/pics")),
            Err("project can't go inside itself".into()),
            "it would never end"
        );
    }

    #[test]
    fn paths_follow_what_moved() {
        let (from, to) = (Path::new("/r/src"), Path::new("/r/lib/src"));
        assert_eq!(moved_path(Path::new("/r/src"), from, to), Some(to.to_path_buf()));
        assert_eq!(moved_path(Path::new("/r/src/a/b.rs"), from, to), Some(PathBuf::from("/r/lib/src/a/b.rs")));
        assert_eq!(moved_path(Path::new("/r/src2/b.rs"), from, to), None, "a folder named alike");
        assert_eq!(moved_path(Path::new("/r"), from, to), None);
    }

    #[test]
    fn copies_take_everything_along() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        std::fs::write(root.join("a/x"), "x").unwrap();
        std::fs::write(root.join("a/b/c/y"), "y").unwrap();
        copy_tree(&root.join("a"), &root.join("copy")).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("copy/x")).unwrap(), "x");
        assert_eq!(std::fs::read_to_string(root.join("copy/b/c/y")).unwrap(), "y");
        assert!(root.join("a/b/c/y").exists(), "the original stays");
        assert!(copy_tree(&root.join("a"), &root.join("copy")).is_err(), "never over what is there");
        remove(&root.join("copy")).unwrap();
        assert!(!root.join("copy").exists());
        remove(&root.join("a/x")).unwrap();
        assert!(!root.join("a/x").exists());
    }
}
