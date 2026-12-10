//! Finding text in a file of the built-in editor. Ctrl+F opens a box over
//! the top right of the text, filled with what is selected, or else the word
//! the cursor is in. What is typed there is found as it is typed: every match
//! is shaded, the first from the cursor on is selected, and Enter and F3 (with
//! Shift, back) select the next. The matching is the search dialog's: case,
//! whole words, regular expressions. One file has the box at a time; what it
//! looks for stays for the next.

use std::ops::Range;

use iced::alignment::Horizontal;
use iced::keyboard::key::Physical;
use iced::keyboard::{Key, Modifiers};
use iced::widget::text::Wrapping;
use iced::widget::text_editor::{Cursor, Position};
use iced::widget::tooltip::Position as Side;
use iced::widget::{button, container, opaque, operation, row, space, text};
use iced::{Alignment, Element, Length, Padding, Task, Theme};
use termroost_core::search::engine::{self, MAX_HITS, Matcher, Query};

use super::code::{Content, Occurrence};
use super::language::word_at;
use super::{DocId, EditorMsg, GoStep, LINES_ABOVE, LINES_PAST, TextDoc};
use crate::app::{App, Message};
use crate::icons::Icon;
use crate::keymap::Action;
use crate::theme::{self, MONO, TEXT_SM, Tone};
use crate::ui::{self, tip};

/// Widget id of the box what is looked for is typed in.
pub const FIND_INPUT: &str = "editor-find";
/// The widest the find box gets; a narrower editor narrows it.
const BAR_WIDTH: f32 = 520.0;
/// Width of what the box says it found, so that it doesn't move the buttons.
const COUNT_WIDTH: f32 = 84.0;
/// The longest selection looked for as the box opens.
const SEED_MAX: usize = 200;
/// About how many lines at the top of the view the box covers: a match
/// there is brought into view as one out of it is.
const UNDER_BOX: usize = 3;

/// What the find box looks for, and what it found in the file it is open
/// over.
#[derive(Debug, Default)]
pub struct Finder {
    /// Kept once the box closes, for the next time.
    query: Query,
    open: Option<Open>,
}

/// The box, open over a file, and what it found there.
#[derive(Debug)]
struct Open {
    doc: DocId,
    /// The version of the text it was found in: what was found in another
    /// isn't shown.
    version: u64,
    found: Found,
}

#[derive(Debug, Default)]
struct Found {
    /// In the order of the text; none of them empty.
    matches: Vec<Match>,
    /// The parts of lines to shade, in the order of the text: the rows of
    /// each match in turn.
    rows: Vec<Occurrence>,
    /// There are more matches than [`MAX_HITS`], which are the first.
    capped: bool,
    /// Why what is typed can't be looked for: it is no pattern.
    error: Option<String>,
}

/// Where a match is, from where to where, as a line and a byte of it; and
/// which of [`Found::rows`] are its.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Match {
    start: (usize, usize),
    end: (usize, usize),
    rows: Range<usize>,
}

/// Something done with the find box.
#[derive(Clone, Debug)]
pub enum FindMsg {
    Typed(String),
    Toggle(Flag),
    /// To the next match, or (`back`) the one before.
    Step {
        back: bool,
    },
    /// Enter in the box: the next match; with Shift, the one before.
    Submit,
    Close,
    /// A match of file `doc` comes into view a step at a time, as a line gone
    /// to does (see [`GoStep`]), and is selected.
    Reveal {
        doc: DocId,
        start: (usize, usize),
        end: (usize, usize),
        step: GoStep,
    },
}

/// A switch of the find box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    MatchCase,
    WholeWord,
    Regex,
}

fn msg(m: FindMsg) -> Message {
    Message::Editor(EditorMsg::Find(m))
}

fn position((line, column): (usize, usize)) -> Position {
    Position { line, column }
}

/// Where the selection of `cursor` starts and ends; both where the cursor
/// is, with nothing selected.
fn selected(cursor: Cursor) -> ((usize, usize), (usize, usize)) {
    let at = (cursor.position.line, cursor.position.column);
    let anchor = cursor.selection.map_or(at, |s| (s.line, s.column));
    (at.min(anchor), at.max(anchor))
}

/// What the box looks for as it opens in `content`: what is selected, if it
/// is on one line; with nothing selected, the word the cursor is in. None
/// keeps what it looked for last.
fn seed(content: &Content) -> Option<String> {
    match content.selection().filter(|s| !s.is_empty()) {
        Some(selected) => (!selected.contains('\n') && selected.chars().count() <= SEED_MAX).then_some(selected),
        None => word_at(content, content.cursor().position).map(|(_, word)| word),
    }
}

/// Each match of `query` in `content`, up to [`MAX_HITS`]. A match of
/// nothing (`^`, `x*`) isn't one: there would be nothing to show or select.
fn find_in(content: &Content, query: &Query) -> Found {
    if query.text.is_empty() {
        return Found::default();
    }
    let matcher = match Matcher::new(query) {
        Ok(matcher) => matcher,
        Err(why) => return Found { error: Some(why), ..Found::default() },
    };
    let lines: Vec<String> = content.lines().map(|line| line.text.into_owned()).collect();
    let text = lines.join("\n");
    let mut starts = Vec::with_capacity(lines.len());
    let mut start = 0;
    for line in &lines {
        starts.push(start);
        start += line.len() + 1;
    }
    let place = |byte: usize| {
        let line = starts.partition_point(|start| *start <= byte).saturating_sub(1);
        (line, byte - starts[line])
    };
    let hits = matcher.find(&text, MAX_HITS + 1);
    let mut found = Found { capped: hits.len() > MAX_HITS, ..Found::default() };
    for hit in hits.iter().take(MAX_HITS).filter(|hit| !hit.range.is_empty()) {
        let (start, end) = (place(hit.range.start), place(hit.range.end));
        let first = found.rows.len();
        // Over several lines (a pattern with `\n`): each line's part.
        for (line, text) in lines.iter().enumerate().take(end.0 + 1).skip(start.0) {
            let from = if line == start.0 { start.1 } else { 0 };
            let to = if line == end.0 { end.1 } else { text.len() };
            if to > from {
                found.rows.push(Occurrence { line, columns: from..to, write: false });
            }
        }
        found.matches.push(Match { start, end, rows: first..found.rows.len() });
    }
    found
}

impl Found {
    /// The match the cursor is on: the one selected; with nothing selected,
    /// the one the cursor is in or at either end of.
    fn now(&self, cursor: Cursor) -> Option<usize> {
        let (from, to) = selected(cursor);
        let at = self.matches.partition_point(|m| m.start < from);
        if from != to {
            return self.matches.get(at).filter(|m| m.start == from && m.end == to).map(|_| at);
        }
        if self.matches.get(at).is_some_and(|m| m.start == from) {
            return Some(at);
        }
        at.checked_sub(1).filter(|&before| self.matches[before].end >= from)
    }

    /// The match after the one the cursor is on, or after the cursor (with
    /// `back`, before), round past either end of the text.
    fn next(&self, cursor: Cursor, back: bool) -> Option<usize> {
        let count = self.matches.len();
        if count == 0 {
            return None;
        }
        if let Some(now) = self.now(cursor) {
            return Some(if back { (now + count - 1) % count } else { (now + 1) % count });
        }
        let (from, to) = selected(cursor);
        Some(if back {
            self.matches.partition_point(|m| m.start < from).checked_sub(1).unwrap_or(count - 1)
        } else {
            self.from(to)
        })
    }

    /// The first match from `at` on, round past the end. There is one.
    fn from(&self, at: (usize, usize)) -> usize {
        let first = self.matches.partition_point(|m| m.start < at);
        if first == self.matches.len() { 0 } else { first }
    }

    /// What the box says of it, with the match the cursor is on; and whether
    /// that is something wrong.
    fn said(&self, now: Option<usize>, looked_for: bool) -> (String, bool) {
        if self.error.is_some() {
            return ("Not a pattern".into(), true);
        }
        let more = if self.capped { "+" } else { "" };
        let count = self.matches.len();
        let said = match now {
            _ if !looked_for => String::new(),
            _ if count == 0 => "No results".into(),
            Some(now) => format!("{} of {count}{more}", now + 1),
            None => format!("{count}{more} found"),
        };
        (said, false)
    }
}

impl App {
    /// Opens the find box over file `id`, with the keyboard; `seed`: filled
    /// with what is selected, or the word at the cursor.
    pub(super) fn open_find(&mut self, id: DocId, seed: bool) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        let seeded = if seed { self::seed(&doc.content) } else { None };
        if let Some(text) = seeded {
            let query = &mut self.finder.query;
            query.text = if query.regex { engine::literal(&text) } else { text };
        }
        self.finder.open = Some(Open { doc: id, version: 0, found: Found::default() });
        self.refind(id);
        Task::batch([operation::focus(FIND_INPUT), operation::select_all(FIND_INPUT)])
    }

    /// Looks again for what the find box looks for, if it is open over file
    /// `id`: what it looks for or how changed, or the file's text did.
    pub(super) fn refind(&mut self, id: DocId) {
        if self.finder.open.as_ref().is_none_or(|open| open.doc != id) {
            return;
        }
        let query = self.finder.query.clone();
        let Some(doc) = self.text_mut(id) else {
            self.finder.open = None;
            return;
        };
        let version = doc.version;
        let found = find_in(&doc.content, &query);
        self.finder.open = Some(Open { doc: id, version, found });
    }

    /// File `id` closed: the find box goes with it.
    pub(super) fn forget_find(&mut self, id: DocId) {
        if self.finder.open.as_ref().is_some_and(|open| open.doc == id) {
            self.finder.open = None;
        }
    }

    /// Closes the find box if it is open over the file on screen. Says
    /// whether it was.
    pub(crate) fn close_find(&mut self) -> bool {
        let shown = self.finder.open.as_ref().is_some_and(|open| self.on_screen(open.doc));
        if shown {
            self.finder.open = None;
        }
        shown
    }

    /// Selects the next match (`back`: the one before) in file `id`. With
    /// the box closed it opens, the keyboard staying in the text, unless it
    /// has nothing to look for yet: then it takes the keyboard.
    pub(super) fn find_step(&mut self, id: DocId, back: bool) -> Task<Message> {
        if self.finder.open.as_ref().is_none_or(|open| open.doc != id) {
            if self.finder.query.text.is_empty() {
                return self.open_find(id, true);
            }
            self.finder.open = Some(Open { doc: id, version: 0, found: Found::default() });
            self.refind(id);
        }
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        let (version, cursor) = (doc.version, doc.content.cursor());
        if self.finder.open.as_ref().is_some_and(|open| open.version != version) {
            self.refind(id);
        }
        let next = self.finder.open.as_ref().and_then(|open| open.found.next(cursor, back));
        match next {
            Some(next) => self.select_match(id, next),
            None => Task::none(),
        }
    }

    /// Selects match `index` of file `id`, bringing it into view first if it
    /// isn't, with a few lines above it.
    fn select_match(&mut self, id: DocId, index: usize) -> Task<Message> {
        let Some(m) = self.finder.open.as_ref().and_then(|open| open.found.matches.get(index).cloned()) else {
            return Task::none();
        };
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        let last = doc.content.line_count().saturating_sub(1);
        // Not laid out yet: straight to it, the view following as it must.
        // The first rows in view are under the box.
        let in_view = doc.content.lines_in_view().is_none_or(|(first, shown)| {
            (m.start.0 >= first + UNDER_BOX || first == 0) && (m.end.0 < shown || shown == last)
        });
        let step = if in_view { GoStep::On } else { GoStep::Past };
        self.reveal(id, m.start, m.end, step)
    }

    /// One step of bringing the match from `start` to `end` of file `id`
    /// into view: past it, above it, then onto it, selecting it.
    fn reveal(&mut self, id: DocId, start: (usize, usize), end: (usize, usize), step: GoStep) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        let last = doc.content.line_count().saturating_sub(1);
        doc.history.close_step();
        let next = match step {
            GoStep::Past => {
                doc.content.set_cursor(Position { line: (start.0 + LINES_PAST).min(last), column: 0 });
                Some(GoStep::Above)
            }
            GoStep::Above => {
                doc.content.set_cursor(Position { line: start.0.saturating_sub(LINES_ABOVE), column: 0 });
                Some(GoStep::On)
            }
            GoStep::On => {
                doc.content.move_to(Cursor { position: position(end), selection: Some(position(start)) });
                None
            }
        };
        match next {
            // Once this step is laid out, which happens before the next message.
            Some(step) => Task::done(msg(FindMsg::Reveal { doc: id, start, end, step })),
            None => {
                self.follow_cursor(id);
                Task::none()
            }
        }
    }

    /// Something done with the find box.
    pub(super) fn update_find(&mut self, m: FindMsg) -> Task<Message> {
        if let FindMsg::Reveal { doc, start, end, step } = m {
            return self.reveal(doc, start, end, step);
        }
        let Some(id) = self.finder.open.as_ref().map(|open| open.doc) else { return Task::none() };
        match m {
            FindMsg::Typed(typed) => {
                self.finder.query.text = typed;
                self.refind(id);
                // The first match from where the selection starts: typing on
                // keeps the match typed so far while it still is one.
                let Some(doc) = self.text_mut(id) else { return Task::none() };
                let (from, _) = selected(doc.content.cursor());
                let first = self.finder.open.as_ref().map(|open| &open.found).filter(|f| !f.matches.is_empty());
                match first.map(|found| found.from(from)) {
                    Some(first) => self.select_match(id, first),
                    None => Task::none(),
                }
            }
            FindMsg::Toggle(flag) => {
                let query = &mut self.finder.query;
                match flag {
                    Flag::MatchCase => query.match_case ^= true,
                    Flag::WholeWord => query.whole_word ^= true,
                    Flag::Regex => query.regex ^= true,
                }
                self.refind(id);
                operation::focus(FIND_INPUT)
            }
            FindMsg::Step { back } => Task::batch([self.find_step(id, back), operation::focus(FIND_INPUT)]),
            FindMsg::Submit => self.find_step(id, self.held.shift()),
            FindMsg::Close => {
                self.finder.open = None;
                self.focus_active()
            }
            FindMsg::Reveal { .. } => Task::none(),
        }
    }

    /// A key the find box let through (it has the keyboard, or nothing
    /// has): the editor's keys for finding work there too.
    pub(crate) fn find_key(&mut self, key: &Key, physical: Physical, mods: Modifiers) -> Option<Task<Message>> {
        if self.dialog.is_some() || self.asks.open() {
            return None;
        }
        let id = self.finder.open.as_ref().map(|open| open.doc).filter(|id| self.on_screen(*id))?;
        match self.keymap.editor_action(key, physical, mods)? {
            Action::EditorFind => Some(self.open_find(id, false)),
            Action::FindNext => Some(self.find_step(id, false)),
            Action::FindPrevious => Some(self.find_step(id, true)),
            _ => None,
        }
    }

    /// What the editor of file `id` shades for the find box: every match,
    /// and the rows of the one the cursor is on.
    pub(super) fn find_shades<'a>(&'a self, id: DocId, t: &'a TextDoc) -> (&'a [Occurrence], &'a [Occurrence]) {
        let Some(open) = self.finder.open.as_ref().filter(|open| open.doc == id && open.version == t.version) else {
            return (&[], &[]);
        };
        let now = open
            .found
            .now(t.content.cursor())
            .map_or(&[][..], |i| &open.found.rows[open.found.matches[i].rows.clone()]);
        (&open.found.rows, now)
    }

    /// The find box over the text of file `id`, at its top right, if it is
    /// open there; else nothing. It sits on a layer over the editor, so that
    /// the text doesn't move as it comes and goes.
    pub(super) fn find_layer<'a>(&'a self, id: DocId, t: &'a TextDoc) -> Element<'a, Message> {
        let Some(open) = self.finder.open.as_ref().filter(|open| open.doc == id) else {
            return space().into();
        };
        let query = &self.finder.query;
        let input = ui::input("Find", &query.text)
            .id(FIND_INPUT)
            .font(MONO)
            .on_input(|typed| msg(FindMsg::Typed(typed)))
            .on_submit(msg(FindMsg::Submit))
            .width(Length::Fill);
        let flag = |label: &'a str, on: bool, flag: Flag, what: &'a str| {
            let face = text(label).size(TEXT_SM).font(MONO).wrapping(Wrapping::None);
            let switch =
                button(face).padding([5, 7]).style(theme::choice_button(on)).on_press(msg(FindMsg::Toggle(flag)));
            tip(switch, what, Side::Bottom)
        };
        let now = if open.version == t.version { open.found.now(t.content.cursor()) } else { None };
        let (said, wrong) = open.found.said(now, !query.text.is_empty());
        let count = text(said).size(TEXT_SM).wrapping(Wrapping::None).width(COUNT_WIDTH).style(move |t: &Theme| {
            text::Style { color: Some(if wrong { theme::tone_color(t, Tone::Danger) } else { theme::muted(t) }) }
        });
        let count: Element<'a, Message> = match &open.found.error {
            Some(why) => tip(count, why.clone(), Side::Bottom),
            None => count.into(),
        };
        let bar = row![
            input,
            flag("Aa", query.match_case, Flag::MatchCase, "Match case"),
            flag("W", query.whole_word, Flag::WholeWord, "Whole word"),
            flag(".*", query.regex, Flag::Regex, "Regular expression"),
            count,
            ui::icon_button(
                Icon::ArrowUp,
                msg(FindMsg::Step { back: true }),
                self.keymap.tip("Previous match", Action::FindPrevious)
            ),
            ui::icon_button(
                Icon::ArrowDown,
                msg(FindMsg::Step { back: false }),
                self.keymap.tip("Next match", Action::FindNext)
            ),
            ui::icon_button(Icon::Close, msg(FindMsg::Close), "Close\nEsc"),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        // Clicks on the box are its own, not the text's under it.
        let bar = opaque(container(bar).padding(6).max_width(BAR_WIDTH).style(theme::menu));
        container(bar)
            .width(Length::Fill)
            .align_x(Horizontal::Right)
            .padding(Padding { top: 6.0, right: 22.0, bottom: 0.0, left: 22.0 })
            .into()
    }
}

#[cfg(test)]
mod tests {
    use iced::keyboard::key::{Code, Named};
    use iced::keyboard::{self, Location};
    use iced::widget::text_editor::{Action as Act, Edit};

    use super::super::tests::{app_with_a_project, open};
    use super::super::{DocKind, EditorMsg};
    use super::*;
    use crate::app::Dialog;

    type Rows = Vec<(usize, usize, usize)>;

    fn at(line: usize, column: usize) -> Position {
        Position { line, column }
    }

    fn text_of(app: &App, id: DocId) -> &TextDoc {
        match &app.doc(id).unwrap().1.kind {
            DocKind::Text(t) => t,
            _ => panic!("not text"),
        }
    }

    /// What the find box shades in file `id`, each part as its line and
    /// columns: every match, and the one the cursor is on.
    fn shaded(app: &App, id: DocId) -> (Rows, Rows) {
        let (all, now) = app.find_shades(id, text_of(app, id));
        let rows = |shades: &[Occurrence]| shades.iter().map(|o| (o.line, o.columns.start, o.columns.end)).collect();
        (rows(all), rows(now))
    }

    /// What the find box says it found.
    fn said(app: &App, id: DocId) -> String {
        let open = app.finder.open.as_ref().unwrap();
        let now = open.found.now(text_of(app, id).content.cursor());
        open.found.said(now, !app.finder.query.text.is_empty()).0
    }

    /// From where to where file `id` has text selected.
    fn selection(app: &App, id: DocId) -> ((usize, usize), (usize, usize)) {
        selected(text_of(app, id).content.cursor())
    }

    fn find(app: &mut App, m: FindMsg) {
        let _ = app.update(msg(m));
    }

    fn run(app: &mut App, id: DocId, action: Action) {
        let _ = app.update(Message::Editor(EditorMsg::Run(id, action)));
    }

    fn file(dir: &tempfile::TempDir, text: &str) -> (App, DocId) {
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("a.txt");
        std::fs::write(&path, text).unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &path);
        (app, id)
    }

    #[test]
    fn the_word_at_the_cursor_is_looked_for_and_its_matches_stepped_through() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id) = file(&dir, "let total = 1;\nprint(total);\ntotals = Total + total;\n");
        app.text_mut(id).unwrap().content.set_cursor(at(1, 8));
        run(&mut app, id, Action::EditorFind);
        assert_eq!(app.finder.query.text, "total");
        let all = vec![(0, 4, 9), (1, 6, 11), (2, 0, 5), (2, 9, 14), (2, 17, 22)];
        assert_eq!(shaded(&app, id), (all.clone(), vec![(1, 6, 11)]), "the cursor is in the second");
        assert_eq!(said(&app, id), "2 of 5");

        // Enter: the next, selected.
        find(&mut app, FindMsg::Submit);
        assert_eq!(selection(&app, id), ((2, 0), (2, 5)));
        assert_eq!(shaded(&app, id), (all.clone(), vec![(2, 0, 5)]));
        assert_eq!(said(&app, id), "3 of 5");
        // With Shift, the one before.
        app.held = Modifiers::SHIFT;
        find(&mut app, FindMsg::Submit);
        assert_eq!(selection(&app, id), ((1, 6), (1, 11)));
        app.held = Modifiers::empty();
        // From the last, round to the first; and back again.
        app.text_mut(id).unwrap().content.set_cursor(at(2, 20));
        run(&mut app, id, Action::FindNext);
        assert_eq!(selection(&app, id), ((0, 4), (0, 9)));
        run(&mut app, id, Action::FindPrevious);
        assert_eq!(selection(&app, id), ((2, 17), (2, 22)));
        // From a place between matches, the ones on either side.
        app.text_mut(id).unwrap().content.set_cursor(at(1, 2));
        assert_eq!(said(&app, id), "5 found");
        run(&mut app, id, Action::FindNext);
        assert_eq!(selection(&app, id), ((1, 6), (1, 11)));
        app.text_mut(id).unwrap().content.set_cursor(at(1, 2));
        run(&mut app, id, Action::FindPrevious);
        assert_eq!(selection(&app, id), ((0, 4), (0, 9)));

        // A selection is looked for as it is, punctuation and all.
        app.text_mut(id).unwrap().content.move_to(Cursor { position: at(1, 12), selection: Some(at(1, 5)) });
        run(&mut app, id, Action::EditorFind);
        assert_eq!(app.finder.query.text, "(total)");
        assert_eq!(said(&app, id), "1 of 1");
    }

    #[test]
    fn what_is_typed_is_found_as_it_is_typed() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id) = file(&dir, "\nalpha beta\nAlpha alphabet (x)\n");
        // On an empty line: nothing to look for yet.
        run(&mut app, id, Action::EditorFind);
        assert_eq!((app.finder.query.text.as_str(), said(&app, id).as_str()), ("", ""));
        assert_eq!(shaded(&app, id), (vec![], vec![]));

        find(&mut app, FindMsg::Typed("al".into()));
        assert_eq!(shaded(&app, id).0, [(1, 0, 2), (2, 0, 2), (2, 6, 8)]);
        assert_eq!(selection(&app, id), ((1, 0), (1, 2)), "the first from the cursor on");
        // Typing on keeps to the match typed so far.
        find(&mut app, FindMsg::Typed("alp".into()));
        assert_eq!(selection(&app, id), ((1, 0), (1, 3)));
        assert_eq!(said(&app, id), "1 of 3");

        find(&mut app, FindMsg::Toggle(Flag::MatchCase));
        assert_eq!(shaded(&app, id).0, [(1, 0, 3), (2, 6, 9)]);
        find(&mut app, FindMsg::Toggle(Flag::WholeWord));
        assert_eq!(said(&app, id), "No results");
        find(&mut app, FindMsg::Typed("alpha".into()));
        assert_eq!(shaded(&app, id).0, [(1, 0, 5)]);
        find(&mut app, FindMsg::Toggle(Flag::MatchCase));
        assert_eq!(shaded(&app, id).0, [(1, 0, 5), (2, 0, 5)]);

        find(&mut app, FindMsg::Toggle(Flag::WholeWord));
        find(&mut app, FindMsg::Toggle(Flag::Regex));
        find(&mut app, FindMsg::Typed("alph(".into()));
        assert_eq!(said(&app, id), "Not a pattern");
        assert_eq!(shaded(&app, id).0, []);
        find(&mut app, FindMsg::Typed("b.ta".into()));
        assert_eq!(shaded(&app, id).0, [(1, 6, 10)]);
        // A match of nothing is none.
        find(&mut app, FindMsg::Typed("q*".into()));
        assert_eq!(said(&app, id), "No results");
        // One over lines is shaded line by line.
        find(&mut app, FindMsg::Typed("beta\\nAl".into()));
        assert_eq!(shaded(&app, id).0, [(1, 6, 10), (2, 0, 2)]);
        assert_eq!(selection(&app, id), ((1, 6), (2, 2)));
        assert_eq!(shaded(&app, id).1, [(1, 6, 10), (2, 0, 2)]);

        // With regular expressions on, a selection is looked for as it is.
        app.text_mut(id).unwrap().content.move_to(Cursor { position: at(2, 18), selection: Some(at(2, 15)) });
        run(&mut app, id, Action::EditorFind);
        assert_eq!(app.finder.query.text, r"\(x\)");
        assert_eq!(said(&app, id), "1 of 1");
    }

    #[test]
    fn the_box_follows_the_text_and_closes_with_escape_or_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id) = file(&dir, "a b a\n");
        app.text_mut(id).unwrap().content.set_cursor(at(0, 0));
        run(&mut app, id, Action::EditorFind);
        assert_eq!(shaded(&app, id).0, [(0, 0, 1), (0, 4, 5)]);

        // Typed into, the text is looked through again.
        let typed = |app: &mut App, c| {
            let _ = app.update(Message::Editor(EditorMsg::Action(id, Act::Edit(Edit::Insert(c)))));
        };
        app.text_mut(id).unwrap().content.set_cursor(at(0, 3));
        typed(&mut app, 'a');
        assert_eq!(shaded(&app, id).0, [(0, 0, 1), (0, 3, 4), (0, 5, 6)]);

        // Escape closes it; what it selected stays selected.
        run(&mut app, id, Action::FindNext);
        assert_eq!(selection(&app, id), ((0, 5), (0, 6)));
        let _ = app.update(Message::Escape);
        assert!(app.finder.open.is_none());
        assert_eq!(shaded(&app, id), (vec![], vec![]));
        assert_eq!(selection(&app, id), ((0, 5), (0, 6)));

        // F3 with it closed opens it again, on what it looked for last.
        run(&mut app, id, Action::FindNext);
        assert_eq!(selection(&app, id), ((0, 0), (0, 1)));
        assert_eq!(shaded(&app, id).0.len(), 3);

        // Its keys work from the box, which lets them through: not under a dialog.
        let press = |key: Named, code: Code, modifiers: Modifiers| {
            Message::Key(keyboard::Event::KeyPressed {
                key: Key::Named(key),
                modified_key: Key::Named(key),
                physical_key: Physical::Code(code),
                location: Location::Standard,
                modifiers,
                text: None,
                repeat: false,
            })
        };
        let _ = app.update(press(Named::F3, Code::F3, Modifiers::empty()));
        assert_eq!(selection(&app, id), ((0, 3), (0, 4)));
        let _ = app.update(press(Named::F3, Code::F3, Modifiers::SHIFT));
        assert_eq!(selection(&app, id), ((0, 0), (0, 1)));
        app.dialog = Some(Dialog::EditorShortcuts);
        assert!(app.find_key(&Key::Named(Named::F3), Physical::Code(Code::F3), Modifiers::empty()).is_none());
        app.dialog = None;

        // The close button; and closing the file.
        find(&mut app, FindMsg::Close);
        assert!(app.finder.open.is_none());
        run(&mut app, id, Action::EditorFind);
        assert!(app.finder.open.is_some());
        let _ = app.update(Message::Editor(EditorMsg::Discard(vec![id])));
        assert!(app.finder.open.is_none());
        assert_eq!(app.finder.query.text, "a", "kept for the next time");
    }

    #[test]
    fn a_match_in_view_is_selected_and_one_out_of_it_comes_into_it_a_step_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let text: String =
            (0..200).map(|i| if i % 70 == 6 { "a needle\n".into() } else { format!("line {i}\n") }).collect();
        let (mut app, id) = file(&dir, &text);
        run(&mut app, id, Action::EditorFind);
        find(&mut app, FindMsg::Typed("needle".into()));
        assert_eq!(selection(&app, id), ((6, 2), (6, 8)), "not laid out yet: straight there");
        // Laid out as the window draws it.
        drop(simulator(&app));
        let (first, last) = text_of(&app, id).content.lines_in_view().unwrap();
        assert!(first == 0 && (6..120).contains(&last), "{first}..{last}");

        app.text_mut(id).unwrap().content.set_cursor(at(0, 0));
        run(&mut app, id, Action::FindNext);
        assert_eq!(selection(&app, id), ((6, 2), (6, 8)), "in view: selected");
        run(&mut app, id, Action::FindNext);
        let (start, end) = ((76, 2), (76, 8));
        // Past it, then a few lines above it, then on it.
        let cursor = |app: &App| text_of(app, id).content.cursor();
        assert_eq!((cursor(&app).position, cursor(&app).selection), (at(200, 0), None));
        find(&mut app, FindMsg::Reveal { doc: id, start, end, step: GoStep::Above });
        assert_eq!(cursor(&app).position, at(76 - LINES_ABOVE, 0));
        find(&mut app, FindMsg::Reveal { doc: id, start, end, step: GoStep::On });
        assert_eq!(selection(&app, id), (start, end));
    }

    /// The window with the file shown, as the app draws it.
    fn simulator(app: &App) -> iced_test::Simulator<'_, Message> {
        let fonts = crate::theme::FONTS.iter().map(|font| std::borrow::Cow::Borrowed(*font)).collect();
        let settings = iced::Settings { default_font: crate::theme::UI, fonts, ..iced::Settings::default() };
        iced_test::Simulator::with_size(settings, iced::Size::new(1100.0, 640.0), app.view())
    }

    #[test]
    fn the_box_takes_its_own_clicks_and_leaves_the_text_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let text: String = (0..40).map(|i| format!("let total_{i} = total + {i};\n")).collect();
        let (mut app, id) = file(&dir, &text);
        run(&mut app, id, Action::EditorFind);
        let input = simulator(&app).find(iced::widget::Id::new(FIND_INPUT)).unwrap().bounds();
        let clicked = |app: &App, x: f32, y: f32| {
            let mut ui = simulator(app);
            ui.point_at(iced::Point::new(x, y));
            let _ = ui.simulate(iced_test::simulator::click());
            ui.into_messages().any(|m| matches!(m, Message::Editor(EditorMsg::Action(doc, _)) if doc == id))
        };
        // Below the box: the text's.
        assert!(clicked(&app, input.x + 40.0, input.y + 200.0));
        assert!(clicked(&app, input.x + 20.0, input.y + 120.0));
        // On the box, beside its field: not.
        assert!(!clicked(&app, input.x + 20.0, input.y - 3.0));
        assert!(!clicked(&app, input.center_x(), input.center_y()));
    }
}
