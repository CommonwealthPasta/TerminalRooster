//! Listening to the default microphone, until told to stop or the
//! [`Listener`] says the user is done.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use super::listen::{Listener, State};
use super::{CANCEL, STOP};

/// How often the meter hears how loud it is.
const REPORT_EVERY: Duration = Duration::from_millis(80);

/// Said when the microphone sent nothing but exact zeros.
pub(super) const SILENT_INPUT: &str = if cfg!(windows) {
    "The microphone sends only silence. Is it muted, or are desktop apps kept from it in Windows' privacy \
     settings (Privacy & security > Microphone)?"
} else {
    "The microphone sends only silence. Is it muted?"
};

/// Listens until stopped (or done), reporting how loud it is and whether
/// speech was heard. `None` if cancelled.
pub(super) fn listen(
    stop_after: Option<Duration>,
    control: &Arc<AtomicU8>,
    report: &dyn Fn(f32, bool),
) -> Result<Option<Listener>, String> {
    let device = cpal::default_host().default_input_device().ok_or("No microphone was found")?;
    let config = device.default_input_config().map_err(|e| cant_use(&e))?;
    tracing::debug!(
        device = ?device.description().map(|d| d.name().to_owned()).ok(),
        ?config,
        "dictation listens"
    );
    let channels = usize::from(config.channels().max(1));
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let failed: Arc<Mutex<Option<String>>> = Arc::default();
    let stream = {
        let failed = failed.clone();
        let on_error = move |e: cpal::Error| {
            failed.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(|| e.to_string());
        };
        let format = config.sample_format();
        let config = config.config();
        match format {
            SampleFormat::F32 => build::<f32>(&device, config, channels, tx, on_error),
            SampleFormat::F64 => build::<f64>(&device, config, channels, tx, on_error),
            SampleFormat::I8 => build::<i8>(&device, config, channels, tx, on_error),
            SampleFormat::I16 => build::<i16>(&device, config, channels, tx, on_error),
            SampleFormat::I32 => build::<i32>(&device, config, channels, tx, on_error),
            SampleFormat::U8 => build::<u8>(&device, config, channels, tx, on_error),
            SampleFormat::U16 => build::<u16>(&device, config, channels, tx, on_error),
            SampleFormat::U32 => build::<u32>(&device, config, channels, tx, on_error),
            other => return Err(format!("The microphone's sound format ({other}) isn't supported")),
        }
        .map_err(|e| cant_use(&e))?
    };
    stream.play().map_err(|e| cant_use(&e))?;

    let mut listener = Listener::new(config.sample_rate(), stop_after);
    let mut reported = Instant::now();
    loop {
        match control.load(Ordering::Acquire) {
            CANCEL => return Ok(None),
            STOP => break,
            _ => {}
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                if listener.feed(&chunk) == State::Done {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("The microphone stopped working".into()),
        }
        if let Some(e) = failed.lock().unwrap_or_else(|p| p.into_inner()).take() {
            return Err(format!("The microphone stopped working: {e}"));
        }
        if reported.elapsed() >= REPORT_EVERY {
            report(listener.level(), listener.heard());
            reported = Instant::now();
        }
    }
    drop(stream);
    // What came in before the stream stopped still counts.
    for chunk in rx.try_iter() {
        listener.feed(&chunk);
    }
    Ok(Some(listener))
}

/// An input stream sending its sound, mixed down to one channel, to `tx`.
fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    tx: mpsc::Sender<Vec<f32>>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let mono = data
                .chunks(channels)
                .map(|frame| frame.iter().map(|&s| f32::from_sample_(s)).sum::<f32>() / frame.len() as f32)
                .collect();
            let _ = tx.send(mono);
        },
        on_error,
        None,
    )
}

fn cant_use(e: &impl std::fmt::Display) -> String {
    let hint = if cfg!(windows) {
        " If it is blocked, allow desktop apps to use it in Windows' privacy settings (Privacy & security > \
         Microphone)."
    } else {
        ""
    };
    format!("The microphone can't be used: {e}.{hint}")
}
