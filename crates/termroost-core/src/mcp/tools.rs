//! The tools agents can call, as MCP lists them, and their arguments read
//! into a [`Tool`].

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::model::TabId;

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
        assert_eq!(names, [LIST_SESSIONS, CLOSE_SESSION, REMOVE_WORKTREE, OPEN_FILE]);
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
    }
}
