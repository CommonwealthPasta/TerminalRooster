use super::*;
use iced::advanced::{InputMethod, clipboard, renderer::Headless, widget};
use iced::{Event, Point, Renderer, Theme};
use iced_test::futures::futures::{StreamExt, executor::block_on};
use iced_test::runtime::{self, UserInterface, user_interface};
use iced_test::{Selector, simulator};
use std::time::{Duration, Instant};

// Keep the actual widget tree across app updates and execute the widget
// operations that give an editor focus and scroll its caret into view.
struct Window {
    app: App,
    size: Size,
    cache: user_interface::Cache,
    renderer: Renderer,
    _dir: tempfile::TempDir,
}

impl Window {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (app, _) = super::tests::app_with_a_project(dir.path());
        let renderer = block_on(Renderer::new(theme::UI, theme::TEXT.into(), Some("tiny-skia"))).unwrap();
        let mut window = Self { app, size: Size::new(1200.0, 320.0), cache: Default::default(), renderer, _dir: dir };
        window.update(Message::ShowPanel(crate::side_panel::SideTab::Notes));
        window
    }

    fn with_ui<T>(
        &mut self,
        f: impl FnOnce(&mut UserInterface<'_, Message, Theme, Renderer>, &mut Renderer) -> T,
    ) -> T {
        let mut ui =
            UserInterface::build(self.app.view(), self.size, std::mem::take(&mut self.cache), &mut self.renderer);
        let result = f(&mut ui, &mut self.renderer);
        self.cache = ui.into_cache();
        result
    }

    fn update(&mut self, message: Message) {
        let Some(mut actions) = runtime::task::into_stream(self.app.update(message)) else { return };
        while let Some(action) = block_on(actions.next()) {
            match action {
                runtime::Action::Widget(mut op) => self.with_ui(|ui, renderer| {
                    ui.operate(renderer, &mut op);
                    let _ = op.finish();
                }),
                runtime::Action::Output(message) => self.update(message),
                _ => {}
            }
        }
    }

    fn events(&mut self, events: impl IntoIterator<Item = Event>, cursor: mouse::Cursor) -> user_interface::State {
        let events = events.into_iter().collect::<Vec<_>>();
        let mut messages = Vec::new();
        let state =
            self.with_ui(|ui, renderer| ui.update(&events, cursor, renderer, &mut clipboard::Null, &mut messages).0);
        for message in messages {
            self.update(message);
        }
        state
    }

    fn target(&mut self, id: Id) -> selector::Target {
        use widget::Operation;
        let mut find = id.find();
        self.with_ui(|ui, renderer| ui.operate(renderer, &mut widget::operation::black_box(&mut find)));
        let widget::operation::Outcome::Some(Some(target)) = find.finish() else { panic!("missing widget") };
        target
    }

    fn key(&mut self, key: Named) {
        self.events(simulator::tap_key(key, None), mouse::Cursor::Unavailable);
    }

    fn type_text(&mut self, s: &str) {
        self.events(simulator::typewrite(s), mouse::Cursor::Unavailable);
    }

    fn assert_caret_visible(&mut self) {
        let view = self.target(NOTES_LIST.into()).bounds();
        let state = self.events(
            [Event::Window(iced::window::Event::RedrawRequested(iced::time::Instant::now()))],
            mouse::Cursor::Unavailable,
        );
        let user_interface::State::Updated { input_method: InputMethod::Enabled { cursor, .. }, .. } = state else {
            panic!("the editor should own the keyboard")
        };
        // The native editor supplies these coordinates for the IME.
        assert!(
            cursor.y >= view.y - 1.0 && cursor.y + cursor.height <= view.y + view.height + 1.0,
            "caret {cursor:?}, viewport {view:?}"
        );
    }
}

#[test]
fn closing_the_last_card_returns_to_a_writable_draft() {
    let mut w = Window::new();
    w.type_text("a");
    let first = w.app.shown_note().unwrap();
    let card = w.target(SELECTED_CARD.into()).bounds();
    let close = Point::new(card.x + card.width - 20.0, card.y + 19.0);
    w.events(simulator::click(), mouse::Cursor::Available(close));
    assert_eq!(w.app.shown_note(), None);
    w.target(editor_id(None));
    w.type_text("b");
    let second = w.app.shown_note().unwrap();
    assert_ne!(first, second);
    assert_eq!(w.app.notes.docs[&second].content.text(), "b");
}

#[test]
fn page_keys_move_by_a_viewport_and_typing_keeps_the_caret_visible() {
    let mut w = Window::new();
    w.update(Message::Notes(NotesMsg::New));
    w.type_text("word");
    let start = Instant::now();
    w.key(Named::PageDown);
    w.key(Named::PageUp);
    assert!(start.elapsed() < Duration::from_secs(2));
    for _ in 0..30 {
        w.key(Named::Enter);
    }
    w.type_text("x");
    w.assert_caret_visible();
    let id = w.app.shown_note().unwrap();
    let last = w.app.notes.docs[&id].content.cursor().position.line;
    assert_eq!(last, 30);
    let line = text::LineHeight::default().to_absolute(w.app.prefs.font_size.into()).0;
    let page = (w.target(NOTES_LIST.into()).bounds().height / line).floor() as usize;
    w.key(Named::PageUp);
    assert_eq!(w.app.notes.docs[&id].content.cursor().position.line, last - page);
    w.assert_caret_visible();
    w.key(Named::PageDown);
    assert_eq!(w.app.notes.docs[&id].content.cursor().position.line, last);
    w.assert_caret_visible();

    let mut shifted = simulator::press_key(Named::PageUp, None);
    if let Event::Keyboard(iced::keyboard::Event::KeyPressed { modifiers, .. }) = &mut shifted {
        *modifiers = iced::keyboard::Modifiers::SHIFT;
    }
    w.events([shifted], mouse::Cursor::Unavailable);
    let cursor = w.app.notes.docs[&id].content.cursor();
    assert_eq!(cursor.position.line, last - page);
    assert_eq!(cursor.selection.unwrap().line, last);
}

#[test]
fn caret_follows_wrapped_rows_inside_one_logical_line() {
    let mut w = Window::new();
    w.update(Message::Notes(NotesMsg::New));
    let id = w.app.shown_note().unwrap();
    w.update(Message::Shortcut(keymap::Action::NotesPopup));
    let words = "one two three four ".repeat(80);
    w.update(Message::Notes(NotesMsg::Action(Some(id), Action::Edit(text_editor::Edit::Paste(words.into())))));
    w.assert_caret_visible();
    w.key(Named::PageUp);
    let at = w.app.notes.docs[&id].content.cursor().position;
    assert_eq!(at.line, 0);
    assert!(at.column > 0 && at.column < w.app.notes.docs[&id].content.text().len());
    w.assert_caret_visible();
}
