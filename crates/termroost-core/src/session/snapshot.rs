//! Scrollback persistence: grid + history -> ANSI bytes, and replay.

use std::fmt::Write as _;

use alacritty_terminal::grid::{Dimensions, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};

const STYLE_FLAGS: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Color,
    bg: Color,
    flags: Flags,
}

impl Style {
    const DEFAULT: Style = Style {
        fg: Color::Named(NamedColor::Foreground),
        bg: Color::Named(NamedColor::Background),
        flags: Flags::empty(),
    };

    fn of(cell: &Cell) -> Style {
        Style { fg: cell.fg, bg: cell.bg, flags: cell.flags & STYLE_FLAGS }
    }

    fn write_sgr(&self, out: &mut String) {
        out.push_str("\x1b[0");
        let f = self.flags;
        for (flag, code) in [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKEOUT, "9"),
        ] {
            if f.contains(flag) {
                out.push(';');
                out.push_str(code);
            }
        }
        if f.intersects(Flags::ALL_UNDERLINES) {
            out.push_str(";4");
        }
        write_color(out, self.fg, true);
        write_color(out, self.bg, false);
        out.push('m');
    }
}

fn write_color(out: &mut String, color: Color, fg: bool) {
    match color {
        Color::Named(n) => {
            let i = n as usize;
            let code = match i {
                0..=7 => (if fg { 30 } else { 40 }) + i,
                8..=15 => (if fg { 90 } else { 100 }) + i - 8,
                _ => return, // default/dim/cursor colors: leave at default
            };
            let _ = write!(out, ";{code}");
        }
        Color::Indexed(i) => {
            let _ = write!(out, ";{};5;{i}", if fg { 38 } else { 48 });
        }
        Color::Spec(c) => {
            let _ = write!(out, ";{};2;{};{};{}", if fg { 38 } else { 48 }, c.r, c.g, c.b);
        }
    }
}

fn is_blank(cell: &Cell) -> bool {
    (cell.c == ' ' || cell.c == '\t')
        && cell.bg == Color::Named(NamedColor::Background)
        && !cell.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES)
}

/// Serializes the primary screen and its history (at most `max_lines` lines).
///
/// Returns `None` while a full-screen program uses the alternate screen, since
/// the primary screen is not accessible then; the previous snapshot is kept.
pub(crate) fn serialize<T>(term: &Term<T>, max_lines: usize) -> Option<Vec<u8>> {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let grid = term.grid();
    let cols = grid.columns();
    let top = grid.topmost_line().0;
    let mut bottom = grid.bottommost_line().0;
    let row_is_empty = |l: i32| (0..cols).all(|c| is_blank(&grid[Line(l)][Column(c)]));
    while bottom >= top && row_is_empty(bottom) {
        bottom -= 1;
    }
    if bottom < top {
        return Some(Vec::new());
    }
    let start = top.max(bottom - max_lines as i32 + 1);

    let mut out = String::new();
    write_lines(grid, start, bottom, &mut out);
    out.push_str("\x1b[0m");
    Some(out.into_bytes())
}

/// Writes the lines `start..=bottom` of a grid, one per line of output.
fn write_lines(grid: &Grid<Cell>, start: i32, bottom: i32, out: &mut String) {
    let cols = grid.columns();
    let mut style = Style::DEFAULT;
    for l in start..=bottom {
        let row = &grid[Line(l)];
        let wrapped = l != bottom && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        // Wrapped rows are emitted in full so the text reflows correctly.
        let end =
            if wrapped { cols } else { (0..cols).rev().find(|&c| !is_blank(&row[Column(c)])).map_or(0, |c| c + 1) };
        for c in 0..end {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let s = Style::of(cell);
            if s != style {
                s.write_sgr(out);
                style = s;
            }
            out.push(if cell.c == '\t' { ' ' } else { cell.c });
            if let Some(z) = cell.zerowidth() {
                out.extend(z.iter());
            }
        }
        if !wrapped {
            if style != Style::DEFAULT {
                out.push_str("\x1b[0m");
                style = Style::DEFAULT;
            }
            if l != bottom {
                out.push_str("\r\n");
            }
        }
    }
}

/// Modes a program can set that change what the terminal sends it or how it
/// draws, with the sequence that sets each (and the defaults of a new term).
const MODES: &[(TermMode, &str, bool)] = &[
    (TermMode::SHOW_CURSOR, "\x1b[?25h", true),
    (TermMode::APP_CURSOR, "\x1b[?1h", false),
    (TermMode::APP_KEYPAD, "\x1b=", false),
    (TermMode::MOUSE_REPORT_CLICK, "\x1b[?1000h", false),
    (TermMode::MOUSE_DRAG, "\x1b[?1002h", false),
    (TermMode::MOUSE_MOTION, "\x1b[?1003h", false),
    (TermMode::SGR_MOUSE, "\x1b[?1006h", false),
    (TermMode::UTF8_MOUSE, "\x1b[?1005h", false),
    (TermMode::BRACKETED_PASTE, "\x1b[?2004h", false),
    (TermMode::FOCUS_IN_OUT, "\x1b[?1004h", false),
    (TermMode::ALTERNATE_SCROLL, "\x1b[?1007h", true),
    (TermMode::LINE_WRAP, "\x1b[?7h", true),
    (TermMode::INSERT, "\x1b[4h", false),
    (TermMode::LINE_FEED_NEW_LINE, "\x1b[20h", false),
];

/// Serializes everything a program left on a terminal: the history and
/// screen as laid out now, the cursor and the modes the program set. Replayed
/// into a new terminal of the same size, it shows the same thing and answers
/// keys and the mouse the same way.
///
/// On the alternate screen only that screen is kept, since the primary one
/// behind it can't be read.
pub(crate) fn serialize_state<T>(term: &Term<T>) -> Vec<u8> {
    let grid = term.grid();
    let mode = *term.mode();
    let mut out = String::new();
    if mode.contains(TermMode::ALT_SCREEN) {
        out.push_str("\x1b[?1049h\x1b[H");
    }
    // Every screen row, blank ones too, so the rows end up where they were.
    let top = grid.topmost_line().0;
    let bottom = grid.screen_lines() as i32 - 1;
    write_lines(grid, top, bottom, &mut out);

    let cursor = &grid.cursor;
    let _ = write!(out, "\x1b[{};{}H", cursor.point.line.0 + 1, cursor.point.column.0 + 1);
    Style::of(&cursor.template).write_sgr(&mut out);
    for &(flag, set, default) in MODES {
        let on = mode.contains(flag);
        if on != default {
            // `h` sets a mode, `l` resets it; `ESC =` and `ESC >` for the keypad.
            let seq = if on {
                set.to_owned()
            } else if set == "\x1b=" {
                "\x1b>".to_owned()
            } else {
                set.replace('h', "l")
            };
            out.push_str(&seq);
        }
    }
    out.into_bytes()
}

/// Feeds saved bytes into a terminal.
pub(crate) fn replay<T: alacritty_terminal::event::EventListener>(term: &mut Term<T>, data: &[u8]) {
    let mut parser: Processor = Processor::new();
    parser.advance(term, data);
}

/// Moves what is on the screen into the history, before ConPTY's clear on
/// start would lose it. An empty screen moves nothing: alacritty's clear
/// would still push a blank line, which then counted as earlier output.
pub(crate) fn screen_to_history<T: alacritty_terminal::event::EventListener>(term: &mut Term<T>) {
    let grid = term.grid();
    let empty = (0..grid.screen_lines()).all(|row| grid[Line(row as i32)].is_clear());
    let clear: &[u8] = if empty { b"\x1b[0m\x1b[H" } else { b"\x1b[0m\x1b[2J\x1b[H" };
    replay(term, clear);
}

/// Takes the old shell's last prompt out of the earlier output when the new
/// shell's first prompt reads the same: nothing was typed at the old one, so
/// keeping it would show the prompt twice, once more after every restart.
///
/// `earlier`: how long the history was when the new shell's screen started
/// under it (see [`screen_to_history`]); `None` once this is settled. The
/// prompt repeats the earlier output when every row down to the cursor's
/// reads as the history's last rows do and nothing is below. `limit`: the
/// most lines the term keeps as history. Returns whether lines were removed.
pub(crate) fn drop_repeated_prompt<T: alacritty_terminal::event::EventListener>(
    term: &mut Term<T>,
    earlier: &mut Option<usize>,
    limit: usize,
) -> bool {
    let Some(history) = *earlier else { return false };
    let grid = term.grid();
    // A full-screen program, or output that scrolled: no first prompt any more.
    if term.mode().contains(TermMode::ALT_SCREEN) || grid.history_size() != history {
        *earlier = None;
        return false;
    }
    let text = |line: i32| -> String {
        let row = &grid[Line(line)];
        (0..grid.columns()).map(|c| row[Column(c)].c).collect::<String>().trim_end().to_owned()
    };
    let cursor = grid.cursor.point.line.0.max(0);
    let rows = cursor + 1;
    // Still being drawn, or more than a prompt.
    if text(cursor).is_empty() || (rows..grid.screen_lines() as i32).any(|r| !grid[Line(r)].is_clear()) {
        return false;
    }
    let prompt: Vec<String> = (0..rows).map(text).collect();
    // Older versions kept every one of them: all that are stacked up go.
    let mut repeats = 0;
    while (repeats + 1) * rows <= history as i32
        && (0..rows).all(|r| text(r - (repeats + 1) * rows) == prompt[r as usize])
    {
        repeats += 1;
    }
    if repeats == 0 {
        return false;
    }
    drop_newest_history(term, (repeats * rows) as usize, limit);
    *earlier = None;
    true
}

/// Removes the `count` newest lines of the history.
fn drop_newest_history<T>(term: &mut Term<T>, count: usize, limit: usize) {
    let grid = term.grid_mut();
    let history = grid.history_size();
    let count = count.min(history) as i32;
    // The older lines move down over them, which leaves them at the top.
    let mut spare = Row::new(grid.columns());
    for line in (-(history as i32) + count..0).rev() {
        let (to, from) = (Line(line), Line(line - count));
        let moved = std::mem::replace(&mut grid[from], spare);
        let dropped = std::mem::replace(&mut grid[to], moved);
        spare = std::mem::replace(&mut grid[from], dropped);
    }
    // Shortening the history takes its oldest lines.
    grid.update_history(history - count as usize);
    grid.update_history(limit);
    term.selection = None;
}

const BANNER_EDGE: &str = "───";

/// Saved scrollback without the `─── restored session from … ───` lines
/// older versions printed under each restored terminal's output, which were
/// saved along with it.
pub(crate) fn without_restore_banners(data: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(data);
    let kept: Vec<&str> = text
        .split("\r\n")
        .filter(|l| {
            let l = strip_sgr(l);
            let l = l.trim();
            !(l.starts_with(&format!("{BANNER_EDGE} restored session from ")) && l.ends_with(BANNER_EDGE))
        })
        .collect();
    kept.join("\r\n").into_bytes()
}

/// Whether saved scrollback holds nothing but a shell prompt, so there's
/// nothing worth bringing back: every non-blank line other than a restore
/// banner reads the same. Older versions saved idle terminals too, as the
/// same prompt again under each restore banner.
pub(crate) fn just_a_prompt(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.split("\r\n").map(strip_sgr).filter(|l| {
        let l = l.trim();
        !l.is_empty() && !(l.starts_with(BANNER_EDGE) && l.ends_with(BANNER_EDGE))
    });
    let Some(first) = lines.next() else { return true };
    lines.all(|l| l.trim_end() == first.trim_end())
}

/// The text of a serialized line, without its color codes (`ESC [ … m`, the
/// only sequences `serialize` writes).
fn strip_sgr(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                chars.by_ref().find(|c| ('\x40'..='\x7e').contains(c));
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;

    fn term(cols: usize, rows: usize) -> Term<VoidListener> {
        Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener)
    }

    fn feed(t: &mut Term<VoidListener>, s: &str) {
        let mut p: Processor = Processor::new();
        p.advance(t, s.as_bytes());
    }

    fn visible_text(t: &Term<VoidListener>) -> Vec<String> {
        let g = t.grid();
        (g.topmost_line().0..=g.bottommost_line().0)
            .map(|l| {
                let row = &g[Line(l)];
                (0..g.columns())
                    .map(|c| &row[Column(c)])
                    .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
                    .map(|c| c.c)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .filter(|s| !s.is_empty())
            .collect()
    }

    #[test]
    fn round_trip_text_and_attributes() {
        let mut a = term(20, 5);
        feed(&mut a, "plain line\r\n\x1b[1;31mbold red\x1b[0m and \x1b[38;2;1;2;3mrgb\x1b[0m\r\n");
        feed(&mut a, "wide: 漢字 ok\r\n");
        for i in 0..10 {
            feed(&mut a, &format!("history {i}\r\n"));
        }
        feed(&mut a, "a very long line that wraps around the edge");

        let data = serialize(&a, 1000).unwrap();
        let mut b = term(20, 5);
        replay(&mut b, &data);
        assert_eq!(visible_text(&a), visible_text(&b));

        // Attributes survive.
        let find = |t: &Term<VoidListener>, needle: char| -> Cell {
            let g = t.grid();
            for l in g.topmost_line().0..=g.bottommost_line().0 {
                for c in 0..g.columns() {
                    let cell = &g[Line(l)][Column(c)];
                    if cell.c == needle {
                        return cell.clone();
                    }
                }
            }
            panic!("{needle} not found");
        };
        let bold = find(&b, 'b');
        assert!(bold.flags.contains(Flags::BOLD));
        assert_eq!(bold.fg, Color::Named(NamedColor::Red));
        let rgb = find(&b, 'g');
        assert!(matches!(rgb.fg, Color::Spec(c) if (c.r, c.g, c.b) == (1, 2, 3)));
    }

    /// Every row of the history and screen, blank ones included.
    fn all_rows(t: &Term<VoidListener>) -> Vec<String> {
        let g = t.grid();
        (g.topmost_line().0..=g.bottommost_line().0)
            .map(|l| (0..g.columns()).map(|c| g[Line(l)][Column(c)].c).collect::<String>().trim_end().to_owned())
            .collect()
    }

    #[test]
    fn state_round_trip_keeps_layout_cursor_and_modes() {
        let mut a = term(12, 5);
        for i in 0..8 {
            feed(&mut a, &format!("line {i}\r\n"));
        }
        // A prompt in the middle of the screen with blank rows under it, a
        // wrapped line, then the cursor moved up into the text.
        feed(&mut a, "\x1b[2J\x1b[H$ ls\r\n\x1b[44mblue\x1b[0m 0123456789wrap\r\n$ ");
        feed(&mut a, "\x1b[?2004h\x1b[?1h\x1b[?1000h\x1b[?1006h\x1b[?25l\x1b[1;33m\x1b[2;3H");

        let data = serialize_state(&a);
        let mut b = term(12, 5);
        replay(&mut b, &data);
        assert_eq!(all_rows(&a), all_rows(&b));
        assert_eq!(b.grid().cursor.point, a.grid().cursor.point);
        assert_eq!(*b.mode(), *a.mode());
        let template = &b.grid().cursor.template;
        assert!(template.flags.contains(Flags::BOLD));
        assert_eq!(template.fg, Color::Named(NamedColor::Yellow));
        // The background reaches past the text only where it was set.
        assert_eq!(b.grid()[Line(1)][Column(0)].bg, Color::Named(NamedColor::Blue));
        // The long line still wraps, so it reflows if the terminal widens.
        assert!(b.grid()[Line(1)][Column(11)].flags.contains(Flags::WRAPLINE));
    }

    #[test]
    fn state_of_the_alternate_screen() {
        let mut a = term(10, 4);
        feed(&mut a, "shell\r\n$ vim\r\n\x1b[?1049h\x1b[H~\r\n~\r\n\x1b[4;1H:wq");
        let data = serialize_state(&a);
        let mut b = term(10, 4);
        replay(&mut b, &data);
        assert!(b.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(all_rows(&b), ["~", "~", "", ":wq"]);
        assert_eq!(b.grid().cursor.point, a.grid().cursor.point);
        // Leaving it goes back to a primary screen (empty: it can't be read).
        feed(&mut b, "\x1b[?1049l");
        assert!(!b.mode().contains(TermMode::ALT_SCREEN));
    }

    #[test]
    fn wrapped_lines_reflow_on_wider_terminal() {
        let mut a = term(10, 3);
        feed(&mut a, "0123456789abcdefghij\r\nnext");
        let data = serialize(&a, 1000).unwrap();
        let mut b = term(40, 3);
        replay(&mut b, &data);
        assert_eq!(visible_text(&b), ["0123456789abcdefghij", "next"]);
    }

    /// What older versions printed under a restored terminal's output.
    fn old_banner(t: &mut Term<VoidListener>) {
        feed(t, "\r\n\x1b[0;2m─── restored session from 2026-11-16 19:27 ───\x1b[0m\r\n");
    }

    #[test]
    fn old_restore_banners_are_dropped() {
        let mut a = term(40, 10);
        feed(&mut a, "before\r\n─── restarted ───");
        old_banner(&mut a);
        feed(&mut a, "after");
        let data = without_restore_banners(&serialize(&a, 100).unwrap());
        let mut b = term(40, 10);
        replay(&mut b, &data);
        assert_eq!(visible_text(&b), ["before", "─── restarted ───", "after"]);
    }

    #[test]
    fn limits_lines_and_skips_alt_screen() {
        let mut a = term(10, 3);
        for i in 0..50 {
            feed(&mut a, &format!("{i}\r\n"));
        }
        let data = serialize(&a, 5).unwrap();
        let s = String::from_utf8(data).unwrap();
        assert!(s.contains("49") && !s.contains("40\r\n"));

        feed(&mut a, "\x1b[?1049h");
        assert!(serialize(&a, 5).is_none());
    }

    #[test]
    fn a_lone_prompt_is_not_worth_restoring() {
        let prompt = "\x1b[1;32mme@host\x1b[0m:\x1b[1;34m~/my proj\x1b[0m$ ";
        assert!(just_a_prompt(b""));
        let mut a = term(40, 10);
        feed(&mut a, prompt);
        let idle = serialize(&a, 100).unwrap();
        assert!(just_a_prompt(&idle));

        // What older versions saved after restoring that: the prompt again
        // under a banner, any number of times.
        let mut b = term(40, 10);
        replay(&mut b, &idle);
        old_banner(&mut b);
        feed(&mut b, prompt);
        let again = serialize(&b, 100).unwrap();
        assert!(String::from_utf8_lossy(&again).contains("restored session"));
        assert!(just_a_prompt(&again));

        // A command that ran leaves lines of its own.
        feed(&mut b, "ls\r\nCargo.toml\r\n");
        feed(&mut b, prompt);
        assert!(!just_a_prompt(&serialize(&b, 100).unwrap()));
        let mut c = term(40, 10);
        feed(&mut c, "first line of output\r\n");
        feed(&mut c, prompt);
        assert!(!just_a_prompt(&serialize(&c, 100).unwrap()));
    }

    /// A restored terminal as a shell on Windows starts in it: the saved
    /// output in the history, the new shell's output from the top of the screen.
    fn restarted(saved: &str, new: &str) -> (Term<VoidListener>, Option<usize>) {
        let mut t = term(30, 8);
        feed(&mut t, saved);
        let saved = serialize(&t, 1000).unwrap();
        let mut t = term(30, 8);
        replay(&mut t, &saved);
        screen_to_history(&mut t);
        let earlier = Some(t.grid().history_size());
        feed(&mut t, new);
        (t, earlier)
    }

    const PROMPT: &str = "\r\n\x1b[32mme@host\x1b[0m ~/proj\r\n$ ";

    #[test]
    fn a_prompt_nothing_was_typed_at_is_not_shown_twice() {
        let old = format!("{PROMPT}ls\r\na b\r\n{PROMPT}");
        let (mut t, mut earlier) = restarted(&old, PROMPT);
        assert!(drop_repeated_prompt(&mut t, &mut earlier, 100));
        assert_eq!(earlier, None);
        assert_eq!(all_rows(&t)[..6], ["", "me@host ~/proj", "$ ls", "a b", "", "me@host ~/proj"]);
        assert_eq!(visible_text(&t), ["me@host ~/proj", "$ ls", "a b", "me@host ~/proj", "$"]);
        assert_eq!(t.grid().history_size(), 4);
        // The history still grows to its limit.
        for i in 0..200 {
            feed(&mut t, &format!("{i}\r\n"));
        }
        assert_eq!(t.grid().history_size(), 100);

        // Every prompt an older version stacked up goes.
        let (mut t, mut earlier) = restarted(&format!("{old}\r\n{PROMPT}\r\n{PROMPT}"), PROMPT);
        assert!(drop_repeated_prompt(&mut t, &mut earlier, 100));
        assert_eq!(visible_text(&t), ["me@host ~/proj", "$ ls", "a b", "me@host ~/proj", "$"]);
    }

    #[test]
    fn a_prompt_that_differs_stays() {
        let old = format!("{PROMPT}ls\r\na b\r\n{PROMPT}");
        let kept = |t: &Term<VoidListener>| visible_text(t).iter().filter(|l| l.starts_with('$')).count();

        // Something was typed at the old prompt.
        let (mut t, mut earlier) = restarted(&format!("{old}git pu"), PROMPT);
        assert!(!drop_repeated_prompt(&mut t, &mut earlier, 100));
        assert_eq!(kept(&t), 3);
        // Not for good: the new prompt may still be on its way.
        assert!(earlier.is_some());

        // The new prompt is half drawn, then whole.
        let (mut t, mut earlier) = restarted(&old, "\r\nme@host ~/proj");
        assert!(!drop_repeated_prompt(&mut t, &mut earlier, 100));
        feed(&mut t, "\r\n$ ");
        assert!(drop_repeated_prompt(&mut t, &mut earlier, 100));
        assert_eq!(kept(&t), 2);

        // The new shell said something first.
        let (mut t, mut earlier) = restarted(&old, &format!("welcome{PROMPT}"));
        assert!(!drop_repeated_prompt(&mut t, &mut earlier, 100));
        assert_eq!(kept(&t), 3);

        // Output that scrolled settles it.
        let (mut t, mut earlier) = restarted(&old, PROMPT);
        feed(&mut t, &"x\r\n".repeat(10));
        assert!(!drop_repeated_prompt(&mut t, &mut earlier, 100));
        assert_eq!(earlier, None);
    }

    #[test]
    fn an_empty_screen_adds_nothing_to_the_history() {
        let mut t = term(20, 5);
        feed(&mut t, "\r\n\r\n");
        screen_to_history(&mut t);
        assert_eq!(t.grid().history_size(), 0);
        assert_eq!((t.grid().cursor.point.line, t.grid().cursor.point.column), (Line(0), Column(0)));

        feed(&mut t, "a\r\nb\r\n");
        screen_to_history(&mut t);
        assert_eq!(t.grid().history_size(), 2);
        assert_eq!(visible_text(&t), ["a", "b"]);
    }
}
