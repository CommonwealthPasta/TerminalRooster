//! Text selected in a commit's changes, to copy it: pressed and dragged
//! over (across hunks and files too), a word at a time from a double click,
//! a line at a time from a triple one, or on from where it started with
//! Shift held.

use termroost_core::git::FileDiff;

use crate::diff_lines::{Grab, TextPos};

/// A place in the text of a commit's changes: `pos` in hunk `hunk` of file
/// `file` (indexes into the commit's files and their hunks). In that order,
/// as the page shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Spot {
    pub file: usize,
    pub hunk: usize,
    pub pos: TextPos,
}

/// What a selection grows by as it is dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Line,
}

/// Text selected in a commit's changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    /// Where it was started and where it was taken to: the text between
    /// them is selected.
    anchor: Spot,
    head: Spot,
    unit: Unit,
    /// The word or line first pressed, by words or lines, which stays
    /// selected as the pointer goes back over it (by characters, the place
    /// pressed).
    first: (Spot, Spot),
    /// The button pressed is held.
    pub dragging: bool,
}

impl Selection {
    /// Text of `files` pressed at `at`, as `grab` says, `before` being the
    /// selection there was.
    pub fn press(files: &[FileDiff], at: Spot, grab: Grab, before: Option<&Selection>) -> Selection {
        if grab == Grab::Extend
            && let Some(before) = before
        {
            let anchor = before.anchor;
            return Selection { anchor, head: at, unit: Unit::Char, first: (anchor, anchor), dragging: true };
        }
        let unit = match grab {
            Grab::Word => Unit::Word,
            Grab::Line => Unit::Line,
            Grab::Caret | Grab::Extend => Unit::Char,
        };
        let first = around(files, at, unit);
        Selection { anchor: first.0, head: first.1, unit, first, dragging: true }
    }

    /// All the text of `files`' hunks, if they have any.
    pub fn all(files: &[FileDiff]) -> Option<Selection> {
        let (file, hunk, lines) = files.iter().enumerate().rev().find_map(|(f, file)| {
            let h = file.hunks.len().checked_sub(1)?;
            Some((f, h, &file.hunks[h].lines))
        })?;
        let last = lines.last()?;
        let end = TextPos { line: lines.len() - 1, char: text(&last.text).chars().count() };
        let anchor = Spot::default();
        Some(Selection {
            anchor,
            head: Spot { file, hunk, pos: end },
            unit: Unit::Char,
            first: (anchor, anchor),
            dragging: false,
        })
    }

    /// Taken on to `at` of `files` by the pointer.
    pub fn drag(&mut self, files: &[FileDiff], at: Spot) {
        let (start, end) = around(files, at, self.unit);
        if at < self.first.0 {
            self.anchor = self.first.1;
            self.head = start;
        } else {
            self.anchor = self.first.0;
            self.head = end.max(self.first.1);
        }
    }

    /// Whether it is only a place pressed.
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Where it starts and where it ends.
    fn range(&self) -> (Spot, Spot) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// What it covers of hunk `hunk` of file `file`, of `len` lines, if
    /// anything.
    pub fn in_hunk(&self, file: usize, hunk: usize, len: usize) -> Option<(TextPos, TextPos)> {
        let (start, end) = self.range();
        let top = Spot { file, hunk, pos: TextPos::default() };
        let past = Spot { file, hunk, pos: TextPos { line: len, char: 0 } };
        let (from, to) = (start.max(top), end.min(past));
        (from < to).then_some((from.pos, to.pos))
    }

    /// The text it covers in `files`, in those `shown` (not folded): the
    /// lines of one hunk follow those of the one before.
    pub fn text(&self, files: &[FileDiff], shown: impl Fn(&FileDiff) -> bool) -> String {
        let mut out = String::new();
        let (start, end) = self.range();
        for (f, file) in files.iter().enumerate().take(end.file + 1).skip(start.file) {
            if !shown(file) {
                continue;
            }
            for (h, hunk) in file.hunks.iter().enumerate() {
                let Some((from, to)) = self.in_hunk(f, h, hunk.lines.len()) else { continue };
                for (i, line) in hunk.lines.iter().enumerate().take(to.line + 1).skip(from.line) {
                    let a = if i == from.line { from.char } else { 0 };
                    let b = if i == to.line { to.char } else { usize::MAX };
                    out.extend(text(&line.text).chars().take(b).skip(a));
                    if i < to.line {
                        out.push('\n');
                    }
                }
            }
        }
        out
    }
}

/// A line's text, without the `\r` of a CRLF ending.
pub(super) fn text(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// The word or line of `files` at `at` (by characters, `at` itself): where
/// it starts, and where it ends.
fn around(files: &[FileDiff], at: Spot, unit: Unit) -> (Spot, Spot) {
    let line = files.get(at.file).and_then(|f| f.hunks.get(at.hunk)).and_then(|h| h.lines.get(at.pos.line));
    let at_char = |char| Spot { pos: TextPos { char, ..at.pos }, ..at };
    match (unit, line) {
        (Unit::Word, Some(line)) => {
            let (start, end) = word(text(&line.text), at.pos.char);
            (at_char(start), at_char(end))
        }
        (Unit::Line, Some(_)) => (at_char(0), Spot { pos: TextPos { line: at.pos.line + 1, char: 0 }, ..at }),
        _ => (at, at),
    }
}

/// The word of `text` that character `at` is in (counted in characters),
/// else the spaces it is in, else that character alone: where it starts,
/// and where it ends. Past the end, the last character's.
fn word(text: &str, at: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let Some(last) = chars.len().checked_sub(1) else { return (0, 0) };
    let at = at.min(last);
    let kind = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let k = kind(chars[at]);
    if k == 2 {
        return (at, at + 1);
    }
    let start = chars[..at].iter().rposition(|c| kind(*c) != k).map_or(0, |i| i + 1);
    let end = chars[at..].iter().position(|c| kind(*c) != k).map_or(chars.len(), |i| at + i);
    (start, end)
}

#[cfg(test)]
mod tests {
    use termroost_core::git::{DiffLine, FileStatus, Hunk, LineKind};

    use super::*;

    fn file(hunks: &[&[&str]]) -> FileDiff {
        let hunks = hunks
            .iter()
            .map(|lines| Hunk {
                old_start: 1,
                old_lines: lines.len() as u32,
                new_start: 1,
                new_lines: lines.len() as u32,
                context: String::new(),
                lines: lines
                    .iter()
                    .map(|t| DiffLine {
                        kind: LineKind::Context,
                        text: (*t).into(),
                        old: Some(1),
                        new: Some(1),
                        no_newline: false,
                    })
                    .collect(),
            })
            .collect();
        FileDiff {
            path: "a.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            binary: false,
            large: false,
            mode: None,
            blobs: None,
            hunks,
            lossy: false,
        }
    }

    fn spot(file: usize, hunk: usize, line: usize, char: usize) -> Spot {
        Spot { file, hunk, pos: TextPos { line, char } }
    }

    fn files() -> Vec<FileDiff> {
        vec![file(&[&["let total = a + b;\r", "\tif x {"], &["}"]]), file(&[&["fn main() {}"]])]
    }

    /// Pressed at `from` as `grab` says, then dragged to `to`.
    fn dragged(files: &[FileDiff], from: Spot, grab: Grab, to: Spot) -> Selection {
        let mut s = Selection::press(files, from, grab, None);
        s.drag(files, to);
        s
    }

    #[test]
    fn a_drag_selects_the_text_between() {
        let files = files();
        let all = |_: &FileDiff| true;
        let s = dragged(&files, spot(0, 0, 0, 4), Grab::Caret, spot(0, 0, 0, 9));
        assert_eq!(s.text(&files, all), "total");
        // Backwards too, over a line break (no `\r`), keeping the tab.
        let s = dragged(&files, spot(0, 0, 1, 3), Grab::Caret, spot(0, 0, 0, 12));
        assert_eq!(s.text(&files, all), "a + b;\n\tif");
        // On over the hunks and files after it.
        let s = dragged(&files, spot(0, 0, 1, 4), Grab::Caret, spot(1, 0, 0, 2));
        assert_eq!(s.text(&files, all), "x {\n}\nfn");
        assert_eq!(s.text(&files, |f| f.hunks.len() == 1), "fn", "a folded file isn't copied");
        let s = Selection::press(&files, spot(0, 0, 0, 4), Grab::Caret, None);
        assert_eq!(s.text(&files, all), "", "a press alone selects nothing");
    }

    #[test]
    fn each_hunk_is_told_what_it_shows_selected() {
        let files = files();
        let s = dragged(&files, spot(0, 0, 1, 4), Grab::Caret, spot(1, 0, 0, 2));
        let pos = |line, char| TextPos { line, char };
        assert_eq!(s.in_hunk(0, 0, 2), Some((pos(1, 4), pos(2, 0))), "to its end, the line break too");
        assert_eq!(s.in_hunk(0, 1, 1), Some((pos(0, 0), pos(1, 0))), "all of it");
        assert_eq!(s.in_hunk(1, 0, 1), Some((pos(0, 0), pos(0, 2))));
        assert_eq!(dragged(&files, spot(0, 0, 0, 2), Grab::Caret, spot(0, 0, 0, 5)).in_hunk(0, 1, 1), None);
        assert_eq!(Selection::press(&files, spot(0, 0, 0, 2), Grab::Caret, None).in_hunk(0, 0, 2), None);
    }

    #[test]
    fn double_and_triple_clicks_select_words_and_lines() {
        let files = files();
        let all = |_: &FileDiff| true;
        let word = |at, to| dragged(&files, spot(0, 0, 0, at), Grab::Word, spot(0, 0, 0, to)).text(&files, all);
        assert_eq!(word(6, 6), "total");
        assert_eq!(word(14, 14), "+", "a sign alone");
        assert_eq!(word(13, 13), " ", "the spaces");
        assert_eq!(word(6, 16), "total = a + b", "dragged on, by whole words");
        assert_eq!(word(6, 0), "let total", "and back, keeping the word pressed");
        assert_eq!(word(40, 40), ";", "past the end: the last character's");
        let line = |at, to| dragged(&files, spot(0, 0, 0, at), Grab::Line, to).text(&files, all);
        assert_eq!(line(3, spot(0, 0, 0, 3)), "let total = a + b;\n");
        assert_eq!(line(3, spot(0, 1, 0, 0)), "let total = a + b;\n\tif x {\n}\n");
    }

    #[test]
    fn shift_takes_the_selection_on_from_where_it_started() {
        let files = files();
        let first = dragged(&files, spot(0, 0, 0, 4), Grab::Caret, spot(0, 0, 0, 9));
        let mut s = Selection::press(&files, spot(0, 0, 1, 3), Grab::Extend, Some(&first));
        assert_eq!(s.text(&files, |_| true), "total = a + b;\n\tif");
        s.drag(&files, spot(0, 0, 0, 0));
        assert_eq!(s.text(&files, |_| true), "let ", "dragged back past where it started");
        let alone = Selection::press(&files, spot(0, 0, 0, 4), Grab::Extend, None);
        assert_eq!(alone.text(&files, |_| true), "", "nothing to take on: a caret");
    }

    #[test]
    fn select_all_takes_every_hunk() {
        let files = files();
        let s = Selection::all(&files).expect("there is text");
        assert_eq!(s.text(&files, |_| true), "let total = a + b;\n\tif x {\n}\nfn main() {}");
        assert!(!s.dragging);
        assert_eq!(Selection::all(&[file(&[])]), None, "no hunks, no text");
    }
}
