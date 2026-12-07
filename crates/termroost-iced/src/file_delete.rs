//! Deleting files and folders, for the Files tab: into the system's bin,
//! where they can be had back, or for good when the bin doesn't take them
//! and the user says so.
//!
//! Deleting for good is also for what the Files tab made itself: a copy
//! that failed half way, and the original of a move to another drive.

use std::io;
use std::path::Path;

/// What the system calls where deleted files go.
pub const BIN: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// Where something deleted went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// Into the system's bin (or it was gone already).
    Binned,
    /// For good.
    ForGood,
}

/// Why something is not in the bin, but still where it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// The bin can't take it, as there is none where it is, or it is too
    /// big for it: it can only be deleted for good.
    NoBin(String),
    /// It couldn't be deleted, as it couldn't be for good: it is in use, say.
    Failed(String),
}

/// Moves `path` (a file, or a folder and all in it) to the system's bin, or
/// says why it is still there. A link goes to the bin, not what it points
/// to. May take a while for a big folder, so call it on a thread.
///
/// What the bin can't take stays where it is. Only where that can't be seen
/// to (on Windows, see `recycle_bin`) may it be gone for good instead, which
/// is then said.
pub fn to_bin(path: &Path) -> Result<Gone, Kept> {
    // Gone meanwhile (agents delete files too): there is nothing left to
    // delete. Looked at before, not after: what the bin says of something
    // it made go is not to be taken for this.
    if path.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Ok(Gone::Binned);
    }
    bin(path)
}

#[cfg(windows)]
fn bin(path: &Path) -> Result<Gone, Kept> {
    crate::recycle_bin::take(path)
}

#[cfg(not(windows))]
fn bin(path: &Path) -> Result<Gone, Kept> {
    let why = |e| match e {
        trash::Error::Os { description, .. } | trash::Error::Unknown { description } => description,
        // Where the bin is a folder (Linux, the BSDs).
        #[cfg(not(target_os = "macos"))]
        trash::Error::FileSystem { source, .. } => source.to_string(),
        trash::Error::CouldNotAccess { .. } | trash::Error::CanonicalizePath { .. } => "it can't be found".into(),
        trash::Error::TargetedRoot => "it is a whole drive".into(),
        other => format!("{other:?}"),
    };
    // What the bin refuses is nearly always what it has no place for (a
    // drive it can't make its folder on), and it doesn't say which it was.
    trash::delete(path).map(|()| Gone::Binned).map_err(|e| Kept::NoBin(why(e)))
}

/// Deletes a file, or a folder and all in it, for good. A link is deleted,
/// not what it points to.
pub fn for_good(path: &Path) -> io::Result<()> {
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
    fn files_and_whole_folders_are_deleted_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/y"), "y").unwrap();
        std::fs::write(root.join("x"), "x").unwrap();
        for_good(&root.join("x")).unwrap();
        assert!(!root.join("x").exists());
        for_good(&root.join("a")).unwrap();
        assert!(!root.join("a").exists());
        assert!(for_good(&root.join("gone")).is_err());
    }

    #[test]
    fn what_is_gone_already_needs_no_bin() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(to_bin(&dir.path().join("gone")), Ok(Gone::Binned));
    }

    /// What is in the real bin that came from `folder`.
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    fn binned_from(folder: &Path) -> Vec<trash::TrashItem> {
        let (Ok(folder), Ok(items)) = (folder.canonicalize(), trash::os_limited::list()) else { return Vec::new() };
        items.into_iter().filter(|i| i.original_parent.canonicalize().is_ok_and(|from| from == folder)).collect()
    }

    // The tests below use the real bin, so they only run when asked to:
    // `cargo test -p termroost-iced -- --ignored the_real_bin`. What they
    // put there they take out again.

    #[test]
    #[ignore = "puts files in the system's real bin (and takes them out again)"]
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    fn the_real_bin_takes_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("folder/deep")).unwrap();
        std::fs::write(root.join("folder/deep/y"), "y").unwrap();
        std::fs::write(root.join("x.txt"), "x").unwrap();
        // One that can't be written to goes too.
        std::fs::write(root.join("locked.txt"), "l").unwrap();
        let mut locked = root.join("locked.txt").metadata().unwrap().permissions();
        locked.set_readonly(true);
        std::fs::set_permissions(root.join("locked.txt"), locked).unwrap();

        let went = ["x.txt", "folder", "locked.txt"].map(|name| to_bin(&root.join(name)));
        // Taken out again before anything is checked: a failure leaves nothing there.
        let binned = binned_from(root);
        let mut names: Vec<String> = binned.iter().map(|i| i.name.to_string_lossy().into_owned()).collect();
        names.sort();
        let purged = trash::os_limited::purge_all(binned);

        assert_eq!(went, [Ok(Gone::Binned), Ok(Gone::Binned), Ok(Gone::Binned)]);
        assert_eq!(names, ["folder", "locked.txt", "x.txt"], "they can be had back");
        purged.unwrap();
        assert!(binned_from(root).is_empty());
        let left: Vec<_> = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(left.is_empty(), "nothing stays, nor a spare name: {left:?}");
    }

    /// A file of `len` bytes that takes no room on disk.
    #[cfg(windows)]
    fn sparse_file(path: &Path, len: u64) {
        let file = std::fs::File::create(path).unwrap();
        let marked = std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(path).output().unwrap();
        assert!(marked.status.success(), "{marked:?}");
        file.set_len(len).unwrap();
    }

    /// Windows deletes for good what is too big for the bin, with no
    /// warning, when asked to show nothing.
    #[test]
    #[ignore = "asks the system's real bin to take files too big for it"]
    #[cfg(windows)]
    fn the_real_bin_leaves_what_is_too_big_for_it() {
        /// More than a bin holds: it gets a part of its drive.
        const HUGE: u64 = 1 << 40;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("folder/deep")).unwrap();
        std::fs::write(root.join("folder/small.txt"), "s").unwrap();
        sparse_file(&root.join("folder/deep/huge.bin"), HUGE);
        sparse_file(&root.join("huge.bin"), HUGE);

        let went = [to_bin(&root.join("huge.bin")), to_bin(&root.join("folder"))];
        // Should the bin have taken them after all, they are taken out again.
        let _ = trash::os_limited::purge_all(binned_from(root));

        assert!(matches!(&went, [Err(Kept::NoBin(_)), Err(Kept::NoBin(_))]), "{went:?}");
        assert_eq!(root.join("huge.bin").metadata().unwrap().len(), HUGE, "the file is still there");
        assert_eq!(root.join("folder/deep/huge.bin").metadata().unwrap().len(), HUGE, "and the folder, whole");
        assert!(root.join("folder/small.txt").is_file());
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 2, "no spare names are left");
    }
}
