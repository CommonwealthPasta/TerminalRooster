//! Where the pointer is while another app drags files over the window.
//!
//! The window hears nothing of the pointer then (the app dragging has it),
//! and a drop doesn't say where it happened. So [`follow`] asks the system
//! where the pointer is, and gives its content that as the cursor, while
//! files are over the window and as they are dropped. Only Windows is asked
//! (the window must be known, see [`set_window`]); elsewhere the content
//! gets the cursor the window last knew of, which is usually none.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{self, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::{Element, Event, Length, Point, Rectangle, Size, Theme, Vector, mouse, window};

/// How often the pointer is looked for while files are over the window.
const FRAME: Duration = Duration::from_millis(30);

/// The window's id from the system (`window::raw_id`); 0 until known.
static WINDOW: AtomicU64 = AtomicU64::new(0);

/// Remembers the window's id from the system, to ask where the pointer is in it.
pub fn set_window(raw_id: u64) {
    WINDOW.store(raw_id, Ordering::Relaxed);
}

/// Where the pointer is in the window, in its logical pixels, if the system says.
fn pointer() -> Option<Point> {
    imp::pointer(WINDOW.load(Ordering::Relaxed))
}

#[cfg(windows)]
mod imp {
    use iced::Point;
    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    /// `window` is winit's id of the window, which on Windows is its handle.
    pub(super) fn pointer(window: u64) -> Option<Point> {
        if window == 0 {
            return None;
        }
        let hwnd = window as usize as HWND;
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: `p` outlives the calls; a handle that is no longer a window only makes them fail.
        let dpi = unsafe {
            if GetCursorPos(&mut p) == 0 || ScreenToClient(hwnd, &mut p) == 0 {
                return None;
            }
            GetDpiForWindow(hwnd)
        };
        // The scale winit gives the window is its DPI over 96.
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        Some(Point::new(p.x as f32 / scale, p.y as f32 / scale))
    }
}

#[cfg(not(windows))]
mod imp {
    use iced::Point;

    pub(super) fn pointer(_window: u64) -> Option<Point> {
        None
    }
}

pub struct Follow<'a, Message> {
    content: Element<'a, Message, Theme, iced::Renderer>,
}

/// `content`, given where the pointer is while another app drags files over
/// the window.
pub fn follow<'a, Message>(content: impl Into<Element<'a, Message>>) -> Follow<'a, Message> {
    Follow { content: content.into() }
}

#[derive(Default)]
struct State {
    /// Files from another app are over the window.
    files_over: bool,
    /// Where the pointer is meanwhile, if the system says.
    at: Option<Point>,
}

impl State {
    /// The cursor for the content: where the pointer is, while files are over the window.
    fn cursor(&self, cursor: mouse::Cursor) -> mouse::Cursor {
        match self.at {
            Some(at) if self.files_over => mouse::Cursor::Available(at),
            _ => cursor,
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Follow<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let dropped = matches!(event, Event::Window(window::Event::FileDropped(_)));
        match event {
            Event::Window(window::Event::FileHovered(_) | window::Event::FileDropped(_)) => {
                state.files_over = true;
                state.at = pointer();
                shell.request_redraw();
            }
            // The content follows the pointer, for showing where the files would go.
            Event::Window(window::Event::RedrawRequested(now)) if state.files_over => {
                state.at = pointer();
                shell.request_redraw_at(*now + FRAME);
            }
            Event::Window(window::Event::FilesHoveredLeft) => {
                *state = State::default();
                shell.request_redraw();
            }
            _ => {}
        }
        let content_cursor = state.cursor(cursor);
        if dropped {
            // Each dropped file comes on its own, so the next asks again.
            *state = State::default();
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            content_cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let cursor = tree.state.downcast_ref::<State>().cursor(cursor);
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let cursor = tree.state.downcast_ref::<State>().cursor(cursor);
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Follow<'a, Message>> for Element<'a, Message> {
    fn from(follow: Follow<'a, Message>) -> Self {
        Element::new(follow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_stands_in_for_the_cursor_only_while_files_are_over() {
        let at = Point::new(3.0, 4.0);
        let window = mouse::Cursor::Unavailable;
        assert_eq!(State { files_over: true, at: Some(at) }.cursor(window), mouse::Cursor::Available(at));
        assert_eq!(State { files_over: true, at: None }.cursor(window), window, "the system didn't say");
        assert_eq!(State { files_over: false, at: Some(at) }.cursor(window), window);
    }

    #[cfg(windows)]
    #[test]
    fn an_unknown_window_has_no_pointer() {
        assert_eq!(imp::pointer(0), None);
    }
}
