//! VS Code's `.vscode/launch.json`: its configurations, as commands to run.
//!
//! A configuration is written for a debugger of some type (`dart`, `node`,
//! `python`...). Terminal Rooster runs the program without one, as VS
//! Code's "Run Without Debugging" would: each type has a translator here
//! that makes a command line of the fields its debugger documents. Another
//! language is another translator and a line in [`translate`]. The task a
//! configuration has run first is one of tasks.json's (see [`tasks`]).

mod tasks;

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use self::tasks::Tasks;
use super::jsonc;
use super::plan::{Choice, ChoiceOption, Fill, Lister, Options, Plan, Reader, Runnable, Source, choice_ref};
use super::{Invocation, Reload, RunSpec};
use crate::session::shell::split_command_line;

/// The configurations of `folder`'s launch.json: `None` when it has none,
/// an error when the file can't be read as one.
pub fn read(folder: &Path) -> Option<Result<Vec<Runnable>, String>> {
    let path = folder.join(".vscode").join("launch.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(parse(&text, folder)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(format!("can't read launch.json: {e}"))),
    }
}

/// The configurations of a launch.json whose text is `text`, for the
/// workspace folder `folder`.
pub fn parse(text: &str, folder: &Path) -> Result<Vec<Runnable>, String> {
    let value: Value = serde_json::from_str(&jsonc::to_json(text))
        .map_err(|e| format!("launch.json can't be read, line {}: {e}", e.line()))?;
    let configs = value.get("configurations").and_then(Value::as_array).ok_or("launch.json lists no configurations")?;
    let inputs: Vec<&Map<String, Value>> =
        value.get("inputs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object).collect();
    let ctx = Ctx { root: folder.to_path_buf(), apart: Vec::new() };
    let tasks = Tasks::read(folder);
    // An input that both files define alike is chosen once.
    let differs = |i: &&Map<String, Value>| inputs.iter().any(|own| own.get("id") == i.get("id") && own != i);
    let task_inputs = tasks.iter().flatten().flat_map(|t| &t.inputs);
    let apart = task_inputs.filter(differs).filter_map(|i| Some(i.get("id")?.as_str()?.to_owned())).collect();
    let tasks = (tasks, Ctx { root: folder.to_path_buf(), apart });
    Ok(configs
        .iter()
        .filter_map(Value::as_object)
        .map(|config| {
            let name = config.get("name").and_then(Value::as_str).unwrap_or("Unnamed").to_owned();
            let plan = plan(config, &name, &ctx, &inputs, &tasks);
            Runnable { source: Source::LaunchJson, name, plan }
        })
        .collect())
}

/// What a file of `.vscode` is read for.
struct Ctx {
    /// The workspace folder: where `.vscode` is.
    root: PathBuf,
    /// The inputs of tasks.json that launch.json defines as something else:
    /// each file has its own.
    apart: Vec<String>,
}

impl Ctx {
    /// The key of the choice that input `id` asks for.
    fn input_key(&self, id: &str) -> String {
        if self.apart.iter().any(|a| a == id) { format!("tasks.input.{id}") } else { format!("input.{id}") }
    }
}

/// The folder's tasks, if its tasks.json can be read, and what they are read for.
type TasksOf = (Result<Option<Tasks>, String>, Ctx);

fn plan(
    config: &Map<String, Value>,
    name: &str,
    ctx: &Ctx,
    inputs: &[&Map<String, Value>],
    tasks: &TasksOf,
) -> Result<Plan, String> {
    let mut used = Vec::new();
    let mut config = config.clone();
    // It may name a task by a variable of its own.
    let first = config.remove("preLaunchTask");
    let config = match substitute(&Value::Object(config), ctx, &mut used)? {
        Value::Object(c) => c,
        _ => unreachable!("an object stays one"),
    };
    let c = Config(&config);
    if c.str("request") == Some("attach") {
        return Err("attaches to a program running already".into());
    }
    let kind = c.str("type").ok_or("has no type")?;
    let mut out = translate(kind, &c, ctx)?;
    out.spec.key = format!("launch:{name}");
    out.spec.name = name.to_owned();
    if out.spec.env.is_empty() {
        out.spec.env = c.env();
    }
    // What `${input:x}` asked for.
    add_inputs(&mut out, used, inputs.iter().copied(), ctx, "launch.json")?;
    match first {
        None | Some(Value::Null) => {}
        Some(Value::String(task)) if task.is_empty() => {}
        Some(Value::String(task)) => {
            before(&mut out, &task, tasks).map_err(|why| format!("needs its preLaunchTask {task}, {why}"))?
        }
        Some(_) => return Err("needs an extension's task as its preLaunchTask, which isn't supported".into()),
    }
    Ok(out)
}

/// Has `plan` run the task `task` first.
fn before(plan: &mut Plan, task: &str, (tasks, ctx): &TasksOf) -> Result<(), String> {
    let tasks = tasks.as_ref().map_err(|e| format!("but {e}"))?.as_ref().ok_or("but there is no tasks.json")?;
    let mut used = Vec::new();
    plan.spec.before = tasks.steps(task, ctx, &mut used).map_err(|why| format!("which {why}"))?;
    add_inputs(plan, used, tasks.inputs.iter(), ctx, "tasks.json").map_err(|why| format!("which {why}"))
}

/// Adds the choices that the inputs `used` ask for, defined in `inputs` of
/// `file`.
fn add_inputs<'a>(
    plan: &mut Plan,
    used: Vec<String>,
    inputs: impl Iterator<Item = &'a Map<String, Value>> + Clone,
    ctx: &Ctx,
    file: &str,
) -> Result<(), String> {
    for id in used {
        let input = inputs
            .clone()
            .find(|i| i.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .ok_or_else(|| format!("uses input {id}, which {file} doesn't define"))?;
        let mut choice = input_choice(&id, input)?;
        choice.key = ctx.input_key(&id);
        if ctx.apart.contains(&id) {
            // The other may be called the same.
            choice.label = format!("{} ({file})", choice.label);
        }
        if !plan.choices.iter().any(|c| c.key == choice.key) {
            plan.choices.push(choice);
        }
    }
    Ok(())
}

/// The translator of configurations of type `kind`.
fn translate(kind: &str, c: &Config, ctx: &Ctx) -> Result<Plan, String> {
    match kind {
        "dart" => dart(c, ctx),
        "node" | "pwa-node" | "node-terminal" => node(c, ctx),
        "python" | "debugpy" => python(c, ctx),
        "go" => go(c, ctx),
        "cppvsdbg" | "cppdbg" | "lldb" | "codelldb" | "coreclr" | "clr" => native(kind, c, ctx),
        other => Err(format!("can't run {other} configurations")),
    }
}

/// A command for a plan, its key and name filled in later.
fn spec(invocation: Invocation, cwd: PathBuf) -> RunSpec {
    RunSpec {
        key: String::new(),
        name: String::new(),
        invocation,
        prefer: Vec::new(),
        cwd,
        env: Vec::new(),
        before: Vec::new(),
        stop_input: None,
        reload: None,
    }
}

fn program(program: impl Into<String>, args: Vec<String>) -> Invocation {
    Invocation::Program { program: program.into(), args }
}

/// The key of the device picked for Flutter apps.
pub const FLUTTER_DEVICE: &str = "flutter.device";

/// What `flutter run` says as it reloads (Flutter 3.50, seen in a terminal).
fn flutter_reload() -> Reload {
    Reload {
        extensions: vec!["dart".into()],
        // Flutter's builds, besides hidden folders (`.dart_tool`).
        skip: vec!["build".into()],
        input: "r".into(),
        ready: Some("Flutter run key commands.".into()),
        started: vec!["Performing hot reload".into(), "Performing hot restart".into()],
        done: vec!["Reloaded ".into(), "Restarted application in".into()],
        failed: vec!["Try again after fixing the above error".into()],
    }
}

/// Dart and Flutter, as the Dart-Code extension documents its fields
/// (dartcode.org/docs/launch-configuration): `flutter run (toolArgs) -t
/// program`, or `dart (vmAdditionalArgs) run (toolArgs) program (args)`.
fn dart(c: &Config, ctx: &Ctx) -> Result<Plan, String> {
    let cwd = c.cwd(ctx);
    let entry = c.str("program").map(str::to_owned);
    if entry.as_deref() == Some("web") {
        return Err("runs a Dart web app, which isn't supported".into());
    }
    let test = entry.as_deref().is_some_and(|p| p == "test" || p.ends_with("_test.dart") || cwd.join(p).is_dir());
    let flutter = is_flutter(&cwd) || c.str("flutterMode").is_some() || c.str("deviceId").is_some();
    let tool_args = c.args("toolArgs");
    let args = c.args("args");
    if test {
        let mut all = vec!["test".to_owned()];
        all.extend(tool_args);
        all.extend(entry.clone());
        let runner = if flutter { "flutter" } else { "dart" };
        return Ok(Plan { spec: spec(program(runner, all), cwd), choices: Vec::new() });
    }
    if !flutter {
        let mut all = c.args("vmAdditionalArgs");
        all.push("run".into());
        all.extend(tool_args);
        all.extend(entry.clone());
        all.extend(args);
        return Ok(Plan { spec: spec(program("dart", all), cwd), choices: Vec::new() });
    }
    let mut all = vec!["run".to_owned()];
    let debug = match c.str("flutterMode") {
        None | Some("debug") => true,
        Some("profile") => {
            all.push("--profile".into());
            false
        }
        Some("release") => {
            all.push("--release".into());
            false
        }
        Some(other) => return Err(format!("has flutterMode {other}, which Flutter doesn't know")),
    };
    let mut choices = Vec::new();
    match c.str("deviceId") {
        Some(device) => all.extend(["-d".to_owned(), device.to_owned()]),
        None => choices.push(Choice {
            key: FLUTTER_DEVICE.into(),
            label: "Device".into(),
            options: Options::Listed(Lister {
                invocation: program("flutter", vec!["devices".into(), "--machine".into()]),
                read: Reader::FlutterDevices,
            }),
            default: None,
            fill: Fill::Arguments { at: all.len(), args: vec!["-d".into(), choice_ref(FLUTTER_DEVICE)] },
        }),
    }
    all.extend(tool_args);
    if let Some(p) = entry {
        all.extend(["-t".to_owned(), p]);
    }
    // `flutter run` hands its app each one so.
    all.extend(args.into_iter().map(|a| format!("--dart-entrypoint-args={a}")));
    let mut spec = spec(program("flutter", all), cwd);
    // `q` quits it and the app on the device.
    spec.stop_input = Some("q".into());
    spec.reload = debug.then(flutter_reload);
    Ok(Plan { spec, choices })
}

/// Whether the Dart package in `dir` is a Flutter app: its pubspec.yaml
/// depends on Flutter's SDK.
fn is_flutter(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("pubspec.yaml"))
        .is_ok_and(|t| t.lines().any(|l| l.trim().trim_matches(['"', '\'']).replace(['"', '\''], "") == "sdk: flutter"))
}

/// Node.js, as VS Code documents its configurations
/// (code.visualstudio.com/docs/nodejs/nodejs-debugging):
/// `runtimeExecutable` (`node` unless set; npm and the like too) with
/// `runtimeArgs`, then `program` and `args`. A `node-terminal` one runs its
/// `command` line in a terminal.
fn node(c: &Config, ctx: &Ctx) -> Result<Plan, String> {
    let cwd = c.cwd(ctx);
    if c.str("type") == Some("node-terminal") {
        let line = c.str("command").ok_or("has no command")?;
        return Ok(Plan { spec: spec(Invocation::Line(line.to_owned()), cwd), choices: Vec::new() });
    }
    let runtime = c.str("runtimeExecutable").unwrap_or("node").to_owned();
    let mut all = c.args("runtimeArgs");
    let given = c.str("program");
    if given.is_none() && runtime == "node" && all.is_empty() {
        return Err("has no program".into());
    }
    all.extend(given.map(str::to_owned));
    all.extend(c.args("args"));
    Ok(Plan { spec: spec(program(runtime, all), cwd), choices: Vec::new() })
}

/// Python, as VS Code documents its configurations
/// (code.visualstudio.com/docs/python/debugging): `program` or `module`
/// (as with `-m`), with `args`, run by `python` with `pythonArgs`. Without
/// `python` VS Code takes the interpreter picked for the workspace; here a
/// `.venv` or `venv` of the folder's, else the one on PATH, as it is when the
/// program starts: a task before it may make the environment.
fn python(c: &Config, ctx: &Ctx) -> Result<Plan, String> {
    let cwd = c.cwd(ctx);
    let venvs = if c.str("python").is_some() { Vec::new() } else { venv_pythons(&ctx.root) };
    let on_path = if cfg!(windows) { "python" } else { "python3" };
    let interpreter = match (c.str("python"), venvs.iter().find(|p| p.is_file())) {
        (Some(named), _) => named.to_owned(),
        (None, Some(venv)) => venv.display().to_string(),
        (None, None) => on_path.to_owned(),
    };
    let mut all = c.args("pythonArgs");
    match (c.str("module"), c.str("program")) {
        (Some(module), _) => all.extend(["-m".to_owned(), module.to_owned()]),
        (None, Some(program)) => all.push(program.to_owned()),
        (None, None) => return Err("has no program or module".into()),
    }
    all.extend(c.args("args"));
    let mut spec = spec(program(interpreter, all), cwd);
    spec.prefer = venvs;
    Ok(Plan { spec, choices: Vec::new() })
}

/// Where the Python of the folder's virtual environment is, if it has one.
fn venv_pythons(root: &Path) -> Vec<PathBuf> {
    let inside = if cfg!(windows) { Path::new("Scripts").join("python.exe") } else { Path::new("bin").join("python") };
    [".venv", "venv"].iter().map(|v| root.join(v).join(&inside)).collect()
}

/// Go, as the Go extension documents its configurations
/// (github.com/golang/vscode-go, docs/debugging.md): `program` is the
/// package's folder, or a file in it (the workspace folder without one), or
/// in mode `exec` a program built already; `cwd` is that folder unless set.
/// It runs as `go run` with `buildFlags`, then `args`; `go test` in mode
/// `test`. Mode `auto` picks by the file open in the editor: here it runs.
fn go(c: &Config, ctx: &Ctx) -> Result<Plan, String> {
    let target = c.str("program").map(|p| ctx.root.join(p)).unwrap_or_else(|| ctx.root.clone());
    let is_file = target.extension().is_some() && !target.is_dir();
    let folder = if is_file { target.parent().map(Path::to_path_buf).unwrap_or_default() } else { target.clone() };
    let cwd = match c.str("cwd") {
        Some(dir) => ctx.root.join(dir),
        None => folder.clone(),
    };
    let package = if cwd == folder { ".".to_owned() } else { folder.display().to_string() };
    let flags = c.args("buildFlags");
    let args = c.args("args");
    let invocation = match c.str("mode") {
        Some("exec") => program(target.display().to_string(), args),
        Some("test") => {
            let to_tests = (!args.is_empty()).then(|| "-args".to_owned());
            let all = ["test".to_owned()].into_iter().chain(flags).chain([package]).chain(to_tests).chain(args);
            program("go", all.collect())
        }
        Some("auto" | "debug") | None => {
            program("go", ["run".to_owned()].into_iter().chain(flags).chain([package]).chain(args).collect())
        }
        Some(other) => return Err(format!("has mode {other}, which isn't supported")),
    };
    Ok(Plan { spec: spec(invocation, cwd), choices: Vec::new() })
}

/// A program built beforehand (C, C++, Rust, .NET): `program` with `args`;
/// a .NET assembly (`.dll`) runs with `dotnet`.
fn native(kind: &str, c: &Config, ctx: &Ctx) -> Result<Plan, String> {
    if c.0.contains_key("cargo") {
        return Err("builds with cargo first, which isn't supported".into());
    }
    let cwd = c.cwd(ctx);
    let target = c.str("program").ok_or("has no program")?.to_owned();
    let args = c.args("args");
    let invocation = if matches!(kind, "coreclr" | "clr") && target.to_ascii_lowercase().ends_with(".dll") {
        program("dotnet", std::iter::once(target).chain(args).collect())
    } else {
        program(target, args)
    };
    let mut spec = spec(invocation, cwd);
    // The C/C++ extension's are a list of names and values.
    spec.env = c.env_list("environment");
    Ok(Plan { spec, choices: Vec::new() })
}

/// A field of a configuration, as its debuggers write them.
struct Config<'a>(&'a Map<String, Value>);

impl Config<'_> {
    fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
    }

    /// A list of arguments, or a line of them.
    fn args(&self, key: &str) -> Vec<String> {
        match self.0.get(key) {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .collect(),
            Some(Value::String(line)) => {
                split_command_line(line).map(|c| std::iter::once(c.program).chain(c.args).collect()).unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }

    /// `cwd`, relative to the workspace folder; that folder without one.
    fn cwd(&self, ctx: &Ctx) -> PathBuf {
        match self.str("cwd") {
            Some(dir) => ctx.root.join(dir),
            None => ctx.root.clone(),
        }
    }

    /// `env`, an object of names and values.
    fn env(&self) -> Vec<(String, String)> {
        let Some(Value::Object(env)) = self.0.get("env") else { return Vec::new() };
        env.iter().filter_map(|(k, v)| Some((k.clone(), value_text(v)?))).collect()
    }

    /// A list of `{ "name": …, "value": … }`.
    fn env_list(&self, key: &str) -> Vec<(String, String)> {
        let Some(Value::Array(items)) = self.0.get(key) else { return self.env() };
        items.iter().filter_map(|i| Some((i.get("name")?.as_str()?.to_owned(), value_text(i.get("value")?)?))).collect()
    }
}

fn value_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `value` with VS Code's variables in its strings filled in. `${input:x}`
/// becomes a choice (its id goes in `inputs`); a variable that can't be
/// filled in here (`${file}`, the open file's) makes it an error.
fn substitute(value: &Value, ctx: &Ctx, inputs: &mut Vec<String>) -> Result<Value, String> {
    Ok(match value {
        Value::String(s) => Value::String(expand(s, ctx, inputs)?),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| substitute(v, ctx, inputs)).collect::<Result<_, _>>()?)
        }
        Value::Object(map) => Value::Object(
            map.iter().map(|(k, v)| Ok((k.clone(), substitute(v, ctx, inputs)?))).collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

fn expand(s: &str, ctx: &Ctx, inputs: &mut Vec<String>) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[at..]);
            return Ok(out);
        };
        let name = &after[..end];
        let root = || ctx.root.display().to_string();
        match name {
            "workspaceFolder" | "workspaceRoot" | "cwd" => out.push_str(&root()),
            n if n.starts_with("workspaceFolder:") => out.push_str(&root()),
            "workspaceFolderBasename" => {
                out.push_str(&ctx.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            }
            "userHome" => out.push_str(
                &directories::BaseDirs::new().map(|d| d.home_dir().display().to_string()).unwrap_or_default(),
            ),
            "pathSeparator" | "/" => out.push(std::path::MAIN_SEPARATOR),
            n if n.starts_with("env:") => out.push_str(&std::env::var(&n[4..]).unwrap_or_default()),
            n if n.starts_with("input:") => {
                let id = n[6..].to_owned();
                out.push_str(&choice_ref(&ctx.input_key(&id)));
                if !inputs.contains(&id) {
                    inputs.push(id);
                }
            }
            other => return Err(format!("uses ${{{other}}}, which Terminal Rooster can't fill in")),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The choice an input of a file's `inputs` asks for.
fn input_choice(id: &str, input: &Map<String, Value>) -> Result<Choice, String> {
    let label = input.get("description").and_then(Value::as_str).unwrap_or(id).to_owned();
    let default = input.get("default").and_then(value_text);
    let options = match input.get("type").and_then(Value::as_str) {
        Some("pickString") => Options::Fixed(
            input
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| match o {
                    Value::String(s) => Some(ChoiceOption { value: s.clone(), label: s.clone() }),
                    Value::Object(o) => {
                        let value = o.get("value").and_then(value_text)?;
                        let label = o.get("label").and_then(Value::as_str).map(str::to_owned).unwrap_or(value.clone());
                        Some(ChoiceOption { value, label })
                    }
                    _ => None,
                })
                .collect(),
        ),
        Some("promptString") => Options::Prompt,
        Some(other) => return Err(format!("uses input {id}, of type {other}, which isn't supported")),
        None => return Err(format!("uses input {id}, which has no type")),
    };
    Ok(Choice { key: format!("input.{id}"), label, options, default, fill: Fill::Required })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a Flutter app (`flutter`) or a Dart package.
    fn folder(flutter: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let sdk = if flutter { "  flutter:\n    sdk: flutter\n" } else { "  path: ^1.9.0\n" };
        let pubspec = format!("name: app\ndependencies:\n{sdk}");
        std::fs::write(dir.path().join("pubspec.yaml"), &pubspec).unwrap();
        std::fs::create_dir(dir.path().join("example")).unwrap();
        std::fs::write(dir.path().join("example").join("pubspec.yaml"), &pubspec).unwrap();
        dir
    }

    fn configs(dir: &Path, configurations: &str) -> Vec<Runnable> {
        parse(&format!("{{ \"version\": \"0.2.0\", \"configurations\": [ {configurations} ] }}"), dir).unwrap()
    }

    fn resolved(r: &Runnable, device: Option<&str>) -> RunSpec {
        let plan = r.plan.as_ref().unwrap_or_else(|e| panic!("{}: {e}", r.name));
        plan.resolve(|k| (k == FLUTTER_DEVICE).then(|| device.map(str::to_owned)).flatten()).unwrap()
    }

    fn line(spec: &RunSpec) -> String {
        spec.invocation.display()
    }

    #[test]
    fn dart_codes_own_flutter_configurations() {
        let dir = folder(true);
        // As Dart-Code writes them: comments, and a comma after the last.
        let text = r#"{
    // Use IntelliSense to learn about possible attributes.
    "version": "0.2.0",
    "configurations": [
        { "name": "app", "request": "launch", "type": "dart" },
        { "name": "app (profile mode)", "request": "launch", "type": "dart", "flutterMode": "profile" },
        { "name": "app (release mode)", "request": "launch", "type": "dart", "flutterMode": "release" },
        { "name": "example", "cwd": "example", "request": "launch", "type": "dart" },
    ]
}"#;
        let found = parse(text, dir.path()).unwrap();
        let names: Vec<&str> = found.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["app", "app (profile mode)", "app (release mode)", "example"]);
        assert!(found.iter().all(|r| r.source == Source::LaunchJson));

        let app = resolved(&found[0], Some("R5CXB24FNND"));
        assert_eq!(line(&app), "flutter run -d R5CXB24FNND");
        assert_eq!((app.key.as_str(), app.name.as_str()), ("launch:app", "app"));
        assert_eq!(app.cwd, dir.path());
        assert_eq!(app.stop_input.as_deref(), Some("q"));
        assert_eq!(app.reload, Some(flutter_reload()), "debug builds hot reload");
        assert_eq!(line(&resolved(&found[0], None)), "flutter run", "no device picked: flutter's choice");
        let choices = &found[0].plan.as_ref().unwrap().choices;
        assert_eq!(choices.len(), 1);
        assert!(matches!(choices[0].options, Options::Listed(Lister { read: Reader::FlutterDevices, .. })));

        let profile = resolved(&found[1], Some("R5C"));
        assert_eq!(line(&profile), "flutter run --profile -d R5C");
        assert_eq!(profile.reload, None, "profile and release builds don't reload");
        assert_eq!(profile.stop_input.as_deref(), Some("q"));
        assert_eq!(line(&resolved(&found[2], None)), "flutter run --release");
        assert_eq!(resolved(&found[3], None).cwd, dir.path().join("example"));
    }

    #[test]
    fn dart_fields_go_where_dart_code_puts_them() {
        let dir = folder(true);
        let found = configs(
            dir.path(),
            r#"{ "name": "a", "type": "dart", "request": "launch", "deviceId": "chrome", "program": "lib/main_dev.dart",
                 "toolArgs": ["--dart-define", "FLAVOR=dev"], "args": ["--verbose"], "env": { "A": "1", "N": 2 } },
               { "name": "tests", "type": "dart", "request": "launch", "program": "test/a_test.dart" }"#,
        );
        let a = resolved(&found[0], Some("ignored"));
        assert_eq!(
            line(&a),
            "flutter run -d chrome --dart-define FLAVOR=dev -t lib/main_dev.dart --dart-entrypoint-args=--verbose"
        );
        assert!(found[0].plan.as_ref().unwrap().choices.is_empty(), "its own device: nothing to pick");
        assert_eq!(a.env, [("A".to_owned(), "1".to_owned()), ("N".to_owned(), "2".to_owned())]);
        let tests = resolved(&found[1], None);
        assert_eq!(line(&tests), "flutter test test/a_test.dart");
        assert_eq!((tests.reload, tests.stop_input), (None, None));

        let dart = folder(false);
        let found = configs(
            dart.path(),
            r#"{ "name": "cli", "type": "dart", "request": "launch", "program": "bin/cli.dart", "args": ["-v"],
                 "vmAdditionalArgs": ["--enable-asserts"], "toolArgs": ["--enable-experiment=x"] }"#,
        );
        let cli = resolved(&found[0], None);
        assert_eq!(line(&cli), "dart --enable-asserts run --enable-experiment=x bin/cli.dart -v");
        assert_eq!((cli.reload, cli.stop_input), (None, None));
    }

    #[test]
    fn python_is_looked_for_when_the_program_starts() {
        let dir = tempfile::tempdir().unwrap();
        let found = configs(
            dir.path(),
            r#"{ "name": "app", "type": "debugpy", "request": "launch", "program": "main.py" },
               { "name": "named", "type": "debugpy", "request": "launch", "program": "main.py", "python": "pypy" }"#,
        );
        let [app, named] = [&found[0], &found[1]].map(|r| resolved(r, None));
        let on_path = if cfg!(windows) { "python main.py" } else { "python3 main.py" };
        assert_eq!(app.invocation_now().display(), on_path);
        // A task made it meanwhile.
        let venv = &venv_pythons(dir.path())[0];
        std::fs::create_dir_all(venv.parent().unwrap()).unwrap();
        std::fs::write(venv, "").unwrap();
        let Invocation::Program { program, args } = app.invocation_now() else { panic!("a program") };
        assert_eq!((Path::new(&program), args), (venv.as_path(), vec!["main.py".to_owned()]));
        assert_eq!(named.invocation_now().display(), "pypy main.py");
    }

    #[test]
    fn other_languages_have_translators_too() {
        let dir = tempfile::tempdir().unwrap();
        let venv = if cfg!(windows) { dir.path().join(".venv").join("Scripts") } else { dir.path().join(".venv/bin") };
        std::fs::create_dir_all(&venv).unwrap();
        let python = venv.join(if cfg!(windows) { "python.exe" } else { "python" });
        std::fs::write(&python, "").unwrap();
        let found = configs(
            dir.path(),
            r#"{ "name": "server", "type": "node", "request": "launch", "program": "${workspaceFolder}/server.js", "args": ["--port", 8080] },
               { "name": "dev", "type": "pwa-node", "request": "launch", "runtimeExecutable": "npm", "runtimeArgs": ["run", "dev"] },
               { "name": "term", "type": "node-terminal", "request": "launch", "command": "npm start" },
               { "name": "py", "type": "debugpy", "request": "launch", "module": "app", "args": "--x 'a b'" },
               { "name": "go", "type": "go", "request": "launch", "mode": "auto", "program": "${workspaceFolder}/cmd/app/main.go", "buildFlags": "-race", "args": ["-v"] },
               { "name": "go test", "type": "go", "request": "launch", "mode": "test", "cwd": "." },
               { "name": "exe", "type": "cppvsdbg", "request": "launch", "program": "build/app.exe", "args": [],
                 "environment": [{ "name": "LOG", "value": "debug" }] },
               { "name": "net", "type": "coreclr", "request": "launch", "program": "bin/Debug/app.dll" }"#,
        );
        let root = dir.path().display().to_string();
        let spec = |i: usize| resolved(&found[i], None);
        assert_eq!(
            spec(0).invocation,
            Invocation::Program {
                program: "node".into(),
                args: vec![format!("{root}/server.js"), "--port".into(), "8080".into()]
            }
        );
        assert_eq!(line(&spec(1)), "npm run dev");
        assert_eq!(spec(2).invocation, Invocation::Line("npm start".into()));
        assert_eq!(
            spec(3).invocation,
            Invocation::Program {
                program: python.display().to_string(),
                args: vec!["-m".into(), "app".into(), "--x".into(), "a b".into()]
            },
            "the folder's virtual environment's Python"
        );
        // In the package's folder: the program's, unless `cwd` says otherwise.
        let go = spec(4);
        assert_eq!(line(&go), "go run -race . -v");
        assert_eq!(go.cwd, dir.path().join("cmd").join("app"));
        let test = spec(5);
        assert_eq!(line(&test), "go test .", "`.` is the workspace folder, the package's");
        let exe = spec(6);
        assert_eq!(line(&exe), "build/app.exe");
        assert_eq!(exe.env, [("LOG".to_owned(), "debug".to_owned())]);
        assert_eq!(line(&spec(7)), "dotnet bin/Debug/app.dll");
    }

    #[test]
    fn what_cant_run_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let found = configs(
            dir.path(),
            r#"{ "name": "file", "type": "python", "request": "launch", "program": "${file}" },
               { "name": "attach", "type": "node", "request": "attach", "port": 9229 },
               { "name": "built", "type": "cppdbg", "request": "launch", "program": "a.out", "preLaunchTask": "build" },
               { "name": "ruby", "type": "rdbg", "request": "launch" },
               { "name": "cargo", "type": "lldb", "request": "launch", "cargo": { "args": ["build"] } },
               { "name": "web", "type": "dart", "request": "launch", "program": "web" }"#,
        );
        let why: Vec<&str> = found.iter().map(|r| r.plan.as_ref().unwrap_err().as_str()).collect();
        assert_eq!(
            why,
            [
                "uses ${file}, which Terminal Rooster can't fill in",
                "attaches to a program running already",
                "needs its preLaunchTask build, but there is no tasks.json",
                "can't run rdbg configurations",
                "builds with cargo first, which isn't supported",
                "runs a Dart web app, which isn't supported",
            ]
        );
        assert!(parse("{ \"version\": \"0.2.0\" }", dir.path()).is_err());
        assert!(parse("{ \"configurations\": [ { \"name\": } ] }", dir.path()).unwrap_err().contains("line 1"));
        assert_eq!(read(dir.path()), None, "no launch.json");
    }

    #[test]
    fn inputs_are_choices() {
        let dir = tempfile::tempdir().unwrap();
        let text = r#"{
  "configurations": [
    { "name": "run", "type": "node", "request": "launch", "program": "main.js",
      "args": ["--env", "${input:env}", "--name", "${input:who}", "${input:env}"] }
  ],
  "inputs": [
    { "id": "env", "type": "pickString", "description": "Environment", "options": ["dev", { "label": "Production", "value": "prod" }], "default": "dev" },
    { "id": "who", "type": "promptString", "description": "Name" }
  ]
}"#;
        let found = parse(text, dir.path()).unwrap();
        let plan = found[0].plan.as_ref().unwrap();
        let keys: Vec<(&str, &str)> = plan.choices.iter().map(|c| (c.key.as_str(), c.label.as_str())).collect();
        assert_eq!(keys, [("input.env", "Environment"), ("input.who", "Name")], "once each");
        let Options::Fixed(options) = &plan.choices[0].options else { panic!() };
        assert_eq!(options[1], ChoiceOption { value: "prod".into(), label: "Production".into() });
        assert_eq!(plan.choices[1].options, Options::Prompt);
        assert_eq!(plan.resolve(|_| None), Err("Name isn't chosen".into()));
        let spec = plan.resolve(|k| (k == "input.who").then(|| "Emma".to_owned())).unwrap();
        assert_eq!(line(&spec), "node main.js --env dev --name Emma dev");

        let missing = r#"{ "configurations": [ { "name": "x", "type": "node", "request": "launch", "program": "${input:nope}" } ] }"#;
        let found = parse(missing, dir.path()).unwrap();
        assert_eq!(found[0].plan, Err("uses input nope, which launch.json doesn't define".into()));
    }
}
