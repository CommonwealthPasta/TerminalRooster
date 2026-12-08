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

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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

/// What to type into Neovim to have it show the `index`th usage (from 0)
/// it last listed for the panel, from whatever mode it is in.
pub fn go_to_keys(index: usize) -> Vec<u8> {
    format!("\x1c\x0e{}\x1cu", index + 1).into_bytes()
}

#[cfg(test)]
mod tests {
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
