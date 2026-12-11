//! Changes a language server hands out: a symbol renamed everywhere, a file
//! formatted. In a file open in the built-in editor they are made to its
//! text, as one step to undo, and saved when the user saves; in any other
//! file they are written to disk.

use std::sync::Arc;

use iced::Task;
use iced::widget::text_editor::{Action, Cursor, Edit, Position};
use termroost_core::Machine;
use termroost_core::lsp::client::{Encoding, FileEdits, TextEdit, WorkspaceEdit, apply_edits, path_key};

use super::code::Content;
use super::history::Snapshot;
use super::{DocId, DocKind, EditorMsg};
use crate::app::{App, Message};

/// The place in `content` a server calls `line`, `character`: past the
/// last line is the end of the text.
fn position(content: &Content, line: u32, character: u32, encoding: Encoding) -> Position {
    let last = content.line_count().saturating_sub(1);
    let (line, character) = if line as usize > last { (last, u32::MAX) } else { (line as usize, character) };
    let text = content.line(line).map(|l| l.text.into_owned()).unwrap_or_default();
    Position { line, column: encoding.column(&text, character) }
}

pub(super) enum Caret {
    Keep,
    /// Place the caret after the primary edit, or at the first snippet placeholder.
    Complete(Option<(usize, usize)>),
}

/// Character offset in the text inserted at `from`, in editor coordinates.
fn in_insert(from: Position, inserted: &str, offset: usize) -> Position {
    let bytes = inserted.char_indices().nth(offset).map_or(inserted.len(), |(i, _)| i);
    let prefix = &inserted[..bytes];
    match prefix.rsplit_once('\n') {
        None => Position { column: from.column + bytes, ..from },
        Some((_, last)) => {
            Position { line: from.line + prefix.bytes().filter(|&b| b == b'\n').count(), column: last.len() }
        }
    }
}

/// For a completion the first edit inserts the selected item. Keep the caret
/// at its end as earlier edits (typically imports) move it down the file.
fn apply(content: &mut Content, edits: &[TextEdit], encoding: Encoding, policy: Caret) -> bool {
    let key = |p: &Position| (p.line, p.column);
    let mut spans: Vec<_> = edits
        .iter()
        .enumerate()
        .map(|(index, edit)| {
            let from = position(content, edit.range.start.line, edit.range.start.character, encoding);
            let to = position(content, edit.range.end.line, edit.range.end.character, encoding);
            let (from, to) = if key(&to) < key(&from) { (to, from) } else { (from, to) };
            (from, to, edit.new_text.as_str(), index)
        })
        // One that changes nothing isn't one.
        .filter(|(from, to, new_text, _)| key(from) != key(to) || !new_text.is_empty())
        .collect();
    if spans.is_empty() {
        return false;
    }
    // From the end of the text up, so the places of those still to make
    // stay what the server counted. Those at one place: the last listed
    // first, which leaves them in the order listed.
    spans.reverse();
    spans.sort_by_key(|(from, ..)| std::cmp::Reverse(key(from)));
    let before = content.cursor().position;
    let mut made_up_to: Option<Position> = None;
    let mut caret: Option<Cursor> = None;
    for (from, to, new_text, index) in spans {
        // Edits of one change don't overlap; one that does is left out.
        if made_up_to.is_some_and(|start| key(&to) > key(&start)) {
            continue;
        }
        made_up_to = Some(from);
        content.move_to(Cursor { position: to, selection: Some(from) });
        if new_text.is_empty() {
            content.perform(Action::Edit(Edit::Delete));
        } else {
            content.perform(Action::Edit(Edit::Paste(Arc::new(new_text.to_owned()))));
        }
        if let Caret::Complete(placeholder) = policy {
            let end = content.cursor().position;
            if index == 0 {
                caret = Some(match placeholder {
                    Some((a, b)) => Cursor {
                        position: in_insert(from, new_text, b),
                        selection: (a != b).then(|| in_insert(from, new_text, a)),
                    },
                    None => Cursor { position: end, selection: None },
                });
            } else if let Some(cursor) = &mut caret {
                for at in std::iter::once(&mut cursor.position).chain(cursor.selection.as_mut()) {
                    if at.line == to.line {
                        at.column = end.column + at.column.saturating_sub(to.column);
                    }
                    at.line = end.line + at.line.saturating_sub(to.line);
                }
            }
        }
    }
    if let Some(caret) = caret {
        content.move_to(caret);
        return true;
    }
    // The cursor back to its line, as near as that still goes.
    let line = before.line.min(content.line_count().saturating_sub(1));
    let text = content.line(line).map(|l| l.text.into_owned()).unwrap_or_default();
    let mut column = before.column.min(text.len());
    while !text.is_char_boundary(column) {
        column -= 1;
    }
    content.set_cursor(Position { line, column });
    true
}

/// Makes `edits` to the files that aren't open, on `machine`'s disk. Returns
/// how many changed, and why each of the others didn't.
fn rewrite(machine: &Machine, files: Vec<FileEdits>, encoding: Encoding) -> (usize, Vec<String>) {
    let mut changed = 0;
    let mut failed = Vec::new();
    for file in files {
        let name = file.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let result = machine
            .read_file(&file.path, super::text::MAX_SIZE)
            .map_err(|e| e.to_string())
            .and_then(|(_, bytes)| String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text".to_owned()))
            .and_then(|text| {
                let new = apply_edits(&text, &file.edits, encoding);
                if new == text {
                    return Ok(false);
                }
                machine.write_file(&file.path, new.as_bytes()).map(|_| true).map_err(|e| e.to_string())
            });
        match result {
            Ok(true) => changed += 1,
            Ok(false) => {}
            Err(why) => failed.push(format!("{name}: {why}")),
        }
    }
    (changed, failed)
}

/// "3 files", "1 file".
fn files(n: usize) -> String {
    if n == 1 { "1 file".to_owned() } else { format!("{n} files") }
}

impl App {
    /// Makes a server's `edits` to the text of an open file, as one step
    /// to undo. Whether anything changed.
    pub(super) fn edit_doc(&mut self, id: DocId, edits: &[TextEdit], encoding: Encoding, caret: Caret) -> bool {
        let version = self.next_version();
        let Some(doc) = self.text_mut(id) else { return false };
        let before = Snapshot::of(&doc.content, doc.version);
        if !apply(&mut doc.content, edits, encoding, caret) {
            return false;
        }
        doc.history.push(before);
        doc.history.close_step();
        doc.version = version;
        true
    }

    /// Makes the changes a rename asked of file `asked` comes to: in the
    /// files open in the built-in editor to their text, in the others on
    /// disk, on a thread. What came of it is said under the text.
    pub(super) fn rename_in_files(&mut self, asked: DocId, changes: WorkspaceEdit) -> Task<Message> {
        let WorkspaceEdit { files: changes, encoding, more } = changes;
        // The files are on the computer the file asked about is on.
        let machine = self.doc_machine(asked);
        let mut tasks = Vec::new();
        let mut on_disk = Vec::new();
        let mut in_editor = 0;
        for file in changes {
            let key = path_key(&file.path);
            let open: Vec<DocId> = self
                .editors
                .iter()
                .filter(|(tab, _)| self.core.tab_machine(**tab) == machine)
                .flat_map(|(_, f)| &f.open)
                .filter(|d| matches!(d.kind, DocKind::Text(_)) && path_key(&d.path) == key)
                .map(|d| d.id)
                .collect();
            if open.is_empty() {
                on_disk.push(file);
                continue;
            }
            in_editor += 1;
            for id in open {
                if self.edit_doc(id, &file.edits, encoding, Caret::Keep) {
                    tasks.push(self.text_changed(id));
                }
            }
        }
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(rewrite(&machine, on_disk, encoding));
        });
        tasks.push(Task::perform(async move { rx.recv().await.unwrap_or_default() }, move |(written, failed)| {
            let mut said = match (in_editor, written) {
                (0, 0) => "Nothing to rename.".to_owned(),
                (open, 0) => format!("Renamed in {}; not saved yet.", files(open)),
                (0, written) => format!("Renamed in {}.", files(written)),
                (open, written) => format!("Renamed in {}; the {open} open here not saved yet.", files(open + written)),
            };
            if !failed.is_empty() {
                said.push_str(&format!(" Not changed: {}.", failed.join("; ")));
            }
            if more {
                said.push_str(" Files it would rename were left as they are.");
            }
            Message::Editor(EditorMsg::Said(asked, said))
        }));
        Task::batch(tasks)
    }
}

#[cfg(test)]
mod tests {
    use termroost_core::lsp::client::{Pos, Range};

    use super::*;

    fn edit(from: (u32, u32), to: (u32, u32), new_text: &str) -> TextEdit {
        let pos = |(line, character)| Pos { line, character };
        TextEdit { range: Range { start: pos(from), end: pos(to) }, new_text: new_text.into() }
    }

    fn text(content: &Content) -> String {
        content.lines().map(|line| line.text.into_owned()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn edits_are_made_as_the_text_tool_makes_them() {
        // The same edits, to the same text, give what `apply_edits` gives:
        // that one is what files on disk get.
        let original = "fn main() {\n    let é = 1;\n    let y = é;\n}\n";
        let cases: Vec<Vec<TextEdit>> = vec![
            vec![edit((1, 8), (1, 9), "count"), edit((2, 12), (2, 13), "count")],
            vec![edit((2, 12), (2, 13), "count"), edit((1, 8), (1, 9), "count")],
            vec![edit((0, 0), (0, 0), "// top\n"), edit((4, 0), (4, 0), "// end\n")],
            vec![edit((0, 11), (3, 0), " ")],
            vec![edit((1, 0), (2, 0), "")],
            vec![edit((0, 0), (0, 0), "a"), edit((0, 0), (0, 0), "b")],
            vec![edit((0, 0), (99, 0), "all new\n")],
            vec![edit((9, 9), (9, 9), "past the end")],
            vec![],
            vec![edit((1, 4), (1, 4), "")],
        ];
        for edits in cases {
            for encoding in [Encoding::Utf16, Encoding::Utf8] {
                let mut content = Content::with_text(original);
                let changed = apply(&mut content, &edits, encoding, Caret::Keep);
                let expected = apply_edits(original, &edits, encoding);
                assert_eq!(text(&content), expected, "{edits:?} {encoding:?}");
                assert_eq!(changed, expected != original, "{edits:?}");
                assert!(!content.has_selection(), "nothing stays selected");
            }
        }
    }

    #[test]
    fn the_cursor_stays_on_its_line() {
        let mut content = Content::with_text("fn a() {}\nfn main() {a();}\n");
        content.set_cursor(Position { line: 1, column: 11 });
        assert!(apply(&mut content, &[edit((1, 11), (1, 15), "\n    a();\n")], Encoding::Utf8, Caret::Keep));
        assert_eq!(text(&content), "fn a() {}\nfn main() {\n    a();\n}\n");
        assert_eq!(content.cursor().position, Position { line: 1, column: 11 });
        // A line that got shorter: at its end.
        content.set_cursor(Position { line: 2, column: 8 });
        assert!(apply(&mut content, &[edit((2, 0), (2, 8), "a")], Encoding::Utf8, Caret::Keep));
        assert_eq!(content.cursor().position, Position { line: 2, column: 1 });
    }

    #[test]
    fn files_that_are_not_open_are_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, gone) = (dir.path().join("a.rs"), dir.path().join("b.bin"), dir.path().join("gone.rs"));
        std::fs::write(&a, "let x = 1;\r\nx\r\n").unwrap();
        std::fs::write(&b, [0xff, 0xfe, 0x00]).unwrap();
        let rename =
            |path: &std::path::Path| FileEdits { path: path.to_path_buf(), edits: vec![edit((0, 4), (0, 5), "count")] };
        let (changed, failed) = rewrite(&Machine::Local, vec![rename(&a), rename(&b), rename(&gone)], Encoding::Utf16);
        assert_eq!(changed, 1);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "let count = 1;\r\nx\r\n", "its line endings stay");
        assert_eq!(failed.len(), 2, "{failed:?}");
        assert!(failed[0].starts_with("b.bin: it is not UTF-8 text"), "{failed:?}");
        assert_eq!(std::fs::read(&b).unwrap(), [0xff, 0xfe, 0x00], "left as it was");
        assert_eq!(files(1), "1 file");
        assert_eq!(files(3), "3 files");
    }
}
