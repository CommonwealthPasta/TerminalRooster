//! Finding things on the map by their names: what is found lights up on the
//! map of the whole project as one types, and is listed beside it.

use iced::keyboard::key::Physical;
use iced::keyboard::{Key, Modifiers};
use iced::widget::{Column, button, column, container, operation, row, text};
use iced::{Alignment, Element, Length, Task};
use serde_json::{Value, json};
use termroost_core::code_map::outline::ItemKind;
use termroost_core::code_map::scene::{Options, Part, Sight, with_folder};
use termroost_core::mcp::ToolResult;

use super::{MapDoc, MapMsg};
use crate::app::{App, Message};
use crate::editor::DocId;
use crate::icons::Icon;
use crate::keymap::Action;
use crate::sidebar::muted_text;
use crate::theme::{self, MONO, SEMIBOLD, TEXT_SM};
use crate::ui;

/// Widget id of the box what is looked for is typed in.
pub const INPUT: &str = "code-map-search";
/// The most that is listed: what is looked for is better said then.
const MAX_FOUND: usize = 200;
/// The most an agent is told of.
const MAX_TOLD: usize = 40;

impl MapDoc {
    pub(super) fn search(&mut self, query: String) {
        self.query = query;
        // The list is there to be seen again.
        self.picked = None;
        self.look_for();
        self.version += 1;
        self.gather();
    }

    /// Looks again for what is looked for.
    pub(super) fn look_for(&mut self) {
        self.found = self.sight().find(&self.query);
        let parts = &self.overall.parts;
        self.found_at = if self.is_whole {
            self.found.iter().filter_map(|part| parts.find(part)).collect()
        } else {
            Default::default()
        };
    }

    /// Goes to what was found after the picked one, or before it, and round
    /// past either end.
    pub(super) fn next_found(&mut self, back: bool) {
        if self.found.is_empty() {
            return;
        }
        let here = self.found_now();
        let last = self.found.len() - 1;
        let next = match (here, back) {
            (None, false) => 0,
            (None, true) => last,
            (Some(at), false) => {
                if at == last {
                    0
                } else {
                    at + 1
                }
            }
            (Some(at), true) => at.checked_sub(1).unwrap_or(last),
        };
        let part = self.found[next].clone();
        // Standing at it already, with something in it picked: at it, so that
        // the next one comes after it.
        if !self.visit(&part) && !self.is_whole {
            self.picked = None;
            self.gather();
        }
    }

    /// Which of what was found one is at.
    fn found_now(&self) -> Option<usize> {
        let at = match (&self.picked, &self.scope) {
            (Some(part), _) => part.clone(),
            (None, Some(scope)) if !self.is_whole => super::part_at(scope.clone()),
            _ => return None,
        };
        self.found.iter().position(|part| *part == at)
    }

    /// What has the words of `query`, for an agent: with tests, and as it
    /// is now, whatever the map is compared with.
    pub(super) fn tells_of(&self, query: &str) -> ToolResult {
        let options = Options { tests: true, types: true };
        let sight = Sight { now: &self.now, before: None, options };
        let found = sight.find(query);
        let at = |file: &str| {
            let path = file.split('/').fold(self.root.clone(), |path, part| path.join(part));
            path.to_string_lossy().into_owned()
        };
        let one = |part: &Part| -> Value {
            match part {
                Part::Folder(folder) => json!({ "place": at(folder), "kind": "folder" }),
                Part::File(file) => json!({ "place": at(file), "kind": "file" }),
                Part::Outside(place) => json!({ "place": place.end(), "kind": "not code of this project" }),
                Part::Item(place) => {
                    let about = self.now.places.get(place);
                    let kind = match about.and_then(|about| about.kind) {
                        Some(ItemKind::Function) => "function",
                        _ => "type",
                    };
                    let count = |end: fn(&(_, _)) -> &_| self.now.uses.keys().filter(|ends| end(ends) == place).count();
                    json!({
                        "place": format!("{}#{}", at(&place.file), place.name),
                        "kind": kind,
                        "line": about.map(|about| about.line + 1),
                        "used_by": count(|(_, to)| to),
                        "uses": count(|(from, _)| from),
                    })
                }
            }
        };
        let mut said = json!({ "found": found.iter().take(MAX_TOLD).map(one).collect::<Vec<_>>() });
        if found.len() > MAX_TOLD {
            said["more"] = json!(found.len() - MAX_TOLD);
        }
        if !self.is_drawn() {
            said["incomplete"] = json!("The map is still being made: the counts may be too low.");
        }
        ToolResult::ok(serde_json::to_string_pretty(&said).expect("serializes"))
    }
}

impl App {
    /// A key no widget took, with a map on screen: those for finding things
    /// in the editor find them on the map.
    pub(crate) fn map_key(&mut self, key: &Key, physical: Physical, mods: Modifiers) -> Option<Task<Message>> {
        if self.dialog.is_some() || self.asks.open() {
            return None;
        }
        let (id, _) = self.shown_map()?;
        match self.keymap.editor_action(key, physical, mods)? {
            Action::EditorFind => Some(Task::batch([operation::focus(INPUT), operation::select_all(INPUT)])),
            Action::FindNext => Some(self.update_map(MapMsg::NextFound(id, false))),
            Action::FindPrevious => Some(self.update_map(MapMsg::NextFound(id, true))),
            _ => None,
        }
    }

    /// The box to type in what is looked for.
    pub(super) fn view_map_search<'a>(&'a self, id: DocId, map: &'a MapDoc) -> Element<'a, Message> {
        let hint = self.keymap.hint("Search the map", Action::EditorFind);
        let input = ui::input(&hint, &map.query)
            .id(INPUT)
            .on_input(move |query| Message::Map(MapMsg::Query(id, query)))
            .on_submit(Message::Map(MapMsg::NextFound(id, self.held.shift())))
            .width(Length::Fill);
        let clear = (!map.query.is_empty())
            .then(|| ui::icon_button(Icon::Close, Message::Map(MapMsg::Query(id, String::new())), "Clear"));
        row![input, clear].spacing(4).align_y(Alignment::Center).into()
    }
}

/// What was found, to go to.
pub(super) fn view_found<'a>(id: DocId, map: &'a MapDoc) -> Element<'a, Message> {
    if map.found.is_empty() {
        let hidden = !map.options.tests;
        let hint = if hidden { "Tests and examples are left out until you turn on Tests." } else { "" };
        return column![muted_text("Nothing is called so."), (hidden).then(|| muted_text(hint))].spacing(5).into();
    }
    let now = map.found_now();
    let mut list = Column::new().spacing(1);
    for (at, part) in map.found.iter().enumerate().take(MAX_FOUND) {
        let (name, font, way) = match part {
            Part::Folder(folder) => {
                let name = folder.strip_suffix("/src").unwrap_or(folder);
                (name.rsplit('/').next().unwrap_or(name), SEMIBOLD, &**folder)
            }
            Part::File(file) => (file.rsplit('/').next().unwrap_or(file), theme::UI, &**file),
            Part::Item(place) => (&*place.name, MONO, with_folder(&place.file)),
            Part::Outside(place) => (place.outside_name().unwrap_or_default(), SEMIBOLD, "Not code of this project"),
        };
        let label = column![
            text(name).size(TEXT_SM).font(font).wrapping(text::Wrapping::Glyph),
            muted_text(way).size(11).wrapping(text::Wrapping::Glyph),
        ];
        let go = button(label)
            .width(Length::Fill)
            .padding([4, 7])
            .style(theme::list_button(now == Some(at)))
            .on_press(Message::Map(MapMsg::Go(id, part.scope())));
        list = list.push(go);
    }
    if map.found.len() > MAX_FOUND {
        list = list.push(muted_text(format!("and {} more", map.found.len() - MAX_FOUND)));
    }
    let top = row![ui::heading("Found"), ui::count_label(map.found.len())].spacing(6).align_y(Alignment::Center);
    column![top, container(ui::scroll(list)).height(Length::Fill)].spacing(5).into()
}
