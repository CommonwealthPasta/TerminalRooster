//! The per-project task panel. A task can be dragged onto a session (in the
//! sessions list, or the terminals on screen) to link it to that session.

use std::borrow::Cow;

use iced::keyboard::Key;
use iced::keyboard::key::Named;
use iced::widget::text_editor::{Binding, KeyPress, Status};
use iced::widget::{column, container, mouse_area, pick_list, pin, row, space, stack, text, text_editor};
use iced::{Alignment, Element, Length, Point, mouse};
use termroost_core::Task;

use crate::app::{App, DropTarget, Message, TASK_EDIT_INPUT, TASK_INPUT, TASKS_LIST, TabChoice, TaskEdit, TaskList};
use crate::icons::Icon;
use crate::keymap::{self, Keymap};
use crate::sidebar::muted_text;
use crate::theme::{self, SEMIBOLD};
use crate::ui::{self, icon_button};

/// Width of the label that follows the pointer while a task is dragged.
const DRAG_LABEL_WIDTH: f32 = 240.0;

impl App {
    /// The label next to the pointer while a task is dragged: the task, and
    /// which session it would be linked to.
    pub(crate) fn view_task_drag(&self) -> Element<'_, Message> {
        let s = self.core.state();
        let Some((drag, cursor, task)) =
            self.task_drag.filter(|d| d.moving).and_then(|d| Some((d, d.cursor?, s.task(d.task)?)))
        else {
            return space::horizontal().width(0).into();
        };
        let session = drag.over.and_then(|t| self.drop_tab(t)).and_then(|t| s.tab(t));
        let hint = match session {
            Some(tab) if task.tab == Some(tab.id) => format!("Already linked to {}", tab.title),
            Some(tab) => format!("Link to {}", tab.title),
            None => "Drop on a session to link it".to_owned(),
        };
        let label = column![
            text(one_line(&task.title)).size(13).font(SEMIBOLD).wrapping(text::Wrapping::None),
            muted_text(hint).wrapping(text::Wrapping::None),
        ]
        .spacing(2);
        // Right of the pointer, or left of it near the window's right edge.
        let right_edge = self.prefs.window.map_or(f32::MAX, |w| w.width);
        let x = if cursor.x + 16.0 + DRAG_LABEL_WIDTH > right_edge {
            (cursor.x - 16.0 - DRAG_LABEL_WIDTH).max(0.0)
        } else {
            cursor.x + 16.0
        };
        pin(container(label).padding([6, 10]).width(DRAG_LABEL_WIDTH).clip(true).style(theme::drag_label))
            .position(Point::new(x, cursor.y + 12.0))
            .into()
    }

    /// The terminals area: a task dropped on it is linked to the session on screen.
    pub(crate) fn drop_zone<'a>(&'a self, content: Element<'a, Message>) -> Element<'a, Message> {
        let target = DropTarget::Terminals;
        let s = self.core.state();
        let hint = if self.is_drop_target(target)
            && let Some(task) = self.task_drag.and_then(|d| s.task(d.task))
            && let Some(tab) = s.active_tab()
        {
            Some(if task.tab == Some(tab.id) {
                format!("“{}” is already linked to {}", one_line(&task.title), tab.title)
            } else {
                format!("Link “{}” to {}", one_line(&task.title), tab.title)
            })
        } else {
            None
        };
        // The same widgets with or without a drag, so the terminals keep their state.
        let (label, style): (Element<'_, Message>, fn(&iced::Theme) -> container::Style) = match hint {
            Some(hint) => (
                container(text(hint).size(15).font(SEMIBOLD)).padding([10, 16]).style(theme::drag_label).into(),
                theme::drop_target,
            ),
            None => (space::horizontal().width(0).into(), |_| container::Style::default()),
        };
        // While a task is dragged, the cover takes the pointer so the terminals don't react to it.
        let dragging = self.task_drag.is_some_and(|d| d.moving);
        let cover = mouse_area(container(label).center(Length::Fill).style(style)).interaction(if dragging {
            mouse::Interaction::Grabbing
        } else {
            mouse::Interaction::None
        });
        let mut area = mouse_area(stack![content, cover]);
        if self.task_drag.is_some() {
            area = area
                .on_enter(Message::TaskDragOver(target, true))
                .on_exit(Message::TaskDragOver(target, false))
                .on_release(Message::TaskDrop(target));
        }
        area.into()
    }

    /// The Tasks tab of the right panel.
    pub(crate) fn view_tasks(&self) -> Element<'_, Message> {
        let s = self.core.state();
        let Some(project) = s.selected_project else { return space::horizontal().width(0).into() };
        let active_tab = self.active_tab_id();

        let mut choices = vec![TabChoice { id: None, label: "no session".into() }];
        choices.extend(s.tabs_of(project).map(|t| TabChoice { id: Some(t.id), label: t.title.clone() }));

        let (open, done) = s.tasks_of(project).fold((0, 0), |(o, d), t| if t.done { (o, d + 1) } else { (o + 1, d) });
        let counts = muted_text(format!("{open} open · {done} done"));

        let filters = row![
            ui::check(self.prefs.show_done).label("Show done").on_toggle(Message::ShowDone).text_size(12),
            ui::check(self.prefs.tasks_this_tab_only)
                .label("This session only")
                .on_toggle(Message::ThisTabOnly)
                .text_size(12),
        ]
        .spacing(14);

        let input = ui::input(
            if self.prefs.tasks_this_tab_only { "Add a task to this session…" } else { "Add a task…" },
            &self.new_task,
        )
        .id(TASK_INPUT)
        .on_input(Message::NewTaskInput)
        .on_submit(Message::AddTask);

        let visible = s
            .tasks_of(project)
            .filter(|t| (self.prefs.show_done || !t.done) && (!self.prefs.tasks_this_tab_only || t.tab == active_tab));
        let list = column(visible.map(|t| self.task_item(t, &choices, active_tab))).spacing(8);

        column![counts, filters, input, ui::scroll(list).id(TASKS_LIST).height(Length::Fill)].spacing(10).into()
    }

    fn task_item<'a>(
        &'a self,
        task: &'a Task,
        choices: &[TabChoice],
        active_tab: Option<termroost_core::TabId>,
    ) -> Element<'a, Message> {
        let id = task.id;
        let title: Element<'_, Message> = match &self.task_edit {
            Some(edit) if edit.task == id && edit.list == TaskList::Tab => self.task_editor(edit),
            _ => {
                let done = task.done;
                mouse_area(
                    text(&task.title)
                        .size(13)
                        .width(Length::Fill)
                        // A long word, such as a path, breaks rather than running under the buttons.
                        .wrapping(text::Wrapping::WordOrGlyph)
                        .style(move |t: &iced::Theme| text::Style { color: done.then(|| theme::muted(t)) }),
                )
                .on_press(Message::TaskGrab(id))
                .on_double_click(Message::EditTask(id, TaskList::Tab))
                .into()
            }
        };
        let selected = choices.iter().find(|c| c.id == task.tab).cloned();
        let mut link = row![
            muted_text("session"),
            pick_list(choices.to_vec(), selected, move |c| Message::TaskTab(id, c))
                .text_size(11)
                .padding([1, 6])
                .style(theme::dropdown)
                .menu_style(theme::dropdown_menu),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        if let Some(tab) = task.tab.filter(|t| Some(*t) != active_tab) {
            link = link.push(icon_button(Icon::Open, Message::SelectTab(tab), "Go to session"));
        }

        let linked_here = task.tab.is_some() && task.tab == active_tab;
        // A press anywhere on the card that its controls don't take (the title
        // included) picks the task up.
        let card = container(
            column![
                row![
                    ui::check(task.done).on_toggle(move |d| Message::TaskDone(id, d)),
                    title,
                    icon_button(Icon::Copy, Message::CopyText(task.title.clone()), "Copy"),
                    icon_button(Icon::Edit, Message::EditTask(id, TaskList::Tab), "Edit"),
                    icon_button(Icon::Trash, Message::DeleteTask(id), "Delete task"),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                link,
            ]
            .spacing(4),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(theme::task_card(linked_here));
        mouse_area(card)
            .on_press(Message::TaskGrab(id))
            // A click puts it down again here. This doesn't wait for the app-wide
            // listener, which only starts after the press and can miss a quick tap.
            .on_release(Message::TaskDragEnd)
            .interaction(mouse::Interaction::Grab)
            .into()
    }

    /// The box a task's text is changed in, in either list: as wide as the
    /// text was, and as high as the text needs, so all of it shows.
    pub(crate) fn task_editor<'a>(&self, edit: &'a TaskEdit) -> Element<'a, Message> {
        let keymap = self.keymap.clone();
        text_editor(&edit.content)
            .id(TASK_EDIT_INPUT)
            .placeholder("Task")
            .size(theme::TEXT)
            .padding([4, 8])
            // A long word, such as a path, breaks rather than running out of the box.
            .wrapping(text::Wrapping::WordOrGlyph)
            .key_binding(move |press| task_keys(&keymap, press))
            .on_action(Message::TaskEditAction)
            .style(theme::text_box)
            .into()
    }
}

/// A task's text where there is room for one line of it: its first line,
/// with … when more follow.
pub(crate) fn one_line(title: &str) -> Cow<'_, str> {
    match title.split_once('\n') {
        Some((first, _)) => Cow::Owned(format!("{}…", first.trim_end())),
        None => Cow::Borrowed(title),
    }
}

/// What a key press does in the box a task's text is changed in, on top of
/// iced's own keys: Enter saves, Shift+Enter starts a line, and the app's
/// shortcuts reach the app.
fn task_keys(keymap: &Keymap, press: KeyPress) -> Option<Binding<Message>> {
    // iced's own bindings check this; a replacement has to as well.
    if !matches!(press.status, Status::Focused { .. }) {
        return None;
    }
    match keymap.action(&press.key, press.physical_key, press.modifiers) {
        // The terminal copy/paste shortcuts work here too (Ctrl+Insert, Shift+Insert).
        Some(keymap::Action::Copy) => return Some(Binding::Copy),
        Some(keymap::Action::Paste) => return Some(Binding::Paste),
        // App shortcuts reach the app (iced's bindings take Ctrl+Shift+C/X/V/A).
        Some(action) if !action.in_terminal() => return None,
        _ => {}
    }
    match press.key.as_ref() {
        Key::Named(Named::Enter) if press.modifiers.shift() => Some(Binding::Enter),
        Key::Named(Named::Enter) => Some(Binding::Custom(Message::TaskEditCommit)),
        // The app stops changing the task; iced would only let go of the keyboard.
        Key::Named(Named::Escape) => None,
        _ => crate::keymap::text_keys(press),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use iced::keyboard::Modifiers;
    use iced::keyboard::key::{Code, Physical};

    use super::*;

    fn press(key: Key, code: Code, mods: Modifiers, text: Option<&str>) -> KeyPress {
        KeyPress {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            modifiers: mods,
            text: text.map(Into::into),
            status: Status::Focused { is_hovered: false },
        }
    }

    fn describe(b: Option<Binding<Message>>) -> String {
        match b {
            None => "none".into(),
            Some(Binding::Custom(Message::TaskEditCommit)) => "save".into(),
            Some(Binding::Enter) => "new line".into(),
            Some(Binding::Insert(c)) => format!("insert {c:?}"),
            Some(Binding::Copy) => "copy".into(),
            Some(Binding::Paste) => "paste".into(),
            Some(other) => format!("{other:?}"),
        }
    }

    #[test]
    fn task_keys_save_on_enter_and_start_a_line_with_shift() {
        let keymap = Keymap::new(&BTreeMap::new());
        let b = |p| describe(task_keys(&keymap, p));
        let (none, shift, ctrl) = (Modifiers::empty(), Modifiers::SHIFT, Modifiers::CTRL);
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        let named = |key, code, mods| press(Key::Named(key), code, mods, None);
        assert_eq!(b(named(Named::Enter, Code::Enter, none)), "save");
        assert_eq!(b(named(Named::Enter, Code::NumpadEnter, none)), "save");
        assert_eq!(b(named(Named::Enter, Code::Enter, ctrl)), "save", "as a commit message is committed");
        assert_eq!(b(named(Named::Enter, Code::Enter, shift)), "new line");
        assert_eq!(b(named(Named::Escape, Code::Escape, none)), "none", "the app stops changing the task");
        assert_eq!(b(named(Named::Insert, Code::Insert, shift)), "paste");
        assert_eq!(b(named(Named::Insert, Code::Insert, ctrl)), "copy");
        assert_eq!(b(named(Named::Tab, Code::Tab, ctrl)), "none", "Ctrl+Tab is the next session");
        let letter = |c: &str, code, mods: Modifiers| {
            // With Ctrl held the text is a control character, as on Windows.
            press(Key::Character(c.into()), code, mods, (!mods.control()).then_some(c))
        };
        assert_eq!(b(letter("a", Code::KeyA, none)), "insert 'a'");
        // Held with what the editing shortcuts are.
        let held = if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL };
        assert_eq!(b(letter("v", Code::KeyV, held)), "paste");
        assert_eq!(b(letter("s", Code::KeyS, held)), "none", "types nothing");
        assert_eq!(b(letter("k", Code::KeyK, ctrl_shift)), "none", "Show / hide tasks reaches the app");
    }

    #[test]
    fn a_task_of_several_lines_is_named_by_its_first() {
        assert_eq!(one_line("Fix the build"), "Fix the build");
        assert_eq!(one_line("Fix the build\n\n- on Windows\n- on Linux"), "Fix the build…");
        assert_eq!(one_line("Fix the build:  \nfirst this"), "Fix the build:…");
    }

    #[test]
    fn a_task_box_without_the_keyboard_takes_no_keys() {
        let keymap = Keymap::new(&BTreeMap::new());
        let mut p = press(Key::Named(Named::Enter), Code::Enter, Modifiers::empty(), None);
        p.status = Status::Active;
        assert!(task_keys(&keymap, p).is_none());
    }
}
