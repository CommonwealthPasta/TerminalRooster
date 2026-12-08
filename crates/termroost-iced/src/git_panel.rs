//! The Git tab of the side panel: the log of the visible session's
//! repository, between the Tasks and Files tabs. It follows new commits:
//! every git poll compares the repository's refs and config, and reads the
//! log again when they changed. The logs of the project's other sessions,
//! and of the session each other project shows, are read ahead and kept,
//! so switching shows the log at once, as it is now. Commits that are on no
//! remote are marked, and the branch's distance to its upstream is shown,
//! with Pull (rebasing by default) and Push. A commit clicked shows what it
//! changed in place of the terminals (see `git_view`); right-clicked, its
//! menu checks it out or reverts it (see `log_menus`). Under the branch is
//! where HEAD is: at its head, or (detached) how far from the head of the
//! branch it was checked out from, the commits after it dimmed. Stashes
//! are listed under the uncommitted changes, whose menu stashes them, and
//! each one's menu pops it.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;

use iced::widget::{button, column, container, mouse_area, pick_list, row, space, text};
use iced::{Alignment, Element, Length, Task};
use termroost_core::git::{Commit, Detached, Head, Repo, Stash, Tracking, Uncommitted};

use crate::app::{App, Message};
use crate::context_menu::context_menu;
use crate::git_view::GitViewMsg;
use crate::icons::Icon;
use crate::log_menus::{LogMenu, detached_status};
use crate::remotes::RemotesMsg;
use crate::side_panel::SideTab;
use crate::sidebar::{branch_label, display_dir, muted_text};
use crate::theme::{self, Tone};
use crate::ui::{self, icon_button};

/// How many commits the log shows.
const LOG_LIMIT: usize = 200;

/// How many of the commits after a detached HEAD the log shows over it.
const LATER_SHOWN: usize = 50;

/// What the Git tab does to its repository, one at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitOp {
    Pull,
    Push,
    /// Make the checked-out branch pull from and push to this remote.
    UseRemote(String),
    /// Check out a commit (by id), leaving HEAD detached at it. Commits on
    /// no branch at a detached HEAD are left behind only if `leave_behind`
    /// (once that is confirmed).
    CheckOutCommit {
        id: String,
        leave_behind: bool,
    },
    CheckOutBranch {
        branch: String,
        leave_behind: bool,
    },
    /// Commit the opposite of a commit (by id) on top of HEAD.
    Revert(String),
    /// Set the uncommitted changes aside in the stash.
    Stash,
    /// Bring the changes of a stash (by id) back, taking it out of the
    /// stash unless `keep`.
    Unstash {
        id: String,
        keep: bool,
    },
    /// Delete a stash (by id).
    DropStash(String),
}

/// What an operation did, in a sentence, and whether a note says so.
#[derive(Clone, Debug)]
pub struct Done {
    pub said: String,
    pub noted: bool,
}

/// What the Git tab does (see [`GitOp`]): running while `result` is `None`.
#[derive(Clone, Debug)]
pub struct GitRun {
    pub worktree: PathBuf,
    pub op: GitOp,
    /// What happened, in a sentence, or what git said went wrong.
    pub result: Option<Result<String, String>>,
}

/// The log of a working tree, as last read (see `App::git_logs`).
#[derive(Clone, Debug, Default)]
pub struct GitLog {
    /// The host the working tree is on (`None`: this computer). Logs are
    /// kept by folder, and the same path is another folder on another
    /// computer: one read there is not this one's.
    pub host: Option<String>,
    /// `None` until read.
    pub commits: Option<Result<Vec<Commit>, String>>,
    /// [`Repo::ref_stamp`] when `commits` were read.
    pub stamp: Option<u64>,
    /// How the commits stand against the remotes; `None` until read, or
    /// when git could not tell.
    pub tracking: Option<Tracking>,
    /// Where a detached HEAD stands; `None` on a branch, until read, or
    /// when git could not tell.
    pub detached: Option<Detached>,
    /// What is in the repository's stash, the newest first; empty until
    /// read, or when git could not tell.
    pub stashes: Vec<Stash>,
    /// Branches other working trees have (see [`Repo::branches_elsewhere`]):
    /// git checks none of them out here.
    pub elsewhere: HashSet<String>,
}

/// A log read in the background.
#[derive(Clone, Debug)]
pub struct LogRead {
    pub worktree: PathBuf,
    /// The host the working tree is on.
    pub host: Option<String>,
    pub all: bool,
    pub stamp: u64,
    /// `None` when the refs have not moved since the log kept was read.
    pub commits: Option<Result<Vec<Commit>, String>>,
    pub tracking: Option<Tracking>,
    pub detached: Option<Detached>,
    pub stashes: Vec<Stash>,
    /// Read every time: another working tree switching branches moves no
    /// ref of this one.
    pub elsewhere: HashSet<String>,
}

/// The commits after a detached HEAD listed over it, at most `LATER_SHOWN`
/// (none in the log of every branch, which has them already), and how many
/// more of which branch are not.
fn later_listed(detached: Option<&Detached>, all: bool) -> (&[Commit], Option<(usize, &str)>) {
    let Some(d) = detached.filter(|_| !all) else { return (&[], None) };
    let later = &d.later[..d.later.len().min(LATER_SHOWN)];
    let more = d.behind.saturating_sub(later.len());
    let branch = d.branch.as_deref().filter(|_| more > 0 && !later.is_empty());
    (later, branch.map(|b| (more, b)))
}

/// How much is not committed, under "Uncommitted changes": what waits to be
/// committed, as the sessions list counts it, then what the user ignored.
fn changes_line(n: Uncommitted) -> String {
    let waiting = match n.waiting() {
        0 => "Nothing to commit".to_owned(),
        1 => "1 change".to_owned(),
        n => format!("{n} changes"),
    };
    if n.ignored == 0 { waiting } else { format!("{waiting} · {} ignored", n.ignored) }
}

/// What a thread that ran git returned; one that panicked counts as failing.
fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, Result<T, String>>) -> Result<T, String> {
    thread.join().unwrap_or_else(|_| Err("reading from git failed".to_owned()))
}

/// `s` cut to `max` characters, ending in "…" when cut.
pub(crate) fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let kept: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// "5m ago", or the date for anything older than a week.
pub(crate) fn ago(time: i64, now: i64) -> String {
    let secs = (now - time).max(0);
    match secs {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{}m ago", secs / 60),
        3_600..86_400 => format!("{}h ago", secs / 3_600),
        86_400..604_800 => format!("{}d ago", secs / 86_400),
        _ => chrono::DateTime::from_timestamp(time, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
    }
}

impl App {
    /// The repository of the session on screen, when it is in one.
    pub(crate) fn active_repo(&self) -> Option<&Repo> {
        let tab = self.core.state().active_tab()?;
        Some(&self.git_of(tab)?.repo)
    }

    /// Whether the session on screen is in a repository, which the Git tab
    /// needs.
    pub(crate) fn in_repo(&self) -> bool {
        self.active_repo().is_some()
    }

    /// Whether the side panel shows the Git tab now. It needs a session in a
    /// repository; otherwise the panel shows the tasks.
    pub(crate) fn git_tab_shown(&self) -> bool {
        self.prefs.panel_open && self.shown_side_tab() == SideTab::Git
    }

    /// The log of the session on screen, as last read.
    pub(crate) fn git_log(&self) -> Option<&GitLog> {
        self.log_of(self.active_repo()?)
    }

    /// The log of `repo`, as last read.
    pub(crate) fn log_of(&self, repo: &Repo) -> Option<&GitLog> {
        self.git_logs.get(&repo.worktree).filter(|log| log.host.as_deref() == repo.machine.host())
    }

    /// Checks the log the Git tab shows: reads it when it was never read or
    /// its refs moved since. (The uncommitted changes over it are counted
    /// with those of the sessions list, see `standing`.)
    pub(crate) fn refresh_log(&mut self) -> Task<Message> {
        if !self.git_tab_shown() {
            return Task::none();
        }
        let Some(repo) = self.active_repo().cloned() else { return Task::none() };
        self.read_log(repo)
    }

    /// Reads ahead the logs of the other sessions followed (the selected
    /// project's, then the one each other project shows), one after
    /// another, so switching to one shows its log as it is now. A round
    /// checks each once, and starts at a git poll when the last one is done;
    /// only a log whose refs moved is read again.
    pub(crate) fn read_ahead(&mut self) -> Task<Message> {
        if self.reading_ahead.is_some() {
            return Task::none();
        }
        if self.ahead_queue.is_empty() {
            let mut seen = HashSet::new();
            let round: VecDeque<Repo> = self
                .followed_tabs()
                .filter_map(|t| self.git_of(t))
                .map(|g| g.repo.clone())
                .filter(|r| seen.insert(r.worktree.clone()))
                .collect();
            self.ahead_queue = round;
        }
        self.read_next_ahead()
    }

    /// Reads the next log of the round of [`App::read_ahead`].
    fn read_next_ahead(&mut self) -> Task<Message> {
        if !self.git_tab_shown() {
            self.ahead_queue.clear();
            return Task::none();
        }
        let active = self.active_repo().map(|r| r.worktree.clone());
        while let Some(repo) = self.ahead_queue.pop_front() {
            // The one on screen is checked every poll anyway.
            if active.as_ref() == Some(&repo.worktree) || self.log_reads.contains(&repo.worktree) {
                continue;
            }
            self.reading_ahead = Some(repo.worktree.clone());
            return self.read_log(repo);
        }
        Task::none()
    }

    /// Reads the log of `repo` on a thread, unless that is running already.
    fn read_log(&mut self, repo: Repo) -> Task<Message> {
        if !self.log_reads.insert(repo.worktree.clone()) {
            return Task::none();
        }
        let all = self.prefs.log_all_branches;
        let known = self.log_of(&repo).and_then(|l| l.stamp);
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            // The stamp first: a commit landing in between is caught next time.
            let stamp = repo.ref_stamp();
            let changed = known != Some(stamp);
            // The branch a detached HEAD left, which the tracking and where
            // HEAD is both need: found once (on a branch, from a file).
            let left = if changed { repo.detached_from() } else { None };
            let left = left.as_deref();
            // They run at once: starting git is most of what each costs.
            let (commits, tracking, detached, stashes) = std::thread::scope(|s| {
                let commits = changed.then(|| s.spawn(|| repo.log(all, LOG_LIMIT)));
                let tracking = changed.then(|| s.spawn(|| repo.tracking(all, LOG_LIMIT, left)));
                let detached = changed.then(|| s.spawn(|| repo.detached(left, LOG_LIMIT)));
                let stashes = changed.then(|| s.spawn(|| repo.stashes()));
                (commits.map(joined), tracking.map(joined), detached.map(joined), stashes.map(joined))
            });
            let tracking =
                tracking.and_then(|t| t.map_err(|e| tracing::warn!(error = %e, "reading the git remotes failed")).ok());
            let detached = detached
                .and_then(|d| d.map_err(|e| tracing::warn!(error = %e, "finding where HEAD is failed")).ok())
                .flatten();
            let stashes = stashes
                .and_then(|s| s.map_err(|e| tracing::warn!(error = %e, "reading the stash failed")).ok())
                .unwrap_or_default();
            let elsewhere = repo.branches_elsewhere();
            let host = repo.machine.host().map(str::to_owned);
            let worktree = repo.worktree;
            let read = LogRead { worktree, host, all, stamp, commits, tracking, detached, stashes, elsewhere };
            let _ = tx.send_blocking(read);
        });
        Task::perform(async move { rx.recv().await.ok() }, |read| match read {
            Some(read) => Message::LogRead(Box::new(read)),
            None => Message::Noop,
        })
    }

    /// Keeps a log read in the background, unless it was read with the other
    /// branch setting; then the one on screen is read again. A log read
    /// ahead goes on to the next.
    pub(crate) fn log_read(&mut self, read: LogRead) -> Task<Message> {
        self.log_reads.remove(&read.worktree);
        let ahead = self.reading_ahead.take_if(|w| *w == read.worktree).is_some();
        let next = if ahead { self.read_next_ahead() } else { Task::none() };
        if read.all != self.prefs.log_all_branches {
            return Task::batch([next, self.refresh_log()]);
        }
        let on_screen =
            self.active_repo().is_some_and(|r| r.worktree == read.worktree && r.machine.host() == read.host.as_deref());
        let log = self.git_logs.entry(read.worktree.clone()).or_default();
        // The same folder of another computer was kept there: not this one's.
        if log.host != read.host {
            *log = GitLog { host: read.host.clone(), ..GitLog::default() };
        }
        log.elsewhere = read.elsewhere;
        match read.commits {
            None => {}
            Some(Ok(commits)) => {
                log.commits = Some(Ok(commits));
                log.stamp = Some(read.stamp);
                log.tracking = read.tracking;
                log.detached = read.detached;
                log.stashes = read.stashes;
            }
            // Without a stamp, the next poll tries again.
            Some(Err(e)) => {
                tracing::warn!(repo = %read.worktree.display(), error = %e, "reading the git log failed");
                log.commits = Some(Err(e));
                log.stamp = None;
            }
        }
        // The log was dropped while its refs had not moved.
        if on_screen && log.commits.is_none() {
            return Task::batch([next, self.refresh_log()]);
        }
        next
    }

    /// Forgets the logs of working trees no session is in any more, and
    /// where the work there stood (see `standing`).
    pub(crate) fn forget_logs(&mut self) {
        let s = self.core.state();
        let kept: HashSet<PathBuf> =
            s.tabs.iter().filter_map(|t| self.git_of(t)).map(|g| g.repo.worktree.clone()).collect();
        self.git_logs.retain(|worktree, _| kept.contains(worktree));
        self.standings.keep(&kept);
    }

    /// The Git tab: the branch on screen and its latest commits.
    pub(crate) fn view_git_log(&self) -> Element<'_, Message> {
        let s = self.core.state();
        let head = s.active_tab().and_then(|t| self.git_of(t)).and_then(|g| g.head.as_ref());
        let folder = self.active_repo().and_then(|r| r.worktree.file_name()).map(|n| n.to_string_lossy().into_owned());
        let mut title = column![].spacing(4);
        if let Some(head) = head {
            title = title.push(branch_label(head, 13.0, 36)).push(self.head_position(head));
        }
        let mut options = row![].spacing(8).align_y(Alignment::Center);
        if let Some(folder) = folder {
            options = options.push(muted_text(format!("in {}", shorten(&folder, 24))).wrapping(text::Wrapping::None));
        }
        let title = title.push(
            options.push(space::horizontal()).push(
                ui::check(self.prefs.log_all_branches)
                    .label("All branches")
                    .on_toggle(Message::LogAllBranches)
                    .text_size(12),
            ),
        );

        let tracking = self.git_log().and_then(|l| l.tracking.as_ref());
        let mut title = title;
        if let Some(t) = tracking {
            title = title.push(self.remote_row(t, head));
        }
        if let Some(status) = tracking.and_then(|t| remote_status(t, head)) {
            title = title.push(muted_text(status).size(12));
        }
        if let Some(t) = tracking.filter(|t| t.remote.is_some()) {
            title = title.push(self.sync_buttons(t, head));
        }
        if let Some(note) = self.op_note() {
            title = title.push(note);
        }

        let changes = self.changes_item();
        let body: Element<'_, Message> = match self.git_log().and_then(|l| l.commits.as_ref()) {
            None => muted_text("Reading the log…").size(12).into(),
            Some(Err(e)) => ui::note_text(Tone::Danger, e),
            Some(Ok(commits)) if commits.is_empty() => {
                column![changes, container(muted_text("No commits yet.").size(12)).padding([0, 8])].spacing(8).into()
            }
            Some(Ok(commits)) => {
                let now = chrono::Utc::now().timestamp();
                let detached = self.git_log().and_then(|l| l.detached.as_ref());
                let stashes = self.git_log().map_or(&[][..], |l| &l.stashes[..]);
                let stashes = stashes.iter().map(|s| self.stash_item(s, now));
                // A detached HEAD's log: the newest commits after it, then how
                // many more there are, then HEAD's own history.
                let (later, more) = later_listed(detached, self.prefs.log_all_branches);
                let more = more.map(|(n, branch)| {
                    let commits = if n == 1 { "1 more commit".to_owned() } else { format!("{n} more commits") };
                    let line = muted_text(format!("{commits} of {}", shorten(branch, 24))).size(12);
                    container(line).padding([2, 8]).into()
                });
                let items = later
                    .iter()
                    .map(|c| self.commit_item(c, head, tracking, detached, now))
                    .chain(more)
                    .chain(commits.iter().map(|c| self.commit_item(c, head, tracking, detached, now)));
                let list = column(std::iter::once(changes).chain(stashes).chain(items))
                    .spacing(4)
                    .padding(iced::Padding { right: 10.0, ..iced::Padding::ZERO });
                ui::scroll(list).height(Length::Fill).into()
            }
        };
        column![title, body].spacing(10).into()
    }

    /// The operation on a repository that is running, if any.
    pub(crate) fn running_op(&self) -> Option<&GitOp> {
        self.git_run.as_ref().filter(|r| r.result.is_none()).map(|r| &r.op)
    }

    /// The first item of the log: what is not committed yet, and how much.
    /// Pressed, it shows the changes, to stage and commit them;
    /// right-clicked, its menu stashes them.
    fn changes_item(&self) -> Element<'_, Message> {
        let count = self.active_repo().and_then(|r| self.standings.of(r)).and_then(|s| s.uncommitted);
        let mut item = column![text("Uncommitted changes").size(13)].spacing(3);
        if let Some(n) = count {
            item = item.push(muted_text(changes_line(n)));
        }
        // Ignored changes are stashed with the rest.
        let menu = self.changes_menu(count.map(|n| n.changes));
        let item = button(item)
            .padding([6, 8])
            .width(Length::Fill)
            .style(theme::list_button(menu.is_some() || self.changes_shown()))
            .on_press(Message::GitView(GitViewMsg::OpenChanges));
        let item = mouse_area(item).on_right_press(Message::LogMenu(Some(LogMenu::Changes)));
        context_menu(item, menu, Message::LogMenu(None)).at_pointer().into()
    }

    /// Changes set aside in the stash: their message (or that they were
    /// stashed), where they are in the stash, the branch they were on and
    /// when. Pressed, it shows what they changed (but new files);
    /// right-clicked, its menu pops, applies or deletes it.
    fn stash_item<'a>(&'a self, s: &'a Stash, now: i64) -> Element<'a, Message> {
        let mut meta = row![
            text(format!("stash@{{{}}}", s.index))
                .font(theme::MONO)
                .size(11)
                .style(|t: &iced::Theme| text::Style { color: Some(theme::accent(t)) }),
        ]
        .spacing(6);
        if let Some(branch) = &s.branch {
            meta = meta.push(muted_text(format!("on {}", shorten(branch, 24))).wrapping(text::Wrapping::None));
        }
        meta = meta.push(muted_text(ago(s.time, now)).wrapping(text::Wrapping::None));
        let title = s.message.as_deref().unwrap_or("Stashed changes");
        let item = column![text(title).size(13), meta].spacing(3);
        let menu = self.stash_menu(s);
        let raised = menu.is_some() || self.shown_commit() == Some(&s.id);
        let item = button(item)
            .padding([6, 8])
            .width(Length::Fill)
            .style(theme::list_button(raised))
            .on_press(Message::GitView(GitViewMsg::OpenCommit(s.id.clone())));
        let item = mouse_area(item).on_right_press(Message::LogMenu(Some(LogMenu::Stash(s.id.clone()))));
        context_menu(item, menu, Message::LogMenu(None)).at_pointer().into()
    }

    /// Where HEAD is: at the head of its branch, or (detached) how far from
    /// the head of the branch it was checked out from, with a button back.
    fn head_position<'a>(&'a self, head: &'a Head) -> Element<'a, Message> {
        if let Head::Branch(branch) = head {
            return muted_text(format!("At the head of {}", shorten(branch, 36))).size(12).into();
        }
        let detached = self.git_log().and_then(|l| l.detached.as_ref());
        let mut line =
            row![text(detached_status(detached)).size(12).width(Length::Fill)].spacing(8).align_y(Alignment::Center);
        // git checks nothing out during a rebase.
        if let Some(branch) = detached.filter(|d| !d.rebasing).and_then(|d| d.branch.as_ref()) {
            let back = GitOp::CheckOutBranch { branch: branch.clone(), leave_behind: false };
            // (Not when another working tree has it now.)
            let free = self.git_log().is_none_or(|l| !l.elsewhere.contains(branch));
            let back = (self.running_op().is_none() && free).then_some(Message::GitOp(back));
            let back = ui::small(format!("Back to {}", shorten(branch, 20)), theme::button_secondary)
                .padding([2, 10])
                .on_press_maybe(back);
            line = line.push(back);
        }
        ui::note(Tone::Warning, line)
    }

    /// One commit: subject, then id, author and age, then branches and tags,
    /// and whether it is on no remote yet. Pressed, it shows what it changed;
    /// right-clicked, its menu opens; the one shown (or whose menu is open)
    /// is raised. On a detached HEAD, the commit checked out is marked, and
    /// those after it on the branch it left are dimmed.
    fn commit_item<'a>(
        &'a self,
        c: &'a Commit,
        head: Option<&Head>,
        tracking: Option<&Tracking>,
        detached: Option<&Detached>,
        now: i64,
    ) -> Element<'a, Message> {
        let unpushed = tracking.is_some_and(|t| t.unpushed.contains(&c.id));
        let checked_out_here = c.head && matches!(head, Some(Head::Detached(_)));
        let later = detached.is_some_and(|d| d.is_later(&c.id));
        let meta = row![
            text(&c.short)
                .font(theme::MONO)
                .size(11)
                .style(|t: &iced::Theme| text::Style { color: Some(theme::accent(t)) }),
            muted_text(&c.author).wrapping(text::Wrapping::None),
            muted_text(ago(c.time, now)).wrapping(text::Wrapping::None),
        ]
        .spacing(6);
        let mut subject = text(&c.subject).size(13);
        if later {
            subject = subject.style(ui::muted);
        }
        let mut item = column![subject, meta].spacing(3);
        if !c.refs.is_empty() || unpushed || checked_out_here {
            let head_branch = match head {
                Some(Head::Branch(b)) if c.head => Some(b),
                _ => None,
            };
            let mut badges: Vec<Element<'_, Message>> = Vec::new();
            if checked_out_here {
                badges.push(ui::badge("HEAD", Tone::Accent));
            }
            if unpushed {
                badges.push(ui::badge("not pushed", Tone::Warning));
            }
            badges.extend(
                c.refs
                    .iter()
                    .map(|r| ui::badge(r.as_str(), if Some(r) == head_branch { Tone::Accent } else { Tone::Neutral })),
            );
            item = item.push(row(badges).spacing(4).wrap().vertical_spacing(4));
        }
        let menu = self.commit_menu(c, head, later);
        let raised = menu.is_some() || self.shown_commit() == Some(&c.id);
        let item = button(item)
            .padding([6, 8])
            .width(Length::Fill)
            .style(theme::list_button(raised))
            .on_press(Message::GitView(GitViewMsg::OpenCommit(c.id.clone())));
        let item = mouse_area(item).on_right_press(Message::LogMenu(Some(LogMenu::Commit(c.id.clone()))));
        context_menu(item, menu, Message::LogMenu(None)).at_pointer().into()
    }

    /// The remote the branch pulls from and pushes to, and its URLs. With
    /// more than one remote, a menu picks another for the branch; a button
    /// opens the Remotes dialog.
    fn remote_row<'a>(&'a self, t: &'a Tracking, head: Option<&Head>) -> Element<'a, Message> {
        let open = Message::Remotes(RemotesMsg::Open);
        let Some(current) = t.remote.as_deref() else {
            let add = ui::small_with_icon(Icon::Plus, "Add remote", theme::button_secondary).on_press(open);
            return row![muted_text("No remote yet").size(12), space::horizontal(), add]
                .align_y(Alignment::Center)
                .into();
        };
        let switching = match self.running_op() {
            Some(GitOp::UseRemote(r)) => Some(r.as_str()),
            _ => None,
        };
        let shown = switching.unwrap_or(current);
        let can_pick = self.running_op().is_none() && matches!(head, Some(Head::Branch(_))) && t.remotes.len() > 1;
        let name: Element<'_, Message> = if can_pick {
            let names: Vec<String> = t.remotes.iter().map(|r| r.name.clone()).collect();
            let chosen = current.to_owned();
            pick_list(names, Some(chosen.clone()), move |r: String| {
                if r == chosen { Message::Noop } else { Message::GitOp(GitOp::UseRemote(r)) }
            })
            .text_size(12)
            .padding([2, 8])
            .style(theme::dropdown)
            .menu_style(theme::dropdown_menu)
            .into()
        } else {
            text(shown).size(12).font(theme::SEMIBOLD).into()
        };
        let remote = t.remotes.iter().find(|r| r.name == shown);
        // URLs have no spaces to break at.
        let url = |s: String| muted_text(s).wrapping(text::Wrapping::WordOrGlyph);
        let manage = icon_button(Icon::Edit, open, "Add or change remotes");
        let mut col = column![
            row![muted_text("Remote").size(12), name, space::horizontal(), manage]
                .spacing(8)
                .align_y(Alignment::Center)
        ];
        col = col.push(match remote.map(|r| r.url.as_str()).filter(|u| !u.is_empty()) {
            Some(u) => url(u.to_owned()),
            None => muted_text("No URL"),
        });
        if let Some(push) = remote.and_then(|r| r.push_url.as_deref()) {
            col = col.push(url(format!("Pushes to {push}")));
        }
        if let Some(r) = switching {
            col = col.push(muted_text(format!("Fetching {r}…")));
        }
        col.spacing(2).into()
    }

    /// Pull (rebasing or not) and Push, for a repository with a remote.
    fn sync_buttons<'a>(&'a self, t: &Tracking, head: Option<&Head>) -> Element<'a, Message> {
        let running = self.running_op();
        let on_branch = matches!(head, Some(Head::Branch(_)));
        let idle = running.is_none() && on_branch;
        let action = |glyph: Icon, label: &'a str, busy: &'a str, op: GitOp, enabled: bool| {
            let label = if running == Some(&op) { busy } else { label };
            ui::small_with_icon(glyph, label, theme::button_secondary)
                .on_press_maybe((idle && enabled).then_some(Message::GitOp(op)))
        };
        row![
            // Pulling needs a remote branch to pull from.
            action(Icon::ArrowDown, "Pull", "Pulling…", GitOp::Pull, t.upstream.is_some()),
            ui::check(self.prefs.pull_rebase).label("Rebase").on_toggle(Message::PullRebase).text_size(12),
            space::horizontal(),
            action(Icon::ArrowUp, "Push", "Pushing…", GitOp::Push, true),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }

    /// What the last operation on this repository did (a pull, push or
    /// revert), or why one failed, until dismissed.
    fn op_note(&self) -> Option<Element<'_, Message>> {
        let run = self.git_run.as_ref()?;
        let shown = self.active_repo().is_some_and(|r| r.worktree == run.worktree);
        let result = run.result.as_ref().filter(|_| shown)?;
        let (message, tone) = match result {
            Ok(done) => (done, Tone::Neutral),
            Err(e) => (e, Tone::Danger),
        };
        let line = row![
            text(message).size(12).width(Length::Fill),
            icon_button(Icon::Close, Message::DismissGitNote, "Dismiss")
        ]
        .spacing(4)
        .align_y(Alignment::Start);
        Some(ui::note(tone, line))
    }

    /// Does `op` to the Git tab's repository on a thread, unless another one
    /// is running.
    pub(crate) fn start_op(&mut self, op: GitOp) -> Task<Message> {
        let Some(repo) = self.active_repo().cloned() else { return Task::none() };
        self.run_op(repo, op)
    }

    /// Does `op` to `repo` on a thread, unless another one is running: as
    /// [`App::start_op`], for one confirmed in a dialog that was asked while
    /// `repo` was on screen.
    pub(crate) fn run_op(&mut self, repo: Repo, op: GitOp) -> Task<Message> {
        if self.running_op().is_some() {
            return Task::none();
        }
        let rebase = self.prefs.pull_rebase;
        tracing::info!(repo = %repo.worktree.display(), ?op, rebase, "git operation started");
        self.git_run = Some(GitRun { worktree: repo.worktree.clone(), op: op.clone(), result: None });
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let noted = |said| Done { said, noted: true };
            // The remote line shows the new remote, the line under the
            // branch what is checked out, and the log the stash: only a
            // failure needs a note.
            let quiet = |said| Done { said, noted: false };
            let result = match op {
                GitOp::Pull => repo.pull(rebase).map(noted),
                GitOp::Push => repo.push().map(noted),
                GitOp::UseRemote(remote) => repo.use_remote(&remote).map(quiet),
                GitOp::CheckOutCommit { id, leave_behind } => repo.check_out_commit(&id, leave_behind).map(quiet),
                GitOp::CheckOutBranch { branch, leave_behind } => {
                    repo.check_out_branch(&branch, leave_behind).map(quiet)
                }
                GitOp::Revert(id) => repo.revert(&id).map(noted),
                GitOp::Stash => repo.stash().map(quiet),
                // Staged changes that came back unstaged are not in the log.
                GitOp::Unstash { id, keep } => {
                    repo.unstash(&id, keep).map(|u| Done { said: u.said, noted: u.unstaged })
                }
                GitOp::DropStash(id) => repo.drop_stash(&id).map(|()| quiet("Deleted the stash.".into())),
            };
            let _ = tx.send_blocking((repo.worktree, result));
        });
        Task::perform(async move { rx.recv().await.ok() }, |done| match done {
            Some((worktree, result)) => Message::GitOpDone(worktree, result),
            None => Message::Noop,
        })
    }

    /// Shows how an operation went (a pull, push or revert), or why it
    /// failed, and reads the log (and the changes shown) again right away.
    /// A failure is shown over the terminals when the Git tab doesn't show
    /// that repository: it is hidden, or shows another session's (a question
    /// confirmed after a notification was clicked, or after an agent closed
    /// the session it was asked in).
    pub(crate) fn op_done(&mut self, worktree: PathBuf, result: Result<Done, String>) -> Task<Message> {
        match &result {
            Ok(done) => tracing::info!(repo = %worktree.display(), "{}", done.said),
            Err(e) => tracing::warn!(repo = %worktree.display(), error = %e, "git operation failed"),
        }
        let ours = self.git_run.as_ref().is_some_and(|r| r.worktree == worktree);
        let on_screen = self.active_repo().is_some_and(|r| r.worktree == worktree);
        match result {
            // Such as stashing from the changes, with another tab on the side.
            Err(e) if !(on_screen && self.git_tab_shown()) => {
                // Not the session on screen: say which.
                self.error = Some(if on_screen { e } else { format!("{}: {e}", display_dir(&worktree)) });
                if ours {
                    self.git_run = None;
                }
            }
            Ok(Done { noted: false, .. }) if ours => self.git_run = None,
            result => {
                if let Some(run) = self.git_run.as_mut().filter(|_| ours) {
                    run.result = Some(result.map(|done| done.said));
                }
            }
        }
        // A pull that brought nothing leaves the refs as they were; read anyway.
        if let Some(log) = self.git_logs.get_mut(&worktree) {
            log.stamp = None;
        }
        // The files may have changed too.
        Task::batch([self.refresh_log(), self.read_git(), self.poll_changes(), self.reread_standings()])
    }
}

/// Where the branch stands against its remote: "2 commits to push · 1 to
/// pull (origin/main)". `None` without a remote.
fn remote_status(t: &Tracking, head: Option<&Head>) -> Option<String> {
    let remote = t.remote.as_ref()?;
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    Some(match (&t.upstream, head) {
        (Some(upstream), _) if t.ahead == 0 && t.behind == 0 => format!("Up to date with {upstream}"),
        (Some(upstream), _) => {
            let mut parts = Vec::new();
            if t.ahead > 0 {
                parts.push(format!("{} commit{} to push", t.ahead, plural(t.ahead)));
            }
            if t.behind > 0 {
                parts.push(format!("{} to pull", t.behind));
            }
            format!("{} ({upstream})", parts.join(" · "))
        }
        (None, Some(Head::Branch(branch))) => format!("{branch} is not on {remote} yet"),
        (None, _) => format!("Not on a branch; {remote} is the remote"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_statuses() {
        let main = Head::Branch("main".into());
        let t = |upstream: Option<&str>, ahead, behind| Tracking {
            remote: Some("origin".into()),
            upstream: upstream.map(Into::into),
            ahead,
            behind,
            ..Tracking::default()
        };
        let status = |t: Tracking| remote_status(&t, Some(&main));
        assert_eq!(status(t(Some("origin/main"), 0, 0)).unwrap(), "Up to date with origin/main");
        assert_eq!(status(t(Some("origin/main"), 1, 0)).unwrap(), "1 commit to push (origin/main)");
        assert_eq!(status(t(Some("origin/main"), 2, 3)).unwrap(), "2 commits to push · 3 to pull (origin/main)");
        assert_eq!(status(t(None, 0, 0)).unwrap(), "main is not on origin yet");
        assert_eq!(status(Tracking::default()), None, "no remote");
    }

    #[test]
    fn a_detached_head_shows_under_the_newest_commits_after_it() {
        let commit = |n: usize| Commit { id: format!("{n:040}"), ..Commit::default() };
        let d = |behind: usize, listed: usize| Detached {
            branch: Some("main".into()),
            behind,
            later: (0..listed).map(commit).collect(),
            ..Detached::default()
        };
        let shown = |d: &Detached, all| {
            let (later, more) = later_listed(Some(d), all);
            (later.len(), more.map(|(n, b)| (n, b.to_owned())))
        };
        assert_eq!(shown(&d(2, 2), false), (2, None));
        // Far behind: the newest, then how many more, then HEAD.
        assert_eq!(shown(&d(500, 200), false), (LATER_SHOWN, Some((500 - LATER_SHOWN, "main".into()))));
        // The log of every branch lists them already.
        assert_eq!(shown(&d(500, 200), true), (0, None));
        assert_eq!(shown(&Detached::default(), false), (0, None), "not behind a known branch");
        assert_eq!(later_listed(None, false).0.len(), 0, "on a branch");
    }

    #[test]
    fn ages() {
        let now = 1_700_000_000;
        assert_eq!(ago(now - 5, now), "just now");
        assert_eq!(ago(now + 30, now), "just now");
        assert_eq!(ago(now - 125, now), "2m ago");
        assert_eq!(ago(now - 3 * 3_600, now), "3h ago");
        assert_eq!(ago(now - 2 * 86_400, now), "2d ago");
        assert_eq!(ago(now - 30 * 86_400, now).len(), "2023-10-15".len());
    }
}
