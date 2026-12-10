//! What runs of commands are doing: stopping.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use super::RunSpec;
use crate::command::Event;
use crate::model::PaneId;
use crate::session::TerminalHandle;

/// How long a command has to end once asked to gently, before Ctrl+C is
/// sent, and again before its processes are ended.
const STOP_GRACE: Duration = Duration::from_secs(4);

/// What a run of a command is doing, besides running (see
/// [`TerminalHandle::is_running`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunStatus {
    /// It was asked to stop: it is ending, or ended so.
    pub stopped: bool,
}

/// The runs of the terminals that run commands.
#[derive(Default)]
pub(crate) struct Runs(HashMap<PaneId, Arc<Live>>);

impl Runs {
    pub fn get(&self, pane: PaneId) -> Option<&Arc<Live>> {
        self.0.get(&pane)
    }

    /// Records that `handle` runs `spec` now, in place of what ran before.
    pub fn start(&mut self, spec: &RunSpec, handle: &TerminalHandle, events: async_channel::Sender<Event>) {
        let live = Live::new(spec, handle.clone(), events);
        self.0.insert(handle.pane(), live);
    }

    /// The terminal is gone.
    pub fn remove(&mut self, pane: PaneId) {
        self.0.remove(&pane);
    }
}

/// One run of a command in a terminal.
pub(crate) struct Live {
    pane: PaneId,
    handle: TerminalHandle,
    /// The terminal's run of its program (see [`TerminalHandle::run_id`]),
    /// once started.
    run: AtomicU64,
    stop_input: Option<String>,
    status: Mutex<RunStatus>,
    events: async_channel::Sender<Event>,
}

impl Live {
    fn new(spec: &RunSpec, handle: TerminalHandle, events: async_channel::Sender<Event>) -> Arc<Live> {
        Arc::new(Live {
            pane: handle.pane(),
            handle,
            run: AtomicU64::new(0),
            stop_input: spec.stop_input.clone().filter(|s| !s.is_empty()),
            status: Mutex::new(RunStatus { stopped: false }),
            events,
        })
    }

    pub fn status(&self) -> RunStatus {
        *self.status.lock().unwrap()
    }

    /// The terminal started it: `run` is the terminal's run of it.
    pub fn started(&self, run: Option<u64>) {
        self.run.store(run.unwrap_or(0), Ordering::Release);
    }

    fn changed(&self) {
        let _ = self.events.try_send(Event::RunChanged(self.pane));
    }

    /// Whether the terminal still runs this run.
    fn is_current(&self) -> bool {
        let run = self.run.load(Ordering::Acquire);
        run != 0 && self.handle.run_id() == Some(run)
    }

    /// Asks the command to end: gently first (its stop input, else Ctrl+C),
    /// then with Ctrl+C, then by ending its processes. Asked again while it
    /// ends, its processes end at once.
    pub fn stop(self: &Arc<Self>) {
        if !self.is_current() {
            return;
        }
        let again = std::mem::replace(&mut self.status.lock().unwrap().stopped, true);
        self.changed();
        if again {
            tracing::info!(pane = %self.pane, "ending a command at once");
            self.handle.end_process("─── stopped ───");
            return;
        }
        let gentle = self.stop_input.clone();
        tracing::info!(pane = %self.pane, gentle = gentle.is_some(), "stopping a command");
        self.handle.write(gentle.clone().map(String::into_bytes).unwrap_or_else(|| vec![0x03]));
        let live = Arc::downgrade(self);
        let run = self.run.load(Ordering::Acquire);
        std::thread::spawn(move || {
            let current =
                |live: &Weak<Live>| live.upgrade().filter(|l| l.run.load(Ordering::Acquire) == run && l.is_current());
            std::thread::sleep(STOP_GRACE);
            if gentle.is_some() {
                let Some(l) = current(&live) else { return };
                l.handle.write(vec![0x03]);
                drop(l);
                std::thread::sleep(STOP_GRACE);
            }
            if let Some(l) = current(&live) {
                tracing::info!(pane = %l.pane, "a command didn't end when asked; ending its processes");
                l.handle.end_process("─── stopped ───");
            }
        });
    }
}
