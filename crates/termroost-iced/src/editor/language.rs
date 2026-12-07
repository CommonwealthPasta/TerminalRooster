//! Language servers in the built-in editor (`termroost_core::lsp::client`):
//! a file's server hears of it when it opens and each time its text
//! changes, and is asked where something is defined. What it answers moves
//! the cursor there, in whatever file that is, and the places left this way
//! can be gone back to.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::text_editor::Position;
use iced::widget::{button, column, container, text};
use iced::{Element, Length, Task};
use termroost_core::lsp::client::{Answer, Encoding, Event, Hub, Incoming, Location, Request, RequestId, Status};

use super::code::PopupAt;
use super::menu::{Popup, PopupKind};
use super::{DocId, DocKind, EditorMsg, OpenFile, TextDoc};
use crate::app::{App, Message};
use crate::theme;

/// What the editor waits to hear from a language server.
#[derive(Clone, Copy, Debug)]
struct Asked {
    /// The file it was asked about.
    doc: DocId,
    what: Waiting,
}

#[derive(Clone, Copy, Debug)]
enum Waiting {
    /// Where what is at the cursor is defined.
    Definition,
}

/// A place the cursor was at, to go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    path: PathBuf,
    line: usize,
    /// In bytes.
    column: usize,
}

/// The editor's side of the language servers.
#[derive(Debug)]
pub struct Lsp {
    pub hub: Hub,
    asked: HashMap<RequestId, Asked>,
    /// Where in its line the cursor of a file goes once it is on the line
    /// (see [`EditorMsg::GoTo`]), as a server counts.
    columns: HashMap<DocId, (u32, Encoding)>,
    /// The places jumped from, oldest first, and where among them the
    /// cursor is: going back steps down, going forward up.
    jumps: Vec<Place>,
    jump_at: usize,
    /// Something to say under the text of a file: what came of what was
    /// asked there.
    pub note: Option<(DocId, String)>,
}

impl Default for Lsp {
    fn default() -> Self {
        Lsp {
            // Tests open files without starting the servers this computer has.
            hub: if cfg!(test) { Hub::idle() } else { Hub::new() },
            asked: HashMap::new(),
            columns: HashMap::new(),
            jumps: Vec::new(),
            jump_at: 0,
            note: None,
        }
    }
}

impl Lsp {
    /// The byte of `line` the cursor of file `id` goes to, if a server
    /// named one: asked once, when the cursor gets to the line.
    pub(super) fn take_column(&mut self, id: DocId, line: &str) -> Option<usize> {
        self.columns.remove(&id).map(|(character, encoding)| encoding.column(line, character))
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.jump_at > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.jump_at + 1 < self.jumps.len()
    }

    /// A file closed: nothing waits for it any more.
    pub(super) fn forget(&mut self, id: DocId) {
        self.columns.remove(&id);
        self.asked.retain(|_, asked| asked.doc != id);
        if self.note.as_ref().is_some_and(|(doc, _)| *doc == id) {
            self.note = None;
        }
    }
}

/// The text of a file as its server gets it: its lines, each ended the
/// same way.
fn text_of(doc: &TextDoc) -> String {
    doc.content.lines().map(|line| line.text).collect::<Vec<_>>().join("\n")
}

impl App {
    /// Whether a file of the built-in editor has a server that answers.
    pub(super) fn lsp_ready(&self, path: &Path) -> bool {
        matches!(self.lsp.hub.status(path), Status::Ready(_) | Status::Busy(..))
    }

    /// A file was read into the built-in editor: its language's server
    /// hears of it. Where that isn't installed, whether it can be is looked
    /// at, to offer it.
    pub(super) fn lsp_open(&mut self, id: DocId) -> Task<Message> {
        let Some(OpenFile { path, kind: DocKind::Text(doc), .. }) = self.doc_mut(id) else { return Task::none() };
        let path = path.clone();
        doc.synced = Some(doc.version);
        let text = text_of(doc);
        self.lsp.hub.open(&path, text);
        match self.lsp.hub.missing(&path) {
            Some(package) => self.languages_wanted(&[package]),
            None => Task::none(),
        }
    }

    /// Whether the text of a file changed since its server last heard.
    pub(crate) fn lsp_stale(&self) -> bool {
        self.lsp.hub.is_running()
            && self.editors.values().flat_map(|f| &f.open).any(|d| match &d.kind {
                DocKind::Text(t) => t.synced.is_some_and(|synced| synced != t.version),
                _ => false,
            })
    }

    /// Tells the servers of the text of every file that changed since they
    /// last heard.
    pub(super) fn lsp_sync(&mut self) {
        let stale: Vec<DocId> = self
            .editors
            .values()
            .flat_map(|f| &f.open)
            .filter(|d| matches!(&d.kind, DocKind::Text(t) if t.synced.is_some_and(|synced| synced != t.version)))
            .map(|d| d.id)
            .collect();
        for id in stale {
            self.lsp_sync_doc(id);
        }
    }

    /// Tells a file's server of its text as it is now.
    fn lsp_sync_doc(&mut self, id: DocId) {
        let Some(OpenFile { path, kind: DocKind::Text(doc), .. }) = self.doc_mut(id) else { return };
        if doc.synced.is_none_or(|synced| synced == doc.version) {
            return;
        }
        doc.synced = Some(doc.version);
        let (path, text) = (path.clone(), text_of(doc));
        self.lsp.hub.change(&path, text);
    }

    /// A file of the built-in editor closed: its server hears, unless the
    /// file is open in another session too.
    pub(super) fn lsp_close(&mut self, path: &Path) {
        let still_open =
            self.editors.values().flat_map(|f| &f.open).any(|d| matches!(d.kind, DocKind::Text(_)) && d.path == path);
        if !still_open {
            self.lsp.hub.close(path);
        }
    }

    /// A file was written: its server hears (some check a project then).
    pub(super) fn lsp_saved(&mut self, id: DocId) {
        self.lsp_sync_doc(id);
        if let Some((_, doc)) = self.doc(id) {
            let path = doc.path.clone();
            self.lsp.hub.saved(&path);
        }
    }

    /// Asks the server of a file something, once it has heard of the text
    /// as it is. Why not, if it can't be asked, is said under the text.
    fn lsp_ask(&mut self, id: DocId, request: Request, what: Waiting) {
        self.lsp_sync_doc(id);
        let Some((_, doc)) = self.doc(id) else { return };
        let path = doc.path.clone();
        match self.lsp.hub.request(&path, request) {
            Ok(asked) => {
                self.lsp.asked.insert(asked, Asked { doc: id, what });
            }
            Err(refused) => self.lsp.note = Some((id, format!("{refused}."))),
        }
    }

    /// Where the cursor of a file in the built-in editor is.
    fn cursor_of(&mut self, id: DocId) -> Option<Position> {
        self.text_mut(id).map(|doc| doc.content.cursor().position)
    }

    /// Asks where what is at the cursor of a file is defined; the cursor
    /// goes there when the answer comes.
    pub(super) fn go_to_definition(&mut self, id: DocId) -> Task<Message> {
        if let Some(at) = self.cursor_of(id) {
            self.lsp_ask(id, Request::Definition((at.line, at.column)), Waiting::Definition);
        }
        Task::none()
    }

    /// A message from a language server: what it answers, finds or says.
    pub(super) fn lsp_incoming(&mut self, incoming: Incoming) -> Task<Message> {
        let mut tasks = Vec::new();
        for event in self.lsp.hub.handle(incoming) {
            match event {
                Event::Answered { id, answer } => {
                    if let Some(asked) = self.lsp.asked.remove(&id) {
                        tasks.push(self.lsp_answered(asked, answer));
                    }
                }
                Event::Said { server, message, error: true } => self.lsp_say(format!("{server}: {message}")),
                Event::Stopped { server, .. } => self.lsp_say(format!("{server} stopped.")),
                Event::Said { .. } | Event::Diagnostics { .. } | Event::Changed => {}
            }
        }
        Task::batch(tasks)
    }

    /// Says something under the text of the file on screen.
    fn lsp_say(&mut self, what: String) {
        if let Some(doc) = self.shown_doc().filter(|d| matches!(d.kind, DocKind::Text(_))) {
            self.lsp.note = Some((doc.id, what));
        }
    }

    /// A server answered what it was asked about a file.
    fn lsp_answered(&mut self, asked: Asked, answer: Result<Answer, String>) -> Task<Message> {
        let id = asked.doc;
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) => {
                self.lsp.note = Some((id, why));
                return Task::none();
            }
        };
        match (asked.what, answer) {
            (Waiting::Definition, Answer::Definition(mut places)) => match places.len() {
                0 => {
                    let note = self.nothing_found(id, "No definition found.");
                    self.lsp.note = Some((id, note));
                    Task::none()
                }
                1 => self.jump_to(id, places.remove(0)),
                // Several (parts of one class, say): which one is picked.
                _ => {
                    let Some(at) = self.cursor_of(id) else { return Task::none() };
                    self.editor_popup = Some(Popup { doc: id, at: PopupAt::Text(at), kind: PopupKind::Places(places) });
                    Task::none()
                }
            },
            // An answer of another kind than was asked for: none at all.
            _ => Task::none(),
        }
    }

    /// What to say when a file's server had no answer: `nothing`, and that
    /// it is still busy, if it is. A server that hasn't taken in a project
    /// yet knows little of it.
    fn nothing_found(&self, id: DocId, nothing: &str) -> String {
        let status = self.doc(id).map(|(_, doc)| self.lsp.hub.status(&doc.path));
        match status {
            Some(Status::Busy(server, what)) => format!("{nothing} {server} is still busy ({what})."),
            _ => nothing.to_owned(),
        }
    }

    /// Where the cursor of file `id` is, as a place to come back to.
    fn cursor_place(&mut self, id: DocId) -> Option<Place> {
        let at = self.cursor_of(id)?;
        let path = self.doc(id)?.1.path.clone();
        Some(Place { path, line: at.line, column: at.column })
    }

    /// Moves the cursor from file `from` to `place` in some file, opening
    /// it if need be, and keeps where it was to go back to.
    pub(super) fn jump_to(&mut self, from: DocId, place: Location) -> Task<Message> {
        self.editor_popup = None;
        if let Some(here) = self.cursor_place(from) {
            // What could be gone forward to is another way now.
            self.lsp.jumps.truncate(self.lsp.jump_at);
            self.lsp.jumps.push(here);
            self.lsp.jump_at = self.lsp.jumps.len();
        }
        let start = place.range.start;
        self.open_at_column(place.path, start.line as usize, (start.character, place.encoding))
    }

    /// Opens a file with the cursor on `line` (from 0), at `column` of it.
    fn open_at_column(&mut self, path: PathBuf, line: usize, column: (u32, Encoding)) -> Task<Message> {
        let line_number = u32::try_from(line + 1).unwrap_or(u32::MAX);
        let opened = self.open_file_at(path, Some(line_number));
        // The file is on screen now, read or not: its cursor gets the column
        // when it gets to the line.
        if let Some(id) = self.session_files().and_then(|f| f.shown) {
            self.lsp.columns.insert(id, column);
        }
        opened
    }

    /// Goes back to where the cursor was before the last jump, or forward
    /// again to where it was gone back from.
    pub(super) fn go_back(&mut self, id: DocId, forward: bool) -> Task<Message> {
        let lsp = &self.lsp;
        if !(if forward { lsp.can_go_forward() } else { lsp.can_go_back() }) {
            return Task::none();
        }
        // The place gone back from is one to go forward to.
        if !forward
            && self.lsp.jump_at == self.lsp.jumps.len()
            && let Some(here) = self.cursor_place(id)
        {
            self.lsp.jumps.push(here);
        }
        self.lsp.jump_at = if forward { self.lsp.jump_at + 1 } else { self.lsp.jump_at - 1 };
        let Some(place) = self.lsp.jumps.get(self.lsp.jump_at).cloned() else { return Task::none() };
        let column = u32::try_from(place.column).unwrap_or(u32::MAX);
        self.open_at_column(place.path, place.line, (column, Encoding::Utf8))
    }

    /// Where a file's language support stands, for the line under its text:
    /// nothing for a file no server knows, or one that is ready.
    pub(super) fn lsp_status(&self, path: &Path) -> Option<String> {
        match self.lsp.hub.status(path) {
            Status::None | Status::NotInstalled(_) => None,
            Status::Starting(server) => Some(format!("Starting {server}…")),
            Status::Ready(server) => Some(server.to_owned()),
            Status::Busy(server, what) => Some(format!("{server}: {what}")),
            Status::Stopped(server) => Some(format!("{server} stopped")),
        }
    }

    /// The places something is defined at, to pick one of.
    pub(super) fn places_menu<'a>(&'a self, id: DocId, places: &'a [Location]) -> Element<'a, Message> {
        let mut items = column![];
        for (index, place) in places.iter().enumerate() {
            let label = format!("{}:{}", self.doc_label(&place.path), place.range.start.line + 1);
            items = items.push(
                button(text(label).size(13).wrapping(text::Wrapping::None))
                    .width(Length::Fill)
                    .padding([5, 10])
                    .style(theme::row_button)
                    .on_press(Message::Editor(EditorMsg::JumpTo(id, index))),
            );
        }
        container(items).padding(4).width(360).style(theme::menu).into()
    }
}

#[cfg(test)]
mod tests {
    use termroost_core::lsp::client::{Pos, Range};

    use super::super::tests::{app_with_a_project, open};
    use super::super::{GoStep, disk};
    use super::*;

    /// A place a server names: `line`, from `character` on.
    fn place(path: &Path, line: u32, character: u32) -> Location {
        let range = Range { start: Pos { line, character }, end: Pos { line, character: character + 1 } };
        Location { path: path.to_path_buf(), range, encoding: Encoding::Utf16 }
    }

    /// The file on screen once it is read and its cursor has gone to `line`
    /// (which tests have to name: the steps there are sent as tasks, and
    /// tests run none), a step at a time as the editor lays out each.
    fn arrive(app: &mut App, line: usize) -> (PathBuf, Position) {
        let shown = app.shown_doc().unwrap();
        let (id, path) = (shown.id, shown.path.clone());
        if matches!(shown.kind, DocKind::Loading) {
            assert_eq!(app.go_to.get(&id), Some(&(line as u32 + 1)), "the line waits for the file to be read");
            let _ = app.update(Message::Editor(EditorMsg::Loaded(id, disk::read(&path))));
        }
        for step in [GoStep::Past, GoStep::Above, GoStep::On] {
            let _ = app.update(Message::Editor(EditorMsg::GoTo(id, line, step)));
        }
        (path, app.text_mut(id).unwrap().content.cursor().position)
    }

    #[test]
    fn the_cursor_goes_to_a_definition_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let (a, b) = (root.join("a.txt"), root.join("b.txt"));
        std::fs::write(&a, "one\ntwo\nthree\n").unwrap();
        std::fs::write(&b, "first\n    lét x = 1;\nlast\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &a);
        app.text_mut(id).unwrap().content.set_cursor(Position { line: 2, column: 3 });
        let asked = Asked { doc: id, what: Waiting::Definition };

        // Nothing there: said under the text, and the cursor stays.
        let _ = app.lsp_answered(asked, Ok(Answer::Definition(vec![])));
        assert_eq!(app.lsp.note, Some((id, "No definition found.".to_owned())));
        assert!(!app.lsp.can_go_back());
        let _ = app.lsp_answered(asked, Err("no such thing".into()));
        assert_eq!(app.lsp.note, Some((id, "no such thing".to_owned())));

        // In another file: it opens, with the cursor on the character the
        // server counted to (é is one of its characters, and two bytes).
        let _ = app.lsp_answered(asked, Ok(Answer::Definition(vec![place(&b, 1, 8)])));
        assert_eq!(arrive(&mut app, 1), (b.clone(), Position { line: 1, column: 9 }));
        assert!(app.lsp.can_go_back() && !app.lsp.can_go_forward());

        let there = app.shown_doc().unwrap().id;
        let _ = app.update(Message::Editor(EditorMsg::Run(there, crate::keymap::Action::GoBack)));
        assert_eq!(arrive(&mut app, 2), (a.clone(), Position { line: 2, column: 3 }));
        assert!(!app.lsp.can_go_back() && app.lsp.can_go_forward());
        let _ = app.update(Message::Editor(EditorMsg::Run(id, crate::keymap::Action::GoForward)));
        assert_eq!(arrive(&mut app, 1), (b.clone(), Position { line: 1, column: 9 }));
        assert!(!app.lsp.can_go_forward());

        // In the same file: no other is opened.
        let _ = app.lsp_answered(
            Asked { doc: there, what: Waiting::Definition },
            Ok(Answer::Definition(vec![place(&b, 2, 2)])),
        );
        assert_eq!(arrive(&mut app, 2), (b.clone(), Position { line: 2, column: 2 }));
        assert_eq!(app.session_files().unwrap().open.len(), 2);
    }

    #[test]
    fn one_of_several_definitions_is_picked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("a.txt");
        std::fs::write(&a, "one\ntwo\nthree\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &a);
        let places = vec![place(&a, 0, 1), place(&a, 2, 4)];
        let _ = app.lsp_answered(Asked { doc: id, what: Waiting::Definition }, Ok(Answer::Definition(places)));
        assert!(matches!(&app.editor_popup, Some(Popup { kind: PopupKind::Places(places), .. }) if places.len() == 2));
        assert_eq!(app.text_mut(id).unwrap().content.cursor().position, Position { line: 0, column: 0 }, "not yet");

        let _ = app.update(Message::Editor(EditorMsg::JumpTo(id, 1)));
        assert!(app.editor_popup.is_none());
        assert_eq!(arrive(&mut app, 2), (a, Position { line: 2, column: 4 }));
    }

    #[test]
    fn a_file_no_server_knows_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("a.rs"), "fn main() {}\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let text = open(&mut app, &root.join("a.txt"));
        let _ = app.update(Message::Editor(EditorMsg::Run(text, crate::keymap::Action::GoToDefinition)));
        assert_eq!(app.lsp.note, Some((text, "No language server for this file.".to_owned())));
        assert!(!app.lsp_ready(&root.join("a.txt")));
        assert_eq!(app.lsp_status(&root.join("a.txt")), None);

        // Rust, with no rust-analyzer (as in these tests): its support can be installed.
        let rust = open(&mut app, &root.join("a.rs"));
        let _ = app.update(Message::Editor(EditorMsg::Run(rust, crate::keymap::Action::GoToDefinition)));
        assert_eq!(app.lsp.note, Some((rust, "Rust support isn't installed.".to_owned())));
        assert!(app.lsp.hub.missing(&root.join("a.rs")).is_some());
        assert!(!app.lsp.hub.is_running());
    }
}
