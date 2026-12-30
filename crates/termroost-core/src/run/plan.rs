//! What can be run, before it is: commands as their sources list them, with
//! what has to be chosen first (a device, say).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::{Invocation, RunSpec};
use crate::model::{RunCommand, RunCommandId};
use crate::session::shell::ShellCommand;

/// A command a source lists.
#[derive(Clone, Debug, PartialEq)]
pub struct Runnable {
    pub source: Source,
    pub name: String,
    /// How to run it, or why it can't be.
    pub plan: Result<Plan, String>,
}

/// Where a [`Runnable`] comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// One of the project's own commands.
    Own(RunCommandId),
    /// A configuration of the folder's `.vscode/launch.json`.
    LaunchJson,
}

/// How to run a [`Runnable`] once its choices are made.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// What runs. `${choice:<key>}` in its line, arguments, environment and
    /// folder stands for the value of choice `<key>`.
    pub spec: RunSpec,
    pub choices: Vec<Choice>,
}

/// Something to choose before running: a device, an input of launch.json.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// Says which choice it is: one key is one choice, wherever it is
    /// asked for (all of a project's Flutter apps run on the device picked).
    pub key: String,
    /// What it is, for the user: `Device`.
    pub label: String,
    pub options: Options,
    /// Taken when nothing is chosen.
    pub default: Option<String>,
    pub fill: Fill,
}

/// Where a [`Choice`]'s values come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Options {
    /// One of these.
    Fixed(Vec<ChoiceOption>),
    /// Typed in.
    Prompt,
    /// One of what a program lists (see [`super::list`]).
    Listed(Lister),
}

/// One value to choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceOption {
    pub value: String,
    /// How it shows: `SM S721U (android-arm64)`.
    pub label: String,
}

/// A program that lists what can be chosen, and how to read what it prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lister {
    pub invocation: Invocation,
    pub read: Reader,
}

/// How a [`Lister`]'s output is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// `flutter devices --machine`: a JSON list of devices.
    FlutterDevices,
}

/// How a [`Choice`]'s value goes into what runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fill {
    /// In place of `${choice:<key>}`; with nothing chosen (and no default)
    /// it can't run.
    Required,
    /// As these arguments, put in at this place among the arguments, with
    /// `${choice:<key>}` in them; with nothing chosen they are left out (the
    /// program chooses).
    Arguments { at: usize, args: Vec<String> },
}

impl Plan {
    /// What runs once the choices are made: `value` gives what was chosen
    /// for a choice's key; a choice with nothing chosen takes its default.
    pub fn resolve(&self, value: impl Fn(&str) -> Option<String>) -> Result<RunSpec, String> {
        let mut spec = self.spec.clone();
        let mut chosen: Vec<(String, String)> = Vec::new();
        let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();
        for choice in &self.choices {
            let picked = value(&choice.key).filter(|v| !v.is_empty()).or_else(|| choice.default.clone());
            let reference = choice_ref(&choice.key);
            match (&choice.fill, picked) {
                (Fill::Required, None) => return Err(format!("{} isn't chosen", choice.label)),
                (Fill::Required, Some(v)) => chosen.push((reference, v)),
                (Fill::Arguments { .. }, None) => {}
                (Fill::Arguments { at, args }, Some(v)) => {
                    inserts.push((*at, args.iter().map(|a| a.replace(&reference, &v)).collect()));
                }
            }
        }
        // From the last place back, so the places before stay where they were.
        inserts.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        if let Invocation::Program { args, .. } = &mut spec.invocation {
            for (at, more) in inserts {
                let at = at.min(args.len());
                args.splice(at..at, more);
            }
        }
        let fill = |s: &str| chosen.iter().fold(s.to_owned(), |s, (r, v)| s.replace(r, v));
        let fill_in = |invocation: &mut Invocation, env: &mut Vec<(String, String)>, cwd: &mut PathBuf| {
            match invocation {
                Invocation::Line(line) => *line = fill(line),
                Invocation::Program { program, args } => {
                    *program = fill(program);
                    args.iter_mut().for_each(|a| *a = fill(a));
                }
                // Quoted later, for what is in them by then.
                Invocation::Words(words) => words.iter_mut().for_each(|w| w.text = fill(&w.text)),
            }
            env.iter_mut().for_each(|(_, v)| *v = fill(v));
            *cwd = PathBuf::from(fill(&cwd.to_string_lossy()));
        };
        fill_in(&mut spec.invocation, &mut spec.env, &mut spec.cwd);
        for step in &mut spec.before {
            fill_in(&mut step.invocation, &mut step.env, &mut step.cwd);
        }
        Ok(spec)
    }
}

/// How `${choice:<key>}` reads.
pub fn choice_ref(key: &str) -> String {
    format!("${{choice:{key}}}")
}

/// A command a project keeps, run from a session working in `folder`.
pub fn own(command: &RunCommand, folder: &Path) -> Runnable {
    let cwd = match &command.folder {
        Some(f) => folder.join(f),
        None => folder.to_path_buf(),
    };
    let spec = RunSpec {
        key: format!("own:{}", command.id),
        name: command.name.clone(),
        invocation: Invocation::Line(command.line.clone()),
        prefer: Vec::new(),
        cwd,
        env: Vec::new(),
        before: Vec::new(),
        stop_input: None,
        reload: None,
    };
    Runnable {
        source: Source::Own(command.id),
        name: command.name.clone(),
        plan: Ok(Plan { spec, choices: Vec::new() }),
    }
}

/// What `lister` lists, run by `shell` (the project's, so it finds what
/// the commands do) in `cwd`. Waits for the program (seconds, for
/// Flutter's devices): call it on a thread.
pub fn list(lister: &Lister, shell: &ShellCommand, cwd: &Path) -> Result<Vec<ChoiceOption>, String> {
    let launch = super::launch(&lister.invocation, shell);
    let mut command = std::process::Command::new(&launch.command.program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(crate::session::shell::CREATE_NO_WINDOW);
        if launch.raw_args {
            for a in &launch.command.args {
                command.raw_arg(a);
            }
        } else {
            command.args(&launch.command.args);
        }
    }
    #[cfg(not(windows))]
    command.args(&launch.command.args);
    command.envs(crate::base_env()).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let shown = lister.invocation.display();
    let mut child = command.spawn().map_err(|e| format!("can't run {shown}: {e}"))?;
    let (mut stdout, mut stderr) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let out = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + LIST_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{shown} didn't answer"));
            }
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    let read = match lister.read {
        Reader::FlutterDevices => flutter_devices(&out),
    };
    read.map_err(|e| {
        let said = err.lines().chain(out.lines()).map(str::trim).rfind(|l| !l.is_empty()).unwrap_or_default();
        match (status.success(), said.is_empty()) {
            (true, _) | (false, true) => e,
            (false, false) => said.to_owned(),
        }
    })
}

/// How long a [`Lister`] gets: Flutter looks for devices for a few seconds.
const LIST_TIMEOUT: Duration = Duration::from_secs(60);

/// The devices `flutter devices --machine` lists, those it can run on.
fn flutter_devices(out: &str) -> Result<Vec<ChoiceOption>, String> {
    let (Some(start), Some(end)) = (out.find('['), out.rfind(']')) else {
        return Err("flutter listed no devices".into());
    };
    let devices: Vec<serde_json::Value> =
        serde_json::from_str(out.get(start..=end).unwrap_or_default()).map_err(|e| format!("flutter's list: {e}"))?;
    Ok(devices
        .iter()
        .filter(|d| d.get("isSupported").and_then(serde_json::Value::as_bool) != Some(false))
        .filter_map(|d| {
            let id = d.get("id")?.as_str()?.to_owned();
            let name = d.get("name").and_then(serde_json::Value::as_str).unwrap_or(&id);
            let label = match d.get("targetPlatform").and_then(serde_json::Value::as_str) {
                Some(platform) => format!("{name} ({platform})"),
                None => name.to_owned(),
            };
            Some(ChoiceOption { value: id, label })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(args: &[&str], choices: Vec<Choice>) -> Plan {
        let spec = RunSpec {
            key: "k".into(),
            name: "n".into(),
            invocation: Invocation::Program {
                program: "flutter".into(),
                args: args.iter().map(|a| a.to_string()).collect(),
            },
            prefer: Vec::new(),
            cwd: PathBuf::from("/p/${choice:input.dir}"),
            env: vec![("MODE".into(), "${choice:input.mode}".into())],
            before: Vec::new(),
            stop_input: None,
            reload: None,
        };
        Plan { spec, choices }
    }

    fn device(at: usize) -> Choice {
        Choice {
            key: "flutter.device".into(),
            label: "Device".into(),
            options: Options::Prompt,
            default: None,
            fill: Fill::Arguments { at, args: vec!["-d".into(), choice_ref("flutter.device")] },
        }
    }

    fn input(key: &str, default: Option<&str>) -> Choice {
        Choice {
            key: key.into(),
            label: key.into(),
            options: Options::Prompt,
            default: default.map(Into::into),
            fill: Fill::Required,
        }
    }

    fn args(spec: &RunSpec) -> Vec<String> {
        match &spec.invocation {
            Invocation::Program { args, .. } => args.clone(),
            other => vec![other.display()],
        }
    }

    #[test]
    fn choices_fill_in_what_runs() {
        let p = plan(
            &["run", "--flavor", "${choice:input.mode}"],
            vec![device(1), input("input.mode", Some("dev")), input("input.dir", None)],
        );
        let values = |k: &str| match k {
            "flutter.device" => Some("R5C".to_owned()),
            "input.dir" => Some("app".to_owned()),
            _ => None,
        };
        let spec = p.resolve(values).unwrap();
        assert_eq!(args(&spec), ["run", "-d", "R5C", "--flavor", "dev"]);
        assert_eq!(spec.env, [("MODE".to_owned(), "dev".to_owned())], "the default, with nothing chosen");
        assert_eq!(spec.cwd, PathBuf::from("/p/app"));

        // No device: flutter chooses. A required choice must be made.
        let spec = p.resolve(|k| (k == "input.dir").then(|| "a".to_owned())).unwrap();
        assert_eq!(args(&spec), ["run", "--flavor", "dev"]);
        assert_eq!(p.resolve(|_| None), Err("input.dir isn't chosen".into()));
    }

    #[test]
    fn flutters_devices_are_read() {
        let out = r#"Waiting for devices...
[
  {"name": "SM S721U", "id": "R5CXB24FNND", "isSupported": true, "targetPlatform": "android-arm64"},
  {"name": "Windows", "id": "windows", "isSupported": true, "targetPlatform": "windows-x64"},
  {"name": "Old", "id": "old", "isSupported": false, "targetPlatform": "ios"}
]"#;
        let devices = flutter_devices(out).unwrap();
        let got: Vec<(&str, &str)> = devices.iter().map(|d| (d.value.as_str(), d.label.as_str())).collect();
        assert_eq!(got, [("R5CXB24FNND", "SM S721U (android-arm64)"), ("windows", "Windows (windows-x64)")]);
        assert!(flutter_devices("No devices found").is_err());
        assert_eq!(flutter_devices("[]").unwrap(), []);
    }

    #[test]
    fn own_commands_run_in_their_folder_below_the_sessions() {
        let command = RunCommand {
            id: crate::RunCommandId(7),
            project: crate::ProjectId(1),
            name: "Build".into(),
            line: "make".into(),
            folder: Some("app".into()),
            sort_order: 0,
            created_at: 0,
        };
        let r = own(&command, Path::new("/work/tree"));
        let spec = r.plan.unwrap().resolve(|_| None).unwrap();
        assert_eq!(spec.key, "own:7");
        assert_eq!(spec.cwd, Path::new("/work/tree").join("app"));
        assert_eq!(spec.invocation, Invocation::Line("make".into()));
    }
}
