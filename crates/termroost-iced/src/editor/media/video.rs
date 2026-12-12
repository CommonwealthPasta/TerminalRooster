//! FFmpeg supplies raw frames and, if present, stereo PCM. Both are
//! consumed in step on the playback thread. No window or shell is involved.

use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iced::widget::image;
use serde_json::Value;

use super::{Info, playback::FPS};

pub(super) const RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug)]
pub(super) struct Size {
    pub width: u32,
    pub height: u32,
}

fn command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    // Only self-contained video files, never a playlist or a network URL.
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpeg,mpegts,ogg,asf,flv",
    ]);
    cmd
}

fn failed(e: std::io::Error) -> String {
    match e.kind() {
        ErrorKind::NotFound => "Video playback requires FFmpeg. Install ffmpeg and ffprobe on PATH.".into(),
        _ => format!("Can't run FFmpeg: {e}"),
    }
}

pub(super) fn probe(path: &Path, cancel: &Cancel) -> Result<Info, String> {
    let mut cmd = command("ffprobe");
    cmd.args(["-show_entries", "format=duration:stream=codec_type,width,height,duration,sample_aspect_ratio:stream_side_data=rotation:stream_disposition=attached_pic", "-of", "json", "-i"])
        .arg(path);
    let mut probe = Pipe::spawn(&mut cmd, cancel)?;
    let mut output = Vec::new();
    probe.stdout.read_to_end(&mut output).map_err(|e| e.to_string())?;
    if !probe.success()? {
        return Err("FFmpeg couldn't read this video".into());
    }
    let data: Value = serde_json::from_slice(&output).map_err(|e| e.to_string())?;
    let streams = data["streams"].as_array().ok_or("no video streams")?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)
        .ok_or("no video track")?;
    let sound = streams.iter().any(|s| s["codec_type"] == "audio");
    let width = video["width"].as_u64().ok_or("unknown video width")? as f64;
    let height = video["height"].as_u64().ok_or("unknown video height")? as f64;
    // Raw RGBA carries no sample aspect ratio. Convert to square pixels
    // before applying the rotation that FFmpeg applies when decoding.
    let aspect = video["sample_aspect_ratio"]
        .as_str()
        .and_then(|s| s.split_once(':'))
        .and_then(|(n, d)| Some((n.parse::<u32>().ok()?, d.parse::<u32>().ok()?)))
        .filter(|&(n, d)| n > 0 && d > 0)
        .map_or(1.0, |(n, d)| f64::from(n) / f64::from(d));
    let width = width * aspect;
    let rotated = video["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|d| d["rotation"].as_i64().is_some_and(|r| r % 180 != 0));
    let (w, h) = if rotated { (height, width) } else { (width, height) };
    if w == 0.0 || h == 0.0 {
        return Err("invalid video dimensions".into());
    }
    // Bound the pipe bandwidth and texture uploads independently of the source resolution.
    let scale = (1280.0 / w).min(720.0 / h).min(1.0);
    let size = Size { width: (w * scale).round().max(1.0) as u32, height: (h * scale).round().max(1.0) as u32 };
    let duration = [&data["format"], video]
        .into_iter()
        .filter_map(|v| v["duration"].as_str()?.parse::<f64>().ok())
        .find_map(|secs| Duration::try_from_secs_f64(secs).ok().filter(|d| !d.is_zero()));
    Ok(Info { video: Some(size), duration, channels: if sound { 2 } else { 0 }, rate: RATE, copy: None })
}

/// A decoder can be blocked on stdout, so the owner of the tab needs
/// independent access to the child. Never hold a child lock while reading.
#[derive(Clone, Default)]
pub(super) struct Cancel(Arc<Mutex<Processes>>);

#[derive(Default)]
struct Processes {
    stopped: bool,
    children: Vec<Weak<Mutex<Child>>>,
}

impl Cancel {
    pub fn stop(&self) {
        let mut processes = self.0.lock().unwrap();
        processes.stopped = true;
        for child in processes.children.drain(..).filter_map(|c| c.upgrade()) {
            let _ = child.lock().unwrap().kill();
        }
    }

    pub fn stopped(&self) -> bool {
        self.0.lock().unwrap().stopped
    }
}

pub(super) struct Pipe {
    child: Arc<Mutex<Child>>,
    stdout: ChildStdout,
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Pipe {
    pub(super) fn spawn(cmd: &mut Command, cancel: &Cancel) -> Result<Self, String> {
        let mut child = cmd.spawn().map_err(failed)?;
        let stdout = child.stdout.take().expect("piped stdout");
        let pipe = Self { child: Arc::new(Mutex::new(child)), stdout };
        let mut processes = cancel.0.lock().unwrap();
        if processes.stopped {
            // Cancellation raced spawn. Dropping the pipe reaps it.
            return Err("Playback cancelled".into());
        }
        processes.children.retain(|child| child.strong_count() > 0);
        processes.children.push(Arc::downgrade(&pipe.child));
        Ok(pipe)
    }

    fn success(&self) -> Result<bool, String> {
        loop {
            let status = self.child.lock().unwrap().try_wait().map_err(|e| e.to_string())?;
            if let Some(status) = status {
                return Ok(status.success());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn open(path: &Path, position: Duration, cancel: &Cancel, output: &[&str]) -> Result<Self, String> {
        let mut cmd = command("ffmpeg");
        cmd.args(["-nostdin", "-threads", "2"]);
        if !position.is_zero() {
            cmd.args(["-ss", &position.as_secs_f64().to_string()]);
        }
        cmd.arg("-i").arg(path).args(output).arg("pipe:1");
        Self::spawn(&mut cmd, cancel)
    }

    pub fn pictures(path: &Path, from: Duration, size: Size, cancel: &Cancel) -> Result<Self, String> {
        let filter = format!("fps={FPS},scale={}:{}", size.width, size.height);
        Self::open(path, from, cancel, &["-map", "0:V:0", "-vf", &filter, "-pix_fmt", "rgba", "-f", "rawvideo"])
    }

    /// At EOF or in an audio-only tail, find the final source frame. The
    /// source may be slower than our clock or have long gaps between frames.
    pub fn last_picture(path: &Path, from: Duration, size: Size, cancel: &Cancel) -> Result<image::Handle, String> {
        let filter = format!("scale={}:{}", size.width, size.height);
        let mut back = Duration::from_millis(250);
        loop {
            let start = from.saturating_sub(back);
            let mut pipe = Self::open(
                path,
                start,
                cancel,
                &["-map", "0:V:0", "-vf", &filter, "-fps_mode", "passthrough", "-pix_fmt", "rgba", "-f", "rawvideo"],
            )?;
            let mut last = None;
            while let Some(image) = pipe.frame(size)? {
                last = Some(image);
            }
            if let Some(image) = last {
                return Ok(image);
            }
            if start.is_zero() {
                return Err("No video frames could be decoded here.".into());
            }
            back = back.saturating_mul(2);
        }
    }

    pub fn sound(path: &Path, from: Duration, cancel: &Cancel) -> Result<Self, String> {
        Self::open(
            path,
            from,
            cancel,
            &[
                "-map",
                "0:a:0",
                "-af",
                "aresample=async=1:first_pts=0",
                "-ac",
                "2",
                "-ar",
                &RATE.to_string(),
                "-f",
                "f32le",
            ],
        )
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, String> {
        let mut n = 0;
        while n < bytes.len() {
            let count = self.stdout.read(&mut bytes[n..]).map_err(|e| e.to_string())?;
            if count == 0 {
                if !self.success()? {
                    return Err("FFmpeg couldn't decode this track. Check the file and installed codecs.".into());
                }
                break;
            }
            n += count;
        }
        Ok(n)
    }

    pub fn frame(&mut self, size: Size) -> Result<Option<image::Handle>, String> {
        let mut bytes = vec![0; (size.width * size.height * 4) as usize];
        match self.read(&mut bytes)? {
            0 => Ok(None),
            n if n == bytes.len() => Ok(Some(image::Handle::from_rgba(size.width, size.height, bytes))),
            _ => Err("incomplete video frame".into()),
        }
    }

    pub fn samples(&mut self) -> Result<Vec<f32>, String> {
        let mut bytes = [0; (RATE / FPS * 2 * 4) as usize];
        let len = self.read(&mut bytes)?;
        Ok(bytes[..len].chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect())
    }
}
