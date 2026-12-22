//! Build automation for TerminalRooster.
//!
//! ```text
//! cargo xtask setup [--check]                 find or install what building needs
//! cargo xtask package [deb|rpm|all|windows]   build release packages into dist/
//! cargo xtask remote                           build the helpers for remote hosts
//! ```
//!
//! `remote` builds `terminalrooster-remote`, which Terminal Rooster copies to
//! the computers it reaches over SSH, for every system and processor in
//! [`HELPERS`], and gathers them in `target/helpers/`, where a build of the app
//! finds them. The Linux ones are linked statically with musl, so they run on
//! any Linux. Building for another system takes `zig` and `cargo-zigbuild`
//! (they bring the C compiler and libraries of each system, for the bundled
//! SQLite); the ones for macOS need Apple's SDK, so only a Mac builds them.
//! Without zig, Linux still builds its own, with `musl-gcc` (Debian/Ubuntu
//! `musl-tools`), else `clang`. Rust targets that are missing are added.
//!
//! `setup` is in `setup.rs`. With no format, `package` builds the installer on
//! Windows and the `.deb` and `.rpm` (`all`) elsewhere.
//!
//! Packages bring the helpers for every system: the one for their own is built
//! along with them, by the system's own tools, and the others are taken from
//! the folder in `TERMINALROOSTER_HELPERS` (all of them have to be there: the
//! release workflow builds them on a Mac first), or else built here as far as
//! this computer can.
//!
//! Linux packaging builds the release binary, stages every installed file
//! under `target/release/packaging-root/` (binary, helpers, desktop entry,
//! AppStream metadata and the hicolor icons from `packaging/icons/`), then
//! runs `cargo deb` and `cargo generate-rpm`, whose file lists live in
//! `crates/termroost-iced/Cargo.toml`.
//!
//! The Windows installer is built by NSIS from `packaging/windows/terminalrooster.nsi`.

mod setup;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const APP_ID: &str = "io.github.Davenport_Physics.TerminalRooster";
/// hicolor sizes shipped; each comes from `packaging/icons/terminalrooster-<size>.png`.
const ICON_SIZES: [u32; 10] = [16, 24, 32, 48, 64, 96, 128, 192, 256, 512];

/// A folder with the helpers for every system, for packages to bring.
const HELPERS_ENV: &str = "TERMINALROOSTER_HELPERS";

/// The helper for one system and processor.
#[derive(Clone, Copy, PartialEq)]
struct Helper {
    /// As `std::env::consts` names them.
    os: &'static str,
    arch: &'static str,
    /// The Rust target it is built for.
    triple: &'static str,
}

const HELPERS: [Helper; 6] = [
    Helper { os: "linux", arch: "x86_64", triple: "x86_64-unknown-linux-musl" },
    Helper { os: "linux", arch: "aarch64", triple: "aarch64-unknown-linux-musl" },
    Helper { os: "windows", arch: "x86_64", triple: "x86_64-pc-windows-gnu" },
    Helper { os: "windows", arch: "aarch64", triple: "aarch64-pc-windows-gnullvm" },
    Helper { os: "macos", arch: "x86_64", triple: "x86_64-apple-darwin" },
    Helper { os: "macos", arch: "aarch64", triple: "aarch64-apple-darwin" },
];

impl Helper {
    /// Its name among those for other systems, which the app looks for (see
    /// `termroost_core::remote::bootstrap`).
    fn file(&self) -> String {
        let exe = if self.os == "windows" { ".exe" } else { "" };
        format!("terminalrooster-remote-{}-{}{exe}", self.os, self.arch)
    }

    /// Whether it is for a computer like this one.
    fn is_for_here(&self) -> bool {
        (self.os, self.arch) == (std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Where cargo puts it.
    fn built(&self) -> PathBuf {
        let exe = if self.os == "windows" { ".exe" } else { "" };
        root().join("target").join(self.triple).join(format!("release/terminalrooster-remote{exe}"))
    }
}

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["setup"] => setup::setup(false),
        ["setup", "--check"] => setup::setup(true),
        ["package"] if cfg!(windows) => package_windows(),
        ["package"] | ["package", "all"] => package(true, true),
        ["package", "deb"] => package(true, false),
        ["package", "rpm"] => package(false, true),
        ["package", "windows"] => package_windows(),
        ["remote"] => remote(),
        _ => {
            eprintln!("usage: cargo xtask setup [--check]");
            eprintln!("       cargo xtask package [deb|rpm|all|windows]");
            eprintln!("       cargo xtask remote");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("workspace root").to_path_buf()
}

fn cargo() -> Command {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.current_dir(root());
    cmd
}

fn run(cmd: &mut Command) -> Result<()> {
    eprintln!("$ {cmd:?}");
    let status = cmd.status().map_err(|e| format!("could not run {:?}: {e}", cmd.get_program()))?;
    if status.success() { Ok(()) } else { Err(format!("{:?} failed ({status})", cmd.get_program())) }
}

/// Fails early with install instructions when a cargo subcommand is missing.
fn require_tool(subcommand: &str, crate_name: &str) -> Result<()> {
    let ok = cargo().args([subcommand, "--version"]).output().is_ok_and(|o| o.status.success());
    if ok {
        Ok(())
    } else {
        Err(format!("`cargo {subcommand}` is not installed; run: cargo install --locked {crate_name}"))
    }
}

/// The workspace version, from `[workspace.package]`.
fn version() -> Result<String> {
    let text = std::fs::read_to_string(root().join("Cargo.toml")).map_err(|e| e.to_string())?;
    let section = text.split("[workspace.package]").nth(1).ok_or("no [workspace.package] in Cargo.toml")?;
    section
        .lines()
        .find_map(|l| l.trim().strip_prefix("version = \"").and_then(|v| v.strip_suffix('"')))
        .map(str::to_owned)
        .ok_or_else(|| "no version in [workspace.package]".into())
}

fn package(deb: bool, rpm: bool) -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Err("the .deb and .rpm package the native Linux terminalrooster; build them on Linux".into());
    }
    if deb {
        require_tool("deb", "cargo-deb")?;
    }
    if rpm {
        require_tool("generate-rpm", "cargo-generate-rpm")?;
    }
    let root = root();
    let version = version()?;
    let metainfo = root.join(format!("packaging/linux/{APP_ID}.metainfo.xml"));
    let metainfo_text = std::fs::read_to_string(&metainfo).map_err(|e| format!("{}: {e}", metainfo.display()))?;
    if !metainfo_text.contains(&format!("<release version=\"{version}\"")) {
        return Err(format!(
            "{} has no <release version=\"{version}\"> entry; add one for this version",
            metainfo.display()
        ));
    }

    run(cargo().args(["build", "--release", "--locked", "-p", "termroost-iced"]))?;
    let own = build_own_linux_helper()?;
    let mut helpers = other_helpers()?;
    helpers.push(own);
    stage(&root, &helpers)?;

    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).map_err(|e| e.to_string())?;
    if deb {
        // Already stripped by the release profile (debug info only; symbols kept).
        run(cargo().args(["deb", "-p", "termroost-iced", "--no-build", "--no-strip", "--output"]).arg(&dist))?;
    }
    if rpm {
        run(cargo().args(["generate-rpm", "-p", "crates/termroost-iced", "--output"]).arg(&dist))?;
    }
    eprintln!("\npackages in {}:", dist.display());
    let mut files: Vec<_> = std::fs::read_dir(&dist).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).collect();
    files.sort();
    for f in files.iter().filter(|f| f.to_string_lossy().contains(&version)) {
        eprintln!("  {}", f.display());
    }
    Ok(())
}

/// Builds `dist/TerminalRooster-<version>-<arch>-setup.exe` with NSIS.
fn package_windows() -> Result<()> {
    if !cfg!(windows) {
        return Err("the Windows installer packages the native terminalrooster.exe; build it on Windows".into());
    }
    let makensis = find_makensis()?;
    let root = root();
    let version = version()?;
    let quad = version_quad(&version)?;
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };

    run(cargo().args(["build", "--release", "--locked", "-p", "termroost-iced"]))?;
    let helper = build_windows_remote()?;
    // Next to the app, under their own names.
    let others = root.join("target/release/packaging-helpers");
    fresh_folder(&others)?;
    for (helper, from) in other_helpers()? {
        copy_file(&from, &others.join(helper.file()))?;
    }

    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).map_err(|e| e.to_string())?;
    let out = dist.join(format!("TerminalRooster-{version}-{arch}-setup.exe"));
    run(Command::new(&makensis)
        .arg("/V2")
        .arg(format!("/DVERSION={version}"))
        .arg(format!("/DVERSION_QUAD={quad}"))
        .arg(format!("/DROOT={}", root.display()))
        .arg(format!("/DREMOTE_EXE={}", helper.display()))
        .arg(format!("/DHELPERS={}", others.display()))
        .arg(format!("/DOUTFILE={}", out.display()))
        .arg(root.join("packaging/windows/terminalrooster.nsi")))?;
    eprintln!("\ninstaller: {}", out.display());
    Ok(())
}

/// Builds the helper the app copies to other Windows computers, and returns
/// where it is. Such a computer has nothing installed for it, so the C
/// runtime is linked into it (as the Linux one is built static): otherwise
/// it would need the Visual C++ runtime there. It is built by itself, in a
/// target folder of its own: built with the app, it would get the app's
/// features (dictation, with its speech and sound libraries), and its
/// flags are not the app's.
fn build_windows_remote() -> Result<PathBuf> {
    let target = root().join("target").join("remote-static");
    let mut flags = std::env::var("RUSTFLAGS").unwrap_or_default();
    flags.push_str(" -C target-feature=+crt-static");
    run(cargo()
        .args(["build", "--release", "--locked", "-p", "termroost-remote", "--target-dir"])
        .arg(&target)
        .env("RUSTFLAGS", flags.trim()))?;
    let built = target.join("release").join("terminalrooster-remote.exe");
    eprintln!("helper for Windows hosts: {}", built.display());
    Ok(built)
}

/// `makensis` from `MAKENSIS`, `PATH` or the default NSIS install folders.
fn find_makensis() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("MAKENSIS") {
        return Ok(path.into());
    }
    if Command::new("makensis").arg("/VERSION").output().is_ok_and(|o| o.status.success()) {
        return Ok("makensis".into());
    }
    ["ProgramFiles(x86)", "ProgramFiles"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|dir| Path::new(&dir).join("NSIS").join("makensis.exe"))
        .find(|p| p.is_file())
        .ok_or_else(|| "NSIS is not installed; run `winget install NSIS.NSIS` or set MAKENSIS to makensis.exe".into())
}

/// Windows version resources need four numbers: `0.2.0-beta.1` becomes `0.2.0.0`.
fn version_quad(version: &str) -> Result<String> {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.parse::<u16>().is_err()) {
        return Err(format!("version {version} is not MAJOR.MINOR.PATCH"));
    }
    Ok(format!("{core}.0"))
}

/// Builds every helper this computer can, into `target/helpers/`.
fn remote() -> Result<()> {
    let folder = root().join("target/helpers");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let built = if has_zig() {
        build_helpers(|_| true)?
    } else if cfg!(target_os = "linux") {
        vec![build_own_linux_helper()?]
    } else {
        return Err(format!("building the helpers for other systems needs zig and cargo-zigbuild; run: {}", get_zig()));
    };
    for (helper, from) in &built {
        copy_file(from, &folder.join(helper.file()))?;
    }
    eprintln!("\nhelpers for remote hosts in {}:", folder.display());
    for helper in HELPERS {
        let made = built.iter().any(|(b, _)| *b == helper);
        let there = folder.join(helper.file()).is_file();
        let note = match (made, there) {
            (true, _) => "",
            (false, true) => "  (not built now: the one that was there)",
            (false, false) => "  MISSING: hosts like this can't be used",
        };
        eprintln!("  {}{note}", helper.file());
    }
    if built.len() < HELPERS.len() {
        if !has_zig() {
            eprintln!("\nfor those of other systems, run this again after: {}", get_zig());
        }
        if !cfg!(target_os = "macos") {
            eprintln!("\nonly a Mac builds those for macOS: run this there, and copy its target/helpers here");
        }
    }
    Ok(())
}

/// The helpers a package brings beside the one for its own system.
fn other_helpers() -> Result<Vec<(Helper, PathBuf)>> {
    if let Some(folder) = std::env::var_os(HELPERS_ENV).filter(|f| !f.is_empty()) {
        // (Relative to where cargo was started, as this is.)
        let folder = std::path::absolute(PathBuf::from(folder)).map_err(|e| e.to_string())?;
        return helpers_in(&folder);
    }
    if !has_zig() {
        eprintln!("note: this package won't reach hosts of other systems: it has no helper for them.");
        eprintln!("      Set {HELPERS_ENV} to a folder that has them (cargo xtask remote on a Mac), or run:");
        eprintln!("      {}", get_zig());
        return Ok(Vec::new());
    }
    if !cfg!(target_os = "macos") {
        eprintln!("note: this package won't reach Macs: only a Mac builds the helpers for them (see {HELPERS_ENV})");
    }
    build_helpers(|helper| !helper.is_for_here())
}

/// Those in `folder`, less the one for this system. All have to be there:
/// a package that can't reach some hosts isn't noticed until someone tries.
fn helpers_in(folder: &Path) -> Result<Vec<(Helper, PathBuf)>> {
    let others: Vec<_> = HELPERS.iter().filter(|h| !h.is_for_here()).map(|h| (*h, folder.join(h.file()))).collect();
    let missing: Vec<String> = others.iter().filter(|(_, path)| !path.is_file()).map(|(h, _)| h.file()).collect();
    if missing.is_empty() { Ok(others) } else { Err(format!("{} lacks {}", folder.display(), missing.join(", "))) }
}

/// Builds those helpers of the `wanted` that this computer can, with zig
/// (Macs' with Apple's tools, on a Mac).
fn build_helpers(wanted: impl Fn(&Helper) -> bool) -> Result<Vec<(Helper, PathBuf)>> {
    let can = |helper: &Helper| helper.os != "macos" || cfg!(target_os = "macos");
    let mut built = Vec::new();
    for helper in HELPERS.into_iter().filter(|h| can(h) && wanted(h)) {
        if cfg!(target_os = "linux") && helper.is_for_here() && has_musl_compiler() {
            built.push(build_own_linux_helper()?);
            continue;
        }
        add_target(helper.triple)?;
        let build = if helper.os == "macos" { "build" } else { "zigbuild" };
        run(cargo().args([build, "--release", "--locked", "-p", "termroost-remote", "--target", helper.triple]))?;
        built.push((helper, helper.built()));
    }
    Ok(built)
}

fn runs(tool: &str, arg: &str) -> bool {
    Command::new(tool).arg(arg).output().is_ok_and(|o| o.status.success())
}

/// Whether zig and cargo-zigbuild are here, to build for other systems.
fn has_zig() -> bool {
    runs("zig", "version") && runs("cargo-zigbuild", "--version")
}

/// How to get them.
fn get_zig() -> &'static str {
    if cfg!(target_os = "macos") {
        "brew install zig cargo-zigbuild"
    } else if cfg!(windows) {
        "winget install zig.zig; cargo install --locked cargo-zigbuild"
    } else {
        "cargo install --locked cargo-zigbuild (and install zig, from your system or ziglang.org/download)"
    }
}

/// Whether Linux's own tools can build a helper with musl.
fn has_musl_compiler() -> bool {
    runs("musl-gcc", "--version") || runs("clang", "--version")
}

/// The helper for Linux computers with this one's processor, built on Linux
/// with musl by its own tools (see the module docs), and where it is.
fn build_own_linux_helper() -> Result<(Helper, PathBuf)> {
    let helper = HELPERS
        .into_iter()
        .find(|h| h.os == "linux" && h.arch == std::env::consts::ARCH)
        .ok_or_else(|| format!("no Linux helper for this processor ({})", std::env::consts::ARCH))?;
    let triple = helper.triple;
    add_target(triple)?;
    let env_key = triple.replace('-', "_");
    let mut build = cargo();
    build.args(["build", "--release", "--locked", "-p", "termroost-remote", "--target", triple]);
    if !runs("musl-gcc", "--version") {
        if !has_musl_compiler() {
            return Err("no C compiler for musl: install musl-gcc (musl-tools) or clang".into());
        }
        // clang builds SQLite against this system's headers: without asking
        // for the `open64`-style names, which musl doesn't have (and 64-bit
        // Linux doesn't need).
        build.env(format!("CC_{env_key}"), "clang");
        build.env(format!("CFLAGS_{env_key}"), "-DSQLITE_DISABLE_LFS");
        if runs("llvm-ar", "--version") {
            build.env(format!("AR_{env_key}"), "llvm-ar");
        }
    }
    run(&mut build)?;
    eprintln!("static helper for remote hosts: {}", helper.built().display());
    Ok((helper, helper.built()))
}

/// Adds the Rust target when it isn't installed. (Without rustup there is no
/// telling: the build says so then.)
fn add_target(triple: &str) -> Result<()> {
    let installed = Command::new("rustup").args(["target", "list", "--installed"]).current_dir(root()).output();
    if installed.is_ok_and(|o| !String::from_utf8_lossy(&o.stdout).lines().any(|l| l.trim() == triple)) {
        run(Command::new("rustup").args(["target", "add", triple]).current_dir(root()))?;
    }
    Ok(())
}

fn fresh_folder(folder: &Path) -> Result<()> {
    if folder.exists() {
        std::fs::remove_dir_all(folder).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    std::fs::copy(from, to).map(drop).map_err(|e| format!("copying {}: {e}", from.display()))
}

/// Lays out every installed file under `target/release/packaging-root`.
/// `helpers`: those for remote hosts, and where each is.
fn stage(root: &Path, helpers: &[(Helper, PathBuf)]) -> Result<()> {
    let stage = root.join("target/release/packaging-root");
    fresh_folder(&stage)?;
    let copy = |from: PathBuf, to: &str| -> Result<()> {
        let to = stage.join(to);
        std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| e.to_string())?;
        copy_file(&from, &to)
    };
    let exe = if cfg!(windows) { "terminalrooster.exe" } else { "terminalrooster" };
    copy(root.join("target/release").join(exe), "usr/bin/terminalrooster")?;
    // Where Terminal Rooster looks for them (see termroost_core::remote::bootstrap).
    for (helper, from) in helpers {
        copy(from.clone(), &format!("usr/lib/terminalrooster/{}", helper.file()))?;
    }
    copy(root.join(format!("packaging/linux/{APP_ID}.desktop")), &format!("usr/share/applications/{APP_ID}.desktop"))?;
    copy(
        root.join(format!("packaging/linux/{APP_ID}.metainfo.xml")),
        &format!("usr/share/metainfo/{APP_ID}.metainfo.xml"),
    )?;

    for size in ICON_SIZES {
        let src = root.join(format!("packaging/icons/terminalrooster-{size}.png"));
        let icon = image::open(&src).map_err(|e| format!("{}: {e}", src.display()))?;
        if (icon.width(), icon.height()) != (size, size) {
            return Err(format!("{} is {}x{}, expected {size}x{size}", src.display(), icon.width(), icon.height()));
        }
        copy(src, &format!("usr/share/icons/hicolor/{size}x{size}/apps/{APP_ID}.png"))?;
    }
    eprintln!("staged files in {}", stage.display());
    Ok(())
}
