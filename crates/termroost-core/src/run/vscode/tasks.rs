//! VS Code's `.vscode/tasks.json`: the tasks a configuration of launch.json
//! has run before it (its `preLaunchTask`), as steps before its command.
//!
//! Tasks of the types VS Code itself runs are read, `process` and `shell`
//! (code.visualstudio.com/docs/editor/tasks), with the tasks they depend on.
//! Those of extensions (`npm`, `flutter`...) are known only to the extension.

use std::path::Path;

use serde_json::{Map, Value};

use super::{Config, Ctx, expand, substitute, value_text};
use crate::run::{Invocation, Quoting, RunStep, Word, jsonc, usual_syntax, words};

/// What stands for the task that is the default to build with.
const DEFAULT_BUILD: &str = "${defaultBuildTask}";

/// A tasks.json.
pub(super) struct Tasks {
    tasks: Vec<Map<String, Value>>,
    pub inputs: Vec<Map<String, Value>>,
    /// What it says of the commands of all tasks, for those that don't.
    for_all: Map<String, Value>,
}

impl Tasks {
    /// The tasks of `folder`: `None` when it has no tasks.json, an error
    /// when that can't be read as one.
    pub fn read(folder: &Path) -> Result<Option<Tasks>, String> {
        match std::fs::read_to_string(folder.join(".vscode").join("tasks.json")) {
            Ok(text) => Tasks::parse(&text).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("tasks.json can't be read: {e}")),
        }
    }

    fn parse(text: &str) -> Result<Tasks, String> {
        let value: Value = serde_json::from_str(&jsonc::to_json(text))
            .map_err(|e| format!("tasks.json can't be read, line {}: {e}", e.line()))?;
        let objects = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .cloned()
                .collect()
        };
        if value.get("version").and_then(Value::as_str) == Some("0.1.0") {
            // Its tasks are arguments of one command.
            return Err("tasks.json is of version 0.1.0, which isn't supported".into());
        }
        let for_all = value.as_object().map(for_this_system).unwrap_or_default();
        Ok(Tasks { tasks: objects("tasks"), inputs: objects("inputs"), for_all })
    }

    /// The steps that running the task `wanted` takes: those it depends on,
    /// then its own. The inputs it asks for go in `used`. An error says why
    /// it can't run, to follow "which".
    pub fn steps(&self, wanted: &str, ctx: &Ctx, used: &mut Vec<String>) -> Result<Vec<RunStep>, String> {
        let task = if wanted == DEFAULT_BUILD {
            self.tasks.iter().find(|t| is_default_build(t)).ok_or("tasks.json has none of")?
        } else {
            self.find(wanted)?
        };
        let mut found = Found { ctx, used, under_way: Vec::new(), done: Vec::new(), steps: Vec::new() };
        self.collect(task, &mut found)?;
        Ok(found.steps)
    }

    fn find(&self, name: &str) -> Result<&Map<String, Value>, String> {
        self.tasks.iter().find(|t| name_of(t) == Some(name)).ok_or_else(|| "tasks.json doesn't define".into())
    }

    fn collect(&self, task: &Map<String, Value>, found: &mut Found) -> Result<(), String> {
        let name = name_of(task).unwrap_or("Unnamed").to_owned();
        if found.done.contains(&name) {
            // Two tasks depend on it: it runs once.
            return Ok(());
        }
        if found.under_way.contains(&name) {
            return Err("depends on itself".into());
        }
        found.under_way.push(name.clone());
        // Those that VS Code would run at the same time run one by one.
        let depends: Vec<&Value> = match task.get("dependsOn") {
            Some(Value::Array(all)) => all.iter().collect(),
            Some(one) => vec![one],
            None => Vec::new(),
        };
        for on in &depends {
            let on = on.as_str().ok_or("depends on an extension's task, which isn't supported")?;
            let needs = |why: String| format!("depends on {on}, which {why}");
            self.collect(self.find(on).map_err(needs)?, found).map_err(needs)?;
        }
        if task.get("isBackground").and_then(Value::as_bool) == Some(true) {
            return Err("keeps running in the background, which isn't supported".into());
        }
        match step(task, &self.for_all, &name, found)? {
            Some(step) => found.steps.push(step),
            // One that only has others run.
            None if !depends.is_empty() => {}
            None => return Err("has no command".into()),
        }
        found.under_way.pop();
        found.done.push(name);
        Ok(())
    }
}

/// What [`Tasks::steps`] has come to.
struct Found<'a> {
    ctx: &'a Ctx,
    used: &'a mut Vec<String>,
    /// The tasks whose dependencies are being gone through.
    under_way: Vec<String>,
    done: Vec<String>,
    steps: Vec<RunStep>,
}

fn name_of(task: &Map<String, Value>) -> Option<&str> {
    // (`taskName` in files from before 2.0.0.)
    task.get("label").or_else(|| task.get("taskName")).and_then(Value::as_str)
}

fn is_default_build(task: &Map<String, Value>) -> bool {
    let Some(group) = task.get("group") else { return false };
    group.get("kind").and_then(Value::as_str) == Some("build")
        && group.get("isDefault").and_then(Value::as_bool) == Some(true)
}

/// The task's own command: `None` when it has none.
fn step(
    task: &Map<String, Value>,
    for_all: &Map<String, Value>,
    name: &str,
    found: &mut Found,
) -> Result<Option<RunStep>, String> {
    let task = filled(task, for_all);
    let Some(command) = task.get("command") else {
        return match Config(&task).str("type") {
            None | Some("process" | "shell") => Ok(None),
            Some(other) => Err(format!("is of type {other}, which isn't supported")),
        };
    };
    let ctx = found.ctx;
    let given = Word::given(command).filter(|w| !w.text.is_empty()).ok_or("has no command")?;
    let command = given.clone().filled(ctx, found.used)?;
    let args = match task.get("args") {
        None => Vec::new(),
        Some(Value::Array(args)) => args
            .iter()
            .map(|arg| Word::given(arg).ok_or("has an argument that isn't text")?.filled(ctx, found.used))
            .collect::<Result<_, String>>()?,
        Some(_) => return Err("has args that aren't a list".into()),
    };
    let options = match substitute(task.get("options").unwrap_or(&Value::Null), ctx, found.used)? {
        Value::Object(o) => o,
        _ => Map::new(),
    };
    let options = Config(&options);
    let invocation = match Config(&task).str("type") {
        // Without a type it is a process.
        None | Some("process") => {
            Invocation::Program { program: command.text, args: args.into_iter().map(|a| a.text).collect() }
        }
        Some("shell") if options.0.contains_key("shell") => {
            return Err("runs in a shell of its own, which isn't supported".into());
        }
        Some("shell") => in_shell(&given, command, args),
        Some(other) => return Err(format!("is of type {other}, which isn't supported")),
    };
    Ok(Some(RunStep { name: name.to_owned(), invocation, cwd: options.cwd(ctx), env: options.env() }))
}

/// What `said` (a task, or tasks.json itself for all of them) says of a
/// command on this system: what its `windows`, `osx` or `linux` says goes
/// over the rest.
fn for_this_system(said: &Map<String, Value>) -> Map<String, Value> {
    let system = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    };
    let own = said.get(system).and_then(Value::as_object);
    let mut out = Map::new();
    for key in ["type", "command", "args", "options"] {
        let value = match (said.get(key), own.and_then(|o| o.get(key))) {
            // The folder, the shell, and each variable of `env`, by itself.
            (Some(general), Some(own)) if key == "options" => merged(general, own),
            (general, own) => match own.or(general) {
                Some(value) => value.clone(),
                None => continue,
            },
        };
        out.insert(key.to_owned(), value);
    }
    out
}

/// `general` with what `own` says over it, down to what isn't an object.
fn merged(general: &Value, own: &Value) -> Value {
    let (Value::Object(general), Value::Object(own)) = (general, own) else { return own.clone() };
    let mut out = general.clone();
    for (key, value) in own {
        let value = general.get(key).map_or_else(|| value.clone(), |g| merged(g, value));
        out.insert(key.clone(), value);
    }
    Value::Object(out)
}

/// What a task says of its command on this system, with what tasks.json says
/// `for_all` where it says nothing. As in VS Code, a command for all gets
/// the task's `args` after its own, and an `env` of the task's replaces the
/// one for all.
fn filled(task: &Map<String, Value>, for_all: &Map<String, Value>) -> Map<String, Value> {
    let mut out = for_this_system(task);
    if !out.contains_key("command") {
        if task.contains_key("dependsOn") {
            // It only has others run.
            return out;
        }
        if let Some(command) = for_all.get("command") {
            out.insert("command".into(), command.clone());
            if let Some(Value::Array(first)) = for_all.get("args") {
                let args = out.entry("args").or_insert_with(|| Value::Array(Vec::new()));
                if let Value::Array(args) = args {
                    args.splice(0..0, first.iter().cloned());
                }
            }
        }
    }
    if let (false, Some(kind)) = (out.contains_key("type"), for_all.get("type")) {
        out.insert("type".into(), kind.clone());
    }
    if let Some(Value::Object(all)) = for_all.get("options") {
        let options = out.entry("options").or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(options) = options {
            for (key, value) in all {
                options.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    out
}

impl Word {
    /// A command or an argument as tasks.json gives it: text, a list of
    /// texts, or an object of either that says how to quote it as well.
    fn given(value: &Value) -> Option<Word> {
        let text = |value: &Value| match value {
            Value::Array(parts) => Some(parts.iter().map(value_text).collect::<Option<Vec<_>>>()?.join(" ")),
            one => value_text(one),
        };
        let Value::Object(object) = value else {
            return Some(Word { text: text(value)?, quoting: Quoting::AsNeeded });
        };
        let quoting = match object.get("quoting").and_then(Value::as_str).map(str::to_ascii_lowercase).as_deref() {
            Some("weak") => Quoting::Weak,
            Some("escape") => Quoting::Escape,
            _ => Quoting::Strong,
        };
        Some(Word { text: text(object.get("value")?)?, quoting })
    }

    /// With the variables in it filled in.
    fn filled(self, ctx: &Ctx, used: &mut Vec<String>) -> Result<Word, String> {
        Ok(Word { text: expand(&self.text, ctx, used)?, ..self })
    }
}

/// A `shell` task, whose `command` was `given` with variables in it. Without
/// `args` that is a whole line, unless it only names a program by a variable,
/// whose folder may have spaces in it.
fn in_shell(given: &Word, command: Word, args: Vec<Word>) -> Invocation {
    let is_line = args.is_empty()
        && command.quoting == Quoting::AsNeeded
        && (command.text == given.text || words::falls_apart(usual_syntax(), &given.text));
    if is_line {
        return Invocation::Line(command.text);
    }
    Invocation::Words(std::iter::once(command).chain(args).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::plan::Plan;
    use crate::run::vscode::parse;

    /// The plan of a configuration that has `task` run first, in a folder
    /// with this tasks.json.
    fn plan(dir: &Path, task: &str, tasks: &str) -> Result<Plan, String> {
        std::fs::create_dir_all(dir.join(".vscode")).unwrap();
        std::fs::write(dir.join(".vscode").join("tasks.json"), tasks).unwrap();
        let launch = serde_json::json!({
            "configurations": [
                { "name": "app", "type": "node", "request": "launch", "program": "main.js", "preLaunchTask": task },
            ],
            "inputs": [{ "id": "mode", "type": "promptString", "description": "Mode of launch.json" }],
        });
        parse(&launch.to_string(), dir).unwrap().remove(0).plan
    }

    fn steps(dir: &Path, task: &str, tasks: &str) -> Vec<RunStep> {
        plan(dir, task, tasks).unwrap().resolve(|_| None).unwrap().before
    }

    fn lines(steps: &[RunStep]) -> Vec<(&str, String)> {
        steps.iter().map(|s| (s.name.as_str(), s.invocation.display())).collect()
    }

    #[test]
    fn a_flutter_app_has_its_page_built_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pubspec.yaml"), "dependencies:\n  flutter:\n    sdk: flutter\n").unwrap();
        std::fs::create_dir(dir.path().join(".vscode")).unwrap();
        let tasks = r#"{
    // The launch configurations run "Build page" first.
    "version": "2.0.0",
    "tasks": [
        {
            "label": "Build page",
            "type": "process",
            "command": "uv",
            "args": ["run", "--project", "tools/run_app", "build-draw"],
            "options": {
                "cwd": "${workspaceFolder}"
            },
            "problemMatcher": []
        }
    ]
}"#;
        std::fs::write(dir.path().join(".vscode").join("tasks.json"), tasks).unwrap();
        let launch = r#"{ "configurations": [
            { "name": "app", "request": "launch", "type": "dart", "preLaunchTask": "Build page" },
            { "name": "app (release mode)", "request": "launch", "type": "dart", "flutterMode": "release", "preLaunchTask": "Build page" }
        ] }"#;
        let found = parse(launch, dir.path()).unwrap();
        for (runnable, command) in found.iter().zip(["flutter run", "flutter run --release"]) {
            let spec = runnable.plan.as_ref().unwrap().resolve(|_| None).unwrap();
            assert_eq!(spec.invocation.display(), command);
            assert_eq!(lines(&spec.before), [("Build page", "uv run --project tools/run_app build-draw".to_owned())]);
            assert_eq!(spec.before[0].cwd, dir.path());
            assert_eq!(spec.stop_input.as_deref(), Some("q"), "the app's, not the step's");
            let (first, then) = (spec.after(0), spec.after(1));
            assert_eq!((first.name.as_str(), first.stop_input, first.reload), ("Build page", None, None));
            assert_eq!(
                (then.name.as_str(), then.invocation, then.reload),
                (runnable.name.as_str(), spec.invocation, spec.reload)
            );
        }
    }

    #[test]
    fn what_a_task_depends_on_runs_before_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = r#"{ "tasks": [
            { "label": "all", "dependsOn": ["app", "page"], "group": { "kind": "build", "isDefault": true } },
            { "label": "app", "type": "shell", "command": "make app", "dependsOn": "tools" },
            { "label": "page", "type": "shell", "command": "make page", "dependsOn": ["tools"], "group": "build" },
            { "label": "tools", "command": "make", "args": ["tools"], "options": { "cwd": "tools", "env": { "CI": 1 } } }
        ] }"#;
        let expected =
            [("tools", "make tools".to_owned()), ("app", "make app".to_owned()), ("page", "make page".to_owned())];
        let found = steps(dir.path(), "all", tasks);
        assert_eq!(lines(&found), expected);
        assert_eq!(found[0].cwd, dir.path().join("tools"));
        assert_eq!(found[0].env, [("CI".to_owned(), "1".to_owned())]);
        assert_eq!((found[1].cwd.as_path(), found[1].env.len()), (dir.path(), 0), "its own only");
        assert_eq!(lines(&steps(dir.path(), "${defaultBuildTask}", tasks)), expected);
        assert!(plan(dir.path(), "", tasks).unwrap().spec.before.is_empty());
    }

    fn word(text: &str, quoting: Quoting) -> Word {
        Word { text: text.into(), quoting }
    }

    #[test]
    fn shell_tasks_leave_the_shell_what_is_the_shells() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = r#"{ "tasks": [
            { "label": "line", "type": "shell", "command": "make && echo 'all done'" },
            { "label": "args", "type": "shell", "command": "cc", "args": [
                "*.c", 3, { "value": "$x", "quoting": "strong" }, { "value": "$y", "quoting": "weak" },
                { "value": ["--dry-run", "--verbose"], "quoting": "escape" }, { "value": "z" }, ["a", "b"]
            ] },
            { "label": "quoted", "type": "shell", "command": { "value": "/opt/my tool/x", "quoting": "strong" } }
        ] }"#;
        let one = |task: &str| steps(dir.path(), task, tasks).remove(0).invocation;
        assert_eq!(one("line"), Invocation::Line("make && echo 'all done'".into()));
        assert_eq!(
            one("args"),
            Invocation::Words(vec![
                word("cc", Quoting::AsNeeded),
                word("*.c", Quoting::AsNeeded),
                word("3", Quoting::AsNeeded),
                word("$x", Quoting::Strong),
                word("$y", Quoting::Weak),
                word("--dry-run --verbose", Quoting::Escape),
                word("z", Quoting::Strong),
                word("a b", Quoting::AsNeeded),
            ])
        );
        assert_eq!(one("quoted"), Invocation::Words(vec![word("/opt/my tool/x", Quoting::Strong)]));
    }

    #[test]
    fn a_folder_with_a_space_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("My App");
        let tasks = r#"{ "tasks": [
            { "label": "alone", "type": "shell", "command": "${workspaceFolder}/build.sh" },
            { "label": "args", "type": "shell", "command": "${workspaceFolder}/cc", "args": ["*.c", "$HOME/out"] },
            { "label": "line", "type": "shell", "command": "cd ${workspaceFolder} && make" }
        ] }"#;
        let one = |task: &str| steps(&root, task, tasks).remove(0).invocation;
        let at = |file: &str| word(&format!("{}/{file}", root.display()), Quoting::AsNeeded);
        assert_eq!(one("alone"), Invocation::Words(vec![at("build.sh")]));
        let as_is = |text: &str| word(text, Quoting::AsNeeded);
        assert_eq!(one("args"), Invocation::Words(vec![at("cc"), as_is("*.c"), as_is("$HOME/out")]));
        // A line is its author's to quote.
        assert_eq!(one("line"), Invocation::Line(format!("cd {} && make", root.display())));
        if cfg!(unix) {
            assert_eq!(one("alone").display(), format!("'{}/build.sh'", root.display()));
            assert_eq!(one("args").display(), format!("'{}/cc' *.c $HOME/out", root.display()));
        }
    }

    #[test]
    fn what_tasks_json_says_for_all_tasks_counts() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = r#"{
            "type": "shell", "command": "make", "args": ["-k"],
            "options": { "cwd": "app", "env": { "ALL": "1" } },
            "windows": { "options": { "env": { "HERE": "1" } } },
            "osx": { "options": { "env": { "HERE": "1" } } },
            "linux": { "options": { "env": { "HERE": "1" } } },
            "tasks": [
                { "label": "own", "command": "a && b" },
                { "label": "process", "type": "process", "command": "a", "options": { "cwd": "sub", "env": { "OWN": "1" } } },
                { "label": "rest", "args": ["all"] },
                { "label": "both", "dependsOn": ["own", "rest"] }
            ]
        }"#;
        let own = steps(dir.path(), "own", tasks).remove(0);
        assert_eq!((own.invocation, own.cwd), (Invocation::Line("a && b".into()), dir.path().join("app")));
        assert_eq!(own.env, [("ALL".to_owned(), "1".to_owned()), ("HERE".to_owned(), "1".to_owned())]);
        let process = steps(dir.path(), "process", tasks).remove(0);
        assert!(matches!(process.invocation, Invocation::Program { .. }));
        assert_eq!((process.cwd, process.env), (dir.path().join("sub"), vec![("OWN".to_owned(), "1".to_owned())]));
        let both = steps(dir.path(), "both", tasks);
        assert_eq!(lines(&both), [("own", "a && b".to_owned()), ("rest", "make -k all".to_owned())]);
    }

    #[test]
    fn a_task_is_what_it_is_on_this_system() {
        let dir = tempfile::tempdir().unwrap();
        let own =
            |name: &str| format!(r#"{{ "command": "{name}-build", "options": {{ "env": {{ "ON": "{name}" }} }} }}"#);
        let tasks = format!(
            r#"{{ "tasks": [ {{ "label": "b", "type": "process", "command": "build", "args": ["-v"], "options": {{ "cwd": "sub", "env": {{ "ON": "all", "KEPT": "1" }} }},
                 "windows": {}, "osx": {}, "linux": {} }} ] }}"#,
            own("windows"),
            own("osx"),
            own("linux")
        );
        let step = steps(dir.path(), "b", &tasks).remove(0);
        let name = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        };
        assert_eq!(step.invocation.display(), format!("{name}-build -v"));
        let mut env = step.env.clone();
        env.sort();
        assert_eq!(env, [("KEPT".to_owned(), "1".to_owned()), ("ON".to_owned(), name.to_owned())]);
        assert_eq!(step.cwd, dir.path().join("sub"), "what it doesn't say stays");
    }

    #[test]
    fn inputs_of_tasks_are_choices_too() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = r#"{
            "tasks": [ { "label": "b", "type": "shell", "command": "make ${input:mode}", "options": { "cwd": "${input:where}" } } ],
            "inputs": [
                { "id": "mode", "type": "pickString", "description": "Mode", "options": ["debug", "release"], "default": "debug" },
                { "id": "where", "type": "promptString", "description": "Where" }
            ]
        }"#;
        let plan = plan(dir.path(), "b", tasks).unwrap();
        let labels: Vec<&str> = plan.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Mode (tasks.json)", "Where"], "launch.json has another \"mode\"");
        assert_eq!(plan.resolve(|_| None), Err("Where isn't chosen".into()));
        let spec = plan.resolve(|k| (k == "input.where").then(|| "sub".to_owned())).unwrap();
        assert_eq!(lines(&spec.before), [("b", "make debug".to_owned())]);
        assert_eq!(spec.before[0].cwd, dir.path().join("sub"));
    }

    #[test]
    fn each_file_has_inputs_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".vscode")).unwrap();
        let input = |id: &str, options: &str| {
            format!(r#"{{ "id": "{id}", "type": "pickString", "description": "{id}", "options": [{options}] }}"#)
        };
        let same = input("same", r#""x""#);
        let tasks = format!(
            r#"{{ "tasks": [ {{ "label": "b", "type": "shell", "command": "make", "args": ["${{input:target}}", "${{input:same}}"] }} ],
                 "inputs": [ {}, {same} ] }}"#,
            input("target", r#""x86", "arm64""#)
        );
        std::fs::write(dir.path().join(".vscode").join("tasks.json"), tasks).unwrap();
        let launch = format!(
            r#"{{ "configurations": [ {{ "name": "app", "type": "node", "request": "launch", "program": "main.js",
                 "args": ["${{input:target}}", "${{input:same}}"], "preLaunchTask": "b" }} ], "inputs": [ {}, {same} ] }}"#,
            input("target", r#""dev", "prod""#)
        );
        let plan = parse(&launch, dir.path()).unwrap().remove(0).plan.unwrap();
        let labels: Vec<&str> = plan.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["target", "same", "target (tasks.json)"]);
        let picked = |key: &str| {
            Some(match key {
                "input.target" => "prod".to_owned(),
                "tasks.input.target" => "arm64".to_owned(),
                _ => "x".to_owned(),
            })
        };
        let spec = plan.resolve(picked).unwrap();
        assert_eq!(spec.invocation.display(), "node main.js prod x");
        assert_eq!(lines(&spec.before), [("b", "make arm64 x".to_owned())]);
    }

    #[test]
    fn what_is_chosen_stays_one_argument() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = r#"{
            "tasks": [ { "label": "b", "type": "shell", "command": "tool", "args": ["--name", "${input:name}", "by ${input:name}", "${input:flag}"] } ],
            "inputs": [ { "id": "name", "type": "promptString" }, { "id": "flag", "type": "pickString", "options": ["", "-v"], "default": "" } ]
        }"#;
        let plan = plan(dir.path(), "b", tasks).unwrap();
        let line = |name: &str| {
            let mut spec = plan.resolve(|k| (k == "input.name").then(|| name.to_owned())).unwrap();
            spec.before.remove(0).invocation.display()
        };
        assert_eq!(line("App"), "tool --name App 'by App'");
        assert_eq!(line("My App"), "tool --name 'My App' 'by My App'");
        let quoted = if cfg!(windows) { "O''Brien" } else { r"O'\''Brien" };
        assert_eq!(line("O'Brien"), format!("tool --name '{quoted}' 'by {quoted}'"));
    }

    #[test]
    fn tasks_that_cant_run_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = r#"{ "tasks": [
            { "label": "watch", "type": "shell", "command": "tsc -w", "isBackground": true },
            { "label": "npm", "type": "npm", "script": "build" },
            { "label": "file", "type": "shell", "command": "cc", "args": ["${file}"] },
            { "label": "round", "command": "x", "dependsOn": "about" },
            { "label": "about", "command": "x", "dependsOn": "round" },
            { "label": "missing", "dependsOn": ["nowhere"] },
            { "label": "fish", "type": "shell", "command": "x", "options": { "shell": { "executable": "fish" } } },
            { "label": "input", "command": "${input:mode}" },
            { "label": "empty", "type": "shell" },
            { "label": "line", "command": "x", "args": "-v" },
            { "label": "odd", "command": "x", "args": ["-v", { "value": null }] }
        ] }"#;
        for (task, why) in [
            ("gone", "which tasks.json doesn't define"),
            ("${defaultBuildTask}", "which tasks.json has none of"),
            ("watch", "which keeps running in the background, which isn't supported"),
            ("npm", "which is of type npm, which isn't supported"),
            ("file", "which uses ${file}, which Terminal Rooster can't fill in"),
            ("round", "which depends on about, which depends on round, which depends on itself"),
            ("missing", "which depends on nowhere, which tasks.json doesn't define"),
            ("fish", "which runs in a shell of its own, which isn't supported"),
            ("input", "which uses input mode, which tasks.json doesn't define"),
            ("empty", "which has no command"),
            ("line", "which has args that aren't a list"),
            ("odd", "which has an argument that isn't text"),
        ] {
            assert_eq!(plan(dir.path(), task, tasks), Err(format!("needs its preLaunchTask {task}, {why}")));
        }
        let broken = plan(dir.path(), "b", "{ \"tasks\": [\n oops ] }").unwrap_err();
        assert!(broken.starts_with("needs its preLaunchTask b, but tasks.json can't be read, line 2"), "{broken}");
        let old = plan(dir.path(), "b", r#"{ "version": "0.1.0", "command": "make", "tasks": [{ "taskName": "b" }] }"#);
        let why = "needs its preLaunchTask b, but tasks.json is of version 0.1.0, which isn't supported";
        assert_eq!(old, Err(why.to_owned()));
    }
}
