//! Draws the whole project at once, each part in the one that holds it.
//! From far off, a file is a box with its name, and its functions are specks
//! in it; closer up they have names of their own. Arrows go between the
//! parts whose names can be read, so there are never more of them than can
//! be followed.
//!
//! The wheel zooms around the pointer, dragging moves the map, a click
//! picks a part, and a double click goes to it.

use std::cell::Cell;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use iced::advanced::mouse::{self, click};
use iced::advanced::text::Alignment as TextAlign;
use iced::alignment::Vertical;
use iced::widget::canvas::{self, Action, Event, Frame, Geometry, LineDash, Path, Stroke, Text};
use iced::{Color, Font, Point, Rectangle, Size, Theme, Vector, window};
use termroost_core::code_map::outline::ItemKind;
use termroost_core::code_map::scene::{Arrow, Change, Part};
use termroost_core::code_map::whole::Whole;

use super::canvas::{about, change_tone, cut};
use super::layout::{strength, tag, tag_width};
use super::nest::Nest;
use crate::editor::DocId;
use crate::theme::{self, MONO, SEMIBOLD, Tone, UI};

const MARGIN: f32 = 14.0;
/// Below the map: what the pointer is at.
const FOOT: f32 = 26.0;
const STEP: f32 = 1.2;
/// Wheel travel in pixels (from a touchpad) that counts as one notch.
const NOTCH_PIXELS: f32 = 50.0;
/// How far the pointer moves with the button held before it drags the map.
const DRAG: f32 = 4.0;
const MAX_SCALE: f32 = 4.0;
/// What one goes to is shown no larger than this, so that what is around it
/// can be seen.
const CLOSE: f32 = 1.35;
/// How long going from one place to another takes, and to one far off.
const FLIGHT: Duration = Duration::from_millis(320);
const FAR_FLIGHT: Duration = Duration::from_millis(650);
/// How high the room for a part's name is on screen before what is in the
/// part gets names instead of it.
const OPEN: f32 = 9.0;
/// The smallest and largest letters of names.
const SMALL: f32 = 7.5;
const LARGE: f32 = 14.0;
/// Those of functions, close up.
const NORMAL: f32 = 12.0;
/// What is smaller than this on screen is left out.
const SPECK: f32 = 1.5;
/// How large the mark of a place an agent shows is.
const MARK: f32 = 10.0;
/// How much wider or narrower the space has to get, as a logarithm, for the
/// map to be arranged for it.
const SHAPE_STEP: f32 = 0.12;
/// The most arrows of one part that are drawn: those that stand for most.
const MOST_ARROWS: usize = 300;

/// From where the map is looked at, and how closely.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// The place of the plan in the middle.
    middle: Point,
    /// Screen pixels per pixel of the plan.
    scale: f32,
}

/// What is to be seen of the map.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Aim {
    #[default]
    All,
    /// This part of the plan.
    At(Rectangle),
    /// Wherever the user moved it.
    Free(Look),
}

impl Look {
    /// So that all of a plan this large is seen in `space`.
    fn all(plan: Size, space: Size) -> Look {
        Look::at(Rectangle::with_size(plan), space)
    }

    pub fn at(place: Rectangle, space: Size) -> Look {
        let room = Size::new((space.width - 2.0 * MARGIN).max(1.0), (space.height - 2.0 * MARGIN).max(1.0));
        let scale = (room.width / place.width.max(1.0)).min(room.height / place.height.max(1.0));
        Look { middle: place.center(), scale: scale.min(CLOSE) }
    }

    fn of(aim: Aim, plan: Size, space: Size) -> Look {
        match aim {
            Aim::All => Look::all(plan, space),
            Aim::At(place) => Look::at(place, space),
            Aim::Free(look) => look,
        }
    }

    /// Where a place of the plan is in `space`.
    fn on_screen(&self, place: Rectangle, space: Size) -> Rectangle {
        Rectangle {
            x: (place.x - self.middle.x) * self.scale + space.width / 2.0,
            y: (place.y - self.middle.y) * self.scale + space.height / 2.0,
            width: place.width * self.scale,
            height: place.height * self.scale,
        }
    }

    /// The place of the plan at `at` in `space`.
    fn to_plan(self, at: Point, space: Size) -> Point {
        let from_middle = at - Point::new(space.width / 2.0, space.height / 2.0);
        self.middle + from_middle * (1.0 / self.scale)
    }

    /// Closer by `factor`, with what is at `at` staying there.
    fn zoomed(self, factor: f32, at: Point, plan: Size, space: Size) -> Look {
        let least = Look::all(plan, space).scale * 0.6;
        let scale = (self.scale * factor).clamp(least, MAX_SCALE.max(least));
        let there = self.to_plan(at, space);
        let from_middle = at - Point::new(space.width / 2.0, space.height / 2.0);
        Look { middle: there - from_middle * (1.0 / scale), scale }.kept_near(plan)
    }

    /// As closely at the same place of a part that went `from` one place of
    /// the plan `to` another.
    pub fn moved(self, from: Rectangle, to: Rectangle) -> Look {
        let (across, down) = (to.width / from.width.max(1.0), to.height / from.height.max(1.0));
        let within = self.middle - from.position();
        Look {
            middle: to.position() + Vector::new(within.x * across, within.y * down),
            scale: self.scale / (across * down).sqrt().max(f32::EPSILON),
        }
    }

    pub fn middle(&self) -> Point {
        self.middle
    }

    /// With some of the plan always to be seen.
    fn kept_near(self, plan: Size) -> Look {
        let middle = Point::new(self.middle.x.clamp(0.0, plan.width), self.middle.y.clamp(0.0, plan.height));
        Look { middle, ..self }
    }

    /// How far it is from one to the other, in widths of what is seen.
    fn distance(self, to: Look, space: Size) -> f32 {
        self.middle.distance(to.middle) * self.scale.min(to.scale) / space.width.max(1.0)
    }

    /// On the way from one to the other, `t` of it done. What is far apart
    /// is gone to from further off, so one sees where that is.
    fn between(from: Look, to: Look, t: f32, space: Size) -> Look {
        // Slow at both ends.
        let t = t * t * (3.0 - 2.0 * t);
        let (near, far) = (1.0 / from.scale, 1.0 / to.scale);
        let seen = near * (far / near).powf(t);
        // Toward one fixed place while what is seen gets larger or smaller.
        let along = if (far / near - 1.0).abs() > 0.02 { (seen - near) / (far - near) } else { t };
        let rise = (from.distance(to, space) - 0.8).clamp(0.0, 6.0) * near.max(far) * 0.7;
        let middle = from.middle + (to.middle - from.middle) * if rise > 0.0 { t } else { along };
        Look { middle, scale: 1.0 / (seen + rise * (std::f32::consts::PI * t).sin()) }
    }
}

/// What the user did on the map.
#[derive(Clone, Debug)]
pub enum Did {
    /// The space for the map is so many times as wide as it is high.
    Shaped(f32),
    Looked(Aim),
    Picked(Option<Part>),
    Entered(Part),
}

/// A place an agent shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    /// Its place among the parts; `None` when it isn't there any more.
    pub node: Option<usize>,
    /// The code has one of it and the next use the other.
    pub joined: bool,
}

/// The whole project, as it is arranged.
pub struct Overview<'a> {
    /// Tells its map from others, which may take its place on screen.
    pub id: DocId,
    pub whole: &'a Whole,
    pub nest: &'a Nest,
    /// The arrows that are there with no part picked.
    pub main: &'a [Arrow],
    /// Another number for each project and plan, and for each time what is
    /// found or shown by an agent changes.
    pub version: u64,
    /// The shape that was last asked for.
    pub shape: Option<f32>,
    pub aim: Aim,
    /// Counts the times `aim` changed to what is to be gone to, rather than
    /// to where the user moved the map.
    pub flights: u64,
    pub picked: Option<usize>,
    /// What a search found, while there is one.
    pub found: Option<&'a HashSet<usize>>,
    pub stops: &'a [Stop],
    /// The one of them that is looked at.
    pub stop: Option<usize>,
}

#[derive(Default)]
pub struct State {
    /// The map it is of.
    id: Option<DocId>,
    /// Where the button went down, the middle of the map then, and whether
    /// the map moved since.
    grab: Option<(Point, Point, bool)>,
    last_click: Option<click::Click>,
    /// The part under the pointer, of the map of this version.
    hovered: Option<usize>,
    version: u64,
    /// What was last seen.
    look: Option<Look>,
    flights: u64,
    /// Where one is coming from, and since when.
    from: Option<(Look, Instant)>,
    drawn: canvas::Cache,
    /// What is drawn there.
    drawn_for: Cell<u64>,
}

/// How wide `space` is for its height, in steps: a little more or less is no
/// reason to arrange everything anew.
fn shape_of(space: Size) -> f32 {
    let shape = (space.width / space.height).clamp(0.4, 3.0);
    ((shape.ln() / SHAPE_STEP).round() * SHAPE_STEP).exp()
}

/// The space the map itself gets.
fn room(bounds: Rectangle) -> Size {
    Size::new(bounds.width, (bounds.height - FOOT).max(1.0))
}

impl Overview<'_> {
    fn target(&self, space: Size) -> Look {
        Look::of(self.aim, self.nest.size, space)
    }

    /// Whether what is in a part has names, rather than the part as a whole.
    fn is_open(&self, node: usize, look: Look) -> bool {
        node == 0 || self.nest.heads[node] * look.scale >= OPEN
    }

    /// The part at `at` whose name can be read there.
    fn part_at(&self, at: Point, look: Look, space: Size) -> Option<usize> {
        let at = look.to_plan(at, space);
        let mut here = self.nest.places.first().filter(|all| all.contains(at)).map(|_| 0)?;
        while self.is_open(here, look) {
            let inner = self.whole.nodes[here].parts.iter().find(|part| self.nest.places[**part].contains(at));
            match inner {
                Some(inner) => here = *inner,
                None => break,
            }
        }
        (here != 0).then_some(here)
    }

    /// The part whose arrows stand out.
    fn lit(&self, state: &State) -> Option<usize> {
        state.hovered.filter(|at| *at < self.whole.nodes.len()).or(self.picked)
    }

    /// The middle of part `at`, in bounds of this size.
    #[cfg(test)]
    pub fn spot(&self, at: usize, size: Size) -> Point {
        let space = room(Rectangle::with_size(size));
        let place = self.target(space).on_screen(self.nest.places[at], space);
        // Its name, where it has one: the middle may be another's.
        Point::new(place.center_x(), place.y + (self.nest.heads[at] * self.target(space).scale / 2.0).max(1.0))
    }
}

impl canvas::Program<Did> for Overview<'_> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Did>> {
        if state.id != Some(self.id) {
            *state = State { id: Some(self.id), flights: self.flights, version: self.version, ..State::default() };
        }
        let space = room(bounds);
        // What is seen right now, on the way to somewhere or there.
        let look = if state.flights == self.flights && state.from.is_none() { None } else { state.look };
        let look = look.unwrap_or_else(|| self.target(space));
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                let target = self.target(space);
                // The parts may have other numbers now.
                if std::mem::replace(&mut state.version, self.version) != self.version {
                    state.hovered = None;
                }
                if std::mem::replace(&mut state.flights, self.flights) != self.flights {
                    state.from = state.look.filter(|look| *look != target).map(|look| (look, *now));
                    // What one goes to stands out, until the pointer moves.
                    state.hovered = None;
                }
                let mut look = target;
                if let Some((from, since)) = state.from {
                    let long = if from.distance(target, space) > 1.0 { FAR_FLIGHT } else { FLIGHT };
                    let done = now.saturating_duration_since(since).as_secs_f32() / long.as_secs_f32();
                    if done < 1.0 {
                        look = Look::between(from, target, done, space);
                    } else {
                        state.from = None;
                    }
                }
                state.look = Some(look);
                // The plan is to fill the space. It is said once: the map may
                // have to stay as it is for now.
                let shape = shape_of(space);
                let has = self.nest.size.width / self.nest.size.height;
                if (has / shape).ln().abs() > SHAPE_STEP && self.shape != Some(shape) {
                    return Some(Action::publish(Did::Shaped(shape)));
                }
                state.from.map(|_| Action::request_redraw())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let at = cursor.position_in(bounds)?;
                let notches = match *delta {
                    mouse::ScrollDelta::Lines { y, .. } => y,
                    mouse::ScrollDelta::Pixels { y, .. } => y / NOTCH_PIXELS,
                };
                let look = look.zoomed(STEP.powf(notches), at, self.nest.size, space);
                (state.look, state.from, state.flights) = (Some(look), None, self.flights);
                state.hovered = self.part_at(at, look, space);
                Some(Action::publish(Did::Looked(Aim::Free(look))).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let at = cursor.position_in(bounds)?;
                let click = click::Click::new(at, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                if click.kind() == click::Kind::Double
                    && let Some(node) = self.part_at(at, look, space)
                {
                    state.grab = None;
                    let part = self.whole.nodes[node].block.part.clone();
                    return Some(Action::publish(Did::Entered(part)).and_capture());
                }
                state.grab = Some((at, look.middle, false));
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let at = *position - Vector::new(bounds.x, bounds.y);
                if let Some((from, middle, moved)) = &mut state.grab {
                    *moved |= at.distance(*from) > DRAG;
                    if !*moved {
                        return None;
                    }
                    let look = Look { middle: *middle - (at - *from) * (1.0 / look.scale), ..look };
                    let look = look.kept_near(self.nest.size);
                    (state.look, state.from, state.flights) = (Some(look), None, self.flights);
                    return Some(Action::publish(Did::Looked(Aim::Free(look))).and_capture());
                }
                let hovered = cursor.position_in(bounds).filter(|at| at.y < space.height);
                let hovered = hovered.and_then(|at| self.part_at(at, look, space));
                if hovered == state.hovered {
                    return None;
                }
                state.hovered = hovered;
                Some(Action::request_redraw())
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                state.hovered.take()?;
                Some(Action::request_redraw())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let (from, _, moved) = state.grab.take()?;
                if moved {
                    return Some(Action::capture());
                }
                let part = self.part_at(from, look, space).map(|at| self.whole.nodes[at].block.part.clone());
                Some(Action::publish(Did::Picked(part)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &State,
        renderer: &iced::Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let space = room(bounds);
        // On the way somewhere, or just told to go: from where one is.
        let going = state.from.is_some() || state.flights != self.flights;
        let look = state.look.filter(|_| going).unwrap_or_else(|| self.target(space));
        let lit = self.lit(state);
        let mut key = DefaultHasher::new();
        (self.version, lit, self.picked, self.stop).hash(&mut key);
        [look.middle.x, look.middle.y, look.scale].map(f32::to_bits).hash(&mut key);
        for color in [theme::ink(theme), theme::raised(theme), theme::accent(theme)] {
            color.into_rgba8().hash(&mut key);
        }
        if state.drawn_for.replace(key.finish()) != key.finish() {
            state.drawn.clear();
        }
        let drawn = state.drawn.draw(renderer, bounds.size(), |frame| {
            frame.with_clip(Rectangle::with_size(space), |frame| {
                Painter::new(self, theme, look, space, lit).paint(frame);
            });
            self.paint_foot(frame, theme, look, space, state.hovered);
        });
        vec![drawn]
    }

    fn mouse_interaction(&self, state: &State, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        match state.grab {
            Some((_, _, true)) => mouse::Interaction::Grabbing,
            _ if cursor.is_over(bounds) && state.hovered.is_some() => mouse::Interaction::Pointer,
            _ => mouse::Interaction::default(),
        }
    }
}

impl Overview<'_> {
    /// The line under the map: which part the pointer is at, or else the
    /// one that takes up all that is seen.
    fn paint_foot(&self, frame: &mut Frame, theme: &Theme, look: Look, space: Size, hovered: Option<usize>) {
        let all = Rectangle::with_size(space);
        let fills = |node: usize| all.is_within(&look.on_screen(self.nest.places[node], space));
        let mut around = 0;
        while let Some(inner) = self.whole.nodes[around].parts.iter().find(|part| fills(**part)) {
            around = *inner;
        }
        // Over what of the map goes beyond its space.
        let line = Point::new(0.0, space.height);
        frame.fill_rectangle(line, Size::new(space.width, FOOT), theme.palette().background);
        frame.fill_rectangle(line, Size::new(space.width, 1.0), theme::line(theme));
        let (said, ink) = match hovered.filter(|at| *at < self.whole.nodes.len()).or((around != 0).then_some(around)) {
            Some(node) => {
                let mut way: Vec<&str> = std::iter::once(node)
                    .chain(self.whole.above(node))
                    .map(|at| self.whole.nodes[at].block.label.as_str())
                    .filter(|label| !label.is_empty())
                    .collect();
                way.reverse();
                let said = format!("{}   ·   {}", way.join(" › "), about(&self.whole.nodes[node].block));
                (said, if hovered.is_some() { theme::ink(theme) } else { theme::muted(theme) })
            }
            None => ("Scroll to zoom, drag to move, double-click to go to a part".to_owned(), theme::faint(theme)),
        };
        frame.fill_text(Text {
            content: cut(&said, (space.width / 6.2) as usize),
            position: Point::new(10.0, space.height + FOOT / 2.0),
            color: ink,
            size: 12.0.into(),
            font: UI,
            align_y: Vertical::Center,
            ..Text::default()
        });
    }
}

/// Draws the map as it is seen from one place.
struct Painter<'a> {
    map: &'a Overview<'a>,
    theme: &'a Theme,
    look: Look,
    space: Size,
    lit: Option<usize>,
    /// Which parts are to be seen, and have names in them.
    seen: Vec<bool>,
    /// The part that stands for each: itself, or the one it is in whose
    /// name is there instead.
    stands: Vec<usize>,
    /// What has to do with the lit part, and what is in that.
    near: Vec<bool>,
    inside: Vec<bool>,
    /// Where the numbers of the places an agent shows go.
    marks: Vec<Option<Point>>,
}

impl<'a> Painter<'a> {
    fn new(map: &'a Overview<'a>, theme: &'a Theme, look: Look, space: Size, lit: Option<usize>) -> Painter<'a> {
        let n = map.whole.nodes.len();
        let all = Rectangle::with_size(space);
        let (mut seen, mut stands) = (vec![false; n], vec![0; n]);
        // All that is in a part out of sight is out there with it.
        let mut away = vec![false; n];
        let (mut near, mut inside) = (vec![false; n], vec![false; n]);
        for (at, node) in map.whole.nodes.iter().enumerate() {
            let place = look.on_screen(map.nest.places[at], space);
            let up = node.up.unwrap_or(0);
            away[at] = at != 0 && !place.intersects(&all);
            seen[at] = at == 0 || (seen[up] && !away[at] && place.width >= SPECK && place.height >= SPECK);
            let is_apart = stands[up] == up && !away[up] && map.is_open(up, look);
            stands[at] = if at == 0 || is_apart { at } else { stands[up] };
            inside[at] = Some(at) == lit || (at != 0 && inside[up]);
        }
        if lit.is_some() {
            for one in map.whole.uses.iter().filter(|one| inside[one.from] != inside[one.to]) {
                near[if inside[one.from] { one.to } else { one.from }] = true;
            }
        }
        let mut painter = Painter { map, theme, look, space, lit, seen, stands, near, inside, marks: Vec::new() };
        painter.marks = painter.place_marks();
        painter
    }

    fn place_marks(&self) -> Vec<Option<Point>> {
        let mut marks: Vec<Option<Point>> = Vec::with_capacity(self.map.stops.len());
        for stop in self.map.stops {
            let mark = stop.node.map(|node| {
                let place = self.place(node);
                let head = self.map.nest.heads[node] * self.look.scale;
                let is_open = head >= OPEN && !self.map.whole.nodes[node].parts.is_empty();
                let y = if is_open { place.y + head / 2.0 } else { place.center_y() };
                let mut at = Point::new(place.x + (place.width / 2.0).min(MARK + 3.0), y);
                // Beside one that is there already.
                while marks.iter().flatten().any(|other: &Point| other.distance(at) < 2.0 * MARK - 1.0) {
                    at.x += 2.0 * MARK + 1.0;
                }
                at
            });
            marks.push(mark);
        }
        marks
    }

    fn place(&self, node: usize) -> Rectangle {
        self.look.on_screen(self.map.nest.places[node], self.space)
    }

    /// Whether `node` itself can be told apart from what it is in.
    fn is_named(&self, node: usize) -> bool {
        self.stands[node] == node
    }

    /// `t` of the way from the window's background to the text's color; less
    /// on a light background, where the same shows more.
    fn shade(&self, t: f32) -> Color {
        let t = if self.theme.extended_palette().is_dark { t } else { t * 0.6 };
        theme::mix(self.theme.palette().background, theme::ink(self.theme), t)
    }

    fn paint(&self, frame: &mut Frame) {
        let mut deep = vec![0u8; self.map.whole.nodes.len()];
        for (at, node) in self.map.whole.nodes.iter().enumerate().skip(1) {
            deep[at] = node.up.map_or(0, |up| deep[up]) + 1;
            if self.seen[at] {
                self.paint_part(frame, at, deep[at]);
            }
        }
        let quiet = self.map.found.is_some() || !self.map.stops.is_empty();
        match self.lit {
            Some(lit) => self.paint_arrows_of(frame, lit),
            None if quiet => {}
            None => self.paint_main_arrows(frame),
        }
        self.paint_stops(frame);
    }

    fn paint_part(&self, frame: &mut Frame, at: usize, deep: u8) {
        let block = &self.map.whole.nodes[at].block;
        let place = self.place(at);
        let is_item = matches!(block.part, Part::Item(_) | Part::Outside(_));
        let found = self.map.found.map(|found| found.contains(&at));
        let stop = self.map.stops.iter().any(|stop| stop.node == Some(at));
        let accent = theme::accent(self.theme);

        let mut fill = match (is_item, block.kind) {
            (true, Some(ItemKind::Function)) => self.shade(0.2),
            // A type, or what isn't code: less to see in it.
            (true, _) => self.shade(0.14),
            _ => self.shade(0.012 + 0.014 * f32::from(deep.min(5))),
        };
        if let Some(change) = block.change
            && is_item
        {
            fill = theme::mix(fill, theme::tone_color(self.theme, change_tone(change)), 0.45);
        }
        if is_item && self.near[at] {
            fill = theme::mix(fill, accent, 0.32);
        }
        match found {
            Some(true) => fill = theme::mix(fill, accent, if is_item { 0.62 } else { 0.22 }),
            Some(false) if is_item => fill = theme::mix(fill, self.shade(0.07), 0.75),
            _ => {}
        }
        if stop {
            fill = theme::mix(fill, accent, if is_item { 0.5 } else { 0.16 });
        }
        let corner = (place.width.min(place.height) * 0.2).min(if is_item { 4.0 } else { 7.0 });
        if corner < 1.2 {
            // So that what was found can be seen from far off.
            let large = if found == Some(true) || stop { 4.0 } else { 0.0 };
            let size = Size::new(place.width.max(large), place.height.max(large));
            frame.fill_rectangle(place.position(), size, fill);
        } else {
            let shape = Path::rounded_rectangle(place.position(), place.size(), corner.into());
            frame.fill(&shape, fill);
            let change = block.change.map(|change| theme::tone_color(self.theme, change_tone(change)));
            let edge = if self.map.picked == Some(at) {
                Some((accent, 2.0))
            } else if self.lit == Some(at) {
                Some((accent.scale_alpha(0.8), 1.5))
            } else if is_item {
                None
            } else if let Some(change) = change {
                Some((change.scale_alpha(0.65), 1.2))
            } else {
                Some((theme::ink(self.theme).scale_alpha(0.13), 1.0))
            };
            if let Some((color, width)) = edge {
                let mut stroke = Stroke::default().with_color(color).with_width(width);
                if block.outside {
                    stroke.line_dash = LineDash { segments: &[4.0, 3.0], offset: 0 };
                }
                frame.stroke(&shape, stroke);
            }
        }
        if self.is_named(at) {
            let dim = found == Some(false) && is_item;
            self.paint_name(frame, at, place, if dim { 0.4 } else { 1.0 }, fill);
        }
    }

    /// What a part is called: over what is in it where that has names too,
    /// else across it.
    fn paint_name(&self, frame: &mut Frame, at: usize, place: Rectangle, strength: f32, behind: Color) {
        let block = &self.map.whole.nodes[at].block;
        let is_item = matches!(block.part, Part::Item(_) | Part::Outside(_));
        let head = self.map.nest.heads[at] * self.look.scale;
        let is_open = !self.map.whole.nodes[at].parts.is_empty() && self.map.is_open(at, self.look);
        let font: Font = match (&block.part, block.kind) {
            (Part::Item(_), Some(ItemKind::Function)) => MONO,
            (Part::Item(_), _) => UI,
            _ => SEMIBOLD,
        };
        let wide = if font == MONO { 0.6 } else { 0.56 };
        let letters = block.label.chars().count().max(1) as f32;
        // The part of it that is on screen: a name is there as long as any
        // of the part is.
        let mark = if self.mark_at(at) { 2.0 * MARK + 4.0 } else { 0.0 };
        let left = place.x.max(0.0) + mark;
        let right = (place.x + place.width).min(self.space.width);
        let (size, edge, middle) = if is_open {
            ((head * 0.68).clamp(SMALL, LARGE), (head * 0.3).clamp(3.0, 9.0), place.y + head / 2.0)
        } else if is_item {
            // All of it in small letters, or the end of it in larger ones.
            let last = block.label.rsplit(['.', ':']).next().map_or(letters, |last| last.chars().count() as f32);
            let room = (place.width - mark - 9.0) / wide;
            let fits = if room / letters >= NORMAL - 2.5 { room / letters } else { room / last.max(1.0) };
            ((place.height * 0.62).min(fits.max(SMALL)).min(NORMAL), 4.0, place.center_y())
        } else {
            let fits = (place.width - mark - 6.0) / (letters * wide);
            (fits.clamp(SMALL, LARGE).min(place.height * 0.7), 3.0, place.center_y())
        };
        let room = right - left - 2.0 * edge;
        let fits = (room / (size * wide)) as usize;
        let on_screen = middle > size * 0.6 && middle < self.space.height - size * 0.6;
        if size < SMALL - 0.1 || !on_screen || (fits < 4 && fits < letters as usize) {
            return;
        }
        // What tells least of it goes first: how a file's name ends, and what
        // a function belongs to.
        let short = match &block.part {
            Part::File(_) => block.label.split('.').next(),
            Part::Item(_) => block.label.rsplit(['.', ':']).next(),
            _ => None,
        };
        let short = short.filter(|short| !short.is_empty() && fits < letters as usize);
        let name = cut(short.unwrap_or(&block.label), fits);
        let color = if block.outside { theme::muted(self.theme) } else { theme::ink(self.theme) };
        let in_the_middle = !is_open && !is_item;
        let x = if in_the_middle { (left + right) / 2.0 } else { left + edge };
        let across = name.chars().count() as f32 * size * wide + 8.0;
        let mut middle = middle;
        if in_the_middle {
            // Not under the number of a place in it.
            let is_free = |y: &f32| {
                let name = Rectangle::new(Point::new(x - across / 2.0, y - size * 0.7), Size::new(across, size * 1.4));
                !self.marks.iter().flatten().any(|mark| name.expand(MARK).contains(*mark))
            };
            let spots = [middle, place.y + size, place.y + place.height - size];
            middle = spots.into_iter().find(is_free).unwrap_or(middle);
            // Its functions are specks behind the name.
            let back = Size::new(across.min(right - left), size * 1.5);
            let corner = Point::new(x - back.width / 2.0, middle - back.height / 2.0);
            frame.fill(&Path::rounded_rectangle(corner, back, 4.0.into()), behind.scale_alpha(0.88));
        }
        let text = |content: String, x: f32, size: f32, font: Font, color: Color, align_x: TextAlign| Text {
            content,
            position: Point::new(x, middle),
            color: color.scale_alpha(strength),
            size: size.into(),
            font,
            align_x,
            align_y: Vertical::Center,
            ..Text::default()
        };
        // Beside the name of a part that is open, how much is in it.
        let said = about(block);
        let after = left + edge + letters * size * wide + size;
        if is_open && after + said.chars().count() as f32 * size * 0.48 < right - edge {
            let change = block.change.map(|change| theme::tone_text(self.theme, change_tone(change)));
            let color = change.unwrap_or_else(|| theme::faint(self.theme));
            frame.fill_text(text(said, after, size * 0.86, UI, color, TextAlign::Left));
        }
        let align = if in_the_middle { TextAlign::Center } else { TextAlign::Left };
        frame.fill_text(text(name, x, size, font, color, align));
    }

    /// The arrows between the parts of each part that is open: only those
    /// that stand for most, so that they can be told apart.
    fn paint_main_arrows(&self, frame: &mut Frame) {
        let shown = |arrow: &&Arrow| {
            self.is_named(arrow.from) && self.is_named(arrow.to) && (self.seen[arrow.from] || self.seen[arrow.to])
        };
        let mut most = vec![0; self.map.whole.nodes.len()];
        for arrow in self.map.main.iter().filter(shown) {
            let up = self.map.whole.nodes[arrow.from].up.unwrap_or(0);
            most[up] = most[up].max(strength(arrow));
        }
        for arrow in self.map.main.iter().filter(shown) {
            let up = self.map.whole.nodes[arrow.from].up.unwrap_or(0);
            let share = (strength(arrow) as f32 / most[up].max(1) as f32).sqrt();
            let (color, alpha) = match arrow.change {
                Some(change @ (Change::Added | Change::Removed)) => {
                    (theme::tone_color(self.theme, change_tone(change)), 0.8)
                }
                _ => (theme::ink(self.theme), 0.16 + 0.3 * share),
            };
            self.paint_arrow(frame, arrow, color.scale_alpha(alpha), 0.9 + 1.5 * share);
        }
    }

    /// All that `lit` uses, and all that uses it.
    fn paint_arrows_of(&self, frame: &mut Frame, lit: usize) {
        let mut arrows = self.map.whole.arrows_of(lit, &self.stands);
        arrows.sort_by_key(|arrow| std::cmp::Reverse(strength(arrow)));
        arrows.truncate(MOST_ARROWS);
        let crowd = if arrows.len() > 60 { 0.6 } else { 1.0 };
        // The weakest first, under the others.
        for arrow in arrows.iter().rev() {
            let color = match arrow.change {
                Some(change @ (Change::Added | Change::Removed)) => theme::tone_color(self.theme, change_tone(change)),
                _ if self.inside[arrow.from] => theme::accent(self.theme),
                _ => theme::ink(self.theme),
            };
            let width = (1.0 + (strength(arrow).max(1) as f32).ln() * 0.4).min(3.6);
            self.paint_arrow(frame, arrow, color.scale_alpha(0.8 * crowd), width);
        }
    }

    fn paint_arrow(&self, frame: &mut Frame, arrow: &Arrow, color: Color, width: f32) {
        let Some(curve) = Curve::between(self.place(arrow.from), self.place(arrow.to)) else { return };
        let dash: &[f32] = if arrow.change == Some(Change::Removed) {
            &[7.0, 5.0]
        } else if arrow.uses.is_guess() {
            &[2.5, 4.5]
        } else if arrow.uses.calls + arrow.uses.types == 0 {
            // Only said, not in the code.
            &[12.0, 4.0]
        } else {
            &[]
        };
        curve.paint(frame, color, width, dash);
        if let Some(label) = tag(&arrow.notes)
            && Rectangle::with_size(self.space).shrink(9.0).contains(curve.middle())
        {
            let stale = arrow.notes.iter().any(|note| note.stale);
            let edge = if stale { theme::tone_color(self.theme, Tone::Warning) } else { theme::muted(self.theme) };
            let at = curve.middle();
            let size = Size::new(tag_width(&label), 17.0);
            let back = Path::rounded_rectangle(at - Vector::new(size.width / 2.0, size.height / 2.0), size, 8.5.into());
            frame.fill(&back, theme::raised(self.theme));
            frame.stroke(&back, Stroke::default().with_color(edge).with_width(1.0));
            frame.fill_text(Text {
                content: label,
                position: at,
                color: if stale { theme::tone_text(self.theme, Tone::Warning) } else { theme::ink(self.theme) },
                size: 11.0.into(),
                font: UI,
                align_x: TextAlign::Center,
                align_y: Vertical::Center,
                ..Text::default()
            });
        }
    }

    /// Whether an agent's mark is in the place of `node`'s name.
    fn mark_at(&self, node: usize) -> bool {
        self.map.stops.iter().any(|stop| stop.node == Some(node))
    }

    /// The places an agent shows, numbered, and the way from each to the
    /// next.
    fn paint_stops(&self, frame: &mut Frame) {
        let accent = theme::accent(self.theme);
        for (i, ends) in self.marks.windows(2).enumerate() {
            let [Some(from), Some(to)] = *ends else { continue };
            let around = |at: Point| Rectangle::new(at - Vector::new(MARK, MARK), Size::new(2.0 * MARK, 2.0 * MARK));
            let dash: &[f32] = if self.map.stops[i].joined { &[] } else { &[5.0, 5.0] };
            if let Some(curve) = Curve::between(around(from), around(to)) {
                let now = self.map.stop.is_none_or(|stop| stop == i || stop == i + 1);
                curve.paint(frame, accent.scale_alpha(if now { 0.95 } else { 0.45 }), 2.4, dash);
            }
        }
        for (i, at) in self.marks.iter().enumerate().filter_map(|(i, at)| Some((i, (*at)?))) {
            let now = self.map.stop == Some(i);
            if now {
                frame.fill(&Path::circle(at, MARK + 4.0), accent.scale_alpha(0.35));
            }
            frame.fill(&Path::circle(at, MARK), accent);
            frame.stroke(
                &Path::circle(at, MARK),
                Stroke::default().with_color(self.theme.palette().background).with_width(1.5),
            );
            frame.fill_text(Text {
                content: (i + 1).to_string(),
                position: at,
                color: self.theme.extended_palette().primary.base.text,
                size: 11.5.into(),
                font: theme::BOLD,
                align_x: TextAlign::Center,
                align_y: Vertical::Center,
                ..Text::default()
            });
        }
    }
}

/// The way of an arrow between two parts that may be anywhere.
struct Curve {
    start: Point,
    bend: Point,
    end: Point,
}

impl Curve {
    /// From the edge of one to the edge of the other; `None` where one is
    /// over the other, or so near that there is nothing to draw.
    fn between(from: Rectangle, to: Rectangle) -> Option<Curve> {
        let (a, b) = (from.center(), to.center());
        let way = b - a;
        let long = a.distance(b);
        if long < 1.0 {
            return None;
        }
        // To the side, so that there and back are two ways.
        let bend = a + way * 0.5 + Vector::new(way.y, -way.x) * 0.14;
        let at = |t: f32| {
            let mid = |a: f32, bend: f32, b: f32| (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * bend + t * t * b;
            Point::new(mid(a.x, bend.x, b.x), mid(a.y, bend.y, b.y))
        };
        // Where it leaves the one for good, and first meets the other.
        let edge = |inside: &dyn Fn(Point) -> bool, mut inner: f32, mut outer: f32| {
            for _ in 0..14 {
                let between = (inner + outer) / 2.0;
                *(if inside(at(between)) { &mut inner } else { &mut outer }) = between;
            }
            inner
        };
        const STEPS: usize = 24;
        let steps = || (0..=STEPS).map(|i| i as f32 / STEPS as f32);
        let step = 1.0 / STEPS as f32;
        let last = steps().take_while(|t| from.contains(at(*t))).last().unwrap_or(0.0);
        let first = steps().rev().take_while(|t| to.contains(at(*t))).last().unwrap_or(1.0);
        let leaves = edge(&|at| from.contains(at), last, (last + step).min(1.0));
        let meets = edge(&|at| to.contains(at), first, (first - step).max(0.0));
        if leaves >= meets {
            return None;
        }
        // The part of it between the two is such a curve too.
        let (p, q) = (leaves, meets);
        let mid =
            |a: f32, bend: f32, b: f32| (1.0 - p) * (1.0 - q) * a + ((1.0 - p) * q + p * (1.0 - q)) * bend + p * q * b;
        let bend = Point::new(mid(a.x, bend.x, b.x), mid(a.y, bend.y, b.y));
        let (start, end) = (at(p), at(q));
        (start.distance(end) > 5.0).then_some(Curve { start, bend, end })
    }

    fn middle(&self) -> Point {
        let mid = |a: f32, b: f32, c: f32| (a + 2.0 * b + c) / 4.0;
        Point::new(mid(self.start.x, self.bend.x, self.end.x), mid(self.start.y, self.bend.y, self.end.y))
    }

    fn paint(&self, frame: &mut Frame, color: Color, width: f32, dash: &[f32]) {
        let head = (5.0 + width * 1.6).min(self.start.distance(self.end) * 0.5);
        let toward = self.end - self.bend;
        let long = self.end.distance(self.bend).max(f32::EPSILON);
        let toward = toward * (1.0 / long);
        let neck = self.end - toward * head;
        let line = Path::new(|p| {
            p.move_to(self.start);
            p.quadratic_curve_to(self.bend, neck);
        });
        let mut stroke = Stroke::default().with_color(color).with_width(width);
        stroke.line_dash = LineDash { segments: dash, offset: 0 };
        frame.stroke(&line, stroke);
        let wing = Vector::new(-toward.y, toward.x) * (head * 0.5);
        let tip = Path::new(|p| {
            p.move_to(self.end);
            p.line_to(neck + wing);
            p.line_to(neck - wing);
            p.close();
        });
        frame.fill(&tip, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: Size = Size::new(4000.0, 3000.0);
    const SPACE: Size = Size::new(800.0, 600.0);

    #[test]
    fn all_of_it_is_seen_at_first() {
        let look = Look::of(Aim::All, PLAN, SPACE);
        let seen = look.on_screen(Rectangle::with_size(PLAN), SPACE);
        assert!(Rectangle::with_size(SPACE).contains(seen.position()) && seen.width > 700.0 * 0.95, "{seen:?}");
        // A small one isn't blown up.
        assert_eq!(Look::of(Aim::All, Size::new(100.0, 50.0), SPACE).scale, CLOSE);
    }

    #[test]
    fn zooming_keeps_what_is_under_the_pointer() {
        let at = Point::new(330.0, 240.0);
        let look = Look::all(PLAN, SPACE);
        let there = look.to_plan(at, SPACE);
        let closer = look.zoomed(3.0, at, PLAN, SPACE);
        assert!(there.distance(closer.to_plan(at, SPACE)) < 0.1);
        assert_eq!(closer.zoomed(1000.0, at, PLAN, SPACE).scale, MAX_SCALE);
        // Not so far off that it is lost.
        assert!(look.zoomed(0.001, at, PLAN, SPACE).scale > look.scale * 0.5);
    }

    #[test]
    fn a_flight_starts_and_ends_where_it_should() {
        let from = Look { middle: Point::new(100.0, 100.0), scale: 1.2 };
        for to in [
            Look { middle: Point::new(3900.0, 2900.0), scale: 1.2 },
            Look { middle: Point::new(2000.0, 1500.0), scale: 0.2 },
            Look { middle: Point::new(120.0, 100.0), scale: 1.2 },
        ] {
            let near = |a: Look, b: Look| a.middle.distance(b.middle) < 0.5 && (a.scale - b.scale).abs() < 0.01;
            assert!(near(Look::between(from, to, 0.0, SPACE), from) && near(Look::between(from, to, 1.0, SPACE), to));
        }
        // Over a long way one sees where one goes.
        let far = Look { middle: Point::new(3900.0, 2900.0), scale: 1.2 };
        assert!(Look::between(from, far, 0.5, SPACE).scale < 0.8);
    }

    #[test]
    fn what_the_pointer_was_at_is_forgotten_when_the_map_changes() {
        use canvas::Program as _;
        let (whole, nest, bounds) = (Whole::default(), Nest::default(), Rectangle::with_size(SPACE));
        let map = |doc: u64, version: u64, flights: u64| Overview {
            id: DocId::of(doc),
            shape: None,
            whole: &whole,
            nest: &nest,
            main: &[],
            version,
            aim: Aim::All,
            flights,
            picked: None,
            found: None,
            stops: &[],
            stop: None,
        };
        let mut state = State { id: Some(DocId::of(1)), hovered: Some(7), version: 1, flights: 1, ..State::default() };
        let redraw = Event::Window(window::Event::RedrawRequested(Instant::now()));
        let mut draw = |map: Overview<'_>| {
            map.update(&mut state, &redraw, bounds, mouse::Cursor::Unavailable);
            let hovered = state.hovered;
            state.hovered = Some(7);
            hovered
        };
        assert_eq!(draw(map(1, 1, 1)), Some(7));
        assert_eq!(draw(map(1, 2, 1)), None, "parts have other numbers");
        assert_eq!(draw(map(1, 2, 2)), None, "one goes elsewhere");
        assert_eq!(draw(map(1, 2, 2)), Some(7));
        assert_eq!(draw(map(2, 2, 2)), None, "the map of another session");
    }

    #[test]
    fn each_map_asks_for_the_shape_it_needs() {
        use canvas::Program as _;
        let whole = Whole::default();
        let mut tall = Nest::default();
        tall.size = Size::new(100.0, 400.0);
        let map = |doc: u64, shape: Option<f32>| Overview {
            id: DocId::of(doc),
            shape,
            whole: &whole,
            nest: &tall,
            main: &[],
            version: 1,
            aim: Aim::All,
            flights: 0,
            picked: None,
            found: None,
            stops: &[],
            stop: None,
        };
        let mut state = State::default();
        let mut asks = |map: Overview<'_>| {
            let redraw = Event::Window(window::Event::RedrawRequested(Instant::now()));
            let action = map.update(&mut state, &redraw, Rectangle::with_size(SPACE), mouse::Cursor::Unavailable);
            match action.and_then(|action| action.into_inner().0) {
                Some(Did::Shaped(shape)) => Some(shape),
                _ => None,
            }
        };
        let shape = asks(map(1, None)).expect("it is too tall");
        assert_eq!(asks(map(1, Some(shape))), None, "it was told, and waits");
        assert_eq!(asks(map(2, None)), Some(shape), "another in its place wasn't");
    }

    #[test]
    fn what_is_looked_at_stays_in_sight_where_it_went() {
        let from = Rectangle::new(Point::new(100.0, 100.0), Size::new(200.0, 100.0));
        let to = Rectangle::new(Point::new(900.0, 50.0), Size::new(400.0, 200.0));
        let look = Look { middle: Point::new(150.0, 150.0), scale: 2.0 };
        assert_eq!(look.moved(from, to), Look { middle: Point::new(1000.0, 150.0), scale: 1.0 });
        assert_eq!(look.moved(from, from), look);
    }

    #[test]
    fn arrows_go_from_edge_to_edge() {
        let from = Rectangle::new(Point::new(0.0, 0.0), Size::new(100.0, 50.0));
        let to = Rectangle::new(Point::new(300.0, 200.0), Size::new(80.0, 40.0));
        let curve = Curve::between(from, to).unwrap();
        let on_edge = |at: Point, place: Rectangle| place.expand(0.2).contains(at) && !place.shrink(0.2).contains(at);
        assert!(on_edge(curve.start, from) && on_edge(curve.end, to), "{:?} {:?}", curve.start, curve.end);
        // Also from a large part to a small one right beside it.
        let large = Rectangle::new(Point::new(0.0, 0.0), Size::new(400.0, 600.0));
        let small = Rectangle::new(Point::new(40.0, 640.0), Size::new(60.0, 20.0));
        let curve = Curve::between(large, small).unwrap();
        assert!(on_edge(curve.start, large) && on_edge(curve.end, small), "{:?} {:?}", curve.start, curve.end);
        assert!(Curve::between(from, from).is_none());
    }
}
