//! Speech to text with Whisper.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use super::{CANCEL, Model};

/// Turns `speech` (16 kHz mono) into text with the model in `file`. `None`
/// if cancelled meanwhile.
pub(super) fn text(
    file: &Path,
    model: Model,
    speech: &[f32],
    control: &Arc<AtomicU8>,
) -> Result<Option<String>, String> {
    // whisper.cpp's messages go to the log instead of stderr.
    whisper_rs::install_logging_hooks();
    let context = WhisperContext::new_with_params(file, WhisperContextParameters::default())
        .map_err(|e| format!("The speech model can't be loaded: {e}"))?;
    let mut state = context.create_state().map_err(|e| format!("Whisper can't start: {e}"))?;

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some(model.language()));
    // More threads than this barely help (measured on a 32-thread CPU).
    params.set_n_threads(std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) as i32);
    params.set_no_context(true);
    params.set_suppress_nst(true);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    let abort = control.clone();
    params.set_abort_callback_safe(move || abort.load(Ordering::Acquire) == CANCEL);

    let started = std::time::Instant::now();
    let result = state.full(params, speech);
    if control.load(Ordering::Acquire) == CANCEL {
        return Ok(None);
    }
    result.map_err(|e| format!("Whisper failed: {e}"))?;
    let raw: String = state.as_iter().filter_map(|s| s.to_str_lossy().ok().map(|t| t.into_owned())).collect();
    tracing::debug!(
        took = ?started.elapsed(),
        seconds = speech.len() as f32 / super::listen::RATE as f32,
        "dictation transcribed"
    );
    Ok(Some(clean(&raw)))
}

/// Whisper's text without the sounds it notes, such as "[BLANK_AUDIO]" or
/// "(keyboard clicking)", on one line.
pub(super) fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut closing: Option<char> = None;
    for c in raw.chars() {
        match (closing, c) {
            (None, '[') => closing = Some(']'),
            (None, '(') => closing = Some(')'),
            (Some(end), c) if c == end => closing = None,
            (Some(_), _) => {}
            (None, c) => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn noted_sounds_are_left_out() {
        assert_eq!(clean(" Run the tests."), "Run the tests.");
        assert_eq!(clean(" [BLANK_AUDIO]"), "");
        assert_eq!(clean(" (machine whirring)"), "");
        assert_eq!(clean(" So [MUSIC] fix the build (coughs) please."), "So fix the build please.");
        assert_eq!(clean(" One sentence.\n Another one."), "One sentence. Another one.");
        assert_eq!(clean("left (open"), "left", "an unclosed note runs to the end");
    }
}
