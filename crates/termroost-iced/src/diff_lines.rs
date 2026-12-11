//! The lines of a hunk, drawn as a diff tool draws them: the old and the new
//! line number, a `+` or `-`, and the text, on green for added lines and on
//! red for removed ones. Long lines wrap. The text can be colored as code,
//! in the colors the file editor gives it.
//!
//! A widget of its own rather than a column of text widgets: a commit can
//! change thousands of lines. Its height comes from counting characters (the
//! font is monospaced), so no text is laid out, and only the lines in view
//! are drawn. Code is colored as far down as it is in view, a few
//! milliseconds' worth before each frame (a long hunk takes a few frames),
//! and kept.
//!
//! Lines can be pressed, and dragged over, to choose some of them (for
//! staging a few lines of a hunk); the app keeps which are chosen. Or their
//! text can be selected instead, to copy it; the app keeps what is selected.
//! And right-clicked, for a menu: the line it is for is marked while it is
//! open.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::text::{self, Paragraph as _, Renderer as _};
use iced::advanced::widget::{self, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::alignment::Vertical;
use iced::time::{Duration, Instant};
use iced::{
    Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Size, Theme, font, keyboard, window,
};
use termroost_core::git::{DiffLine, FileDiff, LineKind};

use crate::editor::code_theme::CodeTheme;
use crate::editor::highlight::{self, Highlight, Highlighter};
use crate::theme::{self, MONO};

/// Space before the line numbers, and after the text.
const PADDING: f32 = 8.0;
/// Width of the bar that marks chosen lines.
const BAR: f32 = 3.0;
/// Columns a tab advances to the next multiple of.
const TAB: usize = 4;
/// Row height over the font size.
const LINE_FACTOR: f32 = 1.4;
/// Lines longer than this (in bytes) aren't colored: they are seldom read
/// (minified code, data), and slow to color (a line of JavaScript this
/// long took about 4 ms in a release build).
const HIGHLIGHT_MAX: usize = 1000;
/// Time a frame spends coloring code before it is drawn, at most. The hunks
/// in view share it, as it counts from the frame's start: coloring a long
/// hunk takes a few frames instead of stopping the window (the changes are
/// read again every few seconds, and each read colors them anew).
const HIGHLIGHT_BUDGET: Duration = Duration::from_millis(8);
/// Lines a hunk colors in a frame even when the frame is out of time, so
/// that it gets on.
const HIGHLIGHT_MIN: usize = 16;

type Paragraph = <iced::Renderer as text::Renderer>::Paragraph;

pub struct DiffLines<'a, M> {
    lines: &'a [DiffLine],
    /// Digits the line numbers get (the same for all hunks of a file, so
    /// they line up).
    digits: usize,
    font_size: f32,
    syntax: Option<Syntax<'a>>,
    file: Option<Rc<RefCell<FileColors>>>,
    chosen: Option<&'a BTreeSet<usize>>,
    marked: Option<usize>,
    on_press: Option<Box<dyn Fn(usize, keyboard::Modifiers) -> M + 'a>>,
    on_drag: Option<Box<dyn Fn(usize) -> M + 'a>>,
    on_menu: Option<Box<dyn Fn(usize) -> M + 'a>>,
    /// The text selected, drawn as such.
    selected: Option<(TextPos, TextPos)>,
    select: Option<Select<'a, M>>,
}

/// A place in the text of the lines: before character `char` of line
/// `line` (counted in characters, a tab being one, without the `\r` of a
/// CRLF ending). A `line` past the last is the end of the last one, its
/// line break included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub line: usize,
    pub char: usize,
}

/// How a press in the text selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    /// From where it was pressed, as it is dragged.
    Caret,
    /// The word pressed (a double click), and whole words as it is dragged.
    Word,
    /// The line pressed (a triple click), and whole lines as it is dragged.
    Line,
    /// Up to where it was pressed, from where the selection started (Shift
    /// held).
    Extend,
}

/// What selecting the text sends.
struct Select<'a, M> {
    /// Whether a selection is being dragged, from these lines or others
    /// shown with them: the pointer then selects where it goes over these.
    dragging: bool,
    press: Box<dyn Fn(TextPos, Grab) -> M + 'a>,
    drag: Box<dyn Fn(TextPos) -> M + 'a>,
    release: M,
}

/// How lines are colored as code.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Syntax<'a> {
    /// The file the lines are from, whose language colors them, and where
    /// it was before, when renamed or copied (for the removed lines).
    path: &'a str,
    old_path: Option<&'a str>,
    /// The theme its colors are from.
    theme: CodeTheme,
}

impl<'a, M> DiffLines<'a, M> {
    pub fn new(lines: &'a [DiffLine], digits: usize, font_size: f32) -> Self {
        DiffLines {
            lines,
            digits,
            font_size,
            syntax: None,
            file: None,
            chosen: None,
            marked: None,
            on_press: None,
            on_drag: None,
            on_menu: None,
            selected: None,
            select: None,
        }
    }

    /// Colors the text as code in the language of file `path` (the removed
    /// lines in that of `old_path`, when it was renamed), in the colors of
    /// `theme`.
    pub fn highlight(mut self, path: &'a str, old_path: Option<&'a str>, theme: CodeTheme) -> Self {
        self.syntax = Some(Syntax { path, old_path, theme });
        self
    }

    /// With [`highlight`](Self::highlight): colors read from the whole
    /// file, once read as far as these lines. Their colors read on their
    /// own stand in until then.
    pub fn file_colors(mut self, colors: Option<Rc<RefCell<FileColors>>>) -> Self {
        self.file = colors;
        self
    }

    /// Lines drawn as chosen (indexes into the lines).
    pub fn chosen(mut self, chosen: Option<&'a BTreeSet<usize>>) -> Self {
        self.chosen = chosen;
        self
    }

    /// The line (an index into the lines) whose menu is open, marked.
    pub fn marked(mut self, line: Option<usize>) -> Self {
        self.marked = line;
        self
    }

    /// Lines can be chosen: `press` gets the line pressed and the modifier
    /// keys held, `drag` each line the pointer is then dragged onto.
    pub fn on_choose(
        mut self,
        press: impl Fn(usize, keyboard::Modifiers) -> M + 'a,
        drag: impl Fn(usize) -> M + 'a,
    ) -> Self {
        self.on_press = Some(Box::new(press));
        self.on_drag = Some(Box::new(drag));
        self
    }

    /// Right-clicking a line sends `menu` of it (its index), to open its
    /// menu.
    pub fn on_menu(mut self, menu: impl Fn(usize) -> M + 'a) -> Self {
        self.on_menu = Some(Box::new(menu));
        self
    }

    /// The text can be selected (instead of lines chosen), `selected` of it
    /// is: `press` gets where it was pressed and how, `drag` each place the
    /// pointer goes to over these lines while `dragging` (a selection
    /// started here or in lines shown with these), and `release` is sent
    /// when the button pressed here is let go.
    pub fn selectable(
        mut self,
        selected: Option<(TextPos, TextPos)>,
        dragging: bool,
        press: impl Fn(TextPos, Grab) -> M + 'a,
        drag: impl Fn(TextPos) -> M + 'a,
        release: M,
    ) -> Self {
        self.selected = selected;
        self.select = Some(Select { dragging, press: Box::new(press), drag: Box::new(drag), release });
        self
    }
}

/// How many digits line numbers up to `max` take.
pub fn digits(max: u32) -> usize {
    max.max(1).ilog10() as usize + 1
}

/// The size of the monospaced font's characters.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Metrics {
    font_size: f32,
    cell_w: f32,
    row_h: f32,
}

impl Metrics {
    fn measure(font_size: f32) -> Metrics {
        const SAMPLE: &str = "MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM";
        let paragraph = <iced::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
            content: SAMPLE,
            bounds: Size::INFINITE,
            size: Pixels(font_size),
            line_height: text::LineHeight::Relative(1.0),
            font: MONO,
            align_x: text::Alignment::Left,
            align_y: Vertical::Top,
            shaping: text::Shaping::Basic,
            wrapping: text::Wrapping::None,
        });
        let w = paragraph.min_bounds().width / SAMPLE.len() as f32;
        let cell_w = if w.is_finite() && w > 1.0 { w } else { font_size * 0.6 };
        Metrics { font_size, cell_w, row_h: (font_size * LINE_FACTOR).ceil() }
    }
}

/// Where each line's rows start, for the lines and width it was counted for.
#[derive(Debug, Default, PartialEq)]
struct Rows {
    /// The lines (by address and number), the columns of text a row holds,
    /// and the font size.
    key: (usize, usize, usize, u32),
    /// The first row of each line, then the number of rows.
    starts: Vec<usize>,
}

impl Rows {
    /// The columns of text a row holds.
    fn cols(&self) -> usize {
        self.key.2
    }
}

#[derive(Default)]
struct State {
    metrics: Option<Metrics>,
    rows: Rows,
    /// How the code looks, worked out before frames (see
    /// [`HIGHLIGHT_BUDGET`]).
    highlights: Option<Highlights>,
    /// Rows laid out as paragraphs in the last draw. The renderer only
    /// holds on to them weakly, so they are kept until the next one.
    laid_out: RefCell<Vec<Paragraph>>,
    /// The line last pressed or dragged onto, while the button is held.
    drag: Option<usize>,
    modifiers: keyboard::Modifiers,
    /// The last press in the text, to tell double and triple clicks.
    last_click: Option<mouse::Click>,
    /// Text is being selected from a press here: the button is held.
    selecting: bool,
    /// Where a selection was last dragged to over these lines.
    dragged_to: Option<TextPos>,
}

/// How a piece of text looks: its color (none: the diff's text color), and
/// whether it is bold or italic.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Look {
    color: Option<Color>,
    bold: bool,
    italic: bool,
}

impl Look {
    fn of(highlight: Highlight) -> Look {
        Look { color: highlight.color, bold: highlight.bold, italic: highlight.italic }
    }

    /// The monospaced font, bold or italic as this look is.
    fn font(self) -> Font {
        Font {
            weight: if self.bold { font::Weight::Bold } else { font::Weight::Normal },
            style: if self.italic { font::Style::Italic } else { font::Style::Normal },
            ..MONO
        }
    }
}

/// A piece of a line: where it ends (in bytes; it starts where the one
/// before it ends), and how it looks.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    end: usize,
    look: Look,
}

/// How a hunk's lines look as code, worked out as far down as needed.
struct Highlights {
    /// The lines (by address and number), and how they are colored.
    lines: (usize, usize),
    path: String,
    old_path: Option<String>,
    theme: CodeTheme,
    /// The old file's lines (context and removed) and the new file's
    /// (context and added) are read apart, each as its file goes on: a
    /// comment opened on a removed line doesn't run on in the new file.
    old: Highlighter,
    new: Highlighter,
    /// The spans of each line worked out so far.
    done: Vec<Vec<Span>>,
}

impl Highlights {
    fn new(lines: &[DiffLine], syntax: Syntax<'_>) -> Highlights {
        let highlighter = |path: &str| Highlighter::new(syntax.theme, &highlight::token(Path::new(path)));
        Highlights {
            lines: (lines.as_ptr() as usize, lines.len()),
            path: syntax.path.to_owned(),
            old_path: syntax.old_path.map(str::to_owned),
            theme: syntax.theme,
            old: highlighter(syntax.old_path.unwrap_or(syntax.path)),
            new: highlighter(syntax.path),
            done: Vec::new(),
        }
    }

    fn is_for(&self, lines: &[DiffLine], syntax: Syntax<'_>) -> bool {
        self.lines == (lines.as_ptr() as usize, lines.len())
            && self.path == syntax.path
            && self.old_path.as_deref() == syntax.old_path
            && self.theme == syntax.theme
    }

    /// Works out the lines of `lines` up to `last`, until `deadline` (but
    /// at least [`HIGHLIGHT_MIN`] of them). Whether it got there.
    fn work(&mut self, lines: &[DiffLine], last: usize, deadline: Instant) -> bool {
        let end = lines.len().min(last.saturating_add(1));
        let mut n = 0;
        while self.done.len() < end {
            if n >= HIGHLIGHT_MIN && Instant::now() >= deadline {
                return false;
            }
            let spans = self.read(&lines[self.done.len()]);
            self.done.push(spans);
            n += 1;
        }
        true
    }

    /// The spans of the next line.
    fn read(&mut self, line: &DiffLine) -> Vec<Span> {
        let text = code(&line.text);
        match line.kind {
            LineKind::Removed => spans(&mut self.old, text),
            LineKind::Added => spans(&mut self.new, text),
            LineKind::Context => {
                // Going through its highlights is what moves the old
                // file's scopes on, so they are drained, not dropped.
                self.old.highlight_line(text).for_each(drop);
                spans(&mut self.new, text)
            }
        }
    }
}

/// The spans of the next line `highlighter` reads, those next to each other
/// that look the same joined. None when it is all plain.
fn spans(highlighter: &mut Highlighter, text: &str) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for (range, highlight) in highlighter.highlight_line(text) {
        let look = Look::of(highlight);
        match out.last_mut() {
            Some(last) if last.look == look => last.end = range.end,
            _ => out.push(Span { end: range.end, look }),
        }
    }
    if out.iter().all(|s| s.look == Look::default()) {
        return Vec::new();
    }
    out
}

/// What a line is read as: without the `\r` of a CRLF ending, and empty
/// when too long to color (it then shows plain).
fn code(text: &str) -> &str {
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text.len() > HIGHLIGHT_MAX { "" } else { text }
}

/// A whole version of a file, which the lines of its hunks are from.
pub struct Source {
    text: String,
    /// Where each line is in the text, without its line break (or a `\r`
    /// before it).
    lines: Vec<Range<usize>>,
}

impl Source {
    pub fn new(text: String) -> Source {
        let mut lines = Vec::new();
        let mut start = 0;
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                lines.push(start..i);
                start = i + 1;
            }
        }
        if start < text.len() {
            lines.push(start..text.len());
        }
        for line in &mut lines {
            if text[line.clone()].ends_with('\r') {
                line.end -= 1;
            }
        }
        Source { text, lines }
    }

    /// Line `n` (counted from 1), if it has one.
    fn line(&self, n: u32) -> Option<&str> {
        let range = self.lines.get((n as usize).checked_sub(1)?)?;
        Some(&self.text[range.clone()])
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not the text: logs must not show what is in people's files.
        f.debug_struct("Source").field("lines", &self.lines.len()).finish()
    }
}

/// How a file's hunks look as code, read from the top of both versions of
/// the file: a hunk then goes on with what its file opened before it (a
/// comment, a docstring), where read on its own it would start afresh, and
/// take a docstring's end for a start. Shared by the file's hunks, and kept
/// while the file stays the same.
pub struct FileColors {
    old: Side,
    new: Side,
}

/// A version of the file, read as far down as needed.
struct Side {
    source: Arc<Source>,
    highlighter: Highlighter,
    /// The spans of its first lines.
    done: Vec<Vec<Span>>,
}

impl Side {
    fn new(source: Arc<Source>, path: &str, theme: CodeTheme) -> Side {
        let highlighter = Highlighter::new(theme, &highlight::token(Path::new(path)));
        Side { source, highlighter, done: Vec::new() }
    }

    /// Whether its first `upto` lines (all it has, if fewer) are read.
    fn has(&self, upto: usize) -> bool {
        self.done.len() >= upto.min(self.source.lines.len())
    }

    /// Reads its first `upto` lines until `deadline` (but at least
    /// [`HIGHLIGHT_MIN`] lines, counted in `n`). Whether it got there.
    fn work(&mut self, upto: usize, deadline: Instant, n: &mut usize) -> bool {
        while !self.has(upto) {
            if *n >= HIGHLIGHT_MIN && Instant::now() >= deadline {
                return false;
            }
            let range = self.source.lines[self.done.len()].clone();
            let spans = spans(&mut self.highlighter, code(&self.source.text[range]));
            self.done.push(spans);
            *n += 1;
        }
        true
    }
}

impl FileColors {
    /// For `file`, from its versions before and after the change, in colors
    /// for a dark interface or a light one. `None` unless its hunks are
    /// what those versions say (another version was read): their colors
    /// would then go with the wrong text.
    pub fn new(file: &FileDiff, old: Arc<Source>, new: Arc<Source>, theme: CodeTheme) -> Option<FileColors> {
        let fits = |source: &Source, n: Option<u32>, text: &str| {
            n.and_then(|n| source.line(n)) == Some(text.strip_suffix('\r').unwrap_or(text))
        };
        let fit = file.hunks.iter().flat_map(|h| &h.lines).all(|l| match l.kind {
            LineKind::Removed => fits(&old, l.old, &l.text),
            LineKind::Added => fits(&new, l.new, &l.text),
            LineKind::Context => fits(&old, l.old, &l.text) && fits(&new, l.new, &l.text),
        });
        fit.then(|| FileColors {
            old: Side::new(old, file.old_path.as_deref().unwrap_or(&file.path), theme),
            new: Side::new(new, &file.path, theme),
        })
    }

    /// The spans of `line`, a line of one of the file's hunks, once read.
    fn spans(&self, line: &DiffLine) -> Option<&[Span]> {
        let (side, n) = match line.kind {
            LineKind::Removed => (&self.old, line.old?),
            LineKind::Added | LineKind::Context => (&self.new, line.new?),
        };
        side.done.get((n as usize).checked_sub(1)?).map(Vec::as_slice)
    }

    /// Whether `lines` (of a hunk) are read.
    fn has(&self, lines: &[DiffLine]) -> bool {
        let (old, new) = reach(lines);
        self.old.has(old) && self.new.has(new)
    }

    /// Reads both versions as far as `lines` (of a hunk) need, until
    /// `deadline`. Whether it got there.
    fn work(&mut self, lines: &[DiffLine], deadline: Instant) -> bool {
        let (old, new) = reach(lines);
        let mut n = 0;
        self.old.work(old, deadline, &mut n) && self.new.work(new, deadline, &mut n)
    }
}

/// How far down each version of the file `lines` reach: the last removed
/// line (only those are colored from the old version), and the last line
/// of the new version.
fn reach(lines: &[DiffLine]) -> (usize, usize) {
    lines.iter().fold((0, 0), |(old, new), l| match l.kind {
        LineKind::Removed => (old.max(l.old.unwrap_or(0) as usize), new),
        LineKind::Added | LineKind::Context => (old, new.max(l.new.unwrap_or(0) as usize)),
    })
}

impl<M> DiffLines<'_, M> {
    fn metrics(&self, state: &State) -> Metrics {
        state.metrics.filter(|m| m.font_size == self.font_size).unwrap_or_else(|| Metrics::measure(self.font_size))
    }

    /// Where the text starts, past the line numbers and the sign.
    fn text_x(&self, m: &Metrics) -> f32 {
        PADDING + (2 * self.digits + 4) as f32 * m.cell_w
    }

    /// The line at `y` (from the widget's top), if any.
    fn line_at(state: &State, m: &Metrics, y: f32) -> Option<usize> {
        let row = (y / m.row_h).floor().max(0.0) as usize;
        let starts = &state.rows.starts;
        let line = starts.partition_point(|s| *s <= row).checked_sub(1)?;
        (line + 1 < starts.len()).then_some(line)
    }

    /// The place in the text at `at` (from the widget's top left): the gap
    /// between characters nearest to it with `nearest`, else the character
    /// it is on. Above or below the lines, their first or last row; left of
    /// the text, its start.
    fn pos_at(&self, state: &State, m: &Metrics, at: Point, nearest: bool) -> Option<TextPos> {
        let starts = &state.rows.starts;
        let rows = *starts.last()?;
        if rows == 0 || starts.len() != self.lines.len() + 1 {
            return None;
        }
        let row = ((at.y / m.row_h).floor().max(0.0) as usize).min(rows - 1);
        let line = starts.partition_point(|s| *s <= row) - 1;
        let cols = state.rows.cols();
        let x = ((at.x - self.text_x(m)) / m.cell_w).clamp(0.0, cols as f32);
        let col = (row - starts[line]) as f32 * cols as f32 + x;
        Some(TextPos { line, char: char_at(&self.lines[line].text, col, nearest) })
    }
}

/// The character of `text` (as [`styled`] shows it) at column `col`: the
/// gap between characters nearest to it with `nearest`, else the character
/// it falls on. Past the end, the number of characters.
fn char_at(text: &str, col: f32, nearest: bool) -> usize {
    let text = text.strip_suffix('\r').unwrap_or(text);
    let mut at = 0;
    let mut n = 0;
    for c in text.chars() {
        let next = if c == '\t' { at + TAB - at % TAB } else { at + 1 };
        let edge = if nearest { (at + next) as f32 / 2.0 } else { next as f32 };
        if col < edge {
            return n;
        }
        at = next;
        n += 1;
    }
    n
}

/// The column character `char` of `text` is at, as [`styled`] shows it.
fn col_of(text: &str, char: usize) -> usize {
    let text = text.strip_suffix('\r').unwrap_or(text);
    text.chars().take(char).fold(0, |col, c| if c == '\t' { col + TAB - col % TAB } else { col + 1 })
}

/// How a line shows, a character to a column, each with its look from
/// `spans`: tabs as spaces, without the `\r` of a CRLF ending.
fn styled(text: &str, spans: &[Span]) -> Vec<(char, Look)> {
    let text = text.strip_suffix('\r').unwrap_or(text);
    let mut out = Vec::with_capacity(text.len());
    let mut spans = spans.iter().peekable();
    for (at, c) in text.char_indices() {
        while spans.next_if(|s| s.end <= at).is_some() {}
        let look = spans.peek().map_or(Look::default(), |s| s.look);
        if c == '\t' {
            out.extend(std::iter::repeat_n((' ', look), TAB - out.len() % TAB));
        } else {
            out.push((c, look));
        }
    }
    out
}

/// Characters of a row drawn together: the column they start at, and how
/// they look.
#[derive(Debug, PartialEq)]
struct Run {
    col: usize,
    text: String,
    look: Look,
}

/// A row's characters in runs that look the same. Spaces go with the run
/// they are in (leading ones with the run after them), so they don't split
/// it: fewer pieces of text to draw.
fn runs(row: &[(char, Look)]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    // The last run is only spaces so far.
    let mut blank = false;
    for (col, &(c, look)) in row.iter().enumerate() {
        match out.last_mut() {
            Some(run) if c == ' ' => run.text.push(c),
            Some(run) if run.look == look || blank => {
                run.text.push(c);
                run.look = look;
                blank = false;
            }
            _ => {
                out.push(Run { col, text: c.to_string(), look });
                blank = c == ' ';
            }
        }
    }
    out
}

/// The columns a line takes, as [`styled`] shows it.
fn width(text: &str) -> usize {
    col_of(text, usize::MAX)
}

/// The rows each line takes with `cols` columns to a row: where each line
/// starts, then the total.
fn count_rows(lines: &[DiffLine], cols: usize) -> Vec<usize> {
    let mut starts = Vec::with_capacity(lines.len() + 1);
    let mut row = 0;
    for line in lines {
        starts.push(row);
        row += width(&line.text).div_ceil(cols).max(1);
    }
    starts.push(row);
    starts
}

impl<M: Clone> Widget<M, Theme, iced::Renderer> for DiffLines<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn layout(&mut self, tree: &mut widget::Tree, _renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let m = self.metrics(state);
        state.metrics = Some(m);
        let width = limits.max().width;
        let room = width - self.text_x(&m) - PADDING;
        let cols = if room.is_finite() { (room / m.cell_w).floor().max(8.0) as usize } else { usize::MAX };
        let key = (self.lines.as_ptr() as usize, self.lines.len(), cols, m.font_size.to_bits());
        if state.rows.key != key || state.rows.starts.is_empty() {
            state.rows = Rows { key, starts: count_rows(self.lines, cols) };
        }
        // Colors for other lines go here, not when drawn: every hunk is laid
        // out when the changes are read again, but only those in view are
        // drawn, and another hunk's lines could take the same address.
        if state.highlights.as_ref().is_some_and(|h| !self.syntax.is_some_and(|s| h.is_for(self.lines, s))) {
            state.highlights = None;
        }
        let rows = state.rows.starts.last().copied().unwrap_or(0);
        layout::Node::new(limits.resolve(Length::Fill, Length::Shrink, Size::new(width, rows as f32 * m.row_h)))
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let m = self.metrics(state);
        match event {
            // Before each frame: the code in view is colored, in time.
            Event::Window(window::Event::RedrawRequested(now)) => {
                let (Some(syntax), Some(visible)) = (self.syntax, bounds.intersection(viewport)) else { return };
                let starts = &state.rows.starts;
                if self.lines.is_empty() || starts.len() != self.lines.len() + 1 {
                    return;
                }
                let first_row = ((visible.y - bounds.y) / m.row_h).floor().max(0.0) as usize;
                let last_row = ((visible.y + visible.height - bounds.y) / m.row_h).ceil() as usize;
                let first = starts.partition_point(|s| *s <= first_row).saturating_sub(1);
                let last = starts.partition_point(|s| *s < last_row).saturating_sub(1).max(first);
                let in_view = &self.lines[first..=last.min(self.lines.len() - 1)];
                if self.file.as_ref().is_some_and(|f| f.borrow().has(in_view)) {
                    return;
                }
                let deadline = *now + HIGHLIGHT_BUDGET;
                // The lines' own colors first: quick, they stand in for the
                // whole file's while it is read.
                if !state.highlights.as_ref().is_some_and(|h| h.is_for(self.lines, syntax)) {
                    state.highlights = Some(Highlights::new(self.lines, syntax));
                }
                let Some(h) = state.highlights.as_mut() else { return };
                let mut done = h.work(self.lines, last, deadline);
                if let Some(file) = &self.file {
                    done &= file.borrow_mut().work(in_view, deadline);
                }
                if !done {
                    shell.request_redraw();
                }
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => state.modifiers = *mods,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if self.select.is_some() => {
                let (Some(select), Some(at)) = (&self.select, cursor.position_in(bounds)) else { return };
                let click = mouse::Click::new(at, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                let grab = match click.kind() {
                    _ if state.modifiers.shift() => Grab::Extend,
                    mouse::click::Kind::Single => Grab::Caret,
                    mouse::click::Kind::Double => Grab::Word,
                    mouse::click::Kind::Triple => Grab::Line,
                };
                // A caret goes between characters, a word or line is
                // picked by the character pressed.
                let nearest = matches!(grab, Grab::Caret | Grab::Extend);
                let Some(pos) = self.pos_at(state, &m, at, nearest) else { return };
                shell.publish((select.press)(pos, grab));
                state.selecting = true;
                state.dragged_to = Some(pos);
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if self.select.as_ref().is_some_and(|s| s.dragging) => {
                let Some(select) = &self.select else { return };
                // The cursor, not the event, has the pointer where the page
                // is scrolled to; and it is still given above another layer
                // or outside the page, where it goes while dragging.
                let Some(p) = cursor.land().position() else { return };
                let over = p.y >= bounds.y && p.y < bounds.y + bounds.height;
                let pos = over.then(|| self.pos_at(state, &m, Point::new(p.x - bounds.x, p.y - bounds.y), true));
                let pos = pos.flatten();
                if let Some(pos) = pos.filter(|p| state.dragged_to != Some(*p)) {
                    shell.publish((select.drag)(pos));
                }
                state.dragged_to = pos;
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if self.select.is_some() => {
                state.dragged_to = None;
                if std::mem::take(&mut state.selecting)
                    && let Some(select) = &self.select
                {
                    shell.publish(select.release.clone());
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let (Some(press), Some(at)) = (&self.on_press, cursor.position_in(bounds)) else { return };
                if let Some(line) = Self::line_at(state, &m, at.y) {
                    shell.publish(press(line, state.modifiers));
                    state.drag = Some(line);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let (Some(last), Some(drag)) = (state.drag, &self.on_drag) else { return };
                // (As above: the cursor has the pointer where the page is.)
                let Some(position) = cursor.land().position() else { return };
                // Above or below the hunk: its first or last line.
                let y = (position.y - bounds.y).clamp(0.0, (bounds.height - 1.0).max(0.0));
                if let Some(line) = Self::line_at(state, &m, y).filter(|l| *l != last) {
                    state.drag = Some(line);
                    shell.publish(drag(line));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => state.drag = None,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                let (Some(menu), Some(at)) = (&self.on_menu, cursor.position_in(bounds)) else { return };
                if let Some(line) = Self::line_at(state, &m, at.y) {
                    shell.publish(menu(line));
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if let Some(select) = &self.select {
            return if select.dragging || cursor.is_over(layout.bounds()) {
                mouse::Interaction::Text
            } else {
                mouse::Interaction::None
            };
        }
        let m = self.metrics(state);
        // A hand over the lines that can be chosen: the changed ones.
        let changed = cursor
            .position_in(layout.bounds())
            .and_then(|p| Self::line_at(state, &m, p.y))
            .and_then(|i| self.lines.get(i))
            .is_some_and(|l| l.kind != LineKind::Context);
        if self.on_press.is_some() && (changed || state.drag.is_some()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(visible) = bounds.intersection(viewport) else { return };
        let state = tree.state.downcast_ref::<State>();
        let m = self.metrics(state);
        let starts = &state.rows.starts;
        if starts.len() != self.lines.len() + 1 {
            return;
        }
        let colors = theme::diff_colors(theme);
        let mut laid_out = state.laid_out.borrow_mut();
        laid_out.clear();
        // Colors from the whole file, else the lines' own while it is read,
        // else none yet.
        let file = self.file.as_ref().map(|f| f.borrow());
        let highlights = state.highlights.as_ref().filter(|h| self.syntax.is_some_and(|s| h.is_for(self.lines, s)));
        let text_x = bounds.x + self.text_x(&m);
        let cols = ((bounds.x + bounds.width - PADDING - text_x) / m.cell_w).floor().max(8.0) as usize;
        let first_row = ((visible.y - bounds.y) / m.row_h).floor().max(0.0) as usize;
        let last_row = ((visible.y + visible.height - bounds.y) / m.row_h).ceil() as usize;
        let first = starts.partition_point(|s| *s <= first_row).saturating_sub(1);
        let quad = |r: &mut iced::Renderer, x: f32, y: f32, width: f32, height: f32, color| {
            r.fill_quad(Quad { bounds: Rectangle { x, y, width, height }, snap: false, ..Quad::default() }, color);
        };
        let run = |content: String, width: f32, font: Font| text::Text {
            shaping: if content.is_ascii() { text::Shaping::Basic } else { text::Shaping::Advanced },
            content,
            bounds: Size::new(width, m.row_h),
            size: Pixels(m.font_size),
            line_height: text::LineHeight::Absolute(Pixels(m.row_h)),
            font,
            align_x: text::Alignment::Left,
            align_y: Vertical::Top,
            wrapping: text::Wrapping::None,
        };
        let number =
            |n: Option<u32>| n.map_or_else(|| " ".repeat(self.digits), |n| format!("{n:>w$}", w = self.digits));
        for (i, line) in self.lines.iter().enumerate().skip(first) {
            let start = starts[i];
            if start >= last_row {
                break;
            }
            let y = bounds.y + start as f32 * m.row_h;
            let height = (starts[i + 1] - start) as f32 * m.row_h;
            let (fill, sign, sign_color) = match line.kind {
                LineKind::Added => (Some(colors.added), "+", colors.added_sign),
                LineKind::Removed => (Some(colors.removed), "-", colors.removed_sign),
                LineKind::Context => (None, " ", colors.number),
            };
            if let Some(fill) = fill {
                quad(renderer, bounds.x, y, bounds.width, height, fill);
            }
            if self.chosen.is_some_and(|c| c.contains(&i)) {
                quad(renderer, bounds.x, y, bounds.width, height, colors.chosen);
                quad(renderer, bounds.x, y, BAR, height, colors.chosen_bar);
            }
            if self.marked == Some(i) {
                let edge = Border { width: 1.0, color: colors.marked_edge, radius: 0.0.into() };
                let bounds = Rectangle { x: bounds.x, y, width: bounds.width, height };
                renderer.fill_quad(Quad { bounds, border: edge, snap: true, ..Quad::default() }, colors.marked);
            }
            if let Some((from, to)) = self.selected.filter(|(from, to)| (from.line..=to.line).contains(&i)) {
                // Its columns, and one past the text for its line break.
                let a = if i == from.line { col_of(&line.text, from.char) } else { 0 };
                let b = if i == to.line { col_of(&line.text, to.char) } else { width(&line.text) + 1 };
                let rows = starts[i + 1] - start;
                for row in 0..rows {
                    let first = row.saturating_mul(cols);
                    // The line break goes past the end of a full last row.
                    let end = if row + 1 == rows { usize::MAX } else { first.saturating_add(cols) };
                    let (a, b) = (a.max(first), b.min(end));
                    if a < b {
                        let x = text_x + (a - first) as f32 * m.cell_w;
                        let y = y + row as f32 * m.row_h;
                        quad(renderer, x, y, (b - a) as f32 * m.cell_w, m.row_h, colors.selection);
                    }
                }
            }
            let gutter = format!("{} {}", number(line.old), number(line.new));
            let x = bounds.x + PADDING;
            renderer.fill_text(run(gutter, text_x - x, MONO), Point::new(x, y), colors.number, visible);
            let sign_x = text_x - 2.0 * m.cell_w;
            renderer.fill_text(run(sign.to_owned(), m.cell_w, MONO), Point::new(sign_x, y), sign_color, visible);
            let spans = file
                .as_ref()
                .and_then(|f| f.spans(line))
                .or_else(|| highlights.and_then(|h| h.done.get(i)).map(Vec::as_slice))
                .unwrap_or_default();
            let shown = styled(&line.text, spans);
            for (row, piece) in shown.chunks(cols).enumerate() {
                let row_y = y + row as f32 * m.row_h;
                if row_y > visible.y + visible.height {
                    break;
                }
                let runs = runs(piece);
                if runs.len() == 1 || piece.iter().all(|(c, _)| c.is_ascii()) {
                    // Placed by column, as the font is monospaced (a run is
                    // drawn whole, so wide characters in it are fine).
                    for piece in runs {
                        let x = text_x + piece.col as f32 * m.cell_w;
                        let color = piece.look.color.unwrap_or(colors.text);
                        let text = run(piece.text, bounds.x + bounds.width - x, piece.look.font());
                        renderer.fill_text(text, Point::new(x, row_y), color, visible);
                    }
                    continue;
                }
                // Characters from other fonts (symbols, CJK, emoji) can be
                // wider than a column: laid out together, they push what
                // follows along instead of being drawn over.
                let spans: Vec<text::Span<'_>> = runs
                    .into_iter()
                    .map(|r| text::Span::new(r.text).color(r.look.color.unwrap_or(colors.text)).font(r.look.font()))
                    .collect();
                let paragraph = Paragraph::with_spans(text::Text {
                    shaping: text::Shaping::Advanced,
                    ..run(String::new(), bounds.x + bounds.width - text_x, MONO).with_content(&spans[..])
                });
                renderer.fill_paragraph(&paragraph, Point::new(text_x, row_y), colors.text, visible);
                laid_out.push(paragraph);
            }
        }
    }
}

impl<'a, M: Clone + 'a> From<DiffLines<'a, M>> for Element<'a, M> {
    fn from(w: DiffLines<'a, M>) -> Self {
        Element::new(w)
    }
}

#[cfg(test)]
mod tests {
    use termroost_core::git::{FileStatus, Hunk};

    use super::*;

    fn line(text: &str) -> DiffLine {
        DiffLine { kind: LineKind::Context, text: text.into(), old: Some(1), new: Some(1), no_newline: false }
    }

    fn kind(kind: LineKind, text: &str) -> DiffLine {
        DiffLine { kind, ..line(text) }
    }

    fn display(text: &str) -> String {
        styled(text, &[]).into_iter().map(|(c, _)| c).collect()
    }

    const A: Look = Look { color: Some(Color::WHITE), bold: false, italic: false };
    const B: Look = Look { color: Some(Color::BLACK), bold: true, italic: false };

    #[test]
    fn tabs_go_to_the_next_stop() {
        assert_eq!(display("\tx"), "    x");
        assert_eq!(display("ab\tc"), "ab  c");
        assert_eq!(display("abcd\tef\r"), "abcd    ef");
        assert_eq!(width("ab\tc\r"), 5);
        assert_eq!(width(""), 0);
    }

    #[test]
    fn characters_take_the_look_of_their_span() {
        // "ab" plain, "\tü" A (ü is two bytes), "!" B.
        let spans = [Span { end: 2, look: Look::default() }, Span { end: 5, look: A }, Span { end: 6, look: B }];
        let shown = styled("ab\tü!\r", &spans);
        let plain = Look::default();
        assert_eq!(shown, vec![('a', plain), ('b', plain), (' ', A), (' ', A), ('ü', A), ('!', B)]);
        assert_eq!(styled("x", &[]), vec![('x', plain)], "no spans: plain");
    }

    #[test]
    fn spaces_dont_split_runs() {
        let row: Vec<(char, Look)> = "  fn x(y)".chars().zip([A, A, B, B, A, A, B, A, B]).collect();
        let run = |col, text: &str, look| Run { col, text: text.into(), look };
        assert_eq!(
            runs(&row),
            vec![run(0, "  fn ", B), run(5, "x", A), run(6, "(", B), run(7, "y", A), run(8, ")", B)]
        );
        assert_eq!(runs(&[(' ', A), (' ', B)]), vec![run(0, "  ", A)], "a blank row is one run");
    }

    /// The spans of every line, read as code from `path` (moved from
    /// `old_path`).
    fn highlighted(lines: &[DiffLine], path: &str, old_path: Option<&str>) -> Vec<Vec<Span>> {
        let mut h = Highlights::new(lines, Syntax { path, old_path, theme: CodeTheme::Ocean });
        assert!(h.work(lines, lines.len(), Instant::now() + Duration::from_secs(60)));
        h.done
    }

    #[test]
    fn old_and_new_lines_are_read_as_their_own_file() {
        let looks = |lines: &[DiffLine]| {
            highlighted(lines, "src/a.rs", None).iter().map(|s| s.first().map(|s| s.look)).collect::<Vec<_>>()
        };
        let fresh = looks(&[line("let c = 3;")])[0];
        assert!(fresh.is_some_and(|l| l.color.is_some()), "Rust's `let` is colored");

        // The removed comment doesn't run on in the new file.
        let after_removed = looks(&[kind(LineKind::Removed, "/* gone"), line("let c = 3;")]);
        assert_ne!(after_removed[0], fresh);
        assert_eq!(after_removed[1], fresh);
        // Nor does an added one in the old file.
        let after_added = looks(&[kind(LineKind::Added, "/* new"), kind(LineKind::Removed, "let c = 3;")]);
        assert_eq!(after_added[1], fresh);
        // A context line is in both.
        let in_both = looks(&[line("/* both"), kind(LineKind::Removed, "let c = 3;"), kind(LineKind::Added, "let c")]);
        assert_eq!(in_both[1], in_both[0]);
        assert_eq!(in_both[2], in_both[0]);
    }

    #[test]
    fn removed_lines_of_a_renamed_file_are_read_in_its_old_language() {
        let removed = kind(LineKind::Removed, "def f(): pass");
        let added = kind(LineKind::Added, "fn f() {}");
        let moved = highlighted(&[removed.clone(), added.clone()], "a.rs", Some("a.py"));
        assert_eq!(moved[0], highlighted(std::slice::from_ref(&removed), "a.py", None)[0]);
        assert_ne!(moved[0], highlighted(&[removed], "a.rs", None)[0], "Python's `def` isn't Rust's");
        assert_eq!(moved[1], highlighted(&[added], "a.rs", None)[0]);
    }

    #[test]
    fn plain_text_and_long_lines_have_no_spans() {
        let plain = [line("let c = 3;")];
        assert!(highlighted(&plain, "notes.txt", None)[0].is_empty());
        assert!(highlighted(&plain, "x.not-a-language", None)[0].is_empty());
        let long = [line(&format!("let c = \"{}\";", "x".repeat(HIGHLIGHT_MAX)))];
        assert!(highlighted(&long, "a.rs", None)[0].is_empty());
    }

    #[test]
    fn a_long_hunk_is_colored_a_few_lines_a_frame_when_out_of_time() {
        let lines: Vec<DiffLine> = (0..1000).map(|_| line("let c = 3;")).collect();
        let mut h = Highlights::new(&lines, Syntax { path: "a.rs", old_path: None, theme: CodeTheme::Ocean });
        assert!(!h.work(&lines, 999, Instant::now()), "out of time");
        assert_eq!(h.done.len(), HIGHLIGHT_MIN, "but it got on");
        assert!(h.work(&lines, 99, Instant::now() + Duration::from_secs(60)));
        assert_eq!(h.done.len(), 100, "only as far as asked");
        assert!(h.work(&lines, usize::MAX, Instant::now() + Duration::from_secs(60)));
        assert_eq!(h.done.len(), 1000);
    }

    #[test]
    fn a_version_is_split_into_lines_without_their_breaks() {
        let source = Source::new("a\r\nb\n\nc".into());
        let lines: Vec<_> = (0..=5).map(|n| source.line(n)).collect();
        assert_eq!(lines, [None, Some("a"), Some("b"), Some(""), Some("c"), None]);
        assert_eq!(Source::new("x\n".into()).lines.len(), 1, "no line after the last break");
        assert_eq!(Source::new(String::new()).lines.len(), 0);
    }

    fn at(kind: LineKind, text: &str, old: Option<u32>, new: Option<u32>) -> DiffLine {
        DiffLine { kind, text: text.into(), old, new, no_newline: false }
    }

    /// A Python file's change to the line after a docstring: its hunk
    /// starts inside the docstring.
    fn docstring_change() -> (FileDiff, String, String) {
        let old = "\"\"\"Totals.\"\"\"\n\ndef total(rows):\n    \"\"\"Sums.\n\n    Rows left out.\n    \"\"\"\n    \
                   kept = rows\n    return sum(kept)\n";
        let new = old.replace("return sum(kept)", "return round(sum(kept), 2)");
        let lines = vec![
            at(LineKind::Context, "    Rows left out.", Some(6), Some(6)),
            at(LineKind::Context, "    \"\"\"", Some(7), Some(7)),
            at(LineKind::Context, "    kept = rows", Some(8), Some(8)),
            at(LineKind::Removed, "    return sum(kept)", Some(9), None),
            at(LineKind::Added, "    return round(sum(kept), 2)", None, Some(9)),
        ];
        let hunk = Hunk { old_start: 6, old_lines: 4, new_start: 6, new_lines: 4, context: String::new(), lines };
        let file = FileDiff {
            path: "totals.py".into(),
            old_path: None,
            status: FileStatus::Modified,
            binary: false,
            large: false,
            mode: None,
            blobs: Some(("1".repeat(40), "2".repeat(40))),
            hunks: vec![hunk],
            lossy: false,
        };
        (file, old.to_owned(), new)
    }

    /// How the character at `col` of `text` looks.
    fn look(text: &str, spans: &[Span], col: usize) -> Look {
        styled(text, spans)[col].1
    }

    #[test]
    fn a_hunk_inside_a_docstring_reads_on_from_the_file() {
        let (file, old, new) = docstring_change();
        let lines = &file.hunks[0].lines;
        let source = |text: String| Arc::new(Source::new(text));
        let mut colors = FileColors::new(&file, source(old), source(new), CodeTheme::Ocean).expect("the versions fit");
        assert!(colors.work(lines, Instant::now() + Duration::from_secs(60)));
        assert!(colors.has(lines));
        let keyword = look("return x", &highlighted(&[line("return x")], "a.py", None)[0], 0);
        assert!(keyword.color.is_some());
        // `return`, after the indent, on the removed and the added line.
        let returns = |spans: &dyn Fn(usize) -> Vec<Span>| [3, 4].map(|i| look(&lines[i].text, &spans(i), 4));
        assert_eq!(returns(&|i| colors.spans(&lines[i]).unwrap().to_vec()), [keyword; 2], "code after the docstring");
        let alone = highlighted(lines, "a.py", None);
        assert_ne!(returns(&|i| alone[i].clone()), [keyword; 2], "on its own, the docstring's end opens one");
    }

    #[test]
    fn versions_that_dont_fit_the_hunks_are_not_used() {
        let (file, old, new) = docstring_change();
        let source = |text: &str| Arc::new(Source::new(text.to_owned()));
        assert!(FileColors::new(&file, source(&old), source(&new), CodeTheme::Ocean).is_some());
        assert!(
            FileColors::new(&file, source(&new), source(&new), CodeTheme::Ocean).is_none(),
            "the removed line isn't there"
        );
        let shifted = format!("\n{new}");
        assert!(FileColors::new(&file, source(&old), source(&shifted), CodeTheme::Ocean).is_none(), "lines moved down");
        let crlf = |text: &str| source(&text.replace('\n', "\r\n"));
        assert!(FileColors::new(&file, crlf(&old), crlf(&new), CodeTheme::Ocean).is_some(), "CRLF on disk, LF in git");
    }

    #[test]
    fn how_far_a_hunk_reaches_into_each_version() {
        let (file, ..) = docstring_change();
        assert_eq!(reach(&file.hunks[0].lines), (9, 9));
        assert_eq!(reach(&file.hunks[0].lines[..3]), (0, 8), "context lines are colored from the new version");
    }

    #[test]
    fn long_lines_take_more_rows() {
        let lines = [line(""), line("0123456789"), line("01234567890"), line("ü")];
        assert_eq!(count_rows(&lines, 10), vec![0, 1, 2, 4, 5], "an empty line takes a row too");
        let state = State { rows: Rows { key: (0, 0, 0, 0), starts: count_rows(&lines, 10) }, ..State::default() };
        let m = Metrics { font_size: 10.0, cell_w: 6.0, row_h: 10.0 };
        let at = |y| DiffLines::<()>::line_at(&state, &m, y);
        assert_eq!(
            (at(0.0), at(9.9), at(10.0), at(25.0), at(35.0), at(45.0), at(50.0)),
            (Some(0), Some(0), Some(1), Some(2), Some(2), Some(3), None)
        );
    }

    #[test]
    fn digits_of_line_numbers() {
        assert_eq!((digits(0), digits(9), digits(10), digits(99), digits(100), digits(12_345)), (1, 1, 2, 2, 3, 5));
    }

    #[test]
    fn a_column_is_a_place_in_the_text() {
        // A tab takes columns 0 to 4, then "ab".
        let at = |col, nearest| char_at("\tab\r", col, nearest);
        assert_eq!((at(0.0, true), at(1.9, true), at(2.0, true), at(4.4, true), at(4.6, true)), (0, 0, 1, 1, 2));
        assert_eq!((at(3.9, false), at(4.0, false), at(5.5, false)), (0, 1, 2), "the character it is on");
        assert_eq!((at(9.0, true), at(9.0, false)), (3, 3), "past the end, without the \\r");
        assert_eq!((col_of("\tab", 0), col_of("\tab", 1), col_of("\tab", 3), col_of("\tab", 9)), (0, 4, 6, 6));
        assert_eq!(col_of("x\ty", 2), 4);
    }

    /// What lines say, in the tests that drive them.
    #[derive(Clone, Debug, PartialEq)]
    enum Said {
        Pressed(TextPos, Grab),
        Dragged(&'static str, TextPos),
        Released,
        Chose(usize),
        DraggedOnto(usize),
    }

    /// Space above and below the hunks, which the page is scrolled past.
    const TOP: f32 = 1000.0;
    const FONT_SIZE: f32 = 14.0;

    /// What the pointer does in a step of [`drive`].
    #[derive(Clone, Copy)]
    enum Step {
        Move,
        Press,
        Release,
        Shift,
    }

    /// A page 600 by 200 of two hunks, "a" and "b", scrolled down to them,
    /// with `config` applied to each, sent `steps`: the column and row of
    /// the page the pointer goes to (see [`spot`]), and what it does there.
    /// All they said.
    fn drive<'a>(
        a: &'a [DiffLine],
        b: &'a [DiffLine],
        config: impl Fn(DiffLines<'a, Said>, &'static str) -> DiffLines<'a, Said>,
        steps: &[(f32, f32, Step)],
    ) -> Vec<Said> {
        use iced::widget::{column, scrollable, space};
        let page = column![
            space::vertical().height(TOP),
            config(DiffLines::new(a, 1, FONT_SIZE), "a"),
            config(DiffLines::new(b, 1, FONT_SIZE), "b"),
            space::vertical().height(TOP),
        ];
        let page: Element<'a, Said> = scrollable(page).height(200).into();
        let fonts = theme::FONTS.iter().map(|font| std::borrow::Cow::Borrowed(*font)).collect();
        let settings = iced::Settings { fonts, ..iced::Settings::default() };
        let mut ui = iced_test::Simulator::with_size(settings, Size::new(600.0, 200.0), page);
        ui.point_at(Point::new(300.0, 100.0));
        let down = mouse::ScrollDelta::Pixels { x: 0.0, y: -TOP };
        let _ = ui.simulate([Event::Mouse(mouse::Event::WheelScrolled { delta: down })]);
        for &(col, row, step) in steps {
            let at = spot(col, row);
            ui.point_at(at);
            let event = match step {
                // As winit gives it: where it is in the window.
                Step::Move => Event::Mouse(mouse::Event::CursorMoved { position: at }),
                Step::Press => Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Step::Release => Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                Step::Shift => Event::Keyboard(keyboard::Event::ModifiersChanged(keyboard::Modifiers::SHIFT)),
            };
            let _ = ui.simulate([event]);
        }
        ui.into_messages().collect()
    }

    /// Where column `col` of the text of row `row` of the page is: the
    /// hunks start at its top, once scrolled. (Measured with the fonts
    /// loaded, as the lines are.)
    fn spot(col: f32, row: f32) -> Point {
        let m = Metrics::measure(FONT_SIZE);
        Point::new(PADDING + (2 + 4) as f32 * m.cell_w + col * m.cell_w, (row + 0.5) * m.row_h)
    }

    fn hunks() -> (Vec<DiffLine>, Vec<DiffLine>) {
        (vec![line("let a = 1;"), kind(LineKind::Added, "\tlet b = 2;")], vec![kind(LineKind::Removed, "fn x() {}")])
    }

    #[test]
    fn pressing_the_text_says_where_and_how() {
        let (a, b) = hunks();
        let at = |step| (3.4, 0.0, step);
        let steps = [at(Step::Press), at(Step::Press), at(Step::Shift), at(Step::Press), at(Step::Release)];
        let said = drive(
            &a,
            &b,
            |lines, name| lines.selectable(None, false, Said::Pressed, move |p| Said::Dragged(name, p), Said::Released),
            &steps,
        );
        let pos = |char| TextPos { line: 0, char };
        assert_eq!(
            said,
            [
                // Nearer the gap before "a" than the one after it.
                Said::Pressed(pos(3), Grab::Caret),
                // A double click: the character it is on.
                Said::Pressed(pos(3), Grab::Word),
                Said::Pressed(pos(3), Grab::Extend),
                Said::Released,
            ]
        );
    }

    #[test]
    fn a_selection_is_dragged_over_the_hunks_where_the_page_is_scrolled_to() {
        let (a, b) = hunks();
        // After the tab (columns 0 to 4) and "l": before the "e".
        let in_a = (5.2, 1.0, Step::Move);
        let steps = [in_a, (5.4, 1.0, Step::Move), (3.4, 2.0, Step::Move), in_a, (3.4, 3.0, Step::Move)];
        let said = drive(
            &a,
            &b,
            |lines, name| lines.selectable(None, true, Said::Pressed, move |p| Said::Dragged(name, p), Said::Released),
            &steps,
        );
        let pos = |line, char| TextPos { line, char };
        assert_eq!(
            said,
            [
                Said::Dragged("a", pos(1, 2)),
                // Not again for the same place.
                Said::Dragged("b", pos(0, 3)),
                Said::Dragged("a", pos(1, 2)),
                // Below the hunks: nothing.
            ]
        );
    }

    #[test]
    fn lines_are_chosen_by_dragging_where_the_page_is_scrolled_to() {
        let (a, b) = hunks();
        let said = drive(
            &a,
            &b,
            |lines, name| if name == "a" { lines.on_choose(|l, _| Said::Chose(l), Said::DraggedOnto) } else { lines },
            &[(1.0, 0.0, Step::Press), (1.0, 1.0, Step::Move)],
        );
        assert_eq!(said, [Said::Chose(0), Said::DraggedOnto(1)]);
    }
}
