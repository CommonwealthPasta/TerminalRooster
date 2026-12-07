//! Installing a [`Package`] with the computer's own npm, dotnet, rustup, go
//! or opam, or with a runtime Terminal Rooster downloads first.

use std::path::Path;
use std::process::{Command, Stdio};

use super::{DONE_FILE, Package, Runtime, Runtimes, Step, entry_points, package_dir, servers};
use crate::Error;

/// Installs `p` (again, if it was), reporting each step to `progress` and
/// blocking until it is done: run it on a thread. Afterwards Neovim setups
/// that are running start its servers.
pub fn install(p: Package, progress: &dyn Fn(Step)) -> crate::Result<()> {
    let mut rt = Runtimes::detect();
    let downloads = rt.to_download(p);
    for r in &downloads {
        r.install(&|step| progress(Step::Runtime(*r, step)))?;
    }
    if !downloads.is_empty() {
        rt = Runtimes::detect();
    }
    progress(Step::Servers);
    match p {
        Package::Rust => {
            let rustup = rt.rustup.as_deref().ok_or(Error::NotFound("rustup"))?;
            run(quiet(rustup).args(["component", "add", "rust-analyzer", "clippy"]), "rustup")?;
            if !servers().contains_key("rust-analyzer") {
                return Err(Error::Invalid("rustup added rust-analyzer, but it doesn't run".into()));
            }
        }
        Package::CSharp => {
            let dotnet = rt.dotnet.as_deref().ok_or(Error::NotFound("dotnet"))?;
            let dir = package_dir(p).ok_or(Error::NoDataDir)?;
            let tool = dir.with_file_name("roslyn-tool");
            let result = install_roslyn(dotnet, &tool, &dir);
            let _ = std::fs::remove_dir_all(&tool);
            result?;
            finish(p, &dir)?;
        }
        Package::TypeScript | Package::Web | Package::Tailwind | Package::Python => {
            let npm = rt.npm.as_deref().ok_or(Error::NotFound("npm"))?;
            let dir = fresh_dir(p)?;
            // No install scripts: none of these packages needs one.
            let mut cmd = quiet(npm);
            cmd.args(["install", "--no-fund", "--no-audit", "--ignore-scripts", "--loglevel=error", "--prefix"])
                .arg(&dir)
                .arg(p.pinned())
                .current_dir(&dir);
            run(&mut cmd, "npm")?;
            finish(p, &dir)?;
        }
        // Its server comes with the Dart SDK, downloaded above.
        Package::Dart => {
            super::dart().ok_or(Error::NotFound("dart"))?;
        }
        Package::Go => {
            let go = rt.go.as_deref().ok_or(Error::NotFound("go"))?;
            let dir = fresh_dir(p)?;
            let work = dir.with_file_name("gopls-build");
            let result = build_gopls(go, &work, &dir);
            let _ = std::fs::remove_dir_all(&work);
            result?;
            finish(p, &dir)?;
        }
        Package::OCaml => rt.opam.as_ref().ok_or(Error::NotFound("opam"))?.install(progress)?,
        Package::Haskell => {
            // The server was downloaded above, unless GHCup is to get it.
            if !servers().contains_key("hls") {
                let missing = "Haskell Language Server is there, but GHC or Cabal is missing";
                let ghcup = rt.ghcup.as_deref().ok_or_else(|| Error::Invalid(missing.into()))?;
                // The version GHCup recommends, made the one on PATH.
                run(quiet(ghcup).args(["install", "hls", "recommended"]), "ghcup")?;
                run(quiet(ghcup).args(["set", "hls", "recommended"]), "ghcup")?;
                if !servers().contains_key("hls") {
                    let unseen = format!("GHCup installed it, but {} isn't on PATH", super::HLS_WRAPPER);
                    return Err(Error::Invalid(unseen));
                }
            }
            // Whenever it is missing, not only right after the download:
            // an install can stop before this, or this can fail.
            if super::lacks_cabal_index(&std::env::var_os("PATH").unwrap_or_default()) {
                progress(Step::Slow("Getting Cabal's list of packages…"));
                update_cabal()?;
            }
        }
    }
    if let Err(e) = super::nvim::write_servers() {
        tracing::warn!(error = %e, "could not tell Neovim about the new language servers");
    }
    tracing::info!(package = ?p, "installed language support");
    Ok(())
}

/// Installs the `roslyn-language-server` dotnet tool into `tool`, then
/// moves the server's own folder to `dir`. In the tool's store it is so
/// deep (`.store/roslyn-language-server/<version>/roslyn-language-server.<rid>/<version>/tools/<tfm>/<rid>`)
/// that on Windows its path can pass the 260 characters a program may be
/// started from, and its batch file stand-in needs a shell to start.
fn install_roslyn(dotnet: &Path, tool: &Path, dir: &Path) -> crate::Result<()> {
    for d in [tool, dir] {
        if d.exists() {
            std::fs::remove_dir_all(d)?;
        }
    }
    std::fs::create_dir_all(tool)?;
    let mut cmd = quiet(dotnet);
    cmd.args(["tool", "install", "roslyn-language-server", "--version", Package::CSharp.pinned(), "--tool-path"])
        .arg(tool)
        // Not in a project, whose global.json could ask for an older SDK.
        .current_dir(tool)
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_NOLOGO", "1")
        // What an SDK's first run does otherwise: add its tools folder to
        // the user's PATH and make a certificate for ASP.NET Core.
        .env("DOTNET_ADD_GLOBAL_TOOLS_TO_PATH", "false")
        .env("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false");
    run(&mut cmd, "dotnet")?;
    let exe = format!("roslyn-language-server{}", std::env::consts::EXE_SUFFIX);
    let store = tool.join(".store").join("roslyn-language-server");
    let server = super::find_file(&store, &exe, 7).and_then(|f| f.parent().map(Path::to_path_buf));
    let server = server.ok_or_else(|| Error::Invalid(format!("the dotnet tool has no {exe}")))?;
    std::fs::rename(server, dir)?;
    Ok(())
}

/// Builds gopls into `dir` with `go install`. What Go downloads and
/// compiles for that goes into `work`, to be deleted, not into Go's own
/// folders in the user's.
fn build_gopls(go: &Path, work: &Path, dir: &Path) -> crate::Result<()> {
    if work.exists() {
        std::fs::remove_dir_all(work)?;
    }
    std::fs::create_dir_all(work)?;
    let mut cmd = quiet(go);
    cmd.args(["install", Package::Go.pinned()])
        // Not in a project, whose go.mod could ask for another Go.
        .current_dir(work)
        .env("GOBIN", dir)
        .env("GOPATH", work.join("path"))
        .env("GOCACHE", work.join("cache"))
        // Go keeps the modules it downloads read-only; these can be deleted.
        .env("GOFLAGS", "-modcacherw")
        // Go refuses to install for another system than this one.
        .env_remove("GOOS")
        .env_remove("GOARCH")
        // gopls is all Go: no C compiler is looked for.
        .env("CGO_ENABLED", "0");
    // A GOROOT left in the environment (by an older Go, say) would send
    // Terminal Rooster's own Go to another's files.
    if let Some(ours) = Runtime::Go.installed().filter(|ours| ours == go)
        && let Some(goroot) = ours.parent().and_then(Path::parent)
    {
        cmd.env("GOROOT", goroot);
    }
    run(&mut cmd, "go")
}

/// Downloads the list of Hackage's packages for Terminal Rooster's own
/// Cabal, which a project with dependencies can't be loaded without.
fn update_cabal() -> crate::Result<()> {
    let cabal = Runtime::Cabal.installed().ok_or(Error::NotFound("cabal"))?;
    let home = super::cabal_home().ok_or(Error::NoDataDir)?;
    run(quiet(&cabal).arg("update").env("CABAL_DIR", home), "cabal")
}

/// `p`'s folder, emptied of an earlier install.
fn fresh_dir(p: Package) -> crate::Result<std::path::PathBuf> {
    let dir = package_dir(p).ok_or(Error::NoDataDir)?;
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Marks the install done, once its servers are where they should be.
fn finish(p: Package, dir: &Path) -> crate::Result<()> {
    if let Some(missing) = entry_points(p, dir).into_iter().find(|f| !f.is_file()) {
        let name = missing.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        return Err(Error::Invalid(format!("the install has no {name}")));
    }
    std::fs::write(dir.join(DONE_FILE), p.pinned())?;
    Ok(())
}

/// Runs `cmd`; an error carries the end of what `tool` said.
pub(super) fn run(cmd: &mut Command, tool: &str) -> crate::Result<()> {
    run_with(cmd, tool, |_| None)
}

/// Runs `cmd`; an error carries the line `pick` takes from what `tool`
/// said, or the last one.
pub(super) fn run_with(cmd: &mut Command, tool: &str, pick: fn(&str) -> Option<&str>) -> crate::Result<()> {
    let out = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).output()?;
    if out.status.success() {
        return Ok(());
    }
    let said = [&out.stderr, &out.stdout].map(|b| String::from_utf8_lossy(b).trim().to_owned());
    let said = said.iter().find(|s| !s.is_empty()).map_or("", String::as_str);
    tracing::warn!(tool, status = %out.status, output = said, "installing language support failed");
    let last = || said.lines().rev().find(|l| !l.trim().is_empty());
    // One line of a tool's can be very long (a list of packages, a path).
    let line: String = pick(said).or_else(last).unwrap_or("").trim().chars().take(MAX_ERROR).collect();
    Err(Error::Invalid(if line.is_empty() {
        format!("{tool} failed ({})", out.status)
    } else {
        format!("{tool}: {line}")
    }))
}

/// How much of a tool's line an error carries, in characters.
const MAX_ERROR: usize = 240;

/// `program`, started without a console window or input.
pub(super) fn quiet(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::session::shell::CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::super::find_file;

    #[test]
    fn roslyn_is_found_in_the_tool_store() {
        let dir = tempfile::tempdir().unwrap();
        let exe = format!("roslyn-language-server{}", std::env::consts::EXE_SUFFIX);
        // The tool's own package holds only its settings; the server is in
        // the one for this platform.
        let store = dir.path().join(".store").join("roslyn-language-server");
        let version = store.join("5.13.0");
        std::fs::create_dir_all(version.join("roslyn-language-server").join("5.13.0").join("tools")).unwrap();
        let rid = version.join("roslyn-language-server.win-x64").join("5.13.0");
        let bin = rid.join("tools").join("net10.0").join("win-x64");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(&exe), "").unwrap();
        assert_eq!(find_file(&store, &exe, 7), Some(bin.join(&exe)));
        assert_eq!(find_file(&store, &exe, 6), None, "not that deep");
    }
}
