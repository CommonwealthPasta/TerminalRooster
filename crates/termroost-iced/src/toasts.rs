//! Pop-ups about terminals that are out of view, and about tasks agents
//! added, in the corner or edge of the window chosen in Settings.

use iced::widget::{Column, column, container, row, text};
use iced::{Alignment, Element, Length, Padding};
use serde::{Deserialize, Serialize};

use crate::app::{App, Message};
use crate::notify::Toast;
use crate::sidebar::muted_text;
use crate::theme::{self, BOLD, SEMIBOLD, Tone};
use crate::ui;

/// Where in the window the pop-ups show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl Position {
    /// In reading order: the top row, then the bottom row.
    pub const ALL: [Position; 6] = [
        Position::TopLeft,
        Position::TopCenter,
        Position::TopRight,
        Position::BottomLeft,
        Position::BottomCenter,
        Position::BottomRight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Position::TopLeft => "Top left",
            Position::TopCenter => "Top center",
            Position::TopRight => "Top right",
            Position::BottomLeft => "Bottom left",
            Position::BottomCenter => "Bottom center",
            Position::BottomRight => "Bottom right",
        }
    }

    fn top(self) -> bool {
        matches!(self, Position::TopLeft | Position::TopCenter | Position::TopRight)
    }

    fn x(self) -> Alignment {
        match self {
            Position::TopLeft | Position::BottomLeft => Alignment::Start,
            Position::TopCenter | Position::BottomCenter => Alignment::Center,
            Position::TopRight | Position::BottomRight => Alignment::End,
        }
    }
}

fn toast(t: &Toast) -> Element<'_, Message> {
    let n = &t.notice;
    let category = n.category;
    // The alert's mark in a tinted circle.
    let mark =
        container(text(n.glyph()).size(13).font(BOLD)).center_x(26).center_y(26).style(theme::toast_mark(category));
    let mut body = column![text(&n.headline).size(14).font(SEMIBOLD)].spacing(2);
    if let Some(detail) = &n.detail {
        body = body.push(text(detail).size(12));
    }
    body = body.push(muted_text(&t.place));
    let buttons = row![
        ui::small("Dismiss", theme::button_link(Tone::Neutral)).on_press(Message::DismissToast(t.entry)),
        ui::small("Show", theme::button_secondary).on_press(Message::ShowNotified(t.about)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    let content = column![
        row![mark, body.width(Length::Fill)].spacing(12).align_y(Alignment::Start),
        container(buttons).align_right(Length::Fill),
    ]
    .spacing(8);
    container(content).padding([12, 14]).width(360).style(theme::toast).into()
}

impl App {
    /// The pop-ups, the newest nearest the window's edge. Everything around
    /// them stays clickable.
    pub(crate) fn view_toasts(&self) -> Element<'_, Message> {
        let at = self.prefs.toast_position;
        let list = if at.top() {
            Column::with_children(self.toasts.iter().rev().map(toast))
        } else {
            Column::with_children(self.toasts.iter().map(toast))
        };
        // Clear of the headers along the top.
        let padding =
            if at.top() { Padding { top: 52.0, right: 16.0, bottom: 16.0, left: 16.0 } } else { Padding::new(16.0) };
        let y = if at.top() { Alignment::Start } else { Alignment::End };
        container(list.spacing(10))
            .padding(padding)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(at.x())
            .align_y(y)
            .into()
    }
}
