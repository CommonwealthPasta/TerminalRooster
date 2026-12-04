//! The right-click menus of the Git tab's log. A commit's checks it out,
//! or the branch at it.

use iced::widget::{Column, button, container, text};
use iced::{Element, Length};
use termroost_core::git::{Commit, Detached, Head};

use crate::app::{App, Message};
use crate::git_panel::{GitOp, shorten};
use crate::theme;

/// Width of a menu of the log.
const MENU_WIDTH: f32 = 200.0;

/// Which item of the log has its menu open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogMenu {
    /// A commit, by id.
    Commit(String),
}

/// An item of a menu, greyed out without `press`.
fn item<'a>(label: String, press: Option<Message>) -> Element<'a, Message> {
    button(text(label).size(13))
        .width(Length::Fill)
        .padding([5, 10])
        .style(theme::row_button)
        .on_press_maybe(press)
        .into()
}

fn menu<'a>(items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    container(Column::with_children(items)).padding(4).width(MENU_WIDTH).style(theme::menu).into()
}

impl App {
    /// The menu of commit `c` of the log, while it is open: check out a
    /// branch at it (but the one checked out), or the commit itself.
    pub(crate) fn commit_menu(&self, c: &Commit, head: Option<&Head>) -> Option<Element<'_, Message>> {
        if self.log_menu.as_ref() != Some(&LogMenu::Commit(c.id.clone())) {
            return None;
        }
        let idle = self.running_op().is_none();
        let when_idle = |op: GitOp| idle.then_some(Message::GitOp(op));
        let mut items: Vec<Element<'_, Message>> = c
            .branches
            .iter()
            .filter(|b| !matches!(head, Some(Head::Branch(h)) if h == *b))
            .map(|b| item(format!("Check out {}", shorten(b, 22)), when_idle(GitOp::CheckOutBranch(b.clone()))))
            .collect();
        let detach = (!c.head).then(|| GitOp::CheckOutCommit(c.id.clone())).and_then(when_idle);
        items.push(item("Check out this commit".into(), detach));
        Some(menu(items))
    }

    /// Closes the menu of an item of the log, if one is open.
    pub(crate) fn close_log_menu(&mut self) -> bool {
        self.log_menu.take().is_some()
    }
}

/// Where a detached HEAD stands against the branch it was checked out
/// from: "3 commits behind the head of main".
pub(crate) fn detached_status(d: Option<&Detached>) -> String {
    let Some((d, branch)) = d.and_then(|d| Some((d, d.branch.as_ref()?))) else {
        return "Not on a branch.".into();
    };
    let commits = |n: usize| if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") };
    match (d.behind, d.ahead) {
        (0, 0) => format!("At the head of {branch}, but not on it."),
        (behind, 0) => format!("{} behind the head of {branch}.", commits(behind)),
        (0, ahead) => format!("{} ahead of {branch}, on no branch.", commits(ahead)),
        (behind, ahead) => format!("{} behind the head of {branch}, and {ahead} not on it.", commits(behind)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_statuses() {
        let d = |branch: Option<&str>, behind, ahead| Detached {
            branch: branch.map(Into::into),
            behind,
            ahead,
            ..Detached::default()
        };
        let status = |d: Detached| detached_status(Some(&d));
        assert_eq!(status(d(Some("main"), 3, 0)), "3 commits behind the head of main.");
        assert_eq!(status(d(Some("main"), 1, 0)), "1 commit behind the head of main.");
        assert_eq!(status(d(Some("main"), 0, 0)), "At the head of main, but not on it.");
        assert_eq!(status(d(Some("main"), 0, 2)), "2 commits ahead of main, on no branch.");
        assert_eq!(status(d(Some("main"), 2, 1)), "2 commits behind the head of main, and 1 not on it.");
        assert_eq!(status(d(None, 0, 0)), "Not on a branch.");
        assert_eq!(detached_status(None), "Not on a branch.");
    }
}
