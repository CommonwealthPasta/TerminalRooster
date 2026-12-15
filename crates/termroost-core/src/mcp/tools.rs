//! The tools agents can call, as MCP lists them, and their arguments read
//! into a [`Tool`].

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::model::{ProjectId, TabId};

/// The most characters a task added with [`Tool::AddTask`] has: its list
/// shows every task whole.
const MAX_TASK_CHARS: usize = 2000;
/// The most characters said of a piece of code with [`Tool::LinkCode`]: they
/// show on an arrow of the map.
const MAX_LABEL_CHARS: usize = 200;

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
    /// What uses a part of a project, and what it uses, as the map of the
    /// project's code has it.
    ReadCodeMap {
        /// A folder, a file, or a function in one (`path#name`).
        place: String,
    },
    /// Say what the code doesn't: what a function has to do with another, or
    /// with something that isn't code of the project.
    LinkCode {
        /// `absolute path#function`, or a whole file.
        from: String,
        /// The same, or the name of what isn't code of the project; `None`
        /// notes something on `from` itself.
        to: Option<String>,
        label: String,
    },
    /// Take that back.
    UnlinkCode {
        /// A file or folder of the project.
        path: PathBuf,
        /// As [`Tool::ListCodeLinks`] gives them.
        from: String,
        to: Option<String>,
        /// Only the one that says this.
        label: Option<String>,
    },
    /// All that was said of a project's code this way.
    ListCodeLinks {
        /// A file or folder of the project.
        path: PathBuf,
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
            // Where it is in the code, not what is said of it.
            Tool::LinkCode { from, to, label } => f
                .debug_struct("LinkCode")
                .field("from", from)
                .field("to", to)
                .field("chars", &label.chars().count())
                .finish(),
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
const READ_CODE_MAP: &str = "read_code_map";
const LINK_CODE: &str = "link_code";
const UNLINK_CODE: &str = "unlink_code";
const LIST_CODE_LINKS: &str = "list_code_links";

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
        {
            "name": READ_CODE_MAP,
            "title": "Read code map",
            "description": "Says what uses a part of a project and what it uses, from Terminal Rooster's map of \
                the project's code, which language servers resolved: useful before changing something others \
                rely on. It also gives the links and notes added with link_code. The user must have the map \
                open (the map button of the Files tab). It answers once the map has caught up with the files, \
                which can take a while when it was just opened.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "place": {
                        "type": "string",
                        "description": "A folder, a file, or a function or type in one, as an absolute path: \
                            /src/app/cart.rs#Cart::total. Members are written as in the language: Cart::total \
                            in Rust, Cart.total elsewhere.",
                    },
                },
                "required": ["place"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": LINK_CODE,
            "title": "Link code",
            "description": "Adds a link to Terminal Rooster's map of a project's code for a connection that can't \
                be seen in the code itself: an HTTP request and the handler that answers it, a message and who \
                receives it, a process that is started, a service or database that is used. Ordinary calls are \
                on the map already: don't add those. Add one when you write such a connection, or when the user \
                asks for them. Without to, it is a note on from itself. The links are kept in \
                .terminalrooster/code-map.json in the repository, to be committed with the code. Adding the \
                same link again confirms that it still holds after the code changed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": {
                        "type": "string",
                        "description": "The function the connection starts from, as its file's absolute path, # \
                            and its name: /src/app/client.ts#fetchOrders. Members are written as in the \
                            language: Cart::total in Rust, Cart.total elsewhere. A path alone is the whole file.",
                    },
                    "to": {
                        "type": "string",
                        "description": "Where it leads: a function in the same repository, written as from is, or \
                            the short name of something that isn't code there, such as Stripe or Postgres: \
                            orders. Use the same name each time.",
                    },
                    "label": {
                        "type": "string",
                        "maxLength": MAX_LABEL_CHARS,
                        "description": "What the connection is, in a few words, such as GET /orders.",
                    },
                },
                "required": ["from", "label"],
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
            "name": UNLINK_CODE,
            "title": "Unlink code",
            "description": "Removes a link or note that was added with link_code, when it no longer holds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Any file or folder of the repository, as an absolute path.",
                    },
                    "from": { "type": "string", "description": "The link's from, as list_code_links gives it." },
                    "to": {
                        "type": "string",
                        "description": "Its to, as list_code_links gives it. Leave it out for a note.",
                    },
                    "label": {
                        "type": "string",
                        "description": "Its label, when only one of several between the two is to go.",
                    },
                },
                "required": ["path", "from"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": LIST_CODE_LINKS,
            "title": "List code links",
            "description": "Lists the links and notes added with link_code to a project's code map. Each has a \
                state: ok, or that the code it names changed since or is gone. Look at those again: add them \
                again if they hold, else remove them.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Any file or folder of the repository, as an absolute path.",
                    },
                },
                "required": ["path"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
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
        READ_CODE_MAP => &["place"],
        LINK_CODE => &["from", "to", "label"],
        UNLINK_CODE => &["path", "from", "to", "label"],
        LIST_CODE_LINKS => &["path"],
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
    // The text given as `arg`, if it is.
    let optional = |arg: &str| match args.get(arg) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if !text.trim().is_empty() => Ok(Some(text.trim().to_owned())),
        Some(_) => Err(wrong(arg, "a text")),
    };
    let required = |arg: &str| optional(arg)?.ok_or_else(|| wrong(arg, "given"));
    // A place in the code: an absolute path, perhaps with a name after `#`.
    let place = |arg: &str| {
        let place = required(arg)?;
        let path = place.split('#').next().unwrap_or_default();
        if PathBuf::from(path).is_absolute() {
            Ok(place)
        } else {
            Err(wrong(arg, "an absolute path, with # and the function's name"))
        }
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
        READ_CODE_MAP => Ok(Tool::ReadCodeMap { place: place("place")? }),
        LINK_CODE => {
            let label = required("label")?;
            if label.chars().count() > MAX_LABEL_CHARS {
                return Err(wrong("label", &format!("at most {MAX_LABEL_CHARS} characters")));
            }
            Ok(Tool::LinkCode { from: place("from")?, to: optional("to")?, label })
        }
        UNLINK_CODE => Ok(Tool::UnlinkCode {
            path: path("a file or folder")?,
            from: required("from")?,
            to: optional("to")?,
            label: optional("label")?,
        }),
        LIST_CODE_LINKS => Ok(Tool::ListCodeLinks { path: path("a file or folder")? }),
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
        let sessions = [LIST_SESSIONS, CLOSE_SESSION, REMOVE_WORKTREE, OPEN_FILE, LIST_PROJECTS, ADD_TASK];
        let code = [READ_CODE_MAP, LINK_CODE, UNLINK_CODE, LIST_CODE_LINKS];
        assert_eq!(names, [&sessions[..], &code].concat());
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
    fn code_map_calls() {
        let file = std::env::temp_dir().join("client.ts").to_string_lossy().into_owned();
        let from = format!("{file}#orders");
        assert_eq!(
            parse("link_code", &args(json!({"from": from, "to": "Stripe", "label": " Charges the card "}))),
            Ok(Tool::LinkCode { from: from.clone(), to: Some("Stripe".into()), label: "Charges the card".into() })
        );
        assert_eq!(
            parse("link_code", &args(json!({"from": file, "label": "Made by a tool"}))),
            Ok(Tool::LinkCode { from: file.clone(), to: None, label: "Made by a tool".into() })
        );
        assert_eq!(
            parse("read_code_map", &args(json!({"place": from}))),
            Ok(Tool::ReadCodeMap { place: from.clone() })
        );
        assert_eq!(
            parse("unlink_code", &args(json!({"path": file, "from": "client.ts#orders", "to": "Stripe"}))),
            Ok(Tool::UnlinkCode {
                path: file.clone().into(),
                from: "client.ts#orders".into(),
                to: Some("Stripe".into()),
                label: None
            })
        );
        let refused = |name: &str, a: Value| match parse(name, &args(a)) {
            Err(ParseError::Arguments(why)) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(refused("link_code", json!({"from": from})), "label must be given.");
        assert_eq!(
            refused("link_code", json!({"from": "client.ts#orders", "label": "x"})),
            "from must be an absolute path, with # and the function's name."
        );
        assert_eq!(
            refused("link_code", json!({"from": from, "label": "x".repeat(201)})),
            "label must be at most 200 characters."
        );
        assert_eq!(refused("list_code_links", json!({})), "path must be given.");
        // A log gets where, not what.
        let tool = Tool::LinkCode { from: "a#b".into(), to: None, label: "secret".into() };
        assert!(!format!("{:?}", tool.logged()).contains("secret"));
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
