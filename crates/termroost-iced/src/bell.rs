//! The bell over the projects: how many notifications came since it was last
//! opened, leaving out those already seen, and under it the list of them all
//! (see [`crate::notify::Inbox`]), for catching up after being away.

use iced::widget::{Column, button, column, container, row, space, text, tooltip};
use iced::{Alignment, Element, Length, Padding, Theme};

use crate::app::{App, Message};
use crate::context_menu::context_menu;
use crate::git_panel::{ago, shorten};
use crate::icons::{Icon, icon};
use crate::notify::Entry;
use crate::sidebar::muted_text;
use crate::theme::{self, BOLD, SEMIBOLD, TEXT, Tone};
use crate::ui::{self, tip};

/// Width of the list.
const WIDTH: f32 = 340.0;
/// The list scrolls past this height.
const MAX_HEIGHT: f32 = 440.0;
/// Space inside an entry. More on the right: the scrollbar is drawn over it.
const ENTRY_PADDING: Padding = Padding { top: 6.0, right: 10.0, bottom: 6.0, left: 8.0 };

/// What the number on the bell, and on the taskbar, says in words.
pub fn label(new: usize) -> String {
    match new {
        0 => "Notifications".to_owned(),
        1 => "1 new notification".to_owned(),
        n => format!("{n} new notifications"),
    }
}

impl App {
    /// The bell, and the list under it while it is open.
    pub(crate) fn view_bell(&self) -> Element<'_, Message> {
        let new = self.inbox.unread();
        let mut content = row![icon(Icon::Bell, 14.0, theme::bell_ink(new > 0))].spacing(4).align_y(Alignment::Center);
        let mut padding = Padding::new(4.0);
        if new > 0 {
            content = content.push(ui::count_label(new));
            padding = padding.left(7.0).right(8.0);
        }
        let bell = button(content).padding(padding).style(theme::bell(new > 0)).on_press(Message::ToggleInbox);
        let list = self.inbox.is_open().then(|| self.view_inbox());
        context_menu(tip(bell, label(new), tooltip::Position::Bottom), list, Message::CloseInbox)
            .content_toggles()
            .into()
    }

    /// Closes the list under the bell; `false` if it wasn't open.
    pub(crate) fn close_inbox(&mut self) -> bool {
        let open = self.inbox.is_open();
        if open {
            self.inbox.set_open(false);
        }
        open
    }

    fn view_inbox(&self) -> Element<'_, Message> {
        let mut top = row![text("Notifications").size(TEXT).font(SEMIBOLD), space::horizontal()]
            .height(26)
            .align_y(Alignment::Center)
            .padding(Padding::ZERO.left(8.0));
        let body: Element<'_, Message> = if self.inbox.is_empty() {
            container(muted_text("No notifications")).padding([6, 8]).into()
        } else {
            top = top.push(ui::small("Clear", theme::button_link(Tone::Neutral)).on_press(Message::ClearInbox));
            let now = chrono::Local::now().timestamp();
            let entries = Column::with_children(self.inbox.entries().map(|e| self.inbox_entry(e, now))).spacing(2);
            ui::scroll(entries).into()
        };
        container(column![top, body].spacing(4))
            .padding(6)
            .width(WIDTH)
            .max_height(MAX_HEIGHT)
            .style(theme::menu)
            .into()
    }

    /// A notification: pressing it shows its terminal, or the tasks of the
    /// project an agent added one to.
    fn inbox_entry<'a>(&self, e: &'a Entry, now: i64) -> Element<'a, Message> {
        let n = &e.notice;
        let seen = e.seen;
        // Quieter once seen, so what still waits for the user stands out.
        let ink = move |t: &Theme| text::Style { color: seen.then(|| theme::muted(t)) };
        let mark = container(text(n.glyph()).size(11).font(BOLD))
            .center_x(20)
            .center_y(20)
            .style(theme::inbox_mark(n.category, seen));
        let headline = row![
            text(&n.headline).size(TEXT).font(if seen { theme::UI } else { SEMIBOLD }).style(ink).width(Length::Fill),
            muted_text(ago(e.time, now)).size(11).wrapping(text::Wrapping::None),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let mut lines = column![headline].spacing(1).width(Length::Fill);
        if let Some(detail) = &n.detail {
            let detail = detail.split_whitespace().collect::<Vec<_>>().join(" ");
            lines = lines.push(text(shorten(&detail, 160)).size(12).style(ink));
        }
        lines = lines.push(muted_text(self.place(e.about).unwrap_or_default()));
        button(row![mark, lines].spacing(10))
            .width(Length::Fill)
            .padding(ENTRY_PADDING)
            .style(theme::row_button)
            .on_press(Message::ShowNotified(e.about))
            .into()
    }
}
