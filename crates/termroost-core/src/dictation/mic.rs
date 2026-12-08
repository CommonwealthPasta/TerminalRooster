//! Listening to a microphone (the system's default one, or one picked from
//! [`microphones`]), until told to stop or the [`Listener`] says the user is
//! done.

use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, I24, SampleFormat, SizedSample, U24};
use serde::{Deserialize, Serialize};

use super::listen::{Listener, State};
use super::{CANCEL, STOP};

/// A microphone of this computer.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Microphone {
    /// What the system's sound service knows it by. It stays the same over
    /// restarts, and while the microphone is unplugged.
    pub id: String,
    /// Its name, as the system shows it. Two of one make may share it.
    pub name: String,
}

impl Microphone {
    /// Where among `connected` this one is: the one with its id, or else
    /// the one with its name (a microphone plugged in elsewhere may come
    /// back under a new id).
    pub fn position_in<'a>(&self, connected: impl Iterator<Item = &'a Microphone> + Clone) -> Option<usize> {
        connected.clone().position(|m| m.id == self.id).or_else(|| connected.clone().position(|m| m.name == self.name))
    }
}

/// The microphones connected now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Microphones {
    pub connected: Vec<Microphone>,
    /// The one the system uses when none is picked.
    pub default: Option<Microphone>,
}

/// Looks for the microphones. The system's sound service is asked, which
/// may take a moment, and may fail.
pub fn microphones() -> Result<Microphones, String> {
    let host = cpal::default_host();
    let connected = inputs(&host)?.into_iter().map(|(_, mic)| mic).collect();
    let default = host.default_input_device().and_then(|d| microphone(&d));
    Ok(Microphones { connected, default })
}

/// The devices to offer, each with what the user knows it by.
fn inputs(host: &cpal::Host) -> Result<Vec<(cpal::Device, Microphone)>, String> {
    // On Windows cpal readies a thread for the sound service (COM) when
    // asked for the default device, but not when asked for all of them.
    let _ = host.default_input_device();
    let devices = host.input_devices().map_err(|e| format!("The microphones can't be listed: {e}"))?;
    Ok(devices.filter_map(|d| microphone(&d).filter(|mic| listed(&mic.id)).map(|mic| (d, mic))).collect())
}

fn microphone(device: &cpal::Device) -> Option<Microphone> {
    let id = device.id().ok()?.to_string();
    let name = device.description().ok()?.name().to_owned();
    Some(Microphone { id, name })
}

/// Whether the device the sound service knows as `id` is one to offer.
///
/// ALSA knows one sound card by many names (`hw`, `plughw`, `sysdefault`,
/// `front`, `dsnoop`…), each both by the card's name and by its number,
/// which another card may have after a restart; and it lists devices that
/// are no microphone. Of all those only one per microphone is offered: the
/// card by its name, through ALSA's conversions (`plughw`), so that any
/// sound format of the card will do. Other sound services list each
/// microphone once.
fn listed(id: &str) -> bool {
    let Some(alsa) = id.strip_prefix("alsa:") else { return true };
    let card = alsa.strip_prefix("plughw:CARD=").map(|rest| rest.split(',').next().unwrap_or_default());
    card.is_some_and(|card| !card.is_empty() && !card.chars().all(|c| c.is_ascii_digit()))
}

/// The device of `wanted`, if it is connected.
fn device_of(host: &cpal::Host, wanted: &Microphone) -> Result<Option<cpal::Device>, String> {
    let mut found = inputs(host)?;
    let at = wanted.position_in(found.iter().map(|(_, mic)| mic));
    Ok(at.map(|at| found.swap_remove(at).0))
}

/// How often the meter hears how loud it is.
const REPORT_EVERY: Duration = Duration::from_millis(80);

/// Said when the microphone sent nothing but exact zeros.
pub(super) const SILENT_INPUT: &str = if cfg!(windows) {
    "The microphone sends only silence. Is it muted, or are desktop apps kept from it in Windows' privacy \
     settings (Privacy & security > Microphone)?"
} else {
    "The microphone sends only silence. Is it muted?"
};

/// Listens to `microphone` (`None`: the system's default one) until stopped
/// (or done), reporting how loud it is and whether speech was heard. `None`
/// if cancelled.
pub(super) fn listen(
    microphone: Option<&Microphone>,
    stop_after: Option<Duration>,
    control: &Arc<AtomicU8>,
    report: &dyn Fn(f32, bool),
) -> Result<Option<Listener>, String> {
    let host = cpal::default_host();
    let device = match microphone {
        // Not the default one in its place: that may be the very one the
        // user picked against.
        Some(wanted) => {
            device_of(&host, wanted)?.ok_or_else(|| format!("The microphone “{}” isn't connected", wanted.name))?
        }
        None => host.default_input_device().ok_or("No microphone was found")?,
    };
    let config = device.default_input_config().map_err(|e| cant_use(&e))?;
    tracing::debug!(
        device = ?device.description().map(|d| d.name().to_owned()).ok(),
        ?config,
        "dictation listens"
    );
    let channels = usize::from(config.channels().max(1));
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let failed: Arc<Mutex<Option<String>>> = Arc::default();
    let glitches = Arc::new(AtomicU32::new(0));
    let stream = {
        let failed = failed.clone();
        let glitches = glitches.clone();
        let on_error = move |e: cpal::Error| {
            if goes_on(e.kind()) {
                glitches.fetch_add(1, Ordering::Relaxed);
                return;
            }
            failed.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(|| e.to_string());
        };
        let format = config.sample_format();
        let config = config.config();
        match format {
            SampleFormat::F32 => build::<f32>(&device, config, channels, tx, on_error),
            SampleFormat::F64 => build::<f64>(&device, config, channels, tx, on_error),
            SampleFormat::I8 => build::<i8>(&device, config, channels, tx, on_error),
            SampleFormat::I16 => build::<i16>(&device, config, channels, tx, on_error),
            SampleFormat::I24 => build::<I24>(&device, config, channels, tx, on_error),
            SampleFormat::I32 => build::<i32>(&device, config, channels, tx, on_error),
            SampleFormat::I64 => build::<i64>(&device, config, channels, tx, on_error),
            SampleFormat::U8 => build::<u8>(&device, config, channels, tx, on_error),
            SampleFormat::U16 => build::<u16>(&device, config, channels, tx, on_error),
            SampleFormat::U24 => build::<U24>(&device, config, channels, tx, on_error),
            SampleFormat::U32 => build::<u32>(&device, config, channels, tx, on_error),
            SampleFormat::U64 => build::<u64>(&device, config, channels, tx, on_error),
            other => return Err(format!("The microphone's sound format ({other}) isn't supported")),
        }
        .map_err(|e| cant_use(&e))?
    };
    stream.play().map_err(|e| cant_use(&e))?;

    let mut listener = Listener::new(config.sample_rate(), stop_after);
    let stopped = hear(&rx, &failed, &mut listener, control, report, PATIENCE)?;
    drop(stream);
    let glitches = glitches.load(Ordering::Relaxed);
    if glitches > 0 {
        tracing::debug!(glitches, "dictation's microphone reported trouble it went on after");
    }
    if !stopped {
        return Ok(None);
    }
    // What came in before the stream stopped still counts.
    for chunk in rx.try_iter() {
        listener.feed(&chunk);
    }
    Ok(Some(listener))
}

/// How long a stream may send nothing before it counts as stopped. A
/// working one sends sound many times a second; one whose microphone was
/// unplugged doesn't always say so.
const PATIENCE: Duration = Duration::from_secs(5);

/// Feeds `listener` what a stream sends over `rx`, until stopped or done
/// (`true`) or cancelled (`false`). The stream has stopped working when it
/// says so (`failed`), when it is gone, or when it has sent nothing for
/// `patience`.
fn hear(
    rx: &mpsc::Receiver<Vec<f32>>,
    failed: &Mutex<Option<String>>,
    listener: &mut Listener,
    control: &AtomicU8,
    report: &dyn Fn(f32, bool),
    patience: Duration,
) -> Result<bool, String> {
    let why = || failed.lock().unwrap_or_else(|p| p.into_inner()).take();
    let stopped_working = |why: Option<String>| match why {
        Some(why) => format!("The microphone stopped working: {why}"),
        None => "The microphone stopped working".to_owned(),
    };
    let mut reported = Instant::now();
    let mut heard = Instant::now();
    loop {
        match control.load(Ordering::Acquire) {
            CANCEL => return Ok(false),
            STOP => return Ok(true),
            _ => {}
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                heard = Instant::now();
                if listener.feed(&chunk) == State::Done {
                    return Ok(true);
                }
            }
            Err(RecvTimeoutError::Timeout) if heard.elapsed() < patience => {}
            // Quiet for too long, or gone: with what it last said, if anything.
            Err(_) => return Err(stopped_working(why())),
        }
        if let Some(why) = why() {
            return Err(stopped_working(Some(why)));
        }
        if reported.elapsed() >= REPORT_EVERY {
            report(listener.level(), listener.heard());
            reported = Instant::now();
        }
    }
}

/// Whether a stream goes on after reporting `trouble`: sound was lost for a
/// moment (some microphones say so as they start), its thread got no
/// priority, or the system's default microphone changed. On that last one
/// some systems move the stream along (`DeviceChanged`) and Windows leaves
/// it on the microphone it has (`StreamInvalidated`): either way it listens
/// on, and [`hear`] notices if that microphone is the one that went.
fn goes_on(trouble: ErrorKind) -> bool {
    use ErrorKind::{DeviceChanged, RealtimeDenied, StreamInvalidated, Xrun};
    matches!(trouble, Xrun | RealtimeDenied | DeviceChanged | StreamInvalidated)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mic(id: &str, name: &str) -> Microphone {
        Microphone { id: id.into(), name: name.into() }
    }

    /// What [`hear`] makes of a stream, with `patience` for its silence.
    fn heard(
        rx: &mpsc::Receiver<Vec<f32>>,
        failed: Option<&str>,
        control: &AtomicU8,
        patience: Duration,
    ) -> Result<bool, String> {
        let failed = Mutex::new(failed.map(str::to_owned));
        hear(rx, &failed, &mut Listener::new(16_000, None), control, &|_, _| {}, patience)
    }

    #[test]
    fn a_stream_that_sends_nothing_has_stopped_working() {
        // Its thread lives on (the sender is kept), as when a picked
        // microphone is unplugged.
        let (_tx, rx) = mpsc::channel();
        let control = AtomicU8::new(super::super::RUN);
        let patience = Duration::from_millis(150);
        let started = Instant::now();
        assert_eq!(heard(&rx, None, &control, patience), Err("The microphone stopped working".to_owned()));
        assert!(started.elapsed() >= patience, "not before its patience is over");
    }

    #[test]
    fn a_stream_that_is_gone_says_why() {
        let (tx, rx) = mpsc::channel();
        drop(tx);
        let control = AtomicU8::new(super::super::RUN);
        let stopped = heard(&rx, Some("unplugged"), &control, Duration::from_secs(60));
        assert_eq!(stopped, Err("The microphone stopped working: unplugged".to_owned()));
    }

    #[test]
    fn sound_keeps_it_listening_until_it_is_stopped() {
        let (tx, rx) = mpsc::channel();
        let control = Arc::new(AtomicU8::new(super::super::RUN));
        let patience = Duration::from_millis(400);
        let source = {
            let control = control.clone();
            std::thread::spawn(move || {
                // For three times its patience: each piece of sound renews it.
                let started = Instant::now();
                while started.elapsed() < patience * 3 {
                    let _ = tx.send(vec![0.0; 160]);
                    std::thread::sleep(Duration::from_millis(20));
                }
                control.store(STOP, Ordering::Release);
                // The stream is still there when listening ends.
                std::thread::sleep(Duration::from_millis(200));
            })
        };
        assert_eq!(heard(&rx, None, &control, patience), Ok(true));
        source.join().unwrap();

        control.store(CANCEL, Ordering::Release);
        assert_eq!(heard(&rx, None, &control, patience), Ok(false), "cancelled");
    }

    #[test]
    fn a_default_microphone_change_is_not_the_end() {
        assert!(goes_on(ErrorKind::Xrun) && goes_on(ErrorKind::StreamInvalidated) && goes_on(ErrorKind::DeviceChanged));
        assert!(!goes_on(ErrorKind::DeviceNotAvailable) && !goes_on(ErrorKind::PermissionDenied));
    }

    #[test]
    fn alsa_offers_each_sound_card_once_by_its_name() {
        let offered =
            ["alsa:plughw:CARD=PCH,DEV=0", "alsa:plughw:CARD=Device_1,DEV=0", "wasapi:{0.0.1.00000000}.{00e3}"];
        assert!(offered.into_iter().all(listed));
        let left_out = [
            "alsa:plughw:CARD=0,DEV=0", // by a number that changes
            "alsa:hw:CARD=PCH,DEV=0",   // without conversions
            "alsa:sysdefault:CARD=PCH",
            "alsa:dsnoop:CARD=PCH,DEV=0",
            "alsa:default",
            "alsa:null",
        ];
        assert!(!left_out.into_iter().any(listed));
    }

    #[test]
    fn a_microphone_is_found_by_its_id_or_else_by_its_name() {
        let connected = [mic("wasapi:a", "Webcam"), mic("wasapi:b", "Headset"), mic("wasapi:c", "Webcam")];
        let position = |wanted: Microphone| wanted.position_in(connected.iter());
        assert_eq!(position(mic("wasapi:c", "Webcam")), Some(2), "its id, though another has its name");
        assert_eq!(position(mic("wasapi:b", "Renamed since")), Some(1));
        assert_eq!(position(mic("wasapi:old", "Headset")), Some(1), "back under a new id");
        assert_eq!(position(mic("wasapi:old", "Unplugged")), None);
    }
}
