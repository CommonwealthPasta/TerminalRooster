//! The file editor's own text widget.
//!
//! It is iced's `text_editor`, adapted, for what that one keeps to itself:
//! where each line of the text is drawn. Knowing that, this one draws line
//! numbers beside the text (never part of it, so a selection can't hold
//! them), a strip marking the lines changed since the last commit, and
//! marks under text; it says which character the pointer is on; and it
//! floats a menu or a box at a place in the text.
//!
//! Adapted from `text_editor.rs` of `iced_widget` 0.14 (MIT; its notice is
//! in `LICENSE-iced.txt` beside this file).

use std::cell::RefCell;
use std::ops::{DerefMut, Range};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::advanced::graphics::text::{Editor as RawEditor, cosmic_text};
use iced::advanced::layout::{self, Layout};
use iced::advanced::text::{self, Editor as _, Highlighter as _, LineHeight, Paragraph as _, Renderer as _, Wrapping};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{self, Tree, Widget, tree};
use iced::advanced::{Clipboard, InputMethod, Renderer as _, Shell, clipboard, input_method, mouse, overlay, renderer};
use iced::keyboard;
use iced::widget::text_editor::{
    Action, Binding, Cursor, Edit, KeyPress, Line, Motion, Position, Selection, Status, Style,
};
use iced::{Element, Event, Font, Length, Padding, Pixels, Point, Rectangle, Size, Theme, Vector, alignment};

use termroost_core::git::LineChange;

use super::code_theme::Page;
use super::highlight::{self, DocHighlighter};
use super::minimap::{self, Minimap};
use crate::context_menu::MenuOverlay;
use crate::theme::{self, Tone};

/// Space between the line numbers and the strip of changes.
const NUMBER_GAP: f32 = 6.0;
/// Width of the strip marking changed lines.
const STRIP: f32 = 3.0;
/// Space between the strip and the text.
const TEXT_GAP: f32 = 9.0;
/// How far the mark of removed lines reaches from the strip's left edge, and
/// how thick it is: a dash across where the lines were.
const REMOVED: Size = Size::new(9.0, 2.0);
/// Line numbers are as wide as this many digits at least, so the text
/// doesn't shift as a short file grows.
const MIN_DIGITS: usize = 3;
/// How thick a mark under text is.
const MARK: f32 = 1.5;
/// How strong the text's color is behind a place that names what the
/// cursor is on, and in the frame of one where it is written to.
const OCCURRENCE_SHADE: f32 = 0.18;
const OCCURRENCE_FRAME: f32 = 0.55;
/// How strong the color of what a search finds is behind the match the
/// cursor is on, over that of every match.
const FOUND_NOW: f32 = 0.3;
/// How often at most the view is moved on to get to a line: each move takes
/// it as many rows as there are lines to go, and a long line is several
/// rows, so it can come up short.
const SCROLL_TRIES: usize = 24;
/// How long a frame may take to read code for its colors (see
/// `highlight`): what it doesn't get to is read in the frames after.
const READ_BUDGET: Duration = Duration::from_millis(5);

/// The text of a file being edited.
pub struct Content(RefCell<RawEditor>);

/// How large the text of a file is laid out before it is shown.
const UNSHOWN: Size = Size::new(1.0, 1.0);

impl Content {
    pub fn with_text(text: &str) -> Content {
        let mut editor = RawEditor::with_text(text);
        // A height before anything else. A new editor has none, and laid
        // out without one its whole text is shaped (some 15 µs a line): the
        // first layout gives it its font size before its height. In its
        // font and its wrapping, and the size it has, nothing else changes.
        editor.update(
            UNSHOWN,
            theme::MONO,
            Pixels(1.0),
            LineHeight::Absolute(Pixels(1.0)),
            Wrapping::WordOrGlyph,
            &mut text::highlighter::PlainText,
        );
        Content(RefCell::new(editor))
    }

    pub fn perform(&mut self, action: Action) {
        self.0.get_mut().perform(action);
    }

    /// Moves the cursor, and selects from it to `cursor.selection` if set.
    pub fn move_to(&mut self, cursor: Cursor) {
        self.0.get_mut().move_to(cursor);
    }

    /// Moves the cursor to `position`, with nothing selected.
    pub fn set_cursor(&mut self, position: Position) {
        // `move_to` leaves a selection's other end where it is. So that end
        // goes to the cursor as well, and then the selection, of nothing, is
        // let go of: all a move does when there is one.
        self.move_to(Cursor { position, selection: Some(position) });
        self.perform(Action::Move(Motion::Left));
    }

    pub fn cursor(&self) -> Cursor {
        self.0.borrow().cursor()
    }

    pub fn line_count(&self) -> usize {
        self.0.borrow().line_count()
    }

    pub fn line(&self, index: usize) -> Option<Line<'_>> {
        let editor = self.0.borrow();
        let line = editor.line(index)?;
        Some(Line { text: line.text.into_owned().into(), ending: line.ending })
    }

    pub fn lines(&self) -> impl Iterator<Item = Line<'_>> {
        (0..).map(|i| self.line(i)).take_while(Option::is_some).flatten()
    }

    /// The selected text.
    pub fn selection(&self) -> Option<String> {
        self.0.borrow().copy()
    }

    /// Whether any text is selected: by dragging, or a word or a line as
    /// a whole.
    pub fn has_selection(&self) -> bool {
        self.selection().is_some_and(|text| !text.is_empty())
    }

    /// The first and the last line with a row in view, as last laid out;
    /// none before the text is.
    pub fn lines_in_view(&self) -> Option<(usize, usize)> {
        let editor = self.0.borrow();
        if editor.bounds() == UNSHOWN {
            return None;
        }
        let mut runs = editor.buffer().layout_runs();
        let first = runs.next()?.line_i;
        Some((first, runs.last().map_or(first, |run| run.line_i)))
    }

    /// The first line in view.
    #[cfg(test)]
    pub fn top_line(&self) -> usize {
        self.0.borrow().buffer().scroll().line
    }

    /// How far into its first line the view starts.
    #[cfg(test)]
    pub fn top_offset(&self) -> f32 {
        self.0.borrow().buffer().scroll().vertical
    }

    /// Whether `point`, counted from where the text starts, is on selected
    /// text.
    fn selected_at(&self, point: Point) -> bool {
        match self.0.borrow().selection() {
            Selection::Range(parts) => parts.iter().any(|part| part.contains(point)),
            Selection::Caret(_) => false,
        }
    }
}

impl std::fmt::Debug for Content {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not the text: logs must not show what is in people's files.
        f.debug_struct("Content").field("lines", &self.line_count()).finish()
    }
}

/// What a mark under text says of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkKind {
    Error,
    Warning,
    /// Advice: drawn dotted.
    Note,
}

/// A mark under part of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub line: usize,
    /// In bytes; empty marks the character there.
    pub columns: Range<usize>,
    pub kind: MarkKind,
}

/// Part of a line that names what the cursor is on, or where what is
/// looked for is found: shaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occurrence {
    pub line: usize,
    /// In bytes.
    pub columns: Range<usize>,
    /// It is written to there (given a new value): framed as well.
    pub write: bool,
}

/// Where the editor was right-clicked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointed {
    /// The character under the pointer.
    pub position: Position,
    /// It is part of the selection.
    pub in_selection: bool,
}

/// Where what floats over the editor goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PopupAt {
    /// Where the editor was last right-clicked.
    Pointer,
    /// Under a place in the text.
    Text(Position),
}

/// What a key press does in the editor.
type KeyBinding<'a, Message> = Box<dyn Fn(KeyPress) -> Option<Binding<Message>> + 'a>;

pub struct CodeEditor<'a, Message> {
    id: Option<widget::Id>,
    content: &'a Content,
    font: Font,
    size: Pixels,
    line_height: LineHeight,
    padding: Padding,
    wrapping: Wrapping,
    style: fn(&Theme, Status) -> Style,
    key_binding: Option<KeyBinding<'a, Message>>,
    on_edit: Option<Box<dyn Fn(Action) -> Message + 'a>>,
    on_right_press: Option<Box<dyn Fn(Pointed) -> Message + 'a>>,
    on_command_click: Option<Box<dyn Fn(Position) -> Message + 'a>>,
    highlighter_settings: highlight::Settings,
    page: Option<Page>,
    line_numbers: bool,
    minimap: bool,
    changes: &'a [(usize, LineChange)],
    marks: &'a [Mark],
    occurrences: &'a [Occurrence],
    found: &'a [Occurrence],
    found_now: &'a [Occurrence],
    popup: Option<(Element<'a, Message>, PopupAt, Message)>,
    last_status: Option<Status>,
}

impl<'a, Message> CodeEditor<'a, Message> {
    /// An editor of `content`, its code colored as `highlighter_settings` say.
    pub fn new(content: &'a Content, highlighter_settings: highlight::Settings) -> Self {
        CodeEditor {
            id: None,
            content,
            font: theme::MONO,
            size: Pixels(theme::DEFAULT_FONT_SIZE),
            line_height: LineHeight::default(),
            padding: Padding::new(8.0),
            wrapping: Wrapping::WordOrGlyph,
            style: theme::file_editor,
            key_binding: None,
            on_edit: None,
            on_right_press: None,
            on_command_click: None,
            highlighter_settings,
            page: None,
            line_numbers: true,
            minimap: false,
            changes: &[],
            marks: &[],
            occurrences: &[],
            found: &[],
            found_now: &[],
            popup: None,
            last_status: None,
        }
    }

    pub fn id(mut self, id: impl Into<widget::Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.size = size.into();
        self
    }

    /// What is done in the editor: typing, moving, selecting, scrolling.
    /// Without it the editor shows its text and takes no input.
    pub fn on_action(mut self, on_edit: impl Fn(Action) -> Message + 'a) -> Self {
        self.on_edit = Some(Box::new(on_edit));
        self
    }

    pub fn key_binding(mut self, key_binding: impl Fn(KeyPress) -> Option<Binding<Message>> + 'a) -> Self {
        self.key_binding = Some(Box::new(key_binding));
        self
    }

    /// The text was right-clicked.
    pub fn on_right_press(mut self, on_right_press: impl Fn(Pointed) -> Message + 'a) -> Self {
        self.on_right_press = Some(Box::new(on_right_press));
        self
    }

    /// A character was clicked with Ctrl held (Cmd on a Mac), after the
    /// cursor moved to it.
    pub fn on_command_click(mut self, on_command_click: impl Fn(Position) -> Message + 'a) -> Self {
        self.on_command_click = Some(Box::new(on_command_click));
        self
    }

    pub fn line_numbers(mut self, line_numbers: bool) -> Self {
        self.line_numbers = line_numbers;
        self
    }

    /// Shows the file in miniature at the right edge, to see where its
    /// parts and its changes are, and go to them (see [`minimap`]).
    pub fn minimap(mut self, minimap: bool) -> Self {
        self.minimap = minimap;
        self
    }

    /// The page the text is on, when it is a code theme's: the interface's
    /// otherwise.
    pub fn page(mut self, page: Option<Page>) -> Self {
        self.page = page;
        self
    }

    /// The lines that differ from the last commit, in order.
    pub fn changes(mut self, changes: &'a [(usize, LineChange)]) -> Self {
        self.changes = changes;
        self
    }

    /// Marks under text, in the order of their lines.
    pub fn marks(mut self, marks: &'a [Mark]) -> Self {
        self.marks = marks;
        self
    }

    /// Where what the cursor is on is named, in the order of the text.
    pub fn occurrences(mut self, occurrences: &'a [Occurrence]) -> Self {
        self.occurrences = occurrences;
        self
    }

    /// Where what is looked for is found, in the order of the text, and the
    /// rows of the match the cursor is on, which stands out.
    pub fn found(mut self, found: &'a [Occurrence], now: &'a [Occurrence]) -> Self {
        self.found = found;
        self.found_now = now;
        self
    }

    /// Floats `popup` over the editor at `at`; `on_close` is sent when it
    /// should close.
    pub fn popup(mut self, popup: impl Into<Element<'a, Message>>, at: PopupAt, on_close: Message) -> Self {
        self.popup = Some((popup.into(), at, on_close));
        self
    }

    /// How wide the line numbers are: as many digits as the last line's.
    fn numbers_width(&self, digit: f32) -> f32 {
        if !self.line_numbers {
            return 0.0;
        }
        let digits = self.content.line_count().max(1).ilog10() as usize + 1;
        digits.max(MIN_DIGITS) as f32 * digit + NUMBER_GAP
    }

    /// Where the text is, in an editor at `bounds` whose numbers are
    /// `numbers` wide.
    fn text_bounds(&self, bounds: Rectangle, numbers: f32) -> Rectangle {
        let inner = bounds.shrink(self.padding);
        // The miniature of the file has the right edge.
        let right = self.strip(bounds).map_or(0.0, |strip| strip.width);
        let inner = Rectangle { width: (inner.width - right).max(0.0), ..inner };
        let left = (numbers + STRIP + TEXT_GAP).min(inner.width);
        Rectangle { x: inner.x + left, width: inner.width - left, ..inner }
    }

    /// Where the miniature of the file is, in an editor at `bounds`: at its
    /// right edge, inside its border. None when it is off, or the editor is
    /// too narrow to give it room.
    fn strip(&self, bounds: Rectangle) -> Option<Rectangle> {
        (self.minimap && bounds.width >= minimap::HIDE_BELOW).then(|| {
            let inside = bounds.shrink(1.0);
            Rectangle { x: inside.x + inside.width - minimap::WIDTH, width: minimap::WIDTH, ..inside }
        })
    }

    /// The miniature of the file, as the text is laid out now.
    fn miniature(&self, bounds: Rectangle, numbers: f32) -> Option<Minimap> {
        let strip = self.strip(bounds)?;
        let height = self.text_bounds(bounds, numbers).height;
        Some(Minimap::new(strip, self.content.0.borrow().buffer(), height))
    }

    fn line_height_px(&self) -> f32 {
        self.line_height.to_absolute(self.size).0
    }
}

/// The state of a [`CodeEditor`].
struct State {
    focus: Option<Focus>,
    preedit: Option<input_method::Preedit>,
    last_click: Option<mouse::Click>,
    drag_click: Option<mouse::click::Kind>,
    partial_scroll: f32,
    modifiers: keyboard::Modifiers,
    highlighter: RefCell<DocHighlighter>,
    highlighter_settings: highlight::Settings,
    /// How wide the line numbers are, as last laid out.
    numbers: f32,
    /// How wide a digit is.
    digit: f32,
    /// Where the editor was last right-clicked, from its top left corner.
    pointed: Option<Vector>,
    /// The miniature of the file is held with the mouse button down.
    mini_drag: Option<minimap::Drag>,
    /// The pictures of its text.
    mini_tiles: RefCell<minimap::Tiles>,
}

#[derive(Debug, Clone)]
struct Focus {
    updated_at: Instant,
    now: Instant,
    is_window_focused: bool,
}

impl Focus {
    const CURSOR_BLINK_INTERVAL_MILLIS: u128 = 500;

    fn now() -> Self {
        let now = Instant::now();
        Focus { updated_at: now, now, is_window_focused: true }
    }

    fn is_cursor_visible(&self) -> bool {
        self.is_window_focused
            && ((self.now - self.updated_at).as_millis() / Self::CURSOR_BLINK_INTERVAL_MILLIS).is_multiple_of(2)
    }
}

impl Focusable for State {
    fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    fn focus(&mut self) {
        self.focus = Some(Focus::now());
    }

    fn unfocus(&mut self) {
        self.focus = None;
    }
}

/// The place in the text of a cursor of the text's own.
fn position(cursor: cosmic_text::Cursor) -> Position {
    Position { line: cursor.line, column: cursor.index }
}

/// How far right in its row of `run` the character at byte `column` starts.
fn column_x(run: &cosmic_text::LayoutRun<'_>, column: usize) -> f32 {
    run.glyphs.iter().take_while(|glyph| column > glyph.start).map(|glyph| glyph.w).sum()
}

/// How many rows a line in view takes, on average: more than one where long
/// lines are wrapped.
fn rows_per_line(buffer: &cosmic_text::Buffer) -> usize {
    let (mut rows, mut lines, mut last) = (0, 0, None);
    for run in buffer.layout_runs() {
        rows += 1;
        if last != Some(run.line_i) {
            lines += 1;
            last = Some(run.line_i);
        }
    }
    if lines == 0 { 1 } else { ((rows as f32 / lines as f32).round() as usize).max(1) }
}

/// Whether `run` is the row of its line that holds byte `column`: the last
/// row holds what is past the end.
fn holds(run: &cosmic_text::LayoutRun<'_>, column: usize, last_row: bool) -> bool {
    let start = run.glyphs.first().map_or(0, |glyph| glyph.start);
    let end = run.glyphs.last().map_or(0, |glyph| glyph.end);
    column >= start && (column < end || last_row)
}

impl<Message: Clone> CodeEditor<'_, Message> {
    /// The character at `point` of the window, if it is over the text.
    fn hit(&self, text_bounds: Rectangle, point: Point) -> Option<Position> {
        let at = point - text_bounds.position();
        self.content.0.borrow().buffer().hit(at.x, at.y).map(position)
    }

    /// Where in the window the place `at` of the text is drawn: a box as
    /// tall as its line and no wider than nothing. `None` while its line
    /// is out of view.
    fn place_of(&self, text_bounds: Rectangle, at: Position) -> Option<Rectangle> {
        let editor = self.content.0.borrow();
        let mut runs = editor.buffer().layout_runs().filter(|run| run.line_i == at.line).peekable();
        while let Some(run) = runs.next() {
            if holds(&run, at.column, runs.peek().is_none()) {
                let origin = text_bounds.position() + Vector::new(column_x(&run, at.column), run.line_top);
                return Some(Rectangle::new(origin, Size::new(0.0, run.line_height)));
            }
        }
        None
    }

    /// Scrolls the text, laid out `size` large, until the view starts at
    /// line `top`, or as near it as the text goes. The cursor stays where
    /// it is.
    fn scroll_to(&self, state: &State, size: Size, top: usize) {
        let mut editor = self.content.0.borrow_mut();
        let row = self.line_height_px().max(1.0);
        for _ in 0..SCROLL_TRIES {
            let buffer = editor.buffer();
            let was = buffer.scroll();
            // How many rows into its first line the view starts.
            let into = (was.vertical / row + 0.01).floor() as i64;
            let rows = if top == was.line {
                // At the line: back to its first row. The first line of
                // all can be part of a row in as well (the view was at the
                // end of the text, which needn't end on a whole row): out
                // of that too, the view starts no higher.
                if top == 0 { -((was.vertical / row).ceil() as i64) } else { -into }
            } else {
                // A line takes the rows it was laid out in; one that
                // wasn't yet, as many as those in view do. That can be
                // wrong: the next try is from where this one got to.
                let guess = rows_per_line(buffer);
                let rows_of = |line: usize| {
                    let laid_out = buffer.lines.get(line).and_then(|line| line.layout_opt());
                    laid_out.map_or(guess, |rows| rows.len().max(1)) as i64
                };
                if top > was.line {
                    (was.line..top).map(rows_of).sum::<i64>() - into
                } else {
                    -(top..was.line).map(rows_of).sum::<i64>() - into
                }
            };
            if rows == 0 {
                break;
            }
            editor.perform(Action::Scroll { lines: rows.clamp(-1_000_000, 1_000_000) as i32 });
            // Laid out again, which is when the view settles on a line.
            editor.update(
                size,
                self.font,
                self.size,
                self.line_height,
                self.wrapping,
                state.highlighter.borrow_mut().deref_mut(),
            );
            // No further: the text ends there.
            if editor.buffer().scroll() == was {
                break;
            }
        }
    }

    /// Colors the lines in view, just before a frame: the highlighter reads
    /// on for as long as a frame may take, down to the last line the
    /// miniature of the file shows (without one, a view's worth past those
    /// in view), and the lines in view are colored from what it has. Says
    /// whether it got as far as it goes.
    fn color(&self, state: &State, bounds: Rectangle) -> bool {
        let wanted = self.miniature(bounds, state.numbers).map(|mini| mini.wanted());
        let mut editor = self.content.0.borrow_mut();
        // The text in view isn't laid out (the editor has no height): it
        // can't be colored, nor drawn.
        let buffer = editor.buffer();
        let first = buffer.scroll().line;
        if buffer.lines.get(first).is_none_or(|line| line.layout_opt().is_none()) {
            return true;
        }
        let view = first..buffer.layout_runs().last().map_or(first, |run| run.line_i) + 1;
        let until = wanted.unwrap_or(view.end + view.len());
        let mut highlighter = state.highlighter.borrow_mut();
        let text = |line: usize| buffer.lines.get(line).map(|line| line.text());
        let done = highlighter.prepare(view, until, text, Instant::now() + READ_BUDGET);
        editor.highlight(self.font, highlighter.deref_mut(), |highlight| highlight.format());
        done
    }

    /// A press of the mouse button at `cursor`, if that is on the miniature
    /// of the file: the view goes to the part pressed, and on with the
    /// pointer while the button is held.
    fn press_miniature(&self, state: &mut State, bounds: Rectangle, cursor: mouse::Cursor) -> bool {
        let Some(at) = cursor.position() else { return false };
        let Some(mini) = self.miniature(bounds, state.numbers).filter(|mini| mini.holds(at)) else { return false };
        // As a press on the text does, it gives the editor the keyboard.
        if state.focus.is_none() {
            state.focus = Some(Focus::now());
        }
        if let Some(top) = mini.pressed(at) {
            self.scroll_to(state, self.text_bounds(bounds, state.numbers).size(), top);
        }
        // Dragged on from where the view is now.
        let mini = self.miniature(bounds, state.numbers).unwrap_or(mini);
        state.mini_drag = Some(mini.grab(at));
        true
    }

    /// The pointer moved to `cursor` with the miniature of the file held:
    /// the view goes with it. Says whether the view moved.
    fn drag_miniature(&self, state: &State, drag: minimap::Drag, bounds: Rectangle, cursor: mouse::Cursor) -> bool {
        let Some(at) = cursor.position() else { return false };
        let Some(mini) = self.miniature(bounds, state.numbers) else { return false };
        match mini.dragged(drag, at.y) {
            Some(top) if top != mini.first() => {
                self.scroll_to(state, self.text_bounds(bounds, state.numbers).size(), top);
                true
            }
            _ => false,
        }
    }

    fn input_method<'b>(&self, state: &'b State, text_bounds: Rectangle) -> InputMethod<&'b str> {
        let Some(Focus { is_window_focused: true, .. }) = &state.focus else {
            return InputMethod::Disabled;
        };
        let cursor = match self.content.0.borrow().selection() {
            Selection::Caret(position) => position,
            Selection::Range(ranges) => ranges.first().cloned().unwrap_or_default().position(),
        };
        let position = cursor + (text_bounds.position() - Point::ORIGIN);
        InputMethod::Enabled {
            cursor: Rectangle::new(position, Size::new(1.0, self.line_height_px())),
            purpose: input_method::Purpose::Normal,
            preedit: state.preedit.as_ref().map(input_method::Preedit::as_ref),
        }
    }

    /// The line numbers and the strip of changes, beside the rows of text
    /// in view.
    fn draw_gutter(
        &self,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &Style,
        bounds: Rectangle,
        numbers: f32,
    ) {
        let editor = self.content.0.borrow();
        let text_bounds = self.text_bounds(bounds, numbers);
        let inner = bounds.shrink(self.padding);
        let clip = Rectangle { x: inner.x, width: text_bounds.x - inner.x, ..text_bounds };
        let cursor_line = editor.cursor().position.line;
        let last_line = editor.line_count().saturating_sub(1);
        let strip_x = inner.x + numbers;
        let mark = |renderer: &mut iced::Renderer, y: f32, size: Size, tone: theme::Tone| {
            let mark = Rectangle::new(Point::new(strip_x, y), size);
            if let Some(bounds) = clip.intersection(&mark) {
                let color = theme::tone_color(theme, tone);
                renderer.fill_quad(renderer::Quad { bounds, ..renderer::Quad::default() }, color);
            }
        };
        let mut runs = editor.buffer().layout_runs().peekable();
        while let Some(run) = runs.next() {
            let top = text_bounds.y + run.line_top;
            let last_row = runs.peek().is_none_or(|next| next.line_i != run.line_i);
            // A long line takes several rows: its number goes beside the first.
            let first_row = run.glyphs.first().is_none_or(|glyph| glyph.start == 0);
            if self.line_numbers && first_row {
                let color = if run.line_i == cursor_line { style.value.scale_alpha(0.9) } else { style.placeholder };
                let number = text::Text {
                    content: (run.line_i + 1).to_string(),
                    bounds: Size::new(numbers - NUMBER_GAP, run.line_height),
                    size: self.size,
                    line_height: self.line_height,
                    font: self.font,
                    align_x: text::Alignment::Right,
                    align_y: alignment::Vertical::Top,
                    shaping: text::Shaping::Basic,
                    wrapping: Wrapping::None,
                };
                renderer.fill_text(number, Point::new(strip_x - NUMBER_GAP, top), color, clip);
            }
            let at = self.changes.partition_point(|(line, _)| *line < run.line_i);
            for (_, change) in self.changes[at..].iter().take_while(|(line, _)| *line == run.line_i) {
                let beside = Size::new(STRIP, run.line_height);
                match change {
                    LineChange::Added => mark(renderer, top, beside, theme::Tone::Success),
                    LineChange::Changed => mark(renderer, top, beside, theme::Tone::Accent),
                    // Between two lines: a dash across where they meet.
                    LineChange::RemovedAbove if first_row => {
                        mark(renderer, top - REMOVED.height / 2.0, REMOVED, theme::Tone::Danger);
                    }
                    LineChange::RemovedBelow if last_row && run.line_i == last_line => {
                        mark(renderer, top + run.line_height - REMOVED.height, REMOVED, theme::Tone::Danger);
                    }
                    LineChange::RemovedAbove | LineChange::RemovedBelow => {}
                }
            }
        }
    }

    /// The places in view that name what the cursor is on, shaded in the
    /// text's own color, so as not to look like a selection; one where it is
    /// written to framed as well. Over them, where what is looked for is
    /// found, in the color a search marks what it finds with; the match the
    /// cursor is on deeper, and framed.
    fn draw_shades(&self, renderer: &mut iced::Renderer, theme: &Theme, ink: iced::Color, text_bounds: Rectangle) {
        let (shade, frame) = (ink.scale_alpha(OCCURRENCE_SHADE), ink.scale_alpha(OCCURRENCE_FRAME));
        self.draw_rows(renderer, self.occurrences, text_bounds, |o| (shade, o.write.then_some(frame)));
        let found = theme::found(theme);
        self.draw_rows(renderer, self.found, text_bounds, |_| (found, None));
        let now = theme::tone_color(theme, Tone::Warning);
        self.draw_rows(renderer, self.found_now, text_bounds, |_| (now.scale_alpha(FOUND_NOW), Some(now)));
    }

    /// Shades the parts of the rows in view that `places` name, each with
    /// the fill and the frame (if any) `look` gives it.
    fn draw_rows(
        &self,
        renderer: &mut iced::Renderer,
        places: &[Occurrence],
        text_bounds: Rectangle,
        look: impl Fn(&Occurrence) -> (iced::Color, Option<iced::Color>),
    ) {
        if places.is_empty() {
            return;
        }
        let editor = self.content.0.borrow();
        for run in editor.buffer().layout_runs() {
            let at = places.partition_point(|o| o.line < run.line_i);
            for place in places[at..].iter().take_while(|o| o.line == run.line_i) {
                let start = cosmic_text::Cursor::new(run.line_i, place.columns.start);
                let end = cosmic_text::Cursor::new(run.line_i, place.columns.end);
                // The part of it in this row, if any part is.
                let Some((x, width)) = run.highlight(start, end).filter(|(_, width)| *width > 0.0) else { continue };
                let shade =
                    Rectangle { x: text_bounds.x + x, y: text_bounds.y + run.line_top, width, height: run.line_height };
                let Some(bounds) = text_bounds.intersection(&shade) else { continue };
                let (fill, frame) = look(place);
                let border = iced::Border {
                    width: if frame.is_some() { 1.0 } else { 0.0 },
                    color: frame.unwrap_or(iced::Color::TRANSPARENT),
                    radius: 2.0.into(),
                };
                let quad = renderer::Quad { bounds, border, ..renderer::Quad::default() };
                renderer.fill_quad(quad, fill);
            }
        }
    }

    /// The marks under the text in view.
    fn draw_marks(&self, renderer: &mut iced::Renderer, theme: &Theme, text_bounds: Rectangle, digit: f32) {
        if self.marks.is_empty() {
            return;
        }
        let editor = self.content.0.borrow();
        let mut runs = editor.buffer().layout_runs().peekable();
        while let Some(run) = runs.next() {
            let last_row = runs.peek().is_none_or(|next| next.line_i != run.line_i);
            let at = self.marks.partition_point(|mark| mark.line < run.line_i);
            for mark in self.marks[at..].iter().take_while(|mark| mark.line == run.line_i) {
                let (from, to) = (mark.columns.start, mark.columns.end.max(mark.columns.start));
                let (x, width) = if to > from {
                    let start = cosmic_text::Cursor::new(run.line_i, from);
                    // The part of it in this row, if any part is.
                    match run.highlight(start, cosmic_text::Cursor::new(run.line_i, to)) {
                        Some((x, width)) if width > 0.0 => (x, width),
                        _ => continue,
                    }
                } else if holds(&run, from, last_row) {
                    (column_x(&run, from), 0.0)
                } else {
                    continue;
                };
                // A mark of nothing (a missing `;`) is a character wide.
                let width = width.max(digit);
                let color = match mark.kind {
                    MarkKind::Error => theme::tone_color(theme, theme::Tone::Danger),
                    MarkKind::Warning => theme::tone_color(theme, theme::Tone::Warning),
                    MarkKind::Note => theme::muted(theme),
                };
                let y = text_bounds.y + run.line_top + run.line_height - MARK - 1.0;
                let line = Rectangle { x: text_bounds.x + x, y, width, height: MARK };
                let mut fill = |part: Rectangle| {
                    if let Some(bounds) = text_bounds.intersection(&part) {
                        renderer.fill_quad(renderer::Quad { bounds, ..renderer::Quad::default() }, color);
                    }
                };
                if mark.kind == MarkKind::Note {
                    let mut x = line.x;
                    while x < line.x + line.width {
                        fill(Rectangle { x, width: 2.0_f32.min(line.x + line.width - x), ..line });
                        x += 4.0;
                    }
                } else {
                    fill(line);
                }
            }
        }
    }
}

impl<Message: Clone> Widget<Message, Theme, iced::Renderer> for CodeEditor<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            focus: None,
            preedit: None,
            last_click: None,
            drag_click: None,
            partial_scroll: 0.0,
            modifiers: keyboard::Modifiers::default(),
            highlighter: RefCell::new(DocHighlighter::new(&self.highlighter_settings)),
            highlighter_settings: self.highlighter_settings.clone(),
            numbers: 0.0,
            digit: 0.0,
            pointed: None,
            mini_drag: None,
            mini_tiles: RefCell::default(),
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.popup.iter().map(|(popup, ..)| Tree::new(popup)).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        match &self.popup {
            Some((popup, ..)) => tree.diff_children(std::slice::from_ref(popup)),
            None => tree.children.clear(),
        }
    }

    fn size(&self) -> Size<Length> {
        Size { width: Length::Fill, height: Length::Fill }
    }

    fn layout(&mut self, tree: &mut Tree, _renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        if state.highlighter_settings != self.highlighter_settings {
            state.highlighter.borrow_mut().update(&self.highlighter_settings);
            state.highlighter_settings = self.highlighter_settings.clone();
        }
        let digit = <iced::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
            content: "0",
            bounds: Size::INFINITE,
            size: self.size,
            line_height: self.line_height,
            font: self.font,
            align_x: text::Alignment::Default,
            align_y: alignment::Vertical::Top,
            shaping: text::Shaping::Basic,
            wrapping: Wrapping::None,
        })
        .min_width();
        state.digit = digit;
        state.numbers = self.numbers_width(digit);
        let limits = limits.width(Length::Fill).height(Length::Fill);
        let bounds = Rectangle::with_size(limits.max());
        self.content.0.borrow_mut().update(
            self.text_bounds(bounds, state.numbers).size(),
            self.font,
            self.size,
            self.line_height,
            self.wrapping,
            state.highlighter.borrow_mut().deref_mut(),
        );
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let is_redraw = matches!(event, Event::Window(iced::window::Event::RedrawRequested(_)));
        // Just before each frame is drawn (behind a dialog too): the lines in
        // view are colored, and those the miniature of the file shows, as
        // far as there is time for; the next frame goes on with the rest.
        if is_redraw {
            let state = tree.state.downcast_ref::<State>();
            if !self.color(state, layout.bounds()) {
                shell.request_redraw();
            }
        }
        let Some(on_edit) = self.on_edit.as_ref() else {
            return;
        };
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let text_bounds = self.text_bounds(bounds, state.numbers);

        match event {
            Event::Window(iced::window::Event::Unfocused) => {
                if let Some(focus) = &mut state.focus {
                    focus.is_window_focused = false;
                }
            }
            Event::Window(iced::window::Event::Focused) => {
                if let Some(focus) = &mut state.focus {
                    focus.is_window_focused = true;
                    focus.updated_at = Instant::now();
                    shell.request_redraw();
                }
            }
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if let Some(focus) = &mut state.focus
                    && focus.is_window_focused
                {
                    focus.now = *now;
                    let millis_until_redraw = Focus::CURSOR_BLINK_INTERVAL_MILLIS
                        - (focus.now - focus.updated_at).as_millis() % Focus::CURSOR_BLINK_INTERVAL_MILLIS;
                    shell.request_redraw_at(focus.now + Duration::from_millis(millis_until_redraw as u64));
                }
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => state.modifiers = *modifiers,
            _ => {}
        }

        // The pointer, from where the text starts.
        let in_text =
            |cursor: mouse::Cursor| Some(cursor.position_in(bounds)? - (text_bounds.position() - bounds.position()));
        let over_numbers = cursor.position_in(bounds).is_some_and(|at| bounds.x + at.x < text_bounds.x);
        let over_strip = cursor.position().is_some_and(|at| self.strip(bounds).is_some_and(|strip| strip.contains(at)));
        // The view was moved by the miniature of the file: the app hears of
        // it as of any scrolling, and what floats over the text closes.
        let scrolled = |shell: &mut Shell<'_, Message>| {
            shell.publish(on_edit(Action::Scroll { lines: 0 }));
            shell.request_redraw();
        };

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if self.press_miniature(state, bounds, cursor) {
                    scrolled(shell);
                    shell.capture_event();
                } else if let Some(at) = in_text(cursor) {
                    state.focus = Some(Focus::now());
                    if over_numbers {
                        // A line's number selects the line; dragging on
                        // takes the lines passed.
                        state.last_click = None;
                        state.drag_click = Some(mouse::click::Kind::Single);
                        shell.publish(on_edit(Action::Click(Point::new(0.0, at.y))));
                        shell.publish(on_edit(Action::SelectLine));
                    } else {
                        let click = mouse::Click::new(at, mouse::Button::Left, state.last_click);
                        let action = match click.kind() {
                            // With Shift, from where the cursor was to here.
                            mouse::click::Kind::Single if state.modifiers.shift() => Action::Drag(at),
                            mouse::click::Kind::Single => Action::Click(at),
                            mouse::click::Kind::Double => Action::SelectWord,
                            mouse::click::Kind::Triple => Action::SelectLine,
                        };
                        let single = click.kind() == mouse::click::Kind::Single;
                        state.last_click = Some(click);
                        state.drag_click = Some(click.kind());
                        shell.publish(on_edit(action));
                        if single
                            && state.modifiers.command()
                            && !state.modifiers.shift()
                            && let Some(on_command_click) = &self.on_command_click
                            && let Some(position) = cursor.position().and_then(|p| self.hit(text_bounds, p))
                        {
                            state.drag_click = None;
                            shell.publish(on_command_click(position));
                        }
                    }
                    shell.capture_event();
                } else if state.focus.is_some() {
                    state.focus = None;
                    state.drag_click = None;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.drag_click = None;
                if state.mini_drag.take().is_some() {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(drag) = state.mini_drag {
                    if self.drag_miniature(state, drag, bounds, cursor) {
                        scrolled(shell);
                    }
                } else if state.drag_click == Some(mouse::click::Kind::Single)
                    && let Some(at) = in_text(cursor)
                {
                    shell.publish(on_edit(Action::Drag(at)));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if let Some(on_right_press) = &self.on_right_press
                    && let Some(point) = cursor.position_over(bounds)
                    && !over_numbers
                    && !over_strip
                    && let Some(position) = self.hit(text_bounds, point)
                {
                    let in_selection = self.content.selected_at(point - (text_bounds.position() - Point::ORIGIN));
                    state.focus = Some(Focus::now());
                    state.pointed = Some(point - bounds.position());
                    shell.publish(on_right_press(Pointed { position, in_selection }));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let lines = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => {
                        if y.abs() > 0.0 {
                            y.signum() * -(y.abs() * 4.0).max(1.0)
                        } else {
                            0.0
                        }
                    }
                    mouse::ScrollDelta::Pixels { y, .. } => -y / 4.0,
                };
                let lines = lines + state.partial_scroll;
                state.partial_scroll = lines.fract();
                shell.publish(on_edit(Action::Scroll { lines: lines as i32 }));
                shell.capture_event();
            }
            Event::InputMethod(event) => match event {
                input_method::Event::Opened | input_method::Event::Closed => {
                    state.preedit = matches!(event, input_method::Event::Opened).then(input_method::Preedit::new);
                    shell.request_redraw();
                }
                input_method::Event::Preedit(content, selection) if state.focus.is_some() => {
                    state.preedit = Some(input_method::Preedit {
                        content: content.clone(),
                        selection: selection.clone(),
                        text_size: Some(self.size),
                    });
                    shell.request_redraw();
                }
                input_method::Event::Commit(text) if state.focus.is_some() => {
                    shell.publish(on_edit(Action::Edit(Edit::Paste(Arc::new(text.clone())))));
                }
                _ => {}
            },
            Event::Keyboard(keyboard::Event::KeyPressed {
                key, modified_key, physical_key, modifiers, text, ..
            }) => {
                let status = if state.focus.is_some() {
                    Status::Focused { is_hovered: cursor.is_over(bounds) }
                } else {
                    Status::Active
                };
                let press = KeyPress {
                    key: key.clone(),
                    modified_key: modified_key.clone(),
                    physical_key: *physical_key,
                    modifiers: *modifiers,
                    text: text.clone(),
                    status,
                };
                let binding = match &self.key_binding {
                    Some(key_binding) => key_binding(press),
                    None => crate::keymap::text_keys(press),
                };
                if let Some(binding) = binding {
                    if !matches!(binding, Binding::Unfocus) {
                        shell.capture_event();
                    }
                    apply_binding(binding, self.content, state, on_edit.as_ref(), clipboard, shell);
                    if let Some(focus) = &mut state.focus {
                        focus.updated_at = Instant::now();
                    }
                }
            }
            _ => {}
        }

        let status = if state.focus.is_some() {
            Status::Focused { is_hovered: cursor.is_over(bounds) }
        } else if cursor.is_over(bounds) {
            Status::Hovered
        } else {
            Status::Active
        };
        if is_redraw {
            self.last_status = Some(status);
            shell.request_input_method(&self.input_method(state, text_bounds));
        } else if self.last_status.is_some_and(|last| status != last) {
            shell.request_redraw();
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        _defaults: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        let text_bounds = self.text_bounds(bounds, state.numbers);
        let status = if self.on_edit.is_none() { Status::Disabled } else { self.last_status.unwrap_or(Status::Active) };
        let mut style = (self.style)(theme, status);
        if let Some(page) = self.page {
            style.background = page.background.into();
            style.value = page.text;
            style.placeholder = page.numbers;
            style.selection = page.selection;
        }
        {
            let mut editor = self.content.0.borrow_mut();
            // Colored just before the frame (see `color`); this only colors
            // what was read already, should the view have moved since.
            editor.highlight(self.font, state.highlighter.borrow_mut().deref_mut(), |highlight| highlight.format());
            renderer.fill_quad(
                renderer::Quad { bounds, border: style.border, ..renderer::Quad::default() },
                style.background,
            );
            renderer.fill_editor(&editor, text_bounds.position(), style.value, text_bounds);
        }
        // Behind the text, as a selection is; under one.
        self.draw_shades(renderer, theme, style.value, text_bounds);
        self.draw_gutter(renderer, theme, &style, bounds, state.numbers);
        self.draw_marks(renderer, theme, text_bounds, state.digit);
        if let Some(mini) = self.miniature(bounds, state.numbers) {
            let editor = self.content.0.borrow();
            let highlighter = state.highlighter.borrow();
            let mut tiles = state.mini_tiles.borrow_mut();
            let held = state.mini_drag.is_some();
            mini.draw(renderer, theme, style.value, editor.buffer(), &highlighter, &mut tiles, self.changes, held);
        }

        let translation = text_bounds.position() - Point::ORIGIN;
        if let Some(focus) = state.focus.as_ref() {
            match self.content.0.borrow().selection() {
                Selection::Caret(position) if focus.is_cursor_visible() => {
                    let caret = Rectangle::new(position + translation, Size::new(1.0, self.line_height_px()));
                    if let Some(bounds) = text_bounds.intersection(&caret) {
                        renderer.fill_quad(renderer::Quad { bounds, ..renderer::Quad::default() }, style.value);
                    }
                }
                Selection::Range(ranges) => {
                    for bounds in
                        ranges.into_iter().filter_map(|range| text_bounds.intersection(&(range + translation)))
                    {
                        renderer.fill_quad(renderer::Quad { bounds, ..renderer::Quad::default() }, style.selection);
                    }
                }
                Selection::Caret(_) => {}
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        match cursor.position_over(bounds) {
            None => mouse::Interaction::default(),
            Some(_) if self.on_edit.is_none() || state.mini_drag.is_some() => mouse::Interaction::default(),
            Some(at) if at.x < self.text_bounds(bounds, state.numbers).x => mouse::Interaction::default(),
            Some(at) if self.strip(bounds).is_some_and(|strip| strip.contains(at)) => mouse::Interaction::default(),
            Some(_) => mouse::Interaction::Text,
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        operation.focusable(self.id.as_ref(), layout.bounds(), state);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        _renderer: &iced::Renderer,
        _viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        let text_bounds = self.text_bounds(bounds, state.numbers);
        let at = self.popup.as_ref()?.1;
        let anchor = match at {
            PopupAt::Pointer => state.pointed.map(|at| Rectangle::new(bounds.position() + at, Size::ZERO)),
            // A place out of view: at the edge of the text it is past.
            PopupAt::Text(at) => self.place_of(text_bounds, at).map(|place| {
                let y = place.y.clamp(text_bounds.y - place.height, text_bounds.y + text_bounds.height);
                Rectangle { y, ..place }
            }),
        };
        let anchor = anchor.unwrap_or_else(|| Rectangle::new(text_bounds.position(), Size::ZERO));
        let (popup, _, on_close) = self.popup.as_mut()?;
        let tree = tree.children.first_mut()?;
        Some(overlay::Element::new(Box::new(MenuOverlay::new(popup, tree, anchor + translation, on_close.clone()))))
    }
}

/// Does what a key press is bound to.
fn apply_binding<Message>(
    binding: Binding<Message>,
    content: &Content,
    state: &mut State,
    on_edit: &dyn Fn(Action) -> Message,
    clipboard: &mut dyn Clipboard,
    shell: &mut Shell<'_, Message>,
) {
    let mut publish = |action| shell.publish(on_edit(action));
    match binding {
        Binding::Unfocus => {
            state.focus = None;
            state.drag_click = None;
        }
        Binding::Copy => {
            if let Some(selection) = content.selection() {
                clipboard.write(clipboard::Kind::Standard, selection);
            }
        }
        Binding::Cut => {
            if let Some(selection) = content.selection() {
                clipboard.write(clipboard::Kind::Standard, selection);
                publish(Action::Edit(Edit::Delete));
            }
        }
        Binding::Paste => {
            if let Some(contents) = clipboard.read(clipboard::Kind::Standard) {
                publish(Action::Edit(Edit::Paste(Arc::new(contents))));
            }
        }
        Binding::Move(motion) => publish(Action::Move(motion)),
        Binding::Select(motion) => publish(Action::Select(motion)),
        Binding::SelectWord => publish(Action::SelectWord),
        Binding::SelectLine => publish(Action::SelectLine),
        Binding::SelectAll => publish(Action::SelectAll),
        Binding::Insert(c) => publish(Action::Edit(Edit::Insert(c))),
        Binding::Enter => publish(Action::Edit(Edit::Enter)),
        Binding::Backspace => publish(Action::Edit(Edit::Backspace)),
        Binding::Delete => publish(Action::Edit(Edit::Delete)),
        Binding::Sequence(sequence) => {
            for binding in sequence {
                apply_binding(binding, content, state, on_edit, clipboard, shell);
            }
        }
        Binding::Custom(message) => shell.publish(message),
    }
}

impl<'a, Message: Clone + 'a> From<CodeEditor<'a, Message>> for Element<'a, Message> {
    fn from(editor: CodeEditor<'a, Message>) -> Self {
        Element::new(editor)
    }
}

/// Moves the cursor of `content` to the start of its text.
pub fn to_start(content: &mut Content) {
    content.perform(Action::Move(Motion::DocumentStart));
}

#[cfg(test)]
mod tests {
    use super::super::code_theme::CodeTheme;
    use super::*;

    #[test]
    fn placing_the_cursor_lets_go_of_a_selection() {
        let mut content = Content::with_text("one\ntwo\nthree");
        assert!(!content.has_selection());
        let at = |line, column| Position { line, column };
        content.move_to(Cursor { position: at(2, 1), selection: Some(at(0, 2)) });
        assert_eq!(content.selection().as_deref(), Some("e\ntwo\nt"));
        assert!(content.has_selection());
        content.move_to(Cursor { position: at(1, 1), selection: Some(at(1, 1)) });
        assert!(!content.has_selection(), "nothing between the two ends");
        // A word or a line selected as a whole counts too.
        content.perform(Action::SelectWord);
        assert_eq!(content.selection().as_deref(), Some("two"));
        assert!(content.has_selection());

        // Placing the cursor lets go of a selection, wherever its other end was.
        content.move_to(Cursor { position: at(2, 1), selection: Some(at(0, 2)) });
        content.set_cursor(at(1, 2));
        assert_eq!(content.cursor().position, at(1, 2));
        assert_eq!(content.selection(), None);
        content.perform(Action::Edit(Edit::Insert('X')));
        let lines: Vec<String> = content.lines().map(|l| l.text.into_owned()).collect();
        assert_eq!(lines, ["one", "twXo", "three"], "typing goes in there, and replaces nothing");
    }

    /// What an editor under test says was done to it.
    #[derive(Clone, Debug, PartialEq)]
    enum Said {
        Did(Action),
        RightPressed(Pointed),
        CommandClicked(Position),
    }

    /// Where the rows of text start, and how tall each is, at the size
    /// tests use.
    const TOP: f32 = 8.0;
    const ROW: f32 = 14.0 * 1.3;
    /// Left of any text, among the line numbers.
    const IN_NUMBERS: f32 = 12.0;
    /// Right of any text of these tests.
    const PAST_TEXT: f32 = 900.0;
    /// On the second character or so of a line: the text starts after the
    /// padding, three digits, and the strip of changes.
    const IN_TEXT: f32 = 8.0 + 3.0 * 8.4 + NUMBER_GAP + STRIP + TEXT_GAP + 10.0;

    fn row(n: usize) -> f32 {
        TOP + ROW * (n as f32 + 0.5)
    }

    /// Sends `events` to an editor of `content` with the pointer at `at`,
    /// does to the content what the editor says was done, and returns all
    /// it said.
    fn send(content: &mut Content, with_input: bool, at: Point, events: Vec<Event>) -> Vec<Said> {
        let said: Vec<Said> = {
            let settings =
                highlight::Settings::new(super::super::DocId::of(1), std::path::Path::new("a.txt"), CodeTheme::Ocean);
            let mut editor = CodeEditor::new(content, settings)
                .on_right_press(Said::RightPressed)
                .on_command_click(Said::CommandClicked);
            if with_input {
                editor = editor.on_action(Said::Did);
            }
            let fonts = theme::FONTS.iter().map(|font| std::borrow::Cow::Borrowed(*font)).collect();
            let settings = iced::Settings { fonts, ..iced::Settings::default() };
            let mut ui = iced_test::Simulator::with_settings(settings, editor);
            ui.point_at(at);
            let _ = ui.simulate(events);
            ui.into_messages().collect()
        };
        for said in &said {
            if let Said::Did(action) = said {
                content.perform(action.clone());
            }
        }
        said
    }

    fn press(button: mouse::Button) -> Event {
        Event::Mouse(mouse::Event::ButtonPressed(button))
    }

    fn held(modifiers: keyboard::Modifiers) -> Event {
        Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers))
    }

    fn at(line: usize, column: usize) -> Position {
        Position { line, column }
    }

    #[test]
    fn a_right_click_says_which_character_it_is_on() {
        let mut content = Content::with_text("one\ntwo\nthree");
        let said = send(&mut content, true, Point::new(PAST_TEXT, row(1)), vec![press(mouse::Button::Right)]);
        assert_eq!(said, [Said::RightPressed(Pointed { position: at(1, 3), in_selection: false })]);
        assert_eq!(content.cursor().position, at(0, 0), "the cursor stays where it was");

        // On what is selected, it says so: here the line, selected as a whole.
        send(&mut content, true, Point::new(IN_NUMBERS, row(1)), vec![press(mouse::Button::Left)]);
        let said = send(&mut content, true, Point::new(IN_TEXT, row(1)), vec![press(mouse::Button::Right)]);
        assert!(matches!(said[..], [Said::RightPressed(Pointed { in_selection: true, .. })]), "{said:?}");
        let said = send(&mut content, true, Point::new(IN_TEXT, row(2)), vec![press(mouse::Button::Right)]);
        assert!(matches!(said[..], [Said::RightPressed(Pointed { in_selection: false, .. })]), "{said:?}");

        // The line numbers have no menu.
        let said = send(&mut content, true, Point::new(IN_NUMBERS, row(1)), vec![press(mouse::Button::Right)]);
        assert_eq!(said, []);
    }

    #[test]
    fn a_click_on_a_line_number_selects_the_line() {
        let mut content = Content::with_text("one\ntwo\nthree");
        send(&mut content, true, Point::new(IN_NUMBERS, row(1)), vec![press(mouse::Button::Left)]);
        assert_eq!(content.selection().as_deref(), Some("two"));
    }

    #[test]
    fn dragging_along_the_line_numbers_selects_whole_lines() {
        let mut content = Content::with_text("one\ntwo\nthree\nfour");
        let said: Vec<Said> = {
            let settings =
                highlight::Settings::new(super::super::DocId::of(1), std::path::Path::new("a.txt"), CodeTheme::Ocean);
            let editor = CodeEditor::new(&content, settings).on_action(Said::Did);
            let fonts = theme::FONTS.iter().map(|font| std::borrow::Cow::Borrowed(*font)).collect();
            let mut ui =
                iced_test::Simulator::with_settings(iced::Settings { fonts, ..iced::Settings::default() }, editor);
            // Pressed on the second line's number, and moved down to the third's.
            ui.point_at(Point::new(IN_NUMBERS, row(1)));
            let _ = ui.simulate([press(mouse::Button::Left)]);
            let to = Point::new(IN_NUMBERS, row(2));
            ui.point_at(to);
            let _ = ui.simulate([Event::Mouse(mouse::Event::CursorMoved { position: to })]);
            ui.into_messages().collect()
        };
        for said in &said {
            if let Said::Did(action) = said {
                content.perform(action.clone());
            }
        }
        assert_eq!(content.selection().as_deref(), Some("two\nthree"), "{said:?}");
    }

    #[test]
    fn a_click_with_shift_selects_from_the_cursor() {
        let mut content = Content::with_text("one\ntwo\nthree");
        to_start(&mut content);
        let shift_click = vec![held(keyboard::Modifiers::SHIFT), press(mouse::Button::Left)];
        send(&mut content, true, Point::new(PAST_TEXT, row(1)), shift_click);
        assert_eq!(content.selection().as_deref(), Some("one\ntwo"));
        assert_eq!(content.cursor().position, at(1, 3));

        // Without Shift a click only moves the cursor.
        send(
            &mut content,
            true,
            Point::new(PAST_TEXT, row(2)),
            vec![held(keyboard::Modifiers::empty()), press(mouse::Button::Left)],
        );
        assert!(!content.has_selection());
        assert_eq!(content.cursor().position, at(2, 5));
    }

    #[test]
    fn a_click_with_ctrl_also_says_what_was_clicked() {
        let mut content = Content::with_text("one\ntwo\nthree");
        let command = if cfg!(target_os = "macos") { keyboard::Modifiers::LOGO } else { keyboard::Modifiers::CTRL };
        let said =
            send(&mut content, true, Point::new(PAST_TEXT, row(0)), vec![held(command), press(mouse::Button::Left)]);
        assert!(matches!(
            said[..],
            [Said::Did(Action::Click(_)), Said::CommandClicked(Position { line: 0, column: 3 })]
        ));
        assert_eq!(content.cursor().position, at(0, 3), "the cursor went there first");
    }

    #[test]
    fn an_editor_behind_a_dialog_takes_no_input() {
        let mut content = Content::with_text("one\ntwo\nthree");
        for button in [mouse::Button::Left, mouse::Button::Right] {
            assert_eq!(send(&mut content, false, Point::new(PAST_TEXT, row(0)), vec![press(button)]), []);
        }
    }

    /// An editor `width` wide and 600 tall of `content`, with the miniature
    /// of the file: the pointer goes to each place of `steps` in turn, and
    /// the event with it is sent. Returns all the editor said.
    fn with_miniature(content: &Content, width: f32, steps: Vec<(Point, Event)>) -> Vec<Said> {
        let settings =
            highlight::Settings::new(super::super::DocId::of(1), std::path::Path::new("a.txt"), CodeTheme::Ocean);
        let editor =
            CodeEditor::new(content, settings).minimap(true).on_action(Said::Did).on_right_press(Said::RightPressed);
        let fonts = theme::FONTS.iter().map(|font| std::borrow::Cow::Borrowed(*font)).collect();
        let settings = iced::Settings { fonts, ..iced::Settings::default() };
        let mut ui = iced_test::Simulator::with_size(settings, Size::new(width, 600.0), editor);
        for (at, event) in steps {
            ui.point_at(at);
            let _ = ui.simulate([event]);
        }
        ui.into_messages().collect()
    }

    /// In an editor 1000 wide: a point on the miniature's row `row` (each
    /// stands for a line), and one on its lane, `y` down.
    fn on_miniature(row: usize) -> Point {
        Point::new(1000.0 - minimap::WIDTH + 30.0, 1.0 + (row as f32 + 0.5) * 3.0)
    }

    fn on_lane(y: f32) -> Point {
        Point::new(1000.0 - 4.0, 1.0 + y)
    }

    fn moved(position: Point) -> (Point, Event) {
        (position, Event::Mouse(mouse::Event::CursorMoved { position }))
    }

    /// 501 lines, of which 32 fit in a view 600 tall.
    fn long_text() -> Content {
        Content::with_text(&(1..=500).map(|n| format!("line {n}\n")).collect::<String>())
    }

    /// Frames of an editor of `content`, a Rust file, its state kept in
    /// `cache` from one call to the next, until `done` says so: says how many
    /// it took, at most `most`.
    fn frames(
        content: &Content,
        cache: &mut iced_test::runtime::user_interface::Cache,
        renderer: &mut iced::Renderer,
        minimap: bool,
        most: usize,
        done: impl Fn(&Content) -> bool,
    ) -> Option<usize> {
        use iced_test::runtime::user_interface::UserInterface;
        let settings =
            highlight::Settings::new(super::super::DocId::of(1), std::path::Path::new("a.rs"), CodeTheme::Ocean);
        for frame in 0..most {
            if done(content) {
                return Some(frame);
            }
            let editor = CodeEditor::new(content, settings.clone()).minimap(minimap).on_action(Said::Did);
            let mut ui = UserInterface::build(editor, Size::new(900.0, 600.0), std::mem::take(cache), renderer);
            let redraw = Event::Window(iced::window::Event::RedrawRequested(Instant::now()));
            let _ = ui.update(&[redraw], mouse::Cursor::Unavailable, renderer, &mut clipboard::Null, &mut Vec::new());
            let style = renderer::Style { text_color: iced::Color::WHITE };
            ui.draw(renderer, &Theme::Dark, &style, mouse::Cursor::Unavailable);
            *cache = ui.into_cache();
        }
        done(content).then_some(most)
    }

    #[test]
    fn lines_scrolled_far_down_are_colored_at_once_and_as_they_are_once_read() {
        use iced::advanced::renderer::Headless as _;
        // A comment opened at the top runs on far down.
        let text = format!("/* a\n{}*/\nlet y = 2;\n", "let x = 1;\n".repeat(3000));
        // The color the start of a line has, if any.
        let color =
            |content: &Content, line: usize| content.0.borrow().buffer().lines[line].attrs_list().get_span(0).color_opt;
        for minimap in [false, true] {
            let mut content = Content::with_text(&text);
            let mut renderer = iced_test::futures::futures::executor::block_on(iced::Renderer::new(
                theme::MONO,
                14.into(),
                Some("tiny-skia"),
            ))
            .unwrap();
            let mut cache = iced_test::runtime::user_interface::Cache::default();
            let first = |content: &Content| color(content, 1).is_some();
            assert!(frames(&content, &mut cache, &mut renderer, minimap, 500, first).is_some(), "the top, read");
            let comment = color(&content, 1);
            // Further down than is read at once: the lines in view are
            // colored a frame or few later, as guessed at (as code).
            content.perform(Action::Scroll { lines: 2000 });
            let guessed = |content: &Content| color(content, 2010).is_some();
            let took = frames(&content, &mut cache, &mut renderer, minimap, 50, guessed);
            assert!(took.is_some_and(|frames| frames <= 20), "{took:?} frames, minimap {minimap}");
            assert_ne!(color(&content, 2010), comment, "guessed as code");
            // Once reading gets there, as they are: in the comment.
            let read = |content: &Content| color(content, 2010) == comment;
            assert!(frames(&content, &mut cache, &mut renderer, minimap, 5000, read).is_some(), "minimap {minimap}");
            // Past the comment, code again.
            content.perform(Action::Scroll { lines: 1000 });
            let after = |content: &Content| color(content, 3002).is_some_and(|c| Some(c) != comment);
            assert!(frames(&content, &mut cache, &mut renderer, minimap, 5000, after).is_some());
        }
    }

    #[test]
    fn a_press_on_the_miniature_goes_to_that_part_of_the_file() {
        let content = long_text();
        let said = with_miniature(&content, 1000.0, vec![(on_miniature(100), press(mouse::Button::Left))]);
        assert_eq!(content.top_line(), 100 - 16, "the line pressed is in the middle of the view");
        assert_eq!(content.cursor().position, at(0, 0), "the cursor stays where it was");
        assert_eq!(said, [Said::Did(Action::Scroll { lines: 0 })], "the app hears that the view moved");

        // The lane is the whole file: half way down it is line 250.
        with_miniature(&content, 1000.0, vec![(on_lane(299.0), press(mouse::Button::Left))]);
        assert_eq!(content.top_line(), 250 - 16);
        // Its end, and no further.
        with_miniature(&content, 1000.0, vec![(on_lane(597.0), press(mouse::Button::Left))]);
        let end = content.top_line();
        assert!((468..=470).contains(&end), "{end}");
        // And back up from there.
        with_miniature(&content, 1000.0, vec![(on_lane(1.0), press(mouse::Button::Left))]);
        assert_eq!((content.top_line(), content.top_offset()), (0, 0.0), "all of the first line shows");

        // A right-click there opens no menu.
        let said = with_miniature(&content, 1000.0, vec![(on_miniature(100), press(mouse::Button::Right))]);
        assert_eq!(said, []);
    }

    #[test]
    fn the_miniature_is_dragged_to_scroll() {
        let content = long_text();
        // Held by the part in view, which doesn't move it; then down 150,
        // of the 501 that take the view from the start to the end.
        let held = on_miniature(5);
        let steps = vec![
            (held, press(mouse::Button::Left)),
            moved(held + Vector::new(0.0, 150.0)),
            (held, Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))),
            // Let go of: the pointer no longer takes the view along.
            moved(held + Vector::new(0.0, 400.0)),
        ];
        let said = with_miniature(&content, 1000.0, steps);
        assert_eq!(content.top_line(), 140, "150 / 501 of the 469 lines it can go");
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(!content.has_selection());
    }

    #[test]
    fn a_press_on_the_miniature_gets_to_its_line_past_long_lines() {
        // Each line is several rows, so going as many rows as there are
        // lines to go comes up short at first.
        let line = "word ".repeat(80);
        let content = Content::with_text(&(0..200).map(|_| format!("{line}\n")).collect::<String>());
        with_miniature(&content, 1000.0, vec![(on_miniature(120), press(mouse::Button::Left))]);
        assert_eq!(content.top_line(), 120 - 16);
        with_miniature(&content, 1000.0, vec![(on_miniature(10), press(mouse::Button::Left))]);
        assert_eq!(content.top_line(), 0);
    }

    #[test]
    fn a_narrow_editor_has_no_miniature() {
        let content = long_text();
        let said = with_miniature(&content, 400.0, vec![(Point::new(396.0, 300.0), press(mouse::Button::Left))]);
        assert!(matches!(said[..], [Said::Did(Action::Click(_))]), "{said:?}");
        assert_eq!(content.top_line(), 0);
    }

    #[test]
    fn lines_are_read_without_their_endings() {
        let content = Content::with_text("a\r\nb\n");
        let lines: Vec<String> = content.lines().map(|l| l.text.into_owned()).collect();
        assert_eq!(lines, ["a", "b", ""]);
        assert_eq!(content.line_count(), 3);
    }
}
