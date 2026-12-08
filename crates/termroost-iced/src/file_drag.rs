//! The rows of the Files tab, whose entries can be dragged into folders.
//!
//! Rows keep working as usual: a press still reaches them, so clicking an
//! entry opens it. Once the pointer moves a few pixels with the button held,
//! the entry is being moved, and the folder it would go into lights up: the
//! folder under the pointer, the folder of the file under it, or the tree's
//! own folder in the empty space below the rows. Letting go beside the tree,
//! or over the folder the entry is already in, leaves it where it is.
//!
//! Files dragged over from other apps light up the folder they would go
//! into the same way, and dropping them there sends [`FileTree::on_drop`].
//! That takes knowing where the pointer is (see [`crate::drag_pointer`]);
//! where the system can't say, files dropped on the window go to the tree's
//! own folder.
//!
//! A row is known again by what it shows (see [`RowId`]), not by where it
//! is: when rows above it come and go, as they do while agents work, it
//! keeps what it holds, such as the keyboard in a name being typed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::widget::{self, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::{
    Alignment, Border, Color, Element, Event, Length, Padding, Point, Rectangle, Size, Theme, Vector, mouse, window,
};

use crate::theme;

/// How far the pointer moves with the button held before a press becomes a drag.
const DRAG_THRESHOLD: f32 = 5.0;

/// What a row shows, by which it is known again once it has moved.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowId {
    /// A file or folder.
    Entry(PathBuf),
    /// Something said about a folder, such as that it is being read.
    Note(PathBuf),
    /// The name of something new in a folder.
    New(PathBuf),
}

/// What a row of the tree is, for dragging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub id: RowId,
    /// The file or folder the row shows, which can be dragged.
    pub entry: Option<PathBuf>,
    /// The folder something let go over the row goes into: a folder's own,
    /// or the one the row is in.
    pub folder: PathBuf,
}

type OnMove<'a, Message> = Box<dyn Fn(PathBuf, PathBuf) -> Message + 'a>;

pub struct FileTree<'a, Message> {
    rows: Vec<Element<'a, Message, Theme, iced::Renderer>>,
    slots: Vec<Slot>,
    /// The folder the tree shows.
    root: PathBuf,
    on_move: OnMove<'a, Message>,
    on_drop: Option<OnMove<'a, Message>>,
}

/// The rows of the tree of `root`. `on_move(entry, folder)` is sent when an
/// entry is let go over a folder it can go into.
pub fn file_tree<'a, Message>(
    rows: impl IntoIterator<Item = (Element<'a, Message>, Slot)>,
    root: PathBuf,
    on_move: impl Fn(PathBuf, PathBuf) -> Message + 'a,
) -> FileTree<'a, Message> {
    let (rows, slots) = rows.into_iter().unzip();
    FileTree { rows, slots, root, on_move: Box::new(on_move), on_drop: None }
}

impl<'a, Message> FileTree<'a, Message> {
    /// Called with `(file, folder)` for each file another app drops on the
    /// tree. Without it, they are left alone.
    pub fn on_drop(mut self, f: impl Fn(PathBuf, PathBuf) -> Message + 'a) -> Self {
        self.on_drop = Some(Box::new(f));
        self
    }
}

#[derive(Default)]
struct State {
    drag: Option<Drag>,
    /// Files from another app are over the window.
    files_over: bool,
    /// What each row showed when the rows were last looked at.
    rows: Vec<RowId>,
}

impl State {
    /// An entry is moving, or files from another app are over the window.
    fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.moving) || self.files_over
    }
}

#[derive(Clone, Debug)]
struct Drag {
    /// What is being dragged.
    entry: PathBuf,
    /// Where the button went down.
    origin: Point,
    /// Past the threshold: it is being moved.
    moving: bool,
}

/// Whether `entry` can go into `folder`: not where it is already, and a
/// folder not into itself or a folder inside it.
fn can_move(entry: &Path, folder: &Path) -> bool {
    entry.parent() != Some(folder) && !folder.starts_with(entry)
}

/// The folder something let go at `at` goes into: that of the row under it,
/// else (below the rows) `root`.
fn folder_at<'s>(at: Point, rows: &[Rectangle], slots: &'s [Slot], root: &'s Path) -> &'s Path {
    rows.iter().zip(slots).find(|(r, _)| (r.y..r.y + r.height).contains(&at.y)).map_or(root, |(_, s)| &s.folder)
}

/// The rows of `path` and of all shown inside it.
fn block(path: &Path, rows: &[Rectangle], slots: &[Slot]) -> Option<Rectangle> {
    rows.iter()
        .zip(slots)
        .filter(|(_, s)| s.entry.as_deref() == Some(path) || s.folder.starts_with(path))
        .map(|(r, _)| *r)
        .reduce(|a, b| a.union(&b))
}

impl<Message> FileTree<'_, Message> {
    fn rows(layout: Layout<'_>) -> Vec<Rectangle> {
        layout.children().map(|l| l.bounds()).collect()
    }

    /// The folder something let go with the pointer at `cursor` goes into.
    /// Beside the tree there is no position, and no folder.
    fn folder(&self, cursor: mouse::Cursor, layout: Layout<'_>) -> Option<&Path> {
        Some(folder_at(cursor.position()?, &Self::rows(layout), &self.slots, &self.root))
    }

    /// Where what is dragged now would go with the pointer at `cursor`.
    fn target(&self, state: &State, cursor: mouse::Cursor, layout: Layout<'_>) -> Option<&Path> {
        match state.drag.as_ref().filter(|d| d.moving) {
            Some(drag) => self.folder(cursor, layout).filter(|f| can_move(&drag.entry, f)),
            None if state.files_over && self.on_drop.is_some() => self.folder(cursor, layout),
            None => None,
        }
    }

    /// The part that lights up for `folder`: its rows, or for the tree's own
    /// folder all that is in view.
    fn lit(&self, folder: &Path, layout: Layout<'_>, viewport: &Rectangle) -> Rectangle {
        let rows = Self::rows(layout);
        match block(folder, &rows, &self.slots) {
            Some(rows) if folder != self.root => rows,
            // Inset, so its edge shows inside the clip.
            _ => Rectangle {
                x: viewport.x + 1.0,
                y: viewport.y + 1.0,
                width: (viewport.width - 2.0).max(0.0),
                height: (viewport.height - 2.0).max(0.0),
            },
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for FileTree<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State { rows: self.slots.iter().map(|s| s.id.clone()).collect(), ..State::default() })
    }

    fn children(&self) -> Vec<Tree> {
        self.rows.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        // Mostly the rows are the ones they were.
        if state.rows.iter().eq(self.slots.iter().map(|s| &s.id)) {
            return tree.diff_children(&self.rows);
        }
        let now = self.slots.iter().map(|s| s.id.clone()).collect();
        let before = std::mem::replace(&mut state.rows, now);
        let mut known: HashMap<RowId, Tree> = before.into_iter().zip(std::mem::take(&mut tree.children)).collect();
        tree.children = (self.rows.iter().zip(&self.slots))
            .map(|(row, slot)| match known.remove(&slot.id) {
                Some(mut tree) => {
                    tree.diff(row);
                    tree
                }
                None => Tree::new(row),
            })
            .collect();
    }

    fn size(&self) -> Size<Length> {
        Size { width: Length::Fill, height: Length::Shrink }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::flex::resolve(
            layout::flex::Axis::Vertical,
            renderer,
            limits,
            Length::Fill,
            Length::Shrink,
            Padding::ZERO,
            0.0,
            Alignment::Start,
            &mut self.rows,
            &mut tree.children,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((row, state), layout) in self.rows.iter_mut().zip(&mut tree.children).zip(layout.children()) {
                row.as_widget_mut().operate(state, layout, renderer, operation);
            }
        });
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
        // While something is dragged, the rows don't see the pointer: nothing
        // under it lights up but the folder it would go into, and the button
        // pressed to pick up an entry doesn't fire when let go.
        let mut row_cursor = cursor;
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                state.drag = cursor.position().and_then(|p| {
                    let row = layout.children().position(|l| l.bounds().contains(p))?;
                    Some(Drag { entry: self.slots.get(row)?.entry.clone()?, origin: p, moving: false })
                });
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(drag) = &mut state.drag {
                    // Beside the tree the cursor "levitates"; it is still where the pointer is.
                    if let Some(p) = cursor.land().position() {
                        drag.moving |= drag.origin.distance(p) >= DRAG_THRESHOLD;
                    }
                    if drag.moving {
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.drag.as_ref().is_some_and(|d| d.moving) {
                    row_cursor = mouse::Cursor::Unavailable;
                    if let Some(folder) = self.target(state, cursor, layout)
                        && let Some(drag) = &state.drag
                    {
                        shell.publish((self.on_move)(drag.entry.clone(), folder.to_path_buf()));
                    }
                    shell.capture_event();
                    shell.request_redraw();
                }
                state.drag = None;
            }
            Event::Window(window::Event::Unfocused) => {
                // The button may be let go where the window never hears of it.
                if state.drag.take().is_some() {
                    shell.request_redraw();
                }
            }
            Event::Window(window::Event::FileHovered(_)) => {
                state.files_over = true;
                shell.request_redraw();
            }
            Event::Window(window::Event::FilesHoveredLeft) => {
                state.files_over = false;
                shell.request_redraw();
            }
            Event::Window(window::Event::FileDropped(file)) => {
                state.files_over = false;
                // Where the system can't say where the pointer is, the
                // window knows of no cursor either.
                let folder = match cursor {
                    mouse::Cursor::Unavailable => Some(self.root.as_path()),
                    cursor => self.folder(cursor, layout),
                };
                if let Some(on_drop) = &self.on_drop
                    && let Some(folder) = folder
                {
                    shell.publish(on_drop(file.clone(), folder.to_path_buf()));
                }
                shell.request_redraw();
            }
            _ => {}
        }
        if state.dragging() {
            row_cursor = mouse::Cursor::Unavailable;
        }
        for ((row, state), layout) in self.rows.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            row.as_widget_mut().update(state, event, layout, row_cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if tree.state.downcast_ref::<State>().drag.as_ref().is_some_and(|d| d.moving) {
            return mouse::Interaction::Grabbing;
        }
        self.rows
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((row, state), layout)| row.as_widget().mouse_interaction(state, layout, cursor, viewport, renderer))
            .max()
            .unwrap_or_default()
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
        let state = tree.state.downcast_ref::<State>();
        let drag = state.drag.as_ref().filter(|d| d.moving);
        let lit = self.target(state, cursor, layout).map(|f| self.lit(f, layout, viewport));
        let rounded = Border::default().rounded(theme::RADIUS_SM);
        if let Some(lit) = lit {
            renderer.fill_quad(
                Quad { bounds: lit, border: rounded, ..Quad::default() },
                theme::accent(theme).scale_alpha(0.12),
            );
        }

        let row_cursor = if state.dragging() { mouse::Cursor::Unavailable } else { cursor };
        for ((row, state), layout) in self.rows.iter().zip(&tree.children).zip(layout.children()) {
            if layout.bounds().intersects(viewport) {
                row.as_widget().draw(state, renderer, theme, style, layout, row_cursor, viewport);
            }
        }

        // What is being moved, outlined where it was picked up.
        if let Some(lifted) = drag.and_then(|d| block(&d.entry, &Self::rows(layout), &self.slots)) {
            renderer.fill_quad(
                Quad { bounds: lifted, border: rounded.color(theme::muted(theme)).width(1.0), ..Quad::default() },
                Color::TRANSPARENT,
            );
        }
        if let Some(lit) = lit {
            renderer.fill_quad(
                Quad { bounds: lit, border: rounded.color(theme::accent(theme)).width(1.5), ..Quad::default() },
                Color::TRANSPARENT,
            );
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        // No tooltips or menus while an entry is moving.
        if tree.state.downcast_ref::<State>().drag.as_ref().is_some_and(|d| d.moving) {
            return None;
        }
        overlay::from_children(&mut self.rows, tree, layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<FileTree<'a, Message>> for Element<'a, Message> {
    fn from(tree: FileTree<'a, Message>) -> Self {
        Element::new(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(entry: Option<&str>, folder: &str) -> Slot {
        let id = entry.map_or_else(|| RowId::Note(folder.into()), |e| RowId::Entry(e.into()));
        Slot { id, entry: entry.map(PathBuf::from), folder: folder.into() }
    }

    /// The tree of /r with src open: src, src/lib.rs, docs, x.md; rows 20 high.
    fn tree() -> (Vec<Rectangle>, Vec<Slot>) {
        let slots = vec![
            slot(Some("/r/src"), "/r/src"),
            slot(Some("/r/src/lib.rs"), "/r/src"),
            slot(Some("/r/docs"), "/r/docs"),
            slot(Some("/r/x.md"), "/r"),
        ];
        let rows = (0..slots.len()).map(|i| Rectangle::new(Point::new(0.0, i as f32 * 20.0), Size::new(100.0, 20.0)));
        (rows.collect(), slots)
    }

    #[test]
    fn a_row_keeps_what_it_holds_when_rows_above_it_come_and_go() {
        type Field = iced::widget::text_input::State<<iced::Renderer as iced::advanced::text::Renderer>::Paragraph>;
        // Rows that each are a field, as a row whose name is being typed is.
        fn rows(names: &[&str]) -> FileTree<'static, ()> {
            let row = |name: &&str| (iced::widget::text_input("", "").into(), slot(Some(name), "/r"));
            file_tree(names.iter().map(row), "/r".into(), |_, _| ())
        }
        fn widget<'a>(rows: &'a FileTree<'static, ()>) -> &'a dyn Widget<(), Theme, iced::Renderer> {
            rows
        }
        let focused = |tree: &Tree| -> Vec<bool> {
            tree.children.iter().map(|row| row.state.downcast_ref::<Field>().is_focused()).collect()
        };

        let before = rows(&["/r/b", "/r/c", "/r/d"]);
        let mut tree = Tree::new(widget(&before));
        tree.children[1].state.downcast_mut::<Field>().focus();
        assert_eq!(focused(&tree), [false, true, false]);

        widget(&rows(&["/r/a", "/r/b", "/r/c", "/r/d"])).diff(&mut tree);
        assert_eq!(focused(&tree), [false, false, true, false], "a row came above it");
        widget(&rows(&["/r/c", "/r/d"])).diff(&mut tree);
        assert_eq!(focused(&tree), [true, false], "the rows above it went");
        widget(&rows(&["/r/d"])).diff(&mut tree);
        assert_eq!(focused(&tree), [false], "it went itself: what takes its place is another row");
    }

    #[test]
    fn drops_go_into_the_folder_under_the_pointer_or_of_the_file_there() {
        let (rows, slots) = tree();
        let root = Path::new("/r");
        let at = |y: f32| folder_at(Point::new(50.0, y), &rows, &slots, root);
        assert_eq!(at(10.0), Path::new("/r/src"), "a folder");
        assert_eq!(at(30.0), Path::new("/r/src"), "a file in it");
        assert_eq!(at(50.0), Path::new("/r/docs"));
        assert_eq!(at(70.0), root, "a file at the top");
        assert_eq!(at(200.0), root, "the empty space below");
    }

    #[test]
    fn entries_stay_out_of_where_they_are_and_of_themselves() {
        assert!(can_move(Path::new("/r/x.md"), Path::new("/r/src")));
        assert!(can_move(Path::new("/r/src/lib.rs"), Path::new("/r")), "out of a folder");
        assert!(!can_move(Path::new("/r/x.md"), Path::new("/r")), "where it is");
        assert!(!can_move(Path::new("/r/src"), Path::new("/r/src")), "into itself");
        assert!(!can_move(Path::new("/r/src"), Path::new("/r/src/deep")), "into a folder inside it");
        assert!(can_move(Path::new("/r/src"), Path::new("/r/src2")), "a folder named alike");
    }

    #[test]
    fn a_folder_lights_up_with_what_is_shown_inside_it() {
        let (rows, slots) = tree();
        assert_eq!(
            block(Path::new("/r/src"), &rows, &slots),
            Some(Rectangle::new(Point::ORIGIN, Size::new(100.0, 40.0)))
        );
        assert_eq!(block(Path::new("/r/docs"), &rows, &slots), Some(rows[2]));
        assert_eq!(block(Path::new("/r/x.md"), &rows, &slots), Some(rows[3]), "a file is its row");
        assert_eq!(block(Path::new("/r/gone"), &rows, &slots), None);
    }
}
