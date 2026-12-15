//! A wrapper that keeps a title off the buttons on its right.
//!
//! A pane's title bar lays its title out as wide as the whole bar. When that
//! leaves no room for its buttons, it swaps them for a compact set, however
//! wide the bar is, and draws the title over those if it has to. Wrapped in
//! this, the title is cut off before the buttons instead, and the compact set
//! is only for bars too narrow for all the buttons.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::{Element, Event, Length, Rectangle, Size, Theme, Vector, mouse};

/// The least of a title that is worth showing beside all the buttons.
const LEAST_TITLE: f32 = 80.0;
/// Space kept free between a cut off title and all the buttons: a pane is
/// dragged by the part of its title bar that holds neither.
const GRIP: f32 = 24.0;

pub struct LeaveRoom<'a, Message> {
    /// The title, and all the buttons: those are only measured here.
    children: [Element<'a, Message, Theme, iced::Renderer>; 2],
    compact: f32,
}

/// `title`, cut off where the buttons start: `buttons`, a copy of all of them
/// to measure, or in a narrow bar the compact ones, `compact` pixels wide.
pub fn leave_room<'a, Message>(
    title: impl Into<Element<'a, Message>>,
    buttons: impl Into<Element<'a, Message>>,
    compact: f32,
) -> LeaveRoom<'a, Message> {
    LeaveRoom { children: [title.into(), buttons.into()], compact }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for LeaveRoom<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        self.children[0].as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let [title, buttons] = &mut self.children;
        let width = limits.max().width;
        let all = buttons.as_widget_mut().layout(&mut tree.children[1], renderer, limits).size().width;
        let beside_all = width - all - GRIP;
        let room = if beside_all >= LEAST_TITLE { beside_all } else { (width - self.compact).max(0.0) };
        let title = title.as_widget_mut().layout(&mut tree.children[0], renderer, &limits.max_width(room));
        layout::Node::with_children(title.size(), vec![title])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        let content = layout.children().next().unwrap();
        self.children[0].as_widget_mut().operate(&mut tree.children[0], content, renderer, operation);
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
        let content = layout.children().next().unwrap();
        self.children[0].as_widget_mut().update(
            &mut tree.children[0],
            event,
            content,
            cursor,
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
        let content = layout.children().next().unwrap();
        self.children[0].as_widget().mouse_interaction(&tree.children[0], content, cursor, viewport, renderer)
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
        // Content that doesn't fit its bounds (unwrapped text) would still
        // draw past them, over the buttons.
        let Some(clip) = layout.bounds().intersection(viewport) else { return };
        let content = layout.children().next().unwrap();
        renderer.with_layer(clip, |renderer| {
            self.children[0].as_widget().draw(&tree.children[0], renderer, theme, style, content, cursor, &clip);
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        let content = layout.children().next().unwrap();
        self.children[0].as_widget_mut().overlay(&mut tree.children[0], content, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<LeaveRoom<'a, Message>> for Element<'a, Message> {
    fn from(w: LeaveRoom<'a, Message>) -> Self {
        Element::new(w)
    }
}
