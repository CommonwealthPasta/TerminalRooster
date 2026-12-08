//! Programs TerminalRooster downloads for itself on Windows (its own bash,
//! Neovim), so people needn't install anything system-wide.
//!
//! A pinned release file is downloaded with Windows' own `curl.exe`, checked
//! against the hash its release publishes and unpacked with Windows' own
//! `tar.exe` into the local data directory. Nothing downloaded runs during
//! the install.
//!
//! Single files (dictation's speech models, opam) are fetched the same way
//! on every platform, with the system's `curl` outside Windows.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use sha2::{Digest, Sha256, Sha512};

/// A pinned release file.
pub(crate) struct Asset {
    pub url: &'static str,
    pub hash: Hash,
    pub size: u64,
}

/// The hash a release publishes for a file, in lowercase hex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hash {
    Sha256(&'static str),
    /// What Microsoft publishes for .NET.
    Sha512(&'static str),
}

impl Hash {
    fn hex(self) -> &'static str {
        match self {
            Hash::Sha256(h) | Hash::Sha512(h) => h,
        }
    }

    /// Whether it is what its kind of hash looks like, for tests of pinned
    /// assets.
    #[cfg(test)]
    pub(crate) fn well_formed(self) -> bool {
        let len = match self {
            Hash::Sha256(_) => 64,
            Hash::Sha512(_) => 128,
        };
        let hex = self.hex();
        hex.len() == len && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }
}

/// `file`'s hash of the kind `like` is, in lowercase hex.
fn hash_file(like: Hash, file: &Path) -> std::io::Result<String> {
    fn digest<D: Digest>(file: &Path) -> std::io::Result<String> {
        let mut f = std::fs::File::open(file)?;
        let mut hasher = D::new();
        let mut buf = vec![0; 1 << 20];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }
    match like {
        Hash::Sha256(_) => digest::<Sha256>(file),
        Hash::Sha512(_) => digest::<Sha512>(file),
    }
}

/// Install steps, reported while an install runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Downloading { done: u64, total: u64 },
    Verifying,
    Unpacking,
}

impl std::fmt::Display for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const MB: u64 = 1_000_000;
        match self {
            // A small download would be "0 of 0 MB" all along.
            Progress::Downloading { done, total } if *total < 2 * MB => {
                write!(f, "Downloading… {} of {} kB", done / 1000, total / 1000)
            }
            Progress::Downloading { done, total } => write!(f, "Downloading… {} of {} MB", done / MB, total / MB),
            Progress::Verifying => f.write_str("Checking the download…"),
            Progress::Unpacking => f.write_str("Unpacking… (this takes a few seconds)"),
        }
    }
}

/// How an archive holds its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    /// Its top level is what goes into the install folder (Git for Windows).
    Flat,
    /// It holds one folder, which becomes the install folder (Neovim's zips).
    SingleFolder,
}

/// `name` in the local (not roaming: these are large) data directory,
/// `%LOCALAPPDATA%\TerminalRooster\data\<name>`, or in `TERMINALROOSTER_DATA_DIR`.
pub(crate) fn local_data_subdir(name: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(crate::paths::DATA_DIR_ENV) {
        return Some(PathBuf::from(dir).join(name));
    }
    directories::ProjectDirs::from("", "", crate::paths::APP_DIR).map(|d| d.data_local_dir().join(name))
}

/// Downloads `asset`, checks it and unpacks it into `dir`, replacing what
/// was there. Blocks for as long as the download takes, so run it on its
/// own thread.
pub(crate) fn install(asset: &Asset, dir: &Path, layout: Layout, progress: &dyn Fn(Progress)) -> crate::Result<()> {
    imp::install(asset, dir, layout, progress)
}

/// Downloads `asset`, a single file, to `to` and checks it, replacing what
/// was there. A download that fails or is damaged leaves nothing behind.
/// Blocks for as long as the download takes, so run it on its own thread.
pub(crate) fn fetch(asset: &Asset, to: &Path, progress: &dyn Fn(Progress)) -> crate::Result<()> {
    let parent = to.parent().ok_or(crate::Error::NoDataDir)?;
    std::fs::create_dir_all(parent)?;
    let name = to.file_name().ok_or(crate::Error::NoDataDir)?.to_string_lossy();
    let partial = parent.join(format!("{name}.download"));
    let _ = std::fs::remove_file(&partial);
    let result = download(asset, &partial, progress)
        .and_then(|()| {
            progress(Progress::Verifying);
            verify(asset, &partial)
        })
        .and_then(|()| Ok(std::fs::rename(&partial, to)?));
    let _ = std::fs::remove_file(&partial);
    result
}

/// curl: Windows' own, never a same-named program earlier on PATH; the
/// system's elsewhere.
fn curl() -> crate::Result<Command> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new(imp::system_tool("curl.exe")?);
        cmd.creation_flags(crate::session::shell::CREATE_NO_WINDOW);
        Ok(cmd)
    }
    #[cfg(not(windows))]
    Ok(Command::new("curl"))
}

fn download(asset: &Asset, to: &Path, progress: &dyn Fn(Progress)) -> crate::Result<()> {
    let total = asset.size;
    progress(Progress::Downloading { done: 0, total });
    let mut child = curl()?
        .args(["--fail", "--location", "--silent", "--show-error", "--retry", "3", "--output"])
        .arg(to)
        .arg(asset.url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                crate::Error::Invalid("downloading needs curl, which isn't installed".into())
            }
            _ => e.into(),
        })?;
    // curl only writes a line on error, so stderr cannot fill up meanwhile.
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let done = std::fs::metadata(to).map_or(0, |m| m.len());
        progress(Progress::Downloading { done, total });
        std::thread::sleep(Duration::from_millis(250));
    };
    if status.success() {
        return Ok(());
    }
    let mut err = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut err);
    }
    Err(crate::Error::Invalid(format!("download failed: {}", err.trim().trim_start_matches("curl: "))))
}

fn verify(asset: &Asset, file: &Path) -> crate::Result<()> {
    let got = hash_file(asset.hash, file)?;
    if got == asset.hash.hex() {
        Ok(())
    } else {
        tracing::warn!(url = asset.url, expected = asset.hash.hex(), got, "download has the wrong hash");
        Err(crate::Error::Invalid("the download is damaged or was changed (its hash does not match)".into()))
    }
}

/// The archive's file name ending, which also says how to unpack it.
fn archive_ext(url: &str) -> Option<&'static str> {
    [".tar.bz2", ".tar.xz", ".zip"].into_iter().find(|ext| url.ends_with(ext))
}

/// Moves what was unpacked into `staging` to `dir`, replacing `dir`.
fn promote(staging: &Path, dir: &Path, layout: Layout) -> crate::Result<()> {
    let from = match layout {
        Layout::Flat => staging.to_path_buf(),
        Layout::SingleFolder => {
            let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(staging)?.collect::<Result<_, _>>()?;
            match entries.as_slice() {
                [only] if only.file_type()?.is_dir() => only.path(),
                _ => return Err(crate::Error::Invalid("the download is not laid out as expected".into())),
            }
        }
    };
    // Leftovers of an install that stopped half way, or an older version.
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::rename(&from, dir)?;
    Ok(())
}

#[cfg(not(windows))]
mod imp {
    use super::{Asset, Layout, Progress};

    pub(super) fn install(_: &Asset, _: &std::path::Path, _: Layout, _: &dyn Fn(Progress)) -> crate::Result<()> {
        Err(crate::Error::Invalid("Terminal Rooster only installs programs for itself on Windows".into()))
    }
}

#[cfg(windows)]
mod imp {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::{Asset, Layout, Progress, archive_ext, download, promote, verify};
    use crate::Error;
    use crate::session::shell::CREATE_NO_WINDOW;

    pub(super) fn install(asset: &Asset, dir: &Path, layout: Layout, progress: &dyn Fn(Progress)) -> crate::Result<()> {
        let parent = dir.parent().ok_or(Error::NoDataDir)?;
        let name = dir.file_name().ok_or(Error::NoDataDir)?.to_string_lossy();
        let ext = archive_ext(asset.url).ok_or_else(|| Error::Invalid(format!("unknown archive: {}", asset.url)))?;
        // Found out before the download, not after it.
        if ext == ".tar.xz" && !reads_xz(&tar_version()?) {
            return Err(Error::Invalid("Windows' tar here can't unpack this download (a .tar.xz file)".into()));
        }
        std::fs::create_dir_all(parent)?;
        let archive = parent.join(format!("{name}-download{ext}"));
        let staging = parent.join(format!("{name}-unpacking"));
        let _ = std::fs::remove_file(&archive);
        let _ = std::fs::remove_dir_all(&staging);

        let result = download(asset, &archive, progress)
            .and_then(|()| {
                progress(Progress::Verifying);
                verify(asset, &archive)
            })
            .and_then(|()| {
                progress(Progress::Unpacking);
                std::fs::create_dir_all(&staging)?;
                unpack(&archive, ext, &staging)
            })
            .and_then(|()| promote(&staging, dir, layout));
        let _ = std::fs::remove_file(&archive);
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    /// Windows' own tools, never a same-named program earlier on PATH.
    pub(super) fn system_tool(exe: &str) -> crate::Result<PathBuf> {
        let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let path = root.join("System32").join(exe);
        if path.is_file() {
            Ok(path)
        } else {
            Err(Error::Invalid(format!("{} not found (it comes with Windows 10 1803 and newer)", path.display())))
        }
    }

    /// What Windows' tar says of itself: its version, and the libraries
    /// it was built with.
    fn tar_version() -> crate::Result<String> {
        let out = Command::new(system_tool("tar.exe")?)
            .arg("--version")
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Whether a tar that says `version` of itself reads `.tar.xz` files:
    /// it does when built with the library for them, which not every
    /// Windows' tar is.
    pub(super) fn reads_xz(version: &str) -> bool {
        version.contains("liblzma")
    }

    fn unpack(archive: &Path, ext: &str, into: &Path) -> crate::Result<()> {
        // Windows' tar (bsdtar) also reads zip files, and finds out itself
        // how a tar file is compressed.
        let mode = if ext == ".tar.bz2" { "-xjf" } else { "-xf" };
        let out = Command::new(system_tool("tar.exe")?)
            .arg(mode)
            .arg(archive)
            .arg("-C")
            .arg(into)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            let first = err.lines().next().unwrap_or("").trim();
            Err(Error::Invalid(format!("unpacking failed: {first}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SHA-256 of "abc" from FIPS 180-2.
    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn a_download_is_checked_against_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("download");
        std::fs::write(&file, "abc").unwrap();
        assert!(verify(&Asset { url: "", hash: Hash::Sha256(ABC_SHA256), size: 3 }, &file).is_ok());
        let wrong = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ae";
        assert!(verify(&Asset { url: "", hash: Hash::Sha256(wrong), size: 3 }, &file).is_err());
    }

    #[test]
    fn a_fetched_file_lands_only_when_its_hash_matches() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        std::fs::write(&source, "abc").unwrap();
        // curl reads file:// URLs, so this needs no network.
        let path = source.display().to_string().replace('\\', "/");
        let url: &'static str = format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" }).leak();
        let to = dir.path().join("models").join("model.bin");

        let wrong = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ae";
        assert!(fetch(&Asset { url, hash: Hash::Sha256(wrong), size: 3 }, &to, &|_| {}).is_err());
        assert!(!to.exists(), "a damaged download is not kept");
        assert!(!dir.path().join("models").join("model.bin.download").exists());

        fetch(&Asset { url, hash: Hash::Sha256(ABC_SHA256), size: 3 }, &to, &|_| {}).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "abc");
    }

    #[cfg(windows)]
    #[test]
    fn a_tar_without_xz_is_told_from_one_with_it() {
        let with = "bsdtar 3.8.9 - libarchive 3.8.9 zlib/1.2.13.1-motley liblzma/5.8.3 bz2lib/1.0.8 libzstd/1.5.7";
        assert!(imp::reads_xz(with));
        assert!(!imp::reads_xz("bsdtar 3.5.2 - libarchive 3.5.2 zlib/1.2.5.f-ipp"));
        assert!(!imp::reads_xz(""));
    }

    #[test]
    fn progress_is_told_in_a_unit_that_shows_it() {
        let downloading = |done, total| Progress::Downloading { done, total }.to_string();
        assert_eq!(downloading(5_500_000, 12_624_741), "Downloading… 5 of 12 MB");
        assert_eq!(downloading(120_000, 378_251), "Downloading… 120 of 378 kB");
    }

    #[test]
    fn archives_are_known_by_their_ending() {
        assert_eq!(archive_ext("https://x/Git-2.56.1-64-bit.tar.bz2"), Some(".tar.bz2"));
        assert_eq!(archive_ext("https://x/nvim-win64.zip"), Some(".zip"));
        assert_eq!(archive_ext("https://x/ghc-9.10.3-x86_64-unknown-mingw32.tar.xz"), Some(".tar.xz"));
        assert_eq!(archive_ext("https://x/setup.exe"), None);
    }

    #[test]
    fn files_are_hashed_the_way_their_release_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("abc.txt");
        std::fs::write(&file, "abc").unwrap();
        // FIPS 180-2's examples.
        let sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let sha512 = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                      2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
        assert_eq!(hash_file(Hash::Sha256(""), &file).unwrap(), sha256);
        assert_eq!(hash_file(Hash::Sha512(""), &file).unwrap(), sha512);
        assert!(Hash::Sha256(sha256).well_formed() && Hash::Sha512(sha512).well_formed());
        assert!(!Hash::Sha512(sha256).well_formed(), "too short");
        assert!(!Hash::Sha256("BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD").well_formed());
    }

    #[test]
    fn a_flat_archive_becomes_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let (staging, dir) = (root.path().join("x-unpacking"), root.path().join("x"));
        std::fs::create_dir_all(staging.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("old")).unwrap();
        promote(&staging, &dir, Layout::Flat).unwrap();
        assert!(dir.join("bin").is_dir());
        assert!(!dir.join("old").exists(), "what was there is replaced");
        assert!(!staging.exists());
    }

    #[test]
    fn an_archive_with_one_folder_has_that_folder_moved() {
        let root = tempfile::tempdir().unwrap();
        let (staging, dir) = (root.path().join("nvim-unpacking"), root.path().join("nvim"));
        std::fs::create_dir_all(staging.join("nvim-win64").join("bin")).unwrap();
        std::fs::write(staging.join("nvim-win64").join("bin").join("nvim.exe"), "").unwrap();
        promote(&staging, &dir, Layout::SingleFolder).unwrap();
        assert!(dir.join("bin").join("nvim.exe").is_file());

        // Anything else is refused, and nothing is replaced.
        std::fs::create_dir_all(staging.join("a")).unwrap();
        std::fs::create_dir_all(staging.join("b")).unwrap();
        assert!(promote(&staging, &dir, Layout::SingleFolder).is_err(), "two folders");
        assert!(dir.join("bin").join("nvim.exe").is_file());
        let lone_file = root.path().join("f-unpacking");
        std::fs::create_dir_all(&lone_file).unwrap();
        std::fs::write(lone_file.join("readme.txt"), "").unwrap();
        assert!(promote(&lone_file, &root.path().join("f"), Layout::SingleFolder).is_err(), "a file");
    }
}
