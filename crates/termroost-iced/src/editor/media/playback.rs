//! One playback worker at a time. A monotonic clock paces the frames,
//! waiting if the sound device falls behind. I/O and decoding stay off both
//! the window thread and the device's audio callback.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender, TryRecvError};
use iced::widget::image;
use rodio::{DeviceSinkBuilder, Player, Source, buffer::SamplesBuffer};

use super::{DocId, Info, Workers, audio, video};

pub(super) const FPS: u32 = 30;
const BUFFER: usize = 4;

pub(super) enum Event {
    Frame { position: Duration, levels: [f32; 2], picture: Option<image::Handle> },
    Preview(image::Handle),
    Warning(String),
    Failed(String),
    End,
}

pub(crate) struct Playback {
    pub(super) id: DocId,
    pub(super) preview: bool,
    volume: Arc<AtomicU32>,
    events: Option<Receiver<Event>>,
    cancel: video::Cancel,
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.cancel.stop();
    }
}

impl Playback {
    pub(super) fn new(id: DocId, preview: bool) -> Self {
        Self { id, preview, volume: Arc::default(), events: None, cancel: video::Cancel::default() }
    }

    pub(super) fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn started(&self) -> bool {
        self.events.is_some()
    }

    pub(super) fn start(&mut self, path: PathBuf, info: Info, from: Duration, volume: f32, workers: Workers) {
        self.set_volume(volume);
        let volume = self.volume.clone();
        let preview = self.preview;
        let (tx, rx) = async_channel::bounded(2);
        self.events = Some(rx);
        let cancel = self.cancel.clone();
        thread::spawn(move || {
            let result = workers.run(|_| play(info.source(&path), &info, from, preview, &volume, &tx, &cancel));
            let _ = tx.send_blocking(result.unwrap_or_else(Event::Failed));
        });
    }

    pub(super) fn next(&self) -> Option<Event> {
        let events = self.events.as_ref()?;
        match events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Closed) => Some(Event::Failed("Playback stopped unexpectedly.".into())),
        }
    }
}

fn play(
    path: &Path,
    info: &Info,
    from: Duration,
    preview: bool,
    volume: &AtomicU32,
    tx: &Sender<Event>,
    cancel: &video::Cancel,
) -> Result<Event, String> {
    if cancel.stopped() {
        return Ok(Event::End);
    }
    if preview
        && let Some(size) = info.video
        && Some(from) == info.duration
    {
        return video::Pipe::last_picture(path, from, size, cancel).map(Event::Preview);
    }
    let mut pictures = info.video.map(|size| video::Pipe::pictures(path, from, size, cancel)).transpose()?;
    let mut last_picture = None;
    let mut music = if info.video.is_none() {
        let source = audio::decoder(path, from)?;
        if source.sample_rate().get() != info.rate || source.channels().get() != info.channels {
            return Err("Audio format changed on disk. Close and reopen the file to refresh the waveform.".into());
        }
        Some(source)
    } else {
        None
    };
    let mut sound = if !preview && info.video.is_some() && info.channels > 0 {
        Some(video::Pipe::sound(path, from, cancel)?)
    } else {
        None
    };
    let mut sink = if !preview && info.channels > 0 {
        match DeviceSinkBuilder::open_default_sink() {
            Ok(device) => Some(device),
            Err(e) if pictures.is_some() => {
                let _ = tx.try_send(Event::Warning(format!("Playing without sound. Can't open audio output: {e}")));
                None
            }
            Err(e) => return Err(format!("Can't open audio output: {e}")),
        }
    } else {
        None
    };
    let player = sink.as_mut().map(|device| {
        device.log_on_drop(false);
        Player::connect_new(device.mixer())
    });
    let mut queued = VecDeque::new();
    let mut start: Option<Instant> = None;
    let mut last_progress = Instant::now();
    let mut frame = 0u64;
    let mut done = false;
    while !tx.is_closed() {
        let mut pending = 0;
        if let Some(player) = &player {
            player.set_volume(f32::from_bits(volume.load(Ordering::Relaxed)));
            pending = player.len().saturating_sub(1);
        }
        let elapsed = Duration::from_secs_f64(frame as f64 / f64::from(FPS));
        let now = start.map_or(Duration::ZERO, |clock| clock.elapsed());
        // Devices ask for samples in bursts, sometimes several frames ahead
        // of when they will sound. Hold each picture and its meter readings
        // until their time, even on a device that consumes audio instantly.
        while queued.len() > pending && queued.front().is_some_and(|(at, _)| *at <= now) {
            let (_, event) = queued.pop_front().unwrap();
            let _ = tx.force_send(event);
        }
        if done && now >= elapsed && player.as_ref().is_none_or(Player::empty) {
            break;
        }
        if done || queued.len() >= BUFFER {
            if last_progress.elapsed() > Duration::from_secs(5) {
                return Err("Audio output stopped responding.".into());
            }
            thread::sleep(Duration::from_millis(4));
            continue;
        }
        let mut picture = None;
        if let (Some(pipe), Some(size)) = (&mut pictures, info.video) {
            picture = pipe.frame(size)?;
            if picture.is_none() {
                pictures = None;
                if frame == 0 {
                    picture = Some(video::Pipe::last_picture(path, from, size, cancel)?);
                }
            }
            if preview && let Some(image) = picture {
                return Ok(Event::Preview(image));
            }
        }
        let mut samples = if let Some(music) = &mut music {
            // Count from the start to avoid rounding drift for odd rates.
            let at = |i: u64| i * u64::from(info.rate) / u64::from(FPS);
            let count = (at(frame + 1) - at(frame)) * u64::from(info.channels);
            music.by_ref().take(count as usize).collect()
        } else if let Some(pipe) = &mut sound {
            let samples = pipe.samples()?;
            if samples.is_empty() {
                sound = None;
            }
            samples
        } else {
            Vec::new()
        };
        // Either stream can outlast the other. Keep sending the same handle
        // with the trailing audio, even if the UI skipped the final frame.
        if picture.is_none() && samples.is_empty() {
            done = true;
            continue;
        }
        if picture.is_some() {
            last_picture = picture;
            if info.channels > 0 {
                samples.resize((video::RATE / FPS * 2) as usize, 0.0);
            }
        }
        let levels = if samples.is_empty() { [0.0; 2] } else { audio::levels(&samples, info.channels) };
        let event = Event::Frame { position: from + elapsed, levels, picture: last_picture.clone() };
        start.get_or_insert_with(Instant::now);
        if let Some(player) = &player {
            player.append(SamplesBuffer::new(
                info.channels.try_into().unwrap(),
                info.rate.try_into().unwrap(),
                samples,
            ));
        }
        queued.push_back((elapsed, event));
        last_progress = Instant::now();
        frame += 1;
    }
    Ok(Event::End)
}

#[cfg(all(test, unix))]
#[test]
fn dropping_playback_interrupts_a_blocked_decoder() {
    use std::process::{Command, Stdio};
    let playback = Playback::new(DocId(1), false);
    // Stand in for FFmpeg with a child that holds the pipe open indefinitely.
    let mut child = Command::new("sleep");
    child.arg("30").stdout(Stdio::piped());
    let mut pipe = video::Pipe::spawn(&mut child, &playback.cancel).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || {
        let result = pipe.samples();
        drop(pipe);
        tx.send(result).unwrap();
    });
    thread::sleep(Duration::from_millis(30));
    drop(playback);
    assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap().is_err());
    reader.join().unwrap();
}
