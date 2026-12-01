//! The Branches dialog: the branches of the session's repository, its own
//! and its remotes', each with where it is checked out (and its uncommitted
//! changes there) and whether its commits are in the main branches yet.
//! Branches can be marked as main (what the others are measured against)
//! or as never to delete, and picked to delete, which asks first.
//!
//! Deleting goes on in the background (see [`App::branch_deletes`]): the
//! list marks those branches until git is done, also when the dialog is
//! closed and opened again.

use std::collections::BTreeSet;
use std::path::PathBuf;

use iced::widget::{Column, button, column, container, row, text, tooltip};
use iced::{Alignment, Element, Length, Task};
use termroost_core::TabId;
use termroost_core::git::{self, Branch, BranchInfo, BranchList, BranchMarks, Repo};

use crate::app::{App, DIALOG_FIRST_INPUT, Dialog, Message};
use crate::dialogs::{DialogParts, para};
use crate::git_panel::{ago, shorten};
use crate::sidebar::{muted_text, short_dir};
use crate::theme::{self, TEXT_SM, Tone};
use crate::ui;

/// The width of the Select all / Select none button.
const SELECT_ALL_WIDTH: f32 = 92.0;

/// State of the Branches dialog.
#[derive(Clone, Debug)]
pub struct BranchesForm {
    pub tab: TabId,
    pub repo: Repo,
    /// The marks on the branches, read when the dialog opens. When they
    /// can't be read, nothing can be marked or deleted: a branch never to
    /// delete would not be known.
    pub marks: Result<BranchMarks, String>,
    /// Read in the background; `None` until then. While it is read again,
    /// the old list stays.
    pub list: Option<Result<BranchList, String>>,
    /// The read of the list to take in (see [`App::branch_reads`]); older
    /// ones are dropped.
    pub reads: u64,
    /// Branches picked to delete.
    pub picked: BTreeSet<Branch>,
    /// Only branches whose name has this in it are shown.
    pub filter: String,
    /// Asking whether to delete the picked branches.
    pub confirming: bool,
    /// Delete picked branches with commits in no main branch too.
    pub force: bool,
    /// What went wrong listing or deleting branches.
    pub error: Option<String>,
    /// Why the marks could not be saved.
    pub mark_error: Option<String>,
}

/// Branches git is deleting in the background.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchDelete {
    /// The repository's shared git directory.
    pub common_dir: PathBuf,
    pub branches: Vec<Branch>,
}

#[derive(Clone, Debug)]
pub enum BranchesMsg {
    /// Open the dialog for the visible session's repository.
    Open,
    Loaded {
        tab: TabId,
        read: u64,
        result: Result<BranchList, String>,
    },
    Filter(String),
    Pick(Branch, bool),
    /// Pick every branch shown whose commits are all in main branches.
    PickMerged,
    /// Pick every branch shown that can be picked, or (`false`) none of them.
    PickAll(bool),
    /// Make branches of this name main ones, or not.
    Main(String, bool),
    /// Never delete branches of this name, or let them be.
    Keep(String, bool),
    /// Ask whether to delete the picked branches.
    Delete,
    Force(bool),
    Confirm,
    Deleted(BranchDelete, Result<(), String>),
}

impl BranchesForm {
    fn list(&self) -> Option<&BranchList> {
        self.list.as_ref().and_then(|l| l.as_ref().ok())
    }

    /// The main branches: those marked, else the default the list was
    /// measured against.
    fn mains(&self) -> &[String] {
        match &self.marks {
            Ok(BranchMarks { main: Some(mains), .. }) => mains,
            _ => self.list().map_or(&[], |l| l.mains.as_slice()),
        }
    }

    fn is_main(&self, name: &str) -> bool {
        self.mains().iter().any(|m| m == name)
    }

    /// Whether branches of this name are never deleted: main, or kept.
    fn is_kept(&self, name: &str) -> bool {
        self.is_main(name) || self.marks.as_ref().is_ok_and(|m| m.keep.iter().any(|k| k == name))
    }

    /// Whether `b` can be picked to delete (unless git is deleting it now).
    fn can_pick(&self, b: &BranchInfo) -> bool {
        // git won't delete a branch a working tree has checked out.
        self.marks.is_ok() && !self.is_kept(&b.branch.name) && b.worktree.is_none()
    }

    fn shown(&self, b: &BranchInfo) -> bool {
        let filter = self.filter.trim().to_lowercase();
        filter.is_empty() || b.branch.to_string().to_lowercase().contains(&filter)
    }

    /// The branches shown that can be picked now: neither main, kept nor
    /// checked out, and not being deleted (`deletes`).
    fn pickable_shown(&self, deletes: &[BranchDelete]) -> Vec<&BranchInfo> {
        let deleting = |b: &BranchInfo| {
            deletes
                .iter()
                .any(|d| git::same_path(&d.common_dir, &self.repo.common_dir) && d.branches.contains(&b.branch))
        };
        self.list()
            .map(|l| l.branches.iter().filter(|b| self.shown(b) && self.can_pick(b) && !deleting(b)).collect())
            .unwrap_or_default()
    }

    /// Whether every branch shown that can be picked is (and there is one).
    fn all_picked(&self, deletes: &[BranchDelete]) -> bool {
        let pickable = self.pickable_shown(deletes);
        !pickable.is_empty() && pickable.iter().all(|b| self.picked.contains(&b.branch))
    }

    /// The picked branches, as the list has them.
    fn picked(&self) -> Vec<&BranchInfo> {
        self.list().map(|l| l.branches.iter().filter(|b| self.picked.contains(&b.branch)).collect()).unwrap_or_default()
    }

    /// Whether the list was measured against the main branches as they are
    /// marked now. Until it is read again after a change, what it says is
    /// merged can't be relied on.
    fn current(&self) -> bool {
        self.list().is_some_and(|l| l.mains == self.mains())
    }

    /// Whether a picked branch may hold commits that are in no main branch:
    /// it has some, or there is no main branch to tell.
    fn risky(&self) -> bool {
        let picked = self.picked();
        match self.list() {
            Some(list) if measured(list) => picked.iter().any(|b| b.unmerged > 0),
            _ => !picked.is_empty(),
        }
    }

    /// Whether deleting the picked branches may go ahead.
    fn can_confirm(&self) -> bool {
        self.current() && !self.picked.is_empty() && (self.force || !self.risky())
    }
}

/// Whether `list` could tell what is merged: it has a main branch.
fn measured(list: &BranchList) -> bool {
    list.branches.iter().any(|b| list.mains.contains(&b.branch.name))
}

fn msg(m: BranchesMsg) -> Message {
    Message::Branches(m)
}

/// "1 branch", "3 branches".
fn branches_count(n: usize) -> String {
    if n == 1 { "1 branch".to_owned() } else { format!("{n} branches") }
}

/// "1 commit not in master", "3 commits not in master or testing", or with
/// more main branches "2 commits in no main branch".
pub(crate) fn unmerged_label(n: usize, mains: &[String]) -> String {
    let commits = if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") };
    match mains {
        [one] => format!("{commits} not in {one}"),
        [one, two] => format!("{commits} not in {one} or {two}"),
        _ => format!("{commits} in no main branch"),
    }
}

/// Where a branch's commits stand: the main branches that have them all,
/// or how many are in none.
fn merge_badges<'a>(b: &BranchInfo, mains: &[String]) -> Vec<Element<'a, Message>> {
    if b.unmerged > 0 {
        return vec![ui::badge(unmerged_label(b.unmerged, mains), Tone::Warning)];
    }
    if b.merged_into.is_empty() {
        // Its commits are spread over several main branches.
        return vec![ui::badge("merged", Tone::Success)];
    }
    b.merged_into.iter().map(|m| ui::badge(format!("in {m}"), Tone::Success)).collect()
}

/// The Main and Keep switches of a branch name.
fn mark_toggles<'a>(name: &str, main: bool, kept: bool, enabled: bool) -> Element<'a, Message> {
    let toggle = |label: &'a str, on: bool, press: Option<Message>, tip: &'a str| {
        let b = button(text(label).size(TEXT_SM).wrapping(text::Wrapping::None))
            .padding([3, 10])
            .style(theme::segment(on))
            .on_press_maybe(press);
        ui::tip(b, tip, tooltip::Position::Top)
    };
    let main_toggle = toggle(
        "Main",
        main,
        enabled.then(|| msg(BranchesMsg::Main(name.to_owned(), !main))),
        "Show whether the other branches are merged into it",
    );
    // A main branch is kept anyway.
    let keep_toggle = toggle(
        "Keep",
        kept,
        (enabled && !main).then(|| msg(BranchesMsg::Keep(name.to_owned(), !kept))),
        "Never delete",
    );
    container(row![main_toggle, keep_toggle].spacing(2)).padding(2).style(theme::segment_tray).into()
}

/// A list in a frame, a hairline between each item and the next.
fn framed<'a>(items: impl Iterator<Item = Element<'a, Message>>) -> Element<'a, Message> {
    let mut list = column![];
    for (i, item) in items.enumerate() {
        if i > 0 {
            list = list.push(ui::divider());
        }
        list = list.push(item);
    }
    container(list).width(Length::Fill).style(theme::list_box).into()
}

impl App {
    pub(crate) fn update_branches(&mut self, m: BranchesMsg) -> Task<Message> {
        match m {
            BranchesMsg::Open => return self.open_branches(),
            BranchesMsg::Loaded { tab, read, result } => {
                if let Err(e) = &result {
                    tracing::warn!(error = %e, "listing the branches failed");
                }
                let Some(f) = self.branches_form().filter(|f| f.tab == tab && f.reads == read) else {
                    return Task::none();
                };
                f.list = Some(result);
                // Picked branches that are gone, or may no longer be deleted.
                let pickable: BTreeSet<Branch> = f
                    .list()
                    .map(|l| l.branches.iter().filter(|b| f.can_pick(b)).map(|b| b.branch.clone()).collect())
                    .unwrap_or_default();
                f.picked.retain(|b| pickable.contains(b));
                if f.picked.is_empty() {
                    f.confirming = false;
                }
            }
            BranchesMsg::Filter(v) => {
                if let Some(f) = self.branches_form() {
                    f.filter = v;
                }
            }
            BranchesMsg::Pick(branch, on) => {
                let deleting = self.branch_deleting_in(self.branches_repo(), &branch);
                if let Some(f) = self.branches_form() {
                    let can = f
                        .list()
                        .and_then(|l| l.branches.iter().find(|b| b.branch == branch))
                        .is_some_and(|b| f.can_pick(b));
                    if on && can && !deleting {
                        f.picked.insert(branch);
                    } else {
                        f.picked.remove(&branch);
                    }
                }
            }
            BranchesMsg::PickMerged => {
                let deletes = self.branch_deletes.clone();
                if let Some(f) = self.branches_form().filter(|f| f.current() && f.list().is_some_and(measured)) {
                    let merged: Vec<Branch> = f
                        .pickable_shown(&deletes)
                        .into_iter()
                        .filter(|b| b.unmerged == 0)
                        .map(|b| b.branch.clone())
                        .collect();
                    f.picked.extend(merged);
                }
            }
            BranchesMsg::PickAll(on) => {
                let deletes = self.branch_deletes.clone();
                if let Some(f) = self.branches_form() {
                    let shown: Vec<Branch> = f.pickable_shown(&deletes).into_iter().map(|b| b.branch.clone()).collect();
                    if on {
                        f.picked.extend(shown);
                    } else {
                        f.picked.retain(|b| !shown.contains(b));
                    }
                }
            }
            BranchesMsg::Main(name, on) => return self.mark_branch(name, on, true),
            BranchesMsg::Keep(name, on) => return self.mark_branch(name, on, false),
            BranchesMsg::Delete => {
                if let Some(f) = self.branches_form()
                    && f.marks.is_ok()
                    && f.current()
                    && !f.picked.is_empty()
                {
                    f.confirming = true;
                    f.force = false;
                    f.error = None;
                }
            }
            BranchesMsg::Force(on) => {
                if let Some(f) = self.branches_form() {
                    f.force = on;
                }
            }
            BranchesMsg::Confirm => return self.delete_branches(),
            BranchesMsg::Deleted(done, result) => return self.branches_deleted(done, result),
        }
        Task::none()
    }

    pub(crate) fn branches_form(&mut self) -> Option<&mut BranchesForm> {
        match &mut self.dialog {
            Some(Dialog::Branches(f)) => Some(f),
            _ => None,
        }
    }

    /// The shared git directory of the repository the Branches dialog shows.
    fn branches_repo(&self) -> Option<&std::path::Path> {
        match &self.dialog {
            Some(Dialog::Branches(f)) => Some(&f.repo.common_dir),
            _ => None,
        }
    }

    /// The branches git is deleting now (`origin/feature`), for the quit dialog.
    pub(crate) fn deleting_branches(&self) -> Vec<String> {
        self.branch_deletes.iter().flat_map(|d| d.branches.iter().map(Branch::to_string)).collect()
    }

    /// Whether git is deleting `branch` of the repository at `common_dir`.
    fn branch_deleting_in(&self, common_dir: Option<&std::path::Path>, branch: &Branch) -> bool {
        common_dir.is_some_and(|dir| {
            self.branch_deletes.iter().any(|d| git::same_path(&d.common_dir, dir) && d.branches.contains(branch))
        })
    }

    fn open_branches(&mut self) -> Task<Message> {
        let Some(tab) = self.core.state().active_tab().map(|t| t.id) else { return Task::none() };
        let Some(repo) = self.active_repo().cloned() else { return Task::none() };
        let marks = repo.branch_marks();
        if let Err(e) = &marks {
            tracing::warn!(error = %e, "reading the branch marks failed");
        }
        self.dialog = Some(Dialog::Branches(Box::new(BranchesForm {
            tab,
            repo,
            marks,
            list: None,
            reads: 0,
            picked: BTreeSet::new(),
            filter: String::new(),
            confirming: false,
            force: false,
            error: None,
            mark_error: None,
        })));
        Task::batch([self.read_branches(), iced::widget::operation::focus(DIALOG_FIRST_INPUT)])
    }

    /// Reads the branches again on a thread; the list on screen stays until then.
    fn read_branches(&mut self) -> Task<Message> {
        if self.branches_form().is_none() {
            return Task::none();
        }
        // Counted across dialogs, so a read still running for one closed
        // since can't pass for the new one's.
        self.branch_reads += 1;
        let read = self.branch_reads;
        let Some(f) = self.branches_form() else { return Task::none() };
        f.reads = read;
        let (tab, repo) = (f.tab, f.repo.clone());
        let mains = match &f.marks {
            Ok(BranchMarks { main: Some(mains), .. }) => Some(mains.clone()),
            _ => None,
        };
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(repo.branch_list(mains.as_deref()));
        });
        Task::perform(async move { rx.recv().await.unwrap_or_else(|e| Err(e.to_string())) }, move |result| {
            msg(BranchesMsg::Loaded { tab, read, result })
        })
    }

    /// Marks branches named `name` as main ones (`main`) or as never to
    /// delete, or takes the mark off; saved right away. Main branches
    /// measure the others, so the list is read again.
    fn mark_branch(&mut self, name: String, on: bool, main: bool) -> Task<Message> {
        let Some(f) = self.branches_form() else { return Task::none() };
        let Ok(marks) = &f.marks else { return Task::none() };
        let mut marks = marks.clone();
        let list = if main { marks.main.get_or_insert_with(|| f.mains().to_vec()) } else { &mut marks.keep };
        list.retain(|n| *n != name);
        if on {
            list.push(name.clone());
        }
        if let Err(e) = f.repo.set_branch_marks(&marks) {
            tracing::warn!(error = %e, "saving the branch marks failed");
            f.mark_error = Some(e);
            return Task::none();
        }
        tracing::info!(branch = %name, on, main, "branch marked");
        f.marks = Ok(marks);
        f.mark_error = None;
        if on {
            f.picked.retain(|b| b.name != name);
        }
        if main { self.read_branches() } else { Task::none() }
    }

    /// Deletes the picked branches on a thread, and goes back to the list,
    /// which marks them until git is done.
    fn delete_branches(&mut self) -> Task<Message> {
        let Some(f) = self.branches_form().filter(|f| f.confirming && f.can_confirm()) else { return Task::none() };
        // Each with the commit it was listed at: git deletes it only there.
        let targets: Vec<(Branch, String)> =
            f.picked().iter().filter(|b| f.can_pick(b)).map(|b| (b.branch.clone(), b.commit.clone())).collect();
        f.picked.clear();
        f.confirming = false;
        f.error = None;
        if targets.is_empty() {
            return Task::none();
        }
        let repo = f.repo.clone();
        let branches: Vec<Branch> = targets.iter().map(|(b, _)| b.clone()).collect();
        let names: Vec<String> = branches.iter().map(Branch::to_string).collect();
        tracing::info!(repo = %repo.worktree.display(), branches = ?names, "deleting branches");
        let done = BranchDelete { common_dir: repo.common_dir.clone(), branches };
        self.branch_deletes.push(done.clone());
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(repo.delete_branches(&targets));
        });
        Task::perform(async move { rx.recv().await.unwrap_or_else(|e| Err(e.to_string())) }, move |result| {
            msg(BranchesMsg::Deleted(done.clone(), result))
        })
    }

    /// git is done deleting branches: the dialog lists what is left and says
    /// what went wrong, or a banner does when the dialog is closed.
    fn branches_deleted(&mut self, done: BranchDelete, result: Result<(), String>) -> Task<Message> {
        if let Some(i) = self.branch_deletes.iter().position(|d| *d == done) {
            self.branch_deletes.remove(i);
        }
        match &result {
            Ok(()) => tracing::info!(count = done.branches.len(), "branches deleted"),
            Err(e) => tracing::warn!(error = %e, "deleting branches failed"),
        }
        let open = self.branches_form().filter(|f| git::same_path(&f.repo.common_dir, &done.common_dir));
        match open {
            Some(f) => {
                if let Err(e) = result {
                    f.error = Some(e);
                }
                self.read_branches()
            }
            None => {
                if let Err(e) = result {
                    self.error = Some(format!("Not every branch was deleted: {e}"));
                }
                Task::none()
            }
        }
    }

    /// One branch: its name and how it stands, its newest commit, where it
    /// is checked out, and its marks.
    fn branch_row<'a>(
        &'a self,
        f: &'a BranchesForm,
        list: &'a BranchList,
        b: &'a BranchInfo,
        now: i64,
    ) -> Element<'a, Message> {
        let name = &b.branch.name;
        let deleting = self.branch_deleting_in(Some(&f.repo.common_dir), &b.branch);
        let main = f.is_main(name);
        let pick = (f.can_pick(b) && !deleting).then(|| {
            let branch = b.branch.clone();
            move |on| msg(BranchesMsg::Pick(branch.clone(), on))
        });
        let check = ui::check(f.picked.contains(&b.branch)).on_toggle_maybe(pick);

        let mut title: Vec<Element<'_, Message>> = vec![text(b.branch.to_string()).size(13).into()];
        if main {
            title.push(ui::badge("main", Tone::Accent));
        }
        if let Some(n) = b.changes.filter(|n| *n > 0) {
            title.push(ui::badge(format!("{n} uncommitted"), Tone::Warning));
        }
        if !main && measured(list) {
            title.extend(merge_badges(b, &list.mains));
        }
        let title = row(title).spacing(6).align_y(Alignment::Center).wrap().vertical_spacing(4);
        let commit = format!("{} · {}", ago(b.time, now), shorten(&b.subject, 64));
        let mut about =
            column![title, muted_text(commit).size(12).wrapping(text::Wrapping::None)].spacing(3).width(Length::Fill);
        if let Some(dir) = &b.worktree {
            let place = if git::same_path(dir, &f.repo.worktree) {
                "Checked out in this session".to_owned()
            } else {
                format!("Checked out in {}", short_dir(dir, 52))
            };
            about = about.push(muted_text(place).size(12).wrapping(text::Wrapping::None));
        }
        let side: Element<'_, Message> = if deleting {
            muted_text("Deleting…").size(12).into()
        } else {
            mark_toggles(name, main, f.is_kept(name), f.marks.is_ok())
        };
        row![check, about, side].spacing(10).align_y(Alignment::Center).padding([8, 12]).into()
    }

    /// The branches shown, local ones then each remote's.
    fn branch_lists<'a>(&'a self, f: &'a BranchesForm, list: &'a BranchList) -> Element<'a, Message> {
        let now = chrono::Utc::now().timestamp();
        let shown: Vec<&BranchInfo> = list.branches.iter().filter(|b| f.shown(b)).collect();
        if shown.is_empty() {
            let empty = if list.branches.is_empty() { "No branches yet." } else { "No branch matches." };
            return muted_text(empty).size(12).into();
        }
        // Main branches first, then the newest.
        let mut groups: Vec<(Option<&str>, Vec<&BranchInfo>)> = Vec::new();
        for b in shown {
            let remote = b.branch.remote.as_deref();
            match groups.iter_mut().find(|(r, _)| *r == remote) {
                Some((_, items)) => items.push(b),
                None => groups.push((remote, vec![b])),
            }
        }
        let mut sections = Column::new().spacing(6);
        for (remote, mut items) in groups {
            items.sort_by_key(|b| !f.is_main(&b.branch.name));
            let heading = remote.map_or_else(|| "Local".to_owned(), |r| format!("On {r}"));
            sections = sections
                .push(container(text(heading).size(TEXT_SM).font(theme::SEMIBOLD).style(ui::muted)).padding([4, 2]))
                .push(framed(items.into_iter().map(|b| self.branch_row(f, list, b, now))));
        }
        container(
            ui::scroll(container(sections).padding(iced::Padding { right: 10.0, ..iced::Padding::ZERO }))
                .height(Length::Shrink),
        )
        .max_height(380)
        .into()
    }

    pub(crate) fn view_branches<'a>(&'a self, f: &'a BranchesForm) -> DialogParts<'a> {
        if f.confirming {
            return self.view_delete_branches(f);
        }
        let mains = f.mains();
        let mut about = match mains {
            [] => "No main branch. Mark one Main to see which branches are merged.".to_owned(),
            [one] => format!("Main branch: {one}"),
            many => format!("Main branches: {}", many.join(", ")),
        };
        // Deleting waits for the list measured against these.
        let current = f.current();
        if f.list().is_some() && !current {
            about.push_str(" · checking…");
        }
        let mut col = column![muted_text(about).size(12)].spacing(12);
        if let Err(e) = &f.marks {
            col = col
                .push(ui::note_text(Tone::Danger, format!("{e}\nNothing can be marked or deleted until it is fixed.")));
        }
        let merged = f.list().filter(|l| measured(l)).is_some();
        let all = f.all_picked(&self.branch_deletes);
        let any = !f.pickable_shown(&self.branch_deletes).is_empty();
        col = col.push(
            row![
                ui::input("Filter", &f.filter).id(DIALOG_FIRST_INPUT).on_input(|v| msg(BranchesMsg::Filter(v))),
                ui::small("Select merged", theme::button_secondary)
                    .on_press_maybe((merged && current && f.marks.is_ok()).then_some(msg(BranchesMsg::PickMerged))),
                // As wide either way, so the filter doesn't jump.
                button(
                    text(if all { "Select none" } else { "Select all" })
                        .size(TEXT_SM)
                        .wrapping(text::Wrapping::None)
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                )
                .padding([4, 10])
                .width(SELECT_ALL_WIDTH)
                .style(theme::button_secondary)
                .on_press_maybe(any.then_some(msg(BranchesMsg::PickAll(!all)))),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        col = col.push(match &f.list {
            None => muted_text("Looking up branches…").size(12).into(),
            Some(Err(e)) => ui::note_text(Tone::Danger, e),
            Some(Ok(list)) => self.branch_lists(f, list),
        });
        for e in [&f.mark_error, &f.error].into_iter().flatten() {
            col = col.push(ui::note_text(Tone::Danger, e));
        }
        let n = f.picked.len();
        let delete = if n == 0 { "Delete".to_owned() } else { format!("Delete {}", branches_count(n)) };
        let can_delete = n > 0 && current && f.marks.is_ok();
        DialogParts::new("Branches", col)
            .button(ui::secondary("Close").on_press(Message::DialogCancel))
            .button(ui::danger(delete).on_press_maybe(can_delete.then_some(msg(BranchesMsg::Delete))))
    }

    /// Asks before deleting the picked branches, warning about commits in
    /// no main branch.
    fn view_delete_branches<'a>(&'a self, f: &'a BranchesForm) -> DialogParts<'a> {
        let picked = f.picked();
        let measured = f.list().is_some_and(measured);
        let mains = f.list().map_or(&[][..], |l| l.mains.as_slice());
        let rows = picked.iter().map(|b| {
            let mut line = row![text(b.branch.to_string()).size(13)].spacing(6).align_y(Alignment::Center);
            if measured && b.unmerged > 0 {
                for badge in merge_badges(b, mains) {
                    line = line.push(badge);
                }
            }
            container(line).padding([8, 12]).into()
        });
        let mut col = column![container(ui::scroll(framed(rows)).height(Length::Shrink)).max_height(260)].spacing(12);
        if picked.iter().any(|b| b.branch.remote.is_some()) {
            col = col.push(para("Remote branches are deleted on their remote."));
        }
        let unmerged: Vec<&&BranchInfo> = picked.iter().filter(|b| b.unmerged > 0).collect();
        let warning = match (measured, picked.as_slice(), unmerged.as_slice()) {
            // Nothing to measure them against: they may hold work found nowhere else.
            (false, [one], _) => Some(format!("There is no main branch to tell whether {} is merged.", one.branch)),
            (false, _, _) => Some("There is no main branch to tell whether these are merged.".to_owned()),
            (true, _, []) => None,
            (true, _, [one]) => Some(format!("{} has commits in no main branch.", one.branch)),
            (true, _, many) => Some(format!("{} of them have commits in no main branch.", many.len())),
        };
        if let Some(what) = warning {
            col = col.push(ui::note(
                Tone::Warning,
                column![
                    text(what).size(13),
                    ui::check(f.force).label("Delete anyway").on_toggle(|on| msg(BranchesMsg::Force(on))),
                ]
                .spacing(8),
            ));
        }
        if let Some(e) = &f.error {
            col = col.push(ui::note_text(Tone::Danger, e));
        }
        let title = format!("Delete {}?", branches_count(picked.len()));
        DialogParts::new(title, col)
            .button(ui::secondary("Back").on_press(Message::DialogCancel))
            .button(ui::danger("Delete").on_press_maybe(f.can_confirm().then_some(msg(BranchesMsg::Confirm))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, unmerged: usize, merged_into: &[&str]) -> BranchInfo {
        BranchInfo {
            branch: Branch { remote: None, name: name.into() },
            commit: String::new(),
            time: 0,
            subject: String::new(),
            worktree: None,
            changes: None,
            merged_into: merged_into.iter().map(|m| (*m).to_owned()).collect(),
            unmerged,
        }
    }

    fn form(marks: BranchMarks, list: Vec<BranchInfo>, mains: &[&str]) -> BranchesForm {
        BranchesForm {
            tab: TabId(1),
            repo: Repo { worktree: "/w".into(), git_dir: "/w/.git".into(), common_dir: "/w/.git".into() },
            marks: Ok(marks),
            list: Some(Ok(BranchList { branches: list, mains: mains.iter().map(|m| (*m).to_owned()).collect() })),
            reads: 1,
            picked: BTreeSet::new(),
            filter: String::new(),
            confirming: false,
            force: false,
            error: None,
            mark_error: None,
        }
    }

    fn pick(f: &mut BranchesForm, name: &str) {
        f.picked.insert(Branch { remote: None, name: name.into() });
    }

    #[test]
    fn main_and_kept_branches_cannot_be_picked() {
        let marks = BranchMarks { main: None, keep: vec!["old".into()] };
        let mut f = form(
            marks,
            vec![info("master", 0, &["master"]), info("old", 2, &[]), info("done", 0, &["master"])],
            &["master"],
        );
        let can: Vec<&str> =
            f.list().unwrap().branches.iter().filter(|b| f.can_pick(b)).map(|b| b.branch.name.as_str()).collect();
        assert_eq!(can, ["done"], "the default main and the kept branch stay");

        // Marked mains replace the default.
        f.marks = Ok(BranchMarks { main: Some(vec!["testing".into()]), keep: Vec::new() });
        assert!(!f.is_main("master"));
        assert!(f.is_kept("testing") && !f.is_kept("old"));

        // Unreadable marks: nothing can be picked.
        f.marks = Err("broken".into());
        assert!(f.list().unwrap().branches.iter().all(|b| !f.can_pick(b)));
    }

    #[test]
    fn unmerged_branches_need_a_second_yes() {
        let mut f = form(
            BranchMarks::default(),
            vec![info("master", 0, &[]), info("wip", 3, &[]), info("done", 0, &["master"])],
            &["master"],
        );
        assert!(!f.can_confirm(), "nothing picked");
        pick(&mut f, "done");
        assert!(f.can_confirm());
        pick(&mut f, "wip");
        assert!(!f.can_confirm());
        f.force = true;
        assert!(f.can_confirm());
    }

    #[test]
    fn without_a_main_branch_every_delete_needs_a_second_yes() {
        // A main branch that no branch has: nothing was measured.
        let mut f = form(BranchMarks::default(), vec![info("spike", 0, &[])], &["develop"]);
        pick(&mut f, "spike");
        assert!(!f.can_confirm());
        f.force = true;
        assert!(f.can_confirm());
    }

    #[test]
    fn a_list_measured_against_other_mains_is_not_trusted() {
        // Measured with testing as a main; testing was unmarked since.
        let marks = BranchMarks { main: Some(vec!["master".into()]), keep: Vec::new() };
        let mut f = form(marks, vec![info("master", 0, &[]), info("x", 0, &["testing"])], &["master", "testing"]);
        pick(&mut f, "x");
        assert!(!f.current());
        assert!(!f.can_confirm());
        f.force = true;
        assert!(!f.can_confirm(), "not even with Delete anyway");
        f.list = Some(Ok(BranchList {
            branches: vec![info("master", 0, &[]), info("x", 1, &[])],
            mains: f.mains().to_vec(),
        }));
        assert!(f.current() && f.can_confirm());
    }

    #[test]
    fn select_all_skips_what_cannot_be_deleted() {
        let marks = BranchMarks { main: None, keep: vec!["old".into()] };
        let mut checked_out = info("wip", 1, &[]);
        checked_out.worktree = Some("/w-wip".into());
        let mut f = form(
            marks,
            vec![info("master", 0, &[]), info("old", 0, &[]), checked_out, info("a", 2, &[]), info("b", 0, &[])],
            &["master"],
        );
        let names = |f: &BranchesForm, deletes: &[BranchDelete]| -> Vec<String> {
            f.pickable_shown(deletes).iter().map(|b| b.branch.name.clone()).collect()
        };
        assert_eq!(names(&f, &[]), ["a", "b"], "not main, kept or checked out; merged or not");
        let deleting =
            BranchDelete { common_dir: "/w/.git".into(), branches: vec![Branch { remote: None, name: "b".into() }] };
        assert_eq!(names(&f, std::slice::from_ref(&deleting)), ["a"]);
        f.filter = "b".into();
        assert_eq!(names(&f, &[]), ["b"], "only those shown");

        f.filter.clear();
        assert!(!f.all_picked(&[]));
        pick(&mut f, "a");
        assert!(!f.all_picked(&[]));
        pick(&mut f, "b");
        assert!(f.all_picked(&[]));
        f.picked.clear();
        pick(&mut f, "a");
        assert!(f.all_picked(&[deleting]), "one being deleted needn't be picked");
    }

    #[test]
    fn filters_by_full_name() {
        let mut f = form(BranchMarks::default(), Vec::new(), &[]);
        let remote = BranchInfo {
            branch: Branch { remote: Some("origin".into()), name: "feature/x".into() },
            ..info("", 0, &[])
        };
        f.filter = "ORIGIN/feat".into();
        assert!(f.shown(&remote));
        f.filter = "local".into();
        assert!(!f.shown(&remote));
    }

    #[test]
    fn counts_branches() {
        assert_eq!(branches_count(1), "1 branch");
        assert_eq!(branches_count(3), "3 branches");
    }
}
