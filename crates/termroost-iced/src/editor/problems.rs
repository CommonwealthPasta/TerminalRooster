//! What a language server finds wrong in a file of the built-in editor:
//! marked under the text, counted in the line under it, and listed in a
//! panel there, which goes to the place of each.

use std::path::Path;

use iced::widget::text_editor::Position;
use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Length, Task, Theme};
use termroost_core::lsp::client::{Diagnostic, Encoding, Severity, path_key};

use super::code::{Mark, MarkKind};
use super::{DocId, DocKind, EditorMsg, TextDoc};
use crate::app::{App, Message};
use crate::icons::{self, Icon};
use crate::theme::{self, SEMIBOLD, TEXT, TEXT_SM, Tone};
use crate::ui;

/// How tall the list of problems gets before it scrolls.
const MAX_HEIGHT: f32 = 170.0;

/// What a server found in a file.
#[derive(Debug, Default)]
pub struct Problems {
    /// In the order of the text.
    pub items: Vec<Diagnostic>,
    /// The same, as marks under the text.
    pub marks: Vec<Mark>,
}

/// The color of a problem by how bad it is.
fn tone(severity: Severity) -> Tone {
    match severity {
        Severity::Error => Tone::Danger,
        Severity::Warning => Tone::Warning,
        Severity::Info | Severity::Hint => Tone::Neutral,
    }
}

impl Problems {
    pub fn of(items: Vec<Diagnostic>) -> Problems {
        let marks = items
            .iter()
            .map(|found| Mark {
                line: found.start.0,
                // What goes on over more lines is marked on its first.
                columns: found.start.1..if found.end.0 == found.start.0 { found.end.1 } else { usize::MAX },
                kind: match found.severity {
                    Severity::Error => MarkKind::Error,
                    Severity::Warning => MarkKind::Warning,
                    Severity::Info | Severity::Hint => MarkKind::Note,
                },
            })
            .collect();
        Problems { items, marks }
    }

    /// Those worth listing: a hint is advice, marked and no more.
    fn listed(&self) -> impl Iterator<Item = (usize, &Diagnostic)> {
        self.items.iter().enumerate().filter(|(_, found)| found.severity != Severity::Hint)
    }

    /// How many errors, and how many warnings.
    pub fn counts(&self) -> (usize, usize) {
        let count = |severity| self.items.iter().filter(|found| found.severity == severity).count();
        (count(Severity::Error), count(Severity::Warning))
    }

    /// "2 errors, 1 warning"; `None` without either.
    pub fn summary(&self) -> Option<String> {
        let plural = |n: usize, what: &str| if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") };
        match self.counts() {
            (0, 0) => None,
            (errors, 0) => Some(plural(errors, "error")),
            (0, warnings) => Some(plural(warnings, "warning")),
            (errors, warnings) => Some(format!("{}, {}", plural(errors, "error"), plural(warnings, "warning"))),
        }
    }

    /// The worst of what is listed that the cursor is in.
    pub fn at(&self, cursor: Position) -> Option<&Diagnostic> {
        let at = (cursor.line, cursor.column);
        self.listed()
            .map(|(_, found)| found)
            .filter(|found| found.start <= at && at <= found.end)
            .min_by_key(|f| f.severity)
    }

    /// The listed problem after the cursor (or before it, going `back`),
    /// around the ends of the file.
    fn step(&self, cursor: Position, back: bool) -> Option<usize> {
        let at = (cursor.line, cursor.column);
        let mut listed = self.listed();
        if back {
            let before = self.listed().filter(|(_, found)| found.start < at).last();
            before.or_else(|| listed.last()).map(|(index, _)| index)
        } else {
            let after = self.listed().find(|(_, found)| found.start > at);
            after.or_else(|| listed.next()).map(|(index, _)| index)
        }
    }
}

/// The first line of what a problem says.
fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or_default()
}

/// Who says so, and its name for it: "rustc E0308".
fn said_by(found: &Diagnostic) -> String {
    [found.source.as_deref(), found.code.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

impl App {
    /// A server now finds `items` in the file at `path`: every editor that
    /// has it open shows them.
    pub(super) fn set_problems(&mut self, path: &Path, items: Vec<Diagnostic>) {
        let key = path_key(path);
        for doc in self.editors.values_mut().flat_map(|f| &mut f.open).filter(|d| path_key(&d.path) == key) {
            if let DocKind::Text(text) = &mut doc.kind {
                text.problems = Problems::of(items.clone());
            }
        }
    }

    /// Moves the cursor of a file to one of its problems, by its number.
    pub(super) fn go_to_problem(&mut self, id: DocId, index: usize) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        let Some(found) = doc.problems.items.get(index) else { return Task::none() };
        let (line, column) = found.start;
        self.go_to_column(id, line, (u32::try_from(column).unwrap_or(u32::MAX), Encoding::Utf8))
    }

    /// Moves the cursor of a file to its next problem, or the one before.
    pub(super) fn step_problem(&mut self, id: DocId, back: bool) -> Task<Message> {
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        match doc.problems.step(doc.content.cursor().position, back) {
            Some(index) => self.go_to_problem(id, index),
            None => {
                self.lsp.note = Some((id, "No problems found.".into()));
                Task::none()
            }
        }
    }

    /// Shows the list of problems under the text, or hides it.
    pub(super) fn toggle_problems(&mut self) -> Task<Message> {
        self.lsp.problems_open = !self.lsp.problems_open;
        self.focus_active()
    }

    /// The count of a file's problems, for the line under its text: a
    /// button that shows or hides their list.
    pub(super) fn problems_button<'a>(&'a self, t: &'a TextDoc) -> Option<Element<'a, Message>> {
        let summary = t.problems.summary()?;
        let (errors, _) = t.problems.counts();
        let tone = if errors > 0 { Tone::Danger } else { Tone::Warning };
        let label = text(summary).size(TEXT_SM).wrapping(text::Wrapping::None).style(theme::tone_text_style(tone));
        Some(
            button(label)
                .padding([0, 6])
                .style(theme::segment(self.lsp.problems_open))
                .on_press(Message::Editor(EditorMsg::ToggleProblems))
                .into(),
        )
    }

    /// What the problem at the cursor says, for the line under the text.
    pub(super) fn problem_at_cursor<'a>(&self, t: &'a TextDoc) -> Option<Element<'a, Message>> {
        let found = t.problems.at(t.content.cursor().position)?;
        let said = text(first_line(&found.message))
            .size(TEXT_SM)
            .wrapping(text::Wrapping::None)
            .style(theme::tone_text_style(tone(found.severity)));
        Some(said.into())
    }

    /// The list of a file's problems, under its text while it is shown.
    pub(super) fn problems_panel<'a>(&'a self, id: DocId, t: &'a TextDoc) -> Option<Element<'a, Message>> {
        if !self.lsp.problems_open {
            return None;
        }
        let close = button(icons::icon(Icon::Close, 12.0, theme::muted))
            .padding(3)
            .style(theme::button_ghost)
            .on_press(Message::Editor(EditorMsg::ToggleProblems));
        let title = t.problems.summary().unwrap_or_else(|| "No problems".to_owned());
        let header = row![text(title).size(TEXT).font(SEMIBOLD).width(Length::Fill), close]
            .align_y(Alignment::Center)
            .padding([4, 8]);
        let mut list = column![].spacing(1);
        for (index, found) in t.problems.listed() {
            let dot = move |theme: &Theme| text::Style { color: Some(theme::tone_color(theme, tone(found.severity))) };
            let place = format!("{}  Ln {}", said_by(found), found.start.0 + 1);
            let line = row![
                text("●").size(9).style(dot),
                container(text(first_line(&found.message)).size(TEXT).wrapping(text::Wrapping::None))
                    .width(Length::Fill)
                    .clip(true),
                text(place).size(TEXT_SM).style(ui::muted).wrapping(text::Wrapping::None),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            list = list.push(
                button(line)
                    .width(Length::Fill)
                    .padding([3, 8])
                    .style(theme::row_button)
                    .on_press(Message::Editor(EditorMsg::GoToProblem(id, index))),
            );
        }
        let body = container(ui::scroll(list)).max_height(MAX_HEIGHT);
        Some(column![ui::divider(), header, body].into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(start: (usize, usize), end: (usize, usize), severity: Severity, message: &str) -> Diagnostic {
        Diagnostic {
            start,
            end,
            severity,
            message: message.into(),
            source: Some("rustc".into()),
            code: Some("E1".into()),
        }
    }

    fn at(line: usize, column: usize) -> Position {
        Position { line, column }
    }

    #[test]
    fn problems_are_counted_marked_and_stepped_through() {
        let problems = Problems::of(vec![
            found((1, 4), (1, 9), Severity::Warning, "unused variable\nhelp: remove it"),
            found((1, 4), (1, 9), Severity::Hint, "could be shorter"),
            found((3, 0), (5, 1), Severity::Error, "mismatched types"),
            found((7, 2), (7, 2), Severity::Error, "expected `;`"),
        ]);
        assert_eq!(problems.counts(), (2, 1));
        assert_eq!(problems.summary().as_deref(), Some("2 errors, 1 warning"));
        assert_eq!(Problems::default().summary(), None);
        assert_eq!(
            Problems::of(vec![found((0, 0), (0, 1), Severity::Warning, "w")]).summary().as_deref(),
            Some("1 warning")
        );

        let marks: Vec<_> = problems.marks.iter().map(|m| (m.line, m.columns.clone(), m.kind)).collect();
        assert_eq!(marks[0], (1, 4..9, MarkKind::Warning));
        assert_eq!(marks[1], (1, 4..9, MarkKind::Note), "advice is marked, if not listed");
        assert_eq!(marks[2], (3, 0..usize::MAX, MarkKind::Error), "over several lines: its first, to its end");
        assert_eq!(marks[3], (7, 2..2, MarkKind::Error));

        // What the cursor is in, a place that is nothing wide included.
        assert_eq!(problems.at(at(1, 6)).map(|f| f.message.as_str()), Some("unused variable\nhelp: remove it"));
        assert_eq!(problems.at(at(4, 20)).map(|f| f.message.as_str()), Some("mismatched types"));
        assert_eq!(problems.at(at(7, 2)).map(|f| f.message.as_str()), Some("expected `;`"));
        assert_eq!(problems.at(at(2, 0)), None);

        // Forward and back, past the hint, and around the ends.
        assert_eq!(problems.step(at(0, 0), false), Some(0));
        assert_eq!(problems.step(at(1, 4), false), Some(2));
        assert_eq!(problems.step(at(7, 2), false), Some(0));
        assert_eq!(problems.step(at(7, 2), true), Some(2));
        assert_eq!(problems.step(at(0, 0), true), Some(3));
        assert_eq!(Problems::default().step(at(0, 0), false), None);
        assert_eq!(first_line("a\nb"), "a");
        assert_eq!(said_by(&problems.items[0]), "rustc E1");
    }
}
