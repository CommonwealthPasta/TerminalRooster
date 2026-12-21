//! Antigravity (`agy`) sub-agent discovery and transcript reading.
//!
//! Antigravity records every conversation in `<agy home>/conversation_summaries.db`,
//! with sub-agents carrying `parent_conversation_id`, `workspace_uris`,
//! `agent_name`, `status` (`CASCADE_RUN_STATUS_RUNNING` / `CASCADE_RUN_STATUS_IDLE`),
//! `not_fully_idle` and `killed`. Each conversation's steps are appended to
//! `<agy home>/brain/<id>/.system_generated/logs/transcript_full.jsonl`
//! (and a compact `transcript.jsonl` beside it).
//!
//! The parent conversation's transcript holds each `invoke_subagent` call's
//! `Role` paired with the `conversationId` returned in the following `GENERIC`
//! step, giving each sub-agent a human-readable name.
//!
//! The format is Antigravity's own (seen with `cli-1.6.0`) and may change with
//! a version; entries that aren't understood are left out.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::Stage;
use super::names::Names;
use super::transcript::{Entry, Item, Line, MAX_BODY, clean, counted, excerpt, one_line, start, told, tool_label};
use crate::agent;
use crate::detect;
use crate::subagents::{millis, parse_time_ms, read_added};

/// One Antigravity sub-agent conversation found in `conversation_summaries.db`.
#[derive(Clone, Debug)]
pub(super) struct SubagentInfo {
    pub id: String,
    pub parent_id: String,
    pub transcript: PathBuf,
    /// First workspace path recorded for the sub-agent, for relative-path matching.
    pub workspace: Option<PathBuf>,
    /// True when the sub-agent's own workspace is the worktree folder (e.g.
    /// `Workspace: "branch"` / `"share"`): show from step 0 without waiting for
    /// a tool call naming the folder.
    pub in_folder_workspace: bool,
    pub title: String,
    pub agent_name: String,
    pub stage: Stage,
}

/// Raw row from `conversation_summaries`.
struct SummaryRow {
    id: String,
    title: String,
    workspaces: Vec<PathBuf>,
    status: String,
    agent_name: String,
    parent_id: String,
    not_fully_idle: bool,
    killed: bool,
}

/// Finds the transcript file for conversation `id`, preferring the untruncated
/// `transcript_full.jsonl` and falling back to compact `transcript.jsonl`.
pub(super) fn transcript_path(agy_home: &Path, id: &str) -> Option<PathBuf> {
    let logs = agy_home.join("brain").join(id).join(".system_generated").join("logs");
    let full = logs.join("transcript_full.jsonl");
    if full.is_file() {
        return Some(full);
    }
    let compact = logs.join("transcript.jsonl");
    compact.is_file().then_some(compact)
}

/// Whether `path` is Antigravity's compact `transcript.jsonl` (whose
/// `tool_calls[].args` values are JSON-encoded strings and may be truncated).
pub(super) fn is_compact(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()) == Some("transcript.jsonl")
}

/// Sub-agents of `session` (or of other Antigravity sessions in the same
/// project, or whose own workspace is `names`'s folder) whose transcript was
/// written at or after `since`. Returns `None` when `conversation_summaries.db`
/// cannot be read (so transient locks leave known sub-agents' stages alone).
pub(super) fn list_subagents(
    agy_home: &Path,
    session: &str,
    names: &Names,
    since: SystemTime,
) -> Option<Vec<SubagentInfo>> {
    let conn = detect::open_antigravity_summaries(agy_home)?;
    let rows = read_summary_rows(&conn)?;
    if rows.is_empty() {
        return Some(Vec::new());
    }
    let mut extra_parents: HashMap<String, String> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT conversation_id, parent_id FROM conversation_parents")
        && let Ok(mapped) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
    {
        for (child, parent) in mapped.flatten() {
            if !parent.is_empty() {
                extra_parents.insert(child, parent);
            }
        }
    }

    let by_id: HashMap<&str, &SummaryRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let parent_of = |id: &str| -> Option<&str> {
        let p = by_id.get(id).map(|r| r.parent_id.as_str()).filter(|p| !p.is_empty());
        p.or_else(|| extra_parents.get(id).map(String::as_str).filter(|p| !p.is_empty()))
    };
    let session_workspaces: Vec<PathBuf> = by_id.get(session).map(|r| r.workspaces.clone()).unwrap_or_default();

    let mut found: Vec<(SystemTime, SubagentInfo)> = Vec::new();
    for row in &rows {
        let Some(parent_id) = parent_of(&row.id) else { continue };
        // Walk ancestors up to root (cycle-guarded).
        let mut is_descendant = false;
        let mut root_id = parent_id;
        let mut seen: HashSet<&str> = HashSet::from([row.id.as_str()]);
        let mut cur = Some(parent_id);
        for _ in 0..16 {
            let Some(p) = cur else { break };
            if !seen.insert(p) {
                break;
            }
            if p == session {
                is_descendant = true;
            }
            root_id = p;
            cur = parent_of(p);
        }

        let in_folder_workspace = row.workspaces.iter().any(|p| names.hold(&p.to_string_lossy()));
        let same_project = is_descendant
            || in_folder_workspace
            || shares_workspace(&row.workspaces, &session_workspaces)
            || by_id.get(root_id).is_some_and(|root| shares_workspace(&root.workspaces, &session_workspaces));
        if !same_project {
            continue;
        }

        let Some(transcript) = transcript_path(agy_home, &row.id) else { continue };
        let Ok(modified) = std::fs::metadata(&transcript).and_then(|m| m.modified()) else { continue };
        if modified < since {
            continue;
        }
        let stage = stage(&row.status, row.not_fully_idle, row.killed, &transcript, agy_home, root_id);
        let created = std::fs::metadata(&transcript).and_then(|m| m.created()).unwrap_or(modified);
        found.push((
            created,
            SubagentInfo {
                id: row.id.clone(),
                parent_id: parent_id.to_owned(),
                transcript,
                workspace: row.workspaces.first().cloned(),
                in_folder_workspace,
                title: row.title.clone(),
                agent_name: row.agent_name.clone(),
                stage,
            },
        ));
    }
    found.sort_by(|(ta, a), (tb, b)| ta.cmp(tb).then_with(|| a.id.cmp(&b.id)));
    Some(found.into_iter().map(|(_, info)| info).collect())
}

fn read_summary_rows(conn: &rusqlite::Connection) -> Option<Vec<SummaryRow>> {
    const QUERIES: [&str; 2] = [
        "SELECT conversation_id, title, workspace_uris, status, agent_name, \
                parent_conversation_id, not_fully_idle, killed \
         FROM conversation_summaries",
        "SELECT conversation_id, '', workspace_uris, status, '', \
                parent_conversation_id, 0, killed \
         FROM conversation_summaries",
    ];
    for sql in QUERIES {
        let Ok(mut stmt) = conn.prepare(sql) else { continue };
        let Ok(mapped) = stmt.query_map([], |r| {
            let uris_json = r.get::<_, Option<String>>(2).ok().flatten().unwrap_or_default();
            let uris: Vec<String> = serde_json::from_str(&uris_json).unwrap_or_default();
            let workspaces = uris.iter().filter_map(|u| crate::session::osc::file_url_to_path(u)).collect();
            Ok(SummaryRow {
                id: r.get(0)?,
                title: r.get::<_, Option<String>>(1).ok().flatten().unwrap_or_default(),
                workspaces,
                status: r.get::<_, Option<String>>(3).ok().flatten().unwrap_or_default(),
                agent_name: r.get::<_, Option<String>>(4).ok().flatten().unwrap_or_default(),
                parent_id: r.get::<_, Option<String>>(5).ok().flatten().unwrap_or_default(),
                not_fully_idle: r.get::<_, i64>(6).unwrap_or(0) != 0,
                killed: r.get::<_, i64>(7).unwrap_or(0) != 0,
            })
        }) else {
            continue;
        };
        return Some(mapped.flatten().collect());
    }
    None
}

fn shares_workspace(a: &[PathBuf], b: &[PathBuf]) -> bool {
    !a.is_empty() && !b.is_empty() && a.iter().any(|pa| b.iter().any(|pb| agent::same_dir(pa, pb)))
}

pub(super) fn stage(
    status: &str,
    not_fully_idle: bool,
    killed: bool,
    transcript: &Path,
    agy_home: &Path,
    root_session: &str,
) -> Stage {
    if killed {
        return Stage::Stopped;
    }
    match status {
        "CASCADE_RUN_STATUS_IDLE" if !not_fully_idle => return Stage::Finished,
        "CASCADE_RUN_STATUS_CANCELLING"
        | "CASCADE_RUN_STATUS_CANCELLED"
        | "CASCADE_RUN_STATUS_CANCELED"
        | "CASCADE_RUN_STATUS_ERROR"
        | "CASCADE_RUN_STATUS_FAILED" => return Stage::Stopped,
        _ => {}
    }
    let Ok(written) = std::fs::metadata(transcript).and_then(|m| m.modified()) else {
        return Stage::Stopped;
    };
    if written.elapsed().unwrap_or_default() < super::FRESH {
        return Stage::Working;
    }
    // It may be busy with a long command, unless its `agy` process is gone or
    // restarted since.
    let started = detect::antigravity_session_started(agy_home, root_session);
    if started.is_some_and(|started| started <= millis(written)) { Stage::Working } else { Stage::Stopped }
}

/// Picks the best display name for an Antigravity sub-agent: the `Role` from
/// its parent's `invoke_subagent` call, else the summary's `title`, else its
/// `agent_name`, else `"Sub-agent"`.
pub(super) fn pick_name(role: Option<&str>, title: &str, agent_name: &str) -> String {
    let candidates = [role.unwrap_or_default(), title, agent_name];
    for c in candidates {
        let cleaned = clean(c).split_whitespace().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    "Sub-agent".to_owned()
}

/// Reads parent transcripts incrementally to map each spawned sub-agent's
/// `conversationId` to the `Role` passed to `invoke_subagent`.
#[derive(Default)]
pub(super) struct Roles {
    parents: HashMap<String, ParentLog>,
    roles: HashMap<String, String>,
}

#[derive(Default)]
struct ParentLog {
    path: Option<PathBuf>,
    offset: u64,
    /// Expected `GENERIC` `step_index` -> `Role`.
    pending: HashMap<i64, String>,
}

impl Roles {
    pub fn scan_parent(&mut self, agy_home: &Path, parent_id: &str) {
        let log = self.parents.entry(parent_id.to_owned()).or_default();
        if log.path.is_none() {
            log.path = transcript_path(agy_home, parent_id);
        }
        let Some(path) = log.path.clone() else { return };
        let compact = is_compact(&path);
        let mut offset = log.offset;
        let roles = &mut self.roles;
        let pending = &mut log.pending;
        let res = read_added(&path, &mut offset, |line| {
            if !line.contains("invoke_subagent") && !line.contains("conversationId") {
                return;
            }
            let Ok(entry) = serde_json::from_str::<Value>(line) else { return };
            let Some(step_index) = entry["step_index"].as_i64() else { return };
            match entry["type"].as_str() {
                Some("PLANNER_RESPONSE") => {
                    for (i, tc) in entry["tool_calls"].as_array().into_iter().flatten().enumerate() {
                        if tc["name"].as_str() != Some("invoke_subagent") {
                            continue;
                        }
                        let args = decode_args(&tc["args"], compact);
                        if let Some(role) = args["Role"]
                            .as_str()
                            .map(|s| clean(s).split_whitespace().collect::<Vec<_>>().join(" "))
                            .filter(|s| !s.is_empty())
                        {
                            pending.insert(step_index + 1 + i as i64, role);
                        }
                    }
                }
                Some("GENERIC") => {
                    if let Some(role) = pending.remove(&step_index)
                        && let Some(content) = entry["content"].as_str()
                        && let Some(cid) = extract_subagent_id(content)
                    {
                        roles.insert(cid, role);
                    }
                }
                _ => {}
            }
        });
        match res {
            Ok(true) => log.offset = offset,
            Ok(false) => {
                log.offset = 0;
                log.pending.clear();
            }
            Err(_) => {}
        }
    }

    pub fn get(&self, id: &str) -> Option<&str> {
        self.roles.get(id).map(String::as_str)
    }
}

/// Extracts `"conversationId"` from an `invoke_subagent` result step.
fn extract_subagent_id(content: &str) -> Option<String> {
    if let Some(start) = content.find('{')
        && let Some(end) = content.rfind('}')
        && end > start
        && let Ok(v) = serde_json::from_str::<Value>(&content[start..=end])
        && let Some(id) = v["conversationId"].as_str()
        && !id.is_empty()
    {
        return Some(id.to_owned());
    }
    None
}

#[derive(Clone)]
struct CallInfo {
    call: String,
    raw_name: String,
    label: String,
    about: String,
    is_report: bool,
}

/// Reads the entries of one Antigravity transcript, in order.
pub(super) struct AgyReader {
    /// Expected `GENERIC` `step_index` -> the tool call it answers.
    calls: HashMap<i64, CallInfo>,
    /// Background task id (e.g. `<conv>/task-77`) -> the tool call it belongs to.
    tasks: HashMap<String, CallInfo>,
    /// Parent conversation id, so `send_message` to it shows as `Item::Report`.
    parent: String,
    /// True when reading compact `transcript.jsonl`.
    compact: bool,
}

impl AgyReader {
    pub fn new(parent: String, compact: bool) -> AgyReader {
        AgyReader { calls: HashMap::new(), tasks: HashMap::new(), parent, compact }
    }

    /// Adds what `line` of the transcript says to `out`.
    pub fn read(&mut self, line: &str, names: &Names, out: &mut Vec<Entry>) {
        if !line.contains("\"type\"") {
            return;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line) else { return };
        let at = entry["created_at"].as_str().and_then(parse_time_ms).unwrap_or_default();
        let step_index = entry["step_index"].as_i64();
        let mut add = |item| out.push(Entry { at, item });

        match entry["type"].as_str() {
            Some("SYSTEM_MESSAGE") => {
                let Some(content) = entry["content"].as_str() else { return };
                let Some((sender, body)) = parse_system_message(content) else { return };
                if let Some(info) = self.tasks.remove(sender).or_else(|| {
                    sender.contains("/task-").then(|| CallInfo {
                        call: sender.to_owned(),
                        raw_name: "run_command".to_owned(),
                        label: "Run".to_owned(),
                        about: String::new(),
                        is_report: false,
                    })
                }) {
                    let (lines, failed) = parse_task_completion(body);
                    let to = join_to(&info.label, &info.about);
                    add(Item::Answered { call: info.call, to, lines, failed });
                } else {
                    let lines = told(body);
                    if !lines.is_empty() {
                        add(Item::Told(lines));
                    }
                }
            }
            Some("USER_INPUT") => {
                let Some(content) = entry["content"].as_str() else { return };
                let text = extract_tag(content, "USER_REQUEST").unwrap_or(content);
                let lines = told(text);
                if !lines.is_empty() {
                    add(Item::Told(lines));
                }
            }
            Some("PLANNER_RESPONSE") => {
                if let Some(text) = entry["content"].as_str() {
                    let text = clean(text);
                    let text = text.trim();
                    if !text.is_empty() {
                        add(Item::Said(text.to_owned()));
                    }
                }
                if entry["status"] == "ERROR"
                    && let Some(err) = entry["error"].as_str().filter(|e| !e.trim().is_empty())
                {
                    let call = format!("err-{}", step_index.unwrap_or_default());
                    add(Item::Answered { call, to: "Error".to_owned(), lines: excerpt(&clean(err)), failed: true });
                }
                for (i, tc) in entry["tool_calls"].as_array().into_iter().flatten().enumerate() {
                    let Some(name) = tc["name"].as_str() else { continue };
                    let args = decode_args(&tc["args"], self.compact);
                    let call_id = format!("{}:{i}", step_index.unwrap_or_default());
                    let result_step = step_index.map(|s| s + 1 + i as i64);

                    if name == "send_message" {
                        let recipient = args["Recipient"].as_str().unwrap_or_default();
                        let message = args["Message"].as_str().unwrap_or_default();
                        let to_parent = !self.parent.is_empty() && recipient == self.parent;
                        if to_parent || (self.parent.is_empty() && !message.trim().is_empty()) {
                            let report = clean(message).trim().to_owned();
                            if !report.is_empty() {
                                if let Some(step) = result_step {
                                    self.calls.insert(
                                        step,
                                        CallInfo {
                                            call: call_id,
                                            raw_name: name.to_owned(),
                                            label: "Report".to_owned(),
                                            about: String::new(),
                                            is_report: true,
                                        },
                                    );
                                }
                                add(Item::Report(report));
                                continue;
                            }
                        }
                    }

                    let (label, about, body) = about_tool(name, &args, names);
                    if let Some(step) = result_step {
                        self.calls.insert(
                            step,
                            CallInfo {
                                call: call_id.clone(),
                                raw_name: name.to_owned(),
                                label: label.clone(),
                                about: about.clone(),
                                is_report: false,
                            },
                        );
                    }
                    add(Item::Called { call: call_id, tool: label, about, body });
                }
            }
            Some("GENERIC") => {
                let Some(info) = step_index.and_then(|s| self.calls.remove(&s)) else { return };
                let status = entry["status"].as_str().unwrap_or_default();
                let error = entry["error"].as_str().filter(|e| !e.trim().is_empty());
                let exit_code = entry["exit_code"].as_i64();
                let failed = status == "ERROR" || error.is_some() || exit_code.is_some_and(|c| c != 0);
                let raw = entry["content"].as_str().unwrap_or_default();
                let body = strip_step_timestamps(raw);

                if status == "RUNNING"
                    && let Some(tid) = extract_task_id(body)
                {
                    let to = join_to(&info.label, &info.about);
                    self.tasks.insert(tid, info.clone());
                    add(Item::Answered {
                        call: info.call,
                        to,
                        lines: vec![Line::Plain("running in background".to_owned())],
                        failed: false,
                    });
                    return;
                }

                if !failed
                    && (info.is_report
                        || matches!(
                            info.raw_name.as_str(),
                            "edit_file"
                                | "write_file"
                                | "replace_file_content"
                                | "multi_replace_file_content"
                                | "write_to_file"
                                | "update_steps"
                        ))
                {
                    return;
                }

                let lines = if failed {
                    if let Some(err) = error {
                        excerpt(&clean(err))
                    } else {
                        excerpt(&clean(strip_command_header(body, exit_code)))
                    }
                } else if matches!(
                    info.raw_name.as_str(),
                    "read_file" | "view_file" | "grep_search" | "find_by_name" | "list_dir"
                ) {
                    let stripped = strip_read_header(body);
                    let n = clean(stripped).lines().filter(|l| !l.trim().is_empty()).count();
                    vec![Line::Plain(counted(n, "line"))]
                } else if info.raw_name == "run_command" {
                    excerpt(&clean(strip_command_header(body, exit_code)))
                } else {
                    excerpt(&clean(body))
                };
                let to = join_to(&info.label, &info.about);
                add(Item::Answered { call: info.call, to, lines, failed });
            }
            Some("ERROR_MESSAGE") => {
                let text = entry["error"].as_str().or_else(|| entry["content"].as_str()).unwrap_or_default();
                let text = clean(text);
                if !text.trim().is_empty() {
                    let call = format!("err-{}", step_index.unwrap_or_default());
                    add(Item::Answered { call, to: "Error".to_owned(), lines: excerpt(&text), failed: true });
                }
            }
            _ => {}
        }
    }
}

/// Whether `line` of an Antigravity transcript has a tool call that names
/// `names`'s folder. Being told of the folder in a prompt doesn't count.
pub(super) fn was_there(line: &str, names: &Names, cwd: Option<&Path>, compact: bool) -> bool {
    if !line.contains("\"PLANNER_RESPONSE\"") || !line.contains("\"tool_calls\"") {
        return false;
    }
    let Ok(entry) = serde_json::from_str::<Value>(line) else { return false };
    if entry["type"] != "PLANNER_RESPONSE" {
        return false;
    }
    entry["tool_calls"].as_array().into_iter().flatten().any(|tc| {
        let args = decode_args(&tc["args"], compact);
        names_folder(&args, names, cwd)
    })
}

/// Whether a tool call's arguments name the folder, apart from text it writes,
/// replaces, or passes on as a message/prompt.
fn names_folder(input: &Value, names: &Names, cwd: Option<&Path>) -> bool {
    match input {
        Value::String(text) => names.are_in(text, cwd),
        Value::Array(items) => items.iter().any(|v| names_folder(v, names, cwd)),
        Value::Object(fields) => fields
            .iter()
            .filter(|(key, _)| {
                !matches!(
                    key.as_str(),
                    "Content"
                        | "content"
                        | "Target"
                        | "Replacement"
                        | "old_string"
                        | "new_string"
                        | "Prompt"
                        | "prompt"
                        | "Message"
                        | "message"
                        | "Script"
                        | "CodeContent"
                        | "TargetContent"
                        | "ReplacementContent"
                        | "ArtifactMetadata"
                        | "toolSummary"
                )
            })
            .any(|(_, v)| names_folder(v, names, cwd)),
        _ => false,
    }
}

/// Decodes a `tool_calls[].args` object. In `transcript_full.jsonl` values are
/// normal JSON; in compact `transcript.jsonl` each field value is a JSON-encoded
/// string (which may also be truncated mid-string).
fn decode_args(args: &Value, compact: bool) -> Value {
    if !compact {
        return args.clone();
    }
    let Some(map) = args.as_object() else { return args.clone() };
    let mut out = serde_json::Map::with_capacity(map.len());
    for (k, v) in map {
        let decoded = match v {
            Value::String(s) => {
                serde_json::from_str::<Value>(s).unwrap_or_else(|_| Value::String(unescape_truncated(s)))
            }
            other => other.clone(),
        };
        out.insert(k.clone(), decoded);
    }
    Value::Object(out)
}

/// Best-effort unescaping for a JSON-encoded string that Antigravity truncated
/// before its closing quote (e.g. `"hello\nworld\n<truncated 123 bytes>`).
fn unescape_truncated(s: &str) -> String {
    let inner = s.strip_prefix('"').unwrap_or(s);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Formats an Antigravity tool call into `(tool label, one-line about, body lines)`.
fn about_tool(tool: &str, args: &Value, names: &Names) -> (String, String, Vec<Line>) {
    let text = |key: &str| args[key].as_str().map(clean).unwrap_or_default();
    let path = |key: &str| one_line(names.within(&text(key)));
    match tool {
        "run_command" => {
            let cmd = text("CommandLine");
            let summary = one_line(&text("toolSummary"));
            ("Run".to_owned(), summary, start(names.run_there(&cmd), MAX_BODY, Line::Plain))
        }
        "read_file" | "view_file" => {
            let file = if args["Path"].is_string() { path("Path") } else { path("AbsolutePath") };
            let range = match (args["StartLine"].as_u64(), args["EndLine"].as_u64()) {
                (Some(s), Some(e)) => format!(":{s}-{e}"),
                (Some(s), None) => format!(":{s}"),
                _ => String::new(),
            };
            ("Read".to_owned(), file + &range, Vec::new())
        }
        "edit_file" => {
            let file = path("Path");
            if let Some(edits) = args["Edits"].as_array().filter(|e| !e.is_empty()) {
                let about = if edits.len() > 1 { format!("{file} ({} edits)", edits.len()) } else { file };
                let per_side = (MAX_BODY / edits.len()).max(2);
                let mut change = Vec::new();
                for edit in edits {
                    let target = edit["Target"].as_str().map(clean).unwrap_or_default();
                    let repl = edit["Replacement"].as_str().map(clean).unwrap_or_default();
                    change.extend(start(&target, per_side, Line::Removed));
                    change.extend(start(&repl, per_side, Line::Added));
                }
                ("Edit".to_owned(), about, change)
            } else {
                let mut change = start(&text("Target"), MAX_BODY, Line::Removed);
                change.extend(start(&text("Replacement"), MAX_BODY, Line::Added));
                ("Edit".to_owned(), file, change)
            }
        }
        "replace_file_content" => {
            let mut change = start(&text("TargetContent"), MAX_BODY, Line::Removed);
            change.extend(start(&text("ReplacementContent"), MAX_BODY, Line::Added));
            ("Edit".to_owned(), path("TargetFile"), change)
        }
        "multi_replace_file_content" => {
            let file = path("TargetFile");
            let chunks = args["ReplacementChunks"].as_array();
            let count = chunks.map_or(0, Vec::len);
            let about = if count > 1 { format!("{file} ({count} edits)") } else { file };
            let mut change = Vec::new();
            if let Some(chunks) = chunks
                && !chunks.is_empty()
            {
                let per_side = (MAX_BODY / chunks.len()).max(2);
                for chunk in chunks {
                    let target = chunk["TargetContent"].as_str().map(clean).unwrap_or_default();
                    let repl = chunk["ReplacementContent"].as_str().map(clean).unwrap_or_default();
                    change.extend(start(&target, per_side, Line::Removed));
                    change.extend(start(&repl, per_side, Line::Added));
                }
            }
            ("Edit".to_owned(), about, change)
        }
        "write_file" | "write_to_file" => {
            let file = if args["Path"].is_string() { path("Path") } else { path("TargetFile") };
            let content = if args["Content"].is_string() { text("Content") } else { text("CodeContent") };
            let lines = counted(content.lines().count(), "line");
            ("Write".to_owned(), format!("{file} ({lines})"), Vec::new())
        }
        "grep_search" => {
            let place = path("SearchPath");
            let within = if place.is_empty() { place } else { format!(" in {place}") };
            ("Grep".to_owned(), one_line(&text("Query")) + &within, Vec::new())
        }
        "find_by_name" => {
            let place = path("SearchDirectory");
            let within = if place.is_empty() { place } else { format!(" in {place}") };
            ("Find".to_owned(), one_line(&text("Pattern")) + &within, Vec::new())
        }
        "list_dir" => ("List".to_owned(), path("DirectoryPath"), Vec::new()),
        "search_web" => {
            let q = one_line(&text("query"));
            let dom = one_line(&text("domain"));
            let about = if dom.is_empty() { q } else { format!("{q} ({dom})") };
            ("Search".to_owned(), about, Vec::new())
        }
        "invoke_subagent" => {
            let role = one_line(&text("Role"));
            let about = if role.is_empty() { one_line(&text("TypeName")) } else { role };
            ("Subagent".to_owned(), about, Vec::new())
        }
        "send_message" => {
            let recipient = one_line(&text("Recipient"));
            let body = start(&text("Message"), MAX_BODY, Line::Plain);
            ("Message".to_owned(), recipient, body)
        }
        "update_steps" => {
            let steps = args["steps"].as_array();
            let active = steps.and_then(|list| {
                list.iter()
                    .find(|s| s["status"] == "in_progress")
                    .and_then(|s| s["title"].as_str())
                    .map(|t| one_line(&clean(t)))
            });
            let about = active.unwrap_or_else(|| counted(steps.map_or(0, Vec::len), "step"));
            ("Plan".to_owned(), about, Vec::new())
        }
        "manage_task" => {
            let action = one_line(&text("Action"));
            let id = one_line(&text("TaskId"));
            let about = if id.is_empty() { action } else { format!("{action} {id}") };
            ("Task".to_owned(), about, Vec::new())
        }
        _ => {
            let keys = [
                "toolSummary",
                "description",
                "Role",
                "url",
                "query",
                "Path",
                "file_path",
                "path",
                "CommandLine",
                "title",
                "Action",
            ];
            let picked = keys.iter().find(|k| args[**k].is_string());
            let about = match picked {
                Some(k) => one_line(names.within(&text(k))),
                None => match args {
                    Value::Object(fields) if fields.is_empty() => String::new(),
                    other => one_line(&clean(&other.to_string())),
                },
            };
            (tool_label(tool), about, Vec::new())
        }
    }
}

fn join_to(label: &str, about: &str) -> String {
    if about.is_empty() { label.to_owned() } else { format!("{label} {about}") }
}

/// Extracts `(sender, content)` from an Antigravity `SYSTEM_MESSAGE` body:
/// `<SYSTEM_MESSAGE>\n[Message] timestamp=... sender=<S> priority=... content=<BODY>\n</SYSTEM_MESSAGE>`.
fn parse_system_message(raw: &str) -> Option<(&str, &str)> {
    const OPEN: &str = "<SYSTEM_MESSAGE>";
    const CLOSE: &str = "</SYSTEM_MESSAGE>";
    let end = raw.rfind(CLOSE).unwrap_or(raw.len());
    let before_close = &raw[..end];
    let inner = before_close
        .match_indices(OPEN)
        .map(|(at, _)| before_close[at + OPEN.len()..].trim())
        .find(|s| s.starts_with("[Message]"))
        .unwrap_or_else(|| before_close.trim());
    let rest = inner.strip_prefix("[Message]")?;
    let sender = rest.split_whitespace().find_map(|tok| tok.strip_prefix("sender=")).unwrap_or_default();
    let (_, body) = rest.split_once(" content=")?;
    Some((sender, body.trim()))
}

fn extract_tag<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].rfind(&close)?;
    Some(text[start..start + end].trim())
}

/// Strips leading `Created At: ...` and `Completed At: ...` lines Antigravity
/// writes at the top of every `GENERIC` step.
fn strip_step_timestamps(content: &str) -> &str {
    let mut rest = content;
    loop {
        let trimmed = rest.trim_start_matches(['\r', '\n']);
        if trimmed.starts_with("Created At:") || trimmed.starts_with("Completed At:") {
            match trimmed.find('\n') {
                Some(nl) => rest = &trimmed[nl + 1..],
                None => return "",
            }
        } else {
            return trimmed;
        }
    }
}

/// Strips the `Showing lines a-b of c` / `Partial read (...)` header from a
/// `read_file` response so line counts reflect the file lines shown.
fn strip_read_header(body: &str) -> &str {
    if (body.starts_with("Showing lines ") || body.starts_with("Partial read ("))
        && let Some(nl) = body.find('\n')
    {
        return &body[nl + 1..];
    }
    body
}

/// Strips Antigravity's truncation notice and `Command exited with code 0.\n\nCommand output:\n`
/// boilerplate on successful commands while keeping exit codes on failures.
fn strip_command_header(body: &str, exit_code: Option<i64>) -> &str {
    let body = if body.starts_with("The tool's output was truncated ")
        && let Some((_, rest)) = body.split_once("Here is a preview with the middle of the output truncated:\n")
    {
        rest
    } else {
        body
    };
    if exit_code == Some(0)
        && let Some(after) = body.strip_prefix("Command exited with code 0.")
    {
        let after = after.trim_start_matches(['\r', '\n']);
        return after.strip_prefix("Command output:").map(|s| s.trim_start_matches(['\r', '\n'])).unwrap_or(after);
    }
    body
}

fn extract_task_id(body: &str) -> Option<String> {
    const PREFIX: &str = "Tool is running as a background task with task id: ";
    let line = body.lines().find(|l| l.starts_with(PREFIX))?;
    let id = line[PREFIX.len()..].trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// Formats a background task completion `SYSTEM_MESSAGE` body into answer lines
/// and whether it failed.
fn parse_task_completion(body: &str) -> (Vec<Line>, bool) {
    let mut rest = body;
    if rest.starts_with("Task id ")
        && let Some(nl) = rest.find('\n')
    {
        rest = &rest[nl + 1..];
    }
    if rest.starts_with("Duration:")
        && let Some(nl) = rest.find('\n')
    {
        rest = &rest[nl + 1..];
    }
    // Trim trailing `Log: file:///...` line.
    let rest = match rest.rfind("\nLog: ") {
        Some(at) => &rest[..at],
        None => rest,
    };
    let rest = rest.trim();
    let exit_code = rest
        .strip_prefix("Command exited with code ")
        .and_then(|s| s.split(['.', '\n', '\r']).next())
        .and_then(|n| n.trim().parse::<i64>().ok());
    let failed = exit_code.is_some_and(|c| c != 0);
    let shown = strip_command_header(rest, exit_code);
    (excerpt(&clean(shown)), failed)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn names() -> Names {
        Names::new(Path::new(if cfg!(windows) { r"D:\work\app-fix" } else { "/work/app-fix" }))
    }

    fn there(rest: &str) -> String {
        if cfg!(windows) {
            format!(r"D:\work\app-fix\{}", rest.replace('/', r"\"))
        } else {
            format!("/work/app-fix/{rest}")
        }
    }

    const PARENT: &str = "6f641129-ea90-4277-82e1-8061aa6db358";
    const TS: &str = "2026-12-21T21:01:40Z";

    fn step(index: i64, kind: &str, extra: Value) -> String {
        let mut obj = json!({
            "step_index": index,
            "source": if kind == "SYSTEM_MESSAGE" { "SYSTEM" } else { "MODEL" },
            "type": kind,
            "status": "DONE",
            "created_at": TS,
        });
        if let Value::Object(map) = extra {
            for (k, v) in map {
                obj[k] = v;
            }
        }
        obj.to_string()
    }

    fn plain(lines: &[&str]) -> Vec<Line> {
        lines.iter().map(|l| Line::Plain((*l).to_owned())).collect()
    }

    #[test]
    fn antigravity_full_transcript_reads_as_what_was_done() {
        let lines = vec![
            step(
                0,
                "SYSTEM_MESSAGE",
                json!({
                    "content": format!(
                        "The following is a <SYSTEM_MESSAGE>...\n\n<SYSTEM_MESSAGE>\n\
                         [Message] timestamp={TS} sender={PARENT} priority=MESSAGE_PRIORITY_HIGH content=Fix the login\nand its tests\n\
                         </SYSTEM_MESSAGE>"
                    )
                }),
            ),
            step(
                1,
                "PLANNER_RESPONSE",
                json!({
                    "thinking": "Hidden reasoning",
                    "content": "Looking at it.",
                    "tool_calls": [
                        {"name": "read_file", "args": {"Path": there("src/login.rs"), "StartLine": 20, "EndLine": 40}},
                        {"name": "edit_file", "args": {"Path": there("src/login.rs"), "Target": "a", "Replacement": "b\nc"}},
                        {"name": "run_command", "args": {"CommandLine": format!("cd {} && cargo test", there("")), "toolSummary": "Run the tests"}},
                        {"name": "write_file", "args": {"Path": there("src/new.rs"), "Content": "one\ntwo\n"}},
                    ]
                }),
            ),
            step(
                2,
                "GENERIC",
                json!({"content": "Created At: 2026-12-21T16:01:40-05:00\nCompleted At: 2026-12-21T16:01:41-05:00\nShowing lines 20-21 of 40\n20: fn a() {}\n21: fn b() {}\n"}),
            ),
            step(
                3,
                "GENERIC",
                json!({"content": "Created At: ...\nCompleted At: ...\nMade 1 replacement in src/login.rs."}),
            ),
            step(
                4,
                "GENERIC",
                json!({"exit_code": 1, "content": "Created At: ...\nCompleted At: ...\nCommand exited with code 1.\n\nCommand output:\n\u{1b}[31mfailed\u{1b}[0m"}),
            ),
            step(5, "GENERIC", json!({"content": "Created At: ...\nCompleted At: ...\nCreated file."})),
            step(
                6,
                "PLANNER_RESPONSE",
                json!({
                    "tool_calls": [
                        {"name": "send_message", "args": {"Recipient": PARENT, "Message": "Done."}}
                    ]
                }),
            ),
            step(
                7,
                "GENERIC",
                json!({"content": format!("Created At: ...\nCompleted At: ...\nMessage sent to \"{PARENT}\".")}),
            ),
        ];

        let mut reader = AgyReader::new(PARENT.into(), false);
        let mut out = Vec::new();
        for l in &lines {
            reader.read(l, &names(), &mut out);
        }
        let items: Vec<Item> = out.into_iter().map(|e| e.item).collect();
        let file = if cfg!(windows) { r"src\login.rs" } else { "src/login.rs" };
        let new_file = if cfg!(windows) { r"src\new.rs" } else { "src/new.rs" };
        assert_eq!(
            items,
            [
                Item::Told(plain(&["Fix the login", "and its tests"])),
                Item::Said("Looking at it.".into()),
                Item::Called { call: "1:0".into(), tool: "Read".into(), about: format!("{file}:20-40"), body: vec![] },
                Item::Called {
                    call: "1:1".into(),
                    tool: "Edit".into(),
                    about: file.into(),
                    body: vec![Line::Removed("a".into()), Line::Added("b".into()), Line::Added("c".into())],
                },
                Item::Called {
                    call: "1:2".into(),
                    tool: "Run".into(),
                    about: "Run the tests".into(),
                    body: plain(&["cargo test"]),
                },
                Item::Called {
                    call: "1:3".into(),
                    tool: "Write".into(),
                    about: format!("{new_file} (2 lines)"),
                    body: vec![],
                },
                Item::Answered {
                    call: "1:0".into(),
                    to: format!("Read {file}:20-40"),
                    lines: plain(&["2 lines"]),
                    failed: false,
                },
                Item::Answered {
                    call: "1:2".into(),
                    to: "Run Run the tests".into(),
                    lines: plain(&["Command exited with code 1.", "Command output:", "failed"]),
                    failed: true,
                },
                Item::Report("Done.".into()),
            ]
        );
    }

    #[test]
    fn compact_transcript_decodes_double_encoded_and_truncated_args() {
        let line = step(
            1,
            "PLANNER_RESPONSE",
            json!({
                "tool_calls": [
                    {"name": "read_file", "args": {"Path": json!(there("src/lib.rs")).to_string(), "StartLine": "5"}},
                    {"name": "send_message", "args": {"Recipient": json!(PARENT).to_string(), "Message": "\"Hello\\nworld\n<truncated 100 bytes>"}},
                ],
                "truncated_fields": ["tool_calls"]
            }),
        );
        let names = names();
        assert!(was_there(&line, &names, None, true));
        let mut reader = AgyReader::new(PARENT.into(), true);
        let mut out = Vec::new();
        reader.read(&line, &names, &mut out);
        let items: Vec<Item> = out.into_iter().map(|e| e.item).collect();
        let file = if cfg!(windows) { r"src\lib.rs" } else { "src/lib.rs" };
        assert_eq!(
            items,
            [
                Item::Called { call: "1:0".into(), tool: "Read".into(), about: format!("{file}:5"), body: vec![] },
                Item::Report("Hello\nworld\n<truncated 100 bytes>".into()),
            ]
        );
    }

    #[test]
    fn background_task_completion_attaches_to_its_command() {
        let mut reader = AgyReader::new(PARENT.into(), false);
        let mut out = Vec::new();
        let lines = [
            step(
                10,
                "PLANNER_RESPONSE",
                json!({"tool_calls": [{"name": "run_command", "args": {"CommandLine": "cargo test", "toolSummary": "Tests"}}]}),
            ),
            step(
                11,
                "GENERIC",
                json!({
                    "status": "RUNNING",
                    "content": "Created At: ...\nTool is running as a background task with task id: sub/task-11\nLog output:\ncompiling"
                }),
            ),
            step(
                12,
                "SYSTEM_MESSAGE",
                json!({
                    "content": "<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-21T21:02:00Z sender=sub/task-11 priority=MESSAGE_PRIORITY_HIGH content=Task id \"sub/task-11\" finished with result:\nDuration: 5s\nCommand exited with code 0.\n\nCommand output:\ntest result: ok\n\nLog: file:///tmp/task-11.log\n</SYSTEM_MESSAGE>"
                }),
            ),
        ];
        for l in &lines {
            reader.read(l, &names(), &mut out);
        }
        let items: Vec<Item> = out.into_iter().map(|e| e.item).collect();
        assert_eq!(
            items,
            [
                Item::Called {
                    call: "10:0".into(),
                    tool: "Run".into(),
                    about: "Tests".into(),
                    body: plain(&["cargo test"]),
                },
                Item::Answered {
                    call: "10:0".into(),
                    to: "Run Tests".into(),
                    lines: plain(&["running in background"]),
                    failed: false,
                },
                Item::Answered {
                    call: "10:0".into(),
                    to: "Run Tests".into(),
                    lines: plain(&["test result: ok"]),
                    failed: false,
                },
            ]
        );
    }

    #[test]
    fn multi_edit_and_errors_render_cleanly() {
        let mut reader = AgyReader::new(PARENT.into(), false);
        let mut out = Vec::new();
        let lines = [
            step(
                1,
                "PLANNER_RESPONSE",
                json!({
                    "tool_calls": [
                        {
                            "name": "edit_file",
                            "args": {
                                "Path": there("src/a.rs"),
                                "Edits": [
                                    {"Target": "old1", "Replacement": "new1"},
                                    {"Target": "old2", "Replacement": "new2"},
                                ]
                            }
                        },
                        {"name": "read_file", "args": {"Path": there("missing.rs")}},
                    ]
                }),
            ),
            step(2, "GENERIC", json!({"content": "Created At: ...\nApplied 2 edits."})),
            step(
                3,
                "GENERIC",
                json!({"status": "ERROR", "error": "file does not exist", "content": "Created At: ...\nEncountered error"}),
            ),
        ];
        for l in &lines {
            reader.read(l, &names(), &mut out);
        }
        let items: Vec<Item> = out.into_iter().map(|e| e.item).collect();
        let a_rs = if cfg!(windows) { r"src\a.rs" } else { "src/a.rs" };
        assert_eq!(
            items,
            [
                Item::Called {
                    call: "1:0".into(),
                    tool: "Edit".into(),
                    about: format!("{a_rs} (2 edits)"),
                    body: vec![
                        Line::Removed("old1".into()),
                        Line::Added("new1".into()),
                        Line::Removed("old2".into()),
                        Line::Added("new2".into()),
                    ],
                },
                Item::Called { call: "1:1".into(), tool: "Read".into(), about: "missing.rs".into(), body: vec![] },
                Item::Answered {
                    call: "1:1".into(),
                    to: "Read missing.rs".into(),
                    lines: plain(&["file does not exist"]),
                    failed: true,
                },
            ]
        );
    }

    #[test]
    fn was_there_ignores_prompts_and_written_content() {
        let names = names();
        let cwd = Some(Path::new(if cfg!(windows) { r"D:\work\app" } else { "/work/app" }));
        let prompt = step(
            0,
            "SYSTEM_MESSAGE",
            json!({"content": format!("<SYSTEM_MESSAGE>\n[Message] sender={PARENT} content=Keep out of {}\n</SYSTEM_MESSAGE>", there(""))}),
        );
        assert!(!was_there(&prompt, &names, cwd, false));
        let write_elsewhere = step(
            1,
            "PLANNER_RESPONSE",
            json!({"tool_calls": [{"name": "write_file", "args": {"Path": "notes.md", "Content": there("src")}}]}),
        );
        assert!(!was_there(&write_elsewhere, &names, cwd, false));
        let read_there = step(
            2,
            "PLANNER_RESPONSE",
            json!({"tool_calls": [{"name": "read_file", "args": {"Path": there("src/a.rs")}}]}),
        );
        assert!(was_there(&read_there, &names, cwd, false));
        let rel_cmd = step(
            3,
            "PLANNER_RESPONSE",
            json!({"tool_calls": [{"name": "run_command", "args": {"CommandLine": "cd ../app-fix; cargo test"}}]}),
        );
        assert!(was_there(&rel_cmd, &names, cwd, false));
    }

    #[test]
    fn roles_extracts_role_from_parent_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let logs = home.join("brain").join(PARENT).join(".system_generated").join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let sub_id = "07e2cfb5-c9ce-447b-af7a-35e12a42c6b0";
        let call = step(
            82,
            "PLANNER_RESPONSE",
            json!({"tool_calls": [{"name": "invoke_subagent", "args": {"TypeName": "research", "Role": "Codebase Researcher", "Prompt": "Look"}}]}),
        );
        let result = step(
            83,
            "GENERIC",
            json!({"content": format!("Created At: ...\nCreated the following subagent:\n{{\n  \"conversationId\": \"{sub_id}\"\n}}")}),
        );
        std::fs::write(logs.join("transcript_full.jsonl"), format!("{call}\n{result}\n")).unwrap();
        let mut roles = Roles::default();
        roles.scan_parent(home, PARENT);
        assert_eq!(roles.get(sub_id), Some("Codebase Researcher"));
        assert_eq!(pick_name(roles.get(sub_id), "", "research"), "Codebase Researcher");
        assert_eq!(pick_name(None, "Fix auth", "self"), "Fix auth");
        assert_eq!(pick_name(None, "", "research"), "research");
        assert_eq!(pick_name(None, "", ""), "Sub-agent");
    }

    #[test]
    fn truncated_command_output_banner_is_stripped() {
        let mut reader = AgyReader::new(PARENT.into(), false);
        let mut out = Vec::new();
        let lines = [
            step(
                1,
                "PLANNER_RESPONSE",
                json!({"tool_calls": [{"name": "run_command", "args": {"CommandLine": "rg foo", "toolSummary": "Search"}}]}),
            ),
            step(
                2,
                "GENERIC",
                json!({
                    "exit_code": 0,
                    "content": "Created At: 2026-12-21T16:01:47-05:00\nCompleted At: 2026-12-21T16:01:51-05:00\n\
                                The tool's output was truncated due to being too long. You can find the full output at file:///x.\n\n\
                                Here is a preview with the middle of the output truncated:\n\
                                Command exited with code 0.\n\nCommand output:\nmatch-1\nmatch-2\n"
                }),
            ),
        ];
        for l in &lines {
            reader.read(l, &names(), &mut out);
        }
        assert_eq!(
            out.last().map(|e| &e.item),
            Some(&Item::Answered {
                call: "1:0".into(),
                to: "Run Search".into(),
                lines: plain(&["match-1", "match-2"]),
                failed: false,
            })
        );
    }
}
