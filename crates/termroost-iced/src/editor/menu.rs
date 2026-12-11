//! What floats over the text of a file in the built-in editor: the menu a
//! right-click opens (or its shortcut, at the cursor), with what can be
//! done there.

use std::sync::Arc;

use iced::widget::text_editor::{self, Edit, Position};
use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Length, Task, Theme};
use termroost_core::lsp::client::Location;

use super::code::{Pointed, PopupAt};
use super::{DocId, EditorMsg, TextDoc};
use crate::app::{App, Dialog, Message, ShortcutEdit};
use crate::keymap::Action;
use crate::theme::{self, MONO, TEXT_SM};
use crate::ui;

/// Widget id of the box a symbol's new name is typed in.
pub const RENAME_INPUT: &str = "editor-rename";

/// Width of the editor's menu.
const MENU_WIDTH: f32 = 250.0;

/// Something floating over the text of a file.
#[derive(Clone, Debug)]
pub struct Popup {
    pub doc: DocId,
    pub at: PopupAt,
    pub kind: PopupKind,
}

#[derive(Clone, Debug)]
pub enum PopupKind {
    Completion(super::completion::Suggestions),
    /// What can be done at the cursor, or with the selection.
    Menu,
    /// The places something is defined at, to pick one.
    Places(Vec<Location>),
    /// What refers to what is at the cursor, to pick one: the usages the
    /// session last listed (see `crate::usages`).
    Usages,
    /// What a language server says of what is at the cursor: its type and
    /// its documentation, as Markdown.
    Info(String),
    /// A new name for what is at `at`, being typed; it `was` called that.
    Rename {
        at: Position,
        name: String,
        was: String,
    },
}

impl App {
    /// Closes what floats over the editor, if anything does.
    pub(crate) fn close_editor_popup(&mut self) -> bool {
        self.editor_popup.take().is_some()
    }

    /// The text of a file was right-clicked: its menu opens there. The
    /// cursor goes there too, unless what was clicked is selected: the menu
    /// is about the selection then.
    pub(super) fn editor_right_press(&mut self, id: DocId, pointed: Pointed) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        if !pointed.in_selection {
            doc.history.close_step();
            doc.content.set_cursor(pointed.position);
            self.follow_cursor(id);
        }
        self.strip_menu = None;
        self.editor_popup = Some(Popup { doc: id, at: PopupAt::Pointer, kind: PopupKind::Menu });
        Task::none()
    }

    /// Does one of the editor's own actions (those of `keymap`'s editor
    /// scope) in a file, from its menu or a shortcut.
    pub(super) fn run_editor_action(&mut self, id: DocId, action: Action) -> Task<Message> {
        self.editor_popup = None;
        let act = |app: &mut App, action| app.update_editor(EditorMsg::Action(id, action));
        match action {
            Action::Complete => {
                self.queue_completion(id, None, true);
                Task::none()
            }
            Action::EditorSave => self.update_editor(EditorMsg::Save(id)),
            Action::EditorUndo => self.update_editor(EditorMsg::Undo(id)),
            Action::EditorRedo => self.update_editor(EditorMsg::Redo(id)),
            Action::EditorCut | Action::EditorCopy => {
                let Some(selection) = self.text_mut(id).and_then(|doc| doc.content.selection()) else {
                    return Task::none();
                };
                let copied = iced::clipboard::write(selection);
                if action == Action::EditorCopy {
                    return copied;
                }
                Task::batch([copied, act(self, text_editor::Action::Edit(Edit::Delete))])
            }
            Action::EditorPaste => {
                iced::clipboard::read().map(move |text| Message::Editor(EditorMsg::Pasted(id, text)))
            }
            Action::EditorSelectAll => act(self, text_editor::Action::SelectAll),
            Action::EditorFind => self.open_find(id, true),
            Action::FindNext => self.find_step(id, false),
            Action::FindPrevious => self.find_step(id, true),
            Action::GoToDefinition => self.go_to_definition(id),
            Action::ShowUsages => self.show_usages(id),
            Action::GoBack => self.go_back(id, false),
            Action::GoForward => self.go_back(id, true),
            Action::ShowInfo => self.show_info(id),
            Action::RenameSymbol => self.rename_symbol(id),
            Action::FormatFile => self.format_file(id),
            Action::NextProblem => self.step_problem(id, false),
            Action::PrevProblem => self.step_problem(id, true),
            Action::ToggleProblems => self.toggle_problems(),
            Action::EditorMenu => {
                let Some(doc) = self.text_mut(id) else { return Task::none() };
                let at = PopupAt::Text(doc.content.cursor().position);
                self.editor_popup = Some(Popup { doc: id, at, kind: PopupKind::Menu });
                Task::none()
            }
            // The app's own, which don't come here.
            _ => Task::none(),
        }
    }

    /// Text read from the clipboard for a file goes in at its cursor.
    pub(super) fn editor_pasted(&mut self, id: DocId, text: Option<String>) -> Task<Message> {
        match text {
            Some(text) => {
                self.update_editor(EditorMsg::Action(id, text_editor::Action::Edit(Edit::Paste(Arc::new(text)))))
            }
            None => Task::none(),
        }
    }

    /// Opens the dialog of the editor's shortcuts.
    pub(super) fn open_editor_shortcuts(&mut self) -> Task<Message> {
        self.editor_popup = None;
        self.shortcut_edit = ShortcutEdit::default();
        self.dialog = Some(Dialog::EditorShortcuts);
        Task::none()
    }

    /// What floats over the editor of file `id`, and where.
    pub(super) fn editor_popup_view<'a>(
        &'a self,
        id: DocId,
        t: &'a TextDoc,
    ) -> Option<(Element<'a, Message>, PopupAt)> {
        let popup = self.editor_popup.as_ref().filter(|popup| popup.doc == id)?;
        let content = match &popup.kind {
            PopupKind::Completion(list) => self.completion_menu(id, list)?,
            PopupKind::Menu => self.editor_menu(id, t),
            PopupKind::Places(places) => self.places_menu(id, places),
            PopupKind::Usages => self.usages_popup()?,
            PopupKind::Info(said) => super::info::card(said),
            PopupKind::Rename { name, .. } => self.rename_box(name),
        };
        Some((content, popup.at))
    }

    /// The box a symbol's new name is typed in.
    fn rename_box<'a>(&'a self, name: &'a str) -> Element<'a, Message> {
        let input = ui::input("New name", name)
            .id(RENAME_INPUT)
            .font(MONO)
            .on_input(|name| Message::Editor(EditorMsg::RenameInput(name)))
            .on_submit(Message::Editor(EditorMsg::RenameSubmit))
            .width(Length::Fill);
        let hint = text("↵ rename   Esc cancel").size(TEXT_SM).style(ui::muted);
        container(column![input, hint].spacing(6)).padding(8).width(300).style(theme::menu).into()
    }

    /// The editor's menu: each thing that can be done, with its shortcut.
    fn editor_menu<'a>(&'a self, id: DocId, t: &'a TextDoc) -> Element<'a, Message> {
        let selected = t.content.has_selection();
        let item = |label: &'a str, action: Action, on: bool| -> Element<'a, Message> {
            let keys = self.keymap.combos(action).first().map(ToString::to_string).unwrap_or_default();
            let hint = move |t: &Theme| text::Style { color: Some(if on { theme::muted(t) } else { theme::faint(t) }) };
            let line = row![text(label).size(13).width(Length::Fill), text(keys).size(TEXT_SM).style(hint)]
                .spacing(16)
                .align_y(Alignment::Center);
            button(line)
                .width(Length::Fill)
                .padding([5, 10])
                .style(theme::row_button)
                .on_press_maybe(on.then_some(Message::Editor(EditorMsg::Run(id, action))))
                .into()
        };
        let rule = || container(ui::divider()).padding([4, 6]);
        let shortcuts = button(text("Keyboard shortcuts…").size(13))
            .width(Length::Fill)
            .padding([5, 10])
            .style(theme::row_button)
            .on_press(Message::Editor(EditorMsg::Shortcuts));
        // What a language server is asked: only of a file that has one.
        let served = self.doc(id).is_some_and(|(_, doc)| self.lsp_ready(&doc.path));
        let items = column![
            item("Show completions", Action::Complete, true),
            item("Go to definition", Action::GoToDefinition, served),
            item("Show usages", Action::ShowUsages, served),
            item("Show type and docs", Action::ShowInfo, served),
            item("Rename…", Action::RenameSymbol, served),
            item("Format file", Action::FormatFile, served),
            rule(),
            item("Next problem", Action::NextProblem, !t.problems.items.is_empty()),
            item(
                if self.lsp.problems_open { "Hide problems" } else { "Show problems" },
                Action::ToggleProblems,
                served
            ),
            rule(),
            item("Go back", Action::GoBack, self.lsp.can_go_back()),
            item("Go forward", Action::GoForward, self.lsp.can_go_forward()),
            rule(),
            item("Undo", Action::EditorUndo, t.history.can_undo()),
            item("Redo", Action::EditorRedo, t.history.can_redo()),
            rule(),
            item("Cut", Action::EditorCut, selected),
            item("Copy", Action::EditorCopy, selected),
            item("Paste", Action::EditorPaste, true),
            item("Select all", Action::EditorSelectAll, true),
            item("Find…", Action::EditorFind, true),
            rule(),
            shortcuts,
        ];
        container(items).padding(4).width(MENU_WIDTH).style(theme::menu).into()
    }
}

#[cfg(test)]
mod tests {
    use iced::keyboard::key::{Code, Named, Physical};
    use iced::keyboard::{self, Key, Modifiers};
    use iced::widget::text_editor::{Cursor, Position};

    use super::super::tests::{app_with_a_project, open};
    use super::*;

    fn at(line: usize, column: usize) -> Position {
        Position { line, column }
    }

    fn lines(app: &App, id: DocId) -> Vec<String> {
        let Some((_, OpenFile { kind: DocKind::Text(doc), .. })) = app.doc(id) else { panic!("not a text file") };
        doc.content.lines().map(|line| line.text.into_owned()).collect()
    }

    use super::super::{DocKind, OpenFile};

    #[test]
    fn a_right_click_moves_the_cursor_unless_it_is_on_the_selection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &root.join("a.txt"));
        let cursor = |app: &mut App| app.text_mut(id).unwrap().content.cursor();

        let click =
            |position, in_selection| Message::Editor(EditorMsg::RightPress(id, Pointed { position, in_selection }));
        let _ = app.update(click(at(1, 2), false));
        assert_eq!(cursor(&mut app).position, at(1, 2));
        assert!(matches!(&app.editor_popup, Some(Popup { at: PopupAt::Pointer, kind: PopupKind::Menu, .. })));
        let _ = app.update(Message::Escape);
        assert!(app.editor_popup.is_none(), "Escape closes the menu");

        // On the selection, the selection stays for the menu to act on.
        app.text_mut(id).unwrap().content.move_to(Cursor { position: at(2, 5), selection: Some(at(0, 0)) });
        let _ = app.update(click(at(1, 1), true));
        assert_eq!(cursor(&mut app).position, at(2, 5));
        assert!(app.text_mut(id).unwrap().content.has_selection());
        // Off it, the cursor goes where the click was, and nothing is selected.
        let _ = app.update(click(at(0, 1), false));
        assert_eq!(cursor(&mut app).position, at(0, 1));
        assert!(!app.text_mut(id).unwrap().content.has_selection());
    }

    #[test]
    fn the_menu_cuts_pastes_and_selects() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &root.join("a.txt"));
        let run = |action| Message::Editor(EditorMsg::Run(id, action));

        // Nothing selected: nothing is cut.
        let _ = app.update(run(Action::EditorCut));
        assert_eq!(lines(&app, id), ["one", "two", "three"]);

        app.text_mut(id).unwrap().content.move_to(Cursor { position: at(1, 3), selection: Some(at(0, 3)) });
        app.editor_popup = Some(Popup { doc: id, at: PopupAt::Pointer, kind: PopupKind::Menu });
        let _ = app.update(run(Action::EditorCut));
        assert_eq!(lines(&app, id), ["one", "three"]);
        assert!(app.editor_popup.is_none(), "the menu closes once an item is picked");
        // What the clipboard holds goes in at the cursor.
        let _ = app.update(Message::Editor(EditorMsg::Pasted(id, Some("\nTWO".into()))));
        assert_eq!(lines(&app, id), ["one", "TWO", "three"]);
        let _ = app.update(Message::Editor(EditorMsg::Pasted(id, None)));
        assert_eq!(lines(&app, id), ["one", "TWO", "three"], "an empty clipboard");

        let _ = app.update(run(Action::EditorUndo));
        let _ = app.update(run(Action::EditorUndo));
        assert_eq!(lines(&app, id), ["one", "two", "three"], "each is a step to go back");
        let _ = app.update(run(Action::EditorRedo));
        assert_eq!(lines(&app, id), ["one", "three"]);

        let _ = app.update(run(Action::EditorSelectAll));
        assert_eq!(app.text_mut(id).unwrap().content.selection().as_deref(), Some("one\nthree"));

        // Its shortcut opens it at the cursor.
        let _ = app.update(run(Action::EditorMenu));
        let cursor = app.text_mut(id).unwrap().content.cursor().position;
        assert!(matches!(&app.editor_popup, Some(Popup { at: PopupAt::Text(at), .. }) if *at == cursor));
        // Typing closes it.
        let typed = text_editor::Action::Edit(Edit::Insert('x'));
        let _ = app.update(Message::Editor(EditorMsg::Action(id, typed)));
        let DocKind::Text(doc) = &app.shown_doc().unwrap().kind else { panic!("expected text") };
        assert!(app.editor_popup_view(id, doc).is_none(), "typing closes the menu");
    }

    #[test]
    fn the_editors_shortcuts_change_in_their_dialog() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        let mut app = app_with_a_project(dir.path(), &root);
        let id = open(&mut app, &root.join("a.txt"));
        app.editor_popup = Some(Popup { doc: id, at: PopupAt::Pointer, kind: PopupKind::Menu });

        let _ = app.update(Message::Editor(EditorMsg::Shortcuts));
        assert!(matches!(app.dialog, Some(Dialog::EditorShortcuts)));
        assert!(app.editor_popup.is_none());

        let press = |key: Named, code: Code| {
            Message::Key(keyboard::Event::KeyPressed {
                key: Key::Named(key),
                modified_key: Key::Named(key),
                physical_key: Physical::Code(code),
                location: keyboard::Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat: false,
            })
        };
        let _ = app.update(Message::RecordShortcut(Some(Action::EditorSave)));
        // Escape stops waiting for keys; the dialog stays.
        let _ = app.update(Message::Escape);
        assert!(app.shortcut_edit.recording.is_none());
        assert!(matches!(app.dialog, Some(Dialog::EditorShortcuts)));

        let _ = app.update(Message::RecordShortcut(Some(Action::EditorSave)));
        let _ = app.update(press(Named::F9, Code::F9));
        assert!(app.shortcut_edit.recording.is_none());
        let f9 = crate::keymap::Combo::parse("F9").unwrap();
        assert!(app.keymap.combos(Action::EditorSave).contains(&f9));
        assert_eq!(app.keymap.owner(crate::keymap::Scope::App, &f9), None, "only in the editor");

        let _ = app.update(Message::Escape);
        assert!(app.dialog.is_none());
    }
}
