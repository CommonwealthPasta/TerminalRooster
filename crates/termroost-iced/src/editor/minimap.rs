//! The file in miniature, in a strip at the right edge of the file editor.
//!
//! Each character is drawn a pixel wide in the editor's font, in the color
//! its code has, the lines changed since the last commit are marked beside
//! them, and the part in view is shaded. A file with more lines than fit
//! moves through the strip as it is scrolled. So that all of a long file
//! can be seen at once all the same, a lane at the strip's right edge
//! stands for the whole file whatever its length: the same marks, and a
//! thumb where the view is. Pressing either goes to that part of the file,
//! and dragging on scrolls.
//!
//! The text is drawn into pictures of [`TILE`] lines each, kept while what
//! is in them stays the same: scrolling moves them, and typing draws again
//! only the one typed in.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::OnceLock;

use iced::advanced::graphics::text::{self as graphics_text, cosmic_text};
use iced::advanced::image::{self, Renderer as _};
use iced::advanced::{Renderer as _, renderer};
use iced::{Color, Point, Rectangle, Theme};
use termroost_core::git::LineChange;
use unicode_width::UnicodeWidthChar as _;

use super::highlight::{DocHighlighter, Piece};
use crate::theme::{self, Tone};

/// How wide the strip is.
pub(super) const WIDTH: f32 = EDGE + BAR + GAP + COLUMNS as f32 * COLUMN + GAP + LANE;
/// An editor narrower than this has no strip: its text needs the room.
pub(super) const HIDE_BELOW: f32 = 480.0;
/// How tall a line of the file is here.
const ROW: f32 = 3.0;
/// How wide a character is, and how many of a line are shown.
const COLUMN: f32 = 1.0;
const COLUMNS: usize = 90;
/// The text is drawn this many times finer than the screen's pixels at
/// their usual size: sharp on a screen that doubles them, smoothed down on
/// one that doesn't.
const DENSITY: usize = 2;
/// A character's place in a picture, in its pixels: a column across, and a
/// row down, of which the top `GLYPH` are the character and the rest the
/// space between lines.
const CELL_W: usize = COLUMN as usize * DENSITY;
const CELL_H: usize = ROW as usize * DENSITY;
const GLYPH: usize = CELL_H - 1;
/// How many lines a picture holds, and its size.
const TILE: usize = 64;
const TILE_W: usize = COLUMNS * CELL_W;
const TILE_H: usize = TILE * CELL_H;
/// How strongly the text is drawn.
const OPACITY: f32 = 1.0;
/// Thin strokes are drawn stronger than they cover (a power below 1), so
/// that text shrunk to a pixel a character stays legible.
const LIFT: f32 = 0.8;
/// The line that sets the strip off from the text.
const EDGE: f32 = 1.0;
/// The marks of changed lines, left of the lines.
const BAR: f32 = 3.0;
const GAP: f32 = 3.0;
/// The lane that stands for the whole file.
const LANE: f32 = 7.0;
/// The lane's thumb is this tall at least, to be seen and held in a long file.
const MIN_THUMB: f32 = 18.0;
/// A mark in the lane is this tall at least.
const MIN_MARK: f32 = 2.0;
/// How thick the mark of removed lines is.
const REMOVED: f32 = 2.0;

/// The strip, and what of the file it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Minimap {
    strip: Rectangle,
    /// How many lines the file has: one at least.
    lines: usize,
    /// The first line in view.
    first: usize,
    /// How many lines are in view.
    visible: usize,
    /// How many lines fit in the view.
    page: usize,
}

/// The strip held with the mouse button down: where it was pressed, how far
/// down the file the view was then, and how far the pointer goes to take
/// the view from the file's start to its end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Drag {
    y: f32,
    fraction: f32,
    track: f32,
}

impl Minimap {
    /// The strip at `strip`, of the text in `buffer` as it is laid out in a
    /// view `text_height` tall.
    pub(super) fn new(strip: Rectangle, buffer: &cosmic_text::Buffer, text_height: f32) -> Minimap {
        let lines = buffer.lines.len().max(1);
        let first = buffer.scroll().line.min(lines - 1);
        let last = buffer.layout_runs().map(|run| run.line_i).max().unwrap_or(first).max(first);
        let row = buffer.metrics().line_height.max(1.0);
        Minimap { strip, lines, first, visible: last - first + 1, page: ((text_height / row) as usize).max(1) }
    }

    /// The first line in view.
    pub(super) fn first(&self) -> usize {
        self.first
    }

    /// Whether `at` is on the strip.
    pub(super) fn holds(&self, at: Point) -> bool {
        self.strip.contains(at)
    }

    /// Where the lines of the file are drawn.
    fn body(&self) -> Rectangle {
        Rectangle { x: self.strip.x + EDGE, width: self.strip.width - EDGE - LANE, ..self.strip }
    }

    fn lane(&self) -> Rectangle {
        Rectangle { x: self.strip.x + self.strip.width - LANE, width: LANE, ..self.strip }
    }

    /// How many lines the strip has room for.
    fn rows(&self) -> usize {
        ((self.strip.height / ROW) as usize).max(1)
    }

    /// The last line the view can start at.
    fn max_top(&self) -> usize {
        self.lines.saturating_sub(self.page)
    }

    /// How far down the file the view is: 0 at its start, 1 at its end.
    fn fraction(&self) -> f32 {
        match self.max_top() {
            0 => 0.0,
            max => (self.first as f32 / max as f32).min(1.0),
        }
    }

    /// The first line the strip shows: the file moves through it as the
    /// view moves through the file.
    fn start(&self) -> usize {
        let hidden = self.lines.saturating_sub(self.rows());
        ((self.fraction() * hidden as f32).round() as usize).min(hidden).min(self.first)
    }

    /// The lines the strip shows: from the first one, as far as there is
    /// room, or the file goes.
    fn shown(&self) -> Range<usize> {
        let start = self.start();
        start..(start + self.rows()).min(self.lines)
    }

    /// The pictures the lines shown are in.
    fn tiles(&self) -> Range<usize> {
        let shown = self.shown();
        shown.start / TILE..shown.end.div_ceil(TILE)
    }

    /// How far down the file the lines in the strip's pictures go: as far
    /// as their look is needed.
    pub(super) fn wanted(&self) -> usize {
        (self.tiles().end * TILE).min(self.lines)
    }

    /// The shade over the lines in view.
    fn slider(&self) -> Rectangle {
        let body = self.body();
        let top = (self.first - self.start()) as f32 * ROW;
        let height = (self.visible as f32 * ROW).min(body.height - top).max(0.0);
        Rectangle { y: body.y + top, height, ..body }
    }

    /// The lane's thumb: as much of the lane as the view is of the file.
    fn thumb(&self) -> Rectangle {
        let lane = self.lane();
        let height =
            (self.page as f32 / self.lines as f32 * lane.height).clamp(MIN_THUMB.min(lane.height), lane.height);
        Rectangle { y: lane.y + self.fraction() * (lane.height - height), height, ..lane }
    }

    /// The line the view starts at once the strip is pressed at `at`, to
    /// have what was pressed in its middle. `None` for a press on the part
    /// in view, which is held where it is.
    pub(super) fn pressed(&self, at: Point) -> Option<usize> {
        let line = if at.x >= self.lane().x {
            if self.thumb().contains(at) {
                return None;
            }
            ((at.y - self.strip.y) / self.strip.height * self.lines as f32) as usize
        } else {
            if self.slider().contains(at) {
                return None;
            }
            self.start() + ((at.y - self.strip.y).max(0.0) / ROW) as usize
        };
        Some(line.min(self.lines - 1).saturating_sub(self.page / 2).min(self.max_top()))
    }

    /// Takes hold of the strip at `at`, to drag on from there.
    pub(super) fn grab(&self, at: Point) -> Drag {
        let track = if at.x >= self.lane().x {
            self.lane().height - self.thumb().height
        } else {
            // The shade goes down the strip as the view goes down the file,
            // as far as the lines shown go.
            self.lines.min(self.rows()).saturating_sub(self.page) as f32 * ROW
        };
        Drag { y: at.y, fraction: self.fraction(), track }
    }

    /// The line the view starts at with the pointer `drag` holds the strip
    /// by moved to `y`. `None` when all of the file is in view.
    pub(super) fn dragged(&self, drag: Drag, y: f32) -> Option<usize> {
        if drag.track <= 0.0 || self.max_top() == 0 {
            return None;
        }
        let fraction = (drag.fraction + (y - drag.y) / drag.track).clamp(0.0, 1.0);
        Some((fraction * self.max_top() as f32).round() as usize)
    }

    /// Draws the strip: the text of `buffer` in the colors `highlighter`
    /// read for it (`ink` where it read none), in pictures kept in
    /// `tiles`; the lines that `changes` say differ from the last commit;
    /// and where the view is, stronger while the strip is `held`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &self,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        ink: Color,
        buffer: &cosmic_text::Buffer,
        highlighter: &DocHighlighter,
        tiles: &mut Tiles,
        changes: &[(usize, LineChange)],
        held: bool,
    ) {
        let (strip, body, lane) = (self.strip, self.body(), self.lane());
        let fill = |renderer: &mut iced::Renderer, part: Rectangle, within: Rectangle, color: Color| {
            if let Some(bounds) = within.intersection(&part) {
                renderer.fill_quad(renderer::Quad { bounds, ..renderer::Quad::default() }, color);
            }
        };
        fill(renderer, Rectangle { width: EDGE, ..strip }, strip, ink.scale_alpha(0.1));

        // The lines, from the first one shown, over the shade of those in
        // view; in a layer of their own, which keeps the pictures to the strip.
        let Range { start, end } = self.shown();
        renderer.with_layer(body, |renderer| {
            fill(renderer, self.slider(), body, ink.scale_alpha(if held { 0.2 } else { 0.12 }));
            let text = Rectangle { x: body.x + BAR + GAP, width: TILE_W as f32 / DENSITY as f32, ..body };
            let ink = ink.into_rgba8();
            // Tab stops as far apart as the editor has them.
            let tab = usize::from(buffer.tab_width()).max(1);
            tiles.0.retain(|tile, _| self.tiles().contains(tile));
            for tile in self.tiles() {
                let range = tile * TILE..((tile + 1) * TILE).min(buffer.lines.len());
                let lines = || range.clone().map(|line| (buffer.lines[line].text(), highlighter.look(line)));
                let print = tile_print(lines(), ink, tab);
                let picture = match tiles.0.get(&tile) {
                    Some((drawn, picture)) if *drawn == print => picture.clone(),
                    _ => {
                        let pixels = paint(lines(), ink, tab);
                        let picture = image::Handle::from_rgba(TILE_W as u32, TILE_H as u32, pixels);
                        let _ = tiles.0.insert(tile, (print, picture.clone()));
                        picture
                    }
                };
                let y = body.y + (tile * TILE) as f32 * ROW - start as f32 * ROW;
                let bounds = Rectangle { y, height: TILE as f32 * ROW, ..text };
                let picture =
                    image::Image::new(picture).filter_method(image::FilterMethod::Linear).snap(true).opacity(OPACITY);
                renderer.draw_image(picture, bounds, body);
            }
        });

        // What changed among them, beside them: in a layer over theirs, as
        // the dash where lines were removed reaches into the text.
        let shown = &changes[changes.partition_point(|(line, _)| *line < start)..];
        let shown = &shown[..shown.partition_point(|(line, _)| *line < end)];
        renderer.with_layer(body, |renderer| {
            for (line, count, change) in stretches(shown) {
                let y = body.y + (line - start) as f32 * ROW;
                let mark = match change {
                    LineChange::Added | LineChange::Changed => {
                        Rectangle { y, width: BAR, height: count as f32 * ROW, ..body }
                    }
                    // Between two lines: a dash across where they meet.
                    LineChange::RemovedAbove => {
                        Rectangle { y: y - REMOVED / 2.0, width: BAR + GAP + 4.0, height: REMOVED, ..body }
                    }
                    LineChange::RemovedBelow => {
                        Rectangle { y: y + ROW - REMOVED / 2.0, width: BAR + GAP + 4.0, height: REMOVED, ..body }
                    }
                };
                fill(renderer, mark, body, theme::tone_color(theme, tone(change)));
            }
        });

        // The whole file, top to bottom.
        fill(renderer, self.thumb(), lane, ink.scale_alpha(if held { 0.36 } else { 0.22 }));
        let per_line = lane.height / self.lines as f32;
        // Marks that come to the same spot of the lane are drawn once.
        let mut drawn: Option<(Tone, f32)> = None;
        for (line, count, change) in stretches(changes) {
            let tone = tone(change);
            let removed = matches!(change, LineChange::RemovedAbove | LineChange::RemovedBelow);
            let below = if change == LineChange::RemovedBelow { 1.0 } else { 0.0 };
            let height = if removed { MIN_MARK } else { (count as f32 * per_line).max(MIN_MARK) };
            let y = (lane.y + (line as f32 + below) * per_line).min(lane.y + lane.height - height);
            if drawn.is_some_and(|(last, bottom)| last == tone && y + height <= bottom + 0.5) {
                continue;
            }
            drawn = Some((tone, y + height));
            let mark = Rectangle { x: lane.x + 1.0, y, width: LANE - 2.0, height };
            fill(renderer, mark, lane, theme::tone_color(theme, tone));
        }
    }
}

/// The color a change is marked in, as beside the line numbers.
fn tone(change: LineChange) -> Tone {
    match change {
        LineChange::Added => Tone::Success,
        LineChange::Changed => Tone::Accent,
        LineChange::RemovedAbove | LineChange::RemovedBelow => Tone::Danger,
    }
}

/// The pictures of the strip's text, by where they are in the file (the
/// first [`TILE`] lines are picture 0), each with a fingerprint of what it
/// shows.
#[derive(Default)]
pub(super) struct Tiles(HashMap<usize, (u64, image::Handle)>);

/// A line of text and how it looks, if that is known.
type Line<'a> = (&'a str, Option<&'a [Piece]>);

/// The characters of a line that are drawn, as far as the strip is wide:
/// the column each starts in, how many it takes, and its color. A tab goes
/// on to the next stop, `tab` columns apart; a wide character (in Chinese,
/// an emoji) takes two, and an accent put on the one before it none.
/// `look` says how the line looks; where it says nothing, the color is `ink`.
fn characters<'a>(
    text: &'a str,
    look: &'a [Piece],
    ink: [u8; 4],
    tab: usize,
) -> impl Iterator<Item = (usize, usize, char, [u8; 4])> + 'a {
    let (mut column, mut piece) = (0, 0);
    text.char_indices()
        .map_while(move |(at, c)| {
            let here = column;
            if here >= COLUMNS {
                return None;
            }
            let width = if c == '\t' { tab - column % tab } else { c.width().unwrap_or(0) };
            column += width;
            while look.get(piece).is_some_and(|p| at >= p.end as usize) {
                piece += 1;
            }
            Some((here, width, c, look.get(piece).and_then(|p| p.color).unwrap_or(ink)))
        })
        .filter(|&(_, width, c, _)| width > 0 && !c.is_whitespace())
}

/// A picture of `lines`, one under another: each character in its color.
fn paint<'a>(lines: impl Iterator<Item = Line<'a>>, ink: [u8; 4], tab: usize) -> Vec<u8> {
    let glyphs = glyphs();
    // Where nothing is drawn: the text's color, but wholly see-through, so
    // that smoothing the picture doesn't darken the characters' edges.
    let mut pixels = [ink[0], ink[1], ink[2], 0].repeat(TILE_W * TILE_H);
    for (row, (text, look)) in lines.take(TILE).enumerate() {
        for (start, width, c, [r, g, b, a]) in characters(text, look.unwrap_or_default(), ink, tab) {
            let mask = glyphs.of(c);
            for column in (start..start + width).take_while(|&column| column < COLUMNS) {
                // The whole of its place takes its color, the space under it too.
                for y in 0..CELL_H {
                    let at = ((row * CELL_H + y) * TILE_W + column * CELL_W) * 4;
                    for x in 0..CELL_W {
                        let cover = if y < GLYPH { mask[y * CELL_W + x] } else { 0 };
                        let alpha = (u16::from(cover) * u16::from(a) / 255) as u8;
                        pixels[at + x * 4..at + x * 4 + 4].copy_from_slice(&[r, g, b, alpha]);
                    }
                }
            }
        }
    }
    pixels
}

/// What a picture of `lines` in `ink` shows: when this changes, the picture
/// is drawn again. Only what is drawn counts, so typing past the strip's
/// width draws nothing again.
fn tile_print<'a>(lines: impl Iterator<Item = Line<'a>>, ink: [u8; 4], tab: usize) -> u64 {
    let mut hasher = DefaultHasher::new();
    ink.hash(&mut hasher);
    for (text, look) in lines {
        for drawn in characters(text, look.unwrap_or_default(), ink, tab) {
            drawn.hash(&mut hasher);
        }
        // Where the next line starts.
        usize::MAX.hash(&mut hasher);
    }
    hasher.finish()
}

/// How much of each pixel of its place in a picture a character covers,
/// from 0 to 255: `CELL_W` across, `GLYPH` down.
type Mask = [u8; CELL_W * GLYPH];

/// The characters as the strip draws them.
struct Glyphs {
    /// From `!` to `~`.
    ascii: Vec<Mask>,
    /// Any other character.
    other: Mask,
}

impl Glyphs {
    fn of(&self, c: char) -> &Mask {
        let ascii = c.is_ascii_graphic().then(|| self.ascii.get(c as usize - '!' as usize)).flatten();
        ascii.unwrap_or(&self.other)
    }

    /// Every character alike, as tall as a small letter: for when the
    /// editor's font can't be drawn.
    fn plain() -> Glyphs {
        let mut other = [0; CELL_W * GLYPH];
        other[2 * CELL_W..].fill(150);
        Glyphs { ascii: Vec::new(), other }
    }
}

/// The characters, made the first time they are drawn.
fn glyphs() -> &'static Glyphs {
    static GLYPHS: OnceLock<Glyphs> = OnceLock::new();
    GLYPHS.get_or_init(|| shrunk().unwrap_or_else(Glyphs::plain))
}

/// The characters from `!` to `~` in the editor's font: drawn large, and
/// shrunk to a few pixels each by how much of each pixel they cover.
/// `None` when the font draws no letters.
fn shrunk() -> Option<Glyphs> {
    /// How large the characters are drawn to be measured.
    const SIZE: f32 = 64.0;
    let chars: String = ('!'..='~').collect();
    let mut font_system = graphics_text::font_system().write().ok()?;
    let fonts = font_system.raw();
    let mut buffer = cosmic_text::Buffer::new(fonts, cosmic_text::Metrics::new(SIZE, SIZE * 2.0));
    buffer.set_size(fonts, None, None);
    let attrs = graphics_text::to_attributes(theme::MONO);
    buffer.set_text(fonts, &chars, &attrs, cosmic_text::Shaping::Basic, None);
    buffer.shape_until_scroll(fonts, false);

    // Each character: where its place starts and how wide it is, and its
    // image with the image's top left corner, from where the line starts
    // on its baseline.
    let mut rasterizer = cosmic_text::SwashCache::new();
    let mut drawn = Vec::new();
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let Some(c) = chars.get(glyph.start..glyph.end).and_then(|s| s.chars().next()) else { continue };
            let physical = glyph.physical((0.0, 0.0), 1.0);
            let Some(image) = rasterizer.get_image_uncached(fonts, physical.cache_key) else { continue };
            if !matches!(image.content, cosmic_text::SwashContent::Mask) {
                continue;
            }
            let corner = (physical.x + image.placement.left, physical.y - image.placement.top);
            drawn.push((c, glyph.x, glyph.w, corner, image));
        }
    }
    // The rows go from the top of the tallest letter or digit to the bottom
    // of the lowest; what goes past (`_`, brackets) counts in the edge rows.
    let letters = || drawn.iter().filter(|(c, ..)| c.is_ascii_alphanumeric());
    let top = letters().map(|(.., (_, y), _)| *y).min()?;
    let bottom = letters().map(|(.., (_, y), image)| y + image.placement.height as i32).max()?;
    let height = (bottom - top).max(1) as f32;

    let mut covered: Vec<(char, [f32; CELL_W * GLYPH])> = Vec::new();
    for (c, left, width, (x, y), image) in &drawn {
        let mut cover = [0.0; CELL_W * GLYPH];
        let across = (image.placement.width as usize).max(1);
        for (i, alpha) in image.data.iter().enumerate().filter(|(_, alpha)| **alpha > 0) {
            // The middle of the image's pixel.
            let px = (x + (i % across) as i32) as f32 + 0.5;
            let py = (y + (i / across) as i32) as f32 + 0.5;
            let column = ((px - left) / width.max(1.0) * CELL_W as f32).clamp(0.0, (CELL_W - 1) as f32) as usize;
            let row = ((py - top as f32) / height * GLYPH as f32).clamp(0.0, (GLYPH - 1) as f32) as usize;
            cover[row * CELL_W + column] += f32::from(*alpha) / 255.0;
        }
        let area = width.max(1.0) / CELL_W as f32 * height / GLYPH as f32;
        covered.push((*c, cover.map(|sum| sum / area)));
    }

    // A small letter's strongest pixel is drawn in full, and the rest as
    // much stronger: shrunk that far, a stroke covers a third of a pixel.
    let small: Vec<f32> = covered
        .iter()
        .filter(|(c, _)| c.is_ascii_lowercase())
        .map(|(_, cover)| cover.iter().copied().fold(0.0, f32::max))
        .collect();
    let gain = small.len() as f32 / small.iter().sum::<f32>().max(f32::EPSILON);
    let mask =
        |cover: &[f32; CELL_W * GLYPH]| cover.map(|part| ((part * gain).min(1.0).powf(LIFT) * 255.0).round() as u8);

    // Any other character: as the small letters are on average.
    let mut average = [0.0; CELL_W * GLYPH];
    for (_, cover) in covered.iter().filter(|(c, _)| c.is_ascii_lowercase()) {
        for (sum, part) in average.iter_mut().zip(cover) {
            *sum += part / small.len().max(1) as f32;
        }
    }
    let other = mask(&average);
    let mut ascii = vec![other; ('!'..='~').count()];
    for (c, cover) in &covered {
        ascii[*c as usize - '!' as usize] = mask(cover);
    }
    Some(Glyphs { ascii, other })
}

/// `changes` with lines next to each other that were added, or changed,
/// taken together: where each stretch starts, and how many lines it is.
fn stretches(changes: &[(usize, LineChange)]) -> impl Iterator<Item = (usize, usize, LineChange)> + '_ {
    changes
        .chunk_by(|a, b| a.1 == b.1 && b.0 == a.0 + 1 && matches!(a.1, LineChange::Added | LineChange::Changed))
        .map(|stretch| (stretch[0].0, stretch.len(), stretch[0].1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: [u8; 4] = [200, 200, 200, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];
    /// Tab stops as far apart as the editor has them unless told otherwise.
    const TAB: usize = 8;

    /// The characters, made from the bundled fonts as the app loads them:
    /// they are made once, so every test that draws loads the fonts first.
    fn with_fonts() -> &'static Glyphs {
        if let Ok(mut fonts) = graphics_text::font_system().write() {
            for font in theme::FONTS {
                fonts.load_font(std::borrow::Cow::Borrowed(font));
            }
        }
        glyphs()
    }

    fn columns_of(text: &str) -> Vec<(usize, char)> {
        characters(text, &[], INK, TAB).map(|(column, _, c, _)| (column, c)).collect()
    }

    #[test]
    fn a_line_is_drawn_character_by_character() {
        assert_eq!(columns_of(""), []);
        assert_eq!(columns_of("    "), []);
        assert_eq!(columns_of("a b"), [(0, 'a'), (2, 'b')], "spaces apart");
        assert_eq!(columns_of("\tx\t\ty"), [(8, 'x'), (24, 'y')], "tabs go to the next stop");
        assert_eq!(columns_of(" \tx"), [(8, 'x')]);
        let four: Vec<usize> = characters("\tx", &[], INK, 4).map(|(column, ..)| column).collect();
        assert_eq!(four, [4], "as far apart as the editor has them");
        assert_eq!(columns_of("é→x"), [(0, 'é'), (1, '→'), (2, 'x')], "a column a character");
        assert_eq!(columns_of("中x"), [(0, '中'), (2, 'x')], "a wide one takes two");
        assert_eq!(columns_of("e\u{301}x\u{1b}y"), [(0, 'e'), (1, 'x'), (2, 'y')], "an accent added takes none");
        let long = "x".repeat(500);
        assert_eq!(columns_of(&long).len(), COLUMNS, "no further than the strip is wide");
        assert_eq!(columns_of(&format!("{}x", " ".repeat(COLUMNS))), []);
    }

    #[test]
    fn characters_take_the_color_of_their_piece() {
        // `let x` with the keyword red and the rest the text's own color.
        let look = [
            Piece { end: 3, color: Some(RED), bold: false, italic: false },
            Piece { end: 5, color: None, bold: false, italic: false },
        ];
        let colors: Vec<_> = characters("let x = 1", &look, INK, TAB).map(|(_, _, c, color)| (c, color)).collect();
        assert_eq!(
            colors,
            [('l', RED), ('e', RED), ('t', RED), ('x', INK), ('=', INK), ('1', INK)],
            "past the last piece: ink"
        );
        // Pieces end on byte counts, past characters of several bytes.
        let look = [
            Piece { end: 2, color: Some(RED), bold: false, italic: false },
            Piece { end: 3, color: None, bold: false, italic: false },
        ];
        let colors: Vec<_> = characters("éa", &look, INK, TAB).map(|(.., color)| color).collect();
        assert_eq!(colors, [RED, INK]);
    }

    /// How much of the texel at `x`, `y` of a picture is drawn, and in what.
    fn texel(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
        let at = (y * TILE_W + x) * 4;
        pixels[at..at + 4].try_into().unwrap()
    }

    /// How much is drawn in the place of the character at `column` of `row`.
    fn ink_in(pixels: &[u8], row: usize, column: usize) -> u32 {
        (0..CELL_H)
            .flat_map(|y| (0..CELL_W).map(move |x| (x, y)))
            .map(|(x, y)| u32::from(texel(pixels, column * CELL_W + x, row * CELL_H + y)[3]))
            .sum()
    }

    #[test]
    fn a_picture_has_each_character_where_it_goes_in_its_color() {
        with_fonts();
        let look: &[Piece] = &[Piece { end: 2, color: Some(RED), bold: false, italic: false }];
        let lines: [Line; 3] = [("fn main", Some(look)), ("", None), ("  x.y", None)];
        let pixels = paint(lines.into_iter(), INK, TAB);
        assert_eq!(pixels.len(), TILE_W * TILE_H * 4);
        // Something is drawn for each character, nothing for spaces.
        for (row, column) in [(0, 0), (0, 1), (0, 3), (0, 6), (2, 2), (2, 3), (2, 4)] {
            assert!(ink_in(&pixels, row, column) > 0, "{row}, {column}");
        }
        for (row, column) in [(0, 2), (0, 7), (1, 0), (2, 0), (2, 5), (3, 0)] {
            assert_eq!(ink_in(&pixels, row, column), 0, "{row}, {column}");
        }
        // A dot is drawn lighter than a letter.
        assert!(ink_in(&pixels, 2, 3) < ink_in(&pixels, 2, 2));
        // `fn` is red, `main` the text's color, as is what is see-through.
        assert_eq!(texel(&pixels, 0, 3)[..3], RED[..3]);
        assert_eq!(texel(&pixels, 3 * CELL_W, 3)[..3], INK[..3]);
        assert_eq!(texel(&pixels, TILE_W - 1, TILE_H - 1), [200, 200, 200, 0]);
        // The bottom of each row is the space between lines.
        assert!((0..CELL_W * 7).all(|x| texel(&pixels, x, CELL_H - 1)[3] == 0));
    }

    #[test]
    fn a_wide_character_at_the_edge_is_cut_off() {
        with_fonts();
        // In the last line of a picture, so that drawing past the edge
        // would go past the end of the picture.
        let edge = format!("{}中", "x".repeat(COLUMNS - 1));
        let lines = std::iter::repeat_n("", TILE - 1).chain([edge.as_str()]).map(|text| (text, None));
        let pixels = paint(lines, INK, TAB);
        assert!(ink_in(&pixels, TILE - 1, COLUMNS - 1) > 0);
        // Wide, two columns of it are drawn.
        let pixels = paint(["中"].into_iter().map(|text| (text, None)), INK, TAB);
        assert!(ink_in(&pixels, 0, 0) > 0 && ink_in(&pixels, 0, 1) > 0 && ink_in(&pixels, 0, 2) == 0);
    }

    #[test]
    fn letters_are_drawn_as_the_font_has_them() {
        let glyphs = with_fonts();
        assert!(!glyphs.ascii.is_empty(), "the editor's font was drawn");
        let sum = |c: char| glyphs.of(c).iter().map(|&part| u32::from(part)).sum::<u32>();
        let top = |c: char| glyphs.of(c)[..CELL_W].iter().map(|&part| u32::from(part)).sum::<u32>();
        let bottom = |c: char| glyphs.of(c)[(GLYPH - 1) * CELL_W..].iter().map(|&part| u32::from(part)).sum::<u32>();
        // Tall letters reach higher than small ones, and some lower.
        assert!(top('l') > top('o'), "{:?} {:?}", glyphs.of('l'), glyphs.of('o'));
        assert!(bottom('g') > bottom('a'), "{:?} {:?}", glyphs.of('g'), glyphs.of('a'));
        // A full letter covers more than a dot or a dash.
        assert!(sum('M') > sum('.') && sum('M') > sum('-'));
        assert!(glyphs.of('é') == &glyphs.other && glyphs.of(' ') == &glyphs.other);
    }

    #[test]
    fn what_a_picture_shows_tells_when_to_draw_it_again() {
        let look: &[Piece] = &[Piece { end: 1, color: Some(RED), bold: false, italic: false }];
        let print = |lines: &[Line], ink| tile_print(lines.iter().copied(), ink, TAB);
        let base = print(&[("a", Some(look)), ("b", None)], INK);
        assert_eq!(base, print(&[("a", Some(look)), ("b", None)], INK));
        assert_ne!(base, print(&[("a", Some(look)), ("c", None)], INK), "the text changed");
        assert_ne!(base, print(&[("a", None), ("b", None)], INK), "the colors aren't known yet");
        assert_ne!(base, print(&[("a", Some(look)), ("b", None), ("", None)], INK), "a line was added");
        assert_ne!(base, print(&[("ab", Some(look))], INK), "a line was joined to the one before");
        assert_ne!(base, print(&[("a", Some(look)), ("b", None)], RED), "another color of text");
        assert_ne!(
            tile_print([("\tb", None)].into_iter(), INK, 8),
            tile_print([("\tb", None)].into_iter(), INK, 4),
            "tab stops further apart"
        );
        // Typed past the strip's width: nothing it shows changed.
        let long = "x".repeat(COLUMNS + 10);
        assert_eq!(print(&[(&long, None)], INK), print(&[(&format!("{long}typed"), None)], INK));
    }

    #[test]
    fn a_picture_is_as_large_as_its_lines_in_the_strip() {
        assert_eq!(CELL_W as f32, COLUMN * DENSITY as f32);
        assert_eq!(CELL_H as f32, ROW * DENSITY as f32);
        assert_eq!((TILE_W / DENSITY) as f32, COLUMNS as f32 * COLUMN);
    }

    #[test]
    fn changed_lines_next_to_each_other_are_one_stretch() {
        use LineChange::{Added, Changed, RemovedAbove};
        let changes = [(2, Added), (3, Added), (4, Changed), (5, Changed), (5, RemovedAbove), (9, Added), (11, Added)];
        let found: Vec<_> = stretches(&changes).collect();
        assert_eq!(found, [(2, 2, Added), (4, 2, Changed), (5, 1, RemovedAbove), (9, 1, Added), (11, 1, Added)]);
        // Where lines were removed is a place each, not a stretch.
        let removed: Vec<_> = stretches(&[(1, RemovedAbove), (2, RemovedAbove)]).collect();
        assert_eq!(removed, [(1, 1, RemovedAbove), (2, 1, RemovedAbove)]);
    }

    /// A strip 300 tall (room for 100 lines) at the right of a view that
    /// starts at line `first` of `lines` and shows 20.
    fn strip(lines: usize, first: usize) -> Minimap {
        let strip = Rectangle { x: 500.0, y: 10.0, width: WIDTH, height: 300.0 };
        Minimap { strip, lines, first, visible: 20.min(lines - first), page: 20 }
    }

    /// A point on the lines of the strip, `y` down it; and one on its lane.
    fn on_lines(y: f32) -> Point {
        Point::new(520.0, 10.0 + y)
    }

    fn on_lane(y: f32) -> Point {
        Point::new(500.0 + WIDTH - 3.0, 10.0 + y)
    }

    #[test]
    fn a_short_file_is_all_in_the_strip() {
        let mini = strip(60, 10);
        assert_eq!(mini.start(), 0);
        let slider = mini.slider();
        assert_eq!((slider.y, slider.height), (10.0 + 10.0 * ROW, 20.0 * ROW));
        // A press below the part in view: that line comes to the middle.
        assert_eq!(mini.pressed(on_lines(50.0 * ROW + 1.0)), Some(40));
        // Past the last line: the end of the file.
        assert_eq!(mini.pressed(on_lines(290.0)), Some(40));
        assert_eq!(mini.pressed(on_lines(1.0)), Some(0));
        // On the part in view: held, not moved.
        assert_eq!(mini.pressed(on_lines(15.0 * ROW)), None);
    }

    #[test]
    fn a_long_file_moves_through_the_strip() {
        // 1000 lines, of which the strip shows 100.
        assert_eq!(strip(1000, 0).start(), 0);
        assert_eq!(strip(1000, 980).start(), 900, "at the end: its last hundred lines");
        let mini = strip(1000, 490);
        assert_eq!(mini.start(), 450);
        assert_eq!(mini.slider().y, 10.0 + 40.0 * ROW);
        // The line pressed is one of those shown.
        assert_eq!(mini.pressed(on_lines(10.0 * ROW + 1.0)), Some(450));
        // The lane is the whole file: its middle is line 500.
        assert_eq!(mini.pressed(on_lane(150.0)), None, "on the thumb: held");
        assert_eq!(strip(1000, 0).pressed(on_lane(150.0)), Some(490));
        assert_eq!(strip(1000, 0).pressed(on_lane(299.0)), Some(980));
        let thumb = strip(1000, 980).thumb();
        assert_eq!((thumb.y + thumb.height, thumb.height), (310.0, MIN_THUMB));
    }

    #[test]
    fn the_pictures_drawn_are_those_of_the_lines_shown() {
        // All of a short file: in the first picture.
        assert_eq!((strip(60, 10).tiles(), strip(60, 10).wanted()), (0..1, 60));
        // Lines 450 to 549 of a long one: in pictures 7 and 8, to line 575.
        let mini = strip(1000, 490);
        assert_eq!((mini.shown(), mini.tiles(), mini.wanted()), (450..550, 7..9, 576));
        assert_eq!(strip(1000, 980).wanted(), 1000, "no further than the file goes");
    }

    #[test]
    fn dragging_scrolls_as_far_as_the_pointer_goes() {
        // The shade of 20 lines has 80 lines of the strip to go down.
        let mini = strip(1000, 0);
        let drag = mini.grab(on_lines(5.0));
        assert_eq!(mini.dragged(drag, 15.0), Some(0), "where it was pressed");
        assert_eq!(mini.dragged(drag, 15.0 + 40.0 * ROW), Some(490), "half way down");
        assert_eq!(mini.dragged(drag, 2000.0), Some(980), "no further than the end");
        assert_eq!(mini.dragged(drag, -50.0), Some(0));
        // By the lane's thumb: from the top of the lane to its bottom.
        let drag = mini.grab(on_lane(5.0));
        assert_eq!(mini.dragged(drag, 15.0 + (300.0 - MIN_THUMB) / 2.0), Some(490));
        // A file that is all in view doesn't scroll.
        let small = strip(12, 0);
        assert_eq!(small.dragged(small.grab(on_lines(5.0)), 200.0), None);
        assert_eq!(small.pressed(on_lines(100.0)), Some(0));
    }
}
