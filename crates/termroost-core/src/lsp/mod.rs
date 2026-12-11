//! Language servers: which one serves a file, whether it is installed, and
//! installing it, so Neovim (see [`nvim`]) can complete, check and navigate
//! code without any setup of the user's own.
//!
//! Servers are installed into Terminal Rooster's own folder with what the
//! computer already has: npm for the ones written for Node, `dotnet tool`
//! for Roslyn, rustup for rust-analyzer, `go install` for gopls. Dart's
//! server comes with the Dart SDK, Haskell's is downloaded as it is, and
//! OCaml's is built beside the OCaml it is for, with opam (see [`ocaml`]).
//! On Windows, what those need is downloaded too when the computer has
//! none that will do (see [`runtime`]); otherwise a language says what it
//! needs.

pub mod client;
mod install;
pub mod nvim;
mod ocaml;
pub mod runtime;
pub mod usages;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use install::install;
pub use runtime::Runtime;

use crate::session::bundle::{self, Progress};
use crate::session::shell::find_program;

/// What is installed together: one or more servers for some languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Package {
    /// rust-analyzer, checking with Clippy; from rustup.
    Rust,
    /// Microsoft's Roslyn server, the one VS Code's C# extension runs.
    CSharp,
    /// TypeScript 7's own server, also for JavaScript and React.
    TypeScript,
    /// VS Code's servers for HTML, CSS and JSON, and its ESLint server.
    Web,
    Tailwind,
    /// The Dart SDK's analysis server, also for Flutter.
    Dart,
    /// Pyright, the type checker VS Code's Python support is built on.
    Python,
    /// gopls, the Go team's server.
    Go,
    /// `ocamllsp`, from the opam switch it was built in.
    OCaml,
    /// Haskell Language Server.
    Haskell,
}

impl Package {
    pub const ALL: [Package; 10] = [
        Package::Rust,
        Package::CSharp,
        Package::TypeScript,
        Package::Web,
        Package::Tailwind,
        Package::Dart,
        Package::Python,
        Package::Go,
        Package::OCaml,
        Package::Haskell,
    ];

    /// The languages, for the user.
    pub fn name(self) -> &'static str {
        match self {
            Package::Rust => "Rust",
            Package::CSharp => "C#",
            Package::TypeScript => "JavaScript and TypeScript",
            Package::Web => "HTML, CSS, JSON and ESLint",
            Package::Tailwind => "Tailwind CSS",
            Package::Dart => "Dart",
            Package::Python => "Python",
            Package::Go => "Go",
            Package::OCaml => "OCaml",
            Package::Haskell => "Haskell",
        }
    }

    /// The servers, for the user.
    pub fn servers(self) -> &'static str {
        match self {
            Package::Rust => "rust-analyzer and Clippy, with rustup",
            Package::CSharp => "Roslyn, with dotnet",
            Package::TypeScript => "TypeScript 7, with npm",
            Package::Web => "VS Code's language servers, with npm",
            Package::Tailwind => "Tailwind CSS IntelliSense, with npm",
            Package::Dart => "The Dart SDK's analysis server, also Flutter's",
            Package::Python => "Pyright, with npm",
            Package::Go => "gopls, with go",
            Package::OCaml => "ocaml-lsp-server, with opam",
            Package::Haskell => "Haskell Language Server, with GHC and Cabal",
        }
    }

    /// Its servers' names, which `servers.lua` in the Neovim setup knows.
    pub fn server_names(self) -> &'static [&'static str] {
        match self {
            Package::Rust => &["rust-analyzer"],
            Package::CSharp => &["roslyn"],
            Package::TypeScript => &["typescript"],
            Package::Web => &["html", "css", "json", "eslint"],
            Package::Tailwind => &["tailwind"],
            Package::Dart => &["dart"],
            Package::Python => &["pyright"],
            Package::Go => &["gopls"],
            Package::OCaml => &["ocamllsp"],
            Package::Haskell => &["hls"],
        }
    }

    /// Its folder in [`dir`]; rust-analyzer lives with the Rust toolchain,
    /// Dart's server with the Dart SDK, OCaml's in an opam switch, and
    /// Haskell's is a download of its own ([`Runtime::Hls`]).
    fn folder(self) -> Option<&'static str> {
        match self {
            Package::Rust | Package::Dart | Package::OCaml | Package::Haskell => None,
            Package::CSharp => Some("roslyn"),
            Package::TypeScript => Some("typescript"),
            Package::Web => Some("vscode"),
            Package::Tailwind => Some("tailwind"),
            Package::Python => Some("pyright"),
            Package::Go => Some("gopls"),
        }
    }

    /// What is installed: an npm package spec, Roslyn's version, the Dart
    /// SDK's, what `go install` is given, or Haskell Language Server's
    /// version. opam chooses OCaml's server to go with the switch's OCaml.
    fn pinned(self) -> &'static str {
        match self {
            Package::Rust => "rustup",
            Package::CSharp => ROSLYN_VERSION,
            Package::TypeScript => "typescript@7.0.2",
            Package::Web => "vscode-langservers-extracted@4.10.0",
            Package::Tailwind => "@tailwindcss/language-server@0.16.0",
            Package::Dart => Runtime::Dart.version(),
            Package::Python => "pyright@1.1.414",
            Package::Go => "golang.org/x/tools/gopls@v0.24.0",
            Package::OCaml => "opam",
            Package::Haskell => Runtime::Hls.version(),
        }
    }

    /// What its servers are installed or run with that Terminal Rooster
    /// can download.
    fn runtimes(self) -> &'static [Runtime] {
        match self {
            Package::TypeScript | Package::Web | Package::Tailwind | Package::Python => &[Runtime::Node],
            Package::CSharp => &[Runtime::Dotnet],
            Package::Dart => &[Runtime::Dart],
            Package::Go => &[Runtime::Go],
            Package::OCaml => &[Runtime::Opam],
            Package::Haskell => &[Runtime::Ghc, Runtime::Cabal, Runtime::Hls],
            Package::Rust => &[],
        }
    }
}

/// How an install goes, for showing while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Downloading what the servers need first.
    Runtime(Runtime, Progress),
    /// Installing the servers.
    Servers,
    /// A part of installing them that takes long enough to say what it is.
    Slow(&'static str),
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const MB: u64 = 1_000_000;
        match self {
            Step::Runtime(r, Progress::Downloading { done, total }) => {
                write!(f, "Downloading {}… {} of {} MB", r.name(), done / MB, total.div_ceil(MB))
            }
            Step::Runtime(_, Progress::Verifying) => f.write_str("Checking the download…"),
            Step::Runtime(r, Progress::Unpacking) => write!(f, "Unpacking {}…", r.name()),
            Step::Servers => f.write_str("Installing…"),
            Step::Slow(what) => f.write_str(what),
        }
    }
}

/// The `roslyn-language-server` dotnet tool's version.
const ROSLYN_VERSION: &str = "5.13.0-1.26514.10";
/// Roslyn runs on .NET 10, and its tool package needs the .NET 10 SDK.
const DOTNET_MAJOR: u32 = 10;
/// The servers that run on Node need Node 18 or newer.
const NODE_MAJOR: u32 = 18;

/// Written last into a package's folder: an install that stopped half way
/// has none. Holds what was installed ([`Package::pinned`]).
const DONE_FILE: &str = ".terminalrooster-installed";

/// Where Terminal Rooster's language servers live:
/// `%LOCALAPPDATA%\TerminalRooster\data\lsp` (or `lsp` in
/// `TERMINALROOSTER_DATA_DIR`, or the local data directory elsewhere).
pub fn dir() -> Option<PathBuf> {
    bundle::local_data_subdir("lsp")
}

fn package_dir(p: Package) -> Option<PathBuf> {
    Some(dir()?.join(p.folder()?))
}

/// What installed `p` holds, if it finished.
fn installed_spec(p: Package) -> Option<String> {
    std::fs::read_to_string(package_dir(p)?.join(DONE_FILE)).ok().map(|s| s.trim().to_owned())
}

/// The packages serving file `path`: by its kind, and for ESLint and
/// Tailwind also whether its project uses them.
pub fn for_file(path: &Path) -> Vec<Package> {
    let ext = path.extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase).unwrap_or_default();
    let script = matches!(ext.as_str(), "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts");
    let markup = matches!(ext.as_str(), "html" | "htm" | "css" | "scss" | "less" | "vue" | "svelte" | "astro");
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let mut found = Vec::new();
    match ext.as_str() {
        "rs" => found.push(Package::Rust),
        "cs" | "csx" => found.push(Package::CSharp),
        "dart" => found.push(Package::Dart),
        "html" | "htm" | "css" | "scss" | "less" | "json" | "jsonc" => found.push(Package::Web),
        "py" | "pyi" | "pyw" => found.push(Package::Python),
        "go" => found.push(Package::Go),
        "hs" | "lhs" | "hsc" | "cabal" => found.push(Package::Haskell),
        _ if script => found.push(Package::TypeScript),
        // Files known by their whole name.
        _ if matches!(name, "go.mod" | "go.work") => found.push(Package::Go),
        _ => {}
    }
    let dir = path.parent().unwrap_or(path);
    let ocaml = matches!(ext.as_str(), "ml" | "mli" | "mll" | "mly")
        || matches!(name, "dune" | "dune-project" | "dune-workspace");
    if ocaml && !has_own_ocamllsp(dir, &std::env::var_os("PATH").unwrap_or_default()) {
        found.push(Package::OCaml);
    }
    if script && project_has(dir, |d| ESLINT_CONFIGS.iter().any(|f| d.join(f).is_file())) {
        found.push(Package::Web);
    }
    if (script || markup) && project_has(dir, uses_tailwind) {
        found.push(Package::Tailwind);
    }
    found
}

/// Whether the project of a file in `dir` has an opam switch of its own
/// (`_opam` at its top) with the language server in it, and the computer an
/// opam on `path` to run it with: the Neovim setup starts that one, and
/// there is nothing to offer.
fn has_own_ocamllsp(dir: &Path, path: &OsStr) -> bool {
    let exe = format!("ocamllsp{}", std::env::consts::EXE_SUFFIX);
    project_has(dir, |d| d.join("_opam").join("bin").join(&exe).is_file()) && find_program("opam", path).is_some()
}

/// ESLint's configuration files (as the setup's `servers.lua` knows them).
const ESLINT_CONFIGS: [&str; 12] = [
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
    "eslint.config.mts",
    "eslint.config.cts",
    ".eslintrc",
    ".eslintrc.js",
    ".eslintrc.cjs",
    ".eslintrc.json",
    ".eslintrc.yaml",
    ".eslintrc.yml",
];

/// A Tailwind configuration, or a `package.json` that brings Tailwind in
/// (Tailwind 4 needs no configuration file).
fn uses_tailwind(d: &Path) -> bool {
    ["tailwind.config.js", "tailwind.config.cjs", "tailwind.config.mjs", "tailwind.config.ts"]
        .iter()
        .any(|f| d.join(f).is_file())
        || std::fs::read_to_string(d.join("package.json")).is_ok_and(|s| s.contains("tailwindcss"))
}

/// Whether `has` holds for `dir` or a folder above it, up to the top of
/// its git repository.
fn project_has(dir: &Path, has: impl Fn(&Path) -> bool) -> bool {
    project_root(dir, has).is_some()
}

fn project_root(dir: &Path, has: impl Fn(&Path) -> bool) -> Option<&Path> {
    for d in dir.ancestors() {
        if has(d) {
            return Some(d);
        }
        if d.join(".git").exists() {
            break;
        }
    }
    None
}

/// Where a package stands on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Ready to use; `outdated` when Terminal Rooster now installs a newer
    /// version.
    Installed { outdated: bool },
    /// Not installed, and installing it works; it downloads `download`
    /// first, which the computer lacks.
    Missing { download: Vec<Runtime> },
    /// It can't be installed or run: what the computer lacks.
    Needs(&'static str),
}

/// The programs packages are installed and run with.
#[derive(Clone, Debug, Default)]
struct Runtimes {
    node: Option<PathBuf>,
    node_major: Option<u32>,
    npm: Option<PathBuf>,
    dotnet: Option<PathBuf>,
    dotnet_sdk_major: Option<u32>,
    rustup: Option<PathBuf>,
    /// The computer's own Dart SDK (not Terminal Rooster's).
    dart: Option<PathBuf>,
    /// Go: the computer's own when it is new enough, else Terminal
    /// Rooster's.
    go: Option<PathBuf>,
    /// opam, with the switch OCaml's server goes into: the computer's
    /// own, else Terminal Rooster's.
    opam: Option<ocaml::Opam>,
    /// The computer's own GHC, Cabal and Haskell Language Server, and
    /// GHCup, which installs them.
    ghc: Option<PathBuf>,
    cabal: Option<PathBuf>,
    hls: Option<PathBuf>,
    ghcup: Option<PathBuf>,
    /// What Terminal Rooster downloaded and has at the version it
    /// downloads now.
    ours: Vec<Runtime>,
    /// Whether what the computer lacks can be downloaded
    /// ([`runtime::SUPPORTED`]).
    download: bool,
}

impl Runtimes {
    /// Finds them on PATH and asks Node and .NET for their versions, which
    /// takes a moment: run it on a thread. Terminal Rooster's own Node and
    /// .NET, installed for want of ones that would do, come first.
    fn detect() -> Runtimes {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let (node, npm) = match Runtime::Node.installed() {
            Some(node) => {
                let npm = node.parent().and_then(|d| find_npm(d.as_os_str()));
                (Some(node), npm)
            }
            None => (find_program("node", &path), find_npm(&path)),
        };
        let node_major = node.as_deref().and_then(|n| output(n, &["--version"])).and_then(|v| node_major(&v));
        let dotnet = Runtime::Dotnet.installed().or_else(|| find_program("dotnet", &path));
        let dotnet_sdk_major = dotnet.as_deref().and_then(|d| output(d, &["--list-sdks"])).and_then(|s| sdk_major(&s));
        Runtimes {
            node,
            node_major,
            npm,
            dotnet,
            dotnet_sdk_major,
            rustup: find_program("rustup", &path),
            dart: dart_in(&path),
            go: go(&path),
            opam: ocaml::Opam::find(&path),
            ghc: find_program("ghc", &path),
            cabal: find_program("cabal", &path),
            hls: find_program(HLS_WRAPPER, &path),
            ghcup: find_program("ghcup", &path),
            ours: Runtime::ALL.into_iter().filter(|r| r.current()).collect(),
            download: runtime::SUPPORTED,
        }
    }

    /// Whether `p` installs with what the computer has.
    fn can_install(&self, p: Package) -> bool {
        match p {
            Package::Rust => self.rustup.is_some(),
            Package::CSharp => self.dotnet_sdk_major.is_some_and(|m| m >= DOTNET_MAJOR),
            Package::TypeScript => self.npm.is_some(),
            Package::Web | Package::Tailwind | Package::Python => self.npm.is_some() && self.node_ok(),
            // Its server comes with the SDK: nothing to install with one.
            Package::Dart => self.dart.is_some(),
            Package::Go => self.go.is_some(),
            Package::OCaml => self.opam.as_ref().is_some_and(ocaml::Opam::has_switch),
            // GHCup installs the server where the computer has GHCup; and
            // with all it takes at hand, there is only setting up left.
            Package::Haskell => self.ghcup.is_some() || p.runtimes().iter().all(|r| self.has(*r)),
        }
    }

    /// Whether `r` is at hand: the computer's own (Haskell's tools are
    /// taken from PATH), or downloaded already.
    fn has(&self, r: Runtime) -> bool {
        let own = match r {
            Runtime::Ghc => self.ghc.is_some(),
            Runtime::Cabal => self.cabal.is_some(),
            Runtime::Hls => self.hls.is_some(),
            _ => false,
        };
        own || self.ours.contains(&r)
    }

    fn node_ok(&self) -> bool {
        self.node.is_some() && self.node_major.is_some_and(|m| m >= NODE_MAJOR)
    }

    /// What to download before installing `p`, when the computer lacks it:
    /// not what Terminal Rooster has already. Haskell's server runs with
    /// the computer's own GHC and Cabal where it has them.
    fn to_download(&self, p: Package) -> Vec<Runtime> {
        // An opam of the computer's own without a switch to build in is
        // the user's to give one: a second opam wouldn't be theirs.
        if !self.download || self.can_install(p) || (p == Package::OCaml && self.opam.is_some()) {
            return Vec::new();
        }
        p.runtimes().iter().copied().filter(|r| !self.has(*r)).collect()
    }

    /// Where `p` stands, `installed` being what is installed of it
    /// ([`Package::pinned`]'s value when it was installed).
    fn state(&self, p: Package, installed: Option<&str>) -> State {
        let can_install = self.can_install(p);
        let download = self.to_download(p);
        let runs = match p {
            Package::Web | Package::Tailwind | Package::Python => self.node_ok(),
            // gopls asks `go` about the code.
            Package::Go => self.go.is_some(),
            _ => true,
        };
        if let Some(installed) = installed.filter(|_| runs) {
            return State::Installed { outdated: installed != p.pinned() && (can_install || !download.is_empty()) };
        }
        if can_install || !download.is_empty() {
            return State::Missing { download };
        }
        State::Needs(match p {
            Package::Rust => "Rust, installed with rustup",
            Package::CSharp => "the .NET 10 SDK",
            Package::TypeScript => "Node.js",
            Package::Web | Package::Tailwind | Package::Python => "Node.js 18 or newer",
            Package::Dart => "the Dart or Flutter SDK",
            Package::Go => "Go 1.21 or newer",
            Package::OCaml if self.opam.is_some() => "a switch selected in opam",
            Package::OCaml => "OCaml, installed with opam",
            Package::Haskell => "Haskell, installed with GHCup",
        })
    }
}

/// Where each package stands. Runs `node` and `dotnet`: call it on a thread.
pub fn status() -> BTreeMap<Package, State> {
    let rt = Runtimes::detect();
    let installed = |p: Package| match p {
        Package::Rust => rust_analyzer().map(|_| p.pinned().to_owned()),
        // The computer's own is as good as new.
        Package::Dart if rt.dart.is_some() => Some(p.pinned().to_owned()),
        Package::Dart => Runtime::Dart.installed_version().map(|(_, version)| version),
        Package::OCaml => rt.opam.as_ref().filter(|o| o.installed()).map(|_| p.pinned().to_owned()),
        Package::Haskell if rt.hls.is_some() => Some(p.pinned().to_owned()),
        // Terminal Rooster's own, once GHC and Cabal are there to run it,
        // and its Cabal knows the packages there are.
        Package::Haskell => {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let ready = hls(&path).is_some() && !lacks_cabal_index(&path);
            Runtime::Hls.installed_version().filter(|_| ready).map(|(_, version)| version)
        }
        _ => installed_spec(p),
    };
    Package::ALL.into_iter().map(|p| (p, rt.state(p, installed(p).as_deref()))).collect()
}

/// npm: a batch file on Windows, which only starts through `cmd.exe`
/// (Rust's `Command` does that itself).
fn find_npm(path: &OsStr) -> Option<PathBuf> {
    let name = if cfg!(windows) { "npm.cmd" } else { "npm" };
    std::env::split_paths(path).filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|p| p.is_file())
}

/// `v24.15.0` -> 24.
fn node_major(version: &str) -> Option<u32> {
    version.trim().trim_start_matches('v').split('.').next()?.parse().ok()
}

/// The newest SDK's major version in `dotnet --list-sdks` (lines such as
/// `10.0.100 [C:\Program Files\dotnet\sdk]`).
fn sdk_major(list: &str) -> Option<u32> {
    list.lines().filter_map(|l| l.split('.').next()?.trim().parse().ok()).max()
}

/// rust-analyzer, when it can run: one on PATH, unless it is rustup's
/// stand-in and no toolchain has rust-analyzer.
fn rust_analyzer() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let ra = find_program("rust-analyzer", &path)?;
    let proxy = ra.parent().is_some_and(|d| find_program("rustup", d.as_os_str()).is_some());
    (!proxy || toolchain_has("rust-analyzer")).then_some(ra)
}

/// The Dart SDK's `dart` program: the computer's own on PATH (Flutter's,
/// say, which matches its projects), else Terminal Rooster's.
fn dart() -> Option<PathBuf> {
    dart_in(&std::env::var_os("PATH").unwrap_or_default()).or_else(|| Runtime::Dart.installed())
}

/// The Dart SDK's `dart` program in the folders of `path`. Flutter's `dart`
/// is a script that first checks for Flutter updates (a batch file on
/// Windows, which needs a shell to start), so its SDK's own program is
/// taken instead.
fn dart_in(path: &OsStr) -> Option<PathBuf> {
    let exe = format!("dart{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path).filter(|d| d.is_absolute()).find_map(|d| {
        let flutter = d.join("cache").join("dart-sdk").join("bin").join(&exe);
        [flutter, d.join(&exe)].into_iter().find(|f| f.is_file())
    })
}

/// Go's `go` program: the computer's own on PATH, which its projects are
/// built with, else Terminal Rooster's.
fn go(path: &OsStr) -> Option<PathBuf> {
    own_go(path).or_else(|| Runtime::Go.installed())
}

/// Since Go 1.21, `go` fetches the newer Go a module asks for, as gopls
/// does. An older one can't build gopls.
const GO_MINOR: u32 = 21;

/// The computer's own `go` on PATH, unless it is too old ([`GO_MINOR`]).
/// One whose version can't be read (a stand-in for a Go kept elsewhere) is
/// taken to be new enough.
fn own_go(path: &OsStr) -> Option<PathBuf> {
    let go = find_program("go", path)?;
    go_minor(&go).is_none_or(|minor| minor >= GO_MINOR).then_some(go)
}

/// The minor version of the Go that program `go` is part of: 21 for Go
/// 1.21.4. Read from the `VERSION` file Go keeps above its `bin` (`go1.21.4`
/// on its first line), without running anything.
fn go_minor(go: &Path) -> Option<u32> {
    let real = std::fs::canonicalize(go).ok()?;
    let version = std::fs::read_to_string(real.parent()?.parent()?.join("VERSION")).ok()?;
    let minor = version.lines().next()?.trim().strip_prefix("go1.")?;
    minor.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// How gopls runs, once installed and with a `go` to ask about the code.
/// It finds `go` on PATH, so Terminal Rooster's own is put there, and
/// keeps the modules it downloads and what it compiles in [`dir`], not in
/// the user's folder as a Go of the computer's own does.
fn gopls(path: &OsStr) -> Option<Server> {
    let dir = installed_spec(Package::Go).and(package_dir(Package::Go))?;
    let mut server = Server::new(&gopls_exe(&dir), &[]);
    if own_go(path).is_none() {
        let bin = Runtime::Go.installed()?.parent()?.to_path_buf();
        server.path.push(bin.display().to_string());
        // A GOROOT left in the environment (by an older Go, say) would
        // send this Go to another's files.
        server.env.insert("GOROOT", bin.parent()?.display().to_string());
        let files = dir.with_file_name("go-files");
        server.env.insert("GOPATH", files.join("path").display().to_string());
        server.env.insert("GOCACHE", files.join("cache").display().to_string());
    }
    Some(server)
}

/// gopls in its folder `dir`, where `go install` puts it.
fn gopls_exe(dir: &Path) -> PathBuf {
    dir.join(format!("gopls{}", std::env::consts::EXE_SUFFIX))
}

/// What starts Haskell Language Server: it looks at a project's GHC and
/// runs the server built for that one.
const HLS_WRAPPER: &str = "haskell-language-server-wrapper";

/// How Haskell Language Server runs: the computer's own on PATH (GHCup's,
/// say), else Terminal Rooster's, once there is a GHC and a Cabal for it.
/// It finds those on PATH, so Terminal Rooster's own are put there.
fn hls(path: &OsStr) -> Option<Server> {
    if let Some(own) = find_program(HLS_WRAPPER, path) {
        return Some(Server::new(&own, &["--lsp"]));
    }
    let mut server = Server::new(&Runtime::Hls.installed()?, &["--lsp"]);
    for (program, ours) in [("ghc", Runtime::Ghc), ("cabal", Runtime::Cabal)] {
        if find_program(program, path).is_none() {
            server.path.push(ours.installed()?.parent()?.display().to_string());
        }
    }
    if find_program("cabal", path).is_none() {
        server.env.insert("CABAL_DIR", cabal_home()?.display().to_string());
    }
    Some(server)
}

/// Where Terminal Rooster's own Cabal keeps its settings, its list of
/// packages and the ones it builds: in [`dir`], not in the user's folder
/// as a Cabal of the computer's own does.
fn cabal_home() -> Option<PathBuf> {
    Some(dir()?.join("cabal-home"))
}

/// Whether Terminal Rooster's own Cabal is the one in use (none is on
/// `path`) and has yet to download the list of Hackage's packages, which a
/// project with dependencies can't be loaded without.
fn lacks_cabal_index(path: &OsStr) -> bool {
    find_program("cabal", path).is_none() && !cabal_home().is_some_and(|home| home.join("packages").is_dir())
}

/// Whether a rustup toolchain has program `name` (a component's).
fn toolchain_has(name: &str) -> bool {
    let home = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().join(".rustup")));
    let Some(Ok(toolchains)) = home.map(|h| std::fs::read_dir(h.join("toolchains"))) else { return false };
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    toolchains.flatten().any(|t| t.path().join("bin").join(&exe).is_file())
}

/// How Neovim (and, later, the built-in editor) runs one server.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Server {
    pub cmd: Vec<String>,
    /// Folders to put first on the server's PATH, for the programs it
    /// starts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    /// Variables to set in the server's environment.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<&'static str, String>,
    /// Settings Terminal Rooster chooses, merged into the server's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<serde_json::Value>,
}

impl Server {
    /// `program args`, with nothing more.
    fn new(program: &Path, args: &[&str]) -> Server {
        let cmd = std::iter::once(program.display().to_string()).chain(args.iter().map(|a| (*a).to_owned())).collect();
        Server { cmd, path: Vec::new(), env: BTreeMap::new(), settings: None }
    }
}

/// The installed servers that can run, by the names the setup's
/// `servers.lua` gives them. Only looks at files: fine on the UI thread.
pub fn servers() -> BTreeMap<&'static str, Server> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let node = Runtime::Node.installed().or_else(|| find_program("node", &path));
    let mut found = BTreeMap::new();
    let cmd = Server::new;
    if let Some(server) = gopls(&path) {
        found.insert("gopls", server);
    }
    if let Some(server) = ocaml::Opam::find(&path).as_ref().and_then(ocaml::Opam::server) {
        found.insert("ocamllsp", server);
    }
    if let Some(server) = hls(&path) {
        found.insert("hls", server);
    }
    if let Some(ra) = rust_analyzer() {
        let mut server = cmd(&ra, &[]);
        if toolchain_has("cargo-clippy") {
            server.settings = Some(serde_json::json!({ "rust-analyzer": { "check": { "command": "clippy" } } }));
        }
        found.insert("rust-analyzer", server);
    }
    if let Some(dart) = dart() {
        // Its analytics stay as the user set them, and off for these runs.
        found.insert("dart", cmd(&dart, &["--suppress-analytics", "language-server", "--protocol=lsp"]));
    }
    // Roslyn needs .NET 10, which Terminal Rooster's own .NET is, for want
    // of one installed.
    let own_dotnet = Runtime::Dotnet.installed();
    for p in [Package::CSharp, Package::TypeScript, Package::Web, Package::Tailwind, Package::Python] {
        let Some(dir) = installed_spec(p).and(package_dir(p)) else { continue };
        for (name, file) in p.server_names().iter().zip(entry_points(p, &dir)) {
            let server = match p {
                Package::CSharp => {
                    let args = ["--stdio", "--autoLoadProjects", "--telemetryLevel", "off"];
                    match &own_dotnet {
                        // Its own program would look for .NET where .NET
                        // installs; its project loader is started as
                        // `dotnet`, found on PATH.
                        Some(dotnet) => {
                            let dll = file.with_extension("dll").display().to_string();
                            let mut server = cmd(dotnet, &[&[dll.as_str()][..], &args].concat());
                            server.path = dotnet.parent().map(|d| d.display().to_string()).into_iter().collect();
                            server
                        }
                        None => cmd(&file, &args),
                    }
                }
                Package::TypeScript => cmd(&file, &["--lsp", "--stdio"]),
                _ => match &node {
                    Some(node) => cmd(node, &[&file.display().to_string(), "--stdio"]),
                    None => continue,
                },
            };
            found.insert(*name, server);
        }
    }
    found
}

/// The programs (or, for Node, the scripts) package `p` installed into
/// `dir` runs its servers with, in the order of [`Package::server_names`].
fn entry_points(p: Package, dir: &Path) -> Vec<PathBuf> {
    let modules = dir.join("node_modules");
    match p {
        Package::Rust | Package::Dart | Package::OCaml | Package::Haskell => Vec::new(),
        Package::CSharp => vec![roslyn_exe(dir)],
        Package::TypeScript => vec![tsc_exe(dir)],
        Package::Python => vec![modules.join("pyright").join("langserver.index.js")],
        Package::Go => vec![gopls_exe(dir)],
        Package::Web => ["html", "css", "json", "eslint"]
            .map(|s| {
                modules.join("vscode-langservers-extracted").join("bin").join(format!("vscode-{s}-language-server"))
            })
            .into(),
        Package::Tailwind => {
            vec![modules.join("@tailwindcss").join("language-server").join("bin").join("tailwindcss-language-server")]
        }
    }
}

/// Roslyn's program in its folder `dir` (see [`install`] for how it gets
/// there).
fn roslyn_exe(dir: &Path) -> PathBuf {
    dir.join(format!("roslyn-language-server{}", std::env::consts::EXE_SUFFIX))
}

/// The first file named `name` in `dir` or its folders, `depth` deep.
fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in &entries {
        let path = entry.path();
        if entry.file_name() == name && path.is_file() {
            return Some(path);
        }
    }
    let folders = entries.iter().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
    folders.filter(|_| depth > 1).find_map(|e| find_file(&e.path(), name, depth - 1))
}

/// TypeScript 7's compiler, which is also its language server: a native
/// program in the npm package for this platform.
fn tsc_exe(dir: &Path) -> PathBuf {
    let os = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    dir.join("node_modules")
        .join("@typescript")
        .join(format!("typescript-{os}-{arch}"))
        .join("lib")
        .join(format!("tsc{}", std::env::consts::EXE_SUFFIX))
}

/// What `program args` prints, when it succeeds.
fn output(program: &Path, args: &[&str]) -> Option<String> {
    let out = install::quiet(program).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_served_by_their_kind() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let at = |name: &str| for_file(&dir.path().join(name));
        assert_eq!(at("main.rs"), [Package::Rust]);
        assert_eq!(at("Program.cs"), [Package::CSharp]);
        assert_eq!(at("main.dart"), [Package::Dart]);
        assert_eq!(at("App.tsx"), [Package::TypeScript]);
        assert_eq!(at("index.HTML"), [Package::Web]);
        assert_eq!(at("package.json"), [Package::Web]);
        assert_eq!(at("app.py"), [Package::Python]);
        assert_eq!(at("stubs.pyi"), [Package::Python]);
        assert_eq!(at("main.go"), [Package::Go]);
        assert_eq!(at("go.mod"), [Package::Go]);
        assert_eq!(at("parser.mly"), [Package::OCaml]);
        assert_eq!(at("dune-project"), [Package::OCaml]);
        assert_eq!(at("Main.hs"), [Package::Haskell]);
        assert_eq!(at("Bindings.hsc"), [Package::Haskell]);
        assert_eq!(at("lexer.mll"), [Package::OCaml]);
        assert_eq!(at("app.cabal"), [Package::Haskell]);
        assert!(at("notes.txt").is_empty() && at("Makefile").is_empty());
        assert!(at("a.mod").is_empty() && at("sand.dune").is_empty(), "only by their whole name");
    }

    #[test]
    fn a_project_with_its_own_ocaml_server_is_offered_none() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("app");
        let src = project.join("src");
        let bin = project.join("_opam").join("bin");
        let tools = dir.path().join("tools");
        for d in [&src, &bin, &tools, &project.join(".git")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(tools.join(format!("opam{}", std::env::consts::EXE_SUFFIX)), "").unwrap();
        let (opam, none) = (tools.as_os_str(), OsStr::new(""));
        assert!(!has_own_ocamllsp(&src, opam), "its switch has no server");
        std::fs::write(bin.join(format!("ocamllsp{}", std::env::consts::EXE_SUFFIX)), "").unwrap();
        assert!(has_own_ocamllsp(&src, opam));
        assert!(!has_own_ocamllsp(&src, none), "no opam to run it with");
        assert!(!has_own_ocamllsp(dir.path(), opam), "another project's");
    }

    #[test]
    fn eslint_and_tailwind_come_with_projects_that_use_them() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        let src = repo.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir(repo.join(".git")).unwrap();
        // Above the repository: not this project's.
        std::fs::write(dir.path().join("eslint.config.js"), "").unwrap();
        assert_eq!(for_file(&src.join("App.tsx")), [Package::TypeScript]);

        std::fs::write(repo.join("eslint.config.mjs"), "").unwrap();
        std::fs::write(repo.join("package.json"), r#"{"devDependencies":{"tailwindcss":"^4"}}"#).unwrap();
        assert_eq!(for_file(&src.join("App.tsx")), [Package::TypeScript, Package::Web, Package::Tailwind]);
        assert_eq!(for_file(&src.join("app.css")), [Package::Web, Package::Tailwind]);
        assert_eq!(for_file(&src.join("data.json")), [Package::Web], "no Tailwind in JSON");
    }

    #[test]
    fn versions_are_read_from_node_and_dotnet() {
        assert_eq!(node_major("v24.15.0\n"), Some(24));
        assert_eq!(node_major("garbage"), None);
        let sdks = "8.0.405 [C:\\Program Files\\dotnet\\sdk]\n10.0.100 [C:\\Program Files\\dotnet\\sdk]\n9.0.311 [x]\n";
        assert_eq!(sdk_major(sdks), Some(10));
        assert_eq!(sdk_major(""), None);
    }

    #[test]
    fn what_a_computer_lacks_is_named() {
        let none = Runtimes::default();
        assert_eq!(none.state(Package::CSharp, None), State::Needs("the .NET 10 SDK"));
        assert_eq!(none.state(Package::Rust, None), State::Needs("Rust, installed with rustup"));
        assert_eq!(none.state(Package::Dart, None), State::Needs("the Dart or Flutter SDK"));
        assert_eq!(none.state(Package::Python, None), State::Needs("Node.js 18 or newer"));
        assert_eq!(none.state(Package::Go, None), State::Needs("Go 1.21 or newer"));
        assert_eq!(none.state(Package::OCaml, None), State::Needs("OCaml, installed with opam"));
        assert_eq!(none.state(Package::Haskell, None), State::Needs("Haskell, installed with GHCup"));
        let old = Runtimes { dotnet_sdk_major: Some(9), node_major: Some(16), ..Runtimes::default() };
        assert_eq!(old.state(Package::CSharp, None), State::Needs("the .NET 10 SDK"));
        let npm = Runtimes { npm: Some("npm".into()), node: Some("node".into()), node_major: Some(16), ..old };
        assert_eq!(npm.state(Package::Web, None), State::Needs("Node.js 18 or newer"));
        let installs = State::Missing { download: Vec::new() };
        assert_eq!(npm.state(Package::TypeScript, None), installs, "TypeScript 7 doesn't run on Node");
        let web = Package::Web.pinned();
        assert_eq!(npm.state(Package::Web, Some(web)), State::Needs("Node.js 18 or newer"), "installed, can't run");
    }

    #[test]
    fn what_a_computer_lacks_can_be_downloaded() {
        let none = Runtimes { download: true, ..Runtimes::default() };
        let node = State::Missing { download: vec![Runtime::Node] };
        for p in [Package::TypeScript, Package::Web, Package::Tailwind, Package::Python] {
            assert_eq!(none.state(p, None), node, "{p:?}");
        }
        assert_eq!(none.state(Package::Rust, None), State::Needs("Rust, installed with rustup"));
        let dotnet = State::Missing { download: vec![Runtime::Dotnet] };
        assert_eq!(none.state(Package::CSharp, None), dotnet);
        let sdk9 = Runtimes { dotnet: Some("dotnet".into()), dotnet_sdk_major: Some(9), ..none.clone() };
        assert_eq!(sdk9.state(Package::CSharp, None), dotnet, "too old");
        assert_eq!(none.state(Package::Dart, None), State::Missing { download: vec![Runtime::Dart] });
        let older = State::Installed { outdated: true };
        assert_eq!(none.state(Package::Dart, Some("3.0.0")), older, "Terminal Rooster's, older");
        let flutter = Runtimes { dart: Some("dart".into()), ..none.clone() };
        let current = Package::Dart.pinned();
        assert_eq!(flutter.state(Package::Dart, Some(current)), State::Installed { outdated: false });
        assert!(flutter.to_download(Package::Dart).is_empty(), "the computer's own will do");
        let old = Runtimes { npm: Some("npm".into()), node: Some("node".into()), node_major: Some(16), ..none };
        assert_eq!(old.state(Package::Web, None), node, "too old");
        let web = Package::Web.pinned();
        assert_eq!(old.state(Package::Web, Some(web)), node, "installed, can't run");
        assert_eq!(old.state(Package::TypeScript, None), State::Missing { download: Vec::new() }, "npm will do");
        let gone = Runtimes { download: true, ..Runtimes::default() };
        let ts = State::Installed { outdated: true };
        assert_eq!(gone.state(Package::TypeScript, Some("typescript@7.0.0")), ts, "runs without Node, updates with it");
    }

    #[test]
    fn an_older_install_can_be_updated() {
        let rt = Runtimes { dotnet_sdk_major: Some(10), ..Runtimes::default() };
        let now = Package::CSharp.pinned();
        assert_eq!(rt.state(Package::CSharp, Some(now)), State::Installed { outdated: false });
        assert_eq!(rt.state(Package::CSharp, Some("5.0.0")), State::Installed { outdated: true });
        let no_sdk = Runtimes::default();
        assert_eq!(no_sdk.state(Package::CSharp, Some("5.0.0")), State::Installed { outdated: false }, "can't update");
        assert_eq!(rt.state(Package::CSharp, None), State::Missing { download: Vec::new() });
    }

    #[test]
    fn go_is_the_computers_own_or_downloaded() {
        let none = Runtimes { download: true, ..Runtimes::default() };
        assert_eq!(none.state(Package::Go, None), State::Missing { download: vec![Runtime::Go] });
        let gopls = Package::Go.pinned();
        let missing = State::Missing { download: vec![Runtime::Go] };
        assert_eq!(none.state(Package::Go, Some(gopls)), missing, "gopls can't run without go");
        let go = Runtimes { go: Some("go".into()), ..Runtimes::default() };
        assert_eq!(go.state(Package::Go, None), State::Missing { download: Vec::new() });
        assert_eq!(go.state(Package::Go, Some(gopls)), State::Installed { outdated: false });
        let older = "golang.org/x/tools/gopls@v0.1.0";
        assert_eq!(go.state(Package::Go, Some(older)), State::Installed { outdated: true });
    }

    #[test]
    fn a_go_too_old_to_build_gopls_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let exe = format!("go{}", std::env::consts::EXE_SUFFIX);
        let install = |name: &str, version: Option<&str>| {
            let bin = dir.path().join(name).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join(&exe), "").unwrap();
            if let Some(version) = version {
                std::fs::write(dir.path().join(name).join("VERSION"), version).unwrap();
            }
            bin
        };
        let old = install("old", Some("go1.19.8\ntime 2023-04-04T18:00:00Z\n"));
        let new = install("new", Some("go1.27.4\ntime 2026-11-03T18:00:00Z\n"));
        let shim = install("shim", None);
        assert_eq!(go_minor(&old.join(&exe)), Some(19));
        assert_eq!(go_minor(&new.join(&exe)), Some(27));
        assert_eq!(go_minor(&shim.join(&exe)), None);
        assert_eq!(own_go(old.as_os_str()), None);
        assert_eq!(own_go(new.as_os_str()), Some(new.join(&exe)));
        assert_eq!(own_go(shim.as_os_str()), Some(shim.join(&exe)), "taken to be new enough");
        // The next one on PATH isn't looked for: the first is the one in use.
        let both = std::env::join_paths([&old, &new]).unwrap();
        assert_eq!(own_go(&both), None);
    }

    #[test]
    fn haskell_downloads_what_the_computer_lacks_of_it() {
        let none = Runtimes { download: true, ..Runtimes::default() };
        let all = vec![Runtime::Ghc, Runtime::Cabal, Runtime::Hls];
        assert_eq!(none.state(Package::Haskell, None), State::Missing { download: all });
        // GHC and Cabal of the computer's own are the ones its projects use.
        let ghc = Runtimes { ghc: Some("ghc".into()), cabal: Some("cabal".into()), ..none.clone() };
        assert_eq!(ghc.to_download(Package::Haskell), [Runtime::Hls]);
        let hls = Package::Haskell.pinned();
        assert_eq!(ghc.state(Package::Haskell, Some(hls)), State::Installed { outdated: false });
        assert_eq!(ghc.state(Package::Haskell, Some("2.0.0.0")), State::Installed { outdated: true });
        // What Terminal Rooster has already isn't downloaded again.
        let kept = Runtimes { ours: vec![Runtime::Ghc, Runtime::Cabal], ..none.clone() };
        assert_eq!(kept.state(Package::Haskell, None), State::Missing { download: vec![Runtime::Hls] });
        let whole = Runtimes { ours: vec![Runtime::Ghc, Runtime::Cabal, Runtime::Hls], ..none.clone() };
        assert_eq!(whole.state(Package::Haskell, Some(hls)), State::Installed { outdated: false });
        // All downloaded, but not set up to the end (Cabal's list of
        // packages): installing goes on from there.
        assert_eq!(whole.state(Package::Haskell, None), State::Missing { download: Vec::new() });
        // GHCup installs the server where the computer has GHCup.
        let ghcup = Runtimes { ghcup: Some("ghcup".into()), ..none };
        assert_eq!(ghcup.state(Package::Haskell, None), State::Missing { download: Vec::new() });
        let linux = Runtimes { ghcup: Some("ghcup".into()), ..Runtimes::default() };
        assert_eq!(linux.state(Package::Haskell, None), State::Missing { download: Vec::new() });
    }

    #[test]
    fn ocaml_builds_in_a_switch_or_downloads_opam() {
        let none = Runtimes { download: true, ..Runtimes::default() };
        assert_eq!(none.state(Package::OCaml, None), State::Missing { download: vec![Runtime::Opam] });
        let opam = Package::OCaml.pinned();
        assert_eq!(none.state(Package::OCaml, Some(opam)), State::Installed { outdated: false });
    }

    #[test]
    fn dart_runs_from_flutter_sdk_or_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let exe = format!("dart{}", std::env::consts::EXE_SUFFIX);
        let flutter = dir.path().join("flutter").join("bin");
        let sdk = flutter.join("cache").join("dart-sdk").join("bin");
        let plain = dir.path().join("dart-sdk").join("bin");
        let empty = dir.path().join("empty");
        for d in [&sdk, &plain, &empty] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Flutter's own dart is a script; its SDK's program is used.
        std::fs::write(flutter.join(if cfg!(windows) { "dart.bat" } else { "dart" }), "").unwrap();
        std::fs::write(sdk.join(&exe), "").unwrap();
        std::fs::write(plain.join(&exe), "").unwrap();
        let path = |dirs: &[&PathBuf]| std::env::join_paths(dirs).unwrap();
        assert_eq!(dart_in(&path(&[&empty, &flutter, &plain])), Some(sdk.join(&exe)));
        assert_eq!(dart_in(&path(&[&plain, &flutter])), Some(plain.join(&exe)), "the first on PATH");
        assert_eq!(dart_in(&path(&[&empty])), None);
    }

    #[test]
    fn typescript_runs_its_native_compiler() {
        let exe = tsc_exe(Path::new("ts"));
        let rel: Vec<_> = exe.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        assert_eq!(rel[..3], ["ts", "node_modules", "@typescript"]);
        assert!(rel[3].starts_with("typescript-") && rel[4] == "lib", "{rel:?}");
    }
}
