//! What shows while a project is first mapped, which takes as long as its
//! language servers do: dots in a wave, over a bar that fills as what its
//! names refer to gets known.

use std::time::{Duration, Instant};

use iced::widget::canvas::{self, Action, Event, Frame, Geometry, Path};
use iced::widget::column;
use iced::{Alignment, Element, Point, Rectangle, Renderer, Size, Theme, mouse, window};

use crate::app::Message;
use crate::sidebar::muted_text;
use crate::theme;

const SIZE: Size = Size::new(220.0, 40.0);
/// How long each picture of the wave shows. Each one redraws the window, on
/// the thread that also takes the servers' answers: at 33 ms, the map took
/// noticeably longer to load.
const FRAME: Duration = Duration::from_millis(70);
const DOTS: usize = 9;
const DOT: f32 = 3.0;
/// Between the middles of two dots, and how far each goes up and down.
const APART: f32 = 15.0;
const HEIGHT: f32 = 6.5;
/// How far the wave gets from one dot to the next, and in a second.
const PHASE: f32 = 0.75;
const SPEED: f32 = 4.6;
const BAR: f32 = 4.0;
/// How much of the bar's way to where it should be is left after a second:
/// what is known comes in bursts, and the bar is to glide.
const LEFT: f32 = 0.06;

/// The wave and the bar.
struct Loading {
    /// How much is done, of 1; `None` while that can't be told, as when a
    /// server starts.
    done: Option<f32>,
}

#[derive(Default)]
struct State {
    since: Option<Instant>,
    last: Option<Instant>,
    /// For how long it has been moving, in seconds.
    time: f32,
    /// How far the bar is drawn.
    shown: f32,
}

impl State {
    fn go_on(&mut self, now: Instant, done: Option<f32>) {
        let since = *self.since.get_or_insert(now);
        let passed = self.last.replace(now).map_or(0.0, |last| now.saturating_duration_since(last).as_secs_f32());
        self.time = now.saturating_duration_since(since).as_secs_f32();
        // Never back: more to ask about may turn up on the way.
        let goal = done.unwrap_or(0.0).max(self.shown);
        self.shown = goal - (goal - self.shown) * LEFT.powf(passed);
    }
}

impl canvas::Program<Message> for Loading {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &Event,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let Event::Window(window::Event::RedrawRequested(now)) = event else { return None };
        state.go_on(*now, self.done);
        Some(Action::request_redraw_at(*now + FRAME))
    }

    fn draw(
        &self,
        state: &State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let (behind, accent) = (theme.palette().background, theme::accent(theme));
        let first = (bounds.width - (DOTS - 1) as f32 * APART) / 2.0;
        for dot in 0..DOTS {
            let height = (state.time * SPEED - dot as f32 * PHASE).sin();
            let middle = Point::new(first + dot as f32 * APART, DOT + HEIGHT - height * HEIGHT);
            // The higher, the brighter.
            frame.fill(&Path::circle(middle, DOT), theme::mix(behind, accent, 0.65 + 0.35 * height));
        }
        let top = bounds.height - BAR;
        let bar = |from: f32, to: f32| {
            let size = Size::new(((to - from) * bounds.width).max(BAR), BAR);
            Path::rounded_rectangle(Point::new(from * bounds.width, top), size, (BAR / 2.0).into())
        };
        frame.fill(&bar(0.0, 1.0), theme::mix(behind, theme::ink(theme), 0.16));
        match self.done {
            Some(_) => frame.fill(&bar(0.0, state.shown), accent),
            // Back and forth: something goes on.
            None => {
                let from = 0.35 - 0.35 * (state.time * 1.9).cos();
                frame.fill(&bar(from, from + 0.3), accent);
            }
        }
        vec![frame.into_geometry()]
    }
}

/// The wave and the bar, with `what` goes on.
pub(super) fn view_loading<'a>(what: String, done: Option<f32>) -> Element<'a, Message> {
    let moving = canvas::Canvas::new(Loading { done }).width(SIZE.width).height(SIZE.height);
    column![moving, muted_text(what)].spacing(9).align_x(Alignment::Center).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_glides_to_what_is_done_and_never_back() {
        let start = Instant::now();
        let mut state = State::default();
        let mut at = |ms: u64, done: Option<f32>| {
            state.go_on(start + Duration::from_millis(ms), done);
            state.shown
        };
        assert_eq!(at(0, None), 0.0);
        let soon = at(33, Some(0.5));
        assert!(soon > 0.0 && soon < 0.1, "{soon}");
        let later = at(3000, Some(0.5));
        assert!(later > 0.49 && later <= 0.5, "{later}");
        // More turned up to ask about.
        assert_eq!(at(3100, Some(0.4)), later);
        assert_eq!(at(3200, None), later);
        assert!(at(9000, Some(1.0)) > 0.99);
    }
}
