//! From microphone samples to speech: brings them to the 16 kHz Whisper
//! takes, and tells speech from quiet by how loud it is, to know when the
//! user is done talking.

use std::time::Duration;

/// Whisper's sample rate.
pub(super) const RATE: usize = 16_000;
/// Loudness is judged per frame of 30 ms.
const FRAME: usize = RATE * 30 / 1000;
/// Quieter than this is never speech (RMS; -50 dBFS).
const MIN_SPEECH: f32 = 0.003;
/// Speech is at least this much louder than the background (RMS ratio, 12 dB).
const OVER_BACKGROUND: f32 = 4.0;
/// Loud frames in a row before it counts as speech (90 ms), so a click or
/// a bump of the desk doesn't.
const SPEECH_RUN: usize = 3;
/// Quiet kept on each side of the speech handed to Whisper.
const MARGIN: usize = RATE / 2;
/// When stopping on quiet: how long to wait for the user to start talking.
const WAIT_FOR_SPEECH: Duration = Duration::from_secs(20);
/// Listening stops after this long, whatever happens.
const LONGEST: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Listening,
    /// The user was quiet long enough, or it went on too long.
    Done,
}

/// Takes in what the microphone hears and keeps it, at Whisper's rate.
pub(super) struct Listener {
    resampler: Resampler,
    samples: Vec<f32>,
    /// How many of `samples` were judged.
    judged: usize,
    /// How loud the room is without speech (RMS); `None` before the first frame.
    background: Option<f32>,
    /// Loud frames in a row, up to the last one judged.
    loud_run: usize,
    /// Where the speech starts in `samples`; `None` until some is heard.
    speech_start: Option<usize>,
    /// Where the last loud frame ends in `samples`.
    last_loud: usize,
    /// How loud the last frame was, from 0 to 1.
    level: f32,
    /// Nothing but exact zeros came in so far.
    silent_input: bool,
    /// Quiet after speech that ends listening, in samples.
    stop_after: Option<usize>,
}

impl Listener {
    /// `rate` is the microphone's sample rate.
    pub(super) fn new(rate: u32, stop_after: Option<Duration>) -> Listener {
        Listener {
            resampler: Resampler::new(rate),
            samples: Vec::new(),
            judged: 0,
            background: None,
            loud_run: 0,
            speech_start: None,
            last_loud: 0,
            level: 0.0,
            silent_input: true,
            stop_after: stop_after.map(samples_in),
        }
    }

    /// Takes in mono samples at the microphone's rate.
    pub(super) fn feed(&mut self, mono: &[f32]) -> State {
        if self.silent_input && mono.iter().any(|&s| s != 0.0) {
            self.silent_input = false;
        }
        self.resampler.push(mono, &mut self.samples);
        while self.judged + FRAME <= self.samples.len() {
            let frame = &self.samples[self.judged..self.judged + FRAME];
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt();
            self.judge(rms);
            self.judged += FRAME;
        }
        self.state()
    }

    /// Weighs one frame, `rms` loud, whose samples start at `self.judged`.
    fn judge(&mut self, rms: f32) {
        // -60 dBFS shows as nothing, full scale as everything.
        self.level = ((20.0 * rms.max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
        let background = *self.background.get_or_insert(MIN_SPEECH / OVER_BACKGROUND);
        let loud = rms > (background * OVER_BACKGROUND).max(MIN_SPEECH);
        // The background follows quiet quickly, and loud sound only very
        // slowly, so speech doesn't become the background, yet a fan that
        // starts up eventually does.
        let follow = match (rms < background, loud) {
            (true, _) => 0.5,
            (false, false) => 0.05,
            (false, true) => 0.0005,
        };
        self.background = Some(background + (rms - background) * follow);
        if !loud {
            self.loud_run = 0;
            return;
        }
        self.loud_run += 1;
        let end = self.judged + FRAME;
        if self.speech_start.is_none() && self.loud_run >= SPEECH_RUN {
            self.speech_start = Some(end - SPEECH_RUN * FRAME);
        }
        if self.speech_start.is_some() {
            self.last_loud = end;
        }
    }

    fn state(&self) -> State {
        let len = self.samples.len();
        if len >= samples_in(LONGEST) {
            return State::Done;
        }
        match (self.stop_after, self.speech_start) {
            (Some(quiet), Some(_)) if len - self.last_loud >= quiet => State::Done,
            (Some(_), None) if len >= samples_in(WAIT_FOR_SPEECH) => State::Done,
            _ => State::Listening,
        }
    }

    /// How loud the microphone is now, from 0 to 1.
    pub(super) fn level(&self) -> f32 {
        self.level
    }

    /// Whether speech was heard.
    pub(super) fn heard(&self) -> bool {
        self.speech_start.is_some()
    }

    /// Whether the microphone sent nothing but exact zeros, as a muted or
    /// blocked one does (a working one always hears a little noise).
    pub(super) fn silent_input(&self) -> bool {
        self.silent_input
    }

    /// The speech, at 16 kHz, with a little quiet around it; `None` when
    /// none was heard.
    pub(super) fn into_speech(mut self) -> Option<Vec<f32>> {
        let start = self.speech_start?.saturating_sub(MARGIN);
        let end = (self.last_loud + MARGIN).min(self.samples.len());
        self.samples.truncate(end);
        self.samples.drain(..start);
        Some(self.samples)
    }
}

fn samples_in(d: Duration) -> usize {
    (d.as_secs_f64() * RATE as f64) as usize
}

/// Brings samples to [`RATE`]: each output sample is the mean of the input
/// samples around it, which also keeps out most of what is too high to
/// keep. Plenty for speech.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output sample is centered, in `pending`.
    at: f64,
    /// Input samples not fully used yet.
    pending: Vec<f32>,
}

impl Resampler {
    fn new(rate: u32) -> Resampler {
        let step = f64::from(rate.max(1)) / RATE as f64;
        Resampler { step, at: ((step - 1.0) / 2.0).max(0.0), pending: Vec::new() }
    }

    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.pending.extend_from_slice(input);
        let half = self.step / 2.0;
        // `at + half` is above 0, so there is at least one sample to take.
        while self.at + half <= self.pending.len() as f64 {
            let to = ((self.at + half + 0.5) as usize).clamp(1, self.pending.len());
            let from = ((self.at - half + 0.5).max(0.0) as usize).min(to - 1);
            let window = &self.pending[from..to];
            out.push(window.iter().sum::<f32>() / window.len() as f32);
            self.at += self.step;
        }
        let used = ((self.at - half).floor().max(0.0) as usize).min(self.pending.len());
        self.pending.drain(..used);
        self.at -= used as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, secs: f32, freq: f32, amp: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n).map(|i| amp * (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin()).collect()
    }

    /// Faint noise, the same every run.
    fn hiss(rate: u32, secs: f32, amp: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        let mut x: u32 = 0x9e37_79b9;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                amp * (x as f32 / u32::MAX as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    fn feed_all(l: &mut Listener, samples: &[f32], chunk: usize) -> State {
        let mut state = State::Listening;
        for c in samples.chunks(chunk) {
            state = l.feed(c);
            if state == State::Done {
                break;
            }
        }
        state
    }

    #[test]
    fn rates_are_brought_to_16_khz() {
        for rate in [16_000, 44_100, 48_000, 8_000] {
            let mut r = Resampler::new(rate);
            let mut out = Vec::new();
            // In uneven chunks, as a microphone sends them.
            for c in tone(rate, 2.0, 440.0, 0.5).chunks(441) {
                r.push(c, &mut out);
            }
            let expected = 2 * RATE;
            assert!(out.len().abs_diff(expected) <= 2, "{rate} Hz gave {} samples", out.len());
            // The tone keeps its loudness: RMS of a sine is amp / √2.
            let rms = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
            assert!((rms - 0.5 / 2f32.sqrt()).abs() < 0.02, "{rate} Hz: rms {rms}");
        }
    }

    #[test]
    fn sixteen_khz_passes_through_unchanged() {
        let input = tone(16_000, 0.1, 300.0, 0.3);
        let mut r = Resampler::new(16_000);
        let mut out = Vec::new();
        r.push(&input[..700], &mut out);
        r.push(&input[700..], &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn quiet_after_speech_ends_listening() {
        let rate = 48_000;
        let mut l = Listener::new(rate, Some(Duration::from_millis(1500)));
        let room = |secs| hiss(rate, secs, 0.002);
        assert_eq!(feed_all(&mut l, &room(1.0), 480), State::Listening);
        assert!(!l.heard());
        let speech: Vec<f32> = tone(rate, 2.0, 220.0, 0.1).iter().zip(room(2.0)).map(|(a, b)| a + b).collect();
        assert_eq!(feed_all(&mut l, &speech, 480), State::Listening);
        assert!(l.heard());
        assert!(l.level() > 0.5, "speech shows on the meter: {}", l.level());
        // A short pause between sentences doesn't end it.
        assert_eq!(feed_all(&mut l, &room(1.0), 480), State::Listening);
        assert_eq!(feed_all(&mut l, &speech, 480), State::Listening);
        assert_eq!(feed_all(&mut l, &room(3.0), 480), State::Done);
        let kept = l.into_speech().unwrap();
        // Speech 2 + 1 + 2 s, half a second of quiet on each side, a frame's slack.
        let secs = kept.len() as f32 / RATE as f32;
        assert!((secs - 6.0).abs() < 0.1, "kept {secs} s");
    }

    #[test]
    fn without_a_quiet_limit_it_listens_on() {
        let rate = 16_000;
        let mut l = Listener::new(rate, None);
        assert_eq!(feed_all(&mut l, &tone(rate, 1.0, 200.0, 0.2), 160), State::Listening);
        assert_eq!(feed_all(&mut l, &hiss(rate, 30.0, 0.001), 160), State::Listening);
        assert!(l.heard());
    }

    #[test]
    fn a_click_is_not_speech() {
        let rate = 16_000;
        let mut l = Listener::new(rate, Some(Duration::from_secs(1)));
        let mut sound = hiss(rate, 1.0, 0.001);
        // 40 ms of loud sound: fewer frames than speech needs.
        for s in &mut sound[8000..8640] {
            *s = 0.5;
        }
        feed_all(&mut l, &sound, 320);
        assert!(!l.heard());
        assert_eq!(l.into_speech(), None);
    }

    #[test]
    fn it_stops_waiting_when_nobody_speaks() {
        let rate = 16_000;
        let mut l = Listener::new(rate, Some(Duration::from_secs(2)));
        assert_eq!(feed_all(&mut l, &hiss(rate, 19.0, 0.001), 1600), State::Listening);
        assert_eq!(feed_all(&mut l, &hiss(rate, 2.0, 0.001), 1600), State::Done);
        assert!(!l.silent_input());
        assert_eq!(l.into_speech(), None);
    }

    #[test]
    fn a_muted_microphone_sends_exact_zeros() {
        let mut l = Listener::new(16_000, None);
        l.feed(&[0.0; 16_000]);
        assert!(l.silent_input());
        l.feed(&[0.0, 1e-7, 0.0]);
        assert!(!l.silent_input());
    }

    #[test]
    fn a_noisy_room_is_learned() {
        let rate = 16_000;
        let mut l = Listener::new(rate, None);
        feed_all(&mut l, &hiss(rate, 1.0, 0.002), 160);
        // A fan starts: louder than the least speech, but steady, so after a
        // while it is the background...
        let fan = hiss(rate, 40.0, 0.02);
        feed_all(&mut l, &fan, 160);
        let before = l.last_loud;
        feed_all(&mut l, &fan[..RATE * 3], 160);
        assert_eq!(l.last_loud, before, "the fan alone is quiet now");
        // ...and talking over it still counts.
        let speech: Vec<f32> = tone(rate, 1.0, 200.0, 0.3).iter().zip(&fan).map(|(a, b)| a + b).collect();
        feed_all(&mut l, &speech, 160);
        assert!(l.last_loud > before + RATE * 3);
    }
}
