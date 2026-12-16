//! The count on the app's icon in the taskbar: how many notifications are
//! new, the same number as beside the bell (see [`crate::bell`]), so it can
//! be seen while the window is behind others or minimized.
//!
//! On Windows it is the small icon a taskbar button can have over its own,
//! drawn here. On Linux the dock or taskbar is told the number and draws it
//! itself; those that know how are KDE Plasma's, Ubuntu's dock and Dash to
//! Dock. Others show nothing.
//!
//! A thread of its own does the telling, as the taskbar may take its time to
//! answer.

use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

/// The number to show; none for 0.
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// The window's id from the system (`window::raw_id`); 0 until known.
static WINDOW: AtomicU64 = AtomicU64::new(0);

/// How long after the taskbar couldn't be told to try again: twice as long
/// each time, up to [`RETRY_AT_MOST`].
const RETRY: Duration = Duration::from_secs(2);
const RETRY_AT_MOST: Duration = Duration::from_secs(60);

/// Shows `count` on the app's icon, or takes the number off it for 0.
pub fn show(count: usize) {
    // Tests make apps on the desk of whoever runs them: nothing shows there.
    if cfg!(test) {
        return;
    }
    if COUNT.swap(count, Ordering::Relaxed) != count {
        wake();
    }
}

/// Remembers the window's id from the system, whose taskbar button gets the
/// number. Call it on the window's own thread.
pub fn set_window(raw_id: u64) {
    if WINDOW.swap(raw_id, Ordering::Relaxed) != raw_id {
        platform::watch(raw_id);
        again();
    }
}

/// Shows the number once more, where it may have been lost.
fn again() {
    if COUNT.load(Ordering::Relaxed) > 0 {
        wake();
    }
}

/// Has the thread show the number there is now.
fn wake() {
    static THREAD: OnceLock<Sender<()>> = OnceLock::new();
    let thread = THREAD.get_or_init(|| {
        let (wake, woken) = channel();
        let run = move || {
            let mut icon = platform::Icon::new();
            keep_shown(&woken, RETRY, || {
                let count = COUNT.load(Ordering::Relaxed);
                tracing::debug!(count, "the count on the taskbar");
                icon.show(WINDOW.load(Ordering::Relaxed), count)
            });
        };
        if let Err(e) = std::thread::Builder::new().name("terminalrooster-badge".into()).spawn(run) {
            tracing::warn!(error = %e, "there will be no count on the taskbar");
        }
        wake
    });
    let _ = thread.send(());
}

/// Calls `show` each time it is woken, and after `retry` and longer for as
/// long as it fails: the icon would keep a wrong number otherwise, as only a
/// new one wakes it.
fn keep_shown<E: Display>(woken: &Receiver<()>, retry: Duration, mut show: impl FnMut() -> Result<(), E>) {
    // Set while the last try is one that failed.
    let mut wait: Option<Duration> = None;
    loop {
        let heard = match wait {
            Some(wait) => woken.recv_timeout(wait),
            None => woken.recv().map_err(RecvTimeoutError::from),
        };
        if heard == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        // Of the numbers that came meanwhile, only the last counts.
        while woken.try_recv().is_ok() {}
        wait = match (show(), wait) {
            (Ok(()), _) => None,
            (Err(e), None) => {
                tracing::warn!(error = %e, "could not show the count on the taskbar, trying again");
                Some(retry)
            }
            (Err(e), Some(wait)) => {
                tracing::debug!(error = %e, "still could not show the count on the taskbar");
                Some((wait * 2).min(RETRY_AT_MOST))
            }
        };
    }
}

#[cfg(windows)]
mod platform {
    use std::sync::LazyLock;

    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};
    use ttf_parser::{Face, OutlineBuilder};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{DefSubclassProc, ITaskbarList3, SetWindowSubclass, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, CreateIcon, DestroyIcon, HICON, MSGFLT_ALLOW, RegisterWindowMessageW,
    };
    use windows::core::{HSTRING, Result, w};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};

    use crate::recycle_bin::Com;
    use crate::theme::MONO_BOLD;

    /// Red whatever the theme: the taskbar isn't the app's.
    const RED: (u8, u8, u8) = (0xD9, 0x2D, 0x3A);
    /// The size of the small icon at 100%, in pixels.
    const SIZE: f32 = 16.0;

    /// What Explorer sends a window that got its taskbar button.
    static BUTTON_CREATED: LazyLock<u32> = LazyLock::new(|| {
        // SAFETY: the name is a constant that ends in a NUL.
        unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) }
    });

    pub struct Icon;

    impl Icon {
        pub fn new() -> Icon {
            Icon
        }

        pub fn show(&mut self, window: u64, count: usize) -> Result<()> {
            if window == 0 {
                return Ok(());
            }
            let hwnd = HWND(window as usize as *mut _);
            // Before anything of the shell's, so it ends after all of that is let go.
            let _com = Com::start();
            // SAFETY: plain calls into the shell on a thread where it was
            // started; a handle that is no longer a window only makes them fail.
            unsafe {
                let taskbar: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
                taskbar.HrInit()?;
                if count == 0 {
                    // Without a text, not even an empty one, the last one would stay.
                    return taskbar.SetOverlayIcon(hwnd, HICON::default(), w!(""));
                }
                // The taskbar may be on another screen than the window: sharp
                // on the finer of the two.
                let dpi = GetDpiForWindow(hwnd.0).max(GetDpiForSystem()).max(96);
                let icon = icon(&draw(&label(count), (SIZE * dpi as f32 / 96.0).round() as u32))?;
                // Read out by screen readers.
                let shown = taskbar.SetOverlayIcon(hwnd, icon, &HSTRING::from(crate::bell::label(count)));
                // The taskbar made its own copy.
                let _ = DestroyIcon(icon);
                shown
            }
        }
    }

    /// Hears when the window gets its taskbar button, at the start and each
    /// time Explorer starts again: the new button has no number yet.
    pub fn watch(window: u64) {
        let hwnd = HWND(window as usize as *mut _);
        // SAFETY: the window is this thread's, and `heard` is there as long as the app.
        let heard = unsafe { SetWindowSubclass(hwnd, Some(heard), 1, 0) };
        if !heard.as_bool() {
            tracing::warn!("the count on the taskbar won't come back when Explorer restarts");
        }
        // Run as administrator, the app wouldn't get this from Explorer, which isn't.
        // SAFETY: a plain call about a window of this thread's.
        if let Err(e) = unsafe { ChangeWindowMessageFilterEx(hwnd, *BUTTON_CREATED, MSGFLT_ALLOW, None) } {
            tracing::debug!(error = %e, "Explorer's messages may not get to an administrator's window");
        }
    }

    unsafe extern "system" fn heard(
        hwnd: HWND,
        message: u32,
        w: WPARAM,
        l: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if message == *BUTTON_CREATED {
            super::again();
        }
        // SAFETY: passes on what the system called this with.
        unsafe { DefSubclassProc(hwnd, message, w, l) }
    }

    /// The number, as much of it as can be read at this size.
    fn label(count: usize) -> String {
        if count > 9 { "9+".to_owned() } else { count.to_string() }
    }

    /// `text` in white on a red disc, `size` pixels wide and high.
    fn draw(text: &str, size: u32) -> Pixmap {
        let mut picture = Pixmap::new(size.max(1), size.max(1)).expect("a size above 0");
        let side = picture.width() as f32;
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        paint.set_color_rgba8(RED.0, RED.1, RED.2, 255);
        if let Some(disc) = PathBuilder::from_circle(side / 2.0, side / 2.0, side / 2.0) {
            picture.fill_path(&disc, &paint, FillRule::Winding, Transform::identity(), None);
        }
        paint.set_color(Color::WHITE);
        if let Some(text) = outline(text, side) {
            picture.fill_path(&text, &paint, FillRule::Winding, Transform::identity(), None);
        }
        picture
    }

    /// The shape of `text` in the middle of a square `side` wide. Its height
    /// is whole pixels, from a whole pixel: sharp even when it is tiny.
    fn outline(text: &str, side: f32) -> Option<tiny_skia::Path> {
        let face = Face::parse(MONO_BOLD, 0).ok()?;
        let tall = f32::from(face.capital_height()?);
        let height = (side * if text.len() > 1 { 0.5 } else { 0.625 }).round();
        let scale = height / tall;
        // Set closer than in a terminal, where every column is as wide.
        let advance = f32::from(face.glyph_hor_advance(face.glyph_index('0')?)?) * 0.92;
        let mut pen = Pen { path: PathBuilder::new(), x: 0.0 };
        for c in text.chars() {
            face.outline_glyph(face.glyph_index(c)?, &mut pen);
            pen.x += advance;
        }
        let path = pen.path.finish()?;
        let bounds = path.bounds();
        let left = (side - bounds.width() * scale) / 2.0 - bounds.left() * scale;
        let baseline = ((side - height) / 2.0).round() + height;
        // Fonts count upwards from the baseline.
        path.transform(Transform::from_row(scale, 0.0, 0.0, -scale, left, baseline))
    }

    /// Collects glyphs into one path, each `x` further on.
    struct Pen {
        path: PathBuilder,
        x: f32,
    }

    impl OutlineBuilder for Pen {
        fn move_to(&mut self, x: f32, y: f32) {
            self.path.move_to(self.x + x, y);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.path.line_to(self.x + x, y);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.path.quad_to(self.x + x1, y1, self.x + x, y);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.path.cubic_to(self.x + x1, y1, self.x + x2, y2, self.x + x, y);
        }
        fn close(&mut self) {
            self.path.close();
        }
    }

    /// The picture as an icon of the system's, to be destroyed after use.
    fn icon(picture: &Pixmap) -> Result<HICON> {
        let (width, height) = (picture.width() as usize, picture.height() as usize);
        let mut colors = Vec::with_capacity(width * height * 4);
        // One bit a pixel, set where it is see-through; rows are whole 16 bits.
        let stride = width.div_ceil(16) * 2;
        let mut mask = vec![0u8; stride * height];
        for (i, pixel) in picture.pixels().iter().enumerate() {
            let c = pixel.demultiply();
            colors.extend([c.blue(), c.green(), c.red(), c.alpha()]);
            if c.alpha() == 0 {
                let (x, y) = (i % width, i / width);
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
        // SAFETY: both hold as much as an icon of this size takes.
        unsafe { CreateIcon(None, width as i32, height as i32, 1, 32, mask.as_ptr(), colors.as_ptr()) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn big_numbers_are_cut_short() {
            let labels = [1, 9, 10, 250].map(label);
            assert_eq!(labels, ["1", "9", "9+", "9+"]);
        }

        #[test]
        fn the_number_is_white_in_the_middle_of_a_red_disc() {
            for size in [16, 20, 24, 32, 48] {
                for text in ["1", "2", "3", "4", "5", "6", "7", "8", "9", "9+"] {
                    let picture = draw(text, size);
                    let at = |x: u32, y: u32| picture.pixel(x, y).unwrap().demultiply();
                    assert_eq!(at(0, 0).alpha(), 0, "see-through around the disc");
                    let edge = at(size / 2, 1);
                    assert_eq!((edge.red(), edge.green(), edge.blue(), edge.alpha()), (RED.0, RED.1, RED.2, 255));
                    // The number's own rows and columns: those with some white.
                    let white = |x: u32, y: u32| at(x, y).alpha() == 255 && at(x, y).green() > 150;
                    let columns: Vec<u32> = (0..size).filter(|&x| (0..size).any(|y| white(x, y))).collect();
                    let rows: Vec<u32> = (0..size).filter(|&y| (0..size).any(|x| white(x, y))).collect();
                    for ends in [columns, rows] {
                        let (before, after) = (ends[0], size - 1 - ends[ends.len() - 1]);
                        assert!(before >= 1 && after >= 1, "{text} at {size} stays inside");
                        assert!(before.abs_diff(after) <= 2, "{text} at {size} is centered: {before} and {after}");
                    }
                }
            }
        }

        #[test]
        fn the_system_takes_the_picture() {
            for size in [16, 20, 24, 32, 40] {
                let made = icon(&draw("3", size)).unwrap();
                // SAFETY: made just above, and not used after.
                unsafe { DestroyIcon(made) }.unwrap();
            }
        }

        /// Writes the badges, as large as they are and eight times that, into
        /// the folder `TR_SHOT_DIR`, to look at. Does nothing without it.
        #[test]
        fn pictures_of_the_badges() {
            let Some(dir) = std::env::var_os("TR_SHOT_DIR") else { return };
            let texts = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "9+"];
            for size in [16, 20, 24, 32] {
                let mut sheet = Pixmap::new(size * 8 * texts.len() as u32, size * 9).unwrap();
                sheet.fill(Color::from_rgba8(0x20, 0x20, 0x24, 255));
                for (i, text) in texts.iter().enumerate() {
                    let badge = draw(text, size);
                    let left = (i as u32 * size * 8) as f32;
                    let paint = tiny_skia::PixmapPaint::default();
                    let large = Transform::from_row(8.0, 0.0, 0.0, 8.0, left, size as f32);
                    sheet.draw_pixmap(0, 0, badge.as_ref(), &paint, large, None);
                    sheet.draw_pixmap(0, 0, badge.as_ref(), &paint, Transform::from_translate(left, 0.0), None);
                }
                let mut straight = Vec::new();
                for p in sheet.pixels() {
                    let c = p.demultiply();
                    straight.extend([c.red(), c.green(), c.blue(), c.alpha()]);
                }
                let picture = image::RgbaImage::from_raw(sheet.width(), sheet.height(), straight).unwrap();
                picture.save(std::path::Path::new(&dir).join(format!("badges-{size}.png"))).unwrap();
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;

    use iced::futures::StreamExt;
    use zbus::{Connection, MatchRule, MessageStream, Variant, block_on, message};

    /// The count's way to the dock: an interface Unity's launcher had, and
    /// others took over.
    const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
    /// Docks listen to every path.
    const PATH: &str = "/io/github/Davenport_Physics/TerminalRooster/LauncherEntry";
    /// The name on the bus that a dock takes when it starts, after Unity's
    /// launcher too.
    const DOCK: &str = "com.canonical.Unity";

    /// Keeps its connection: docks take the number off when it ends.
    pub struct Icon(Option<Connection>);

    impl Icon {
        pub fn new() -> Icon {
            Icon(None)
        }

        pub fn show(&mut self, _window: u64, count: usize) -> zbus::Result<()> {
            block_on(async {
                let bus = match self.0.take() {
                    Some(bus) => bus,
                    None => Connection::session().await?,
                };
                bus.emit_signal(None::<&str>, PATH, INTERFACE, "Update", &update(crate::app_id(), count)).await?;
                // One that failed is not kept: the next number connects again.
                self.0 = Some(bus);
                Ok(())
            })
        }
    }

    /// The signal's body: which app by its desktop entry, and what about it.
    fn update(app_id: &str, count: usize) -> (String, HashMap<&'static str, Variant<'static>>) {
        let count_shown = Variant::from(count > 0);
        let count = Variant::from(i64::try_from(count).unwrap_or(i64::MAX));
        (format!("application://{app_id}.desktop"), HashMap::from([("count", count), ("count-visible", count_shown)]))
    }

    /// Hears when a dock starts, which knows no numbers yet: some also do
    /// when the screen is unlocked, or on leaving Do Not Disturb.
    pub fn watch(_window: u64) {
        let listen = || {
            if let Err(e) = block_on(hear_docks()) {
                tracing::warn!(error = %e, "the count on the dock won't come back when that restarts");
            }
        };
        if let Err(e) = std::thread::Builder::new().name("terminalrooster-docks".into()).spawn(listen) {
            tracing::warn!(error = %e, "the count on the dock won't come back when that restarts");
        }
    }

    /// Shows the number again for each dock that starts, until the bus ends.
    async fn hear_docks() -> zbus::Result<()> {
        let bus = Connection::session().await?;
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender("org.freedesktop.DBus")
            .interface("org.freedesktop.DBus")
            .member("NameOwnerChanged")
            .add_arg(DOCK)
            .build()?;
        let mut changes = MessageStream::for_match_rule(rule, &bus, None).await?;
        while let Some(change) = changes.next().await {
            let body = change?.body();
            let (_name, _before, now): (&str, &str, &str) = body.deserialize()?;
            // Empty when the dock went away.
            if !now.is_empty() {
                super::again();
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use zbus::zvariant::DynamicType;

        use super::*;

        #[test]
        fn docks_are_told_the_app_and_its_number() {
            let body = update("io.github.Rooster", 3);
            assert_eq!(body.signature().to_string(), "(sa{sv})");
            assert_eq!(body.0, "application://io.github.Rooster.desktop");
            assert_eq!((&body.1["count"], &body.1["count-visible"]), (&Variant::I64(3), &Variant::Bool(true)));
            let none = update("io.github.Rooster", 0);
            assert_eq!((&none.1["count"], &none.1["count-visible"]), (&Variant::I64(0), &Variant::Bool(false)));
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub struct Icon;

    impl Icon {
        pub fn new() -> Icon {
            Icon
        }

        pub fn show(&mut self, _window: u64, _count: usize) -> Result<(), std::convert::Infallible> {
            Ok(())
        }
    }

    pub fn watch(_window: u64) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_that_could_not_be_shown_is_tried_again() {
        let (wake, woken) = channel();
        let (tried, tries) = channel();
        let mut failures = 2u32;
        let thread = std::thread::spawn(move || {
            keep_shown(&woken, Duration::from_millis(5), || {
                let shown = if failures > 0 { Err("the taskbar is busy") } else { Ok(()) };
                failures = failures.saturating_sub(1);
                tried.send(shown.is_ok()).unwrap();
                shown
            });
        });
        wake.send(()).unwrap();
        let next = || tries.recv_timeout(Duration::from_secs(10));
        assert_eq!([next(), next(), next()], [Ok(false), Ok(false), Ok(true)]);
        // Shown: nothing more until there is a new number.
        assert!(tries.recv_timeout(Duration::from_millis(200)).is_err());
        wake.send(()).unwrap();
        assert_eq!(next(), Ok(true));
        drop(wake);
        thread.join().unwrap();
    }

    #[test]
    fn a_new_number_does_not_wait_for_the_next_try() {
        let (wake, woken) = channel();
        let (tried, tries) = channel();
        let thread = std::thread::spawn(move || {
            keep_shown(&woken, Duration::from_secs(3600), || {
                tried.send(()).unwrap();
                Err("the taskbar is busy")
            });
        });
        for _ in 0..2 {
            wake.send(()).unwrap();
            tries.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        // It ends with the app, also while it waits.
        drop(wake);
        thread.join().unwrap();
    }
}
