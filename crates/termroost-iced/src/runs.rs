//! Running commands: the right panel's Run tab lists the commands a
//! project keeps and the configurations of the session folder's
//! `.vscode/launch.json`; each runs in a session of its own (see
//! `termroost_core::run`), which looks like one in the sessions list and in
//! its terminal's bar.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::{Column, column, container, row, space, text};
use iced::{Alignment, Element, Length, Task};
use termroost_core::run::{self, Runnable, Source};
use termroost_core::{Command, Outcome, PaneId, ProjectId, ReloadState, RunCommandId, RunSpec, TabId};

use crate::app::{App, DIALOG_FIRST_INPUT, Dialog, Message};
use crate::context_menu::context_menu;
use crate::dialogs::DialogParts;
use crate::icons::{Icon, icon};
use crate::sidebar::{menu, muted_text};
use crate::theme::{self, TEXT, Tone};
use crate::ui::{self, ICON_BUTTON_WIDTH, icon_button};

/// What the Run tab has read.
#[derive(Default)]
pub struct Runs {
    /// Each folder's launch.json, as last read: `None` when it has none.
    launch: HashMap<PathBuf, Option<Result<Vec<Runnable>, String>>>,
    /// The own command whose menu is open.
    pub menu: Option<RunCommandId>,
    /// The project and folder the Run tab showed last; `None` while hidden.
    place: Option<(ProjectId, PathBuf)>,
}

#[derive(Clone, Debug)]
pub enum RunsMsg {
    /// Read the folder's launch.json again.
    Refresh,
    /// Run the command with this key (see [`RunSpec::key`]).
    Run(String),
    Stop(PaneId),
    /// Open the menu of an own command (`None`: close it).
    Menu(Option<RunCommandId>),
    Add,
    Edit(RunCommandId),
    Delete(RunCommandId),
    DialogName(String),
    DialogLine(String),
    DialogFolder(String),
}

impl RunsMsg {
    /// Whether the message can be logged: not the text of a command, which
    /// may hold a password.
    pub fn loggable(&self) -> bool {
        !matches!(self, RunsMsg::DialogLine(_))
    }
}

/// The dialog that adds a command or changes one.
#[derive(Clone, Debug)]
pub struct CommandForm {
    pub editing: Option<RunCommandId>,
    pub name: String,
    pub line: String,
    pub folder: String,
}

/// How a command's run stands, for showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    Running,
    Reloading,
    ReloadFailed,
    Stopping,
    Stopped,
    Done,
    Failed(i32),
}

impl RunState {
    pub fn label(self) -> String {
        match self {
            RunState::Running => "Running".into(),
            RunState::Reloading => "Reloading…".into(),
            RunState::ReloadFailed => "Reload failed".into(),
            RunState::Stopping => "Stopping…".into(),
            RunState::Stopped => "Stopped".into(),
            RunState::Done => "Done".into(),
            RunState::Failed(code) => format!("Exited {code}"),
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            RunState::Running | RunState::Reloading => Tone::Accent,
            RunState::ReloadFailed | RunState::Failed(_) => Tone::Danger,
            RunState::Stopping | RunState::Stopped | RunState::Done => Tone::Neutral,
        }
    }

    pub fn running(self) -> bool {
        matches!(self, RunState::Running | RunState::Reloading | RunState::ReloadFailed | RunState::Stopping)
    }
}

/// Exit codes that mean it was stopped (Ctrl+C), not that it failed.
fn interrupted(code: i32) -> bool {
    code == 130 || code == 0xC000_013A_u32 as i32
}

impl App {
    /// How the command `pane` runs stands; `None` for a pane that runs none.
    pub(crate) fn run_state(&self, pane: PaneId) -> Option<RunState> {
        self.core.state().pane(pane)?.run.as_ref()?;
        let status = self.core.run_status(pane).unwrap_or_default();
        let Some(handle) = self.core.terminal(pane) else { return Some(RunState::Stopped) };
        if handle.is_running() {
            return Some(match status.reload {
                _ if status.stopped => RunState::Stopping,
                Some(ReloadState::Reloading) => RunState::Reloading,
                Some(ReloadState::Failed) => RunState::ReloadFailed,
                _ => RunState::Running,
            });
        }
        Some(match handle.exit_status().flatten() {
            _ if status.stopped => RunState::Stopped,
            Some(0) => RunState::Done,
            Some(code) if !interrupted(code) => RunState::Failed(code),
            _ => RunState::Stopped,
        })
    }

    /// The selected project, its session on screen and that session's
    /// folder: where commands run from.
    fn run_place(&self) -> Option<(ProjectId, TabId, PathBuf)> {
        let s = self.core.state();
        let tab = s.active_tab()?;
        Some((tab.project, tab.id, s.tab_working_dir(tab)))
    }

    /// The session of `project` that runs the command `key` in `folder`.
    fn run_session(&self, project: ProjectId, folder: &Path, key: &str) -> Option<(TabId, PaneId)> {
        let s = self.core.state();
        s.tabs_of(project).filter(|t| s.tab_working_dir(t) == folder).find_map(|t| {
            let runs_it = |p: &PaneId| s.pane(*p).and_then(|p| p.run.as_ref()).is_some_and(|r| r.key == key);
            let pane = t.layout.panes().into_iter().find(runs_it)?;
            Some((t.id, pane))
        })
    }

    /// Reads what the Run tab lists when it comes on screen, or another
    /// project or folder does under it.
    pub(crate) fn follow_run_place(&mut self) {
        let place = self.run_tab_shown().then(|| self.run_place()).flatten().map(|(p, _, f)| (p, f));
        if place == self.runs.place {
            return;
        }
        self.runs.place = place;
        self.read_launch_json(false);
    }

    /// Reads the launch.json of the folder commands run from, if it wasn't
    /// read yet (or `again`), while the Run tab shows.
    pub(crate) fn read_launch_json(&mut self, again: bool) {
        if !self.run_tab_shown() {
            return;
        }
        let Some((project, _, folder)) = self.run_place() else { return };
        // A folder on another computer isn't read here.
        if self.core.state().project(project).is_some_and(|p| p.host.is_some()) {
            return;
        }
        if again || !self.runs.launch.contains_key(&folder) {
            let read = run::vscode::read(&folder);
            self.runs.launch.insert(folder, read);
        }
    }

    fn run_tab_shown(&self) -> bool {
        self.prefs.panel_open && self.shown_side_tab() == crate::side_panel::SideTab::Run
    }

    /// The commands the Run tab lists, the project's own first.
    fn runnables(&self, project: ProjectId, folder: &Path) -> Vec<Runnable> {
        let own = self.core.state().commands_of(project).map(|c| run::own(c, folder));
        let launch = self.runs.launch.get(folder).and_then(|l| l.as_ref()).and_then(|l| l.as_ref().ok());
        own.chain(launch.into_iter().flatten().cloned()).collect()
    }

    pub(crate) fn update_runs(&mut self, msg: RunsMsg) -> Task<Message> {
        match msg {
            RunsMsg::Refresh => self.read_launch_json(true),
            RunsMsg::Run(key) => return self.run_command(&key),
            RunsMsg::Stop(pane) => {
                self.dispatch(Command::StopRun(pane));
            }
            RunsMsg::Menu(menu) => {
                // The ⋯ button that opened it closes it.
                self.runs.menu = if menu.is_some() && menu == self.runs.menu { None } else { menu };
            }
            RunsMsg::Add => {
                self.dialog = Some(Dialog::Command(Box::new(CommandForm {
                    editing: None,
                    name: String::new(),
                    line: String::new(),
                    folder: String::new(),
                })));
                return iced::widget::operation::focus(DIALOG_FIRST_INPUT);
            }
            RunsMsg::Edit(id) => {
                self.runs.menu = None;
                if let Some(c) = self.core.state().command(id) {
                    self.dialog = Some(Dialog::Command(Box::new(CommandForm {
                        editing: Some(id),
                        name: c.name.clone(),
                        line: c.line.clone(),
                        folder: c.folder.as_ref().map(|f| f.display().to_string()).unwrap_or_default(),
                    })));
                    return iced::widget::operation::focus(DIALOG_FIRST_INPUT);
                }
            }
            RunsMsg::Delete(id) => {
                self.runs.menu = None;
                self.dispatch(Command::DeleteCommand(id));
            }
            RunsMsg::DialogName(v) => self.command_form(|f| f.name = v),
            RunsMsg::DialogLine(v) => self.command_form(|f| f.line = v),
            RunsMsg::DialogFolder(v) => self.command_form(|f| f.folder = v),
        }
        Task::none()
    }

    fn command_form(&mut self, change: impl FnOnce(&mut CommandForm)) {
        if let Some(Dialog::Command(form)) = &mut self.dialog {
            change(form);
        }
    }

    /// Saves the command the dialog adds or changes. Keeps the dialog open,
    /// saying why, when it can't.
    pub(crate) fn submit_command(&mut self, form: Box<CommandForm>) -> Task<Message> {
        let Some(project) = self.core.state().selected_project else { return Task::none() };
        let folder = Some(PathBuf::from(form.folder.trim())).filter(|f| !f.as_os_str().is_empty());
        let (name, line) = (form.name.clone(), form.line.clone());
        let cmd = match form.editing {
            Some(command) => Command::EditCommand { command, name, line, folder },
            None => Command::CreateCommand { project, name, line, folder },
        };
        match self.core.dispatch(cmd) {
            Ok(_) => self.focus_active(),
            Err(e) => {
                self.dialog = Some(Dialog::Command(form));
                self.error = Some(e.to_string());
                Task::none()
            }
        }
    }

    /// Runs the command with this key from the session on screen, in its
    /// session, which then shows.
    fn run_command(&mut self, key: &str) -> Task<Message> {
        let Some((project, tab, folder)) = self.run_place() else { return Task::none() };
        let Some(runnable) = self.runnables(project, &folder).into_iter().find(|r| run_key(r) == Some(key)) else {
            return Task::none();
        };
        let spec = match &runnable.plan {
            Ok(plan) => plan.resolve(|_| None),
            Err(why) => Err(why.clone()),
        };
        let spec = match spec {
            Ok(spec) => spec,
            Err(e) => {
                self.error = Some(format!("Can't run {}: {e}.", runnable.name));
                return Task::none();
            }
        };
        tracing::info!(%project, key, "running a command");
        if let Some(Outcome::Tab(_)) = self.dispatch(Command::Run { project, from: Some(tab), spec: Box::new(spec) }) {
            return self.after_select();
        }
        Task::none()
    }

    /// The Run tab of the right panel.
    pub(crate) fn view_runs(&self) -> Element<'_, Message> {
        let s = self.core.state();
        let Some((project, _, folder)) = self.run_place() else { return muted_text("No session.").into() };
        if s.project(project).is_some_and(|p| p.host.is_some()) {
            return muted_text("Only for projects on this computer, for now.").into();
        }
        let runnables = self.runnables(project, &folder);
        let mut list = Column::new().spacing(14);

        let own: Vec<Runnable> = runnables.into_iter().filter(|r| matches!(r.source, Source::Own(_))).collect();
        let add = icon_button(Icon::Plus, Message::Runs(RunsMsg::Add), "New command");
        let mut section =
            column![row![ui::heading("Commands"), space::horizontal(), add].align_y(Alignment::Center)].spacing(6);
        if own.is_empty() {
            section = section.push(muted_text("None yet."));
        }
        for r in own {
            section = section.push(self.run_row(project, &folder, r));
        }
        list = list.push(section);

        match self.runs.launch.get(&folder) {
            Some(Some(Ok(configs))) => {
                let mut section = column![ui::heading("launch.json")].spacing(6);
                for r in configs {
                    section = section.push(self.run_row(project, &folder, r.clone()));
                }
                list = list.push(section);
            }
            Some(Some(Err(e))) => {
                list =
                    list.push(column![ui::heading("launch.json"), ui::note_text(Tone::Danger, e.clone())].spacing(6));
            }
            _ => {}
        }

        let refresh = icon_button(Icon::Refresh, Message::Runs(RunsMsg::Refresh), "Read launch.json again");
        let header = row![muted_text(crate::sidebar::short_dir(&folder, 36)), space::horizontal(), refresh]
            .spacing(6)
            .align_y(Alignment::Center);
        column![header, ui::scroll(list).height(Length::Fill)].spacing(10).into()
    }

    /// A command's row: run, its name and line, how its run stands, stop.
    fn run_row<'a>(&'a self, project: ProjectId, folder: &Path, r: Runnable) -> Element<'a, Message> {
        let key = run_key(&r).map(str::to_owned);
        let session = key.as_deref().and_then(|k| self.run_session(project, folder, k));
        let state = session.and_then(|(_, pane)| self.run_state(pane));
        let play: Element<'a, Message> = match (&key, &r.plan) {
            (Some(k), Ok(_)) => {
                let label = if state.is_some_and(RunState::running) { "Run again" } else { "Run" };
                icon_button(Icon::Run, Message::Runs(RunsMsg::Run(k.clone())), label)
            }
            _ => container(icon(Icon::Run, 14.0, |t| theme::muted(t).scale_alpha(0.35))).padding(4).into(),
        };
        let runnable = r.plan.is_ok();
        let detail = match &r.plan {
            Ok(plan) => plan.spec.invocation.display(),
            Err(why) => why.clone(),
        };
        // One that can't run reads as such.
        let name = text(r.name.clone())
            .size(TEXT)
            .wrapping(text::Wrapping::WordOrGlyph)
            .style(move |t: &iced::Theme| text::Style { color: (!runnable).then(|| theme::muted(t)) });
        let detail = muted_text(detail).wrapping(text::Wrapping::WordOrGlyph);
        let mut body = column![name, detail].spacing(1).width(Length::Fill);
        if let Some((tab, _)) = session {
            body = body
                .push(ui::small("Show session", theme::button_ghost).padding([0, 0]).on_press(Message::SelectTab(tab)));
        }
        let mut line = row![play, body].spacing(6).align_y(Alignment::Start);
        if let Some(state) = state {
            line = line.push(ui::badge(state.label(), state.tone()));
        }
        if let (Some((_, pane)), Some(true)) = (session, state.map(RunState::running)) {
            line = line.push(icon_button(Icon::Stop, Message::Runs(RunsMsg::Stop(pane)), "Stop"));
        }
        if let Source::Own(id) = r.source {
            let open = self.runs.menu == Some(id);
            let items = open.then(|| {
                menu([("Edit…", Message::Runs(RunsMsg::Edit(id))), ("Delete", Message::Runs(RunsMsg::Delete(id)))])
            });
            let more = icon_button(Icon::More, Message::Runs(RunsMsg::Menu(Some(id))), "More");
            line = line.push(
                context_menu(more, items, Message::Runs(RunsMsg::Menu(None)))
                    .indent(ICON_BUTTON_WIDTH - 170.0)
                    .content_toggles(),
            );
        }
        container(line).padding([6, 8]).width(Length::Fill).style(theme::task_card(false)).into()
    }

    /// The dialog that adds a command or changes one.
    pub(crate) fn view_command_dialog<'a>(&self, form: &'a CommandForm) -> DialogParts<'a> {
        let title = if form.editing.is_some() { "Edit command" } else { "New command" };
        let body = column![
            ui::field(
                "Name",
                ui::input("Build APK", &form.name)
                    .id(DIALOG_FIRST_INPUT)
                    .on_input(|v| Message::Runs(RunsMsg::DialogName(v)))
                    .on_submit(Message::DialogSubmit)
            ),
            ui::field(
                "Command",
                ui::input("flutter build apk", &form.line)
                    .font(theme::MONO)
                    .on_input(|v| Message::Runs(RunsMsg::DialogLine(v)))
                    .on_submit(Message::DialogSubmit)
            ),
            ui::field(
                "Folder",
                ui::input("the session's folder", &form.folder)
                    .on_input(|v| Message::Runs(RunsMsg::DialogFolder(v)))
                    .on_submit(Message::DialogSubmit)
            ),
            muted_text("Runs in the project's shell, in a session of its own."),
        ]
        .spacing(12);
        DialogParts::new(title, body).confirm(if form.editing.is_some() { "Save" } else { "Add" }, false)
    }

    /// The pane bar's button for a terminal that runs a command: stop it,
    /// or run it again.
    pub(crate) fn run_control<'a>(&self, pane: PaneId) -> Option<Element<'a, Message>> {
        let state = self.run_state(pane)?;
        Some(if state.running() {
            ui::small_with_icon(Icon::Stop, "Stop", theme::button_secondary)
                .on_press(Message::Runs(RunsMsg::Stop(pane)))
                .into()
        } else {
            ui::small_with_icon(Icon::Run, "Run again", theme::button_secondary)
                .on_press(Message::RestartPane(pane))
                .into()
        })
    }

    /// The headline of a notice that a command's run failed, if `pane` runs
    /// one: `None` for one that was stopped, or ended well.
    pub(crate) fn run_failed(&self, pane: PaneId, code: i32) -> Option<Option<String>> {
        let spec: &RunSpec = self.core.state().pane(pane)?.run.as_deref()?;
        let stopped = self.core.run_status(pane).is_some_and(|s| s.stopped);
        Some((!stopped && code != 0 && !interrupted(code)).then(|| format!("{} failed", spec.name)))
    }
}

/// The key a runnable's run goes by, once it can run.
fn run_key(r: &Runnable) -> Option<&str> {
    r.plan.as_ref().ok().map(|p| p.spec.key.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_panel::SideTab;

    /// An app on a database of its own, with one project selected, in a
    /// folder whose launch.json has one configuration.
    fn app_with_a_project(dir: &Path) -> (App, ProjectId) {
        let agents = dir.join("agent-homes");
        let config = termroost_core::Config {
            data_dir: Some(dir.join("data")),
            agent_homes: termroost_core::AgentHomes {
                claude: agents.join("claude"),
                codex: agents.join("codex"),
                grok: agents.join("grok"),
                antigravity: agents.join("antigravity"),
            },
            ..Default::default()
        };
        let mut core = termroost_core::Core::open(config).unwrap();
        let waits = if cfg!(windows) { "cmd /c more" } else { "sh -c \"exec cat\"" };
        core.dispatch(Command::SetDefaultShell(Some(waits.into()))).unwrap();
        std::fs::create_dir(dir.join(".vscode")).unwrap();
        let launch = r#"{
            // As VS Code writes it.
            "configurations": [
                { "name": "Say hi", "type": "node-terminal", "request": "launch", "command": "echo hi-from-launch" },
                { "name": "Attach", "type": "node", "request": "attach" },
            ]
        }"#;
        std::fs::write(dir.join(".vscode").join("launch.json"), launch).unwrap();
        let created = Command::CreateProject { name: "p".into(), working_dir: dir.into(), shell: None, host: None };
        let Ok(Outcome::Project(project)) = core.dispatch(created) else { panic!("no project") };
        (App::new(core, None).0, project)
    }

    fn sessions(app: &App, project: ProjectId) -> Vec<TabId> {
        app.core.state().tabs_of(project).map(|t| t.id).collect()
    }

    fn shown_run(app: &App) -> Option<String> {
        let s = app.core.state();
        let pane = s.active_tab()?.layout.first_pane();
        Some(s.pane(pane)?.run.as_ref()?.key.clone())
    }

    #[test]
    fn the_run_tab_lists_and_runs_commands() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, project) = app_with_a_project(dir.path());
        let _ = app.update(Message::Shortcut(crate::keymap::Action::ToggleRun));
        assert_eq!(app.shown_side_tab(), SideTab::Run);
        assert!(app.prefs.side_run, "remembered");
        let listed = app.runnables(project, dir.path());
        let names: Vec<&str> = listed.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Say hi", "Attach"], "launch.json read as the tab showed");
        assert!(listed[1].plan.is_err());

        // A command of the project's own, added in the dialog.
        let _ = app.update(Message::Runs(RunsMsg::Add));
        let _ = app.update(Message::Runs(RunsMsg::DialogName("Hello".into())));
        let _ = app.update(Message::Runs(RunsMsg::DialogLine("echo hi-from-own".into())));
        let _ = app.update(Message::DialogSubmit);
        assert!(app.dialog.is_none());
        let own = app.core.state().commands_of(project).next().unwrap().id;
        let _ = app.update(Message::Runs(RunsMsg::Add));
        let _ = app.update(Message::DialogSubmit);
        assert!(matches!(app.dialog, Some(Dialog::Command(_))), "no name: it stays, saying why");
        assert!(app.error.is_some());
        let _ = app.update(Message::DialogCancel);

        // Each runs in a session of its own, which shows; again, in the same.
        let first = sessions(&app, project)[0];
        let own_key = format!("own:{own}");
        let _ = app.update(Message::Runs(RunsMsg::Run(own_key.clone())));
        assert_eq!(shown_run(&app), Some(own_key.clone()));
        let _ = app.update(Message::Runs(RunsMsg::Run("launch:Say hi".into())));
        assert_eq!(shown_run(&app).as_deref(), Some("launch:Say hi"));
        assert_eq!(sessions(&app, project).len(), 3);
        let _ = app.update(Message::SelectTab(first));
        let _ = app.update(Message::Runs(RunsMsg::Run(own_key.clone())));
        assert_eq!(shown_run(&app), Some(own_key));
        assert_eq!(sessions(&app, project).len(), 3, "the same session");
        let _ = app.update(Message::Runs(RunsMsg::Run("launch:Attach".into())));
        assert_eq!(sessions(&app, project).len(), 3, "what can't run doesn't");

        // Deleting the command leaves its session as it is.
        let _ = app.update(Message::Runs(RunsMsg::Delete(own)));
        assert_eq!(app.core.state().commands_of(project).count(), 0);
        assert_eq!(sessions(&app, project).len(), 3);
    }

    #[test]
    fn the_run_tab_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = app_with_a_project(dir.path());
        let _ = app.update(Message::ShowPanel(SideTab::Run));
        let saved = serde_json::to_string(&app.prefs).unwrap();
        let mut prefs: crate::app::Prefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(prefs.side_tab, SideTab::Tasks, "stored as a tab older builds know");
        if prefs.side_run {
            prefs.side_tab = SideTab::Run;
        }
        assert_eq!(prefs.side_tab, SideTab::Run);
        let _ = app.update(Message::ShowPanel(SideTab::Notes));
        assert!(!app.prefs.side_run);
    }

    #[test]
    fn interrupted_runs_are_stopped_not_failed() {
        assert!(interrupted(130) && interrupted(0xC000_013A_u32 as i32));
        assert!(!interrupted(1) && !interrupted(0));
        assert_eq!(RunState::Failed(2).label(), "Exited 2");
        assert!(RunState::Reloading.running() && !RunState::Done.running());
    }
}
