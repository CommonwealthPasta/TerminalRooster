//! The tools agents can call, as MCP lists them, and their arguments read
//! into a [`Tool`].

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::model::{ProjectId, TabId};

/// The most characters a task added with [`Tool::AddTask`] has: its list
/// shows every task whole.
const MAX_TASK_CHARS: usize = 2000;

/// A tool call, its arguments checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum Tool {
    /// Every session, with its project and folder.
    ListSessions,
    /// Close a session; its terminals stop.
    CloseSession { session: TabId },
    /// Remove a linked git worktree, closing the sessions working in it.
    RemoveWorktree {
        /// The worktree's top folder.
        path: PathBuf,
        /// Delete uncommitted changes too.
        discard_changes: bool,
        /// What becomes of the branch it has checked out.
        branch: BranchChoice,
    },
    /// Show a file in the editor files open in, for the user to look at.
    OpenFile {
        path: PathBuf,
        /// The line to show it at (from 1).
        line: Option<u32>,
    },
    /// Every project in the list, with its folder.
    ListProjects,
    /// Add a task to a project's task list.
    AddTask {
        /// The task's text, which may have several lines.
        title: String,
        /// The project whose list it goes to; `None`: the project of the
        /// session the agent runs in.
        project: Option<ProjectId>,
    },
}

impl Tool {
    /// The call as a log shows it: without a task's text, which is the
    /// user's.
    pub(crate) fn logged(&self) -> impl std::fmt::Debug + '_ {
        Logged(self)
    }
}

struct Logged<'a>(&'a Tool);

impl std::fmt::Debug for Logged<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Tool::AddTask { title, project } => {
                f.debug_struct("AddTask").field("chars", &title.chars().count()).field("project", project).finish()
            }
            tool => std::fmt::Debug::fmt(tool, f),
        }
    }
}

/// What [`Tool::RemoveWorktree`] does with the worktree's branch. A branch
/// marked main or Keep is kept whatever the choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchChoice {
    /// Delete it when all its commits are in a main branch.
    #[default]
    DeleteIfMerged,
    /// Delete it, merged or not.
    Delete,
    Keep,
}

impl BranchChoice {
    const ALL: [BranchChoice; 3] = [BranchChoice::DeleteIfMerged, BranchChoice::Delete, BranchChoice::Keep];

    fn as_str(self) -> &'static str {
        match self {
            BranchChoice::DeleteIfMerged => "delete_if_merged",
            BranchChoice::Delete => "delete",
            BranchChoice::Keep => "keep",
        }
    }
}

const LIST_SESSIONS: &str = "list_sessions";
const CLOSE_SESSION: &str = "close_session";
const REMOVE_WORKTREE: &str = "remove_worktree";
const OPEN_FILE: &str = "open_file";
const LIST_PROJECTS: &str = "list_projects";
const ADD_TASK: &str = "add_task";

/// The tools, as `tools/list` returns them.
pub(crate) fn list() -> Value {
    let branches: Vec<&str> = BranchChoice::ALL.iter().map(|b| b.as_str()).collect();
    json!([
        {
            "name": LIST_SESSIONS,
            "title": "List sessions",
            "description": "Lists Terminal Rooster's sessions: each is a set of terminals working in one folder, \
                in a project. Gives each session's id, title, project and folder, and the coding agents running \
                in it. The session you run in, when Terminal Rooster can tell, has \"yours\": true.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": CLOSE_SESSION,
            "title": "Close session",
            "description": "Closes a Terminal Rooster session. Its terminals stop, with every program and agent \
                running in them. Closing your own session ends you, so finish what you have to say first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "integer", "description": "The session's id, from list_sessions." },
                },
                "required": ["session"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": REMOVE_WORKTREE,
            "title": "Remove worktree",
            "description": "Removes a linked git worktree as Terminal Rooster's Worktrees dialog does: closes \
                every session working in it, has git delete its folder, then deletes the branch it had \
                checked out once that branch is merged into a main branch. Answers when git is done. If your \
                own session works in the worktree, it closes too and ends you before the answer comes, so say \
                what you did first. Refuses when the worktree has uncommitted changes (unless discard_changes), \
                or while programs outside Terminal Rooster's terminals work in it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "The worktree's top folder, as an absolute path.",
                    },
                    "discard_changes": {
                        "type": "boolean",
                        "default": false,
                        "description": "Delete uncommitted changes too.",
                    },
                    "branch": {
                        "type": "string",
                        "enum": branches,
                        "default": BranchChoice::default().as_str(),
                        "description": "What becomes of the branch the worktree has checked out. Branches \
                            marked main or Keep in Terminal Rooster are always kept.",
                    },
                },
                "required": ["path"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": true, "openWorldHint": false },
        },
        {
            "name": OPEN_FILE,
            "title": "Open file",
            "description": "Shows a file to the user in Terminal Rooster's editor: the built-in one, or Neovim \
                or Vim, as the user has set. Call it when the user asks to see a file, or where something is, \
                such as a change not committed yet; give the line to show it at. The file opens in the session \
                you run in (the one on screen, when Terminal Rooster can't tell), where it takes the place of \
                the terminals until the user goes back to them. It changes nothing in the file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "The file, as an absolute path." },
                    "line": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The line to show it at, counted from 1. Pictures have none.",
                    },
                },
                "required": ["path"],
                "additionalProperties": false,
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false,
            },
        },
        {
            "name": LIST_PROJECTS,
            "title": "List projects",
            "description": "Lists Terminal Rooster's projects: each is a folder with sessions working in it, and \
                has a task list of its own. Gives each project's id, name and folder. The project of the session \
                you run in, when Terminal Rooster can tell, has \"yours\": true.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": ADD_TASK,
            "title": "Add task",
            "description": "Adds a task to a project's task list in Terminal Rooster, where the user keeps what \
                is still to do and checks it off. Call it when the user asks for a task or a to-do to be added, \
                or for something to be noted for later. It goes to the project of the session you run in, or to \
                the project given.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "maxLength": MAX_TASK_CHARS,
                        "description": "The task's text: one short line as a rule. More lines may follow it.",
                    },
                    "project": {
                        "type": "integer",
                        "description": "The project's id, from list_projects. Without it, the project of the \
                            session you run in.",
                    },
                },
                "required": ["title"],
                "additionalProperties": false,
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false,
            },
        },
    ])
}

/// Why a call can't be made.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParseError {
    /// No tool has that name.
    Unknown,
    /// The arguments are wrong; says how.
    Arguments(String),
}

/// Reads a call of the tool `name`.
pub(crate) fn parse(name: &str, args: &Map<String, Value>) -> Result<Tool, ParseError> {
    let known: &[&str] = match name {
        LIST_SESSIONS => &[],
        CLOSE_SESSION => &["session"],
        REMOVE_WORKTREE => &["path", "discard_changes", "branch"],
        OPEN_FILE => &["path", "line"],
        LIST_PROJECTS => &[],
        ADD_TASK => &["title", "project"],
        _ => return Err(ParseError::Unknown),
    };
    if let Some(other) = args.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(ParseError::Arguments(format!("{name} takes no argument {other}.")));
    }
    let wrong = |arg: &str, what: &str| ParseError::Arguments(format!("{arg} must be {what}."));
    // The absolute path given as `path`, which names `what`.
    let path = |what: &str| match args.get("path") {
        Some(Value::String(p)) if !p.trim().is_empty() => {
            let path = PathBuf::from(p.trim());
            if path.is_absolute() { Ok(path) } else { Err(wrong("path", "an absolute path")) }
        }
        Some(_) => Err(wrong("path", what)),
        None => Err(wrong("path", "given")),
    };
    match name {
        LIST_SESSIONS => Ok(Tool::ListSessions),
        CLOSE_SESSION => {
            let session = args.get("session").ok_or_else(|| wrong("session", "given"))?;
            let id = session.as_i64().ok_or_else(|| wrong("session", "a session id from list_sessions"))?;
            Ok(Tool::CloseSession { session: TabId(id) })
        }
        OPEN_FILE => {
            // As the system writes it: `\` all through on Windows.
            let path: PathBuf = path("a file")?.components().collect();
            let line = match args.get("line") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let line = v.as_u64().filter(|n| *n >= 1).and_then(|n| u32::try_from(n).ok());
                    Some(line.ok_or_else(|| wrong("line", "a line number, counted from 1"))?)
                }
            };
            Ok(Tool::OpenFile { path, line })
        }
        LIST_PROJECTS => Ok(Tool::ListProjects),
        ADD_TASK => {
            let title = match args.get("title") {
                Some(Value::String(title)) if !title.trim().is_empty() => title.trim().to_owned(),
                Some(_) => return Err(wrong("title", "the task's text")),
                None => return Err(wrong("title", "given")),
            };
            if title.chars().count() > MAX_TASK_CHARS {
                return Err(wrong("title", &format!("at most {MAX_TASK_CHARS} characters")));
            }
            let project = match args.get("project") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let id = v.as_i64().ok_or_else(|| wrong("project", "a project id from list_projects"))?;
                    Some(ProjectId(id))
                }
            };
            Ok(Tool::AddTask { title, project })
        }
        _ => {
            let path = path("a folder")?;
            let discard_changes = match args.get("discard_changes") {
                None | Some(Value::Null) => false,
                Some(v) => v.as_bool().ok_or_else(|| wrong("discard_changes", "true or false"))?,
            };
            let branch = match args.get("branch") {
                None | Some(Value::Null) => BranchChoice::default(),
                Some(v) => {
                    let choice = BranchChoice::ALL.into_iter().find(|b| v.as_str() == Some(b.as_str()));
                    choice.ok_or_else(|| wrong("branch", "delete_if_merged, delete or keep"))?
                }
            };
            Ok(Tool::RemoveWorktree { path, discard_changes, branch })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn every_listed_tool_parses() {
        let tools = list();
        let names: Vec<&str> = tools.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, [LIST_SESSIONS, CLOSE_SESSION, REMOVE_WORKTREE, OPEN_FILE, LIST_PROJECTS, ADD_TASK]);
        for t in tools.as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object", "{t}");
            assert!(t["description"].as_str().is_some_and(|d| !d.contains("  ")), "{t}");
        }
    }

    #[test]
    fn calls() {
        assert_eq!(parse("list_sessions", &Map::new()), Ok(Tool::ListSessions));
        assert_eq!(parse("close_session", &args(json!({"session": 7}))), Ok(Tool::CloseSession { session: TabId(7) }));
        let dir = std::env::temp_dir().join("app-feature");
        let path = dir.to_string_lossy().into_owned();
        assert_eq!(
            parse("remove_worktree", &args(json!({"path": path}))),
            Ok(Tool::RemoveWorktree {
                path: dir.clone(),
                discard_changes: false,
                branch: BranchChoice::DeleteIfMerged
            })
        );
        assert_eq!(
            parse("remove_worktree", &args(json!({"path": path, "discard_changes": true, "branch": "keep"}))),
            Ok(Tool::RemoveWorktree { path: dir.clone(), discard_changes: true, branch: BranchChoice::Keep })
        );
        let file = dir.join("src").join("main.rs");
        let path = file.to_string_lossy().into_owned();
        assert_eq!(
            parse("open_file", &args(json!({"path": path}))),
            Ok(Tool::OpenFile { path: file.clone(), line: None })
        );
        assert_eq!(
            parse("open_file", &args(json!({"path": path, "line": 42}))),
            Ok(Tool::OpenFile { path: file.clone(), line: Some(42) })
        );
        // Written with more than it takes, it is cut down to the same path.
        let dotted = format!("{}/./src//main.rs", dir.display());
        let Ok(Tool::OpenFile { path: read, .. }) = parse("open_file", &args(json!({"path": dotted}))) else {
            panic!("not read")
        };
        assert_eq!(read.as_os_str(), file.as_os_str());
    }

    #[test]
    fn task_calls() {
        assert_eq!(parse("list_projects", &Map::new()), Ok(Tool::ListProjects));
        assert_eq!(
            parse("add_task", &args(json!({"title": "  Fix the build\n\n- on Windows\n"}))),
            Ok(Tool::AddTask { title: "Fix the build\n\n- on Windows".into(), project: None })
        );
        assert_eq!(
            parse("add_task", &args(json!({"title": "Fix the build", "project": 7}))),
            Ok(Tool::AddTask { title: "Fix the build".into(), project: Some(ProjectId(7)) })
        );
        // As long as a task gets, counted in characters.
        let longest = "é".repeat(MAX_TASK_CHARS);
        assert_eq!(
            parse("add_task", &args(json!({"title": longest}))),
            Ok(Tool::AddTask { title: longest.clone(), project: None })
        );

        let refused = |a: Value| match parse("add_task", &args(a)) {
            Err(ParseError::Arguments(why)) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(refused(json!({})), "title must be given.");
        assert_eq!(refused(json!({"project": 7})), "title must be given.");
        for title in [json!(""), json!(" \n "), json!(7), json!(["Fix the build"])] {
            assert_eq!(refused(json!({"title": title})), "title must be the task's text.");
        }
        assert_eq!(refused(json!({"title": format!("{longest}é")})), "title must be at most 2000 characters.");
        for project in [json!("app"), json!(1.5), json!(true)] {
            assert_eq!(
                refused(json!({"title": "Fix the build", "project": project})),
                "project must be a project id from list_projects."
            );
        }
        assert_eq!(refused(json!({"title": "Fix the build", "session": 3})), "add_task takes no argument session.");
    }

    #[test]
    fn a_log_does_not_get_a_tasks_text() {
        let tool = Tool::AddTask { title: "Rotate the key é12".into(), project: Some(ProjectId(4)) };
        assert_eq!(format!("{:?}", tool.logged()), "AddTask { chars: 18, project: Some(ProjectId(4)) }");
        // The other calls are logged whole.
        let tool = Tool::CloseSession { session: TabId(3) };
        assert_eq!(format!("{:?}", tool.logged()), format!("{tool:?}"));
        assert_eq!(format!("{:?}", Tool::ListProjects.logged()), "ListProjects");
    }

    #[test]
    fn wrong_calls() {
        assert_eq!(parse("rm_rf", &Map::new()), Err(ParseError::Unknown));
        let refused = |name: &str, a: Value| match parse(name, &args(a)) {
            Err(ParseError::Arguments(why)) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(refused("close_session", json!({})), "session must be given.");
        assert_eq!(
            refused("close_session", json!({"session": "agents"})),
            "session must be a session id from list_sessions."
        );
        assert_eq!(refused("list_sessions", json!({"all": true})), "list_sessions takes no argument all.");
        assert_eq!(refused("remove_worktree", json!({"path": "app-feature"})), "path must be an absolute path.");
        let path = std::env::temp_dir().to_string_lossy().into_owned();
        assert_eq!(
            refused("remove_worktree", json!({"path": path, "branch": "maybe"})),
            "branch must be delete_if_merged, delete or keep."
        );
        assert_eq!(
            refused("remove_worktree", json!({"path": path, "discard_changes": "yes"})),
            "discard_changes must be true or false."
        );
        assert_eq!(refused("open_file", json!({})), "path must be given.");
        assert_eq!(refused("open_file", json!({"path": 7})), "path must be a file.");
        assert_eq!(refused("open_file", json!({"path": "src/main.rs"})), "path must be an absolute path.");
        for line in [json!(0), json!(-3), json!(1.5), json!("12"), json!(u64::MAX)] {
            assert_eq!(
                refused("open_file", json!({"path": path, "line": line})),
                "line must be a line number, counted from 1."
            );
        }
    }

    #[test]
    fn calls_survive_the_trip_to_the_app() {
        let tool =
            Tool::RemoveWorktree { path: "/src/app-x".into(), discard_changes: true, branch: BranchChoice::Delete };
        let wire = serde_json::to_string(&tool).unwrap();
        assert_eq!(serde_json::from_str::<Tool>(&wire).unwrap(), tool);
        let wire = serde_json::to_string(&Tool::CloseSession { session: TabId(3) }).unwrap();
        assert_eq!(wire, r#"{"tool":"close_session","session":3}"#);
        for line in [Some(12), None] {
            let tool = Tool::OpenFile { path: "/src/app/main.rs".into(), line };
            let wire = serde_json::to_string(&tool).unwrap();
            assert_eq!(serde_json::from_str::<Tool>(&wire).unwrap(), tool);
        }
        let wire = serde_json::to_string(&Tool::ListProjects).unwrap();
        assert_eq!(wire, r#"{"tool":"list_projects"}"#);
        assert_eq!(serde_json::from_str::<Tool>(&wire).unwrap(), Tool::ListProjects);
        for project in [Some(ProjectId(4)), None] {
            let tool = Tool::AddTask { title: "Fix the build\n- on Windows".into(), project };
            let wire = serde_json::to_string(&tool).unwrap();
            assert_eq!(serde_json::from_str::<Tool>(&wire).unwrap(), tool);
        }
    }
}
