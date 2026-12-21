//! What a following terminal shows, drawn for its width.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::transcript::{Item, Line, counted};

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const NAME: &str = "\x1b[1;34m";
/// Clears the screen and the history.
const CLEAR: &str = "\x1b[0m\x1b[2J\x1b[3J\x1b[H";
/// Narrower terminals get lines of this width, which they wrap themselves.
const MIN_WIDTH: usize = 20;

/// Everything shown so far, to be drawn again when the width changes: the
/// terminal by itself would break lines within words.
#[derive(Default)]
pub(super) struct Page {
    /// With the sub-agent each is of: its place in the view's list, and name.
    items: Vec<(usize, String, Item)>,
    /// How many are drawn, for which width.
    drawn: (usize, usize),
}

impl Page {
    pub fn add(&mut self, who: usize, name: &str, item: Item) {
        self.items.push((who, name.to_owned(), item));
    }

    /// What to print to bring a terminal `cols` wide up to date.
    pub fn draw(&mut self, cols: usize) -> String {
        let (from, width) = self.drawn;
        self.drawn = (self.items.len(), cols);
        let mut out = String::new();
        let from = if width == cols {
            from
        } else {
            if from > 0 {
                out.push_str(CLEAR);
            }
            0
        };
        for at in from..self.items.len() {
            self.draw_item(at, cols.max(MIN_WIDTH), &mut out);
        }
        out
    }

    /// Each item leaves the cursor below a blank line, where the next one
    /// starts.
    fn draw_item(&self, at: usize, width: usize, out: &mut String) {
        let (who, name, item) = &self.items[at];
        let before = at.checked_sub(1).map(|i| &self.items[i]);
        if before.is_none_or(|(last, ..)| last != who) {
            line(out, &format!("{NAME}── {} ──{RESET}", shortened(name, width.saturating_sub(6))));
            line(out, "");
        }
        match item {
            Item::Told(lines) => body(out, lines, "> ", width),
            Item::Said(text) => said(out, "", text, width),
            Item::Report(text) => said(out, "Report", text, width),
            Item::Called { tool, about, body: below, .. } => {
                let head = format!("{tool} {about}");
                for (i, text) in wrap(head.trim_end(), width - 2).into_iter().enumerate() {
                    match (i, text.strip_prefix(tool.as_str())) {
                        (0, Some(about)) => line(out, &format!("{GREEN}●{RESET} {BOLD}{tool}{RESET}{about}")),
                        (0, None) => line(out, &format!("{GREEN}●{RESET} {text}")),
                        _ => line(out, &format!("  {text}")),
                    }
                }
                body(out, below, "  ", width);
            }
            Item::Answered { call, to, lines, failed } => {
                let follows = matches!(before, Some((_, _, Item::Called { call: last, .. })) if last == call);
                if follows {
                    // Right below its call, on the blank line.
                    out.push_str("\x1b[A");
                } else {
                    for text in wrap(to, width - 2) {
                        line(out, &format!("{DIM}  {text}{RESET}"));
                    }
                }
                let color = if *failed { RED } else { DIM };
                let mut mark = "  ⎿ ";
                for l in lines {
                    // What a program printed is to glance at; an error, to read.
                    let l = shown(l);
                    let l = if *failed { wrap(&l, width - 4) } else { vec![shortened(&l, width - 4)] };
                    for text in l {
                        line(out, &format!("{DIM}{mark}{RESET}{color}{text}{RESET}"));
                        mark = "    ";
                    }
                }
            }
        }
        line(out, "");
    }
}

/// Text the sub-agent wrote, under `title` if it has one.
fn said(out: &mut String, title: &str, text: &str, width: usize) {
    let mut mark = "● ";
    if !title.is_empty() {
        line(out, &format!("{mark}{BOLD}{title}{RESET}"));
        mark = "  ";
    }
    for l in text.lines() {
        for l in wrap(l, width - 2) {
            line(out, &format!("{mark}{l}"));
            mark = "  ";
        }
    }
}

fn body(out: &mut String, lines: &[Line], indent: &str, width: usize) {
    for l in lines {
        let (color, mark) = match l {
            Line::Plain(_) | Line::LeftOut(_) => (DIM, ""),
            Line::Added(_) => (GREEN, "+ "),
            Line::Removed(_) => (RED, "- "),
        };
        for text in wrap(&shown(l), width - indent.len() - mark.len()) {
            line(out, &format!("{color}{indent}{mark}{text}{RESET}"));
        }
    }
}

fn shown(l: &Line) -> String {
    match l {
        Line::Plain(text) | Line::Added(text) | Line::Removed(text) => text.clone(),
        Line::LeftOut(n) => format!("… {} more", counted(*n, "line")),
    }
}

fn line(out: &mut String, text: &str) {
    out.push_str(text);
    out.push_str("\r\n");
}

fn shortened(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    for c in text.chars() {
        if out.width() + c.width().unwrap_or(0) + 1 > width {
            break;
        }
        out.push(c);
    }
    format!("{}…", out.trim_end())
}

/// `text`, one line, broken between words to fit `width`; a word longer
/// than that is cut. The lines after the first are indented as it is.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    if text.width() <= width {
        return vec![text.to_owned()];
    }
    let words = text.trim_start_matches(' ');
    let indent = text.len() - words.len();
    let indent = if indent > width / 2 { 0 } else { indent };
    let start = " ".repeat(indent);
    let mut out = Vec::new();
    let (mut now, mut used) = (start.clone(), indent);
    let mut first = true;
    for word in words.split(' ') {
        let wide = word.width();
        let gap = usize::from(!first);
        if used + gap + wide <= width {
            now.push_str(&" ".repeat(gap));
            now.push_str(word);
            used += gap + wide;
            first = false;
            continue;
        }
        if !first {
            out.push(std::mem::replace(&mut now, start.clone()));
            used = indent;
        }
        for c in word.chars() {
            let wide = c.width().unwrap_or(0);
            if used + wide > width && used > indent {
                out.push(std::mem::replace(&mut now, start.clone()));
                used = indent;
            }
            now.push(c);
            used += wide;
        }
        first = false;
    }
    out.push(now);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_break_between_words() {
        assert_eq!(wrap("one two three", 8), ["one two", "three"]);
        assert_eq!(wrap("one", 8), ["one"]);
        assert_eq!(wrap("", 8), [""]);
        assert_eq!(wrap("  - one two three", 9), ["  - one", "  two", "  three"]);
        assert_eq!(wrap("a verylongword b", 6), ["a", "verylo", "ngword", "b"]);
        assert_eq!(wrap("日本語日本語", 5), ["日本", "語日", "本語"]);
        assert_eq!(wrap("a  b", 3), ["a ", "b"]);
    }

    fn plain(text: &str) -> String {
        let mut text = text.to_owned();
        for code in [CLEAR, RESET, BOLD, DIM, RED, GREEN, NAME] {
            text = text.replace(code, "");
        }
        text.replace("\r\n", "\n")
    }

    fn called(call: &str, about: &str) -> Item {
        let body = vec![Line::Plain("cargo test".into())];
        Item::Called { call: call.into(), tool: "Bash".into(), about: about.into(), body }
    }

    fn answered(call: &str, to: &str) -> Item {
        Item::Answered { call: call.into(), to: to.into(), lines: vec![Line::Plain("ok".into())], failed: false }
    }

    #[test]
    fn answers_go_with_their_calls() {
        let mut page = Page::default();
        page.add(0, "Fix the login", Item::Told(vec![Line::Plain("Fix it".into()), Line::LeftOut(3)]));
        page.add(0, "Fix the login", called("1", "Run the tests"));
        assert_eq!(
            plain(&page.draw(40)),
            "── Fix the login ──\n\n> Fix it\n> … 3 lines more\n\n● Bash Run the tests\n  cargo test\n\n"
        );
        assert_eq!(page.draw(40), "", "nothing new");
        page.add(0, "Fix the login", answered("1", "Bash Run the tests"));
        assert_eq!(plain(&page.draw(40)), "\x1b[A  ⎿ ok\n\n");
        // One that comes later says what it answers, and who speaks is said
        // as that changes.
        page.add(0, "Fix the login", called("2", "Build"));
        page.add(1, "Review", Item::Said("Looks good".into()));
        page.add(0, "Fix the login", answered("2", "Bash Build"));
        assert_eq!(
            plain(&page.draw(40)),
            "● Bash Build\n  cargo test\n\n── Review ──\n\n● Looks good\n\n── Fix the login ──\n\n  Bash Build\n  ⎿ ok\n\n"
        );
    }

    #[test]
    fn only_errors_show_long_lines_whole() {
        let drawn = |failed| {
            let mut page = Page::default();
            let lines = vec![Line::Plain("a line that is too long".into())];
            page.add(0, "Fix", Item::Answered { call: "1".into(), to: "Bash".into(), lines, failed });
            plain(&page.draw(20))
        };
        assert_eq!(drawn(false), "── Fix ──\n\n  Bash\n  ⎿ a line that is…\n\n");
        assert_eq!(drawn(true), "── Fix ──\n\n  Bash\n  ⎿ a line that is\n    too long\n\n");
    }

    #[test]
    fn another_width_draws_all_of_it_again() {
        let mut page = Page::default();
        page.add(0, "Fix", Item::Said("one two three four five six".into()));
        assert_eq!(plain(&page.draw(40)), "── Fix ──\n\n● one two three four five six\n\n");
        let narrow = page.draw(20);
        assert!(narrow.starts_with(CLEAR));
        assert_eq!(plain(&narrow), "── Fix ──\n\n● one two three four\n  five six\n\n");
        assert_eq!(page.draw(20), "");
    }
}
