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
    /// The Dart SDK, whose analysis server is Dart's language server.
    Dart,
    /// Go, which builds gopls and which gopls asks about the code.
    Go,
    /// opam, which builds OCaml and its language server.
    Opam,
    /// GHC, which Haskell Language Server loads a project with.
    Ghc,
    /// Cabal, which tells Haskell Language Server how a project is built.
    Cabal,
    /// Haskell Language Server itself: one server for each GHC it knows.
    Hls,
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

/// The Dart SDK: the newest stable release.
const DART_VERSION: &str = "3.14.2";

const DART_X64: Asset = Asset {
    url: "https://storage.googleapis.com/dart-archive/channels/stable/release/3.14.2/sdk/dartsdk-windows-x64-release.zip",
    hash: Hash::Sha256("8b30218b7fa0c138c86b10b2d235cf10d1cfddd78470bc28e27cea3b793c9ad5"),
    size: 231_469_354,
};

const DART_ARM64: Asset = Asset {
    url: "https://storage.googleapis.com/dart-archive/channels/stable/release/3.14.2/sdk/dartsdk-windows-arm64-release.zip",
    hash: Hash::Sha256("20fb8fbfebb41936cf336a9faee97ef04084e2a748471807a7e9bf94e2f0f278"),
    size: 167_031_518,
};

/// Go: the newest stable release.
const GO_VERSION: &str = "1.27.4";

const GO_X64: Asset = Asset {
    url: "https://go.dev/dl/go1.27.4.windows-amd64.zip",
    hash: Hash::Sha256("178ab98950ac69ab25069307dc6ade79f3816e414cce95b4da166a115cde1e7e"),
    size: 79_077_744,
};

const GO_ARM64: Asset = Asset {
    url: "https://go.dev/dl/go1.27.4.windows-arm64.zip",
    hash: Hash::Sha256("9e7a72565792b8ab370b37ac9ac109799237abacb39ff2f541c438b963c0cc64"),
    size: 75_172_694,
};

/// opam: the newest release. Like Haskell's tools below it is only built
/// for x64, which Windows on ARM runs too.
const OPAM_VERSION: &str = "2.6.1";

const OPAM_X64: Asset = Asset {
    url: "https://github.com/ocaml/opam/releases/download/2.6.1/opam-2.6.1-x86_64-windows.exe",
    hash: Hash::Sha256("2548f0592abfa728432c85ef6d08bf97c295c1859ddca61876e33884336c130c"),
    size: 12_548_608,
};

/// Haskell's tools: the versions GHCup recommends, in the builds it
/// installs.
const GHC_VERSION: &str = "9.10.3";

const GHC_X64: Asset = Asset {
    url: "https://downloads.haskell.org/~ghc/9.10.3/ghc-9.10.3-x86_64-unknown-mingw32.tar.xz",
    hash: Hash::Sha256("ad17bdbee5f195d50024da1447f458071d9d8a34f90d76907c873abaf95d893f"),
    size: 348_633_152,
};

const CABAL_VERSION: &str = "3.16.1.0";

const CABAL_X64: Asset = Asset {
    url: "https://downloads.haskell.org/~ghcup/unofficial-bindists/cabal/3.16.1.0/cabal-install-3.16.1.0-x86_64-mingw64.zip",
    hash: Hash::Sha256("6a946242b78ad226c7125d00e8c88c65e0eff2c1522e84c427409779ede1ddaf"),
    size: 14_861_762,
};

const HLS_VERSION: &str = "2.14.0.0";

const HLS_X64: Asset = Asset {
    url: "https://downloads.haskell.org/~ghcup/unofficial-bindists/haskell-language-server/2.14.0.0/haskell-language-server-2.14.0.0-x86_64-mingw64.zip",
    hash: Hash::Sha256("c7a98de08e00fcd1bcddd6835683d89b744d2a0d64cd1aa2e1e059a5d04477c5"),
    size: 412_156_326,
};

const ARM: bool = cfg!(target_arch = "aarch64");

impl Runtime {
    pub(super) const ALL: [Runtime; 8] = [
        Runtime::Node,
        Runtime::Dotnet,
        Runtime::Dart,
        Runtime::Go,
        Runtime::Opam,
        Runtime::Ghc,
        Runtime::Cabal,
        Runtime::Hls,
    ];

    /// What it is, for a sentence ("Downloads Node.js").
    pub fn name(self) -> &'static str {
        match self {
            Runtime::Node => "Node.js",
            Runtime::Dotnet => "the .NET 10 SDK",
            Runtime::Dart => "the Dart SDK",
            Runtime::Go => "Go",
            Runtime::Opam => "opam",
            Runtime::Ghc => "GHC",
            Runtime::Cabal => "Cabal",
            Runtime::Hls => "Haskell Language Server",
        }
    }

    /// The version Terminal Rooster installs.
    pub(super) fn version(self) -> &'static str {
        match self {
            Runtime::Node => NODE_VERSION,
            Runtime::Dotnet => DOTNET_VERSION,
            Runtime::Dart => DART_VERSION,
            Runtime::Go => GO_VERSION,
            Runtime::Opam => OPAM_VERSION,
            Runtime::Ghc => GHC_VERSION,
            Runtime::Cabal => CABAL_VERSION,
            Runtime::Hls => HLS_VERSION,
        }
    }

    fn asset(self) -> &'static Asset {
        match self {
            Runtime::Node if ARM => &NODE_ARM64,
            Runtime::Node => &NODE_X64,
            Runtime::Dotnet if ARM => &DOTNET_ARM64,
            Runtime::Dotnet => &DOTNET_X64,
            Runtime::Dart if ARM => &DART_ARM64,
            Runtime::Dart => &DART_X64,
            Runtime::Go if ARM => &GO_ARM64,
            Runtime::Go => &GO_X64,
            Runtime::Opam => &OPAM_X64,
            Runtime::Ghc => &GHC_X64,
            Runtime::Cabal => &CABAL_X64,
            Runtime::Hls => &HLS_X64,
        }
    }

    /// How its archive holds its files; `None` when the download is the
    /// program itself.
    fn layout(self) -> Option<Layout> {
        match self {
            Runtime::Node | Runtime::Dart | Runtime::Go | Runtime::Ghc => Some(Layout::SingleFolder),
            Runtime::Dotnet | Runtime::Cabal | Runtime::Hls => Some(Layout::Flat),
            Runtime::Opam => None,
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
            Runtime::Dart => "dart",
            Runtime::Go => "go",
            Runtime::Opam => "opam",
            Runtime::Ghc => "ghc",
            Runtime::Cabal => "cabal",
            Runtime::Hls => "hls",
        };
        Some(super::dir()?.join(folder))
    }

    /// Its main program, in its folder `dir`.
    fn program(self, dir: &Path) -> PathBuf {
        match self {
            Runtime::Node => dir.join("node.exe"),
            Runtime::Dotnet => dir.join("dotnet.exe"),
            Runtime::Dart => dir.join("bin").join("dart.exe"),
            Runtime::Go => dir.join("bin").join("go.exe"),
            Runtime::Opam => dir.join("opam.exe"),
            Runtime::Ghc => dir.join("bin").join("ghc.exe"),
            Runtime::Cabal => dir.join("cabal.exe"),
            Runtime::Hls => dir.join("haskell-language-server-wrapper.exe"),
        }
    }

    /// The program of the copy Terminal Rooster installed, if the install
    /// finished.
    pub fn installed(self) -> Option<PathBuf> {
        self.installed_version().map(|(program, _)| program)
    }

    /// The program of the copy Terminal Rooster installed, and its version.
    pub(super) fn installed_version(self) -> Option<(PathBuf, String)> {
        let dir = self.dir()?;
        let program = self.program(&dir);
        let version = std::fs::read_to_string(dir.join(DONE_FILE)).ok()?;
        program.is_file().then(|| (program, version.trim().to_owned()))
    }

    /// Whether Terminal Rooster has it, at the version it installs now.
    pub(super) fn current(self) -> bool {
        self.installed_version().is_some_and(|(_, version)| version == self.version())
    }

    /// Downloads and unpacks it, unless this version is installed already,
    /// reporting each step to `progress`, and returns its program. Blocks
    /// for as long as the download takes: run it on a thread. Languages
    /// wanting the same runtime at once share one download.
    pub fn install(self, progress: &dyn Fn(Progress)) -> crate::Result<PathBuf> {
        static INSTALLING: [Mutex<()>; Runtime::ALL.len()] = [const { Mutex::new(()) }; Runtime::ALL.len()];
        let _one = INSTALLING[self as usize].lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((program, _)) = self.installed_version().filter(|(_, v)| v == self.version()) {
            return Ok(program);
        }
        let dir = self.dir().ok_or(Error::NoDataDir)?;
        match self.layout() {
            Some(layout) => bundle::install(self.asset(), &dir, layout, progress)?,
            None => bundle::fetch(self.asset(), &self.program(&dir), progress)?,
        }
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
            (&DART_X64, DART_VERSION, "-windows-x64-release.zip"),
            (&DART_ARM64, DART_VERSION, "-windows-arm64-release.zip"),
            (&OPAM_X64, OPAM_VERSION, "-x86_64-windows.exe"),
            (&GHC_X64, GHC_VERSION, "-x86_64-unknown-mingw32.tar.xz"),
            (&CABAL_X64, CABAL_VERSION, "-x86_64-mingw64.zip"),
            (&HLS_X64, HLS_VERSION, "-x86_64-mingw64.zip"),
        ];
        for (asset, version, ending) in assets {
            assert!(asset.url.contains(&format!("/v{version}/")) || asset.url.contains(&format!("/{version}/")));
            assert!(asset.url.ends_with(ending), "{}", asset.url);
            assert!(asset.hash.well_formed(), "{}", asset.url);
        }
        // Go's has no folder for its version.
        for (asset, ending) in [(&GO_X64, ".windows-amd64.zip"), (&GO_ARM64, ".windows-arm64.zip")] {
            assert!(asset.url.ends_with(&format!("/go{GO_VERSION}{ending}")), "{}", asset.url);
            assert!(asset.hash.well_formed(), "{}", asset.url);
        }
    }

    #[test]
    fn every_runtime_is_listed_in_its_place() {
        // Each has a lock of its own while it installs, found by its place.
        for (place, runtime) in Runtime::ALL.into_iter().enumerate() {
            assert_eq!(runtime as usize, place, "{runtime:?}");
        }
    }
}
