//! Usages in the built-in editor: what refers to the name at the cursor, as
//! the file's language server finds it. The server names places; the line
//! of each is read (from the files open here as they are here, from disk
//! otherwise), and they show where the settings say, as Neovim's do: in a
//! list under the file, in a popup at the cursor, or in the right panel
//! (`crate::usages` holds and draws them).

use std::collections::{HashMap, HashSet};

use iced::Task;
use iced::widget::text_editor::Position;
use termroost_core::lsp::client::{Location, path_key};
use termroost_core::lsp::usages::{self, Usages, View};

use super::code::PopupAt;
use super::language::{text_of, word_at};
use super::menu::{Popup, PopupKind};
use super::{DocId, DocKind, EditorMsg};
use crate::app::{App, Message};

impl App {
    /// The server of file `id` listed the `places` that refer to what is at
    /// `at`, where that was `asked` of the text at `version`: their lines
    /// are read, on a thread.
    pub(super) fn usages_answered(
        &mut self,
        id: DocId,
        at: Position,
        asked: u64,
        version: u64,
        places: Vec<Location>,
    ) -> Task<Message> {
        // Asked about something else since.
        if asked != self.lsp.usages_asked {
            return Task::none();
        }
        // The server counted places in the text as it was then: the lines
        // there now may be others.
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        if doc.version != version {
            self.lsp.note = Some((id, "Usages not listed: the text changed meanwhile.".into()));
            return Task::none();
        }
        let word = word_at(&doc.content, at).map(|(_, word)| word).unwrap_or_default();
        if places.is_empty() {
            self.lsp.note = Some((id, self.nothing_found(id, "No usages found.")));
            // The panel would go on showing the name asked about before.
            if self.prefs.usages == View::Panel {
                return self.usages_read(id, at, asked, Usages { symbol: word, usages: Vec::new() }, places);
            }
            return Task::none();
        }
        // The files open here as they are here, saved or not: the server
        // counted in those.
        let wanted: HashSet<String> = places.iter().map(|place| path_key(&place.path)).collect();
        let open: HashMap<String, String> = self
            .editors
            .iter()
            .filter(|(tab, _)| !self.core.tab_machine(**tab).is_remote())
            .flat_map(|(_, files)| &files.open)
            .filter_map(|doc| match &doc.kind {
                DocKind::Text(text) => Some((path_key(&doc.path), text)),
                _ => None,
            })
            .filter(|(key, _)| wanted.contains(key))
            .map(|(key, text)| (key, text_of(text)))
            .collect();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let usages = usages::of_places(&word, &places, &open);
            let _ = tx.send_blocking((usages, places));
        });
        Task::perform(async move { rx.recv().await.ok() }, move |read| match read {
            Some((usages, places)) => Message::Editor(EditorMsg::UsagesRead { doc: id, at, asked, usages, places }),
            None => Message::Noop,
        })
    }

    /// The usages asked for in file `id` are ready to show.
    pub(super) fn usages_read(
        &mut self,
        id: DocId,
        at: Position,
        asked: u64,
        usages: Usages,
        places: Vec<Location>,
    ) -> Task<Message> {
        if asked != self.lsp.usages_asked {
            return Task::none();
        }
        // A file closed meanwhile asks for nothing any more.
        let Some((tab, doc)) = self.doc(id) else { return Task::none() };
        let file = path_key(&doc.path);
        let Some(text) = self.text_mut(id) else { return Task::none() };
        let line = text.content.line(at.line).map(|line| line.text.into_owned()).unwrap_or_default();
        // A popup at a place the cursor has left since isn't shown there.
        let still_there = text.content.cursor().position == at;
        // The one they were asked from, where the others are seen from: the
        // one the cursor was in, of those on its line.
        let on_line = |place: &Location| place.range.start.line as usize == at.line && path_key(&place.path) == file;
        let holds = |place: &Location| {
            let column = |character| place.encoding.column(&line, character);
            (column(place.range.start.character)..=column(place.range.end.character)).contains(&at.column)
        };
        let here = places.iter().position(|place| on_line(place) && holds(place));
        let here = here.or_else(|| places.iter().position(on_line));
        let showing = self.on_screen(id);
        // Nor over something else that floats there by now: a name being
        // typed, the menu.
        let free = self.editor_popup.as_ref().is_none_or(|popup| matches!(popup.kind, PopupKind::Usages));
        let over = (still_there && free).then_some(Popup { doc: id, at: PopupAt::Text(at), kind: PopupKind::Usages });
        self.list_usages(tab, usages, places, here, over, showing)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use termroost_core::lsp::client::{Encoding, Pos, Range};

    use super::super::tests::{app_with_a_project, arrive, open};
    use super::*;
    use crate::keymap::Action;
    use crate::side_panel::SideTab;
    use crate::usages::{By, UsagesMsg};

    /// A place a server names: on `line`, the characters `from..to`.
    fn place(path: &Path, line: u32, from: u32, to: u32) -> Location {
        let range = Range { start: Pos { line, character: from }, end: Pos { line, character: to } };
        Location { path: path.to_path_buf(), range, encoding: Encoding::Utf16 }
    }

    /// A project with two files that use `total`, the first open with its
    /// cursor on the name in its second line.
    fn project(dir: &Path) -> (App, DocId, [std::path::PathBuf; 2], Vec<Location>) {
        let root = dir.join("project");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let (a, b) = (root.join("a.txt"), root.join("src").join("b.txt"));
        std::fs::write(&a, "let total = 1;\n    total += 2;\n").unwrap();
        std::fs::write(&b, "first\nsecond\nprint(lét, total);\n").unwrap();
        let mut app = app_with_a_project(dir, &root);
        let id = open(&mut app, &a);
        app.text_mut(id).unwrap().content.set_cursor(Position { line: 1, column: 6 });
        let places = vec![place(&a, 0, 4, 9), place(&a, 1, 4, 9), place(&b, 2, 11, 16)];
        (app, id, [a, b], places)
    }

    /// The server's answer to what was asked last, and the lines read for
    /// it (which a task brings, and tests run none).
    fn answer(app: &mut App, id: DocId, places: Vec<Location>) {
        let (at, version) = (app.text_mut(id).unwrap().content.cursor().position, app.text_mut(id).unwrap().version);
        let asked = app.lsp.usages_asked;
        let _ = app.usages_answered(id, at, asked, version, places.clone());
        if !places.is_empty() {
            let usages = usages::of_places("total", &places, &HashMap::new());
            let _ = app.update(Message::Editor(EditorMsg::UsagesRead { doc: id, at, asked, usages, places }));
        }
    }

    fn listed(app: &App) -> Option<&crate::usages::Listed> {
        app.usages.get(&app.active_tab_id().unwrap())
    }

    #[test]
    fn usages_list_under_the_file_and_stay_there() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id, [_, b], places) = project(dir.path());
        assert_eq!(app.prefs.usages, View::List, "where they show unless the settings say otherwise");
        // No server in these tests: asking is refused, and said so.
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        assert_eq!(app.lsp.note, Some((id, "No language server for this file.".to_owned())));
        assert_eq!(app.lsp.usages_asked, 1);
        assert!(app.usages_below().is_none());

        answer(&mut app, id, places);
        let list = listed(&app).unwrap();
        assert!(list.below && matches!(&list.by, By::Builtin(places) if places.len() == 3));
        assert_eq!(list.usages.symbol, "total");
        assert_eq!(list.at, Some(1), "the one asked from");
        assert_eq!(list.usages.usages[2].around_name(), ("print(lét, ", "total", ");"));
        assert!(app.usages_below().is_some());
        assert!(app.editor_popup.is_none() && !app.usages_in_panel(), "nowhere else");

        // Going to one in another file opens it, with the cursor on the
        // name (é is one of the server's characters, and two bytes); the
        // list is under that file too, and the way back is kept.
        let _ = app.update(Message::Usages(UsagesMsg::GoTo(2)));
        assert_eq!(arrive(&mut app, 2), (b, Position { line: 2, column: 12 }));
        assert_eq!(listed(&app).unwrap().at, Some(2));
        assert!(app.usages_below().is_some());
        assert!(app.lsp.can_go_back());
        let _ = app.update(Message::Usages(UsagesMsg::GoTo(9)));
        assert_eq!(listed(&app).unwrap().at, Some(2), "no such usage");

        // Closed: gone until usages are asked for again.
        let _ = app.update(Message::Usages(UsagesMsg::Close));
        assert!(app.usages_below().is_none());
        assert!(listed(&app).is_some_and(|list| !list.below));
    }

    #[test]
    fn usages_pop_up_at_the_cursor_to_pick_one() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id, [a, _], places) = project(dir.path());
        let _ = app.update(Message::Usages(UsagesMsg::Show(View::Popup)));
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        answer(&mut app, id, places.clone());
        let at = Position { line: 1, column: 6 };
        assert!(matches!(
            &app.editor_popup,
            Some(Popup { doc, at: PopupAt::Text(over), kind: PopupKind::Usages }) if *doc == id && *over == at
        ));
        assert!(app.picking_usage(id) && app.usages_popup().is_some());
        assert!(app.usages_below().is_none(), "not under the file as well");

        // Up and down the list, around its ends.
        let step = |app: &mut App, back| {
            let _ = app.update(Message::Usages(UsagesMsg::Step { back }));
            listed(app).unwrap().at
        };
        assert_eq!(step(&mut app, false), Some(2));
        assert_eq!(step(&mut app, false), Some(0));
        assert_eq!(step(&mut app, true), Some(2));
        assert_eq!(step(&mut app, true), Some(1));
        assert_eq!(step(&mut app, true), Some(0));
        // To the one picked: the popup closes.
        let _ = app.update(Message::Usages(UsagesMsg::GoToPicked));
        assert!(app.editor_popup.is_none());
        assert_eq!(arrive(&mut app, 0), (a, Position { line: 0, column: 4 }));
        assert_eq!(step(&mut app, false), Some(0), "no popup, nothing to step through");

        // Escape closes it; and it isn't shown at a place the cursor left.
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        answer(&mut app, id, places.clone());
        assert!(app.picking_usage(id));
        let _ = app.update(Message::Escape);
        assert!(app.editor_popup.is_none());
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        let (asked, was) = (app.lsp.usages_asked, app.text_mut(id).unwrap().content.cursor().position);
        app.text_mut(id).unwrap().content.set_cursor(Position { line: 1, column: 0 });
        let usages = usages::of_places("total", &places, &HashMap::new());
        let _ = app.update(Message::Editor(EditorMsg::UsagesRead { doc: id, at: was, asked, usages, places }));
        assert!(app.editor_popup.is_none());
    }

    #[test]
    fn usages_list_in_the_right_panel() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id, [_, b], places) = project(dir.path());
        let _ = app.update(Message::ClosePanel);
        let _ = app.update(Message::Usages(UsagesMsg::Show(View::Panel)));
        assert!(app.usages_in_panel(), "the built-in editor lists them there");
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        answer(&mut app, id, places.clone());
        assert!(listed(&app).is_some_and(|list| !list.below && list.usages.usages.len() == 3));
        // The panel turns to them once the widgets have said where the
        // keyboard is (a task asks them, and tests run none): not while it
        // is in something else, a note say.
        assert!(!app.prefs.panel_open);
        let _ = app.update(Message::Usages(UsagesMsg::Turn { elsewhere: true }));
        assert!(!app.prefs.panel_open);
        let _ = app.update(Message::Usages(UsagesMsg::Turn { elsewhere: false }));
        assert!(app.prefs.panel_open);
        assert_eq!(app.shown_side_tab(), SideTab::Usages);
        assert!(app.usages_below().is_none() && app.editor_popup.is_none());

        let _ = app.update(Message::Usages(UsagesMsg::GoTo(2)));
        assert_eq!(arrive(&mut app, 2), (b, Position { line: 2, column: 12 }));

        // None: said under the text, and the panel no longer names the
        // usages of what was asked about before; it isn't opened for that.
        let _ = app.update(Message::ClosePanel);
        let _ = app.update(Message::Editor(EditorMsg::Show(Some(id))));
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        answer(&mut app, id, Vec::new());
        assert_eq!(app.lsp.note, Some((id, "No usages found.".to_owned())));
        assert!(listed(&app).is_some_and(|list| list.usages.usages.is_empty() && list.usages.symbol == "total"));
        assert!(!app.prefs.panel_open);
    }

    #[test]
    fn an_answer_for_a_text_that_changed_is_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id, _, places) = project(dir.path());
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        let text = app.text_mut(id).unwrap();
        let (at, version, asked) = (text.content.cursor().position, text.version, app.lsp.usages_asked);
        // Typed meanwhile: the server's places are in the text as it was.
        let typed = iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('x'));
        let _ = app.update(Message::Editor(EditorMsg::Action(id, typed)));
        let _ = app.usages_answered(id, at, asked, version, places.clone());
        assert_eq!(app.lsp.note, Some((id, "Usages not listed: the text changed meanwhile.".to_owned())));
        assert!(listed(&app).is_none() && app.usages_below().is_none());
        // Taken back, it is that text again.
        let _ = app.update(Message::Editor(EditorMsg::Undo(id)));
        app.text_mut(id).unwrap().content.set_cursor(at);
        answer(&mut app, id, places);
        assert!(app.usages_below().is_some());
    }

    #[test]
    fn a_popup_leaves_what_floats_there_already() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id, _, places) = project(dir.path());
        let _ = app.update(Message::Usages(UsagesMsg::Show(View::Popup)));
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        // A new name is being typed by the time the answer comes.
        let at = app.text_mut(id).unwrap().content.cursor().position;
        let kind = PopupKind::Rename { at, name: "tot".into(), was: "total".into() };
        app.editor_popup = Some(Popup { doc: id, at: PopupAt::Text(at), kind });
        answer(&mut app, id, places);
        assert!(
            matches!(&app.editor_popup, Some(Popup { kind: PopupKind::Rename { name, .. }, .. }) if name == "tot"),
            "{:?}",
            app.editor_popup
        );
        assert!(!app.picking_usage(id));
    }

    #[test]
    fn the_usage_the_cursor_is_in_is_the_one_asked_from() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("a.txt");
        // The server counts é as one character; it is two bytes.
        std::fs::write(&a, "é = total + total;\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &a);
        let places = vec![place(&a, 0, 4, 9), place(&a, 0, 12, 17)];
        // In the second, at its end, in the first, and in neither: the
        // first of the line then.
        for (column, here) in [(15, Some(1)), (18, Some(1)), (7, Some(0)), (0, Some(0))] {
            app.text_mut(id).unwrap().content.set_cursor(Position { line: 0, column });
            let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
            answer(&mut app, id, places.clone());
            assert_eq!(listed(&app).unwrap().at, here, "column {column}");
        }
    }

    #[test]
    fn late_answers_change_nothing_on_screen() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, id, _, places) = project(dir.path());
        let read = |app: &mut App, asked| {
            let at = Position { line: 1, column: 6 };
            let usages = usages::of_places("total", &places, &HashMap::new());
            let read = EditorMsg::UsagesRead { doc: id, at, asked, usages, places: places.clone() };
            let _ = app.update(Message::Editor(read));
        };
        // Asked twice: the first answer is let go, whenever it comes.
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        read(&mut app, 1);
        let version = app.text_mut(id).unwrap().version;
        let _ = app.usages_answered(id, Position { line: 1, column: 6 }, 1, version, places.clone());
        assert!(listed(&app).is_none());

        // The terminals are on screen by now: no list appears under a file.
        let _ = app.update(Message::Editor(EditorMsg::Show(None)));
        read(&mut app, 2);
        assert!(listed(&app).is_none());
        // For the panel they are kept, to be looked at there; it doesn't open.
        let _ = app.update(Message::ClosePanel);
        let _ = app.update(Message::Usages(UsagesMsg::Show(View::Panel)));
        read(&mut app, 2);
        assert!(listed(&app).is_some() && !app.prefs.panel_open);

        // None found, where they list under the file: only said.
        let _ = app.update(Message::Usages(UsagesMsg::Show(View::List)));
        let _ = app.update(Message::Editor(EditorMsg::Show(Some(id))));
        let _ = app.update(Message::Editor(EditorMsg::Run(id, Action::ShowUsages)));
        answer(&mut app, id, Vec::new());
        assert_eq!(app.lsp.note, Some((id, "No usages found.".to_owned())));
        assert!(app.usages_below().is_none());

        // A file that closed meanwhile asks for nothing any more.
        let asked = app.lsp.usages_asked;
        let _ = app.update(Message::Editor(EditorMsg::Close(id)));
        let before = listed(&app).map(|list| list.usages.usages.len());
        read(&mut app, asked);
        assert_eq!(listed(&app).map(|list| list.usages.usages.len()), before);
    }
}
