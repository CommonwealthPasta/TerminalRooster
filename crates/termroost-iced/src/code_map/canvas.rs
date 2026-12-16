//! Draws the map: parts as boxes, what uses what as arrows between them.
//! The wheel zooms around the pointer, dragging moves the map, a click picks
//! a part, and a double click goes into it.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};

use iced::advanced::mouse::{self, click};
use iced::advanced::text::Alignment as TextAlign;
use iced::alignment::Vertical;
use iced::widget::canvas::{self, Action, Event, Frame, Geometry, LineDash, Path, Stroke, Text};
use iced::{Color, Font, Point, Rectangle, Size, Theme, Vector};
use termroost_core::code_map::outline::ItemKind;
use termroost_core::code_map::scene::{Arrow, Block, Change, Part, Scene, with_folder};

use super::layout::{Plan, tag, tag_width};
use crate::theme::{self, MONO, SEMIBOLD, Tone, UI};

const MARGIN: f32 = 28.0;
const MIN_SCALE: f32 = 0.08;
const MAX_SCALE: f32 = 3.0;
/// The whole map is never shown smaller than this at first, nor larger.
const FIT: std::ops::RangeInclusive<f32> = 0.45..=1.1;
const STEP: f32 = 1.2;
/// Wheel travel in pixels (from a touchpad) that counts as one notch.
const NOTCH_PIXELS: f32 = 50.0;
/// How far the pointer moves with the button held before it drags the map.
const DRAG: f32 = 4.0;
const CORNER: f32 = 7.0;
/// Text smaller than this is left out.
const LEGIBLE: f32 = 4.5;

/// How the map is looked at.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Camera {
    /// Screen pixels per pixel of the plan; `None` fits it to the space.
    pub scale: Option<f32>,
    /// From the middle of the space to the middle of the plan.
    pub offset: Vector,
}

impl Camera {
    fn scale_in(self, plan: Size, space: Size) -> f32 {
        let fit = || {
            let room = Size::new((space.width - 2.0 * MARGIN).max(1.0), (space.height - 2.0 * MARGIN).max(1.0));
            let fit = (room.width / plan.width.max(1.0)).min(room.height / plan.height.max(1.0));
            fit.clamp(*FIT.start(), *FIT.end())
        };
        self.scale.unwrap_or_else(fit)
    }

    /// Where the plan's top left corner is in the space.
    fn origin(self, plan: Size, space: Size) -> Vector {
        let scale = self.scale_in(plan, space);
        Vector::new((space.width - plan.width * scale) / 2.0, (space.height - plan.height * scale) / 2.0) + self.offset
    }

    /// The place of the plan at `at` in the space.
    fn to_plan(self, at: Point, plan: Size, space: Size) -> Point {
        let (scale, origin) = (self.scale_in(plan, space), self.origin(plan, space));
        Point::new((at.x - origin.x) / scale, (at.y - origin.y) / scale)
    }

    /// Closer by `factor`, with what is at `at` staying there.
    fn zoomed(self, factor: f32, at: Point, plan: Size, space: Size) -> Camera {
        let old = self.scale_in(plan, space);
        let scale = (old * factor).clamp(MIN_SCALE, MAX_SCALE);
        let there = at - Point::new(space.width / 2.0, space.height / 2.0);
        Camera { scale: Some(scale), offset: there - (there - self.offset) * (scale / old) }
    }
}

/// What the user did on the map.
#[derive(Clone, Debug)]
pub enum Did {
    Looked(Camera),
    Picked(Option<Part>),
    Entered(Part),
}

/// The map of one scene.
pub struct Map<'a> {
    pub scene: &'a Scene,
    pub plan: &'a Plan,
    /// Another number for each scene and plan.
    pub version: u64,
    pub camera: Camera,
    pub picked: Option<&'a Part>,
}

#[derive(Default)]
pub struct State {
    /// Where the button went down, the camera's offset then, and whether the
    /// map moved since.
    grab: Option<(Point, Vector, bool)>,
    last_click: Option<click::Click>,
    hovered: Option<usize>,
    drawn: canvas::Cache,
    /// What is drawn there.
    drawn_for: Cell<u64>,
}

impl Map<'_> {
    fn block_at(&self, at: Point, space: Size) -> Option<usize> {
        let at = self.camera.to_plan(at, self.plan.size, space);
        self.plan.places.iter().position(|place| place.contains(at))
    }

    /// The middle of part `at`, in a space of this size.
    #[cfg(test)]
    pub fn spot(&self, at: usize, space: Size) -> Point {
        let (scale, origin) = (self.camera.scale_in(self.plan.size, space), self.camera.origin(self.plan.size, space));
        let middle = self.plan.places[at].center();
        Point::new(middle.x * scale + origin.x, middle.y * scale + origin.y)
    }

    /// The part whose arrows stand out: the one under the pointer, else the
    /// picked one.
    fn lit(&self, state: &State) -> Option<usize> {
        let picked = || self.picked.and_then(|p| self.scene.blocks.iter().position(|b| b.part == *p));
        state.hovered.filter(|i| *i < self.scene.blocks.len()).or_else(picked)
    }
}

impl canvas::Program<Did> for Map<'_> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Did>> {
        let space = bounds.size();
        match event {
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let at = cursor.position_in(bounds)?;
                let notches = match *delta {
                    mouse::ScrollDelta::Lines { y, .. } => y,
                    mouse::ScrollDelta::Pixels { y, .. } => y / NOTCH_PIXELS,
                };
                let camera = self.camera.zoomed(STEP.powf(notches), at, self.plan.size, space);
                Some(Action::publish(Did::Looked(camera)).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let at = cursor.position_in(bounds)?;
                let click = click::Click::new(at, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                if click.kind() == click::Kind::Double
                    && let Some(block) = self.block_at(at, space)
                {
                    state.grab = None;
                    let part = self.scene.blocks[block].part.clone();
                    return Some(Action::publish(Did::Entered(part)).and_capture());
                }
                state.grab = Some((at, self.camera.offset, false));
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let at = *position - Vector::new(bounds.x, bounds.y);
                if let Some((from, start, moved)) = &mut state.grab {
                    *moved |= at.distance(*from) > DRAG;
                    if !*moved {
                        return None;
                    }
                    let scale = self.camera.scale_in(self.plan.size, space);
                    let camera = Camera { scale: Some(scale), offset: *start + (at - *from) };
                    return Some(Action::publish(Did::Looked(camera)).and_capture());
                }
                let hovered = cursor.position_in(bounds).and_then(|at| self.block_at(at, space));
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
                let part = self.block_at(from, space).map(|i| self.scene.blocks[i].part.clone());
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
        let lit = self.lit(state);
        let mut key = DefaultHasher::new();
        (self.version, lit, state.hovered).hash(&mut key);
        self.picked.hash(&mut key);
        let camera = [self.camera.scale.unwrap_or(-1.0), self.camera.offset.x, self.camera.offset.y];
        camera.map(f32::to_bits).hash(&mut key);
        for color in [theme::ink(theme), theme::raised(theme), theme::accent(theme)] {
            color.into_rgba8().hash(&mut key);
        }
        if state.drawn_for.replace(key.finish()) != key.finish() {
            state.drawn.clear();
        }
        let drawn = state.drawn.draw(renderer, bounds.size(), |frame| {
            // Text would go over what is beside the map.
            frame.with_clip(Rectangle::with_size(bounds.size()), |frame| self.paint(frame, theme, lit, state.hovered));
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

impl Map<'_> {
    /// Draws all of it, with the arrows of the `lit` part standing out.
    fn paint(&self, frame: &mut Frame, theme: &Theme, lit: Option<usize>, hovered: Option<usize>) {
        let space = frame.size();
        let scale = self.camera.scale_in(self.plan.size, space);
        frame.translate(self.camera.origin(self.plan.size, space));
        frame.scale(scale);
        let most = self.scene.arrows.iter().map(|a| a.uses.calls + a.uses.types).max().unwrap_or(1);
        let crowded = (self.scene.arrows.len() > 40).then_some(most as f32);
        let pen = Pen { theme, scale, crowded };
        let (first, last) = (self.camera.to_plan(Point::ORIGIN, self.plan.size, space), space / scale);
        let seen = Rectangle::new(first, last);
        // Those that stand out over the others.
        let touches = |a: &Arrow| lit.is_some_and(|i| a.from == i || a.to == i);
        for arrow in self.scene.arrows.iter().filter(|a| !touches(a)) {
            pen.arrow(frame, self.plan, arrow, lit.map(|_| false), false);
        }
        for arrow in self.scene.arrows.iter().filter(|a| touches(a)) {
            pen.arrow(frame, self.plan, arrow, Some(true), lit == Some(arrow.from));
        }
        let blocks = self.scene.blocks.iter().zip(&self.plan.places).enumerate();
        for (i, (block, place)) in blocks.filter(|(_, (_, place))| seen.intersects(place)) {
            let near = lit.is_none_or(|lit| {
                lit == i || self.scene.arrows.iter().any(|a| (a.from, a.to) == (lit, i) || (a.from, a.to) == (i, lit))
            });
            pen.block(frame, block, *place, near, self.picked == Some(&block.part), hovered == Some(i));
        }
        // Over the parts: what is said of an arrow is there to be read.
        for arrow in &self.scene.arrows {
            if touches(arrow) || lit.is_none() {
                pen.tag(frame, self.plan, arrow, touches(arrow));
            }
        }
    }
}

/// The color that says how something changed.
pub fn change_tone(change: Change) -> Tone {
    match change {
        Change::Added => Tone::Success,
        Change::Removed => Tone::Danger,
        Change::Changed => Tone::Warning,
    }
}

/// The way of an arrow, whose head is at the last of it.
struct Curve {
    start: Point,
    bend_out: Point,
    bend_in: Point,
    /// Where the line ends and the head begins.
    neck: Point,
    end: Point,
}

impl Curve {
    /// From one part to another, with a head of this length.
    fn of(from: Rectangle, to: Rectangle, head: f32) -> Curve {
        let start = Point::new(from.x + from.width, from.center_y());
        // Forward, a gentle bend; back or beside, out to the right and round
        // to the right side of what is used.
        if to.x > start.x {
            let end = Point::new(to.x, to.center_y());
            let reach = ((end.x - start.x) * 0.5).clamp(30.0, 160.0);
            Curve {
                start,
                bend_out: Point::new(start.x + reach, start.y),
                bend_in: Point::new(end.x - reach, end.y),
                neck: Point::new(end.x - head, end.y),
                end,
            }
        } else {
            let end = Point::new(to.x + to.width, to.center_y());
            let reach = 46.0 + (start.y - end.y).abs() * 0.12 + (start.x - end.x).abs() * 0.1;
            Curve {
                start,
                bend_out: Point::new(start.x + reach, start.y),
                bend_in: Point::new(end.x.max(start.x) + reach, end.y),
                neck: Point::new(end.x + head, end.y),
                end,
            }
        }
    }

    fn middle(&self) -> Point {
        let mid = |a: f32, b: f32, c: f32, d: f32| (a + 3.0 * b + 3.0 * c + d) / 8.0;
        Point::new(
            mid(self.start.x, self.bend_out.x, self.bend_in.x, self.neck.x),
            mid(self.start.y, self.bend_out.y, self.bend_in.y, self.neck.y),
        )
    }
}

struct Pen<'a> {
    theme: &'a Theme,
    scale: f32,
    /// Many arrows cross: those used most are to be seen through the rest.
    /// How much the strongest is used.
    crowded: Option<f32>,
}

impl Pen<'_> {
    /// An arrow: one that stands out (`Some(true)`), steps back (`Some(false)`)
    /// or neither. `out`: it leaves the part that stands out.
    fn arrow(&self, frame: &mut Frame, plan: &Plan, arrow: &Arrow, lit: Option<bool>, out: bool) {
        let (from, to) = (plan.places[arrow.from], plan.places[arrow.to]);
        let count = arrow.uses.calls + arrow.uses.types + arrow.uses.said;
        let color = match arrow.change {
            Some(change @ (Change::Added | Change::Removed)) => theme::tone_color(self.theme, change_tone(change)),
            _ if lit == Some(true) && out => theme::accent(self.theme),
            _ => theme::ink(self.theme),
        };
        let strength = match (lit, arrow.change) {
            (Some(true), _) => 0.9,
            (_, Some(Change::Added | Change::Removed)) => 0.75,
            (Some(false), _) => 0.05,
            (None, _) => self.crowded.map_or(0.42, |most| 0.07 + 0.45 * (count as f32 / most).sqrt()),
        };
        let color = color.scale_alpha(strength);
        let width = (1.0 + (count.max(1) as f32).ln() * 0.45).min(4.5);
        let Curve { start, bend_out, bend_in, neck, end } = Curve::of(from, to, 7.0 + width);
        let line = Path::new(|p| {
            p.move_to(start);
            p.bezier_curve_to(bend_out, bend_in, neck);
        });
        let mut stroke = Stroke::default().with_color(color).with_width(width * self.scale.max(0.5));
        if arrow.change == Some(Change::Removed) {
            stroke.line_dash = LineDash { segments: &[7.0, 5.0], offset: 0 };
        } else if arrow.uses.is_guess() {
            stroke.line_dash = LineDash { segments: &[2.5, 4.5], offset: 0 };
        } else if arrow.uses.calls + arrow.uses.types == 0 {
            // Only said, not in the code.
            stroke.line_dash = LineDash { segments: &[12.0, 4.0], offset: 0 };
        }
        frame.stroke(&line, stroke);
        let wing = 3.5 + width * 0.8;
        let tip = Path::new(|p| {
            p.move_to(end);
            p.line_to(Point::new(neck.x, neck.y - wing));
            p.line_to(Point::new(neck.x, neck.y + wing));
            p.close();
        });
        frame.fill(&tip, color);
    }

    /// What stands on an arrow: what was said of it, or else how often it is
    /// used, where it stands out.
    fn tag(&self, frame: &mut Frame, plan: &Plan, arrow: &Arrow, lit: bool) {
        let count = arrow.uses.calls + arrow.uses.types + arrow.uses.said;
        if 11.0 * self.scale < LEGIBLE || (arrow.notes.is_empty() && !(lit && count > 1)) {
            return;
        }
        let label = tag(&arrow.notes).unwrap_or_else(|| count.to_string());
        let stale = arrow.notes.iter().any(|note| note.stale);
        let edge = if stale { theme::tone_color(self.theme, Tone::Warning) } else { theme::muted(self.theme) };
        let at = Curve::of(plan.places[arrow.from], plan.places[arrow.to], 7.0).middle();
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

    fn block(&self, frame: &mut Frame, block: &Block, place: Rectangle, near: bool, picked: bool, hovered: bool) {
        let fade = |color: Color| if near { color } else { color.scale_alpha(0.35) };
        let shape = Path::rounded_rectangle(place.position(), place.size(), CORNER.into());
        let fill = if block.outside {
            theme::mix(self.theme.palette().background, theme::raised(self.theme), 0.35)
        } else {
            theme::raised(self.theme)
        };
        frame.fill(&shape, fill);
        let change = block.change.map(|c| theme::tone_color(self.theme, change_tone(c)));
        let (edge, width) = if picked {
            (theme::accent(self.theme), 2.0)
        } else if let Some(change) = change {
            (change, 1.6)
        } else if hovered {
            (theme::accent(self.theme).scale_alpha(0.7), 1.4)
        } else {
            (theme::ink(self.theme).scale_alpha(0.22), 1.0)
        };
        let mut stroke = Stroke::default().with_color(fade(edge)).with_width(width);
        if block.outside && !picked {
            stroke.line_dash = LineDash { segments: &[4.0, 3.0], offset: 0 };
        }
        frame.stroke(&shape, stroke);
        if 13.0 * self.scale < LEGIBLE {
            return;
        }
        let ink = if block.outside { theme::muted(self.theme) } else { theme::ink(self.theme) };
        let font: Font = match &block.part {
            Part::Folder(_) | Part::Outside(_) => SEMIBOLD,
            Part::Item(_) if block.kind == Some(ItemKind::Function) => MONO,
            _ => UI,
        };
        let size = if font == MONO { 11.5 } else { 13.0 };
        let left = place.x + 12.0;
        frame.fill_text(Text {
            content: cut(&block.label, ((place.width - 22.0) / if font == MONO { 7.0 } else { 6.9 }) as usize),
            position: Point::new(left, place.y + 9.0),
            color: fade(ink),
            size: size.into(),
            font,
            ..Text::default()
        });
        if 10.5 * self.scale < LEGIBLE {
            return;
        }
        frame.fill_text(Text {
            content: cut(&about(block), ((place.width - 22.0) / 5.6) as usize),
            position: Point::new(left, place.y + 26.0),
            color: fade(change.map_or(theme::muted(self.theme), |_| {
                theme::tone_text(self.theme, block.change.map_or(Tone::Neutral, change_tone))
            })),
            size: 10.5.into(),
            font: UI,
            ..Text::default()
        });
    }
}

/// The line under a part's name.
pub fn about(block: &Block) -> String {
    let lines = |n: usize| if n == 1 { "1 line".to_owned() } else { format!("{n} lines") };
    match (&block.part, block.change) {
        (Part::Outside(_), None | Some(Change::Changed)) => "not code here".into(),
        (Part::Item(_) | Part::Outside(_), Some(Change::Added)) => "new".into(),
        (_, Some(Change::Removed)) => "removed".into(),
        (Part::Item(_), Some(Change::Changed)) => "changed".into(),
        (_, Some(Change::Added)) => format!("new · {}", functions(block.functions)),
        (_, Some(Change::Changed)) if block.changed > 0 => format!("{} changed", block.changed),
        (_, Some(Change::Changed)) => "changed".into(),
        (Part::Item(place), None) if block.outside => with_folder(&place.file).to_owned(),
        (Part::Item(place), None) if place.is_top() => "top of the file".into(),
        (Part::Item(_), None) if block.kind == Some(ItemKind::Type) => format!("type · {}", lines(block.lines)),
        (Part::Item(_), None) => lines(block.lines),
        (_, None) => functions(block.functions),
    }
}

fn functions(n: usize) -> String {
    match n {
        0 => "no functions".into(),
        1 => "1 function".into(),
        n if n >= 1000 => format!("{},{:03} functions", n / 1000, n % 1000),
        n => format!("{n} functions"),
    }
}

/// `text` in at most `most` characters.
pub fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    text.chars().take(most.saturating_sub(1)).chain(['…']).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: Size = Size::new(1000.0, 500.0);
    const SPACE: Size = Size::new(800.0, 600.0);

    #[test]
    fn zooming_keeps_what_is_under_the_pointer() {
        let at = Point::new(130.0, 440.0);
        let camera = Camera::default();
        let there = camera.to_plan(at, PLAN, SPACE);
        let closer = camera.zoomed(1.7, at, PLAN, SPACE);
        let still = closer.to_plan(at, PLAN, SPACE);
        assert!(there.distance(still) < 0.01, "{there:?} {still:?}");
        assert!(closer.zoomed(1000.0, at, PLAN, SPACE).scale == Some(MAX_SCALE));
    }

    #[test]
    fn a_map_is_first_shown_whole() {
        let camera = Camera::default();
        let first = camera.to_plan(Point::ORIGIN, PLAN, SPACE);
        let last = camera.to_plan(Point::new(SPACE.width, SPACE.height), PLAN, SPACE);
        assert!(first.x < 0.0 && first.y < 0.0 && last.x > PLAN.width && last.y > PLAN.height);
        // Not so small that nothing can be read, however large it is.
        assert_eq!(camera.scale_in(Size::new(90_000.0, 90_000.0), SPACE), *FIT.start());
    }

    #[test]
    fn functions_are_counted() {
        assert_eq!([0, 1, 41, 2105].map(functions), ["no functions", "1 function", "41 functions", "2,105 functions"]);
    }

    #[test]
    fn long_names_are_cut() {
        assert_eq!(cut("view", 8), "view");
        assert_eq!(cut("view_everything", 8), "view_ev…");
    }
}
