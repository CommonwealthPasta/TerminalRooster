//! Dictation into a terminal: the user speaks, and what they said goes to
//! the terminal's program as a paste, then (unless turned off) Enter. It is
//! the same whatever runs there: a shell, Claude Code, Codex, an editor.

use std::time::Duration;

use iced::widget::{container, opaque, row, space, text, tooltip};
use iced::{Alignment, Element, Length, Padding, Task, Theme};
use termroost_core::dictation::{Dictation, Model, Options, Progress, Update};
use termroost_core::{Key, KeyInput, Modifiers, NamedKey, PaneId};

use crate::app::{App, Dialog, InstallEvent, Message, run_install};
use crate::icons::{Icon, icon};
use crate::keymap::Action;
use crate::theme;
use crate::ui;

/// How long "Didn't catch anything" stays up.
const NOTE_LIFETIME: Duration = Duration::from_secs(3);
/// Between the text and Enter. Agents that tell a paste from typing by how
/// fast keys come (Codex on Windows) take an Enter right after a paste as a
/// new line.
const ENTER_DELAY: Duration = Duration::from_millis(250);
/// Width of the loudness meter.
const METER_WIDTH: f32 = 56.0;

/// A dictation into one terminal.
pub(crate) struct Dictating {
    pub pane: PaneId,
    /// Numbers each dictation, so news of an earlier one is ignored.
    run: u64,
    phase: Phase,
}

enum Phase {
    /// The speech model is being downloaded; listening starts after.
    Downloading(Progress),
    Listening {
        dictation: Dictation,
        level: f32,
        heard: bool,
    },
    Transcribing {
        /// Kept only so that dropping it (Cancel) stops Whisper.
        _dictation: Dictation,
    },
    /// Instead of text: nothing was heard, or something went wrong.
    Note {
        text: String,
        error: bool,
    },
}

#[derive(Clone, Debug)]
pub enum DictationMsg {
    /// Dictate into this terminal; in the one listening, stop and send.
    Toggle(PaneId),
    /// Stop listening and send what was heard.
    Stop,
    /// Stop without sending anything, or close a note.
    Cancel,
    /// Download the speech model, then dictate into this terminal.
    Download(PaneId),
    Downloading(u64, InstallEvent),
    Update(u64, Update),
    /// Press Enter in the terminal the text went to.
    Submit(PaneId),
    /// A note's time is up.
    NoteDone(u64),
    /// Settings: the speech model.
    UseModel(Model),
    /// Settings: stop after this many milliseconds of quiet; `None`: don't.
    StopAfter(Option<u32>),
    /// Settings: Enter after the text.
    PressEnter(bool),
}

impl DictationMsg {
    /// Whether it may be logged: not what was said, nor the meter's
    /// constant news.
    pub fn loggable(&self) -> bool {
        !matches!(self, DictationMsg::Update(..))
    }
}

impl App {
    pub(crate) fn update_dictation(&mut self, msg: DictationMsg) -> Task<Message> {
        match msg {
            // A download, or Whisper, goes on, and the text goes to the
            // terminal it was for.
            DictationMsg::Toggle(_) | DictationMsg::Download(_) if self.dictation_busy() => {}
            DictationMsg::Toggle(pane) => {
                if let Some(d) = self.dictating.as_ref().filter(|d| d.pane == pane) {
                    match &d.phase {
                        Phase::Listening { dictation, .. } => {
                            dictation.stop();
                            return Task::none();
                        }
                        Phase::Downloading(_) | Phase::Transcribing { .. } | Phase::Note { .. } => {}
                    }
                }
                return self.start_dictation(pane);
            }
            DictationMsg::Stop => {
                if let Some(Dictating { phase: Phase::Listening { dictation, .. }, .. }) = &self.dictating {
                    dictation.stop();
                }
            }
            DictationMsg::Cancel => {
                // A download goes on (curl can't be stopped half way), and
                // listening starts after it.
                if !self.downloading_model() {
                    self.dictating = None;
                }
            }
            DictationMsg::Download(pane) => {
                let model = self.prefs.dictation_model;
                let run = self.next_dictation_run();
                let total = model.download_size();
                self.dictating =
                    Some(Dictating { pane, run, phase: Phase::Downloading(Progress::Downloading { done: 0, total }) });
                return Task::run(run_install(move |p| model.install(p)), move |e| {
                    Message::Dictation(DictationMsg::Downloading(run, e))
                });
            }
            DictationMsg::Downloading(run, event) => {
                let Some(d) = self.dictating.as_mut().filter(|d| d.run == run) else { return Task::none() };
                match event {
                    InstallEvent::Progress(p) => d.phase = Phase::Downloading(p),
                    InstallEvent::Done(Ok(_)) => {
                        let pane = d.pane;
                        return self.start_dictation(pane);
                    }
                    InstallEvent::Done(Err(e)) => {
                        return self.dictation_note(format!("Could not download the speech model: {e}"), true);
                    }
                }
            }
            DictationMsg::Update(run, update) => {
                let Some(d) = self.dictating.as_mut().filter(|d| d.run == run) else { return Task::none() };
                match update {
                    Update::Level { level, heard } => {
                        if let Phase::Listening { level: l, heard: h, .. } = &mut d.phase {
                            (*l, *h) = (level, heard);
                        }
                    }
                    Update::Transcribing => {
                        let placeholder = Phase::Note { text: String::new(), error: false };
                        d.phase = match std::mem::replace(&mut d.phase, placeholder) {
                            Phase::Listening { dictation, .. } => Phase::Transcribing { _dictation: dictation },
                            other => other,
                        };
                    }
                    Update::Text(said) if said.is_empty() => {
                        return self.dictation_note("Didn't catch anything".into(), false);
                    }
                    Update::Text(said) => {
                        let pane = d.pane;
                        self.dictating = None;
                        return self.send_dictated(pane, &said);
                    }
                    Update::Failed(e) => return self.dictation_note(e, true),
                }
            }
            DictationMsg::Submit(pane) => {
                if let Some(h) = self.core.terminal(pane) {
                    h.key(&KeyInput { key: Key::Named(NamedKey::Enter), mods: Modifiers::NONE, text: None });
                }
            }
            DictationMsg::NoteDone(run) => {
                if self.dictating.as_ref().is_some_and(|d| d.run == run && matches!(d.phase, Phase::Note { .. })) {
                    self.dictating = None;
                }
            }
            DictationMsg::UseModel(model) => {
                self.prefs.dictation_model = model;
                self.mark_prefs();
            }
            DictationMsg::StopAfter(ms) => {
                self.prefs.dictation_stop_after_ms = ms;
                self.mark_prefs();
            }
            DictationMsg::PressEnter(on) => {
                self.prefs.dictation_enter = on;
                self.mark_prefs();
            }
        }
        Task::none()
    }

    fn downloading_model(&self) -> bool {
        matches!(self.dictating, Some(Dictating { phase: Phase::Downloading(_), .. }))
    }

    /// Downloading the model, or writing down what was said: nothing else
    /// starts meanwhile.
    fn dictation_busy(&self) -> bool {
        matches!(self.dictating, Some(Dictating { phase: Phase::Downloading(_) | Phase::Transcribing { .. }, .. }))
    }

    /// The dictation shortcut: sends what is being said, wherever; or
    /// starts dictating into the focused terminal.
    pub(crate) fn dictation_shortcut(&mut self, focused: Option<PaneId>) -> Task<Message> {
        if let Some(Dictating { phase: Phase::Listening { .. }, .. }) = &self.dictating {
            return self.update_dictation(DictationMsg::Stop);
        }
        match focused {
            Some(pane) => self.update_dictation(DictationMsg::Toggle(pane)),
            None => Task::none(),
        }
    }

    /// Stops dictating into `pane`, which is going away.
    pub(crate) fn forget_dictation(&mut self, pane: PaneId) {
        if self.dictating.as_ref().is_some_and(|d| d.pane == pane && !matches!(d.phase, Phase::Downloading(_))) {
            self.dictating = None;
        }
    }

    fn next_dictation_run(&mut self) -> u64 {
        self.dictation_runs += 1;
        self.dictation_runs
    }

    /// Listens for what to type into `pane`, or first offers to download
    /// the speech model. Any other dictation ends.
    fn start_dictation(&mut self, pane: PaneId) -> Task<Message> {
        let model = self.prefs.dictation_model;
        if model.installed().is_none() {
            self.dictating = None;
            self.dialog = Some(Dialog::DictationModel { pane });
            return Task::none();
        }
        let dictation = Dictation::start(Options { model, stop_after: self.prefs.dictation_stop_after() });
        let updates = dictation.updates();
        let run = self.next_dictation_run();
        self.dictating = Some(Dictating { pane, run, phase: Phase::Listening { dictation, level: 0.0, heard: false } });
        Task::run(updates, move |u| Message::Dictation(DictationMsg::Update(run, u)))
    }

    /// Shows `text` where the dictation was, in place of it; a note that
    /// isn't an error goes away by itself.
    fn dictation_note(&mut self, text: String, error: bool) -> Task<Message> {
        let Some(d) = self.dictating.as_mut() else { return Task::none() };
        d.phase = Phase::Note { text, error };
        if error {
            return Task::none();
        }
        let run = d.run;
        after(NOTE_LIFETIME, Message::Dictation(DictationMsg::NoteDone(run)))
    }

    /// Types what was said into `pane`, then Enter.
    fn send_dictated(&mut self, pane: PaneId, said: &str) -> Task<Message> {
        let Some(h) = self.core.terminal(pane) else { return Task::none() };
        if !self.prefs.dictation_enter {
            // Room for what is said next.
            h.paste(&format!("{said} "));
            return Task::none();
        }
        h.paste(said);
        after(ENTER_DELAY, Message::Dictation(DictationMsg::Submit(pane)))
    }

    /// Over the bottom of `pane`: how the dictation into it goes.
    pub(crate) fn view_dictation(&self, pane: PaneId) -> Element<'_, Message> {
        let Some(d) = self.dictating.as_ref().filter(|d| d.pane == pane) else { return space().into() };
        let close = |label: &str| ui::icon_button(Icon::Close, Message::Dictation(DictationMsg::Cancel), label);
        let mic = || icon(Icon::Mic, 14.0, theme::muted);
        let label = |s: String| text(s).size(theme::TEXT).wrapping(text::Wrapping::WordOrGlyph);
        let line = match &d.phase {
            Phase::Downloading(progress) => row![mic(), label(format!("Speech model · {progress}"))],
            Phase::Listening { level, heard, .. } => {
                let send = ui::tip(
                    ui::small("Send", theme::button_primary).on_press(Message::Dictation(DictationMsg::Stop)),
                    self.keymap.tip("Send now", Action::Dictate),
                    tooltip::Position::Top,
                );
                row![recording_dot(), label("Listening".into()), meter(*level, *heard), send, close("Cancel")]
            }
            Phase::Transcribing { .. } => row![mic(), label("Writing it down…".into()), close("Cancel")],
            Phase::Note { text: note, error } => {
                let note = label(note.clone()).style(move |t: &Theme| text::Style {
                    color: error.then(|| t.extended_palette().danger.base.color),
                });
                row![mic(), note, close("Dismiss")]
            }
        };
        let pill = container(line.spacing(10).align_y(Alignment::Center))
            .padding(Padding { top: 5.0, right: 5.0, bottom: 5.0, left: 12.0 })
            .max_width(560)
            .style(theme::toast);
        container(opaque(pill)).align_bottom(Length::Fill).center_x(Length::Fill).padding(14).into()
    }
}

/// A red dot: the microphone is on.
fn recording_dot<'a>() -> Element<'a, Message> {
    container(space())
        .width(8)
        .height(8)
        .style(|t: &Theme| container::Style {
            background: Some(t.extended_palette().danger.base.color.into()),
            border: iced::border::rounded(4),
            ..container::Style::default()
        })
        .into()
}

/// How loud the microphone is; in the accent color once speech was heard.
fn meter<'a>(level: f32, heard: bool) -> Element<'a, Message> {
    let fill = container(space()).width(METER_WIDTH * level.clamp(0.0, 1.0)).height(4).style(move |t: &Theme| {
        container::Style {
            background: Some(if heard { theme::accent(t) } else { theme::muted(t) }.into()),
            border: iced::border::rounded(2),
            ..container::Style::default()
        }
    });
    container(fill)
        .width(METER_WIDTH)
        .height(4)
        .style(|t: &Theme| container::Style {
            background: Some(theme::line(t).into()),
            border: iced::border::rounded(2),
            ..container::Style::default()
        })
        .into()
}

/// Whisper's name for `model`.
pub(crate) fn model_name(model: Model) -> &'static str {
    match model {
        Model::Tiny => "tiny.en",
        Model::Base => "base.en",
        Model::Small => "small.en",
    }
}

/// `msg`, `wait` from now.
fn after(wait: Duration, msg: Message) -> Task<Message> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        let _ = tx.send_blocking(());
    });
    Task::perform(async move { rx.recv().await.ok() }, move |_| msg)
}
