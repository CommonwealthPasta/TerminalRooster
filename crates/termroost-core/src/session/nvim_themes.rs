//! Themes for the Neovim TerminalRooster installs for itself (see
//! [`super::bundled_nvim`]): well-known colorscheme plugins, downloaded
//! with it, for TerminalRooster's Neovim setup to choose from. A Neovim
//! the user installed has the themes the user gave it.
//!
//! Each is its project's source at a pinned commit, as GitHub packs it,
//! checked against the hash it had when pinned, and unpacked into the
//! local data directory. Nothing of a plugin runs before Neovim is told to
//! use one of its colorschemes.

use std::path::PathBuf;

pub use super::bundle::Progress;
use super::bundle::{self, Asset, Hash, Layout};

/// Whether TerminalRooster can download the themes on this platform: where
/// it installs Neovim.
pub const SUPPORTED: bool = super::bundled_nvim::SUPPORTED;

/// A colorscheme plugin.
pub struct Pack {
    /// What the plugin is called, and its folder among the themes.
    pub name: &'static str,
    asset: Asset,
    pub schemes: &'static [Scheme],
}

/// A colorscheme one of the plugins brings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scheme {
    /// The name it is chosen, stored and listed by.
    pub key: &'static str,
    /// What Neovim's `:colorscheme` takes.
    pub colorscheme: &'static str,
    /// The `background` it is for (`dark` or `light`), when the same
    /// colorscheme has one look for each.
    pub background: Option<&'static str>,
}

const fn scheme(key: &'static str) -> Scheme {
    Scheme { key, colorscheme: key, background: None }
}

/// The plugins, each at a commit of its project.
pub const PACKS: &[Pack] = &[
    Pack {
        name: "tokyonight.nvim",
        // v4.14.1
        asset: Asset {
            url: "https://github.com/folke/tokyonight.nvim/archive/545d72cde6400835d895160ecb5853874fd5156d.zip",
            hash: Hash::Sha256("167f4b103a0fcb3d8893e0d613a72a037d90f682a4bb3716eb4f68be83f70cdc"),
            size: 378_251,
        },
        schemes: &[
            scheme("tokyonight-night"),
            scheme("tokyonight-storm"),
            scheme("tokyonight-moon"),
            scheme("tokyonight-day"),
        ],
    },
    Pack {
        name: "catppuccin",
        // v2.0.0
        asset: Asset {
            url: "https://github.com/catppuccin/nvim/archive/605b4603797de970e9f3a4238c199c850da03186.zip",
            hash: Hash::Sha256("9d063f5ff442c450453acb3129e11af9c8f2d378999c37bab97ebbb87f460b3d"),
            size: 142_440,
        },
        schemes: &[
            scheme("catppuccin-mocha"),
            scheme("catppuccin-macchiato"),
            scheme("catppuccin-frappe"),
            scheme("catppuccin-latte"),
        ],
    },
    Pack {
        name: "gruvbox.nvim",
        // 2.0.0
        asset: Asset {
            url: "https://github.com/ellisonleao/gruvbox.nvim/archive/61b0b3be2f0cfd521667403a0367298144d6c165.zip",
            hash: Hash::Sha256("51c0a265e6a6150f08f0db4e0f072501aab1102b9ebfe51acd253453946643c8"),
            size: 20_760,
        },
        schemes: &[
            Scheme { key: "gruvbox-dark", colorscheme: "gruvbox", background: Some("dark") },
            Scheme { key: "gruvbox-light", colorscheme: "gruvbox", background: Some("light") },
        ],
    },
    Pack {
        name: "kanagawa.nvim",
        // The project has no releases: its main branch on 2026-12-08.
        asset: Asset {
            url: "https://github.com/rebelot/kanagawa.nvim/archive/bb85e4bfc8d89b0e62c8fa53ccdd13d12e2f77b3.zip",
            hash: Hash::Sha256("a1f1c2fd7bbf4921a12226962182362597f92e503379d8db02dd093bae0b38ad"),
            size: 2_711_212,
        },
        schemes: &[
            scheme("kanagawa-wave"),
            scheme("kanagawa-dragon"),
            // Its light one, which leaves `background` as it finds it.
            Scheme { key: "kanagawa-lotus", colorscheme: "kanagawa-lotus", background: Some("light") },
        ],
    },
];

/// Every colorscheme the plugins bring.
pub fn schemes() -> impl Iterator<Item = &'static Scheme> {
    PACKS.iter().flat_map(|pack| pack.schemes)
}

/// The colorscheme chosen by `key`.
pub fn find(key: &str) -> Option<&'static Scheme> {
    schemes().find(|scheme| scheme.key == key)
}

/// Download size of them all, in bytes.
pub fn download_size() -> u64 {
    PACKS.iter().map(|pack| pack.asset.size).sum()
}

/// Where the themes live: `nvim-themes` in the local data directory, a
/// folder for each plugin. The setup looks for them there.
pub fn dir() -> Option<PathBuf> {
    bundle::local_data_subdir("nvim-themes")
}

/// Which set of plugins is installed; another one after the pins change.
const VERSION: &str = "1";

/// Written last, so a half-finished install is never mistaken for a full one.
const VERSION_FILE: &str = ".terminalrooster-themes-version";

/// The folder of the themes, if this set of them is installed.
pub fn installed() -> Option<PathBuf> {
    let dir = dir()?;
    let current = std::fs::read_to_string(dir.join(VERSION_FILE)).is_ok_and(|v| v.trim() == VERSION);
    (current && PACKS.iter().all(|pack| dir.join(pack.name).join("colors").is_dir())).then_some(dir)
}

/// Downloads and unpacks the plugins, reporting each step to `progress`,
/// and returns their folder. Blocks for as long as the downloads take, so
/// run it on its own thread. Does nothing if already installed.
pub fn install(progress: impl Fn(Progress)) -> crate::Result<PathBuf> {
    if let Some(dir) = installed() {
        return Ok(dir);
    }
    let dir = dir().ok_or(crate::Error::NoDataDir)?;
    std::fs::create_dir_all(&dir)?;
    let _ = std::fs::remove_file(dir.join(VERSION_FILE));
    for pack in PACKS {
        bundle::install(&pack.asset, &dir.join(pack.name), Layout::SingleFolder, &progress)?;
        if !dir.join(pack.name).join("colors").is_dir() {
            return Err(crate::Error::Invalid(format!("the download of {} holds no colorschemes", pack.name)));
        }
    }
    std::fs::write(dir.join(VERSION_FILE), VERSION)?;
    tracing::info!(dir = %dir.display(), "installed Neovim themes for TerminalRooster");
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_assets_are_consistent() {
        for pack in PACKS {
            let url = pack.asset.url;
            let commit = url.rsplit('/').next().unwrap().trim_end_matches(".zip");
            assert!(url.starts_with("https://github.com/") && url.contains("/archive/"), "{url}");
            assert!(commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()), "{url}: pinned to a commit");
            assert!(matches!(pack.asset.hash, Hash::Sha256(_)) && pack.asset.hash.well_formed(), "{}", pack.name);
            assert!(pack.asset.size > 0 && !pack.schemes.is_empty(), "{}", pack.name);
            // A folder's name, on every system.
            assert!(pack.name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'), "{}", pack.name);
        }
        assert!(download_size() < 10_000_000, "themes are a small download");
    }

    #[test]
    fn colorschemes_are_chosen_by_names_of_their_own() {
        let keys: Vec<&str> = schemes().map(|scheme| scheme.key).collect();
        let mut unique = keys.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "{keys:?}");
        assert_eq!(find("gruvbox-light").map(|s| (s.colorscheme, s.background)), Some(("gruvbox", Some("light"))));
        assert_eq!(find("tokyonight-night").map(|s| (s.colorscheme, s.background)), Some(("tokyonight-night", None)));
        assert!(find("gruvbox").is_none() && find("").is_none());
        for scheme in schemes() {
            assert!(matches!(scheme.background, None | Some("dark" | "light")), "{}", scheme.key);
        }
    }
}
