//! The Usages tab of the right panel: what refers to a name, as the Neovim
//! of an open file found it (see `termroost_core::lsp::usages`). The tab is
//! there when the settings have Neovim show usages in the panel; pressing
//! one has that Neovim go to it.

use std::path::{Path, PathBuf};

use iced::widget::scrollable::RelativeOffset;
use iced::widget::text::{Span, Wrapping};
use iced::widget::{button, column, operation, rich_text, row, span, text};
use iced::{Alignment, Element, Font, Length, Task, font};
use termroost_core::PaneId;
use termroost_core::lsp::nvim::Settings;
use termroost_core::lsp::usages::{self, Usage, Usages, View};

use crate::app::{App, Message};
use crate::editor::{DocId, DocKind};
use crate::side_panel::SideTab;
use crate::sidebar::{display_dir, muted_text};
use crate::theme::{self, MONO, SEMIBOLD};
use crate::ui;

/// Widget id of the list, for showing a new one from its top.
const USAGES_LIST: &str = "usages-list";

/// The list shows this many usages; a name used more often says how many
/// more there are.
const MOST_SHOWN: usize = 500;

/// About how many characters of a row show in the panel, the line number
/// included: a line whose name would come later starts later.
const ROW_CHARS: usize = 35;

/// A name's usages, as the Neovim of an open file last listed them.
#[derive(Debug)]
pub struct Listed {
    /// The file whose Neovim listed them, which goes to them.
    doc: DocId,
    usages: Usages,
    /// The usage last gone to.
    at: Option<usize>,
}

#[derive(Clone, Debug)]
pub enum UsagesMsg {
    /// Neovim shows usages in its list, in a popup, or in the panel (settings).
    Show(View),
    /// The usages a file's Neovim listed were read (or why not).
    Read(DocId, Result<Usages, String>),
    /// Go to a usage of the visible session's list.
    GoTo(usize),
}

impl UsagesMsg {
    /// Whether the message may be logged: usages hold lines of people's files.
    pub fn loggable(&self) -> bool {
        !matches!(self, UsagesMsg::Read(..))
    }
}

impl App {
    /// What Neovim's setup takes from the settings.
    pub(crate) fn nvim_settings(&self) -> Settings {
        Settings { usages: self.prefs.usages }
    }

    /// Whether the right panel has its Usages tab: while Neovim, with
    /// Terminal Rooster's setup, shows usages there.
    pub(crate) fn usages_in_panel(&self) -> bool {
        self.prefs.usages == View::Panel && self.nvim_setup_now
    }

    /// A file for a Neovim about to start to write its usages to.
    pub(crate) fn new_usages_file(&mut self) -> Option<PathBuf> {
        self.usages_files += 1;
        let file = usages::file(self.usages_files)?;
        std::fs::create_dir_all(file.parent()?).ok()?;
        Some(file)
    }

    /// Removes the files Neovims wrote their usages to: an earlier run's
    /// as this one starts, and this run's as it ends.
    pub(crate) fn remove_usages_files() {
        // A test's app would take the files of the user's own.
        #[cfg(not(test))]
        usages::remove_files();
    }

    /// An open file's Neovim ended: its usages go, and the file it wrote
    /// them to.
    pub(crate) fn forget_usages(&mut self, doc: DocId, file: Option<&Path>) {
        self.usages.retain(|_, listed| listed.doc != doc);
        if let Some(file) = file {
            let _ = std::fs::remove_file(file);
        }
    }

    /// The Neovim in terminal `pane` listed usages for the panel: reads
    /// them, on a thread.
    pub(crate) fn usages_listed(&mut self, pane: PaneId) -> Task<Message> {
        let listing = self.editors.values().flat_map(|f| &f.open).find_map(|d| match &d.kind {
            DocKind::Terminal { handle, usages: Some(file), .. } if handle.pane() == pane => Some((d.id, file.clone())),
            _ => None,
        });
        // Any program can set the variable; only a file's Neovim has usages.
        let Some((doc, file)) = listing else { return Task::none() };
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(usages::read(&file).map_err(|e| e.to_string()));
        });
        Task::perform(async move { rx.recv().await.unwrap_or_else(|_| Err("reading them stopped".into())) }, move |r| {
            Message::Usages(UsagesMsg::Read(doc, r))
        })
    }

    pub(crate) fn update_usages(&mut self, msg: UsagesMsg) -> Task<Message> {
        match msg {
            UsagesMsg::Show(view) => {
                self.prefs.usages = view;
                self.mark_prefs();
                // The Neovims that run take it from their next `grr` on. A
                // test's app would write the settings of the user's own.
                #[cfg(not(test))]
                if let Err(e) = termroost_core::lsp::nvim::write_settings(self.nvim_settings()) {
                    tracing::warn!(error = %e, "could not write the settings of Terminal Rooster's Neovim setup");
                }
            }
            UsagesMsg::Read(doc, Ok(usages)) => {
                let Some((tab, file)) = self.doc(doc) else { return Task::none() };
                // The answer can come long after the question (a language
                // server still reading the project): the panel turns to it
                // only if the user is still in that Neovim. Elsewhere, it
                // waits in its tab. Nor does the panel open to say "none",
                // which Neovim says itself.
                let asking =
                    matches!(&file.kind, DocKind::Terminal { handle, .. } if self.keyboard_focus.has(handle.pane()));
                let show = asking && !usages.usages.is_empty() && Some(tab) == self.active_tab_id();
                tracing::debug!(%tab, usages = usages.usages.len(), show, "Neovim listed usages");
                self.usages.insert(tab, Listed { doc, usages, at: None });
                if show && self.usages_in_panel() {
                    self.prefs.panel_open = true;
                    self.prefs.side_tab = SideTab::Usages;
                    self.mark_prefs();
                    return operation::snap_to(USAGES_LIST, RelativeOffset::START);
                }
            }
            UsagesMsg::Read(doc, Err(e)) => {
                // Neovim goes by the list it wrote, whatever the panel
                // shows: an earlier one would lead to other places.
                self.usages.retain(|_, listed| listed.doc != doc);
                // A file closed meanwhile took its usages with it.
                if self.doc(doc).is_some() {
                    tracing::warn!(error = %e, "could not read the usages Neovim listed");
                    self.error = Some(format!("Could not read the usages Neovim listed: {e}"));
                }
            }
            UsagesMsg::GoTo(index) => {
                let Some(tab) = self.active_tab_id() else { return Task::none() };
                let Some(listed) = self.usages.get_mut(&tab).filter(|l| index < l.usages.usages.len()) else {
                    return Task::none();
                };
                let doc = listed.doc;
                let Some(files) = self.editors.get_mut(&tab) else { return Task::none() };
                let Some(DocKind::Terminal { handle, .. }) = files.open.iter().find(|d| d.id == doc).map(|d| &d.kind)
                else {
                    return Task::none();
                };
                handle.write(usages::go_to_keys(index));
                listed.at = Some(index);
                if files.shown != Some(doc) {
                    files.shown = Some(doc);
                    self.open_files_dirty = true;
                }
                return self.focus_active();
            }
        }
        Task::none()
    }

    /// The Usages tab of the right panel.
    pub(crate) fn view_usages(&self) -> Element<'_, Message> {
        let Some((tab, listed)) = self.active_tab_id().and_then(|t| Some((t, self.usages.get(&t)?))) else {
            return muted_text("Nothing listed. In Neovim: grr, or right-click → Show usages.").into();
        };
        let s = self.core.state();
        let root = s.tab(tab).map(|t| s.tab_working_dir(t));
        let all = &listed.usages.usages;
        let files = 1 + all.windows(2).filter(|pair| pair[0].path != pair[1].path).count();
        let count = match (all.len(), files) {
            (0, _) => "No usages".to_owned(),
            (1, _) => "1 usage".to_owned(),
            (n, 1) => format!("{n} usages"),
            (n, files) => format!("{n} usages in {files} files"),
        };
        let mut header = row![].spacing(8).align_y(Alignment::Center);
        // No name: asked where there is none (an empty line).
        if !listed.usages.symbol.is_empty() {
            let name = text(&listed.usages.symbol).size(13).font(Font { weight: font::Weight::Semibold, ..MONO });
            header = header.push(name.wrapping(Wrapping::None));
        }
        let header = header.push(muted_text(count).wrapping(Wrapping::None));

        let theme = self.theme();
        let (accent, muted) = (theme::accent(&theme), theme::muted(&theme));
        // Line numbers line up down the whole list.
        let digits = all.iter().take(MOST_SHOWN).map(|u| u.line).max().unwrap_or(1).to_string().len();
        let mut list = column![].spacing(1);
        for (i, usage) in all.iter().enumerate().take(MOST_SHOWN) {
            if i == 0 || all[i - 1].path != usage.path {
                let (file, folder) = place(root.as_deref(), &usage.path);
                let line = row![
                    text(file).size(12).font(SEMIBOLD).wrapping(Wrapping::None),
                    muted_text(folder).wrapping(Wrapping::None)
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .padding(iced::Padding {
                    top: if i == 0 { 0.0 } else { 8.0 },
                    right: 6.0,
                    bottom: 2.0,
                    left: 6.0,
                });
                list = list.push(line);
            }
            let (before, name, after) = shown(usage, ROW_CHARS.saturating_sub(digits + 2));
            let mut code: Vec<Span<'_, (), Font>> = vec![span(format!("{:>digits$}  ", usage.line)).color(muted)];
            code.push(span(before));
            code.push(span(name.to_owned()).color(accent));
            code.push(span(after.to_owned()));
            list = list.push(
                button(rich_text(code).size(12).font(MONO).wrapping(Wrapping::None))
                    .width(Length::Fill)
                    .padding([2, 6])
                    .style(theme::list_button(listed.at == Some(i)))
                    .on_press(Message::Usages(UsagesMsg::GoTo(i))),
            );
        }
        if all.len() > MOST_SHOWN {
            list = list.push(row![muted_text(format!("{} more not shown", all.len() - MOST_SHOWN))].padding([6, 6]));
        }
        column![header, ui::scroll(list).id(USAGES_LIST).height(Length::Fill)].spacing(8).into()
    }
}

/// A usage's line in three, as the list shows it: what comes before the
/// name, the name, and what follows. A row shows `room` characters: a line
/// whose name is further in starts later, at a word if one starts near.
fn shown(usage: &Usage, room: usize) -> (String, &str, &str) {
    let (before, name, after) = usage.around_name();
    let (lead, named) = (before.chars().count(), name.chars().count());
    if name.is_empty() || lead + named <= room {
        return (before.to_owned(), name, after);
    }
    // The name, and the "…" that stands for what is left out.
    let keep = room.saturating_sub(named + 1).min(lead);
    let from = before.char_indices().nth(lead - keep).map_or(before.len(), |(i, _)| i);
    let mut kept = &before[from..];
    let in_word = !before[..from].ends_with(char::is_whitespace);
    if in_word && let Some(space) = kept.find(char::is_whitespace).filter(|at| *at < kept.len() / 3) {
        kept = &kept[space..];
    }
    (format!("…{}", kept.trim_start()), name, after)
}

/// A file's name, and its folder inside the session's folder `root` (with
/// `/`), else its whole folder.
fn place(root: Option<&Path>, path: &Path) -> (String, String) {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let folder = path.parent().unwrap_or(Path::new(""));
    let folder = match root.and_then(|root| inside(root, folder)) {
        Some(inside) => inside,
        None => display_dir(folder),
    };
    (name, folder)
}

/// `path` from inside `root`, with `/`; `None` outside it. Windows takes
/// names in any case, and language servers spell drives in lowercase.
fn inside(root: &Path, path: &Path) -> Option<String> {
    let mut rest = path.components();
    for want in root.components() {
        let have = rest.next()?;
        let same = if cfg!(windows) {
            have.as_os_str().to_string_lossy().to_lowercase() == want.as_os_str().to_string_lossy().to_lowercase()
        } else {
            have == want
        };
        if !same {
            return None;
        }
    }
    Some(rest.map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(json: &str) -> Usage {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_line_starts_where_its_name_still_shows() {
        let fits = usage(r#"{"path":"a.ts","line":3,"text":"const small = new Circle(2);","name":[18,24]}"#);
        assert_eq!(shown(&fits, 32), ("const small = new ".to_owned(), "Circle", "(2);"));
        let at_start = usage(r#"{"path":"a.ts","line":1,"text":"area(): number {","name":[0,4]}"#);
        assert_eq!(shown(&at_start, 32), (String::new(), "area", "(): number {"));
        // The name ends past the row: from a word that leaves it room.
        let far =
            usage(r#"{"path":"a.ts","line":9,"text":"export function describe(c: Circle): string {","name":[28,34]}"#);
        assert_eq!(shown(&far, 32), ("…function describe(c: ".to_owned(), "Circle", "): string {"));
        // No word starts near: from the middle of one.
        let no_words = usage(
            r#"{"path":"a.ts","line":1,"text":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.name()","name":[41,45]}"#,
        );
        assert_eq!(shown(&no_words, 12), ("…aaaaaa.".to_owned(), "name", "()"));
        // A name longer than a row: from the name.
        assert_eq!(shown(&far, 4), ("…".to_owned(), "Circle", "): string {"));
        // Neovim didn't say where the name is: the line from its start.
        let unknown = usage(r#"{"path":"a.ts","line":1,"text":"export function describe(c: Circle): string {"}"#);
        assert_eq!(shown(&unknown, 32), ("export function describe(c: Circle): string {".to_owned(), "", ""));
    }

    #[cfg(windows)]
    #[test]
    fn files_are_named_from_the_session_folder() {
        let root = Path::new(r"C:\w\app");
        // As TypeScript's server spells the drive.
        assert_eq!(place(Some(root), Path::new(r"c:\w\app\src\ui\main.ts")), ("main.ts".into(), "src/ui".into()));
        assert_eq!(place(Some(root), Path::new(r"C:\w\app\main.ts")), ("main.ts".into(), String::new()));
        assert_eq!(place(Some(root), Path::new(r"C:\w\other\lib.ts")), ("lib.ts".into(), r"C:\w\other".into()));
        assert_eq!(place(None, Path::new(r"C:\w\app\main.ts")), ("main.ts".into(), r"C:\w\app".into()));
    }

    #[cfg(unix)]
    #[test]
    fn files_are_named_from_the_session_folder() {
        let root = Path::new("/w/app");
        assert_eq!(place(Some(root), Path::new("/w/app/src/ui/main.ts")), ("main.ts".into(), "src/ui".into()));
        assert_eq!(place(Some(root), Path::new("/w/app/main.ts")), ("main.ts".into(), String::new()));
        assert_eq!(place(Some(root), Path::new("/w/App/main.ts")), ("main.ts".into(), "/w/App".into()));
    }
}
