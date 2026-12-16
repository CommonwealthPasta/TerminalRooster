//! The Recycle Bin, through the shell's own file operation (what Explorer
//! deletes with).
//!
//! Told to show nothing, the shell deletes for good what the bin can't take,
//! without a word: what is on a drive that has no bin (a network share, a
//! WSL folder), and what is bigger than the bin. So the delete is watched:
//!
//! - Before it deletes an item, the shell says whether it means to bin it.
//!   An item it doesn't stops the whole delete, with nothing gone yet. That
//!   is a drive without a bin, and a folder too big for the bin, which the
//!   shell deletes file by file.
//! - Of a single file too big for the bin, the shell only says once it is
//!   gone that it is not in the bin. So a file gets a spare name first (a
//!   hard link beside it), under which it is still there, and is put back.

use std::cell::Cell;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::E_ABORT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_ACCESSDENIED_READONLY, COPYENGINE_E_RECYCLE_BIN_NOT_FOUND,
    COPYENGINE_E_RECYCLE_FORCE_NUKE, COPYENGINE_E_RECYCLE_PATH_TOO_LONG, COPYENGINE_E_RECYCLE_SIZE_TOO_BIG,
    COPYENGINE_E_REQUIRES_ELEVATION, COPYENGINE_E_SHARING_VIOLATION_SRC, FOF_NO_UI, FOFX_ADDUNDORECORD,
    FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::core::{ComObject, Error, HRESULT, PCWSTR, Ref, Result, implement};

use crate::file_delete::{Gone, Kept};

/// Why the bin takes nothing from some places, and not everything.
const NO_ROOM: &str = "there is none on its drive, or it is too big";

/// Moves `path` (a file, or a folder and all in it) to the Recycle Bin, or
/// says why it is still where it was. Waits for the shell, so call it on a
/// thread.
pub fn take(path: &Path) -> std::result::Result<Gone, Kept> {
    let name = shell_name(path).map_err(|e| Kept::Failed(e.to_string()))?;
    // Not for a link: it is what goes, and it is never too big.
    let spare = path.symlink_metadata().is_ok_and(|m| m.is_file()).then(|| Spare::of(path)).flatten();
    // Before anything of the shell's, so it ends after all of that is let go.
    let _com = Com::start();
    let watch = ComObject::new(Watch::default());
    let sink: IFileOperationProgressSink = watch.to_interface();
    // SAFETY: plain calls into the shell on a thread where it was started;
    // `name` ends in a NUL and lives through the call that reads it.
    let performed = unsafe {
        let delete = || -> Result<()> {
            let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            // Nothing is shown; the delete can be undone from Explorer.
            operation.SetOperationFlags(FOF_NO_UI | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD)?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
            operation.DeleteItem(&item, &sink)?;
            operation.PerformOperations()?;
            // Stopped without a reason for the item.
            if operation.GetAnyOperationsAborted()?.as_bool() { Err(E_ABORT.into()) } else { Ok(()) }
        };
        delete()
    };
    // What happened to the item says more than how the operation ended.
    if watch.for_good.get() {
        return Err(Kept::NoBin(NO_ROOM.into()));
    }
    if let Some(code) = watch.failed.get() {
        return Err(kept(code));
    }
    performed.map_err(|e| kept(e.code()))?;
    // The shell's word that it went well is not taken for it: what is still
    // there was not deleted.
    if path.symlink_metadata().is_ok() {
        return Err(Kept::Failed("the system left it where it is".into()));
    }
    // Gone, but not into the bin as far as the shell said: it was too big for it.
    if watch.binned.get() != Some(true) {
        return match spare {
            Some(spare) => spare.put_back(path).map_err(Kept::Failed).and(Err(Kept::NoBin(NO_ROOM.into()))),
            None => Ok(Gone::ForGood),
        };
    }
    Ok(Gone::Binned)
}

/// A second name for a file, beside it, while the shell may delete the file
/// for good: under it the file is still there, to be put back. Taken away
/// again when dropped.
struct Spare(Option<PathBuf>);

impl Spare {
    /// `None` where a file can't have two names (FAT), or its folder can't
    /// be written to.
    fn of(file: &Path) -> Option<Spare> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let link = file.with_file_name(format!(".kept-{:x}-{now:x}", std::process::id()));
        std::fs::hard_link(file, &link).ok()?;
        Some(Spare(Some(link)))
    }

    /// Gives the file its own name back. If something else has that name by
    /// now, the file keeps the spare one, and the error says so.
    fn put_back(mut self, file: &Path) -> std::result::Result<(), String> {
        let Some(link) = self.0.take() else { return Ok(()) };
        crate::file_moves::rename_unless_taken(&link, file)
            .map_err(|e| format!("it was deleted, and is kept as {}: {e}", link.display()))
    }
}

impl Drop for Spare {
    fn drop(&mut self) {
        if let Some(link) = &self.0 {
            let _ = std::fs::remove_file(link);
        }
    }
}

/// The shell on this thread, until dropped.
pub struct Com {
    started: bool,
}

impl Com {
    pub fn start() -> Com {
        // SAFETY: balanced by `CoUninitialize` in `drop` when it succeeds (it
        // fails on a thread that runs the shell another way, which is fine).
        Com { started: unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok() }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.started {
            // SAFETY: this thread started it.
            unsafe { CoUninitialize() };
        }
    }
}

/// `path` as the shell takes it, ending in a NUL: whole, with backslashes,
/// and without the mark of a long path (`\\?\`), which it doesn't know.
fn shell_name(path: &Path) -> std::io::Result<Vec<u16>> {
    let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let whole: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
    let mut name =
        match (whole.strip_prefix(units(r"\\?\UNC\").as_slice()), whole.strip_prefix(units(r"\\?\").as_slice())) {
            (Some(share), _) => [units(r"\\").as_slice(), share].concat(),
            (None, Some(plain)) => plain.to_vec(),
            (None, None) => whole,
        };
    name.push(0);
    Ok(name)
}

/// Why the shell didn't delete something, in a few words: whether it is the
/// bin that can't take it, or deleting it at all that failed.
fn kept(code: HRESULT) -> Kept {
    /// The codes of the shell's file operations, which the system has no words for.
    const SHELL: u32 = 0x8027_0000;
    Kept::Failed(match code {
        COPYENGINE_E_RECYCLE_FORCE_NUKE
        | COPYENGINE_E_RECYCLE_SIZE_TOO_BIG
        | COPYENGINE_E_RECYCLE_PATH_TOO_LONG
        | COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => return Kept::NoBin(NO_ROOM.into()),
        COPYENGINE_E_SHARING_VIOLATION_SRC => "it is in use".into(),
        COPYENGINE_E_ACCESS_DENIED_SRC | COPYENGINE_E_ACCESSDENIED_READONLY | COPYENGINE_E_REQUIRES_ELEVATION => {
            "access is denied".into()
        }
        E_ABORT => "the system stopped it".into(),
        code if code.0 as u32 & 0xFFFF_0000 == SHELL => format!("the system refused ({:#010x})", code.0),
        code => Error::from(code).message().trim_end_matches(['.', ' ', '\r', '\n']).to_owned(),
    })
}

/// Watches the shell delete an item.
#[implement(IFileOperationProgressSink)]
#[derive(Default)]
struct Watch {
    /// The shell was about to delete it for good, and was stopped.
    for_good: Cell<bool>,
    /// Why it wasn't deleted.
    failed: Cell<Option<HRESULT>>,
    /// Whether the item asked for went into the bin, once it is gone.
    binned: Cell<Option<bool>>,
}

#[allow(non_snake_case)] // The shell's names.
impl IFileOperationProgressSink_Impl for Watch_Impl {
    fn PreDeleteItem(&self, flags: u32, _item: Ref<'_, IShellItem>) -> Result<()> {
        // The shell says of each item whether it goes to the bin. One that
        // doesn't stops the whole delete, before anything is gone.
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.for_good.set(true);
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _flags: u32,
        _item: Ref<'_, IShellItem>,
        result: HRESULT,
        in_bin: Ref<'_, IShellItem>,
    ) -> Result<()> {
        if result.is_err() {
            if self.failed.get().is_none() {
                self.failed.set(Some(result));
            }
        } else if self.binned.get().is_none() {
            // The first item told of is the one asked for. What went into
            // the bin is an item there now.
            self.binned.set(Some(in_bin.is_some()));
        }
        Ok(())
    }

    // The rest of what the shell reports is not about deleting.
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _result: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _flags: u32, _item: Ref<'_, IShellItem>, _name: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _flags: u32,
        _item: Ref<'_, IShellItem>,
        _name: &PCWSTR,
        _result: HRESULT,
        _new: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _flags: u32,
        _item: Ref<'_, IShellItem>,
        _folder: Ref<'_, IShellItem>,
        _name: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _flags: u32,
        _item: Ref<'_, IShellItem>,
        _folder: Ref<'_, IShellItem>,
        _name: &PCWSTR,
        _result: HRESULT,
        _new: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _flags: u32,
        _item: Ref<'_, IShellItem>,
        _folder: Ref<'_, IShellItem>,
        _name: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _flags: u32,
        _item: Ref<'_, IShellItem>,
        _folder: Ref<'_, IShellItem>,
        _name: &PCWSTR,
        _result: HRESULT,
        _new: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _flags: u32, _folder: Ref<'_, IShellItem>, _name: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _flags: u32,
        _folder: Ref<'_, IShellItem>,
        _name: &PCWSTR,
        _template: &PCWSTR,
        _attributes: u32,
        _result: HRESULT,
        _new: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _total: u32, _so_far: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(path: &str) -> String {
        let name = shell_name(Path::new(path)).unwrap();
        assert_eq!(name.last(), Some(&0));
        String::from_utf16(&name[..name.len() - 1]).unwrap()
    }

    #[test]
    fn the_shell_gets_plain_whole_paths() {
        assert_eq!(named(r"C:\project\src\lib.rs"), r"C:\project\src\lib.rs");
        assert_eq!(named("C:/project/src/lib.rs"), r"C:\project\src\lib.rs", "as project folders may be typed");
        assert_eq!(named(r"\\?\C:\project\lib.rs"), r"C:\project\lib.rs");
        assert_eq!(named(r"\\?\UNC\host\share\lib.rs"), r"\\host\share\lib.rs");
        assert_eq!(named(r"\\host\share\lib.rs"), r"\\host\share\lib.rs");
    }

    #[test]
    fn a_spare_name_keeps_a_file_that_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "kept").unwrap();
        let names = || std::fs::read_dir(dir.path()).unwrap().count();
        let text = || std::fs::read_to_string(&file).unwrap();

        // Not needed after all: taken away again.
        drop(Spare::of(&file).unwrap());
        assert_eq!((names(), text().as_str()), (1, "kept"));

        let spare = Spare::of(&file).unwrap();
        assert_eq!(names(), 2);
        std::fs::remove_file(&file).unwrap();
        spare.put_back(&file).unwrap();
        assert_eq!((names(), text().as_str()), (1, "kept"), "back under its own name");

        // Its name was taken meanwhile: it keeps the spare one, and nothing is replaced.
        let spare = Spare::of(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, "new").unwrap();
        let said = spare.put_back(&file).unwrap_err();
        assert!(said.contains(".kept-"), "{said}");
        assert_eq!((names(), text().as_str()), (2, "new"));
    }

    #[test]
    fn failures_are_said_in_a_few_words() {
        let failed = |words: &str| Kept::Failed(words.into());
        assert_eq!(kept(COPYENGINE_E_SHARING_VIOLATION_SRC), failed("it is in use"));
        assert_eq!(kept(HRESULT(0x8027_00FF_u32 as i32)), failed("the system refused (0x802700ff)"));
        // Only the bin's own refusals leave deleting for good to offer.
        assert_eq!(kept(COPYENGINE_E_RECYCLE_SIZE_TOO_BIG), Kept::NoBin(NO_ROOM.into()));
        // The system's own words, without its full stop.
        let Kept::Failed(not_found) = kept(HRESULT(0x8007_0002_u32 as i32)) else { panic!("not the bin's") };
        assert!(!not_found.is_empty() && !not_found.ends_with('.'), "{not_found:?}");
    }
}
