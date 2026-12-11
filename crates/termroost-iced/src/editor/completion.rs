//! Completion follows the caret. The pending request lives in the popup too,
//! so dismissing it or typing again also discards its eventual reply.

use iced::widget::text_editor::Position;
use iced::widget::{button, column, container, row, text};
use iced::{Element, Length, Task};
use std::collections::BTreeSet;
use termroost_core::lsp::client::{
    Answer, Completion, Encoding, Pos, Range, Refused, Request, RequestId, Status, TextEdit,
};

use super::code::{Content, PopupAt};
use super::menu::{Popup, PopupKind};
use super::{DocId, DocKind, EditorMsg, edits};
use crate::app::{App, Message};
use crate::theme;

#[cfg(test)]
mod tests;

const ROWS: usize = 8;

#[derive(Clone, Debug)]
pub struct Suggestions {
    version: u64,
    at: Position,
    manual: bool,
    typed: Option<char>,
    state: State,
}

#[derive(Clone, Debug)]
enum State {
    Queued,
    Initializing,
    Waiting(RequestId),
    WaitingForClasses(RequestId),
    Ready { items: Vec<Completion>, encoding: Encoding, picked: usize },
}

impl Suggestions {
    pub(super) fn is_ready(&self) -> bool {
        matches!(self.state, State::Ready { .. })
    }
}

fn identifier(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn prefix(line: &str, at: usize) -> &str {
    line[..at].rsplit(|c| !identifier(c)).next().unwrap_or_default()
}

/// Also useful in syntax-highlighted files without a server and in remote files.
/// Limit the scan to the surrounding lines so a large buffer stays responsive.
fn nearby(content: &Content, at: Position) -> Vec<Completion> {
    let Some(line) = content.line(at.line) else { return vec![] };
    let before = &line.text[..at.column];
    let word = prefix(before, before.len());
    // After a qualified name, suggest members seen on that same qualifier.
    let context = &before[..before.len() - word.len()];
    let qualifier = ["::", ".", "->"].iter().find_map(|separator| {
        let stem = context.strip_suffix(separator)?;
        let name = prefix(stem, stem.len());
        (!name.is_empty()).then(|| &context[stem.len() - name.len()..])
    });
    if word.is_empty() && qualifier.is_none() {
        return vec![];
    }
    let mut words = BTreeSet::new();
    for i in at.line.saturating_sub(200)..content.line_count().min(at.line + 201) {
        let Some(line) = content.line(i) else { continue };
        let mut add = |candidate: &str| {
            if !candidate.is_empty() && candidate != word && candidate.starts_with(word) {
                words.insert(candidate.to_owned());
            }
        };
        if let Some(qualifier) = qualifier {
            for (start, _) in line.text.match_indices(qualifier) {
                if !line.text[..start].ends_with(identifier) {
                    let rest = &line.text[start + qualifier.len()..];
                    add(&rest[..rest.find(|c| !identifier(c)).unwrap_or(rest.len())]);
                }
            }
        } else {
            line.text.split(|c| !identifier(c)).for_each(add);
        }
    }
    words
        .into_iter()
        .map(|label| Completion {
            sort_text: label.clone(),
            filter_text: label.clone(),
            new_text: label.clone(),
            snippet: false,
            label,
            range: None,
            additional_edits: Vec::new(),
        })
        .collect()
}

impl App {
    pub(super) fn completion_for(&self, id: DocId) -> Option<&Suggestions> {
        let Popup { doc, kind: PopupKind::Completion(list), .. } = self.editor_popup.as_ref()? else { return None };
        let (_, file) = self.doc(id)?;
        let DocKind::Text(t) = &file.kind else { return None };
        (*doc == id
            && self.dialog.is_none()
            && self.on_screen(id)
            && t.version == list.version
            && t.content.cursor().position == list.at
            && !t.content.has_selection())
        .then_some(list)
    }

    pub(crate) fn completion_timer(&self) -> Option<(DocId, u64)> {
        let id = self.shown_doc()?.id;
        let list = self.completion_for(id)?;
        matches!(list.state, State::Queued).then_some((id, list.version))
    }

    pub(super) fn queue_completion(&mut self, id: DocId, typed: Option<char>, manual: bool) {
        let Some(file) = self.shown_doc().filter(|d| d.id == id && self.on_screen(id)) else { return };
        let DocKind::Text(t) = &file.kind else { return };
        if t.content.has_selection() || self.dialog.is_some() {
            return;
        }
        if let Some(c) = typed
            && !identifier(c)
            && !matches!(c, '.' | ':' | '>' | '<')
            && !self.lsp.hub.completion_trigger(&file.path, c)
        {
            return;
        }
        let at = t.content.cursor().position;
        let version = t.version;
        let list = Suggestions { at, version, manual, typed, state: State::Queued };
        self.editor_popup = Some(Popup { doc: id, at: PopupAt::Text(at), kind: PopupKind::Completion(list) });
        if manual {
            self.request_completion(id, version);
        }
    }

    pub(super) fn request_completion(&mut self, id: DocId, version: u64) {
        if self.completion_timer() != Some((id, version)) {
            return;
        }
        let Some(list) = self.completion_for(id) else { return };
        let (at, typed) = (list.at, list.typed);
        let path = self.shown_doc().expect("checked above").path.clone();
        if self.doc_machine(id).is_remote() || self.lsp.hub.status(&path) == Status::None {
            self.complete_nearby(id, at);
            return;
        }
        self.lsp_sync_doc(id);
        if let Ok(request) = self.lsp.hub.secondary_completion(&path, (at.line, at.column), typed)
            && let Some(Popup { kind: PopupKind::Completion(list), .. }) = &mut self.editor_popup
        {
            list.state = State::WaitingForClasses(request);
            return;
        }
        self.primary_completion(id, at, typed);
    }

    fn primary_completion(&mut self, id: DocId, at: Position, typed: Option<char>) {
        let Some((_, file)) = self.doc(id) else { return };
        let path = file.path.clone();
        let next = match self.lsp.hub.request(&path, Request::Completion { at: (at.line, at.column), typed }) {
            Ok(id) => State::Waiting(id),
            Err(Refused::Starting(_)) => State::Initializing,
            Err(_) => return self.complete_nearby(id, at),
        };
        if let Some(Popup { kind: PopupKind::Completion(list), .. }) = &mut self.editor_popup {
            list.state = next;
        }
    }

    fn complete_nearby(&mut self, id: DocId, at: Position) {
        if let Some(t) = self.text_mut(id) {
            let items = nearby(&t.content, at);
            self.show_completions(id, items, Encoding::Utf8);
        }
    }

    /// Typing can finish before the server has loaded the project. Retry
    /// at that same caret when initialization or indexing finishes.
    pub(super) fn completion_server_changed(&mut self) {
        let Some(file) = self.shown_doc() else { return };
        let id = file.id;
        if self.completion_for(id).is_some_and(|s| matches!(s.state, State::Initializing))
            && !matches!(self.lsp.hub.status(&file.path), Status::Busy(..) | Status::Starting(_))
            && let Some(Popup { kind: PopupKind::Completion(list), .. }) = &mut self.editor_popup
        {
            list.state = State::Queued;
        }
    }

    pub(super) fn completion_answered(&mut self, request: RequestId, answer: Result<Answer, String>) {
        let Some(file) = self.shown_doc() else { return };
        let id = file.id;
        let Some(list) = self.completion_for(id) else { return };
        if matches!(list.state, State::WaitingForClasses(r) if r == request) {
            if let Ok(Answer::Completion(items, encoding)) = answer
                && !items.is_empty()
            {
                self.show_completions(id, items, encoding);
            } else {
                self.primary_completion(id, list.at, list.typed);
            }
            return;
        }
        if !matches!(list.state, State::Waiting(r) if r == request) {
            return;
        }
        if matches!(&answer, Ok(Answer::Completion(items, _)) if items.is_empty())
            && matches!(self.lsp.hub.status(&file.path), Status::Busy(..))
            && let Some(Popup { kind: PopupKind::Completion(list), .. }) = &mut self.editor_popup
        {
            list.state = State::Initializing;
            return;
        }
        if let Ok(Answer::Completion(items, encoding)) = answer {
            self.show_completions(id, items, encoding);
        } else {
            self.editor_popup = None;
        }
    }

    fn show_completions(&mut self, id: DocId, mut items: Vec<Completion>, encoding: Encoding) {
        let Some(list) = self.completion_for(id) else { return };
        let at = list.at;
        let manual = list.manual;
        let Some(doc) = self.text_mut(id) else { return };
        let Some(line) = doc.content.line(at.line) else { return };
        let word = prefix(&line.text, at.column);
        items.retain(|item| {
            let mut query = word;
            if let Some(range) = item.range {
                if range.start.line as usize != at.line
                    || range.end.line != range.start.line
                    || range.start.character > range.end.character
                {
                    return false;
                }
                let start = encoding.column(&line.text, range.start.character);
                let end = encoding.column(&line.text, range.end.character);
                if start > at.column || end < at.column {
                    return false;
                }
                query = &line.text[start..at.column];
            }
            query.is_empty() || item.filter_text.to_lowercase().starts_with(&query.to_lowercase())
        });
        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text).then_with(|| a.label.cmp(&b.label)));
        if items.is_empty() {
            self.editor_popup = None;
            if manual {
                self.lsp.note = Some((id, self.nothing_found(id, "No completions here.")));
            }
        } else if let Some(Popup { kind: PopupKind::Completion(list), .. }) = &mut self.editor_popup {
            list.state = State::Ready { items, encoding, picked: 0 };
        }
    }

    pub(super) fn step_completion(&mut self, id: DocId, rows: isize) {
        if let Some(Popup {
            doc,
            kind: PopupKind::Completion(Suggestions { state: State::Ready { items, picked, .. }, .. }),
            ..
        }) = &mut self.editor_popup
            && *doc == id
        {
            *picked = picked.saturating_add_signed(rows).min(items.len() - 1);
        }
    }

    pub(super) fn accept_completion(&mut self, id: DocId, index: Option<usize>) -> Task<Message> {
        if self.shown_doc().is_none_or(|f| f.id != id) || self.completion_for(id).is_none() {
            return Task::none();
        }
        let Some(Popup {
            kind: PopupKind::Completion(Suggestions { at, state: State::Ready { mut items, encoding, picked }, .. }),
            ..
        }) = self.editor_popup.take()
        else {
            return Task::none();
        };
        let index = index.unwrap_or(picked);
        if index >= items.len() {
            return Task::none();
        }
        let item = items.swap_remove(index);
        let Some(doc) = self.text_mut(id) else { return Task::none() };
        let range = item.range.unwrap_or_else(|| {
            let line = doc.content.line(at.line).expect("current caret line");
            let start = at.column - prefix(&line.text, at.column).len();
            let end =
                at.column + line.text[at.column..].find(|c| !identifier(c)).unwrap_or(line.text.len() - at.column);
            let pos = |byte| Pos { line: at.line as u32, character: encoding.character(&line.text, byte) };
            Range { start: pos(start), end: pos(end) }
        });
        let (new_text, placeholder) = if item.snippet {
            let expanded = editor_core::snippets::parse_snippet(&item.new_text);
            let stop = expanded.tabstops.first().and_then(|s| s.ranges.first());
            let (start, end) = stop.map_or((expanded.final_offset, expanded.final_offset), |r| (r.start, r.end));
            (expanded.text, Some((start, end)))
        } else {
            (item.new_text, None)
        };
        let mut edits = vec![TextEdit { range, new_text }];
        edits.extend(item.additional_edits);
        if self.edit_doc(id, &edits, encoding, edits::Caret::Complete(placeholder)) {
            return self.text_changed(id);
        }
        Task::none()
    }

    pub(super) fn completion_menu<'a>(&self, id: DocId, list: &'a Suggestions) -> Option<Element<'a, Message>> {
        self.completion_for(id)?;
        let State::Ready { items, picked, .. } = &list.state else { return None };
        let mut rows = column![];
        let first = picked / ROWS * ROWS;
        for (index, item) in items.iter().enumerate().skip(first).take(ROWS) {
            rows = rows.push(
                button(text(&item.label).font(theme::MONO).size(13).wrapping(text::Wrapping::None))
                    .padding([3, 8])
                    .width(Length::Fill)
                    .style(theme::list_button(index == *picked))
                    .on_press(Message::Editor(EditorMsg::AcceptCompletion(id, Some(index)))),
            );
        }
        if items.len() > ROWS {
            let step = |label, rows, enabled: bool| {
                button(text(label).size(12))
                    .style(theme::row_button)
                    .on_press_maybe(enabled.then_some(Message::Editor(EditorMsg::StepCompletion(id, rows))))
            };
            let end = (first + ROWS).min(items.len());
            rows = rows.push(
                row![
                    step("Previous", -(ROWS as isize), first > 0),
                    text(format!("{}–{} of {}", first + 1, end, items.len())).size(12),
                    step("Next", ROWS as isize, end < items.len())
                ]
                .spacing(5)
                .align_y(iced::Alignment::Center),
            );
        }
        Some(container(rows).padding(4).width(300).style(theme::menu).into())
    }
}
