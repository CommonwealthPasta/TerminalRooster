//! Moving and copying files and folders into a folder, and renaming them,
//! for the Files tab.
//!
//! Nothing is replaced: an entry whose name is taken in the folder stays
//! where it is, and says so.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::file_delete::for_good as remove;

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

/// Names `path` `name`, in the folder it is in, returning where it is now.
pub fn rename(path: &Path, name: &str) -> Result<PathBuf, String> {
    let to = renamed(path, name)?;
    match rename_unless_taken(path, &to) {
        Ok(()) => Ok(to),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(format!("{} already exists", name.trim())),
        Err(e) => Err(e.to_string()),
    }
}

/// Where `path` is once it is named `name`: in the same folder, so the name
/// can't go through others.
pub fn renamed(path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    let mut parts = Path::new(name).components();
    let plain = matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None));
    // A `.` after a separator isn't among the parts (`x/.`), so separators
    // are looked for too.
    let kept = plain && !name.contains(std::path::is_separator) && !changed_by_system(name);
    match path.parent() {
        Some(dir) if kept => Ok(dir.join(name)),
        _ => Err("Not a name".into()),
    }
}

/// Whether the system would give something named `name` another name:
/// Windows drops the dots and spaces a name ends with, so the name asked for
/// is then not the name on disk.
pub fn changed_by_system(name: &str) -> bool {
    cfg!(windows) && name.ends_with(['.', ' '])
}

/// Renames `from` to `to`, unless something else has that name. Where names
/// ignore case, `to` may be `from` in other letters, which is no one else's.
pub(crate) fn rename_unless_taken(from: &Path, to: &Path) -> io::Result<()> {
    // What is at a name that differs in more than case is something else,
    // or another name of the same file (a hard link), which the systems let
    // through as the file itself: both names stay, and it "went well".
    let lower = |path: &Path| path.file_name().map(|n| n.to_string_lossy().to_lowercase());
    if lower(from) != lower(to) && to.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    respell_unless_taken(from, to)
}

/// [`rename_unless_taken`] for names alike but for their case.
#[cfg(unix)]
fn respell_unless_taken(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    // `rename` would replace a file there, or an empty folder.
    if let Ok(there) = to.symlink_metadata() {
        let itself = from.symlink_metadata().is_ok_and(|f| f.dev() == there.dev() && f.ino() == there.ino());
        if !itself {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
    }
    std::fs::rename(from, to)
}

/// [`rename_unless_taken`] for names alike but for their case: the system
/// refuses a taken name by itself, and knows when `to` is `from` in other
/// letters.
#[cfg(windows)]
fn respell_unless_taken(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: both are NUL-terminated and live through the call.
    // No flags: not onto what is there, and not to another drive.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `path` as the system takes it, ending in a NUL. Past the old limit on a
/// path's length it has to be whole and marked as long (`\\?\`), which std
/// does for its own calls.
#[cfg(windows)]
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    /// What the system takes without the mark, with room for a file name.
    const SHORT: usize = 248;
    let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.len() >= SHORT && !wide.starts_with(&units(r"\\?\")) {
        let whole: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
        // A share (`\\host\share`) has a long form of its own.
        wide = match whole.strip_prefix(units(r"\\").as_slice()) {
            Some(share) => [units(r"\\?\UNC\").as_slice(), share].concat(),
            None => [units(r"\\?\").as_slice(), &whole].concat(),
        };
    }
    wide.push(0);
    Ok(wide)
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
    fn entries_are_renamed_where_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/deep/lib.rs"), "l").unwrap();
        std::fs::write(root.join("notes.md"), "n").unwrap();

        assert_eq!(rename(&root.join("notes.md"), " todo.md "), Ok(root.join("todo.md")));
        assert_eq!(std::fs::read_to_string(root.join("todo.md")).unwrap(), "n");
        assert!(!root.join("notes.md").exists());
        // A folder, with what is in it; and a file inside a folder stays in it.
        assert_eq!(rename(&root.join("src"), "lib"), Ok(root.join("lib")));
        assert_eq!(rename(&root.join("lib/deep/lib.rs"), "main.rs"), Ok(root.join("lib/deep/main.rs")));
        assert_eq!(std::fs::read_to_string(root.join("lib/deep/main.rs")).unwrap(), "l");
        assert!(rename(&root.join("gone"), "here").is_err());
    }

    #[test]
    fn a_taken_name_is_not_renamed_over() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["src", "empty", "full"] {
            std::fs::create_dir(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("full/kept"), "").unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        std::fs::write(root.join("b.txt"), "b").unwrap();

        assert_eq!(rename(&root.join("a.txt"), "b.txt"), Err("b.txt already exists".into()));
        assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "b");
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");
        assert_eq!(rename(&root.join("a.txt"), "empty"), Err("empty already exists".into()), "a folder");
        assert_eq!(rename(&root.join("src"), "empty"), Err("empty already exists".into()), "an empty folder");
        assert_eq!(rename(&root.join("src"), "full"), Err("full already exists".into()));
        assert_eq!(rename(&root.join("src"), "a.txt"), Err("a.txt already exists".into()), "a file");
        assert!(root.join("src").is_dir() && root.join("empty").is_dir() && root.join("full/kept").is_file());
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");
    }

    #[test]
    fn another_name_of_the_same_file_is_taken_too() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        // Where files can't have two names, there is nothing to tell apart.
        if std::fs::hard_link(root.join("a.txt"), root.join("b.txt")).is_err() {
            return;
        }
        assert_eq!(rename(&root.join("a.txt"), "b.txt"), Err("b.txt already exists".into()));
        assert!(root.join("a.txt").is_file() && root.join("b.txt").is_file());
    }

    /// The names in `dir`, as they are spelled on disk.
    fn spelled(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn only_the_case_of_a_name_can_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("readme.md"), "r").unwrap();
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/a"), "").unwrap();

        // Where names ignore case, README.md "is there" already: as itself.
        assert_eq!(rename(&root.join("readme.md"), "README.md"), Ok(root.join("README.md")));
        assert_eq!(rename(&root.join("docs"), "Docs"), Ok(root.join("Docs")));
        assert_eq!(spelled(root), ["Docs", "README.md"]);
        assert_eq!(std::fs::read_to_string(root.join("README.md")).unwrap(), "r");
        assert!(root.join("Docs/a").is_file());
    }

    #[test]
    fn a_new_name_stays_in_the_folder() {
        let path = Path::new("/r/src/lib.rs");
        assert_eq!(renamed(path, "main.rs"), Ok(PathBuf::from("/r/src/main.rs")));
        assert_eq!(renamed(path, "  .env "), Ok(PathBuf::from("/r/src/.env")));
        for bad in ["", "  ", ".", "..", "../x", "deep/x", "x/", "/x", "x/."] {
            assert_eq!(renamed(path, bad), Err("Not a name".into()), "{bad:?}");
        }
        #[cfg(windows)]
        for bad in [r"deep\x", r"C:\x", "C:x", r"\x", r"x\", r"x\.", "README.", "x.. "] {
            assert!(renamed(path, bad).is_err(), "{bad:?}");
        }
        // Only Windows drops a dot at the end.
        assert_eq!(renamed(path, "README.").is_ok(), !cfg!(windows));
    }

    /// A path too long for the system's old limit, which std's own calls get around.
    #[test]
    fn a_long_path_is_renamed_too() {
        let dir = tempfile::tempdir().unwrap();
        let mut deep = dir.path().to_path_buf();
        while deep.as_os_str().len() < 300 {
            deep.push("a-folder-with-a-long-name-in-a-long-path");
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("a.txt"), "a").unwrap();
        std::fs::write(deep.join("b.txt"), "b").unwrap();
        assert_eq!(rename(&deep.join("a.txt"), "c.txt"), Ok(deep.join("c.txt")));
        assert_eq!(std::fs::read_to_string(deep.join("c.txt")).unwrap(), "a");
        assert_eq!(rename(&deep.join("c.txt"), "b.txt"), Err("b.txt already exists".into()));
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
    }
}
