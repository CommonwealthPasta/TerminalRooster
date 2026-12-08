//! Usages: what refers to a name, as a language server finds it. Neovim
//! asks (`grr`, or "Show usages" in its right-click menu) and shows them
//! itself, in a list or a popup, or hands them to Terminal Rooster for its
//! right panel (see `nvim/usages.lua`).
//!
//! For the panel, the Neovim of a file is started with [`FILE_ENV`] naming
//! a file of its own. It writes the usages there and sets the terminal's
//! user variable [`USER_VAR`], which arrives as
//! [`Event::UsagesListed`](crate::Event::UsagesListed). The panel asks
//! Neovim for a usage by its number ([`go_to_keys`]).
//!
//! An editor of Terminal Rooster's own asks the server itself (see
//! [`client`](super::client)), which answers with places: [`of_places`]
//! reads the line of each, to list them the way Neovim's are.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::client::{Location, path_key};

/// Names the file Neovim writes the usages for the panel to.
pub const FILE_ENV: &str = "TERMINALROOSTER_USAGES";

/// The user variable Neovim sets (`OSC 1337 ; SetUserVar`) once it wrote them.
pub(crate) const USER_VAR: &str = "terminalrooster_usages";

/// Where Neovim shows usages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// Neovim's list below the file (its quickfix list).
    #[default]
    List,
    /// A popup at the cursor, in Neovim.
    Popup,
    /// Terminal Rooster's right panel.
    Panel,
}

impl View {
    pub const ALL: [View; 3] = [View::List, View::Popup, View::Panel];
}

/// The usages of a name, as Neovim listed them.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Usages {
    /// The name asked about.
    pub symbol: String,
    /// In Neovim's order: file by file, down each file.
    pub usages: Vec<Usage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Usage {
    pub path: PathBuf,
    /// From 1.
    pub line: u32,
    /// The line, without its indent and cut short.
    pub text: String,
    /// Where the name is in `text`, in bytes.
    #[serde(default)]
    name: Option<(usize, usize)>,
}

impl Usage {
    /// `text` in three: before the name, the name, and after it. Nothing
    /// is the name when Neovim didn't say where it is.
    pub fn around_name(&self) -> (&str, &str, &str) {
        let whole = (self.text.as_str(), "", "");
        let Some((from, to)) = self.name else { return whole };
        match (self.text.get(..from), self.text.get(from..to), self.text.get(to..)) {
            (Some(before), Some(name), Some(after)) => (before, name, after),
            _ => whole,
        }
    }
}

/// Where the editors write their usages: a folder in the Neovim setup's.
fn files_dir() -> Option<PathBuf> {
    Some(super::nvim::dir()?.join("usages"))
}

/// The file the `n`th editor of this run writes its usages to.
pub fn file(n: u64) -> Option<PathBuf> {
    Some(files_dir()?.join(format!("{n}.json")))
}

/// Removes the files the editors wrote their usages to, which hold lines
/// of the user's files: an earlier run's at the start, this run's at the
/// end. Not while editors run.
pub fn remove_files() {
    if let Some(dir) = files_dir() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Reads the usages Neovim wrote to `file`.
pub fn read(file: &Path) -> crate::Result<Usages> {
    // Neovim writes a line as its file holds it, which may not be UTF-8.
    let bytes = std::fs::read(file)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut usages: Usages =
        serde_json::from_str(&text).map_err(|e| crate::Error::Invalid(format!("usages from Neovim: {e}")))?;
    if matches!(text, std::borrow::Cow::Owned(_)) {
        // Neovim counted to the name in the bytes it had: past one that
        // was replaced, the name is somewhere else.
        for usage in &mut usages.usages {
            let replaced = usage.text.find(char::REPLACEMENT_CHARACTER);
            if usage.name.is_some_and(|(_, to)| replaced.is_some_and(|at| at < to)) {
                usage.name = None;
            }
        }
    }
    Ok(usages)
}

/// A row shows no more of a line than this many characters, as Neovim's.
const LONGEST: usize = 200;

/// A file past this size isn't read for the lines of its usages, which are
/// then listed without their text.
const LARGEST: u64 = 8 * 1024 * 1024;

/// The usages a language server found at `places` (file by file, down each
/// file), each with its line. `open` holds the text of the files open in
/// the editor, by [`path_key`], as they are there; the others are read from
/// disk, so this is for a thread. `word` is what the cursor was on: the
/// name asked about, unless the server took another.
pub fn of_places(word: &str, places: &[Location], open: &HashMap<String, String>) -> Usages {
    let mut usages = Vec::with_capacity(places.len());
    // Places come file by file: each file is read, and cut into its lines,
    // once.
    let mut rest = places;
    while let Some(first) = rest.first() {
        let key = path_key(&first.path);
        let in_file = rest.iter().take_while(|place| path_key(&place.path) == key).count();
        let (of_file, others) = rest.split_at(in_file);
        let read;
        let text = match open.get(&key) {
            Some(text) => Some(text.as_str()),
            None => {
                read = read_text(&first.path);
                read.as_deref()
            }
        };
        let lines: Vec<&str> = text.map(|text| text.split('\n').collect()).unwrap_or_default();
        for place in of_file {
            let line = lines.get(place.range.start.line as usize);
            usages.push(usage(place, line.map(|line| line.strip_suffix('\r').unwrap_or(line))));
        }
        rest = others;
    }
    // The word at the cursor, unless the server took another: on a dot, it
    // is the name after it.
    let named = |usage: &Usage| usage.around_name().1.to_owned();
    let first = usages.first().map(named).unwrap_or_default();
    let is_word = !word.is_empty() && usages.iter().any(|usage| usage.around_name().1 == word);
    let symbol = if first.is_empty() || is_word { word.to_owned() } else { first };
    Usages { symbol, usages }
}

/// The text of a file on disk; `None` for one that can't be read, or is
/// too large to be read for a line of it. Without a byte-order mark, which
/// is no part of the first line: the editor leaves it out of the files it
/// opens too.
fn read_text(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > LARGEST {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

/// The usage at `place`, whose line is `line` (`None` when it couldn't be
/// read): the line without its indent and cut short, and where the name is
/// in that.
fn usage(place: &Location, line: Option<&str>) -> Usage {
    let (range, whole) = (place.range, line.unwrap_or_default());
    let indent = whole.len() - whole.trim_start().len();
    let text: String = whole[indent..].trim_end().chars().take(LONGEST).collect();
    let column = |character| place.encoding.column(whole, character).checked_sub(indent);
    let name = match (column(range.start.character), column(range.end.character)) {
        (Some(from), Some(to)) if range.start.line == range.end.line && from < to && to <= text.len() => {
            Some((from, to))
        }
        _ => None,
    };
    Usage { path: place.path.clone(), line: range.start.line.saturating_add(1), text, name }
}

/// What to type into Neovim to have it show the `index`th usage (from 0)
/// it last listed for the panel, from whatever mode it is in.
pub fn go_to_keys(index: usize) -> Vec<u8> {
    format!("\x1c\x0e{}\x1cu", index + 1).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::super::client::{Encoding, Pos, Range};
    use super::*;

    #[test]
    fn what_neovim_writes_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("1.json");
        // As `nvim/usages.lua` wrote it for a TypeScript method.
        std::fs::write(
            &file,
            r#"{"symbol":"area","usages":[
                {"name":[33,37],"line":6,"path":"c:\\w\\src\\main.ts","text":"console.log(describe(small), big.area());"},
                {"line":4,"path":"c:\\w\\src\\shapes.ts","text":"area(): number {"}]}"#,
        )
        .unwrap();
        let read = read(&file).unwrap();
        assert_eq!(read.symbol, "area");
        assert_eq!(read.usages.len(), 2);
        assert_eq!(read.usages[0].path, PathBuf::from(r"c:\w\src\main.ts"));
        assert_eq!(read.usages[0].line, 6);
        assert_eq!(read.usages[0].around_name(), ("console.log(describe(small), big.", "area", "());"));
        assert_eq!(read.usages[1].around_name(), ("area(): number {", "", ""));
        assert!(super::read(&dir.path().join("none.json")).is_err());
        std::fs::write(&file, "{").unwrap();
        assert!(super::read(&file).is_err());
    }

    #[test]
    fn lines_that_are_not_utf8_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("1.json");
        // Latin-1 files, as Neovim 0.12 wrote their lines: byte for byte.
        let mut json = br#"{"symbol":"Circle","usages":[
            {"name":[9,15],"line":1,"path":"c:\\w\\a.ts","text":"import { Circle } from './shapes'; // caf"#
            .to_vec();
        json.push(0xe9);
        json.extend(br#""},{"name":[17,23],"line":3,"path":"c:\\w\\a.ts","text":"const caf"#);
        json.push(0xe9);
        json.extend(br#" = new Circle(1);"}]}"#);
        std::fs::write(&file, json).unwrap();
        let read = read(&file).unwrap();
        assert_eq!(read.usages[0].text, "import { Circle } from './shapes'; // caf\u{fffd}");
        assert_eq!(read.usages[0].around_name().1, "Circle", "the name comes before what was replaced");
        assert_eq!(read.usages[1].text, "const caf\u{fffd} = new Circle(1);");
        assert_eq!(read.usages[1].around_name().1, "", "counted in other bytes: not marked");
    }

    #[test]
    fn a_name_that_is_not_in_the_text_marks_nothing() {
        let usage = |name| Usage { path: PathBuf::new(), line: 1, text: "let é = 1;".into(), name };
        assert_eq!(usage(Some((4, 6))).around_name(), ("let ", "é", " = 1;"));
        // Inside a character, backwards, or past the end.
        for name in [(4, 5), (6, 4), (4, 40)] {
            assert_eq!(usage(Some(name)).around_name(), ("let é = 1;", "", ""), "{name:?}");
        }
    }

    /// A place a server names: on `line`, the characters `from..to`.
    fn place(path: &Path, line: u32, from: u32, to: u32, encoding: Encoding) -> Location {
        let range = Range { start: Pos { line, character: from }, end: Pos { line, character: to } };
        Location { path: path.to_path_buf(), range, encoding }
    }

    #[test]
    fn places_a_server_names_are_listed_with_their_lines() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.rs"), dir.path().join("b.rs"));
        std::fs::write(&a, "fn área() {}\r\n\r\n    let x = área();   \r\n").unwrap();
        std::fs::write(&b, "// on disk\n").unwrap();
        // b.rs is open in the editor, with text not saved yet.
        let open = HashMap::from([(path_key(&b), "use a::área;\n\tárea() + área()\n".to_owned())]);
        let places = [
            // é is one of a server's characters, and two bytes.
            place(&a, 0, 3, 7, Encoding::Utf16),
            place(&a, 2, 12, 16, Encoding::Utf16),
            place(&b, 0, 7, 12, Encoding::Utf8),
            place(&b, 1, 10, 14, Encoding::Utf16),
        ];
        let listed = of_places("área", &places, &open);
        assert_eq!(listed.symbol, "área");
        let rows: Vec<_> = listed.usages.iter().map(|u| (u.path.as_path(), u.line, u.around_name())).collect();
        assert_eq!(
            rows,
            [
                (a.as_path(), 1, ("fn ", "área", "() {}")),
                (a.as_path(), 3, ("let x = ", "área", "();")),
                (b.as_path(), 1, ("use a::", "área", ";")),
                (b.as_path(), 2, ("área() + ", "área", "()")),
            ],
            "without indents or line ends; the open file as the editor has it"
        );
    }

    #[test]
    fn a_place_whose_line_is_not_there_is_still_listed() {
        let dir = tempfile::tempdir().unwrap();
        let (a, gone) = (dir.path().join("a.rs"), dir.path().join("gone.rs"));
        std::fs::write(&a, format!("short\n{}name{}\n", " ".repeat(4), "x".repeat(300))).unwrap();
        let places = [
            // Past the end of its line, over two lines, and past the last line.
            place(&a, 0, 7, 9, Encoding::Utf8),
            Location {
                path: a.clone(),
                range: Range { start: Pos { line: 0, character: 0 }, end: Pos { line: 1, character: 2 } },
                encoding: Encoding::Utf8,
            },
            place(&a, 1, 4, 8, Encoding::Utf8),
            place(&a, 9, 0, 4, Encoding::Utf8),
            place(&gone, 4, 0, 4, Encoding::Utf8),
        ];
        // On no word, and the first has no name: no name is asked about.
        let listed = of_places("", &places, &HashMap::new());
        assert_eq!(listed.symbol, "");
        let rows: Vec<_> = listed.usages.iter().map(|u| (u.line, u.around_name())).collect();
        assert_eq!(rows[0], (1, ("short", "", "")));
        assert_eq!(rows[1], (1, ("short", "", "")));
        assert_eq!(rows[2].1.1, "name");
        assert_eq!(listed.usages[2].text.chars().count(), LONGEST, "a long line is cut");
        assert_eq!(rows[3], (10, ("", "", "")));
        assert_eq!((listed.usages[4].path.as_path(), rows[4]), (gone.as_path(), (5, ("", "", ""))));
        assert_eq!(of_places("word", &[], &HashMap::new()), Usages { symbol: "word".into(), usages: vec![] });
    }

    #[test]
    fn a_byte_order_mark_is_no_part_of_the_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.cs");
        std::fs::write(&a, "\u{feff}using System;\r\nSystem.Console.Beep();\r\n").unwrap();
        let places = [place(&a, 0, 6, 12, Encoding::Utf16), place(&a, 1, 0, 6, Encoding::Utf16)];
        let listed = of_places("System", &places, &HashMap::new());
        assert_eq!(listed.usages[0].around_name(), ("using ", "System", ";"));
        assert_eq!(listed.usages[1].around_name(), ("", "System", ".Console.Beep();"));
    }

    #[test]
    fn the_name_asked_about_is_the_one_the_server_took() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.ts");
        std::fs::write(&a, "big.area();\n").unwrap();
        let area = [place(&a, 0, 4, 8, Encoding::Utf16)];
        // Asked on the dot: the word there is the one before it.
        assert_eq!(of_places("big", &area, &HashMap::new()).symbol, "area");
        assert_eq!(of_places("", &area, &HashMap::new()).symbol, "area");
        assert_eq!(of_places("area", &area, &HashMap::new()).symbol, "area");
    }

    #[test]
    fn a_usage_is_asked_for_by_its_number() {
        assert_eq!(go_to_keys(0), b"\x1c\x0e1\x1cu");
        assert_eq!(go_to_keys(41), b"\x1c\x0e42\x1cu");
    }

    #[test]
    fn views_are_stored_as_the_setup_reads_them() {
        let stored: Vec<String> = View::ALL.iter().map(|v| serde_json::to_string(v).unwrap()).collect();
        assert_eq!(stored, [r#""list""#, r#""popup""#, r#""panel""#]);
    }
}
