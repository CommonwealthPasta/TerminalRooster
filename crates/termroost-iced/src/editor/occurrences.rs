//! What the cursor is on, shaded wherever else its file names it. Once the
//! cursor rests in a name (it was clicked, double-clicked, moved there with
//! the keys, or gone to), the file's language server is asked where the file
//! names the same thing: the same variable, field or type, not the same
//! letters. A file no server answers for has the same word shaded instead.

use std::time::{Duration, Instant};

use iced::widget::text_editor::Position;
use termroost_core::lsp::client::Occurrence as Found;

use super::code::{Content, Occurrence};
use super::language::word_at;
use super::{DocId, TextDoc};
use crate::app::App;

/// How long an answer is waited for before the cursor's next name is asked
/// about anyway: one question at a time otherwise, however fast the cursor
/// moves along names.
const WAIT: Duration = Duration::from_secs(1);

/// The places a file names what its cursor is on.
#[derive(Debug)]
pub struct Occurrences {
    /// The text's version they are in: those of another aren't shown.
    version: u64,
    /// Where the name the cursor is on starts.
    word: Position,
    shown: Vec<Occurrence>,
}

impl Occurrences {
    /// Whether a name that starts at `word` is one of them.
    fn holds(&self, word: Position) -> bool {
        self.shown.iter().any(|o| o.line == word.line && o.columns.start == word.column)
    }
}

impl TextDoc {
    /// The places to shade in the text as it is now.
    pub(super) fn occurrences_now(&self) -> &[Occurrence] {
        self.occurrences.as_ref().filter(|o| o.version == self.version).map_or(&[], |o| &o.shown)
    }
}

/// The question to a language server under way.
#[derive(Debug, Default)]
pub(super) struct Asking {
    /// When it was asked; none once it is answered.
    since: Option<Instant>,
    /// The cursor of this file moved on meanwhile: where it is then is asked
    /// about once the answer comes.
    again: Option<DocId>,
}

impl Asking {
    fn busy(&self) -> bool {
        self.since.is_some_and(|since| since.elapsed() < WAIT)
    }

    /// File `id` closed.
    pub(super) fn forget(&mut self, id: DocId) {
        if self.again == Some(id) {
            self.again = None;
        }
    }
}

/// The name the cursor of `content` is in or just after: where it starts,
/// and what it is. None while more than that name is selected (a drag, a
/// line); a name selected as a whole by a double-click counts.
fn named_at_cursor(content: &Content) -> Option<(Position, String)> {
    let (start, name) = word_at(content, content.cursor().position)?;
    match content.selection() {
        Some(selected) if !selected.is_empty() && selected != name => None,
        _ => Some((start, name)),
    }
}

/// Each place in `content` where the word `name` stands as a whole word.
fn same_words(content: &Content, name: &str) -> Vec<Occurrence> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    for (line, text) in content.lines().enumerate() {
        let text = text.text;
        for (start, _) in text.match_indices(name) {
            let end = start + name.len();
            let alone = !text[..start].ends_with(is_word) && !text[end..].starts_with(is_word);
            if alone {
                found.push(Occurrence { line, columns: start..end, write: false });
            }
        }
    }
    found
}

/// What a server found, a row of a line each, in the order of the text.
fn by_line(found: &[Found], content: &Content) -> Vec<Occurrence> {
    let mut shown = Vec::new();
    for place in found {
        let ((first, from), (last, to)) = (place.start, place.end);
        // Over several lines, as no name is: each line's part.
        for line in first..=last {
            let start = if line == first { from } else { 0 };
            let end = if line == last { to } else { content.line(line).map_or(0, |l| l.text.len()) };
            if end > start {
                shown.push(Occurrence { line, columns: start..end, write: place.write });
            }
        }
    }
    shown.sort_by_key(|o| (o.line, o.columns.start));
    shown
}

impl App {
    /// The cursor of file `id` moved, or what is selected changed: what the
    /// cursor is on now is shaded wherever the file names it, once its
    /// language server says where that is.
    pub(super) fn follow_cursor(&mut self, id: DocId) {
        let Some(doc) = self.text_mut(id) else { return };
        let Some((word, name)) = named_at_cursor(&doc.content) else {
            doc.occurrences = None;
            return;
        };
        let version = doc.version;
        // Still on what is shaded, or on another place that names it.
        if let Some(shown) = doc.occurrences.as_mut().filter(|o| o.version == version)
            && (shown.word == word || shown.holds(word))
        {
            shown.word = word;
            return;
        }
        doc.occurrences = None;
        if self.doc(id).is_some_and(|(_, file)| self.lsp_ready(&file.path)) {
            if self.lsp.occurrences.busy() {
                self.lsp.occurrences.again = Some(id);
                return;
            }
            if self.ask_occurrences(id, word, version) {
                self.lsp.occurrences.since = Some(Instant::now());
                return;
            }
        }
        // No server to ask: the same word, wherever it stands. Not a number.
        if name.starts_with(|c: char| c.is_numeric()) {
            return;
        }
        let Some(doc) = self.text_mut(id) else { return };
        let shown = same_words(&doc.content, &name);
        doc.occurrences = Some(Occurrences { version, word, shown });
    }

    /// A server said where file `id` names what was at `word` when its text
    /// was at `version` (`None`: it couldn't say). Shown if the cursor is
    /// still on that name, in that text.
    pub(super) fn occurrences_answered(&mut self, id: DocId, word: Position, version: u64, found: Option<Vec<Found>>) {
        self.lsp.occurrences.since = None;
        if let Some(found) = found
            && let Some(doc) = self.text_mut(id)
            && doc.version == version
            && named_at_cursor(&doc.content).is_some_and(|(at, _)| at == word)
        {
            let shown = by_line(&found, &doc.content);
            doc.occurrences = Some(Occurrences { version, word, shown });
        }
        if let Some(again) = self.lsp.occurrences.again.take() {
            self.follow_cursor(again);
        }
    }
}

#[cfg(test)]
mod tests {
    use iced::widget::text_editor::{Action, Edit, Motion};

    use super::super::EditorMsg;
    use super::super::tests::{app_with_a_project, open};
    use super::*;
    use crate::app::Message;

    fn at(line: usize, column: usize) -> Position {
        Position { line, column }
    }

    /// Where file `id` is shaded now: line, and the columns.
    fn shaded(app: &mut App, id: DocId) -> Vec<(usize, usize, usize)> {
        let doc = app.text_mut(id).unwrap();
        doc.occurrences_now().iter().map(|o| (o.line, o.columns.start, o.columns.end)).collect()
    }

    fn act(app: &mut App, id: DocId, action: Action) {
        let _ = app.update(Message::Editor(EditorMsg::Action(id, action)));
    }

    /// Places the cursor at `to`, as a click does.
    fn click(app: &mut App, id: DocId, to: Position) {
        app.text_mut(id).unwrap().content.set_cursor(to);
        act(app, id, Action::Move(Motion::Left));
        act(app, id, Action::Move(Motion::Right));
    }

    #[test]
    fn a_file_without_a_server_has_the_same_word_shaded() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("a.txt");
        std::fs::write(&a, "point.x = 1;\nlet points = point;\npoint.y = x + 2;\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &a);
        assert_eq!(shaded(&mut app, id), [], "nothing until the cursor moves");

        // In `point` of `point.x`: each `point` standing alone, not `points`.
        click(&mut app, id, at(0, 2));
        assert_eq!(shaded(&mut app, id), [(0, 0, 5), (1, 13, 18), (2, 0, 5)]);
        // On the field: that name.
        click(&mut app, id, at(0, 6));
        assert_eq!(shaded(&mut app, id), [(0, 6, 7), (2, 10, 11)]);

        // A double-click selects the name: still shaded.
        click(&mut app, id, at(1, 6));
        act(&mut app, id, Action::SelectWord);
        assert_eq!(app.text_mut(id).unwrap().content.selection().as_deref(), Some("points"));
        assert_eq!(shaded(&mut app, id), [(1, 4, 10)]);
        // More than the name selected: nothing.
        act(&mut app, id, Action::SelectLine);
        assert_eq!(shaded(&mut app, id), []);

        // Off any name, or on a number: nothing.
        click(&mut app, id, at(0, 9));
        assert_eq!(shaded(&mut app, id), []);
        click(&mut app, id, at(2, 14));
        assert_eq!(shaded(&mut app, id), []);

        // Typing makes what was found out of date: not shown, and not looked
        // for again until the cursor moves.
        click(&mut app, id, at(0, 1));
        assert_eq!(shaded(&mut app, id).len(), 3);
        act(&mut app, id, Action::Edit(Edit::Insert('s')));
        assert_eq!(shaded(&mut app, id), []);
        act(&mut app, id, Action::Move(Motion::Left));
        assert_eq!(shaded(&mut app, id), [(0, 0, 6)], "`psoint` is one of a kind");
    }

    #[test]
    fn a_servers_answer_shows_while_the_cursor_is_on_the_name_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("a.txt");
        std::fs::write(&a, "let total = 1;\nprint(total);\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &a);
        app.text_mut(id).unwrap().content.set_cursor(at(1, 8));
        let version = app.text_mut(id).unwrap().version;
        let found = vec![
            Found { start: (0, 4), end: (0, 9), write: true },
            Found { start: (1, 6), end: (1, 11), write: false },
        ];
        app.occurrences_answered(id, at(1, 6), version, Some(found.clone()));
        assert_eq!(shaded(&mut app, id), [(0, 4, 9), (1, 6, 11)]);
        assert!(app.text_mut(id).unwrap().occurrences_now()[0].write);

        // Moving to the other place it names keeps them; to another name
        // looks again (here: the same word, as no server answers).
        click(&mut app, id, at(0, 5));
        assert_eq!(shaded(&mut app, id), [(0, 4, 9), (1, 6, 11)]);
        assert!(app.text_mut(id).unwrap().occurrences_now()[0].write, "still the server's");
        click(&mut app, id, at(1, 2));
        assert_eq!(shaded(&mut app, id), [(1, 0, 5)]);

        // An answer about a name the cursor has left, about an earlier text,
        // or none at all, shows nothing.
        app.occurrences_answered(id, at(1, 6), version, Some(found.clone()));
        assert_eq!(shaded(&mut app, id), [(1, 0, 5)]);
        app.text_mut(id).unwrap().content.set_cursor(at(1, 8));
        app.occurrences_answered(id, at(1, 6), version, None);
        assert_eq!(shaded(&mut app, id), [(1, 0, 5)]);
        act(&mut app, id, Action::Edit(Edit::Insert('x')));
        app.occurrences_answered(id, at(1, 6), version, Some(found));
        assert_eq!(shaded(&mut app, id), []);
    }

    #[test]
    fn what_a_server_finds_over_lines_is_shaded_line_by_line() {
        let content = Content::with_text("ab\ncdef\ngh");
        let found =
            [Found { start: (0, 1), end: (2, 1), write: false }, Found { start: (1, 1), end: (1, 1), write: true }];
        let rows: Vec<_> = by_line(&found, &content).into_iter().map(|o| (o.line, o.columns)).collect();
        assert_eq!(rows, [(0, 1..2), (1, 0..4), (2, 0..1)]);
    }
}
