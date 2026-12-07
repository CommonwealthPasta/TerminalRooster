//! OCaml's language server, `ocamllsp`. It reads what one version of OCaml
//! compiled, so it is built beside that OCaml, in an opam switch: the one
//! the computer's own opam has selected, a project's own, or on Windows,
//! for want of an opam, a switch Terminal Rooster makes for it with an opam
//! of its own.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::install::{quiet, run_with};
use super::{Runtime, Server, Step};
use crate::Error;
use crate::session::bundle;
use crate::session::shell::find_program;

/// The OCaml in Terminal Rooster's own switch: the newest that
/// `ocaml-lsp-server` is released for.
const OCAML_VERSION: &str = "5.5.2";

/// Terminal Rooster's own switch, in its own opam root. Both have short
/// names: see [`rooster_root`].
const SWITCH: &str = "lsp";

/// opam, and the switch OCaml's language server goes into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Opam {
    program: PathBuf,
    /// Its root, as opam is told it (see [`real_root`]).
    root: PathBuf,
    /// The switch the server is built in, as opam names it: Terminal
    /// Rooster's own, or the one the computer's opam has selected. None
    /// where that has selected none: its switches are then projects' own.
    switch: Option<String>,
    /// Whether it is the computer's own, not Terminal Rooster's.
    own: bool,
}

impl Opam {
    /// The computer's own opam on `path`, once set up, else the one
    /// Terminal Rooster downloaded, whose switch may be yet to make. Only
    /// looks at files.
    pub(super) fn find(path: &OsStr) -> Option<Opam> {
        let own = find_program("opam", path).and_then(|program| {
            let root = own_root()?;
            let files = real_root(&root);
            // One that was never set up has nothing to build in.
            let config = std::fs::read_to_string(files.join("config")).ok()?;
            let chosen = std::env::var("OPAMSWITCH").ok().filter(|s| !s.is_empty()).or_else(|| selected(&config));
            let switch = chosen.filter(|name| switch_dir(&files, name).is_dir());
            Some(Opam { program, root, switch, own: true })
        });
        own.or_else(|| {
            let program = Runtime::Opam.installed()?;
            Some(Opam { program, root: rooster_root()?, switch: Some(SWITCH.to_owned()), own: false })
        })
    }

    /// Whether there is a switch to build the server in.
    pub(super) fn has_switch(&self) -> bool {
        self.switch.is_some()
    }

    /// Whether the switch has the server.
    pub(super) fn installed(&self) -> bool {
        self.in_switch("ocamllsp").is_some_and(|exe| exe.is_file())
    }

    /// Program `name` in the switch's folder. Where that is, is looked at
    /// each time: setting up a root can move it ([`real_root`]).
    fn in_switch(&self, name: &str) -> Option<PathBuf> {
        let dir = switch_dir(&real_root(&self.root), self.switch.as_deref()?);
        Some(dir.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
    }

    /// How `ocamllsp` runs: through opam, which gives it a switch's
    /// programs and libraries. The switch is named when it has the server,
    /// so the one that runs is the one found here, whatever folder it
    /// starts in. The computer's own opam is also given without a switch:
    /// a project's own switch may have the server, and opam takes that one
    /// by the folder it starts in. (The Neovim setup sees to both: it
    /// starts the server without a named switch only in such a project.)
    pub(super) fn server(&self) -> Option<Server> {
        let mut cmd = vec![self.program.display().to_string(), "exec".to_owned()];
        if !self.own {
            cmd.extend(["--root".to_owned(), self.root.display().to_string()]);
        }
        match &self.switch {
            Some(switch) if self.installed() => cmd.extend(["--switch".to_owned(), switch.clone()]),
            _ if self.own => {}
            _ => return None,
        }
        cmd.extend(["--".to_owned(), "ocamllsp".to_owned()]);
        Some(Server { cmd, ..Server::new(&self.program, &[]) })
    }

    /// Builds `ocaml-lsp-server` in the switch, which Terminal Rooster's
    /// own opam is first set up and given. Blocks for as long as that
    /// takes: building OCaml and then the server takes many minutes.
    pub(super) fn install(&self, progress: &dyn Fn(Step)) -> crate::Result<()> {
        let Some(switch) = &self.switch else {
            return Err(Error::Invalid("opam has no switch selected to build it in".into()));
        };
        if !self.own {
            self.make_switch(progress)?;
        }
        progress(Step::Slow("Building OCaml's language server… (this takes several minutes)"));
        run_opam(self.opam().args(["install", "ocaml-lsp-server", "--switch", switch, "--yes"]))?;
        if !self.installed() {
            return Err(Error::Invalid("opam built ocaml-lsp-server, but the switch has no ocamllsp".into()));
        }
        Ok(())
    }

    /// Sets up Terminal Rooster's own opam root, with the Cygwin opam
    /// keeps there for building, and builds OCaml in a switch; what an
    /// earlier install got done is kept.
    fn make_switch(&self, progress: &dyn Fn(Step)) -> crate::Result<()> {
        let files = real_root(&self.root);
        if !files.join("config").is_file() {
            progress(Step::Slow("Setting up opam…"));
            // Leftovers of a setup that stopped half way, also where opam
            // put them instead (a folder of its own making, two deep).
            let elsewhere = Some(&files).filter(|f| f.parent().is_some_and(|p| p.parent().is_some()));
            for dir in elsewhere.into_iter().chain([&self.root]) {
                if dir.exists() {
                    std::fs::remove_dir_all(dir)?;
                }
            }
            // Nothing of the user's is read or changed: not their opam
            // settings, nor their shell's.
            let args = ["init", "--bare", "--no-setup", "--no-opamrc", "--cygwin-internal-install", "--yes"];
            run_opam(self.opam().args(args))?;
        }
        if !self.in_switch("ocaml").is_some_and(|exe| exe.is_file()) {
            progress(Step::Slow("Building OCaml… (this takes several minutes)"));
            if switch_dir(&real_root(&self.root), SWITCH).exists() {
                // A switch whose OCaml never finished building.
                let _ = run_opam(self.opam().args(["switch", "remove", SWITCH, "--yes"]));
            }
            let compiler = format!("ocaml-base-compiler.{OCAML_VERSION}");
            run_opam(self.opam().args(["switch", "create", SWITCH, &compiler, "--yes"]))?;
        }
        Ok(())
    }

    /// opam, working in the switch: Terminal Rooster's own by its root,
    /// the computer's by starting outside any project.
    fn opam(&self) -> Command {
        let mut cmd = quiet(&self.program);
        cmd.env("OPAMCOLOR", "never").current_dir(self.root.parent().unwrap_or(&self.root));
        if !self.own {
            cmd.env("OPAMROOT", &self.root).env("OPAMSWITCH", SWITCH);
        }
        cmd
    }
}

/// Runs opam; an error carries what opam says failed. (The last thing it
/// says is how to undo what it did.)
fn run_opam(cmd: &mut Command) -> crate::Result<()> {
    run_with(cmd, "opam", failure)
}

/// The line of opam's output that says what failed: its error report's
/// heading, which names the step and the packages.
fn failure(said: &str) -> Option<&str> {
    let heading =
        said.lines().find_map(|l| l.trim().strip_prefix("#=== ").or_else(|| l.trim().strip_prefix("[ERROR] ")));
    heading.map(|h| h.trim_end_matches(['=', ' ', '#']))
}

/// Terminal Rooster's own opam root: `opam` in its local data directory,
/// beside `lsp` and not in it. Windows refuses paths past 260 characters,
/// and opam unpacks sources with long paths of their own under its root
/// (dune's go 190 characters deep): every folder above them counts.
fn rooster_root() -> Option<PathBuf> {
    bundle::local_data_subdir("opam")
}

/// Where the files of opam root `root` really are. On Windows, opam
/// doesn't set up a root whose path has a space (a user's name may have
/// one), since much of OCaml's tooling fails in such a folder: told to by
/// `OPAMROOT`, it makes the root in `C:\opamroot` instead and leaves a
/// file in the folder it was given that says where.
fn real_root(root: &Path) -> PathBuf {
    let elsewhere = std::fs::read_to_string(root.join("redirected-opamroot")).ok();
    elsewhere.map(|to| PathBuf::from(to.trim())).filter(|to| to.is_absolute()).unwrap_or_else(|| root.to_path_buf())
}

/// Where the computer's own opam keeps its switches: `OPAMROOT`, else the
/// folder opam itself takes.
fn own_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("OPAMROOT").filter(|r| !r.is_empty()) {
        return Some(PathBuf::from(root));
    }
    let dirs = directories::BaseDirs::new()?;
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    Some(default_root(&home.unwrap_or_else(|| dirs.home_dir().to_path_buf()), dirs.data_local_dir(), cfg!(windows)))
}

/// opam's own choice of root: `.opam` in the home folder, which on Windows
/// it only takes when that is there already, and `opam` in the local
/// application data otherwise.
fn default_root(home: &Path, local_data: &Path, windows: bool) -> PathBuf {
    let in_home = home.join(".opam");
    if windows && !in_home.is_dir() { local_data.join("opam") } else { in_home }
}

/// The switch an opam root's `config` file selects (`switch: "name"`).
fn selected(config: &str) -> Option<String> {
    let value = config.lines().find_map(|l| l.strip_prefix("switch:"))?.trim();
    let name = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(name.replace("\\\\", "\\")).filter(|n| !n.is_empty())
}

/// The folder of switch `name` of an opam root whose files are in `root`.
/// A switch made for one project is named by the project's folder, and
/// lives in `_opam` there.
fn switch_dir(root: &Path, name: &str) -> PathBuf {
    let local = Path::new(name);
    if local.is_absolute() { local.join("_opam") } else { root.join(name) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selected_switch_is_read_from_opams_config() {
        let config = "opam-version: \"2.0\"\nopam-root-version: \"2.2\"\nrepositories: \"default\"\n\
                      installed-switches: [\"default\" \"5.2.0\"]\nswitch: \"5.2.0\"\njobs: 7\n";
        assert_eq!(selected(config).as_deref(), Some("5.2.0"));
        assert_eq!(selected("opam-version: \"2.0\"\n"), None, "none selected yet");
        assert_eq!(selected("switch: \"\"\n"), None);
        let local = "switch: \"C:\\\\code\\\\app\"\n";
        assert_eq!(selected(local).as_deref(), Some("C:\\code\\app"));
    }

    #[test]
    fn opams_errors_are_told_by_what_failed() {
        let fetch = "\n#=== ERROR while fetching sources for dune.3.25.0 and xdg.3.25.0 \n\
                     OpamSolution.Fetch_fail(\"Cannot copy a to b\")\n";
        assert_eq!(failure(fetch), Some("ERROR while fetching sources for dune.3.25.0 and xdg.3.25.0"));
        let build = "[ERROR] The compilation of dune.3.25.0 failed at \"ocaml boot/bootstrap.ml\".\n\n\
                     #=== ERROR while compiling dune.3.25.0 ===#\n# context 2.6.1\n";
        assert_eq!(failure(build), Some("The compilation of dune.3.25.0 failed at \"ocaml boot/bootstrap.ml\"."));
        assert_eq!(failure("#=== ERROR while compiling dune.3.25.0 ===#"), Some("ERROR while compiling dune.3.25.0"));
        assert_eq!(failure("Nothing of the kind\n"), None);
    }

    #[test]
    fn a_switch_is_in_the_root_or_in_its_project() {
        let root = Path::new("opam-root");
        assert_eq!(switch_dir(root, "default"), root.join("default"));
        let project = std::env::temp_dir().join("app");
        assert_eq!(switch_dir(root, &project.display().to_string()), project.join("_opam"));
    }

    #[test]
    fn the_root_is_where_opam_itself_looks() {
        let dir = tempfile::tempdir().unwrap();
        let (home, local) = (dir.path().join("home"), dir.path().join("local"));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(default_root(&home, &local, false), home.join(".opam"));
        assert_eq!(default_root(&home, &local, true), local.join("opam"), "Windows, no .opam at home");
        std::fs::create_dir(home.join(".opam")).unwrap();
        assert_eq!(default_root(&home, &local, true), home.join(".opam"), "Windows, with one");
    }

    #[test]
    fn a_root_opam_set_up_elsewhere_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let given = dir.path().join("Jane Doe").join("opam");
        let real = dir.path().join("opamroot").join("x1");
        std::fs::create_dir_all(&given).unwrap();
        assert_eq!(real_root(&given), given, "as given, most of the time");
        std::fs::write(given.join("redirected-opamroot"), real.display().to_string()).unwrap();
        assert_eq!(real_root(&given), real);
        // The switch and its server are looked for there.
        let opam = Opam { program: "opam".into(), root: given.clone(), switch: Some(SWITCH.into()), own: false };
        assert!(!opam.installed());
        let bin = real.join(SWITCH).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(format!("ocamllsp{}", std::env::consts::EXE_SUFFIX)), "").unwrap();
        assert!(opam.installed());
        // opam is still told the folder it was given: it knows the way.
        let given = given.display().to_string();
        let cmd = opam.server().unwrap().cmd;
        assert_eq!(cmd, ["opam", "exec", "--root", given.as_str(), "--switch", SWITCH, "--", "ocamllsp"]);
    }

    #[test]
    fn the_server_runs_through_opam_from_the_switch_that_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("opam");
        std::fs::create_dir_all(root.join(SWITCH).join("bin")).unwrap();
        std::fs::create_dir_all(root.join("5.2.0").join("bin")).unwrap();
        let opam = |own, switch: Option<&str>| Opam {
            program: "opam".into(),
            root: root.clone(),
            switch: switch.map(str::to_owned),
            own,
        };
        let at = root.display().to_string();
        assert_eq!(opam(false, Some(SWITCH)).server(), None, "Terminal Rooster's own, not built yet");
        // The computer's own may have it in a project's switch, selected
        // by the folder the server starts in: no switch is named.
        let somewhere = ["opam", "exec", "--", "ocamllsp"];
        assert_eq!(opam(true, Some("5.2.0")).server().unwrap().cmd, somewhere);
        assert_eq!(opam(true, None).server().unwrap().cmd, somewhere);
        assert!(!opam(true, None).has_switch() && !opam(true, None).installed());

        let exe = format!("ocamllsp{}", std::env::consts::EXE_SUFFIX);
        for switch in [SWITCH, "5.2.0"] {
            std::fs::write(root.join(switch).join("bin").join(&exe), "").unwrap();
        }
        let ours = opam(false, Some(SWITCH)).server().unwrap().cmd;
        assert_eq!(ours, ["opam", "exec", "--root", at.as_str(), "--switch", SWITCH, "--", "ocamllsp"]);
        // The computer's own knows its root; the switch is the one looked in.
        let theirs = opam(true, Some("5.2.0")).server().unwrap().cmd;
        assert_eq!(theirs, ["opam", "exec", "--switch", "5.2.0", "--", "ocamllsp"]);
    }
}
