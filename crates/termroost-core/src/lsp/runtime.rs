//! What language servers run on, which Terminal Rooster downloads on
//! Windows when the computer has none that will do: a pinned release,
//! checked and unpacked into [`super::dir`] the way Neovim is (see
//! [`crate::session::bundle`]). Elsewhere it comes from the system's package
//! manager, and a language says what it needs.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use super::DONE_FILE;
use crate::Error;
use crate::session::bundle::{self, Asset, Hash, Layout, Progress};

/// Whether Terminal Rooster downloads runtimes on this platform.
pub const SUPPORTED: bool = cfg!(windows);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Runtime {
    /// For npm, and the servers written for Node.
    Node,
    /// The .NET SDK, which installs Roslyn and which Roslyn loads projects
    /// with.
    Dotnet,
}

/// Node.js: the newest long-term support release.
const NODE_VERSION: &str = "26.14.0";

const NODE_X64: Asset = Asset {
    url: "https://nodejs.org/dist/v26.14.0/node-v26.14.0-win-x64.zip",
    hash: Hash::Sha256("3a86e25cddbf8d669289f91130c59ba6b0d4a0f4726a5a1d85f26ea50806920c"),
    size: 41_097_160,
};

const NODE_ARM64: Asset = Asset {
    url: "https://nodejs.org/dist/v26.14.0/node-v26.14.0-win-arm64.zip",
    hash: Hash::Sha256("0ac064b041fe012ca8f95ee97f021f1d9538bb01b891d069a26a1874d1a17c20"),
    size: 36_824_372,
};

/// The .NET SDK: the newest for .NET 10, which Roslyn runs on.
const DOTNET_VERSION: &str = "10.0.404";

const DOTNET_X64: Asset = Asset {
    url: "https://builds.dotnet.microsoft.com/dotnet/Sdk/10.0.404/dotnet-sdk-10.0.404-win-x64.zip",
    hash: Hash::Sha512(
        "330ddd2665b43cd2e428216a0d8ea1ac7bb19b5434fdc530e62010dc3b52823a\
         620bf95489d628e1ed6f5122401793ee4887cca4a019122361a1231497f632ee",
    ),
    size: 303_618_098,
};

const DOTNET_ARM64: Asset = Asset {
    url: "https://builds.dotnet.microsoft.com/dotnet/Sdk/10.0.404/dotnet-sdk-10.0.404-win-arm64.zip",
    hash: Hash::Sha512(
        "55c041098c709c898d416eaea9a56ab1d17ee884167b2093a5b3d68935a283d1\
         5ea796a880b9cf281baccdab56eae1537fae91627f480a68dec081734f535cf5",
    ),
    size: 293_827_291,
};

const ARM: bool = cfg!(target_arch = "aarch64");

impl Runtime {
    /// What it is, for a sentence ("Downloads Node.js").
    pub fn name(self) -> &'static str {
        match self {
            Runtime::Node => "Node.js",
            Runtime::Dotnet => "the .NET 10 SDK",
        }
    }

    fn version(self) -> &'static str {
        match self {
            Runtime::Node => NODE_VERSION,
            Runtime::Dotnet => DOTNET_VERSION,
        }
    }

    fn asset(self) -> &'static Asset {
        match self {
            Runtime::Node if ARM => &NODE_ARM64,
            Runtime::Node => &NODE_X64,
            Runtime::Dotnet if ARM => &DOTNET_ARM64,
            Runtime::Dotnet => &DOTNET_X64,
        }
    }

    /// How its archive holds its files.
    fn layout(self) -> Layout {
        match self {
            Runtime::Node => Layout::SingleFolder,
            Runtime::Dotnet => Layout::Flat,
        }
    }

    /// Download size in bytes.
    pub fn download_size(self) -> u64 {
        self.asset().size
    }

    /// Its folder in [`super::dir`].
    fn dir(self) -> Option<PathBuf> {
        let folder = match self {
            Runtime::Node => "node",
            Runtime::Dotnet => "dotnet",
        };
        Some(super::dir()?.join(folder))
    }

    /// Its main program, in its folder `dir`.
    fn program(self, dir: &Path) -> PathBuf {
        match self {
            Runtime::Node => dir.join("node.exe"),
            Runtime::Dotnet => dir.join("dotnet.exe"),
        }
    }

    /// The program of the copy Terminal Rooster installed, if the install
    /// finished.
    pub fn installed(self) -> Option<PathBuf> {
        let dir = self.dir()?;
        let program = self.program(&dir);
        (program.is_file() && dir.join(DONE_FILE).is_file()).then_some(program)
    }

    /// Downloads and unpacks it, unless it is installed already, reporting
    /// each step to `progress`, and returns its program. Blocks for as long
    /// as the download takes: run it on a thread. Languages wanting the same
    /// runtime at once share one download.
    pub fn install(self, progress: &dyn Fn(Progress)) -> crate::Result<PathBuf> {
        static INSTALLING: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
        let _one = INSTALLING[self as usize].lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(program) = self.installed() {
            return Ok(program);
        }
        let dir = self.dir().ok_or(Error::NoDataDir)?;
        bundle::install(self.asset(), &dir, self.layout(), progress)?;
        std::fs::write(dir.join(DONE_FILE), self.version())?;
        tracing::info!(runtime = ?self, version = self.version(), "installed for language servers");
        let name = self.program(&dir).file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        self.installed().ok_or_else(|| Error::Invalid(format!("the download has no {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_assets_are_consistent() {
        let assets = [
            (&NODE_X64, NODE_VERSION, "-win-x64.zip"),
            (&NODE_ARM64, NODE_VERSION, "-win-arm64.zip"),
            (&DOTNET_X64, DOTNET_VERSION, "-win-x64.zip"),
            (&DOTNET_ARM64, DOTNET_VERSION, "-win-arm64.zip"),
        ];
        for (asset, version, ending) in assets {
            assert!(asset.url.contains(&format!("/v{version}/")) || asset.url.contains(&format!("/{version}/")));
            assert!(asset.url.ends_with(ending), "{}", asset.url);
            assert!(asset.hash.well_formed(), "{}", asset.url);
        }
    }
}
