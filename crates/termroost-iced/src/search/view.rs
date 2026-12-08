//! The search dialog as drawn: its tabs, its fields, the list of matches,
//! and the lines around the selected one.
//!
//! The list makes only the lines in view (a search can list thousands of
//! matches): its lines are all as tall, so those above and below take one
//! empty space each.

use std::borrow::Cow;

use iced::alignment::Horizontal;
use iced::widget::text::{Span, Wrapping};
use iced::widget::tooltip::Position;
use iced::widget::{Column, button, column, container, mouse_area, rich_text, row, space, span, text};
use iced::{Alignment, Color, Element, Length, Padding, Theme, mouse};

use super::{
    AROUND_HEADER, AROUND_MATCH, Field, Flag, Folder, LINE, LINE_TEXT, REPLACE_INPUT, RESULTS, ROW, RowRef,
    SEARCH_INPUT, Search, SearchMsg, Target,
};
use crate::app::{App, Message};
use crate::dialogs::{DialogParts, modal};
use crate::file_icons::{self, Hues};
use crate::icons::{Icon, icon};
use crate::keymap::Action;
use crate::sidebar::{muted_text, short_dir};
use crate::theme::{self, MONO, SEMIBOLD, TEXT, TEXT_SM, Tone};
use crate::ui::{self, icon_button, tip};
use termroost_core::search::engine::{ContextLine, Hit};

/// Lines of the list made above and below those in view, so that scrolling
/// a little shows them at once.
const SPARE: usize = 8;
/// The width of the line numbers of the list.
const NUMBERS: f32 = 44.0;
/// What a switch or a fold button takes left of the fields, which the
/// fields below the first leave empty.
const LEFT: f32 = 22.0;

fn msg(m: SearchMsg) -> Message {
    Message::Search(m)
}

/// The colors behind pieces of text, which a piece is given as it is made.
#[derive(Clone, Copy)]
struct Inks {
    found: Color,
    added: Color,
    removed: Color,
}

impl Inks {
    fn of(t: &Theme) -> Inks {
        let diff = theme::diff_colors(t);
        Inks { found: theme::found(t), added: diff.added, removed: diff.removed }
    }
}

fn faint(t: &Theme) -> text::Style {
    text::Style { color: Some(theme::faint(t)) }
}

/// A switch of the search: lit while it is on.
fn flag_button<'a>(label: &'a str, on: bool, flag: Flag, what: &'a str) -> Element<'a, Message> {
    let face = text(label).size(TEXT_SM).font(MONO).wrapping(Wrapping::None);
    let switch = button(face).padding([5, 8]).style(theme::choice_button(on)).on_press(msg(SearchMsg::Toggle(flag)));
    tip(switch, what, Position::Bottom)
}

/// A button small enough for a line of the list.
fn line_button<'a>(label: &'a str, press: Option<SearchMsg>) -> Element<'a, Message> {
    button(text(label).size(TEXT_SM).wrapping(Wrapping::None))
        .padding([2, 8])
        .style(theme::button_ghost)
        .on_press_maybe(press.map(msg))
        .into()
}

/// The searches of the folder, each on a tab.
fn tabs(folder: &Folder) -> Element<'_, Message> {
    let tab = |search: &Search| -> Element<'_, Message> {
        let selected = search.id == folder.shown;
        let font = if selected { SEMIBOLD } else { theme::UI };
        let name = container(text(search.label()).size(TEXT_SM).font(font).wrapping(Wrapping::None))
            .padding([3, 10])
            .style(theme::note_tab(selected));
        let name =
            mouse_area(name).on_press(msg(SearchMsg::ShowTab(search.id))).interaction(mouse::Interaction::Pointer);
        row![name, icon_button(Icon::Close, msg(SearchMsg::CloseTab(search.id)), "Close")]
            .align_y(Alignment::Center)
            .into()
    };
    let strip = container(row(folder.tabs.iter().map(tab)).spacing(4).wrap()).width(Length::Fill);
    let mut line = row![strip, icon_button(Icon::Plus, msg(SearchMsg::NewTab), "New search")]
        .spacing(6)
        .align_y(Alignment::Center);
    // Nothing to close in one search with nothing in it.
    if folder.tabs.len() > 1 || folder.tabs.iter().any(|s| !s.is_empty()) {
        line = line.push(ui::small("Close all", theme::button_secondary).on_press(msg(SearchMsg::CloseAll)));
    }
    line.into()
}

/// Asks before every listed match is replaced.
fn question(search: &Search) -> Element<'_, Message> {
    let line = row![
        text(search.question()).size(TEXT).width(Length::Fill),
        ui::small("Cancel", theme::button_secondary).on_press(msg(SearchMsg::KeepAll)),
        ui::small("Replace all", theme::button_danger).on_press(msg(SearchMsg::ReplaceAll)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    ui::note(Tone::Warning, line)
}

/// What the search found, in a line, and what is done to the whole list.
fn status(search: &Search) -> Element<'_, Message> {
    let mut line = row![muted_text(search.status()).width(Length::Fill)].spacing(6).align_y(Alignment::Center);
    if search.ran.is_some() {
        line = line.push(icon_button(Icon::Refresh, msg(SearchMsg::Again), "Search again"));
    }
    if !search.files.is_empty() {
        let all_folded = search.files.iter().all(|f| search.folded.contains(&f.path));
        let (label, fold) = if all_folded { ("Expand all", false) } else { ("Collapse all", true) };
        line = line.push(ui::small(label, theme::button_secondary).on_press(msg(SearchMsg::FoldAll(fold))));
    }
    line.into()
}

/// The pieces of a listed match's line: what was found is marked, or, when
/// something is typed to replace it, struck out and followed by that.
fn hit_spans<'a>(search: &Search, hit: &'a Hit, inks: Inks) -> Vec<Span<'a>> {
    // A tab would jump to the next stop of a line that starts elsewhere.
    let piece = |text: &'a str| -> Cow<'a, str> {
        if text.contains('\t') { text.replace('\t', " ").into() } else { text.into() }
    };
    let found = piece(&hit.preview[hit.span.clone()]);
    let mut spans = vec![span(piece(&hit.preview[..hit.span.start]))];
    match search.shown_replacement(hit) {
        Some(new) => {
            spans.push(span(found).background(inks.removed).strikethrough(true));
            spans.push(span(new).background(inks.added));
        }
        None => spans.push(span(found).background(inks.found)),
    }
    spans.push(span(piece(&hit.preview[hit.span.end..])));
    spans
}

/// A match in the list: its line's number and text.
fn hit_line(search: &Search, (file, at): (usize, usize), inks: Inks) -> Element<'_, Message> {
    let hit = &search.files[file].hits[at];
    let selected = search.selected == Some((file, at));
    let number = text((hit.line + 1).to_string())
        .size(TEXT_SM)
        .font(MONO)
        .width(NUMBERS)
        .align_x(Horizontal::Right)
        .wrapping(Wrapping::None)
        .style(faint);
    let found = rich_text(hit_spans(search, hit, inks)).size(TEXT_SM).font(MONO).wrapping(Wrapping::None);
    let mut line = row![space::horizontal().width(LEFT - 6.0), number, container(found).width(Length::Fill).clip(true)]
        .spacing(10)
        .align_y(Alignment::Center);
    // What can be done with a match is offered on the selected one.
    if selected {
        if search.replacing {
            let replace = search.can_replace(file).then_some(SearchMsg::Replace(Target::Hit(file, at)));
            line = line.push(line_button("Replace", replace));
        }
        line = line.push(icon_button(Icon::Close, msg(SearchMsg::Dismiss(file, Some(at))), "Dismiss"));
    }
    let line = container(line).center_y(ROW).width(Length::Fill).style(theme::picked_line(selected));
    mouse_area(line)
        .on_press(msg(SearchMsg::Select(file, at)))
        .on_double_click(msg(SearchMsg::OpenHit(file, at)))
        .interaction(mouse::Interaction::Pointer)
        .into()
}

/// A file in the list, over its matches: its name, the folder it is in,
/// and how many matches it has.
fn file_line(search: &Search, at: usize, hues: Hues) -> Element<'_, Message> {
    let file = &search.files[at];
    let name = file.path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let folder = file.path.parent().map(|dir| search.name_of(dir)).unwrap_or_default();
    let chevron = if search.is_folded(at) { Icon::ChevronRight } else { Icon::ChevronDown };
    let look = file_icons::file(&name);
    let label = row![
        icon(chevron, 12.0, theme::muted),
        file_icons::icon(look, hues, false, 14.0),
        text(name).size(TEXT).font(SEMIBOLD).wrapping(Wrapping::None),
        container(muted_text(folder).wrapping(Wrapping::None)).width(Length::Fill).clip(true),
        ui::badge(file.hits.len().to_string(), Tone::Neutral),
    ]
    .spacing(6)
    .height(Length::Fill)
    .align_y(Alignment::Center);
    let fold = button(label)
        .width(Length::Fill)
        .height(ROW)
        .padding([0, 6])
        .style(theme::row_button)
        .on_press(msg(SearchMsg::Fold(at)));
    let mut line = row![fold].spacing(2).align_y(Alignment::Center);
    if search.replacing {
        let replace = search.can_replace(at).then_some(SearchMsg::Replace(Target::File(at)));
        line = line.push(line_button("Replace", replace));
    }
    line.push(icon_button(Icon::Close, msg(SearchMsg::Dismiss(at, None)), "Dismiss")).height(ROW).into()
}

/// The pieces of a line around a match: what matches in it is marked.
fn line_spans(line: &ContextLine, inks: Inks) -> Vec<Span<'_>> {
    let text = line.text.as_str();
    let mut spans = Vec::with_capacity(2 * line.marks.len() + 1);
    let mut at = 0;
    for mark in &line.marks {
        let (start, end) = (mark.start.max(at), mark.end.max(at));
        if start < end {
            spans.push(span(&text[at..start]));
            spans.push(span(&text[start..end]).background(inks.found));
            at = end;
        }
    }
    spans.push(span(&text[at..]));
    spans
}

/// The lines around the selected match, `height` tall with their header:
/// the file as it is now, the match's own line marked.
fn around_match<'a>(search: &'a Search, height: f32, inks: Inks) -> Element<'a, Message> {
    let frame = |content: Element<'a, Message>| -> Element<'a, Message> {
        container(content).width(Length::Fill).height(height).style(theme::list_box).into()
    };
    let Some(around) = &search.around else { return frame(space::horizontal().into()) };
    let name = format!("{}:{}", search.name_of(&around.path), around.line + 1);
    let header = container(muted_text(name).wrapping(Wrapping::None))
        .padding([0, 10])
        .center_y(AROUND_HEADER - 1.0)
        .width(Length::Fill)
        .clip(true);
    let lines = match &around.lines {
        Ok(lines) => lines,
        Err(why) => return frame(column![header, ui::divider(), container(muted_text(why)).padding(10)].into()),
    };
    // A character of the monospaced font is 0.6 of its size wide.
    let digits = (lines.first + lines.lines.len()).max(1).ilog10() + 1;
    let numbers = digits as f32 * LINE_TEXT * 0.6 + 10.0;
    let shown = lines.lines.iter().enumerate().map(|(i, line)| {
        let n = lines.first + i;
        let own = n == around.line as usize;
        let number = text((n + 1).to_string())
            .size(LINE_TEXT)
            .font(MONO)
            .width(numbers)
            .align_x(Horizontal::Right)
            .wrapping(Wrapping::None)
            .style(if own { ui::muted } else { faint });
        let code = rich_text(line_spans(line, inks)).size(LINE_TEXT).font(MONO).wrapping(Wrapping::None);
        container(row![number, code].spacing(12).align_y(Alignment::Center))
            .center_y(LINE)
            .width(Length::Fill)
            .clip(true)
            .style(theme::picked_line(own))
            .into()
    });
    let list = ui::scroll(Column::with_children(shown).padding(Padding::ZERO.right(10.0)))
        .id(AROUND_MATCH)
        .height(height - AROUND_HEADER);
    frame(column![header, ui::divider(), list].into())
}

impl App {
    /// The dialog: the folder's searches on tabs, and the one shown.
    pub(crate) fn view_search(&self) -> Element<'_, Message> {
        let width = (self.prefs.window.map_or(1400.0, |w| w.width) - 96.0).clamp(480.0, 1040.0);
        let searches = &self.searches;
        let (Some(root), Some(folder), Some(search)) = (searches.root(), searches.folder(), searches.shown()) else {
            return modal(DialogParts::new("Search", muted_text("No folder to search.")), width, true);
        };
        let inks = Inks::of(&self.theme());
        let (list, around) = self.search_heights();
        let mut body = column![tabs(folder), self.search_fields(search)].spacing(10);
        // One thing is said at a time (see `search_heights`).
        if let Some(why) = search.why_not() {
            body = body.push(ui::note_text(Tone::Danger, why));
        } else if search.asking {
            body = body.push(question(search));
        } else if let Some(said) = &search.said {
            let tone = if said.failed { Tone::Warning } else { Tone::Success };
            body = body.push(ui::note_text(tone, &said.text));
        }
        let hints = muted_text("↑ ↓ select  ·  Enter open  ·  Esc close");
        body = body
            .push(status(search))
            .push(self.search_list(search, list, inks))
            .push(around_match(search, around, inks))
            .push(hints);
        modal(DialogParts::new(format!("Search · {}", short_dir(root, 60)), body), width, true)
    }

    /// The fields and switches of a search.
    fn search_fields<'a>(&'a self, search: &'a Search) -> Element<'a, Message> {
        let typed = |field: Field| move |text: String| msg(SearchMsg::Typed(field, text));
        let query = &search.query;
        let (chevron, label) =
            if search.replacing { (Icon::ChevronDown, "Hide replace") } else { (Icon::ChevronRight, "Replace") };
        let replacing = button(icon(chevron, 14.0, theme::muted))
            .padding(4)
            .style(theme::button_ghost)
            .on_press(msg(SearchMsg::Toggle(Flag::Replacing)));
        let find = row![
            tip(replacing, self.keymap.tip(label, Action::ReplaceInFiles), Position::Bottom),
            ui::input("Search", &query.text).id(SEARCH_INPUT).on_input(typed(Field::Text)),
            flag_button("Aa", query.match_case, Flag::MatchCase, "Match case"),
            flag_button("W", query.whole_word, Flag::WholeWord, "Whole word"),
            flag_button(".*", query.regex, Flag::Regex, "Regular expression"),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let mut fields = column![find].spacing(8);
        if search.replacing {
            let all = search.can_replace_all().then(|| msg(SearchMsg::Replace(Target::All)));
            fields = fields.push(
                row![
                    space::horizontal().width(LEFT),
                    ui::input("Replace with", &search.with.text).id(REPLACE_INPUT).on_input(typed(Field::Replace)),
                    flag_button("AB", search.with.preserve_case, Flag::PreserveCase, "Preserve case"),
                    ui::secondary("Replace all").on_press_maybe(all),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        let ignored =
            ui::check(query.ignored_too).label("Ignored files").on_toggle(|_| msg(SearchMsg::Toggle(Flag::IgnoredToo)));
        let files = row![
            space::horizontal().width(LEFT),
            ui::input("Only in: src, *.rs", &query.include).on_input(typed(Field::Include)),
            ui::input("Not in: dist, *.lock", &query.exclude).on_input(typed(Field::Exclude)),
            tip(ignored, "Also search what git ignores", Position::Bottom),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        fields.push(files).into()
    }

    /// The list of matches, `height` tall: the files, each over its matches.
    fn search_list<'a>(&'a self, search: &'a Search, height: f32, inks: Inks) -> Element<'a, Message> {
        let total = search.rows.len();
        if total == 0 {
            let hint = if search.query.text.is_empty() { "Type to search." } else { "" };
            return container(muted_text(hint))
                .padding(10)
                .width(Length::Fill)
                .height(height)
                .style(theme::list_box)
                .into();
        }
        let hues = Hues::of(&self.active_theme());
        // As far down as the list can be: it may have got shorter.
        let scroll = search.scroll.clamp(0.0, (total as f32 * ROW - height).max(0.0));
        let first = ((scroll / ROW) as usize).saturating_sub(SPARE);
        let last = (((scroll + height) / ROW).ceil() as usize + SPARE).min(total);
        let mut lines = Column::with_capacity(last - first + 2).padding(Padding::ZERO.right(10.0));
        lines = lines.push(space::vertical().height(first as f32 * ROW));
        for line in &search.rows[first..last] {
            lines = lines.push(match *line {
                RowRef { file, hit: Some(hit) } => hit_line(search, (file, hit), inks),
                RowRef { file, hit: None } => file_line(search, file, hues),
            });
        }
        lines = lines.push(space::vertical().height((total - last) as f32 * ROW));
        let list = ui::scroll(lines)
            .id(RESULTS)
            .height(height)
            .on_scroll(|view| msg(SearchMsg::Scrolled(view.absolute_offset().y)));
        container(list).width(Length::Fill).style(theme::list_box).into()
    }
}
