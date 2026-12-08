//! Neovim for TerminalRooster on Windows, for editing files in Neovim
//! without installing it system-wide.
//!
//! On request it downloads a pinned Neovim release (the official Windows
//! zip, which also holds `win32yank.exe` for the clipboard) and unpacks it
//! into the local data directory (see [`super::bundle`]), and with it a
//! few themes (see [`super::nvim_themes`]). Elsewhere Neovim comes from the
//! system's package manager.

use std::path::{Path, PathBuf};

pub use super::bundle::Progress;
use super::bundle::{self, Asset, Hash, Layout};

/// Whether TerminalRooster can install Neovim on this platform.
pub const SUPPORTED: bool = cfg!(windows);

/// The Neovim release it installs.
pub const NVIM_VERSION: &str = "0.12.6";

const X64: Asset = Asset {
    url: "https://github.com/neovim/neovim/releases/download/v0.12.6/nvim-win64.zip",
    hash: Hash::Sha256("4e12b7103b601ffc8f25954b4da100f339faa73dccb69a5b135e897fa3d893ed"),
    size: 12_624_741,
};

const ARM64: Asset = Asset {
    url: "https://github.com/neovim/neovim/releases/download/v0.12.6/nvim-win-arm64.zip",
    hash: Hash::Sha256("2e58d259ffcc6145e5112ea02330126c6b57da09087bb9265fb2fa9aa10b485c"),
    size: 13_188_877,
};

const ASSET: &Asset = if cfg!(target_arch = "aarch64") { &ARM64 } else { &X64 };

const FUGITIVE_REV: &str = "3b753cf8c6a4dcde6edee8827d464ba9b8c4a6f0";
const FUGITIVE: Asset = Asset {
    url: "https://github.com/tpope/vim-fugitive/archive/3b753cf8c6a4dcde6edee8827d464ba9b8c4a6f0.zip",
    hash: Hash::Sha256("223f733207e96eb204f93648d16fd952974f980ca11c2a08268fde3317673925"),
    size: 91_162,
};

/// Size of a fresh download, including the Git plugin.
pub fn download_size() -> u64 {
    ASSET.size + FUGITIVE.size
}

/// Downloads any missing parts of the managed editor and returns its executable.
pub fn install(progress: impl Fn(Progress)) -> crate::Result<PathBuf> {
    Install::EditorAndPlugin.run(&progress)
}

/// Where Neovim lives: `%LOCALAPPDATA%\TerminalRooster\data\nvim`, or `nvim`
/// in `TERMINALROOSTER_DATA_DIR`.
pub fn install_dir() -> Option<PathBuf> {
    bundle::local_data_subdir("nvim")
}

/// Written last, so a half-finished install is never mistaken for a full one.
const VERSION_FILE: &str = ".terminalrooster-nvim-version";

/// The installed `nvim.exe`, if the install finished.
pub fn installed() -> Option<PathBuf> {
    installed_in(&install_dir()?)
}

fn installed_in(dir: &Path) -> Option<PathBuf> {
    let exe = dir.join("bin").join("nvim.exe");
    (exe.is_file() && dir.join(VERSION_FILE).is_file()).then_some(exe)
}

// Neovim discovers packages here even with a user's own init.lua. Staging
// occurs beside `start`, outside the set of packages Neovim can load.
fn package_start(dir: &Path) -> PathBuf {
    dir.join("share/nvim/runtime/pack/terminalrooster/start")
}

fn has_fugitive(dir: &Path) -> bool {
    package_start(dir).join(format!("vim-fugitive-{FUGITIVE_REV}/plugin/fugitive.vim")).is_file()
}

pub fn needs_git_plugin() -> bool {
    SUPPORTED && install_dir().is_some_and(|dir| installed_in(&dir).is_some() && !has_fugitive(&dir))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    /// The explicit "Install and use" action in Settings.
    EditorAndPlugin,
    /// Only add Fugitive to an existing, marked installation.
    PluginOnly,
}

impl Install {
    pub fn download_size(self) -> u64 {
        match self {
            Self::EditorAndPlugin => download_size(),
            Self::PluginOnly => FUGITIVE.size,
        }
    }

    pub fn run(self, progress: &dyn Fn(Progress)) -> crate::Result<PathBuf> {
        let dir = install_dir().ok_or(crate::Error::NoDataDir)?;
        let new = installed_in(&dir).is_none();
        let done = self.run_in(&dir, ASSET, &FUGITIVE, progress);
        // Its themes come with a Neovim installed just now, whatever became
        // of the Git plugin. Neovim works without them, and the settings
        // offer them again.
        if new
            && installed_in(&dir).is_some()
            && let Err(e) = super::nvim_themes::install(progress)
        {
            tracing::warn!(error = %e, "Neovim is installed, its themes are not");
        }
        done
    }

    fn run_in(self, dir: &Path, editor: &Asset, plugin: &Asset, progress: &dyn Fn(Progress)) -> crate::Result<PathBuf> {
        let parent = dir.parent().ok_or(crate::Error::NoDataDir)?;
        std::fs::create_dir_all(parent)?;
        // Two app instances may start the migration at the same time.
        let lock = std::fs::File::options().create(true).truncate(false).write(true).open(parent.join("nvim.lock"))?;
        lock.lock()?;
        let exe = match installed_in(dir) {
            Some(exe) => exe,
            None if self == Self::PluginOnly => {
                return Err(crate::Error::Invalid("Terminal Rooster's Neovim is no longer installed".into()));
            }
            None => {
                bundle::install(editor, dir, Layout::SingleFolder, progress)?;
                let exe = dir.join("bin/nvim.exe");
                if !exe.is_file() {
                    return Err(crate::Error::Invalid("the download did not contain bin/nvim.exe".into()));
                }
                // A plugin download can be retried without downloading Neovim again.
                std::fs::write(dir.join(VERSION_FILE), NVIM_VERSION)?;
                exe
            }
        };
        if !has_fugitive(dir) {
            bundle::install(plugin, &package_start(dir), Layout::Flat, progress)
                .map_err(|e| crate::Error::Invalid(format!("installing the Fugitive Git plugin: {e}")))?;
            if !has_fugitive(dir) {
                return Err(crate::Error::Invalid("the download did not contain the Fugitive Git plugin".into()));
            }
        }
        Ok(exe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_assets_are_consistent() {
        for asset in [&X64, &ARM64] {
            assert!(asset.url.contains(&format!("/v{NVIM_VERSION}/")), "{}", asset.url);
            assert!(asset.url.ends_with(".zip"));
            assert!(matches!(asset.hash, Hash::Sha256(_)) && asset.hash.well_formed());
        }
        assert!(FUGITIVE.url.ends_with(&format!("/{FUGITIVE_REV}.zip")));
        assert!(FUGITIVE.hash.well_formed());
    }

    #[cfg(windows)]
    #[test]
    fn fresh_and_existing_installs_get_the_plugin_once() {
        use sha2::{Digest, Sha256};
        use std::{fs, process::Command};

        // Exercise the real downloader, checksum and Windows unpacker offline.
        fn archive(root: &Path, name: &str, entry: &str) -> Asset {
            let source = root.join(name);
            fs::create_dir_all(source.join(entry).parent().unwrap()).unwrap();
            fs::write(source.join(entry), name).unwrap();
            let file = root.join(format!("{name}.zip"));
            let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
            assert!(
                Command::new(tar)
                    .args(["-acf"])
                    .arg(&file)
                    .arg("-C")
                    .arg(source)
                    .arg(entry.split('/').next().unwrap())
                    .status()
                    .unwrap()
                    .success()
            );
            let bytes = fs::read(&file).unwrap();
            Asset {
                url: format!("file:///{}", file.display().to_string().replace('\\', "/").replace(' ', "%20")).leak(),
                hash: Hash::Sha256(
                    Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>().leak(),
                ),
                size: bytes.len() as u64,
            }
        }

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("nvim");
        let editor = archive(root.path(), "editor", "win64/bin/nvim.exe");
        let plugin = archive(root.path(), "plugin", &format!("vim-fugitive-{FUGITIVE_REV}/plugin/fugitive.vim"));
        let run = |kind: Install| kind.run_in(&dir, &editor, &plugin, &|_| {});
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(dir.join("bin/nvim.exe"), "unmanaged").unwrap();
        assert!(run(Install::PluginOnly).is_err());
        assert!(!package_start(&dir).exists());
        assert_eq!(fs::read_to_string(dir.join("bin/nvim.exe")).unwrap(), "unmanaged");

        let exe = run(Install::EditorAndPlugin).unwrap();
        assert!(has_fugitive(&dir));
        // Recreate the previous release's installed layout. Any attempt to
        // redownload its editor would now fail.
        fs::remove_dir_all(package_start(&dir)).unwrap();
        fs::remove_file(root.path().join("editor.zip")).unwrap();
        let bad = Asset { hash: editor.hash, ..plugin };
        assert!(Install::PluginOnly.run_in(&dir, &editor, &bad, &|_| {}).is_err());
        assert_eq!(installed_in(&dir), Some(exe.clone()));
        assert!(!has_fugitive(&dir));
        std::thread::scope(|scope| {
            let other = scope.spawn(|| run(Install::PluginOnly));
            assert_eq!(run(Install::PluginOnly).unwrap(), exe);
            assert_eq!(other.join().unwrap().unwrap(), exe);
        });
        fs::remove_file(root.path().join("plugin.zip")).unwrap();
        assert_eq!(run(Install::PluginOnly).unwrap(), exe);
        assert_eq!(fs::read_to_string(exe).unwrap(), "editor");
    }
}
