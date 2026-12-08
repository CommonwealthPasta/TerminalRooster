//! Dictation: what the user says, as text.
//!
//! [`Dictation::start`] listens to a microphone (the system's default one,
//! or one of [`microphones`]) until it is stopped, or (if asked to) until
//! the user has been quiet for a while after speaking. Whisper (whisper.cpp)
//! then turns the speech into text on this computer; the sound never leaves
//! it. Whisper needs a speech [`Model`], which is downloaded once
//! ([`Model::install`]).

mod listen;
mod mic;
mod model;
mod transcribe;

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

pub use crate::session::bundle::Progress;
pub use mic::{Microphone, Microphones, microphones};
pub use model::Model;

/// How a dictation listens.
#[derive(Clone, Debug)]
pub struct Options {
    pub model: Model,
    /// The microphone it listens to; `None`: the system's default one.
    pub microphone: Option<Microphone>,
    /// Stop on its own once the user has been quiet this long after
    /// speaking; `None` listens until [`Dictation::stop`].
    pub stop_after: Option<Duration>,
}

/// What a dictation reports, in order: [`Update::Level`]s while it
/// listens, [`Update::Transcribing`] once it stopped, then one
/// [`Update::Text`] or [`Update::Failed`], after which nothing comes.
#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    /// How loud the microphone is, from 0 (quiet) to 1, and whether speech
    /// was heard yet.
    Level {
        level: f32,
        heard: bool,
    },
    /// Listening ended; Whisper is turning the speech into text.
    Transcribing,
    /// What was said; empty when nothing was.
    Text(String),
    Failed(String),
}

const RUN: u8 = 0;
const STOP: u8 = 1;
const CANCEL: u8 = 2;

/// A dictation in progress. Dropping it cancels it.
pub struct Dictation {
    control: Arc<AtomicU8>,
    updates: async_channel::Receiver<Update>,
}

impl Dictation {
    /// Starts listening, on a thread of its own. Whatever goes wrong (no
    /// microphone, no model) comes as [`Update::Failed`].
    pub fn start(options: Options) -> Dictation {
        let control = Arc::new(AtomicU8::new(RUN));
        let (tx, rx) = async_channel::unbounded();
        let worker = control.clone();
        let failed = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("dictation".into())
            .spawn(move || or_say_it_failed(&tx, || run(options, &worker, &tx)));
        if let Err(e) = spawned {
            let _ = failed.send_blocking(Update::Failed(format!("Dictation could not start: {e}")));
        }
        Dictation { control, updates: rx }
    }

    /// Where its [`Update`]s arrive.
    pub fn updates(&self) -> async_channel::Receiver<Update> {
        self.updates.clone()
    }

    /// Stops listening; what was heard is turned into text.
    pub fn stop(&self) {
        let _ = self.control.compare_exchange(RUN, STOP, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Stops listening, or Whisper, and drops what was heard: no more
    /// updates come.
    pub fn cancel(&self) {
        self.control.store(CANCEL, Ordering::Release);
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Runs a dictation's `work`. Should it panic (the sound library does on
/// some failures of the system's sound service), the dictation fails rather
/// than leave whoever follows it waiting for news that never comes.
fn or_say_it_failed(tx: &async_channel::Sender<Update>, work: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        let _ = tx.send_blocking(Update::Failed("Dictation stopped unexpectedly".into()));
    }
}

fn run(options: Options, control: &Arc<AtomicU8>, tx: &async_channel::Sender<Update>) {
    let send = |u: Update| {
        let _ = tx.send_blocking(u);
    };
    let Some(model) = options.model.installed() else {
        send(Update::Failed("The speech model isn't downloaded yet".into()));
        return;
    };
    let report = |level, heard| send(Update::Level { level, heard });
    let heard = match mic::listen(options.microphone.as_ref(), options.stop_after, control, &report) {
        Ok(Some(heard)) => heard,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(error = %e, "dictation could not listen");
            send(Update::Failed(e));
            return;
        }
    };
    if heard.silent_input() {
        send(Update::Failed(mic::SILENT_INPUT.into()));
        return;
    }
    let Some(speech) = heard.into_speech() else {
        send(Update::Text(String::new()));
        return;
    };
    send(Update::Transcribing);
    match transcribe::text(&model, options.model, &speech, control) {
        Ok(Some(text)) => send(Update::Text(text)),
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(error = %e, "dictation could not transcribe");
            send(Update::Failed(e));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dictation_that_panics_says_it_failed() {
        let (tx, rx) = async_channel::unbounded();
        or_say_it_failed(&tx, || panic!("the sound service went away"));
        assert_eq!(rx.try_recv(), Ok(Update::Failed("Dictation stopped unexpectedly".into())));

        or_say_it_failed(&tx, || {});
        assert!(rx.try_recv().is_err(), "nothing more to say when it went well");
    }
}
