//! Coding agents acting on the app through its MCP server (see
//! `termroost_core::mcp`), while it is turned on in Settings: they list
//! the sessions, close one, or remove a git worktree with its sessions, as
//! the Worktrees dialog does.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use iced::Task;
use serde_json::{Value, json};
use termroost_core::detect;
use termroost_core::git::{self, Branch, BranchStanding, Head, Repo};
use termroost_core::mcp::{BranchChoice, Call, Listener, Tool, ToolResult};
use termroost_core::{AppState, Command, Tab, TabId};

use crate::app::{App, Dialog, Message};
use crate::branches::unmerged_label;
use crate::sidebar::display_dir;
use crate::worktree_remove::{RemovalPlan, program_list};

/// The MCP server while it is on.
pub(crate) struct McpServer {
    _listener: Listener,
    calls: async_channel::Receiver<Call>,
    /// Tells this run of the server from earlier ones, whose calls ended.
    run: u64,
}

/// Hashable wrapper for where an [`McpServer`]'s calls arrive.
pub(crate) struct Calls(pub async_channel::Receiver<Call>, u64);

impl Hash for Calls {
    fn hash<H: Hasher>(&self, state: &mut H) {
        "terminalrooster-mcp".hash(state);
        self.1.hash(state);
    }
}

impl McpServer {
    pub fn calls(&self) -> Calls {
        Calls(self.calls.clone(), self.run)
    }
}

#[derive(Clone, Debug)]
pub enum McpMsg {
    /// Settings: the MCP server is on.
    Enable(bool),
    /// An agent calls a tool.
    Call(Call),
    /// A worktree an agent asked to remove, as looked over on a thread.
    Checked(Call, PathBuf, Result<Box<Checked>, String>),
}

/// A worktree an agent may remove, and what goes with it.
#[derive(Clone, Debug)]
pub struct Checked {
    repo: Repo,
    head: Option<Head>,
    discard: bool,
    /// The branch to delete with it, at the commit it was looked up at.
    branch: Option<(Branch, String)>,
    /// Why its branch stays, when it does.
    kept: Option<String>,
}

/// An agent's request to remove a worktree, while git is at it.
#[derive(Clone, Debug)]
pub(crate) struct McpRemoval {
    call: Call,
    /// The sessions that were closed.
    closed: Vec<String>,
    /// Why its branch stays, when it does.
    kept: Option<String>,
}

impl App {
    /// Starts the MCP server if it is turned on, or says why it can't.
    pub(crate) fn start_mcp(&mut self) {
        self.mcp = None;
        self.mcp_error = None;
        if !self.prefs.mcp_server {
            return;
        }
        self.mcp_exe = server_exe(self.core.data_dir());
        match Listener::start(self.core.data_dir()) {
            Ok((listener, calls)) => {
                self.mcp_runs += 1;
                self.mcp = Some(McpServer { _listener: listener, calls, run: self.mcp_runs });
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not start the MCP server");
                self.mcp_error = Some(format!("Could not start: {e}"));
            }
        }
    }

    pub(crate) fn update_mcp(&mut self, m: McpMsg) -> Task<Message> {
        match m {
            McpMsg::Enable(on) => {
                self.prefs.mcp_server = on;
                self.mark_prefs();
                self.start_mcp();
            }
            McpMsg::Call(call) => match call.tool.clone() {
                Tool::ListSessions => call.answer(self.list_sessions(&call.ancestors)),
                Tool::CloseSession { session } => return self.agent_closes(&call, session),
                Tool::RemoveWorktree { path, discard_changes, branch } => {
                    return self.check_worktree(call, path, discard_changes, branch);
                }
            },
            McpMsg::Checked(call, path, checked) => return self.agent_removes(call, path, checked),
        }
        Task::none()
    }

    /// The session whose terminal the agent runs in, if it is one of ours.
    fn caller(&self, ancestors: &[u32]) -> Option<TabId> {
        let s = self.core.state();
        let shells: Vec<(u32, TabId)> =
            s.panes.values().filter_map(|p| Some((self.core.terminal(p.id)?.shell_pid()?, p.tab))).collect();
        ancestors.iter().find_map(|pid| shells.iter().find(|(shell, _)| shell == pid).map(|(_, tab)| *tab))
    }

    fn list_sessions(&self, ancestors: &[u32]) -> ToolResult {
        let s = self.core.state();
        let yours = self.caller(ancestors);
        let sessions: Vec<Value> = s
            .tabs
            .iter()
            .map(|t| {
                let folder = s.tab_working_dir(t);
                let mut panes: Vec<_> = s.panes.values().filter(|p| p.tab == t.id).collect();
                panes.sort_by_key(|p| p.id);
                let agents: Vec<&str> = panes.iter().filter_map(|p| Some(p.agent.as_ref()?.kind.label())).collect();
                let mut session = json!({
                    "id": t.id.0,
                    "title": t.title,
                    "project": s.project(t.project).map(|p| p.name.as_str()),
                    "folder": folder,
                });
                if !agents.is_empty() {
                    session["agents"] = json!(agents);
                }
                if self.gone.contains(&folder) {
                    session["folder_deleted"] = json!(true);
                }
                if yours == Some(t.id) {
                    session["yours"] = json!(true);
                }
                session
            })
            .collect();
        ToolResult::ok(serde_json::to_string_pretty(&json!({ "sessions": sessions })).expect("serializes"))
    }

    fn agent_closes(&mut self, call: &Call, tab: TabId) -> Task<Message> {
        let s = self.core.state();
        let Some(name) = s.tab(tab).map(|t| session_name(s, t)) else {
            call.answer(ToolResult::error(format!("There is no session {tab}. list_sessions gives their ids.")));
            return Task::none();
        };
        if self.dispatch(Command::DeleteTab(tab)).is_none() {
            let why = self.error.clone().unwrap_or_default();
            call.answer(ToolResult::error(format!("Could not close the session {name}: {why}")));
            return Task::none();
        }
        tracing::info!(%tab, "an agent closed a session");
        self.grids.remove(&tab);
        self.activity.remove(&tab);
        self.drop_session_files(tab);
        self.drop_orphaned_dialog();
        self.notice = Some(format!("An agent closed the session {name}."));
        // The agent's own session included: it may be gone before this arrives.
        call.answer(ToolResult::ok(format!("Closed the session {name}.")));
        self.after_select()
    }

    /// Looks the worktree over on a thread, as the Remove dialog does
    /// before it lets it go.
    fn check_worktree(&mut self, call: Call, path: PathBuf, discard: bool, branch: BranchChoice) -> Task<Message> {
        if self.removal(&path).is_some_and(|r| r.failed.is_none()) {
            call.answer(ToolResult::error(format!("git is removing {} already.", path.display())));
            return Task::none();
        }
        let shells = self.core.shell_pids();
        let (tx, rx) = async_channel::bounded(1);
        let dir = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send_blocking(check(&dir, discard, branch, &shells));
        });
        Task::perform(async move { rx.recv().await.unwrap_or_else(|e| Err(e.to_string())) }, move |checked| {
            Message::Mcp(McpMsg::Checked(call.clone(), path.clone(), checked))
        })
    }

    /// Removes the worktree an agent asked to remove, once it passed.
    fn agent_removes(&mut self, call: Call, path: PathBuf, checked: Result<Box<Checked>, String>) -> Task<Message> {
        let checked = match checked {
            Ok(c) => *c,
            Err(why) => {
                call.answer(ToolResult::error(why));
                return Task::none();
            }
        };
        // Started meanwhile.
        if self.removal(&path).is_some_and(|r| r.failed.is_none()) {
            call.answer(ToolResult::error(format!("git is removing {} already.", path.display())));
            return Task::none();
        }
        // Someone was asked whether to remove it: that's answered now.
        if self.remove_form().is_some_and(|f| git::same_path(&f.path, &path)) {
            self.cancel_remove();
        }
        let s = self.core.state();
        let closed: Vec<String> = s
            .tabs
            .iter()
            .filter(|t| git::is_within(&s.tab_working_dir(t), &path))
            .map(|t| session_name(s, t))
            .collect();
        tracing::info!(path = %path.display(), sessions = closed.len(), "an agent removes a worktree");
        let name = path.file_name().map_or_else(|| display_dir(&path), |n| n.to_string_lossy().into_owned());
        self.notice = Some(match closed.as_slice() {
            [] => format!("An agent is removing the worktree {name}."),
            [one] => format!("An agent is removing the worktree {name}, and closed its session {one}."),
            many => format!("An agent is removing the worktree {name}, and closed its sessions {}.", many.join(", ")),
        });
        let plan = RemovalPlan {
            repo: checked.repo,
            path,
            head: checked.head,
            end: Vec::new(),
            force: checked.discard,
            leftover: false,
            branch: checked.branch,
        };
        let removed = self.start_removal(plan, Some(McpRemoval { call, closed, kept: checked.kept }));
        self.drop_orphaned_dialog();
        Task::batch([removed, self.after_select()])
    }

    /// Closes a dialog about a session that is gone.
    fn drop_orphaned_dialog(&mut self) {
        let s = self.core.state();
        let gone = |tab: TabId| s.tab(tab).is_none();
        let orphaned = match &self.dialog {
            Some(Dialog::ConfirmDeleteTab(tab)) => gone(*tab),
            Some(Dialog::Pane { pane, .. } | Dialog::InstallAgent { pane, .. } | Dialog::DictationModel { pane }) => {
                s.pane(*pane).is_none()
            }
            Some(Dialog::Worktree(f)) => gone(f.tab),
            Some(Dialog::RemoveWorktree(f)) => gone(f.back.tab),
            Some(Dialog::Branches(f)) => gone(f.tab),
            _ => false,
        };
        if orphaned {
            self.dialog = None;
        }
    }
}

impl McpRemoval {
    /// Tells the agent how removing the worktree at `path` went.
    pub(crate) fn answer(
        self,
        path: &Path,
        result: &Result<(), String>,
        leftover: bool,
        branch: Option<&(String, Result<(), String>)>,
    ) {
        let mut lines = vec![match result {
            Ok(()) => format!("Removed the worktree {}.", path.display()),
            Err(e) if leftover => {
                format!("git no longer has the worktree {}, but part of its folder is left: {e}", path.display())
            }
            Err(e) => format!("git did not remove the worktree {}: {e}", path.display()),
        }];
        match self.closed.as_slice() {
            [] => {}
            [one] => lines.push(format!("Closed its session {one}.")),
            many => lines.push(format!("Closed its sessions {}.", many.join(", "))),
        }
        match branch {
            Some((name, Ok(()))) => lines.push(format!("Deleted the branch {name}.")),
            Some((name, Err(e))) => lines.push(format!("Did not delete the branch {name}: {e}")),
            // Only said when the worktree went.
            None if result.is_ok() => lines.extend(self.kept),
            None => {}
        }
        let text = lines.join(" ");
        self.call.answer(if result.is_ok() { ToolResult::ok(text) } else { ToolResult::error(text) });
    }
}

/// The program agents start as their MCP server, with the argument `mcp`.
///
/// On Windows it is a copy of this executable in the data folder: an agent
/// keeps its MCP server running as long as the agent runs, and a running
/// executable can't be replaced, so running the original would block
/// updating or rebuilding it. The copy is refreshed once this executable
/// changed; one that agents still run is renamed out of the way (Windows
/// allows that) and deleted on a later refresh.
fn server_exe(data_dir: &Path) -> Option<PathBuf> {
    let exe = std::env::current_exe().map_err(|e| tracing::warn!(error = %e, "can't find this executable")).ok()?;
    #[cfg(windows)]
    let exe = refresh_copy(&exe, &data_dir.join("mcp")).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "can't copy this executable for agents; they run the original");
        exe
    });
    #[cfg(not(windows))]
    let _ = data_dir;
    Some(exe)
}

/// Keeps `dir/terminalrooster-mcp.exe` a copy of `exe` (see [`server_exe`]).
#[cfg(windows)]
fn refresh_copy(exe: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    use std::time::UNIX_EPOCH;

    let meta = std::fs::metadata(exe)?;
    let modified = meta.modified()?.duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let stamp = format!("{} {modified}\n", meta.len());
    let target = dir.join("terminalrooster-mcp.exe");
    let stamp_file = dir.join("terminalrooster-mcp.stamp");
    if target.is_file() && std::fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
        return Ok(target);
    }
    std::fs::create_dir_all(dir)?;
    if target.exists() {
        let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        std::fs::rename(&target, dir.join(format!("terminalrooster-mcp.{now}.old")))?;
    }
    let tmp = dir.join(format!("terminalrooster-mcp.{}.tmp", std::process::id()));
    std::fs::copy(exe, &tmp)?;
    std::fs::rename(&tmp, &target)?;
    std::fs::write(&stamp_file, stamp)?;
    tracing::info!(copy = %target.display(), "copied this executable for agents' MCP servers");
    for entry in std::fs::read_dir(dir)?.flatten() {
        // One an agent still runs can't be deleted; it goes next time.
        if entry.path().extension().is_some_and(|e| e == "old") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(target)
}

/// "agents (TermRoost)".
fn session_name(s: &AppState, t: &Tab) -> String {
    match s.project(t.project) {
        Some(p) => format!("{} ({})", t.title, p.name),
        None => t.title.clone(),
    }
}

/// Whether the worktree at `path` may go, as the Remove dialog would let it,
/// and what goes with it. `shells`: the terminals' shells, whose programs
/// stop with their sessions. Blocks on git.
fn check(path: &Path, discard: bool, choice: BranchChoice, shells: &[u32]) -> Result<Box<Checked>, String> {
    let shown = path.display();
    if !path.is_dir() {
        return Err(format!("There is no folder {shown}."));
    }
    let repo = Repo::discover(path).ok_or_else(|| format!("{shown} is not in a git repository."))?;
    if !git::same_path(&repo.worktree, path) {
        return Err(format!("{shown} is inside the worktree {}. Give its top folder.", repo.worktree.display()));
    }
    if !repo.is_linked() {
        return Err(format!("{shown} is the repository's main working tree, which isn't removed."));
    }
    match Repo::changes(path) {
        Ok(n) if n > 0 && !discard => {
            let s = if n == 1 { "" } else { "s" };
            return Err(format!(
                "It has {n} uncommitted change{s}: edited files, or new files git does not ignore. Commit them, or \
                 call again with discard_changes to delete them."
            ));
        }
        // When git can't count them, it checks again as it removes.
        _ => {}
    }
    let others = detect::processes_in(path, shells);
    if !others.is_empty() {
        return Err(format!(
            "Programs outside Terminal Rooster's terminals work in it, and it can't be deleted while they run: {}. \
             Stop them first.",
            program_list(others.iter().map(|p| p.name.as_str()))
        ));
    }
    let head = repo.head();
    let (branch, kept) = match &head {
        Some(Head::Branch(name)) => branch_fate(name, repo.branch_standing(name), choice),
        _ => (None, None),
    };
    Ok(Box::new(Checked { repo, head, discard, branch, kept }))
}

/// Whether the worktree's branch `name` goes too (at the commit it was
/// looked up at), or why it stays.
fn branch_fate(
    name: &str,
    standing: Result<BranchStanding, String>,
    choice: BranchChoice,
) -> (Option<(Branch, String)>, Option<String>) {
    let s = match standing {
        Ok(s) => s,
        Err(e) => return (None, Some(format!("Kept the branch {name}: could not check it: {e}"))),
    };
    let keep = |why: String| (None, Some(format!("Kept the branch {name}{why}.")));
    if s.kept {
        return keep(": it is marked main or Keep in Terminal Rooster".to_owned());
    }
    match (choice, s.unmerged) {
        (BranchChoice::Keep, _) => keep(String::new()),
        (BranchChoice::Delete, _) | (BranchChoice::DeleteIfMerged, Some(0)) => {
            (Some((Branch { remote: None, name: name.to_owned() }, s.commit)), None)
        }
        (BranchChoice::DeleteIfMerged, Some(n)) => keep(format!(": it has {}", unmerged_label(n, &s.mains))),
        (BranchChoice::DeleteIfMerged, None) => {
            keep(": there is no main branch to tell whether it is merged".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing(kept: bool, unmerged: Option<usize>) -> Result<BranchStanding, String> {
        Ok(BranchStanding { commit: "abc".into(), kept, unmerged, mains: vec!["master".into()] })
    }

    #[test]
    fn branches_go_as_asked() {
        let gone = (Some((Branch { remote: None, name: "feature".into() }, "abc".to_owned())), None);
        let fate = |s, c| branch_fate("feature", s, c);
        assert_eq!(fate(standing(false, Some(0)), BranchChoice::DeleteIfMerged), gone);
        assert_eq!(fate(standing(false, Some(2)), BranchChoice::Delete), gone);
        assert_eq!(fate(standing(false, None), BranchChoice::Delete), gone);
        assert_eq!(
            fate(standing(false, Some(2)), BranchChoice::DeleteIfMerged),
            (None, Some("Kept the branch feature: it has 2 commits not in master.".into()))
        );
        assert_eq!(
            fate(standing(false, None), BranchChoice::DeleteIfMerged),
            (None, Some("Kept the branch feature: there is no main branch to tell whether it is merged.".into()))
        );
        assert_eq!(fate(standing(false, Some(0)), BranchChoice::Keep), (None, Some("Kept the branch feature.".into())));
        assert_eq!(
            fate(standing(true, Some(0)), BranchChoice::Delete),
            (None, Some("Kept the branch feature: it is marked main or Keep in Terminal Rooster.".into()))
        );
        assert_eq!(
            fate(Err("broken marks".into()), BranchChoice::Delete),
            (None, Some("Kept the branch feature: could not check it: broken marks".into()))
        );
    }

    #[cfg(windows)]
    #[test]
    fn agents_run_a_copy_that_follows_rebuilds() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("terminalrooster.exe");
        let copies = dir.path().join("mcp");
        std::fs::write(&exe, "build 1").unwrap();
        let copy = refresh_copy(&exe, &copies).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "build 1");
        // The same build: left as it is.
        std::fs::write(&copy, "as it is").unwrap();
        assert_eq!(refresh_copy(&exe, &copies).unwrap(), copy);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "as it is");
        // Rebuilt: copied again, and the old copy, which nothing runs, is gone.
        std::fs::write(&exe, "build 2!").unwrap();
        assert_eq!(refresh_copy(&exe, &copies).unwrap(), copy);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "build 2!");
        let mut names: Vec<String> = std::fs::read_dir(&copies)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["terminalrooster-mcp.exe", "terminalrooster-mcp.stamp"]);
    }

    #[test]
    fn only_linked_worktrees_go() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nothing-here");
        let refused = |p: &Path| check(p, false, BranchChoice::Keep, &[]).unwrap_err();
        assert!(refused(&missing).starts_with("There is no folder"));
        assert!(refused(dir.path()).ends_with("is not in a git repository."), "{}", refused(dir.path()));
    }

    /// What the agent hears once git is done.
    fn heard(
        closed: &[&str],
        kept: Option<&str>,
        result: Result<(), String>,
        branch: Option<(&str, Result<(), String>)>,
    ) -> ToolResult {
        let path = PathBuf::from("app-feature");
        let (call, answered) = Call::new(Tool::ListSessions, Vec::new());
        let asked =
            McpRemoval { call, closed: closed.iter().map(|s| s.to_string()).collect(), kept: kept.map(Into::into) };
        let branch = branch.map(|(name, r)| (name.to_owned(), r));
        asked.answer(&path, &result, false, branch.as_ref());
        answered.try_recv().unwrap()
    }

    #[test]
    fn answers() {
        assert_eq!(
            heard(&["agents (app)"], None, Ok(()), Some(("feature", Ok(())))),
            ToolResult::ok(
                "Removed the worktree app-feature. Closed its session agents (app). Deleted the branch feature."
            )
        );
        assert_eq!(
            heard(&["a (app)", "b (app)"], Some("Kept the branch feature."), Ok(()), None),
            ToolResult::ok(
                "Removed the worktree app-feature. Closed its sessions a (app), b (app). Kept the branch feature."
            )
        );
        assert_eq!(
            heard(&[], Some("Kept the branch feature."), Err("Permission denied".into()), None),
            ToolResult::error("git did not remove the worktree app-feature: Permission denied")
        );
    }
}
