//! The projects the user typed into last, or that had something to say (an
//! alert), the latest first: the ones being worked on, as against those only
//! looked at now and then.

use termroost_core::{PaneId, ProjectId};

use crate::app::App;

#[derive(Clone, Debug)]
pub enum RecentMsg {
    /// The user's typing moved to this terminal.
    Typed(PaneId),
}

/// Puts `project` first among the `recent` ones; whether it wasn't.
fn touch(recent: &mut Vec<ProjectId>, project: ProjectId) -> bool {
    if recent.first() == Some(&project) {
        return false;
    }
    recent.retain(|p| *p != project);
    recent.insert(0, project);
    true
}

impl App {
    /// The project of `pane` becomes the latest of the recent ones; whether
    /// it wasn't.
    fn put_first(&mut self, pane: PaneId) -> bool {
        let s = self.core.state();
        // Scratch terminals are no project's.
        let Some(project) = s.pane(pane).and_then(|p| s.tab(p.tab)).map(|t| t.project) else { return false };
        if !touch(&mut self.prefs.recent_projects, project) {
            return false;
        }
        // Deleted projects go; archived ones are back where they were when
        // they are restored.
        self.prefs.recent_projects.retain(|p| s.project(*p).is_some() || s.archived(*p).is_some());
        self.mark_prefs();
        true
    }

    /// Something was done in `pane`'s project that didn't come from typing
    /// into a terminal's widget: it sent an alert, or was dictated into.
    pub(crate) fn project_used(&mut self, pane: PaneId) {
        if self.put_first(pane) {
            // The terminal typed into last is no longer the latest
            // project's: its next key says so again.
            self.last_typed.forget();
        }
    }

    pub(crate) fn update_recent(&mut self, msg: RecentMsg) {
        match msg {
            RecentMsg::Typed(pane) => {
                self.put_first(pane);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use termroost_core::{AgentEvent, Alert, Command, Config, Core, Event, Outcome};

    use super::*;
    use crate::app::Message;
    use crate::archive::ArchiveMsg;
    use crate::groups;
    use crate::theme;

    fn ids(n: &[i64]) -> Vec<ProjectId> {
        n.iter().map(|n| ProjectId(*n)).collect()
    }

    #[test]
    fn the_project_used_last_is_first() {
        let mut recent = Vec::new();
        assert!(touch(&mut recent, ProjectId(1)));
        assert!(touch(&mut recent, ProjectId(2)));
        assert!(!touch(&mut recent, ProjectId(2)), "already the latest");
        assert!(touch(&mut recent, ProjectId(3)));
        assert_eq!(recent, ids(&[3, 2, 1]));
        assert!(touch(&mut recent, ProjectId(1)), "once in the list, and at its front");
        assert_eq!(recent, ids(&[1, 3, 2]));
    }

    /// An app with projects named `names`, in `dir`, whose shells wait at
    /// their prompt.
    fn app_with(dir: &std::path::Path, names: &[&str]) -> (App, Vec<ProjectId>) {
        let agents = dir.join("agent-homes");
        let config = Config {
            data_dir: Some(dir.join("data")),
            agent_homes: termroost_core::AgentHomes {
                claude: agents.join("claude"),
                codex: agents.join("codex"),
                grok: agents.join("grok"),
                antigravity: agents.join("antigravity"),
            },
            ..Default::default()
        };
        let mut core = Core::open(config).unwrap();
        let shell = if cfg!(windows) { "cmd /k" } else { "sh" };
        core.dispatch(Command::SetDefaultShell(Some(shell.into()))).unwrap();
        let projects = names
            .iter()
            .map(|name| {
                let created =
                    Command::CreateProject { name: (*name).into(), working_dir: dir.into(), shell: None, host: None };
                let Ok(Outcome::Project(p)) = core.dispatch(created) else { panic!("no project") };
                p
            })
            .collect();
        (App::new(core, None).0, projects)
    }

    /// A terminal of `project`.
    fn pane_of(app: &App, project: ProjectId) -> PaneId {
        app.core.state().tabs_of(project).next().unwrap().layout.panes()[0]
    }

    fn typed(app: &mut App, project: ProjectId) {
        let pane = pane_of(app, project);
        let _ = app.update(Message::Recent(RecentMsg::Typed(pane)));
    }

    #[test]
    fn projects_typed_into_and_heard_from_are_recent() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, projects) = app_with(dir.path(), &["a", "b", "c", "d"]);
        let [a, b, c, d] = projects[..] else { unreachable!() };
        let _ = app.update(Message::SelectProject(a));
        assert!(app.prefs.recent_projects.is_empty(), "looking at a project is not using it");

        typed(&mut app, c);
        typed(&mut app, a);
        assert_eq!(app.prefs.recent_projects, [a, c], "the latest first");

        // An agent of another project is done: the project is heard from.
        let done = Alert::Agent { agent: None, event: AgentEvent::Done, message: None };
        let alert = |app: &mut App, project| {
            let pane = pane_of(app, project);
            let _ = app.update(Message::Core(Event::Alert { pane, alert: done.clone() }));
        };
        alert(&mut app, d);
        assert_eq!(app.prefs.recent_projects, [d, a, c]);
        // The terminal on screen sends none: the user is looking at it.
        let _ = app.update(Message::SelectProject(b));
        alert(&mut app, b);
        assert_eq!(app.prefs.recent_projects, [d, a, c]);
    }

    #[test]
    fn keys_typed_into_a_terminal_tell_the_app_once() {
        use std::borrow::Cow;
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = app_with(dir.path(), &["a", "b"]);
        // The project on screen: its terminal has started.
        let project = app.core.state().selected_project.unwrap();
        let pane = pane_of(&app, project);
        let settings = iced::Settings {
            default_font: theme::UI,
            default_text_size: theme::TEXT.into(),
            fonts: theme::FONTS.iter().map(|f| Cow::Borrowed(*f)).collect(),
            ..Default::default()
        };
        let mut ui = iced_test::Simulator::with_size(settings, iced::Size::new(1200.0, 700.0), app.view());
        // The terminal is in the middle of the window; a click gives it
        // the keyboard.
        ui.point_at(iced::Point::new(640.0, 400.0));
        let _ = ui.simulate(iced_test::simulator::click());
        let _ = ui.typewrite("dir");
        let messages: Vec<Message> = ui.into_messages().collect();
        let told = |m: &&Message| matches!(m, Message::Recent(RecentMsg::Typed(p)) if *p == pane);
        assert_eq!(messages.iter().filter(told).count(), 1, "at the first key, not at each");
        for message in messages {
            let _ = app.update(message);
        }
        assert_eq!(app.prefs.recent_projects, [project]);
    }

    #[test]
    fn archived_projects_come_back_recent_and_deleted_ones_are_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, projects) = app_with(dir.path(), &["a", "b", "c"]);
        let [a, b, c] = projects[..] else { unreachable!() };
        typed(&mut app, a);
        typed(&mut app, b);
        let _ = app.update(Message::Archive(ArchiveMsg::Archive(groups::Row::Project(a))));
        assert!(app.core.state().archived(a).is_some());
        typed(&mut app, c);
        assert_eq!(app.prefs.recent_projects, [c, b, a], "its place is kept");
        let _ = app.update(Message::Archive(ArchiveMsg::Restore(groups::Row::Project(a))));

        app.dispatch(Command::DeleteProject(b));
        typed(&mut app, a);
        assert_eq!(app.prefs.recent_projects, [a, c], "forgotten when the next project is used");
    }
}
