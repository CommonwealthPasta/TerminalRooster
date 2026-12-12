//! Decode music directly from disk, keeping just the peaks for the display.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::time::Duration;

use rodio::{Decoder, Source};

use super::Info;

pub(super) fn decoder(path: &Path, from: Duration) -> Result<Decoder<BufReader<File>>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut source = Decoder::try_from(file).map_err(|e| format!("can't decode this audio file ({e})"))?;
    if !from.is_zero() {
        source.try_seek(from).map_err(|e| format!("can't seek in this file ({e})"))?;
    }
    Ok(source)
}

pub(super) fn probe(path: &Path) -> Result<Info, String> {
    let mut source = decoder(path, Duration::ZERO)?;
    source.next().ok_or("no audio samples")?;
    Ok(Info {
        duration: source.total_duration(),
        channels: source.channels().get(),
        rate: source.sample_rate().get(),
        video: None,
        copy: None,
    })
}

const COLUMNS: usize = 8192;

#[derive(Debug)]
pub struct Waveform {
    pub(super) duration: Duration,
    pub(super) peaks: Vec<(f32, f32)>,
}

pub(super) fn waveform(path: &Path, closed: impl Fn() -> bool) -> Result<Waveform, String> {
    let source = decoder(path, Duration::ZERO)?;
    let per_second = f64::from(source.sample_rate().get()) * f64::from(source.channels().get());
    let mut peaks = Vec::with_capacity(COLUMNS);
    let mut samples = 0u64;
    let mut width = u64::from(source.channels().get());
    for sample in source {
        if samples.is_multiple_of(16384) && closed() {
            return Err("the tab was closed".into());
        }
        if samples.is_multiple_of(width) {
            // A file may have no duration in its header, or have it wrong.
            // Double the width of every column as needed, retaining both
            // polarities of even the shortest transients.
            if peaks.len() == COLUMNS {
                for i in 0..COLUMNS / 2 {
                    peaks[i] = combine(peaks[2 * i], peaks[2 * i + 1]);
                }
                peaks.truncate(COLUMNS / 2);
                width *= 2;
            }
            peaks.push((0.0, 0.0));
        }
        let peak = peaks.last_mut().unwrap();
        *peak = combine(*peak, (sample, sample));
        samples += 1;
    }
    if samples == 0 {
        return Err("no audio samples".into());
    }
    Ok(Waveform { duration: Duration::from_secs_f64(samples as f64 / per_second), peaks })
}

pub(super) fn combine(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0.min(b.0), a.1.max(b.1))
}

/// Peak amplitude of the same interleaved samples going to the speakers.
/// Mono uses one meter. For surround material show the front pair.
pub(super) fn levels(samples: &[f32], channels: u16) -> [f32; 2] {
    let mut levels = [0f32; 2];
    for frame in samples.chunks_exact(usize::from(channels)) {
        for (level, sample) in levels.iter_mut().zip(frame) {
            *level = level.max(sample.abs());
        }
    }
    levels
}
