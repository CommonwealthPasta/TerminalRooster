//! What agents and people say of the code that the code itself doesn't:
//! that a request made here is answered there, that this talks to a payment
//! service, what a part is for.
//!
//! It is kept in a file of the project ([`FILE`]), a line for each, in
//! order: it goes where the code it is about goes, and two branches that
//! each add some merge. What is said names functions, not lines, and keeps
//! a number for the text of each ([`Item::text`]), so it is known when the
//! code has changed since.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Language;
use super::outline::{Item, Outline};
use super::scan::read_file;

/// Where it is kept, from the project's folder.
pub const FILE: &str = ".terminalrooster/code-map.json";
/// The most characters said at once: it is shown on an arrow.
pub const MAX_LABEL: usize = 200;

/// Something said of the code.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Said {
    /// The function or type it is said of, as `file#name`; `file` alone is
    /// the whole file. Files are from the project's folder, with `/`.
    pub from: String,
    /// What that has to do with: another function or type, or the name of
    /// something that isn't code here. `None`: a note on `from`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// `to` isn't code here.
    #[serde(default, skip_serializing_if = "is_false")]
    pub outside: bool,
    pub label: String,
    /// The texts of `from` and `to` when it was said.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub seen: String,
}

fn is_false(b: &bool) -> bool {
    !b
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    links: Vec<Said>,
}

/// One end of what is said, found in the code.
#[derive(Clone, Debug, PartialEq, Eq)]
struct End {
    /// `file#name`.
    name: String,
    text: u64,
}

impl Said {
    /// What `seen` is for ends with these texts.
    pub fn seen_as(from: u64, to: Option<u64>) -> String {
        match to {
            Some(to) => format!("{from:016x}-{to:016x}"),
            None => format!("{from:016x}"),
        }
    }

    /// Whether the code it names changed since, its ends having these texts
    /// now. Not known of one written by hand, without them.
    pub fn is_stale(&self, from: u64, to: Option<u64>) -> bool {
        !self.seen.is_empty() && self.seen != Said::seen_as(from, to)
    }
}

/// All that is said of the project in folder `root`. What can't be read is
/// left out: a merge may have left marks in the file.
pub fn read(root: &Path) -> Vec<Said> {
    std::fs::read_to_string(root.join(FILE)).map(|text| parse(&text)).unwrap_or_default()
}

/// What a [`FILE`] with this text says.
pub(super) fn parse(text: &str) -> Vec<Said> {
    match serde_json::from_str::<Kept>(text) {
        Ok(kept) => kept.links,
        Err(e) => {
            tracing::warn!(error = %e, "what is said of a project's code can't be read");
            let one = |line: &str| serde_json::from_str(line.trim().trim_end_matches(',')).ok();
            text.lines().filter_map(one).collect()
        }
    }
}

/// One at a time: agents ask for several at once, each on its own thread.
static CHANGING: Mutex<()> = Mutex::new(());

/// All that is said of a project, to keep more or less of it. Unlike
/// [`read`], this refuses a file it can't read all of: what is left out would
/// be lost.
fn read_to_change(root: &Path) -> Result<Vec<Said>, String> {
    let text = match std::fs::read_to_string(root.join(FILE)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Could not read {FILE}: {e}.")),
    };
    let kept: Kept = serde_json::from_str(&text).map_err(|e| {
        format!("{FILE} can't be read ({e}): nothing was changed. If a merge left marks in it, resolve them.")
    })?;
    Ok(kept.links)
}

/// Keeps `said`, or takes the file away when that is nothing.
fn write(root: &Path, mut said: Vec<Said>) -> Result<(), String> {
    said.sort();
    said.dedup();
    let path = root.join(FILE);
    let failed = |e: std::io::Error| format!("Could not write {}: {e}.", path.display());
    if said.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
            _ => Ok(()),
        };
    }
    let lines: Vec<String> = said.iter().map(|s| serde_json::to_string(s).expect("serializes")).collect();
    let text = format!("{{\n  \"links\": [\n    {}\n  ]\n}}\n", lines.join(",\n    "));
    let folder = path.parent().unwrap_or(root);
    std::fs::create_dir_all(folder).map_err(failed)?;
    // Whole or not at all: a map may be reading it.
    let new = path.with_extension(format!("{}.new", std::process::id()));
    std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, &path)).map_err(failed)
}

/// The project `path` is in: the repository's folder.
fn project(path: &Path) -> Result<PathBuf, String> {
    let start = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
    let root = start.ancestors().find(|dir| dir.join(".git").exists());
    root.map(Path::to_path_buf).ok_or_else(|| format!("{} is not in a Git repository.", path.display()))
}

/// Finds the `file#name` an agent gave, with the file's absolute path.
/// Returns the project it is in too.
fn find(given: &str) -> Result<(PathBuf, End), String> {
    let (path, name) = split(given);
    if !path.is_file() {
        return Err(format!("There is no file {}.", path.display()));
    }
    let root = project(&path)?;
    let end = end_in(&root, &path, name)?;
    Ok((root, end))
}

/// The path and the name in what an agent gave.
fn split(given: &str) -> (PathBuf, &str) {
    let (path, name) = given.split_once('#').map_or((given, ""), |(path, name)| (path, name.trim()));
    // As the system writes it: `\` all through on Windows.
    (Path::new(path.trim()).components().collect(), name)
}

/// The file at `path` of the project in folder `root`, or what is called
/// `name` in it.
fn end_in(root: &Path, path: &Path, name: &str) -> Result<End, String> {
    let file = below(root, path).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let Some(read) = read_file(path) else {
        return Err(format!("{file} is no code that the map reads."));
    };
    if name.is_empty() {
        return Ok(End { name: file, text: read.outline.text });
    }
    let item = item_called(&read.outline, read.language, name).map_err(|why| format!("{file} {why}"))?;
    Ok(End { name: format!("{file}#{}", item.full_name(read.language)), text: item.text })
}

/// `path` as seen from `root`, with `/` between its parts; `None` when it
/// isn't in there.
fn below(root: &Path, path: &Path) -> Option<String> {
    let names = |path: &Path| path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
    if let Ok(rest) = path.strip_prefix(root) {
        return Some(names(rest));
    }
    // Through a link, or written another way.
    let (path, root) = (path.canonicalize().ok()?, root.canonicalize().ok()?);
    path.strip_prefix(&root).ok().map(names)
}

/// Finds the places an agent gave, each a folder, a file or a function
/// (`absolute path#name`), in one project: that of the `open` map, if they
/// are in its folder, else their repository, else `folder`. With the open
/// map's folder comes whether the map has all their files: one that hasn't
/// is passed over for a repository within it, such as a worktree, whose files
/// it may leave out. Returns the project's folder, and the places from there
/// (`file#name`).
pub fn locate(given: &[String], open: Option<(&Path, bool)>, folder: &Path) -> Result<(PathBuf, Vec<String>), String> {
    let paths: Vec<(PathBuf, &str)> = given.iter().map(|given| split(given)).collect();
    for (path, name) in &paths {
        if !path.exists() {
            return Err(format!("There is no file or folder {}.", path.display()));
        }
        if path.is_dir() && !name.is_empty() {
            return Err(format!("{} is a folder: {name} has to be given with the file it is in.", path.display()));
        }
    }
    let Some((first, _)) = paths.first() else { return Err("No places were given.".into()) };
    let holds = |root: &Path| paths.iter().all(|(path, _)| below(root, path).is_some());
    let own = project(first);
    let is_nearer =
        |open: &Path| own.as_ref().is_ok_and(|own| below(open, own).is_some_and(|between| !between.is_empty()));
    let root = match open.filter(|(open, has_all)| holds(open) && (*has_all || !is_nearer(open))) {
        Some((open, _)) => open.to_path_buf(),
        None => own.or_else(|why| {
            let in_it = below(folder, first).is_some();
            if in_it { Ok(folder.to_path_buf()) } else { Err(why) }
        })?,
    };
    let ends = paths.iter().map(|(path, name)| {
        let Some(below) = below(&root, path) else {
            return Err(format!(
                "{} is not in {}, where {} is: a map is of one project.",
                path.display(),
                root.display(),
                first.display()
            ));
        };
        if path.is_dir() { Ok(below) } else { end_in(&root, path, name).map(|end| end.name) }
    });
    let ends = ends.collect::<Result<_, _>>()?;
    Ok((root, ends))
}

/// The item of a file called `name`, with what it belongs to or without
/// where only one is called so.
fn item_called<'a>(outline: &'a Outline, language: Language, name: &str) -> Result<&'a Item, String> {
    if let Some(item) = outline.items.iter().find(|i| i.full_name(language) == name) {
        return Ok(item);
    }
    let alike: Vec<&Item> = outline.items.iter().filter(|i| i.name == name).collect();
    match alike[..] {
        [item] => Ok(item),
        [] => {
            let mut names: Vec<String> = outline.items.iter().map(|i| i.full_name(language)).collect();
            names.truncate(40);
            Err(format!("has no function or type {name}. It has: {}.", names.join(", ")))
        }
        _ => {
            let names: Vec<String> = alike.iter().map(|i| i.full_name(language)).collect();
            Err(format!("has several called {name}: {}.", names.join(", ")))
        }
    }
}

/// Says `label` of `from`: about what it has to do with `to`, or of itself.
/// Both are as an agent gives them: `absolute path#name`, or for `to` the
/// name of something that isn't code of this project. Said again, it is
/// confirmed for the code as it is now. Returns what was done.
pub fn add(from: &str, to: Option<&str>, label: &str) -> Result<String, String> {
    let (root, from) = find(from)?;
    let outside = to.is_some_and(|to| !Path::new(to).is_absolute());
    let to = match to {
        None => None,
        Some(to) if outside => Some(End { name: to.trim().to_owned(), text: 0 }),
        Some(to) => {
            let (other, end) = find(to)?;
            if other != root {
                return Err(format!(
                    "{} is in another repository. Give the name of what it belongs to, instead of a path.",
                    end.name
                ));
            }
            Some(end)
        }
    };
    if to.as_ref() == Some(&from) {
        return Err("from and to are the same.".into());
    }
    let seen = Said::seen_as(from.text, to.as_ref().filter(|_| !outside).map(|to| to.text));
    let said = Said { from: from.name, to: to.map(|to| to.name), outside, label: label.trim().to_owned(), seen };
    let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = read_to_change(&root)?;
    all.retain(|old| (&old.from, &old.to, &old.label) != (&said.from, &said.to, &said.label));
    let what = match &said.to {
        Some(to) => format!("Linked {} to {to}. It is kept in {FILE}.", said.from),
        None => format!("Noted on {}. It is kept in {FILE}.", said.from),
    };
    all.push(said);
    write(&root, all)?;
    Ok(what)
}

/// Takes back what was said of `from` and `to`, as [`list`] gives them: all
/// of it, or only `label`. Returns how much that was.
pub fn remove(root: &Path, from: &str, to: Option<&str>, label: Option<&str>) -> Result<usize, String> {
    let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = read_to_change(root)?;
    let before = all.len();
    all.retain(|s| !(s.from == from && s.to.as_deref() == to && label.is_none_or(|label| s.label == label)));
    let gone = before - all.len();
    if gone > 0 {
        write(root, all)?;
    }
    Ok(gone)
}

/// [`remove`], of the project that `path` is in.
pub fn remove_in(path: &Path, from: &str, to: Option<&str>, label: Option<&str>) -> Result<String, String> {
    match remove(&project(path)?, from, to, label)? {
        0 => Err("Nothing like that is there. list_code_links gives what is.".into()),
        1 => Ok("Removed.".into()),
        n => Ok(format!("Removed {n}.")),
    }
}

/// All that is said of the project `path` is in, with whether it still
/// holds.
pub fn list(path: &Path) -> Result<Value, String> {
    let root = project(path)?;
    let text = |end: &str| -> Option<u64> {
        let (file, name) = end.split_once('#').unwrap_or((end, ""));
        let read = read_file(&file.split('/').fold(root.clone(), |path, part| path.join(part)))?;
        if name.is_empty() {
            return Some(read.outline.text);
        }
        item_called(&read.outline, read.language, name).ok().map(|i| i.text)
    };
    let links: Vec<Value> = read(&root)
        .into_iter()
        .map(|said| {
            let (from, to) = (text(&said.from), said.to.as_deref().filter(|_| !said.outside).map(text));
            let state = match (from, to) {
                (None, _) | (_, Some(None)) => "broken: the code it names is gone",
                (Some(from), to) if said.is_stale(from, to.flatten()) => "the code changed since",
                _ => "ok",
            };
            let mut link = json!({ "from": said.from, "label": said.label, "state": state });
            if let Some(to) = said.to {
                link["to"] = json!(to);
            }
            link
        })
        .collect();
    Ok(json!({ "project": root, "links": links }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with a client and a server in it.
    fn shop() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::create_dir(root.join("web")).unwrap();
        std::fs::write(root.join("web/client.ts"), "export function orders() { return fetch('/orders'); }\n").unwrap();
        std::fs::write(
            root.join("server.py"),
            "class Orders:\n    def get(self): pass\n\nclass Carts:\n    def get(self): pass\n\ndef main(): pass\n",
        )
        .unwrap();
        dir
    }

    fn at(dir: &tempfile::TempDir, end: &str) -> String {
        dir.path().join(end).to_string_lossy().into_owned()
    }

    #[test]
    fn what_is_said_is_kept_in_the_project() {
        let dir = shop();
        let client = at(&dir, "web/client.ts#orders");
        let said = add(&client, Some(&at(&dir, "server.py#Orders.get")), " GET /orders ").unwrap();
        assert_eq!(said, format!("Linked web/client.ts#orders to server.py#Orders.get. It is kept in {FILE}."));
        add(&client, Some("Sentry"), "Reports errors").unwrap();
        add(&at(&dir, "server.py#main"), None, "Started by systemd").unwrap();
        let all = read(dir.path());
        let short: Vec<_> = all.iter().map(|s| (s.from.as_str(), s.to.as_deref(), s.outside)).collect();
        assert_eq!(
            short,
            [
                ("server.py#main", None, false),
                ("web/client.ts#orders", Some("Sentry"), true),
                ("web/client.ts#orders", Some("server.py#Orders.get"), false),
            ]
        );
        assert_eq!(all[2].label, "GET /orders");
        // A line for each, so branches that add some merge.
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(text.lines().filter(|l| l.contains("\"from\"")).count(), 3, "{text}");

        // Said again, it is there once.
        add(&client, Some("Sentry"), "Reports errors").unwrap();
        assert_eq!(read(dir.path()).len(), 3);
        assert_eq!(remove(dir.path(), "web/client.ts#orders", Some("Sentry"), None), Ok(1));
        assert!(remove_in(dir.path(), "web/client.ts#orders", Some("Sentry"), None).is_err());
        remove(dir.path(), "server.py#main", None, None).unwrap();
        remove(dir.path(), "web/client.ts#orders", Some("server.py#Orders.get"), Some("GET /orders")).unwrap();
        assert!(!dir.path().join(FILE).exists(), "nothing is said: no file");
    }

    #[test]
    fn only_code_that_is_there_can_be_linked() {
        let dir = shop();
        let client = at(&dir, "web/client.ts#orders");
        let refused = |from: &str, to: Option<&str>| add(from, to, "x").unwrap_err();
        assert!(refused(&at(&dir, "web/none.ts#orders"), None).starts_with("There is no file "));
        let why = refused(&at(&dir, "server.py#post"), None);
        assert_eq!(why, "server.py has no function or type post. It has: Orders, Orders.get, Carts, Carts.get, main.");
        let why = refused(&client, Some(&at(&dir, "server.py#get")));
        assert_eq!(why, "server.py has several called get: Orders.get, Carts.get.");
        assert_eq!(refused(&client, Some(&client)), "from and to are the same.");
        // Only one is called so: it is found without what it belongs to.
        assert!(add(&at(&dir, "server.py#main"), Some(&at(&dir, "server.py")), "x").is_ok());
        let elsewhere = shop();
        assert!(refused(&client, Some(&at(&elsewhere, "server.py"))).contains("another repository"));
    }

    #[test]
    fn it_is_known_when_the_code_changed_since() {
        let dir = shop();
        add(&at(&dir, "web/client.ts#orders"), Some(&at(&dir, "server.py#Orders.get")), "GET /orders").unwrap();
        let state = || list(dir.path()).unwrap()["links"][0]["state"].as_str().unwrap().to_owned();
        assert_eq!(state(), "ok");
        // Something else changed, and it moved.
        let text = "import os\n\nclass Orders:\n    def get(self): pass\n";
        std::fs::write(dir.path().join("server.py"), text).unwrap();
        assert_eq!(state(), "ok");
        std::fs::write(dir.path().join("server.py"), text.replace("pass", "return 1")).unwrap();
        assert_eq!(state(), "the code changed since");
        add(&at(&dir, "web/client.ts#orders"), Some(&at(&dir, "server.py#Orders.get")), "GET /orders").unwrap();
        assert_eq!(state(), "ok", "said again, it is confirmed");
        std::fs::write(dir.path().join("server.py"), "def main(): pass\n").unwrap();
        assert_eq!(state(), "broken: the code it names is gone");
    }

    #[test]
    fn a_file_with_marks_of_a_merge_is_read_as_far_as_it_goes() {
        let dir = shop();
        add(&at(&dir, "server.py#main"), None, "One").unwrap();
        let path = dir.path().join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let one = text.lines().find(|l| l.contains("One")).unwrap();
        let two = one.replace("One", "Two");
        std::fs::write(&path, format!("{{ \"links\": [\n<<<<<<< a\n{one}\n=======\n{two}\n>>>>>>> b\n] }}\n")).unwrap();
        assert_eq!(read(dir.path()).len(), 2);
        // But nothing is written over it, which would lose what can't be read.
        let before = std::fs::read(&path).unwrap();
        let why = add(&at(&dir, "server.py#main"), None, "Three").unwrap_err();
        assert!(why.contains("nothing was changed"), "{why}");
        assert!(remove(dir.path(), "server.py#main", None, None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn places_are_located_in_one_project() {
        let dir = shop();
        // As the disk has it: the temporary folder may be a link.
        let root = dir.path().to_path_buf();
        let at = |place: &str| root.join(place).to_string_lossy().into_owned();
        let elsewhere = tempfile::tempdir().unwrap();
        let (found, ends) =
            locate(&[at("web/client.ts#orders"), at("web"), at("web/client.ts")], None, elsewhere.path()).unwrap();
        assert_eq!((found, ends.join(" ")), (root.clone(), "web/client.ts#orders web web/client.ts".into()));
        // In the map that is open, though that is of a folder of it.
        let open = root.join("web");
        assert_eq!(
            locate(&[at("web/client.ts#orders")], Some((&open, false)), elsewhere.path()).unwrap(),
            (open.clone(), vec!["client.ts#orders".to_owned()])
        );
        // A repository within it, unless the map has its files too.
        std::fs::create_dir_all(root.join(".trees/x/.git")).unwrap();
        std::fs::write(root.join(".trees/x/a.py"), "def a(): pass\n").unwrap();
        let within = [at(".trees/x/a.py#a")];
        let located = |has_all: bool| locate(&within, Some((&root, has_all)), elsewhere.path()).unwrap();
        assert_eq!(located(false), (root.join(".trees/x"), vec!["a.py#a".to_owned()]));
        assert_eq!(located(true), (root.clone(), vec![".trees/x/a.py#a".to_owned()]));
        // Not in a repository: the folder the session works in.
        let file = elsewhere.path().join("a.py");
        std::fs::write(&file, "def a(): pass\n").unwrap();
        let loose = format!("{}#a", file.display());
        assert_eq!(locate(std::slice::from_ref(&loose), Some((&open, true)), elsewhere.path()).unwrap().1, ["a.py#a"]);

        let refused = |given: &[String]| locate(given, None, elsewhere.path()).unwrap_err();
        assert!(refused(&[at("web/client.ts#order")]).contains("no function or type order. It has: orders."));
        assert!(refused(&[at("web/none.ts")]).starts_with("There is no file or folder"));
        assert!(refused(&[at("web#orders")]).contains("is a folder"));
        assert!(refused(&[at("web/client.ts"), loose]).contains("a map is of one project"));
    }

    #[test]
    fn several_at_once_are_all_kept() {
        let dir = shop();
        let from = at(&dir, "server.py#main");
        std::thread::scope(|scope| {
            for n in 0..12 {
                let from = &from;
                scope.spawn(move || add(from, Some(&format!("Service {n}")), "Uses it").unwrap());
            }
        });
        assert_eq!(read(dir.path()).len(), 12);
        let left = std::fs::read_dir(dir.path().join(".terminalrooster")).unwrap().count();
        assert_eq!(left, 1, "no file is left half written");
    }
}
