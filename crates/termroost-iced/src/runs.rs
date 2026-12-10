//! Running commands: each runs in a session of its own (see
//! `termroost_core::run`), which looks like one in the sessions list and in
//! its terminal's bar.

use iced::{Element, Task};
use termroost_core::{Command, PaneId, ReloadState, RunSpec};

use crate::app::{App, Message};
use crate::icons::Icon;
use crate::theme::{self, Tone};
use crate::ui;

#[derive(Clone, Debug)]
pub enum RunsMsg {
    Stop(PaneId),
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

    pub(crate) fn update_runs(&mut self, msg: RunsMsg) -> Task<Message> {
        match msg {
            RunsMsg::Stop(pane) => {
                self.dispatch(Command::StopRun(pane));
            }
        }
        Task::none()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_runs_are_stopped_not_failed() {
        assert!(interrupted(130) && interrupted(0xC000_013A_u32 as i32));
        assert!(!interrupted(1) && !interrupted(0));
        assert_eq!(RunState::Failed(2).label(), "Exited 2");
        assert!(RunState::Reloading.running() && !RunState::Done.running());
    }
}
