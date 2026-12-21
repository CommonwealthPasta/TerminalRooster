//! The app's icon in the Dock on macOS. macOS takes no window icon (the
//! one `main` gives the window shows on Windows and Linux), and a build run
//! from `target/` has no app bundle to take one from, so the Dock showed a
//! plain program's icon.

/// Puts the app's icon in the Dock. Call it on the main thread once AppKit
/// has started up (it gives a program without a bundle a plain icon then):
/// when the window is there.
#[cfg(target_os = "macos")]
pub fn show() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    const ICON: &[u8] = include_bytes!("../../../packaging/icons/terminalrooster-512.png");
    // Tests run off the main thread, in apps of their own.
    if cfg!(test) {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("the Dock icon is set on the main thread only");
        return;
    };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(ICON)) else {
        tracing::warn!("the Dock icon could not be read");
        return;
    };
    // SAFETY: on the main thread; AppKit keeps its own reference to the image.
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
}

/// Elsewhere the window's icon is the app's.
#[cfg(not(target_os = "macos"))]
pub fn show() {}
