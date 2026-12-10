//! How long a frame of scrolling takes in the built-in editor, stage by
//! stage, as the app runs it: the wheel through the widget, the app's
//! update, its view, layout, the widget's own work before a frame, drawing,
//! and putting the frame on screen (offscreen here). Runs only with
//! `TR_SCROLL_BENCH` set (to `wgpu` for the graphics card, else in
//! software), and means something only in a release build.

use std::time::{Duration, Instant};

use iced::advanced::clipboard;
use iced::mouse::{self, ScrollDelta};
use iced::{Point, Size};
use iced_test::core::renderer::{self, Headless};
use iced_test::runtime::user_interface::{Cache, UserInterface};

use super::tests::{app_with_a_project, open};
use crate::app::{App, Message};

const WINDOW: Size = Size::new(1600.0, 1000.0);

/// What each stage of the frames took.
#[derive(Default)]
struct Stages {
    names: Vec<&'static str>,
    times: Vec<Vec<Duration>>,
}

impl Stages {
    fn add(&mut self, name: &'static str, took: Duration) {
        let at = self.names.iter().position(|n| *n == name).unwrap_or_else(|| {
            self.names.push(name);
            self.times.push(Vec::new());
            self.names.len() - 1
        });
        self.times[at].push(took);
    }

    fn report(&self, title: &str, frames: &[Duration]) -> String {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let line = |name: &str, times: &[Duration]| {
            let mut sorted = times.to_vec();
            sorted.sort();
            let mean = sorted.iter().map(|d| ms(*d)).sum::<f64>() / sorted.len().max(1) as f64;
            let at = |q: f64| sorted.get(((sorted.len() as f64 - 1.0) * q).round() as usize).map_or(0.0, |d| ms(*d));
            format!("  {name:<14} mean {mean:7.2}  p50 {:7.2}  p95 {:7.2}  max {:7.2}\n", at(0.5), at(0.95), at(1.0))
        };
        let mut out = format!("{title} ({} frames, ms)\n", frames.len());
        for (name, times) in self.names.iter().zip(&self.times) {
            out += &line(name, times);
        }
        out += &line("FRAME", frames);
        out
    }
}

/// A large Rust file: this crate's own sources, over and over.
fn big_rust(lines: usize) -> String {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<_> = walk(&src);
    files.sort();
    let mut out = String::new();
    let mut count = 0;
    while count < lines {
        for file in &files {
            let text = std::fs::read_to_string(file).unwrap();
            count += text.lines().count();
            out += &text;
            if count >= lines {
                break;
            }
        }
    }
    out
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    out
}

/// Runs `frames` frames, each with the wheel turned `notches` (negative:
/// down) over the text, and says what the stages took.
fn scroll(
    app: &mut App,
    renderer: &mut iced::Renderer,
    cache: &mut Cache,
    notches: &[f32],
    present: bool,
    title: &str,
) -> String {
    let theme = app.theme();
    let style = renderer::Style { text_color: iced::Theme::palette(&theme).text };
    let background = iced::Theme::palette(&theme).background;
    let over_text = mouse::Cursor::Available(Point::new(700.0, 500.0));
    let mut kept = std::mem::take(cache);
    let mut stages = Stages::default();
    let mut frames = Vec::new();
    let mut heard = 0;
    for &notch in notches {
        let start = Instant::now();
        let mut at = Instant::now();
        let mut mark = |stages: &mut Stages, name| {
            let now = Instant::now();
            stages.add(name, now - at);
            at = now;
        };
        let view = app.view();
        mark(&mut stages, "view");
        let mut ui = UserInterface::build(view, WINDOW, kept, renderer);
        mark(&mut stages, "layout");
        let redraw = iced::Event::Window(iced::window::Event::RedrawRequested(Instant::now()));
        let _ = ui.update(&[redraw], over_text, renderer, &mut clipboard::Null, &mut Vec::new());
        mark(&mut stages, "before frame");
        ui.draw(renderer, &theme, &style, over_text);
        mark(&mut stages, "draw");
        if present {
            let _ = renderer.screenshot(Size::new(WINDOW.width as u32, WINDOW.height as u32), 1.0, background);
            mark(&mut stages, "present");
        }
        // The wheel, against what was just drawn, as the next frame's events are.
        let wheel = iced::Event::Mouse(mouse::Event::WheelScrolled { delta: ScrollDelta::Lines { x: 0.0, y: notch } });
        let mut messages = Vec::new();
        let _ = ui.update(&[wheel], over_text, renderer, &mut clipboard::Null, &mut messages);
        kept = ui.into_cache();
        mark(&mut stages, "wheel");
        heard += messages.len();
        for message in messages {
            let _ = app.update(message);
        }
        mark(&mut stages, "update");
        frames.push(start.elapsed());
    }
    assert!(heard > 0, "the wheel was not over the text");
    *cache = kept;
    stages.report(title, &frames)
}

/// A file of `lines` lines, named `name`, scrolled through: down at several
/// speeds, a jump, and back up.
fn case(name: &str, text: &str, minimap: bool, backend: &str, present: bool) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join(name);
    std::fs::write(&path, text).unwrap();
    let mut app = app_with_a_project(dir.path(), &root);
    app.prefs.minimap = minimap;
    let _ = open(&mut app, &path);
    let mut renderer = iced_test::futures::futures::executor::block_on(<iced::Renderer as Headless>::new(
        crate::theme::UI,
        iced::Pixels(14.0),
        Some(backend),
    ))
    .expect("a renderer");
    let mut cache = Cache::default();
    let mut out = format!("=== {name}, minimap {minimap}, renderer {}, present {present}\n", renderer.name());
    let mut run = |notches: &[f32], title: &str| {
        out += &scroll(&mut app, &mut renderer, &mut cache, notches, present, title);
    };
    // The first frames lay everything out.
    run(&[0.0; 5], "still");
    run(&[-1.0; 200], "a notch a frame (4 lines)");
    run(&[-10.0; 200], "fast: 10 notches a frame (40 lines)");
    run(&[-60.0; 60], "very fast: 240 lines a frame");
    run(&[-2500.0, 0.0, 0.0, 0.0, 0.0], "a jump of 10000 lines, then still");
    run(&[30.0; 100], "back up: 120 lines a frame");
    out
}

#[test]
fn scrolling_frames() {
    let Ok(backend) = std::env::var("TR_SCROLL_BENCH") else { return };
    let backend = if backend == "wgpu" { "wgpu" } else { "tiny-skia" };
    let present = std::env::var("TR_SCROLL_PRESENT").is_ok();
    // The app's fonts, loaded as the window loads them.
    let fonts = crate::theme::FONTS.iter().map(|font| std::borrow::Cow::Borrowed(*font)).collect();
    let settings = iced::Settings { default_font: crate::theme::UI, fonts, ..iced::Settings::default() };
    drop(iced_test::Simulator::<Message>::with_settings(settings, iced::widget::text("")));

    let code = big_rust(30_000);
    let cases = std::env::var("TR_SCROLL_CASES").unwrap_or_else(|_| "rs-mini,rs,txt".into());
    let mut out = String::new();
    for which in cases.split(',') {
        out += &match which {
            "rs-mini" => case("big.rs", &code, true, backend, present),
            "rs" => case("big.rs", &code, false, backend, present),
            "txt" => case("big.txt", &code, false, backend, present),
            "small" => case("small.rs", &big_rust(300), false, backend, present),
            other => panic!("no case {other}"),
        };
    }
    eprintln!("{out}");
    if let Ok(file) = std::env::var("TR_SCROLL_OUT") {
        std::fs::write(file, &out).unwrap();
    }
}
