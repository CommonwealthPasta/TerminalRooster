//! The map's page: where one stands, the map, and beside it what was found,
//! what an agent shows, or what is said of the part picked on it.

use iced::widget::{Column, button, center, column, container, row, space, text, tooltip};
use iced::{Alignment, Element, Length};
use termroost_core::code_map::graph::{Note, Place};
use termroost_core::code_map::scene::{Change, Part, Scope, with_folder};

use super::canvas::{Map, change_tone};
use super::whole::Overview;
use super::{MapDoc, MapMsg, Tie, loading, search, trail};
use crate::app::{App, Message};
use crate::editor::DocId;
use crate::icons::{Icon, icon};
use crate::sidebar::muted_text;
use crate::theme::{self, MONO, SEMIBOLD, TEXT, TEXT_SM, Tone};
use crate::ui::{self, tip};

/// Width of what is said of the picked part.
const FACTS_WIDTH: f32 = 290.0;
/// About how many letters of the way to where one stands there is room for,
/// beside the project's name.
const WAY_CHARS: usize = 40;
/// The most lines of each of its lists: more are seldom read.
const MAX_TIES: usize = 200;

impl App {
    pub(crate) fn view_map<'a>(&'a self, id: DocId, map: &'a MapDoc) -> Element<'a, Message> {
        let head = container(self.map_head(id, map)).padding([6, 10]);
        let body: Element<'a, Message> = if map.scope.is_none() {
            match self.map_status(map) {
                Some(status) => center(loading::view_loading(status, map.first_done())).into(),
                None => center(muted_text("No code here that the map can read.")).into(),
            }
        } else {
            let canvas: Element<'a, Message> = if map.is_whole {
                let canvas = iced::widget::canvas(map.overview(id)).width(Length::Fill).height(Length::Fill);
                Element::from(canvas).map(move |did| Message::Map(MapMsg::DidOnWhole(id, did)))
            } else {
                let canvas = iced::widget::canvas(Map {
                    scene: &map.scene,
                    plan: &map.plan,
                    version: map.version,
                    camera: map.camera,
                    picked: map.picked.as_ref(),
                })
                .width(Length::Fill)
                .height(Length::Fill);
                Element::from(canvas).map(move |did| Message::Map(MapMsg::Did(id, did)))
            };
            let facts = map.picked.clone().or_else(|| match &map.scope {
                // What is looked for comes before where one stands.
                Some(Scope::Item(place)) if !map.is_whole && map.query.trim().is_empty() => {
                    Some(Part::of(place.clone()))
                }
                _ => None,
            });
            // Always there: were it to come with a click, the map would move
            // under the pointer, and take the second click for a first.
            let beside = match (facts, &map.trail) {
                (Some(part), _) => view_facts(id, map, part),
                (None, _) if !map.query.trim().is_empty() => search::view_found(id, map),
                (None, Some(trail)) if map.is_whole => trail::view_trail(id, trail),
                _ if map.facts.changed.is_empty() && map.facts.changed_uses.is_empty() => view_here(map),
                _ => view_changes(id, map),
            };
            // While the map is first made: beside it, as it can be looked at
            // meanwhile.
            let first = self.map_status(map).filter(|_| map.since.is_none());
            let first = first.map(|status| {
                let loading = loading::view_loading(status, map.first_done());
                column![ui::divider(), container(loading).center_x(Length::Fill)].spacing(12)
            });
            let beside = container(beside).height(Length::Fill);
            let beside = column![self.view_map_search(id, map), trail::view_back(id, map), beside, first].spacing(10);
            let beside = container(beside).padding([10, 12]).width(FACTS_WIDTH).height(Length::Fill);
            row![canvas, ui::vertical_divider(), beside].into()
        };
        let wanted: Vec<_> = map.links.missing().collect();
        let page = column![head, ui::divider(), body, self.language_banner(&wanted)];
        container(page).width(Length::Fill).height(Length::Fill).style(theme::terminal_frame).into()
    }

    /// The way to where one stands, how far the map is, and what it shows.
    fn map_head<'a>(&'a self, id: DocId, map: &'a MapDoc) -> Element<'a, Message> {
        let project = map.root.file_name().map_or_else(|| "Project".into(), |n| n.to_string_lossy().into_owned());
        let last = map.way.len().saturating_sub(1);
        let mut way = row![].spacing(2).align_y(Alignment::Center);
        // Deep down, only the last steps: the first is always there.
        let mut room = WAY_CHARS;
        let long = |(name, _): &&(String, Scope)| {
            room = room.saturating_sub(name.chars().count() + 3);
            room > 0
        };
        let from = last.saturating_sub(map.way.iter().rev().take_while(long).count().saturating_sub(1)).max(1);
        for (at, (name, scope)) in map.way.iter().enumerate().filter(|(at, _)| *at == 0 || *at >= from || *at == last) {
            let name = if at == 0 { project.clone() } else { name.clone() };
            if at > 0 && at == from && from > 1 {
                way = way.push(icon(Icon::ChevronRight, 10.0, theme::faint)).push(muted_text("…"));
            }
            if at > 0 {
                way = way.push(icon(Icon::ChevronRight, 10.0, theme::faint));
            }
            let font = if at == last { SEMIBOLD } else { theme::UI };
            let label = text(name).size(TEXT).font(font).wrapping(text::Wrapping::None);
            let step = button(label).padding([2, 6]).style(theme::button_ghost);
            way = way.push(step.on_press(Message::Map(MapMsg::Go(id, scope.clone()))));
        }
        let status: Option<Element<'a, Message>> = match self.map_status(map) {
            // Told beside the map.
            Some(_) if map.since.is_none() => None,
            Some(status) => Some(muted_text(status).wrapping(text::Wrapping::None).into()),
            None => unknown(map),
        };
        let broken = broken(map);
        let clear = (map.has_changes() && map.compared.is_none()).then(|| {
            let clear = ui::small("Clear changes", theme::button_ghost);
            let clear = clear.on_press(Message::Map(MapMsg::ClearChanges(id)));
            tip(clear, "Mark only what changes from now on", tooltip::Position::Bottom)
        });
        let toggle = |label: &'static str, on: bool, msg: MapMsg, what: &'static str| {
            let label = text(label).size(TEXT_SM).wrapping(text::Wrapping::None);
            let button = button(label).padding([3, 9]).style(theme::segment(on)).on_press(Message::Map(msg));
            tip(button, what, tooltip::Position::Bottom)
        };
        let way = container(way).width(Length::Fill).clip(true);
        let show = |label: &str, whole: bool| (label.to_owned(), map.is_whole == whole, MapMsg::ShowWhole(id, whole));
        let views = [show("Whole", true), show("Parts", false)].map(|(label, on, msg)| (label, on, Message::Map(msg)));
        let views = tip(
            ui::segmented(views),
            "Whole: all of the project at once\nParts: one part at a time, with all it has to do with",
            tooltip::Position::Bottom,
        );
        row![
            way,
            broken,
            status,
            clear,
            views,
            self.view_compare(id, map),
            toggle("Types", map.options.types, MapMsg::Types(id, !map.options.types), "Where types are named, too"),
            toggle("Tests", map.options.tests, MapMsg::Tests(id, !map.options.tests), "Tests and examples, too"),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }
}

impl MapDoc {
    /// The whole project, to draw.
    pub(super) fn overview(&self, id: DocId) -> Overview<'_> {
        let overall = &self.overall;
        Overview {
            id,
            shape: overall.shape,
            whole: &overall.parts,
            nest: &overall.nest,
            main: &overall.main,
            version: self.version,
            aim: overall.aim(),
            flights: overall.flights,
            picked: self.picked.as_ref().and_then(|part| overall.parts.find(part)),
            found: (!self.query.trim().is_empty()).then_some(&self.found_at),
            stops: &self.stops,
            stop: self.trail.as_ref().and_then(|trail| trail.at),
        }
    }
}

/// What was said of code that isn't there any more.
fn broken<'a>(map: &MapDoc) -> Option<Element<'a, Message>> {
    let gone = &map.now.broken;
    let said = match gone.len() {
        0 => return None,
        1 => "1 broken link".to_owned(),
        n => format!("{n} broken links"),
    };
    let mut label = String::from("Links to code that is gone");
    for one in gone.iter().take(6) {
        let to = one.to.as_deref().map(|to| format!(" → {to}")).unwrap_or_default();
        label.push_str(&format!("\n{}{to}: {}", one.from, one.label));
    }
    Some(tip(ui::badge(said, Tone::Warning), label, tooltip::Position::Bottom))
}

/// How much the servers couldn't say, so nobody takes the map for more than
/// it is.
fn unknown<'a>(map: &MapDoc) -> Option<Element<'a, Message>> {
    let count: usize = map.now.unknown.values().sum();
    if count == 0 {
        return None;
    }
    let mut files: Vec<_> = map.now.unknown.iter().collect();
    files.sort_by_key(|(file, n)| (std::cmp::Reverse(**n), (*file).clone()));
    let mut label = String::from("Names no language server could place.\nMost are code that isn't built here.");
    for (file, n) in files.iter().take(6) {
        label.push_str(&format!("\n{n}  {file}"));
    }
    let share = count as f32 * 100.0 / map.progress.total.max(1) as f32;
    let said = if share < 0.1 { "<0.1% unresolved".to_owned() } else { format!("{share:.1}% unresolved") };
    Some(tip(muted_text(said).wrapping(text::Wrapping::None), label, tooltip::Position::Bottom))
}

/// Where one stands, with nothing picked and nothing changed.
fn view_here<'a>(map: &'a MapDoc) -> Element<'a, Message> {
    let name = match map.way.last() {
        Some((name, _)) if !name.is_empty() => name.clone(),
        _ => map.root.file_name().map_or_else(|| "Project".into(), |n| n.to_string_lossy().into_owned()),
    };
    let (about, hint) = if map.is_whole {
        let nodes = &map.overall.parts.nodes;
        let files = nodes.iter().filter(|node| matches!(node.block.part, Part::File(_))).count();
        let files = if files == 1 { "1 file".to_owned() } else { format!("{files} files") };
        let hint = "Code stands left of what it uses. Only the strongest arrows are drawn: click a part to see all \
                    of its own.";
        (format!("{files} · {}", nodes.first().map(|node| super::canvas::about(&node.block)).unwrap_or_default()), hint)
    } else {
        let parts = map.scene.blocks.iter().filter(|b| !b.outside).count();
        let parts = if parts == 1 { "1 part".to_owned() } else { format!("{parts} parts") };
        (parts, "Click a part to see what uses it, double-click to go in.")
    };
    column![
        text(name).size(14).font(SEMIBOLD).wrapping(text::Wrapping::WordOrGlyph),
        muted_text(about),
        muted_text(hint),
    ]
    .spacing(5)
    .into()
}

/// What changed in what is shown, in words.
fn view_changes<'a>(id: DocId, map: &'a MapDoc) -> Element<'a, Message> {
    let title = column![
        text("Changes").size(14).font(SEMIBOLD),
        muted_text(map.compared_with()).wrapping(text::Wrapping::WordOrGlyph),
    ]
    .spacing(5);
    let mut places = Column::new().spacing(1);
    for (place, change) in map.facts.changed.iter().take(MAX_TIES) {
        let label = column![
            row![name_of(place), mark(*change)].spacing(6).align_y(Alignment::Center),
            muted_text(with_folder(&place.file)).size(11).wrapping(text::Wrapping::None),
        ];
        places = places.push(go_button(id, place, label));
    }
    let mut uses = Column::new().spacing(1);
    for detail in map.facts.changed_uses.iter().take(MAX_TIES) {
        let label = column![
            row![name_of(&detail.from), detail.change.map(mark)].spacing(6).align_y(Alignment::Center),
            row![muted_text("→"), name_of(&detail.to)].spacing(6).align_y(Alignment::Center),
        ];
        uses = uses.push(go_button(id, &detail.from, label));
    }
    let list = |heading: &'static str, count: usize, list: Column<'a, Message>| {
        let top = row![ui::heading(heading), ui::count_label(count)].spacing(6).align_y(Alignment::Center);
        let more = (count > MAX_TIES).then(|| muted_text(format!("and {} more", count - MAX_TIES)));
        (count > 0).then(|| column![top, list, more].spacing(5))
    };
    let lists = column![
        list("Functions and types", map.facts.changed.len(), places),
        list("Uses between others", map.facts.changed_uses.len(), uses),
        space::vertical().height(4),
    ]
    .spacing(14);
    column![title, ui::scroll(lists).height(Length::Fill)].spacing(12).into()
}

/// A place's name in a list.
fn name_of<'a>(place: &'a Place) -> text::Text<'a> {
    let name = match place.outside_name() {
        Some(name) => name,
        None if place.is_top() => "Top of the file",
        None => &*place.name,
    };
    text(name).size(TEXT_SM).font(MONO).wrapping(text::Wrapping::Glyph).width(Length::Fill)
}

fn mark<'a>(change: Change) -> Element<'a, Message> {
    let said = match change {
        Change::Added => "new",
        Change::Removed => "gone",
        Change::Changed => "changed",
    };
    ui::badge(said, change_tone(change))
}

/// A line of a list that goes to `place`.
fn go_button<'a>(id: DocId, place: &Place, label: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    button(label)
        .width(Length::Fill)
        .padding([4, 7])
        .style(theme::list_button(false))
        .on_press(Message::Map(MapMsg::Go(id, Scope::Item(place.clone()))))
        .into()
}

/// What is said of `part`: what it is, what uses it, and what it uses.
fn view_facts<'a>(id: DocId, map: &'a MapDoc, part: Part) -> Element<'a, Message> {
    let (name, file) = match &part {
        Part::Folder(folder) => (folder.rsplit('/').next().unwrap_or_default().to_owned(), folder.to_string()),
        Part::File(file) => (file.rsplit('/').next().unwrap_or_default().to_owned(), file.to_string()),
        Part::Item(place) if place.is_top() => ("Top of the file".to_owned(), place.file.to_string()),
        Part::Item(place) => (place.name.to_string(), place.file.to_string()),
        Part::Outside(place) => {
            (place.outside_name().unwrap_or_default().to_owned(), "Not code of this project".into())
        }
    };
    let code = match &part {
        Part::Folder(_) | Part::Outside(_) => None,
        Part::File(file) => Some(Place::top(file.clone())),
        Part::Item(place) => Some(place.clone()),
    };
    let enter = (map.is_whole || map.scope.as_ref() != Some(&part.scope())).then(|| {
        let is_item = matches!(part, Part::Item(_) | Part::Outside(_));
        let (label, go) = match (map.is_whole, is_item) {
            (true, false) => ("Zoom in", MapMsg::Go(id, part.scope())),
            (_, true) => ("Focus", MapMsg::Focus(id, part.scope())),
            (false, false) => ("Open", MapMsg::Focus(id, part.scope())),
        };
        ui::small(label, theme::button_secondary).on_press(Message::Map(go))
    });
    let code = code.map(|place| {
        ui::small("Show code", theme::button_secondary).on_press(Message::Map(MapMsg::OpenCode(id, place)))
    });
    let title = column![
        text(name).size(14).font(SEMIBOLD).wrapping(text::Wrapping::WordOrGlyph),
        muted_text(file).wrapping(text::Wrapping::WordOrGlyph),
        row![enter, code].spacing(6),
    ]
    .spacing(5);
    let notes = map.facts.notes.iter().map(|(place, note)| view_note(id, place, None, note));
    let notes =
        (!map.facts.notes.is_empty()).then(|| column![ui::heading("Notes"), Column::with_children(notes)].spacing(5));
    let lists = column![
        notes,
        ties(id, "Used by", &map.facts.used_by),
        ties(id, "Uses", &map.facts.uses),
        space::vertical().height(4),
    ]
    .spacing(14);
    column![title, ui::scroll(lists).height(Length::Fill)].spacing(12).into()
}

fn ties<'a>(id: DocId, heading: &'a str, ties: &'a [Tie]) -> Element<'a, Message> {
    let top = row![ui::heading(heading), ui::count_label(ties.len())].spacing(6).align_y(Alignment::Center);
    let mut list = Column::new().spacing(1);
    for tie in ties.iter().take(MAX_TIES) {
        list = list.push(view_tie(id, tie));
    }
    if ties.len() > MAX_TIES {
        list = list.push(muted_text(format!("and {} more", ties.len() - MAX_TIES)));
    }
    if ties.is_empty() {
        list = list.push(muted_text("Nothing"));
    }
    column![top, list].spacing(5).into()
}

fn view_tie<'a>(id: DocId, tie: &'a Tie) -> Element<'a, Message> {
    let outside = tie.place.outside_name().is_some();
    let file = if outside { "Not code of this project" } else { with_folder(&tie.place.file) };
    let guess = tie
        .guess
        .then(|| tip(ui::badge("by name", Tone::Neutral), "No language server confirmed it", tooltip::Position::Left));
    let times = (tie.times > 1).then(|| ui::count_label(tie.times as usize));
    let label = column![
        row![name_of(&tie.place), tie.change.map(mark), guess, times].spacing(6).align_y(Alignment::Center),
        muted_text(file).size(11).wrapping(text::Wrapping::None),
    ];
    let notes = tie.said.iter().map(|(from, to, note)| view_note(id, from, Some(to), note));
    column![go_button(id, &tie.place, label), Column::with_children(notes)].into()
}

/// Something said of `from`, or of what it has to do with `to`, and a
/// button to take it back.
fn view_note<'a>(id: DocId, from: &Place, to: Option<&Place>, note: &'a Note) -> Element<'a, Message> {
    let stale = note.stale.then(|| {
        let mark = ui::badge("check", Tone::Warning);
        tip(mark, "The code changed since this was written", tooltip::Position::Left)
    });
    let take_back = MapMsg::Unsay(id, from.clone(), to.cloned(), note.label.clone());
    let label = text(note.label.as_str()).size(TEXT_SM).wrapping(text::Wrapping::WordOrGlyph).width(Length::Fill);
    container(
        row![label, stale, ui::icon_button(Icon::Close, Message::Map(take_back), "Remove")]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .padding(iced::Padding { left: 7.0, ..iced::Padding::ZERO })
    .into()
}
