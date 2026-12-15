//! Comparing the map with a commit: what changed since one, or what one
//! changed. The maps of commits are made from git and from what is known of
//! the files as they are now (`termroost_core::code_map::commits`), so they
//! wait until all of that is known.

use std::path::Path;
use std::sync::Arc;

use iced::widget::{Column, button, column, container, row, text, tooltip};
use iced::{Alignment, Element, Length, Task};
use termroost_core::code_map::commits;
use termroost_core::code_map::graph::Graph;
use termroost_core::git::{Commit, Repo, Rev, same_path};

use super::{MapDoc, MapMsg};
use crate::app::{App, Message};
use crate::context_menu::context_menu;
use crate::editor::DocId;
use crate::git_panel::{ago, shorten};
use crate::icons::Icon;
use crate::sidebar::muted_text;
use crate::theme::{self, TEXT_SM};
use crate::ui::{self, tip};

/// How many commits there are to choose from.
const MAX_COMMITS: usize = 100;
const MENU_WIDTH: f32 = 380.0;
const MENU_HEIGHT: f32 = 360.0;

/// What the map is compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Against {
    /// What is there now, with this commit.
    Since(Commit),
    /// This commit, with the one before it.
    Only(Commit),
}

impl Against {
    fn commit(&self) -> &Commit {
        match self {
            Against::Since(commit) | Against::Only(commit) => commit,
        }
    }
}

/// A comparison, and what was read for it.
#[derive(Debug)]
pub struct Compared {
    pub against: Against,
    /// `None` until it is read.
    pub before: Option<Arc<Graph>>,
    /// With [`Against::Only`]: the commit itself, shown instead of what is
    /// there now.
    pub after: Option<Arc<Graph>>,
    pub reading: bool,
}

impl Compared {
    pub fn is_done(&self) -> bool {
        self.before.is_some()
    }
}

/// The menu of commits.
#[derive(Debug, Default)]
pub struct Commits {
    /// `None` until read.
    pub read: Option<Result<Vec<Commit>, String>>,
}

impl MapDoc {
    /// What changes are told by, in words.
    pub(super) fn compared_with(&self) -> String {
        match self.compared.as_ref().map(|c| &c.against) {
            None => "Since the map was opened or cleared".into(),
            Some(Against::Since(c)) => format!("Since {} {}", c.short, c.subject),
            Some(Against::Only(c)) => format!("In {} {}", c.short, c.subject),
        }
    }
}

/// The repository in folder `root`, if that is one.
pub(super) fn repo_in(root: &Path) -> Option<Repo> {
    Repo::discover(root).filter(|repo| same_path(&repo.worktree, root))
}

impl App {
    /// Opens the menu of commits of map `id`, and reads them, or closes it.
    pub(super) fn open_commits(&mut self, id: DocId, open: bool) -> Task<Message> {
        let Some(map) = self.map_mut(id) else { return Task::none() };
        if !open {
            map.commits = None;
            return Task::none();
        }
        map.commits = Some(Commits::default());
        let Some(repo) = map.repo.clone() else { return Task::none() };
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(repo.log(false, MAX_COMMITS));
        });
        Task::perform(async move { rx.recv().await.unwrap_or_else(|_| Err("reading them stopped".into())) }, move |r| {
            Message::Map(MapMsg::CommitsRead(id, r))
        })
    }

    /// Compares map `id` with something else.
    pub(super) fn compare_map(&mut self, id: DocId, against: Option<Against>) -> Task<Message> {
        let Some(map) = self.map_mut(id) else { return Task::none() };
        map.commits = None;
        if against.is_some() && map.repo.is_none() {
            self.error = Some("This map is not of a Git repository: it has no commits to compare with.".into());
            return Task::none();
        }
        map.picked = None;
        map.compared = against.map(|against| Compared { against, before: None, after: None, reading: false });
        // A commit is shown once it is read; what is there now is here.
        if map.compared.is_none() {
            map.look(true);
        }
        self.read_compared(id)
    }

    /// Shows what a commit of the session's repository changed.
    pub(super) fn open_commit_map(&mut self, commit: Commit) -> Task<Message> {
        self.close_log_menu();
        // The commit's own repository, wherever the focused terminal is.
        let Some(root) = self.active_repo().map(|repo| repo.worktree.clone()) else { return Task::none() };
        let there = self.shown_map().is_some_and(|(_, map)| same_path(&map.root, &root));
        let opened = if there { Task::none() } else { self.show_map_of(root.clone()) };
        let shown = self.shown_map().filter(|(_, map)| same_path(&map.root, &root)).map(|(id, _)| id);
        let Some(id) = shown else { return opened };
        Task::batch([opened, self.compare_map(id, Some(Against::Only(commit)))])
    }

    /// Makes the maps of the commit that map `id` is compared with, on a
    /// thread, once all is known of what is there now.
    pub(super) fn read_compared(&mut self, id: DocId) -> Task<Message> {
        let Some(map) = self.map_mut(id) else { return Task::none() };
        let ready = map.knows_all();
        let repo = map.repo.clone();
        let files = map.links.files();
        let Some(compared) = map.compared.as_mut().filter(|c| ready && !c.reading && !c.is_done()) else {
            return Task::none();
        };
        let Some(repo) = repo else { return Task::none() };
        compared.reading = true;
        let (against, files) = (compared.against.clone(), files.clone());
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn({
            let against = against.clone();
            move || {
                let of = |rev: Rev| commits::graph(&repo, &rev, &files).map(Arc::new);
                let graphs = match &against {
                    Against::Since(c) => of(Rev::Commit(c.id.clone())).map(|before| (before, None)),
                    Against::Only(c) => of(Rev::Before(c.id.clone()))
                        .and_then(|before| Ok((before, Some(of(Rev::Commit(c.id.clone()))?)))),
                };
                let _ = tx.send_blocking(graphs);
            }
        });
        Task::perform(async move { rx.recv().await.unwrap_or_else(|_| Err("reading it stopped".into())) }, move |r| {
            Message::Map(MapMsg::Compared(id, against.clone(), r))
        })
    }

    /// The maps of the commit that map `id` is compared with were made.
    pub(super) fn map_compared(
        &mut self,
        id: DocId,
        against: &Against,
        graphs: Result<(Arc<Graph>, Option<Arc<Graph>>), String>,
    ) {
        let Some(map) = self.map_mut(id) else { return };
        // Another was chosen meanwhile.
        let Some(compared) = map.compared.as_mut().filter(|c| c.against == *against) else { return };
        match graphs {
            Ok((before, after)) => {
                compared.before = Some(before);
                compared.after = after;
                map.look(true);
            }
            Err(why) => {
                map.compared = None;
                map.look(false);
                self.error = Some(format!("Could not read the commit {}: {why}", against.commit().short));
            }
        }
    }

    /// The button that says what the map is compared with, and its menu.
    pub(super) fn view_compare<'a>(&'a self, id: DocId, map: &'a MapDoc) -> Option<Element<'a, Message>> {
        map.repo.as_ref()?;
        let label = match map.compared.as_ref().map(|c| &c.against) {
            None => "Compare".to_owned(),
            Some(Against::Since(c)) => format!("Since {}", c.short),
            Some(Against::Only(c)) => format!("Commit {}", c.short),
        };
        let open = map.commits.is_some();
        let choose = button(text(label).size(TEXT_SM).wrapping(text::Wrapping::None))
            .padding([3, 9])
            .style(theme::segment(map.compared.is_some()))
            .on_press(Message::Map(MapMsg::Commits(id, !open)));
        let choose = tip(choose, "Compare with a commit", tooltip::Position::Bottom);
        let menu = map.commits.as_ref().map(|commits| view_commits(id, commits));
        let choose = context_menu(choose, menu, Message::Map(MapMsg::Commits(id, false)));
        let back = map.compared.is_some().then(|| {
            ui::icon_button(Icon::Close, Message::Map(MapMsg::Compare(id, None)), "Back to what is there now")
        });
        Some(row![choose, back].spacing(2).align_y(Alignment::Center).into())
    }
}

/// The commits to compare with: a click shows what changed since one, and
/// the button beside it what that one changed.
fn view_commits<'a>(id: DocId, commits: &'a Commits) -> Element<'a, Message> {
    let body: Element<'a, Message> = match &commits.read {
        None => container(muted_text("Reading…")).padding(8).into(),
        Some(Err(why)) => container(muted_text(why.as_str())).padding(8).into(),
        Some(Ok(commits)) if commits.is_empty() => container(muted_text("No commits yet")).padding(8).into(),
        Some(Ok(commits)) => {
            let now = chrono::Utc::now().timestamp();
            let one = |commit: &'a Commit| {
                let about = format!("{} · {} · {}", commit.short, shorten(&commit.author, 24), ago(commit.time, now));
                let label = column![
                    text(commit.subject.as_str()).size(13).wrapping(text::Wrapping::None),
                    muted_text(about).size(11).wrapping(text::Wrapping::None),
                ];
                let since = button(container(label).width(Length::Fill).clip(true))
                    .padding([4, 8])
                    .style(theme::row_button)
                    .on_press(Message::Map(MapMsg::Compare(id, Some(Against::Since(commit.clone())))));
                let only = ui::small("Only this", theme::button_ghost)
                    .on_press(Message::Map(MapMsg::Compare(id, Some(Against::Only(commit.clone())))));
                let only = tip(only, "What this commit changed", tooltip::Position::Left);
                row![since, only].spacing(4).align_y(Alignment::Center).into()
            };
            let list = Column::with_children(commits.iter().map(one));
            container(ui::scroll(list)).max_height(MENU_HEIGHT).into()
        }
    };
    let top = container(muted_text("Changes since")).padding([4, 8]);
    container(column![top, body]).padding(4).width(MENU_WIDTH).style(theme::menu).into()
}
