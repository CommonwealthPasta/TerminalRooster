//! Keys in the file editor, on top of iced's own: saving, indenting, and
//! letting the app's shortcuts through.

use iced::keyboard::Key;
use iced::keyboard::key::Named;
use iced::widget::text_editor::{Binding, KeyPress, Status};

use super::{DocId, EditorMsg};
use crate::app::Message;
use crate::keymap::{Action, Keymap};
use crate::usages::UsagesMsg;

/// Whether there is a place to go back to, and one to go forward to; and
/// whether a list floats over the text to pick from, which the arrows and
/// Enter then do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ways {
    pub back: bool,
    pub forward: bool,
    pub pick: bool,
    pub complete: bool,
}

/// What a key press does in the editor of file `doc`. The editor's own
/// shortcuts (Ctrl+S and the others, as Settings has them) are handled here
/// and not as app shortcuts, so terminals keep those keys.
pub fn binding(keymap: &Keymap, doc: DocId, ways: Ways, press: KeyPress) -> Option<Binding<Message>> {
    // iced's own bindings check this; a replacement has to as well, or an
    // editor without the keyboard would take keys.
    if !matches!(press.status, Status::Focused { .. }) {
        return None;
    }
    let editor = |msg| Some(Binding::Custom(Message::Editor(msg)));
    let mods = press.modifiers;
    // AltGr arrives as Ctrl+Alt and types a character: no shortcut takes that.
    let typed = press.text.as_deref().and_then(|t| t.chars().find(|c| !c.is_control()));
    if let Some(c) = typed.filter(|_| mods.control() && mods.alt()) {
        return Some(Binding::Insert(c));
    }
    if ways.complete && mods.is_empty() {
        match press.key.as_ref() {
            Key::Named(Named::ArrowDown) => return editor(EditorMsg::StepCompletion(doc, 1)),
            Key::Named(Named::ArrowUp) => return editor(EditorMsg::StepCompletion(doc, -1)),
            Key::Named(Named::Enter | Named::Tab) => return editor(EditorMsg::AcceptCompletion(doc, None)),
            _ => {}
        }
    }
    // A list of usages over the text: up and down it, and to the one picked.
    if ways.pick && mods.is_empty() {
        let usages = |msg| Some(Binding::Custom(Message::Usages(msg)));
        match press.key.as_ref() {
            Key::Named(Named::ArrowDown) => return usages(UsagesMsg::Step { back: false }),
            Key::Named(Named::ArrowUp) => return usages(UsagesMsg::Step { back: true }),
            Key::Named(Named::Enter) => return usages(UsagesMsg::GoToPicked),
            _ => {}
        }
    }
    // The editor's shortcuts win over the app's while it has the keyboard.
    match keymap.editor_action(&press.key, press.physical_key, mods) {
        // Nowhere to go: the keys do what they do outside the editor (by
        // default, move to the terminal on that side).
        Some(Action::GoBack) if !ways.back => {}
        Some(Action::GoForward) if !ways.forward => {}
        Some(Action::EditorSave) => return editor(EditorMsg::Save(doc)),
        Some(Action::EditorUndo) => return editor(EditorMsg::Undo(doc)),
        Some(Action::EditorRedo) => return editor(EditorMsg::Redo(doc)),
        Some(Action::EditorCut) => return Some(Binding::Cut),
        Some(Action::EditorCopy) => return Some(Binding::Copy),
        Some(Action::EditorPaste) => return Some(Binding::Paste),
        Some(Action::EditorSelectAll) => return Some(Binding::SelectAll),
        Some(action) => return editor(EditorMsg::Run(doc, action)),
        None => {}
    }
    match keymap.action(&press.key, press.physical_key, mods) {
        // The terminal copy/paste shortcuts work here too (Ctrl+Insert, Shift+Insert).
        Some(Action::Copy) => return Some(Binding::Copy),
        Some(Action::Paste) => return Some(Binding::Paste),
        // App shortcuts reach the app.
        Some(action) if !action.in_terminal() => return None,
        _ => {}
    }
    match press.key.as_ref() {
        // iced lets go of the keyboard on Escape, then typing goes nowhere.
        Key::Named(Named::Escape) => None,
        Key::Named(Named::Tab) if !mods.control() && !mods.alt() && !mods.logo() => {
            editor(EditorMsg::Indent(doc, mods.shift()))
        }
        // iced's own Ctrl+C, X, V and A: the shortcuts above stand in for
        // them, so one that was changed or removed is gone from its old keys.
        _ if mods.command() && matches!(press.key.to_latin(press.physical_key), Some('c' | 'x' | 'v' | 'a')) => None,
        _ => crate::keymap::text_keys(press),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use iced::keyboard::Modifiers;
    use iced::keyboard::key::{Code, Physical};

    use super::*;

    fn press(key: Key, code: Code, mods: Modifiers, text: Option<&str>, focused: bool) -> KeyPress {
        KeyPress {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            modifiers: mods,
            text: text.map(Into::into),
            status: if focused { Status::Focused { is_hovered: false } } else { Status::Active },
        }
    }

    fn letter(c: &str, code: Code, mods: Modifiers) -> KeyPress {
        // With Ctrl held the text is a control character, as on Windows.
        let text = if mods.control() { None } else { Some(c) };
        press(Key::Character(c.into()), code, mods, text, true)
    }

    fn describe(b: Option<Binding<Message>>) -> String {
        match b {
            None => "none".into(),
            Some(Binding::Custom(Message::Editor(EditorMsg::Save(_)))) => "save".into(),
            Some(Binding::Custom(Message::Editor(EditorMsg::Undo(_)))) => "undo".into(),
            Some(Binding::Custom(Message::Editor(EditorMsg::Redo(_)))) => "redo".into(),
            Some(Binding::Custom(Message::Editor(EditorMsg::Indent(_, back)))) => format!("indent back={back}"),
            Some(Binding::Custom(Message::Editor(EditorMsg::Run(_, action)))) => format!("{action:?}"),
            Some(Binding::Custom(Message::Usages(msg))) => format!("{msg:?}"),
            Some(Binding::Insert(c)) => format!("insert {c}"),
            Some(Binding::Copy) => "copy".into(),
            Some(Binding::Paste) => "paste".into(),
            Some(other) => format!("{other:?}"),
        }
    }

    /// What the editing shortcuts are held with.
    const HELD: Modifiers = if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL };

    #[test]
    fn editor_keys() {
        let keymap = Keymap::new(&BTreeMap::new());
        let doc = DocId(1);
        let b = |p| describe(binding(&keymap, doc, Ways::default(), p));
        let ctrl = Modifiers::CTRL;
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(b(letter("s", Code::KeyS, HELD)), "save");
        assert_eq!(b(letter("z", Code::KeyZ, HELD)), "undo");
        assert_eq!(b(letter("y", Code::KeyY, HELD)), "redo");
        assert_eq!(b(letter("z", Code::KeyZ, HELD | Modifiers::SHIFT)), "redo");
        assert_eq!(b(letter("c", Code::KeyC, HELD)), "copy");
        assert_eq!(b(letter("v", Code::KeyV, HELD)), "paste");
        assert_eq!(b(letter("x", Code::KeyX, HELD)), "Cut");
        assert_eq!(b(letter("a", Code::KeyA, HELD)), "SelectAll");
        assert_eq!(b(letter("a", Code::KeyA, Modifiers::empty())), "insert a");
        assert_eq!(b(letter("f", Code::KeyF, ctrl_shift)), "none", "Show / hide files reaches the app");
        assert_eq!(b(letter("c", Code::KeyC, ctrl_shift)), "copy");
        assert_eq!(b(letter("v", Code::KeyV, ctrl_shift)), "paste");
        let insert = |mods| press(Key::Named(Named::Insert), Code::Insert, mods, None, true);
        assert_eq!(b(insert(ctrl)), "copy", "Ctrl+Insert");
        assert_eq!(b(insert(Modifiers::SHIFT)), "paste", "Shift+Insert");
        let named = |key, code, mods| press(Key::Named(key), code, mods, None, true);
        assert_eq!(b(named(Named::Escape, Code::Escape, Modifiers::empty())), "none", "keeps the keyboard");
        assert_eq!(b(named(Named::Tab, Code::Tab, Modifiers::empty())), "indent back=false");
        assert_eq!(b(named(Named::Tab, Code::Tab, Modifiers::SHIFT)), "indent back=true");
        assert_eq!(b(named(Named::Tab, Code::Tab, ctrl)), "none", "Ctrl+Tab is the next session");
        assert_eq!(b(named(Named::F10, Code::F10, Modifiers::SHIFT)), "EditorMenu");
        assert_eq!(b(named(Named::ContextMenu, Code::ContextMenu, Modifiers::empty())), "EditorMenu");
        let alt_gr = press(Key::Character("@".into()), Code::KeyQ, ctrl | Modifiers::ALT, Some("@"), true);
        assert_eq!(b(alt_gr), "insert @", "AltGr types");
        // On a Polish keyboard AltGr+C is ć, which iced alone would take for Copy.
        let alt_gr_c = press(Key::Character("ć".into()), Code::KeyC, ctrl | Modifiers::ALT, Some("ć"), true);
        assert_eq!(b(alt_gr_c), "insert ć");
    }

    #[test]
    fn a_changed_shortcut_leaves_its_old_keys() {
        let custom = BTreeMap::from([
            ("editor_copy".to_owned(), vec!["F9".to_owned()]),
            ("editor_save".to_owned(), vec!["Ctrl+Shift+F".to_owned()]),
            // Not macOS's Cmd+C, which terminals copy with and so the editor too.
            ("copy".to_owned(), vec!["Ctrl+Shift+C".to_owned()]),
        ]);
        let keymap = Keymap::new(&custom);
        let b = |p| describe(binding(&keymap, DocId(1), Ways::default(), p));
        assert_eq!(b(letter("c", Code::KeyC, HELD)), "none", "iced's own Copy doesn't step in");
        assert_eq!(b(press(Key::Named(Named::F9), Code::F9, Modifiers::empty(), None, true)), "copy");
        assert_eq!(b(letter("s", Code::KeyS, HELD)), "none");
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(b(letter("f", Code::KeyF, ctrl_shift)), "save", "the editor's wins over Show / hide files");
    }

    #[test]
    fn an_editor_without_the_keyboard_takes_no_keys() {
        let keymap = Keymap::new(&BTreeMap::new());
        let p = press(Key::Character("s".into()), Code::KeyS, Modifiers::CTRL, None, false);
        assert!(binding(&keymap, DocId(1), Ways::default(), p).is_none());
    }

    #[test]
    fn going_back_takes_its_keys_only_with_somewhere_to_go() {
        let keymap = Keymap::new(&BTreeMap::new());
        let left = || press(Key::Named(Named::ArrowLeft), Code::ArrowLeft, Modifiers::ALT, None, true);
        let right = || press(Key::Named(Named::ArrowRight), Code::ArrowRight, Modifiers::ALT, None, true);
        let b = |ways, p| describe(binding(&keymap, DocId(1), ways, p));
        let nowhere = Ways::default();
        assert_eq!(b(nowhere, left()), "none", "the app's: to the terminal on the left");
        assert_eq!(b(nowhere, right()), "none");
        let back = Ways { back: true, ..nowhere };
        assert_eq!(b(back, left()), "GoBack");
        assert_eq!(b(back, right()), "none");
        assert_eq!(b(Ways { forward: true, ..nowhere }, right()), "GoForward");
    }

    #[test]
    fn a_list_over_the_text_takes_the_arrows_and_enter() {
        let keymap = Keymap::new(&BTreeMap::new());
        let named = |key, code, mods| press(Key::Named(key), code, mods, None, true);
        let b = |ways, p| describe(binding(&keymap, DocId(1), ways, p));
        let picking = Ways { pick: true, ..Ways::default() };
        let none = Modifiers::empty();
        assert_eq!(b(picking, named(Named::ArrowDown, Code::ArrowDown, none)), "Step { back: false }");
        assert_eq!(b(picking, named(Named::ArrowUp, Code::ArrowUp, none)), "Step { back: true }");
        assert_eq!(b(picking, named(Named::Enter, Code::Enter, none)), "GoToPicked");
        assert_eq!(b(picking, named(Named::Escape, Code::Escape, none)), "none", "the app's: it closes the list");
        assert_eq!(b(picking, named(Named::F12, Code::F12, Modifiers::SHIFT)), "ShowUsages");
        // Without one they are the text's.
        let text = Ways::default();
        assert_eq!(b(text, named(Named::Space, Code::Space, Modifiers::CTRL)), "Complete");
        let completing = Ways { complete: true, ..text };
        for (key, code) in [(Named::Enter, Code::Enter), (Named::Tab, Code::Tab)] {
            assert!(matches!(
                binding(&keymap, DocId(1), completing, named(key, code, none)),
                Some(Binding::Custom(Message::Editor(EditorMsg::AcceptCompletion(_, None))))
            ));
        }
        for (key, code, rows) in [(Named::ArrowUp, Code::ArrowUp, -1), (Named::ArrowDown, Code::ArrowDown, 1)] {
            assert!(matches!(binding(&keymap, DocId(1), completing, named(key, code, none)),
                Some(Binding::Custom(Message::Editor(EditorMsg::StepCompletion(_, n)))) if n == rows));
        }
        assert_eq!(b(text, named(Named::F12, Code::F12, Modifiers::SHIFT)), "ShowUsages");
        assert!(b(text, named(Named::ArrowDown, Code::ArrowDown, none)).starts_with("Move"));
        assert_eq!(b(text, named(Named::Enter, Code::Enter, none)), "Enter");
    }
}
