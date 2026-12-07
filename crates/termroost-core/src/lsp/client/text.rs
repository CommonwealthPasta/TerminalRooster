//! Places in a text as language servers name them, and the changes to a
//! text they hand out.
//!
//! A server counts a line's characters in UTF-16 units unless it agreed to
//! count bytes ([`Encoding`]); an editor counts bytes. Converting needs the
//! line's text.

use serde_json::Value;

/// What a server counts along a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    /// Bytes of UTF-8, as editors here do.
    Utf8,
    /// UTF-16 code units, the protocol's default.
    #[default]
    Utf16,
}

impl Encoding {
    /// The byte in `line` (without its line break) that `character` of a
    /// server's is at; the end of the line for what is past it, and the
    /// start of a character for what is inside one.
    pub fn column(self, line: &str, character: u32) -> usize {
        let character = character as usize;
        let mut column = match self {
            Encoding::Utf8 => character.min(line.len()),
            Encoding::Utf16 => {
                let mut units = 0;
                let mut at = line.len();
                for (byte, c) in line.char_indices() {
                    if units >= character {
                        at = byte;
                        break;
                    }
                    units += c.len_utf16();
                }
                at
            }
        };
        while !line.is_char_boundary(column) {
            column -= 1;
        }
        column
    }

    /// What a server calls byte `column` of `line`.
    pub fn character(self, line: &str, column: usize) -> u32 {
        let mut column = column.min(line.len());
        while !line.is_char_boundary(column) {
            column -= 1;
        }
        match self {
            Encoding::Utf8 => column as u32,
            Encoding::Utf16 => line[..column].chars().map(char::len_utf16).sum::<usize>() as u32,
        }
    }

    /// The name the protocol has for it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16 => "utf-16",
        }
    }
}

/// A place in a text, as a server counts ([`Encoding::column`] makes its
/// `character` a byte).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    /// From 0.
    pub line: u32,
    pub character: u32,
}

impl Pos {
    pub(super) fn of(value: &Value) -> Option<Pos> {
        let number = |key: &str| value.get(key)?.as_u64().and_then(|n| u32::try_from(n).ok());
        Some(Pos { line: number("line")?, character: number("character")? })
    }
}

/// From a place up to, not including, another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Range {
    pub start: Pos,
    pub end: Pos,
}

impl Range {
    pub(super) fn of(value: &Value) -> Option<Range> {
        Some(Range { start: Pos::of(value.get("start")?)?, end: Pos::of(value.get("end")?)? })
    }
}

/// A change to a text: what is in `range` becomes `new_text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

impl TextEdit {
    pub(super) fn of(value: &Value) -> Option<TextEdit> {
        let new_text = value.get("newText")?.as_str()?.replace("\r\n", "\n");
        Some(TextEdit { range: Range::of(value.get("range")?)?, new_text })
    }

    pub(super) fn list(value: &Value) -> Vec<TextEdit> {
        value.as_array().map(|edits| edits.iter().filter_map(TextEdit::of).collect()).unwrap_or_default()
    }
}

/// Where each line of `text` starts, and where its text ends (before its
/// line break).
fn lines_of(text: &str) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (at, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            let end = if at > start && text.as_bytes()[at - 1] == b'\r' { at - 1 } else { at };
            lines.push((start, end));
            start = at + 1;
        }
    }
    lines.push((start, text.len()));
    lines
}

/// `text` with `edits` made to it, which a server counted in `encoding`.
/// New lines end as the text's first line does.
pub fn apply_edits(text: &str, edits: &[TextEdit], encoding: Encoding) -> String {
    let lines = lines_of(text);
    let offset = |pos: Pos| match lines.get(pos.line as usize) {
        Some(&(start, end)) => start + encoding.column(&text[start..end], pos.character),
        // Past the last line: the end of the text.
        None => text.len(),
    };
    let crlf = lines.first().is_some_and(|&(_, end)| text[end..].starts_with("\r\n"));
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|edit| {
            let (from, to) = (offset(edit.range.start), offset(edit.range.end));
            (from.min(to), from.max(to), edit.new_text.as_str())
        })
        .collect();
    // In order, those at one place as the server listed them.
    spans.sort_by_key(|&(from, ..)| from);
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (from, to, new_text) in spans {
        // Edits of one change don't overlap; one that does is left out.
        if from < done {
            continue;
        }
        out.push_str(&text[done..from]);
        if crlf {
            out.push_str(&new_text.replace('\n', "\r\n"));
        } else {
            out.push_str(new_text);
        }
        done = to;
    }
    out.push_str(&text[done..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(line: u32, character: u32) -> Pos {
        Pos { line, character }
    }

    fn edit(from: (u32, u32), to: (u32, u32), new_text: &str) -> TextEdit {
        TextEdit { range: Range { start: pos(from.0, from.1), end: pos(to.0, to.1) }, new_text: new_text.into() }
    }

    #[test]
    fn characters_are_counted_as_the_server_does() {
        // é is 2 bytes and 1 unit; 😀 is 4 bytes and 2 units.
        let line = "é😀x";
        assert_eq!(Encoding::Utf16.column(line, 0), 0);
        assert_eq!(Encoding::Utf16.column(line, 1), 2);
        assert_eq!(Encoding::Utf16.column(line, 3), 6);
        assert_eq!(Encoding::Utf16.column(line, 4), 7);
        assert_eq!(Encoding::Utf16.column(line, 99), 7, "past the end");
        assert_eq!(Encoding::Utf16.column(line, 2), 6, "inside 😀: after it, the next place there is");
        assert_eq!(Encoding::Utf8.column(line, 2), 2);
        assert_eq!(Encoding::Utf8.column(line, 1), 0, "inside é: before it");
        assert_eq!(Encoding::Utf8.column(line, 99), 7);
        for column in [0, 2, 6, 7] {
            for encoding in [Encoding::Utf8, Encoding::Utf16] {
                assert_eq!(encoding.column(line, encoding.character(line, column)), column, "{encoding:?} {column}");
            }
        }
        assert_eq!(Encoding::Utf16.character(line, 6), 3);
        assert_eq!(Encoding::Utf8.character(line, 6), 6);
    }

    #[test]
    fn edits_are_made_whatever_their_order() {
        let text = "fn main() {\n    let x = 1;\n}\n";
        let edits = [edit((1, 8), (1, 9), "count"), edit((0, 3), (0, 7), "start"), edit((2, 1), (2, 1), "\n// end")];
        assert_eq!(apply_edits(text, &edits, Encoding::Utf16), "fn start() {\n    let count = 1;\n}\n// end\n");
        assert_eq!(apply_edits(text, &[], Encoding::Utf16), text);
        // Two at one place go in as listed.
        let both = [edit((0, 0), (0, 0), "a"), edit((0, 0), (0, 0), "b")];
        assert_eq!(apply_edits("x", &both, Encoding::Utf8), "abx");
    }

    #[test]
    fn edits_reach_across_lines_and_past_the_end() {
        let text = "one\ntwo\nthree";
        assert_eq!(apply_edits(text, &[edit((0, 3), (2, 0), " ")], Encoding::Utf8), "one three");
        assert_eq!(apply_edits(text, &[edit((3, 0), (3, 0), "\nfour")], Encoding::Utf8), "one\ntwo\nthree\nfour");
        assert_eq!(apply_edits(text, &[edit((0, 0), (9, 9), "all")], Encoding::Utf8), "all", "a whole file");
        assert_eq!(apply_edits(text, &[edit((1, 99), (1, 99), "!")], Encoding::Utf8), "one\ntwo!\nthree");
    }

    #[test]
    fn new_lines_end_as_the_files_do() {
        let text = "a\r\nb\r\n";
        let edits = [edit((1, 0), (1, 1), "x\ny")];
        assert_eq!(apply_edits(text, &edits, Encoding::Utf16), "a\r\nx\r\ny\r\n");
        // A place past the text of a line is its end, before the line break.
        assert_eq!(apply_edits(text, &[edit((0, 9), (0, 9), "!")], Encoding::Utf16), "a!\r\nb\r\n");
    }

    #[test]
    fn characters_of_edits_are_the_servers() {
        let text = "let é = 1;\n";
        let edits = [edit((0, 4), (0, 5), "e")];
        assert_eq!(apply_edits(text, &edits, Encoding::Utf16), "let e = 1;\n");
        let bytes = [edit((0, 4), (0, 6), "e")];
        assert_eq!(apply_edits(text, &bytes, Encoding::Utf8), "let e = 1;\n");
    }

    #[test]
    fn edits_are_read_from_what_servers_send() {
        let sent = serde_json::json!([
            { "range": { "start": { "line": 1, "character": 2 }, "end": { "line": 1, "character": 4 } }, "newText": "a\r\nb" },
            { "range": { "start": { "line": 0 } }, "newText": "broken" },
        ]);
        assert_eq!(TextEdit::list(&sent), [edit((1, 2), (1, 4), "a\nb")]);
        assert_eq!(TextEdit::list(&Value::Null), []);
    }
}
