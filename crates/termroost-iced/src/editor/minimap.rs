//! The file in miniature, in a strip at the right edge of the file editor.
//!
//! Each line is a row of dashes where it has text, the lines changed since
//! the last commit are marked beside it, and the part in view is shaded. A
//! file with more lines than fit moves through the strip as it is scrolled.
//! So that all of a long file can be seen at once all the same, a lane at
//! the strip's right edge stands for the whole file whatever its length:
//! the same marks, and a thumb where the view is. Pressing either goes to
//! that part of the file, and dragging on scrolls.

use iced::advanced::graphics::text::cosmic_text;
use iced::advanced::{Renderer as _, renderer};
use iced::{Color, Point, Rectangle, Theme};
use termroost_core::git::LineChange;

use crate::theme::{self, Tone};

/// How wide the strip is.
pub(super) const WIDTH: f32 = EDGE + BAR + GAP + COLUMNS as f32 * COLUMN + GAP + LANE;
/// An editor narrower than this has no strip: its text needs the room.
pub(super) const HIDE_BELOW: f32 = 480.0;
/// How tall a line of the file is here, and how much of that its dashes take.
const ROW: f32 = 3.0;
const INK: f32 = 2.0;
/// How wide a character is, and how many of a line are shown.
const COLUMN: f32 = 1.0;
const COLUMNS: usize = 90;
/// How far apart tab stops are, in characters.
const TAB: usize = 4;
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

    /// Draws the strip: the text of `buffer` in the color `ink`, the lines
    /// that `changes` say differ from the last commit, and where the view
    /// is, stronger while the strip is `held`.
    pub(super) fn draw(
        &self,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        ink: Color,
        buffer: &cosmic_text::Buffer,
        changes: &[(usize, LineChange)],
        held: bool,
    ) {
        let (strip, body, lane) = (self.strip, self.body(), self.lane());
        let mut fill = |part: Rectangle, within: Rectangle, color: Color| {
            if let Some(bounds) = within.intersection(&part) {
                renderer.fill_quad(renderer::Quad { bounds, ..renderer::Quad::default() }, color);
            }
        };
        fill(Rectangle { width: EDGE, ..strip }, strip, ink.scale_alpha(0.1));

        // The lines, from the first one shown.
        let start = self.start();
        let end = (start + self.rows()).min(buffer.lines.len());
        let text_x = body.x + BAR + GAP;
        let dashes = ink.scale_alpha(0.42);
        for (row, line) in buffer.lines.get(start..end).unwrap_or_default().iter().enumerate() {
            let y = body.y + row as f32 * ROW;
            runs(line.text(), |from, to| {
                let dash =
                    Rectangle { x: text_x + from as f32 * COLUMN, y, width: (to - from) as f32 * COLUMN, height: INK };
                fill(dash, body, dashes);
            });
        }
        // What changed among them, beside them.
        let shown = &changes[changes.partition_point(|(line, _)| *line < start)..];
        let shown = &shown[..shown.partition_point(|(line, _)| *line < end)];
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
            fill(mark, body, theme::tone_color(theme, tone(change)));
        }
        fill(self.slider(), body, ink.scale_alpha(if held { 0.2 } else { 0.12 }));

        // The whole file, top to bottom.
        fill(self.thumb(), lane, ink.scale_alpha(if held { 0.36 } else { 0.22 }));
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
            fill(Rectangle { x: lane.x + 1.0, y, width: LANE - 2.0, height }, lane, theme::tone_color(theme, tone));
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

/// The stretches of `text` that have something in them, each from its
/// first column to the one past its last, as far as the strip shows a
/// line. Words a single space apart are one stretch.
fn runs(text: &str, mut each: impl FnMut(usize, usize)) {
    let mut column = 0;
    let mut run: Option<(usize, usize)> = None;
    for c in text.chars() {
        if column >= COLUMNS {
            break;
        }
        if c == '\t' {
            column += TAB - column % TAB;
        } else if c.is_whitespace() {
            column += 1;
        } else {
            match &mut run {
                Some((_, end)) if column <= *end + 1 => *end = column + 1,
                _ => {
                    if let Some((from, to)) = run.replace((column, column + 1)) {
                        each(from, to);
                    }
                }
            }
            column += 1;
        }
    }
    if let Some((from, to)) = run {
        each(from, to);
    }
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

    fn runs_of(text: &str) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        runs(text, |from, to| found.push((from, to)));
        found
    }

    #[test]
    fn a_line_is_dashes_where_it_has_text() {
        assert_eq!(runs_of(""), []);
        assert_eq!(runs_of("    "), []);
        assert_eq!(runs_of("fn main() {"), [(0, 11)], "a space apart: one stretch");
        assert_eq!(runs_of("    let x = 1;  // why"), [(4, 14), (16, 22)]);
        assert_eq!(runs_of("\tx\t\ty"), [(4, 5), (12, 13)], "tabs go to the next stop");
        assert_eq!(runs_of(" \tx"), [(4, 5)]);
        let long = "x".repeat(500);
        assert_eq!(runs_of(&long), [(0, COLUMNS)], "no further than the strip is wide");
        assert_eq!(runs_of(&format!("{}x", " ".repeat(COLUMNS))), []);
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
