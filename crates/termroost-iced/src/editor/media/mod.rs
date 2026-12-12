//! The file tab for music and videos. Opening a file from the tree asks it
//! to play. Restoring the tab or showing a file for an agent never does.

mod audio;
mod playback;
mod video;
mod view;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use iced::Task;
use iced::advanced::image;
use termroost_core::Machine;
use termroost_core::files::FsError;

use super::{DocId, DocKind, EditorMsg, OpenAs, OpenFile};
use crate::app::{App, Message};
use crate::files::try_on_thread;
use audio::Waveform;
pub(crate) use playback::Playback;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Audio,
    Video,
}

pub fn kind_of(path: &Path) -> Option<Kind> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp3" | "wav" | "wave" | "flac" | "ogg" | "oga" | "m4a" | "aac" | "aif" | "aiff" => Some(Kind::Audio),
        "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "mpg" | "mpeg" | "ogv" | "wmv" | "flv" => Some(Kind::Video),
        _ => None,
    }
}

#[derive(Default)]
struct Copies(OnceLock<Result<tempfile::TempDir, String>>);

impl Copies {
    fn save(&self, bytes: &[u8]) -> Result<Arc<tempfile::TempPath>, String> {
        let dir =
            self.0.get_or_init(|| tempfile::tempdir().map_err(|e| e.to_string())).as_ref().map_err(Clone::clone)?;
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        Ok(Arc::new(file.into_temp_path()))
    }
}

/// Workers hold a shared lock while they use local media. At exit, wait
/// for those sections to finish and remove even copies in queued messages.
/// A slow SSH download holds no lock and cannot create a file after shutdown.
#[derive(Clone, Default)]
pub(crate) struct Workers {
    cancel: video::Cancel,
    copies: Arc<RwLock<Copies>>,
}

impl Workers {
    fn run<T>(&self, work: impl FnOnce(&Copies) -> Result<T, String>) -> Result<T, String> {
        let copies = self.copies.read().unwrap();
        if self.cancel.stopped() {
            return Err("Player closed".into());
        }
        work(&copies)
    }

    pub(crate) fn shutdown(&self) {
        self.cancel.stop();
        if let Some(Ok(dir)) = self.copies.write().unwrap().0.take()
            && let Err(e) = dir.close()
        {
            tracing::warn!(error = %e, "could not remove temporary media");
        }
    }
}

#[derive(Clone, Debug)]
pub struct Info {
    duration: Option<Duration>,
    channels: u16,
    rate: u32,
    video: Option<video::Size>,
    // Kept until both the tab and the last decoder let go of it.
    copy: Option<Arc<tempfile::TempPath>>,
}

impl Info {
    fn read(machine: &Machine, path: &Path, workers: &Workers) -> Result<Self, String> {
        let kind = kind_of(path).ok_or("unknown media type")?;
        // Stream local files from disk. The SSH helper sends a file in one
        // response, at most 48 MiB including base64 and the JSON envelope.
        let bytes = if machine.is_remote() {
            let (_, bytes) = machine.read_file(path, 32 << 20).map_err(|e| match e {
                FsError::TooLarge => "remote media files can be at most 32 MB".to_owned(),
                e => e.to_string(),
            })?;
            Some(bytes)
        } else {
            if !machine.metadata(path).map_err(|e| e.to_string())?.is_file {
                return Err(FsError::NotAFile.to_string());
            }
            None
        };
        workers.run(|copies| {
            let copy = bytes.as_deref().map(|bytes| copies.save(bytes)).transpose()?;
            let source = copy.as_ref().map_or(path, |file| file.as_ref().as_ref());
            let mut info = match kind {
                Kind::Audio => audio::probe(source)?,
                Kind::Video => video::probe(source, &workers.cancel)?,
            };
            info.copy = copy;
            Ok(info)
        })
    }

    fn source<'a>(&'a self, path: &'a Path) -> &'a Path {
        self.copy.as_ref().map_or(path, |file| file.as_ref().as_ref())
    }
}

#[derive(Debug)]
pub struct MediaDoc {
    info: Arc<Info>,
    waveform: Option<Arc<Waveform>>,
    // Keep the current texture resident until its replacement is ready.
    picture: Option<image::Allocation>,
    uploading: Option<image::Id>,
    position: Duration,
    // While dragging the slider, only the thumb and the time move. One
    // seek on release, even for a video which needs new decoders.
    dragging: Option<Duration>,
    volume: f32,
    levels: [f32; 2],
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Action {
    Waveform(Result<Arc<Waveform>, String>),
    Uploaded(image::Id, Result<image::Allocation, image::Error>),
    Toggle,
    Stop,
    Drag(f32),
    Release,
    Seek(f32),
    Volume(f32),
}

impl App {
    pub(super) fn read_media(&self, id: DocId, path: PathBuf) -> Task<Message> {
        let machine = self.doc_machine(id);
        let workers = self.media_workers.clone();
        try_on_thread(move || Info::read(&machine, &path, &workers))
            .map(move |r| Message::Editor(EditorMsg::MediaLoaded(id, r)))
    }

    pub(super) fn media_loaded(&mut self, id: DocId, info: Info) -> Task<Message> {
        self.shown_before.remove(&id);
        let Some(doc) = self.doc_mut(id).filter(|d| matches!(d.kind, DocKind::Loading)) else {
            return Task::none();
        };
        let info = Arc::new(info);
        let path = doc.path.clone();
        doc.kind = DocKind::Media(Box::new(MediaDoc {
            info: info.clone(),
            waveform: None,
            picture: None,
            uploading: None,
            position: Duration::ZERO,
            dragging: None,
            volume: 1.0,
            levels: [0.0; 2],
            error: None,
        }));
        if info.video.is_some() {
            return Task::none();
        }
        // Read ahead independently of playback. Stop when the worker is
        // the only owner left, so closing a long track cancels the scan.
        let workers = self.media_workers.clone();
        try_on_thread(move || {
            workers.run(|_| {
                audio::waveform(info.source(&path), || workers.cancel.stopped() || Arc::strong_count(&info) == 1)
                    .map(Arc::new)
            })
        })
        .map(move |r| Message::Editor(EditorMsg::Media(id, Action::Waveform(r))))
    }

    /// A click in Files, including on an already open, paused track.
    pub(crate) fn play_opened_media(&mut self, id: DocId) {
        let Some((_, doc)) = self.doc(id) else { return };
        if matches!(doc.kind, DocKind::Media(_) | DocKind::Restored(OpenAs::Media))
            || matches!(doc.kind, DocKind::Loading) && kind_of(&doc.path).is_some()
        {
            if !self.playing(id) {
                self.playback = Some(Playback::new(id, false));
            }
        }
    }

    fn playing(&self, id: DocId) -> bool {
        self.playback.as_ref().is_some_and(|p| p.id == id && !p.preview)
    }

    fn media_mut(&mut self, id: DocId) -> Option<&mut MediaDoc> {
        match &mut self.doc_mut(id)?.kind {
            DocKind::Media(media) => Some(media),
            _ => None,
        }
    }

    /// Run after any change of session, file or settings. Dropping the
    /// receiver stops its worker and discards any frames still on the way.
    pub(crate) fn sync_playback(&mut self) {
        if let Some(id) = self.playback.as_ref().map(|p| p.id)
            && !self.on_screen(id)
        {
            self.playback = None;
            if let Some(media) = self.media_mut(id) {
                media.dragging = None;
                media.uploading = None;
            }
        }
        // An agent may open a video in a background session, or loading
        // may finish while another tab is on screen.
        if self.playback.is_none()
            && let Some(OpenFile { id, kind: DocKind::Media(media), .. }) = self.shown_doc()
            && self.on_screen(*id)
            && media.info.video.is_some()
            && media.picture.is_none()
            && media.uploading.is_none()
            && media.error.is_none()
        {
            self.playback = Some(Playback::new(*id, true));
        }
        let Some(playback) = &self.playback else { return };
        let id = playback.id;
        if playback.started() {
            return;
        }
        let preview = playback.preview;
        let Some(OpenFile { path, kind: DocKind::Media(media), .. }) = self.doc_mut(id) else { return };
        if !preview && Some(media.position) == media.info.duration {
            media.position = Duration::ZERO;
        }
        media.uploading = None;
        media.error = None;
        media.levels = [0.0; 2];
        let (path, info, position, volume) = (path.clone(), (*media.info).clone(), media.position, media.volume);
        if let Some(playback) = &mut self.playback {
            playback.start(path, info, position, volume, self.media_workers.clone());
        }
    }

    pub(super) fn update_media(&mut self, id: DocId, action: Action) -> Task<Message> {
        let playing = self.playing(id);
        let Some(media) = self.media_mut(id) else { return Task::none() };
        match action {
            Action::Uploaded(frame, result) => {
                if media.uploading == Some(frame) {
                    media.uploading = None;
                    match result {
                        Ok(texture) => media.picture = Some(texture),
                        Err(e) => {
                            media.error = Some(format!("Can't display video: {e}"));
                            if self.playback.as_ref().is_some_and(|p| p.id == id) {
                                self.playback = None;
                            }
                        }
                    }
                }
            }
            Action::Waveform(Ok(wave)) => {
                if media.info.duration == Some(media.position) {
                    media.position = wave.duration;
                }
                Arc::make_mut(&mut media.info).duration = Some(wave.duration);
                media.waveform = Some(wave);
            }
            Action::Waveform(Err(e)) => media.error = Some(format!("Can't draw the waveform: {e}")),
            Action::Toggle => self.playback = (!playing).then(|| Playback::new(id, false)),
            Action::Volume(volume) => {
                media.volume = volume;
                if let Some(p) = self.playback.as_ref().filter(|p| p.id == id) {
                    p.set_volume(volume);
                }
            }
            Action::Drag(fraction) => media.dragging = media.info.duration.map(|d| d.mul_f64(f64::from(fraction))),
            Action::Release | Action::Seek(_) | Action::Stop => {
                let target = match action {
                    Action::Seek(fraction) => {
                        media.info.duration.map(|d| d.mul_f64(f64::from(fraction.clamp(0.0, 1.0))))
                    }
                    Action::Stop => Some(Duration::ZERO),
                    _ => media.dragging.take(),
                };
                let Some(target) = target else { return Task::none() };
                media.position = target;
                media.dragging = None;
                let resume = playing && !matches!(action, Action::Stop) && Some(target) != media.info.duration;
                self.playback = (resume || media.info.video.is_some()).then(|| Playback::new(id, !resume));
            }
        }
        Task::none()
    }

    pub(super) fn media_tick(&mut self) -> Task<Message> {
        let Some(playback) = &self.playback else { return Task::none() };
        let id = playback.id;
        // At most one upload in flight. The bounded playback channel keeps
        // the newest frames if the renderer falls behind.
        if let Some((_, OpenFile { kind: DocKind::Media(media), .. })) = self.doc(id)
            && media.uploading.is_some()
        {
            return Task::none();
        }
        let Some(event) = playback.next() else { return Task::none() };
        let Some(media) = self.media_mut(id) else { return Task::none() };
        match event {
            playback::Event::Frame { position, levels, picture } => {
                media.position = position;
                media.levels = levels;
                if let Some(frame) = picture {
                    return media.upload(id, frame);
                }
            }
            playback::Event::Warning(e) => media.error = Some(e),
            playback::Event::End => {
                media.position = media.info.duration.unwrap_or_default();
                self.playback = None;
            }
            playback::Event::Preview(picture) => {
                let upload = media.upload(id, picture);
                self.playback = None;
                return upload;
            }
            playback::Event::Failed(e) => {
                media.error = Some(e);
                self.playback = None;
            }
        }
        Task::none()
    }
}

impl MediaDoc {
    fn upload(&mut self, id: DocId, picture: image::Handle) -> Task<Message> {
        let frame = picture.id();
        if self.picture.as_ref().is_some_and(|p| p.handle().id() == frame) {
            return Task::none();
        }
        self.uploading = Some(frame);
        iced_runtime::image::allocate(picture)
            .map(move |result| Message::Editor(EditorMsg::Media(id, Action::Uploaded(frame, result))))
    }
}

#[cfg(test)]
mod tests;
