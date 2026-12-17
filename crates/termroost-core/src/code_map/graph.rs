//! The map as it is at one moment: every place in the project, and which
//! uses which. Unlike [`Links`](super::links::Links) it knows nothing of
//! servers, or of where in a file a name stands, so two of them can be
//! compared: the map now with the map a while ago, or of another commit.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::Language;
use super::links::{Files, ItemId, Refers};
use super::outline::ItemKind;
use super::said::Said;
use super::tauri;
use crate::lsp::Package;

/// Where something is used, or what is: a function, a type, or a file's own
/// top level.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Place {
    /// From the project's folder, with `/` between its parts.
    pub file: Arc<str>,
    /// With what it belongs to (`App::view`); empty for the top of the file.
    pub name: Arc<str>,
    /// Which of those called so in the file, from 0: Rust may have a `new`
    /// for each of several traits.
    pub nth: u32,
}

impl Place {
    pub fn top(file: Arc<str>) -> Place {
        Place { file, name: "".into(), nth: 0 }
    }

    /// Something that isn't code of the project, which only what is said of
    /// it ([`Said`]) knows.
    pub fn outside(name: &str) -> Place {
        Place::top(format!("{OUTSIDE}{name}").into())
    }

    pub fn is_top(&self) -> bool {
        self.name.is_empty()
    }

    /// Its name, if it isn't code of the project.
    pub fn outside_name(&self) -> Option<&str> {
        self.file.strip_prefix(OUTSIDE)
    }

    /// What [`Said`] calls it.
    pub fn end(&self) -> String {
        match self.outside_name() {
            Some(name) => name.to_owned(),
            None if self.is_top() => self.file.to_string(),
            None => format!("{}#{}", self.file, self.name),
        }
    }
}

/// Before the name of what isn't code of the project, in place of a file's:
/// no file is called so.
const OUTSIDE: &str = "outside:";

/// What is known of a [`Place`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct About {
    /// `None` for the top of a file.
    pub kind: Option<ItemKind>,
    /// Its first line, from 0.
    pub line: usize,
    /// How many lines it takes up.
    pub lines: usize,
    /// It is there for tests, or an example.
    pub test: bool,
    /// Stands for its text: another, when that changed.
    pub text: u64,
}

/// How much one place uses another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uses {
    /// How often it names a function, or makes a value of a type.
    pub calls: u32,
    /// How often it names a type otherwise.
    pub types: u32,
    /// How many of the calls no server could confirm: only one thing in the
    /// project is called so.
    pub guessed: u32,
    /// How many of the types.
    pub guessed_types: u32,
    /// How often it was said ([`Said`]), rather than found in the code.
    pub said: u32,
}

impl Uses {
    pub fn add(&mut self, other: Uses) {
        self.calls += other.calls;
        self.types += other.types;
        self.guessed += other.guessed;
        self.guessed_types += other.guessed_types;
        self.said += other.said;
    }

    /// No server confirmed any of it.
    pub fn is_guess(&self) -> bool {
        let guessed = self.guessed + self.guessed_types;
        guessed > 0 && self.said == 0 && guessed == self.calls + self.types
    }

    /// Without where a type is only named.
    pub fn without_types(self) -> Uses {
        Uses { types: 0, guessed_types: 0, ..self }
    }
}

/// Something said of a place, or of what it has to do with another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub label: String,
    /// The code changed since it was said.
    pub stale: bool,
}

/// Places that may use others, for all that is known: they name something,
/// and there was no server to say what that is.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unsure {
    pub by: BTreeSet<Place>,
    /// Everything that is called so: at least one.
    pub of: BTreeSet<Place>,
}

/// The map at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph {
    pub places: BTreeMap<Place, About>,
    pub uses: BTreeMap<(Place, Place), Uses>,
    /// How many names in each file no server could place.
    pub unknown: BTreeMap<Arc<str>, usize>,
    /// What may use what beside [`Graph::uses`].
    pub unsure: BTreeSet<Unsure>,
    /// What is said of those [`Graph::uses`] that were said.
    pub said: BTreeMap<(Place, Place), Vec<Note>>,
    /// What is said of single places.
    pub notes: BTreeMap<Place, Vec<Note>>,
    /// What was said of code that is gone.
    pub broken: Vec<Said>,
}

impl Graph {
    /// The map as far as what the names in `files` refer to is known. Files
    /// still being asked about use what they did in the map of `last`. With
    /// what was `said` of them.
    pub fn of(files: &Files, said: &[Said], last: &Graph) -> Graph {
        let mut graph = Graph::default();
        // What each file's items are called here, by their place in it.
        let mut called: HashMap<Arc<str>, Vec<Place>> = HashMap::new();
        // The only function in a language that is called so, or in a file.
        let mut only: HashMap<(Language, &str), Option<Place>> = HashMap::new();
        let mut only_in: HashMap<(&str, &str), Option<Place>> = HashMap::new();
        for (name, file) in files {
            let in_tests = is_test_file(name);
            let mut seen: HashMap<String, u32> = HashMap::new();
            let mut places = Vec::with_capacity(file.outline.items.len());
            for item in &file.outline.items {
                let full = item.full_name(file.language);
                let nth = seen.entry(full.clone()).or_default();
                let place = Place { file: name.clone(), name: full.into(), nth: *nth };
                *nth += 1;
                let about = About {
                    kind: Some(item.kind),
                    line: item.lines.start,
                    lines: item.lines.len(),
                    test: item.test || in_tests,
                    text: item.text,
                };
                if item.kind == ItemKind::Function {
                    only.entry((file.language, &item.name)).and_modify(|p| *p = None).or_insert(Some(place.clone()));
                    only_in.entry((name, &item.name)).and_modify(|p| *p = None).or_insert(Some(place.clone()));
                }
                graph.places.insert(place.clone(), about);
                places.push(place);
            }
            let lines = file.outline.lines;
            let top = About { kind: None, line: 0, lines, test: in_tests, text: file.outline.text };
            graph.places.insert(Place::top(name.clone()), top);
            called.insert(name.clone(), places);
        }
        graph.unsure = unsure(files, &called, last);
        for (from, to, sure) in tauri::joined(files) {
            let place = |(file, item): tauri::End<'_>| match item.and_then(|at| called[file].get(at)) {
                Some(place) => place.clone(),
                None => Place::top(file.clone()),
            };
            let (from, to) = (place(from), place(to));
            if from != to {
                let uses = Uses { calls: 1, guessed: u32::from(!sure), ..Uses::default() };
                graph.uses.entry((from, to)).or_default().add(uses);
            }
        }
        for (name, file) in files {
            let mut waits = false;
            for link in &file.links {
                let mention = &file.outline.mentions[link.mention];
                let item = |id: &ItemId| called.get(&id.file).and_then(|places| places.get(id.index));
                let (to, guessed) = match &link.refers {
                    Refers::To(id) => (item(id), false),
                    Refers::Likely(id) => (item(id), true),
                    // A server that read the file doesn't know: likely code
                    // that isn't built here. What it calls in its own file
                    // is plain to see; the rest isn't.
                    Refers::Unknown => {
                        *graph.unknown.entry(name.clone()).or_default() += 1;
                        let only = only_in.get(&(&**name, mention.name.as_str())).filter(|_| mention.called);
                        (only.and_then(Option::as_ref), true)
                    }
                    Refers::Unserved => {
                        *graph.unknown.entry(name.clone()).or_default() += 1;
                        let only = only.get(&(file.language, mention.name.as_str())).filter(|_| mention.called);
                        (only.and_then(Option::as_ref), true)
                    }
                    Refers::Unasked => {
                        waits = true;
                        continue;
                    }
                    Refers::Elsewhere => continue,
                };
                let Some(to) = to else { continue };
                let from = match mention.within.and_then(|i| called[name].get(i)) {
                    Some(place) => place.clone(),
                    None => Place::top(name.clone()),
                };
                // A function that calls itself says nothing of the program's
                // parts.
                if from == *to {
                    continue;
                }
                let function = graph.places.get(to).is_some_and(|a| a.kind == Some(ItemKind::Function));
                let uses = graph.uses.entry((from, to.clone())).or_default();
                if function || mention.called {
                    uses.calls += 1;
                    uses.guessed += u32::from(guessed);
                } else {
                    uses.types += 1;
                    uses.guessed_types += u32::from(guessed);
                }
            }
            if waits {
                // From the first of them: what its top level uses may be in a
                // file that comes before it.
                let first = (Place::top(name.clone()), Place::top("".into()));
                let of_file = last.uses.range(first..).take_while(|((from, _), _)| from.file == *name);
                for (ends, uses) in of_file {
                    if graph.places.contains_key(&ends.0) && graph.places.contains_key(&ends.1) {
                        graph.uses.entry(ends.clone()).or_insert(Uses { said: 0, ..*uses });
                    }
                }
            }
        }
        graph.uses.retain(|_, uses| *uses != Uses::default());
        graph.say(said);
        graph
    }

    /// Puts what was `said` of the project on the map.
    pub fn say(&mut self, said: &[Said]) {
        let find = |graph: &Graph, end: &str| {
            let (file, name) = end.split_once('#').unwrap_or((end, ""));
            let place = Place { file: file.into(), name: name.into(), nth: 0 };
            graph.places.get(&place).map(|about| (place, about.text))
        };
        for one in said {
            let from = find(self, &one.from);
            let to = one.to.as_deref().map(|to| {
                if one.outside {
                    Some((Place::outside(to), None))
                } else {
                    find(self, to).map(|(p, text)| (p, Some(text)))
                }
            });
            let (Some((from, text)), false) = (from, matches!(to, Some(None))) else {
                self.broken.push(one.clone());
                continue;
            };
            let to = to.flatten();
            let stale = one.is_stale(text, to.as_ref().and_then(|(_, text)| *text));
            let note = Note { label: one.label.clone(), stale };
            match to {
                None => self.notes.entry(from).or_default().push(note),
                Some((to, _)) => {
                    if one.outside {
                        let about = About { kind: None, line: 0, lines: 0, test: false, text: 0 };
                        self.places.insert(to.clone(), about);
                    }
                    let ends = (from, to);
                    self.uses.entry(ends.clone()).or_default().said += 1;
                    self.said.entry(ends).or_default().push(note);
                }
            }
        }
    }
}

/// What each name may mean that no server could say anything of. `called` has
/// the items of each file. Files still being asked about are as they were in
/// `last`.
fn unsure(files: &Files, called: &HashMap<Arc<str>, Vec<Place>>, last: &Graph) -> BTreeSet<Unsure> {
    let were: HashSet<&Arc<str>> = last.unsure.iter().flat_map(|one| &one.by).map(|place| &place.file).collect();
    let mut placed: HashMap<Package, (usize, usize)> = HashMap::new();
    let mut bearers: HashMap<(Package, &str), Vec<&Place>> = HashMap::new();
    for (name, file) in files {
        let package = file.language.package();
        let (known, unknown) = placed.entry(package).or_default();
        for link in &file.links {
            match link.refers {
                Refers::To(_) | Refers::Likely(_) | Refers::Elsewhere => *known += 1,
                Refers::Unknown | Refers::Unserved => *unknown += 1,
                Refers::Unasked => {}
            }
        }
        for (item, place) in file.outline.items.iter().zip(&called[name]) {
            bearers.entry((package, &item.name)).or_default().push(place);
        }
    }
    let mut named: HashMap<(Package, &str), BTreeSet<Place>> = HashMap::new();
    for (name, file) in files {
        let package = file.language.package();
        // One that isn't installed, or doesn't get along with the project,
        // places hardly any name.
        let (known, unknown) = placed[&package];
        let is_served = known > 0 && known >= unknown;
        let own: HashSet<&str> = file.outline.items.iter().map(|item| item.name.as_str()).collect();
        for link in &file.links {
            let is_unsure = match link.refers {
                Refers::Unserved => true,
                Refers::Unknown => !is_served,
                Refers::Unasked => were.contains(name),
                Refers::To(_) | Refers::Likely(_) | Refers::Elsewhere => false,
            };
            let mention = &file.outline.mentions[link.mention];
            let called_so = (package, mention.name.as_str());
            // What a file has itself is what it means: each script has a
            // `main` of its own.
            let Some(meant) = bearers.get(&called_so).filter(|_| is_unsure && !own.contains(called_so.1)) else {
                continue;
            };
            // Where all else is known, a single name that many things bear
            // says nothing.
            if is_served && meant.iter().any(|place| place.file != meant[0].file) {
                continue;
            }
            let place = mention.within.and_then(|at| called[name].get(at));
            let place = place.cloned().unwrap_or_else(|| Place::top(name.clone()));
            named.entry(called_so).or_default().insert(place);
        }
    }
    let all = |name: &(Package, &str)| bearers[name].iter().map(|place| (*place).clone()).collect();
    named.into_iter().map(|(name, by)| Unsure { of: all(&name), by }).collect()
}

/// Whether a file is there for tests, as the languages name those, or is an
/// example: no part of the program itself.
pub fn is_test_file(file: &str) -> bool {
    let (folders, name) = file.rsplit_once('/').unwrap_or(("", file));
    let in_folder = folders.split('/').any(|f| {
        matches!(f, "test" | "tests" | "__tests__" | "spec" | "e2e" | "examples" | "benches")
            || f.ends_with(".Tests")
            || f.ends_with(".Test")
    });
    let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
    let dotted = name.contains(".test.") || name.contains(".spec.");
    let named = stem.ends_with("_test")
        || stem.ends_with("_tests")
        || stem.starts_with("test_")
        || matches!(stem, "conftest" | "tests")
        || (stem.len() > 5 && (stem.ends_with("Test") || stem.ends_with("Tests") || stem.ends_with("Spec")));
    in_folder || dotted || named
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_still_being_asked_about_uses_what_it_did() {
        use super::super::links::{File, Link, Read};
        use super::super::outline;
        let read = |path: &str, text: &str| Read {
            path: path.into(),
            language: Language::Python,
            outline: Arc::new(outline::read(Language::Python, text)),
            text: text.into(),
        };
        let cart = read("cart.py", "def add(): pass\n");
        let main = read("main.py", "from cart import add\nadd()\n");
        let files = |refers: Refers| -> Files {
            let link = Link { mention: 0, refers };
            [("cart.py".into(), File::known(&cart, vec![])), ("main.py".into(), File::known(&main, vec![link]))].into()
        };
        let known = Graph::of(&files(Refers::To(ItemId { file: "cart.py".into(), index: 0 })), &[], &Graph::default());
        assert_eq!(known.uses.len(), 1);
        // `cart.py` comes before `main.py`, whose top level calls it.
        assert_eq!(Graph::of(&files(Refers::Unasked), &[], &known).uses, known.uses);
    }

    /// The map of files with these texts, each name in them as `refers` says
    /// for the file and the name.
    fn graph(texts: &[(&str, &str)], refers: impl Fn(&str, &str) -> Refers, last: &Graph) -> Graph {
        use super::super::links::{File, Link};
        let paths: Vec<_> = texts.iter().map(|(name, text)| (std::path::PathBuf::from(name), *text)).collect();
        let reads = super::super::scan::read_texts(&paths);
        let files = texts.iter().map(|(name, _)| {
            let read = reads.iter().find(|read| read.path == std::path::Path::new(name)).unwrap();
            let link = |(mention, one): (usize, &super::super::outline::Mention)| Link {
                mention,
                refers: refers(name, &one.name),
            };
            ((*name).into(), File::known(read, read.outline.mentions.iter().enumerate().map(link).collect()))
        });
        Graph::of(&files.collect(), &[], last)
    }

    /// What may use what: `user, other > used`.
    fn unsure(graph: &Graph) -> Vec<String> {
        let ends = |places: &BTreeSet<Place>| places.iter().map(Place::end).collect::<Vec<_>>().join(", ");
        graph.unsure.iter().map(|one| format!("{} > {}", ends(&one.by), ends(&one.of))).collect()
    }

    #[test]
    fn what_no_server_can_tell_may_be_all_that_is_called_so() {
        let texts = [
            ("app/main.py", "from cart import add\nadd()\n"),
            ("cart/cart.py", "def add(): pass\n"),
            ("old/cart.py", "def add(): pass\n"),
            ("pack/pack.py", "def pack(): pass\npack()\n"),
            ("web/cart.js", "function add() {}\n"),
        ];
        let graph = |refers: Refers, last: &Graph| graph(&texts, |_, _| refers.clone(), last);
        // That of another language it isn't.
        let wanted = ["app/main.py > cart/cart.py#add, old/cart.py#add"];
        let unserved = graph(Refers::Unserved, &Graph::default());
        assert_eq!(unsure(&unserved), wanted);
        // A server that can't make anything of the project is as none.
        assert_eq!(unsure(&graph(Refers::Unknown, &Graph::default())), wanted);
        assert!(graph(Refers::Elsewhere, &unserved).unsure.is_empty());
        // Saved just now.
        assert_eq!(unsure(&graph(Refers::Unasked, &unserved)), wanted);
        assert!(graph(Refers::Unasked, &Graph::default()).unsure.is_empty());
    }

    #[test]
    fn programs_that_only_look_alike_have_nothing_to_do_with_each_other() {
        // Each has a `main` of its own, and both use a library.
        let python = "import numpy as np\ndef main():\n    np.zeros(1)\nmain()\n";
        let script = "import React from 'react';\nimport { join as put } from 'path';\n\
                      function main() { React.use(); put('a'); }\nmain();\n";
        let texts = [("pack/a.py", python), ("strip/b.py", python), ("pack/a.ts", script), ("strip/b.ts", script)];
        assert!(graph(&texts, |_, _| Refers::Unserved, &Graph::default()).unsure.is_empty());
    }

    #[test]
    fn a_name_that_one_file_left_open_ties_no_others_together() {
        let texts = [
            ("app/a.rs", "fn go() { Cart::new(); Cart::fill(); }\n"),
            ("cart/b.rs", "impl Cart { fn new() {} fn fill() {} }\n"),
            ("xtask/c.rs", "impl Task { fn new() {} }\nfn run() { Task::new(); }\n"),
        ];
        // It had changes that weren't saved. Many things have a `new`, but
        // one has a `fill`.
        let open = |file: &str, name: &str| match (file, name) {
            ("app/a.rs", "new" | "fill") => Refers::Unserved,
            _ => Refers::Elsewhere,
        };
        assert_eq!(unsure(&graph(&texts, open, &Graph::default())), ["app/a.rs#go > cart/b.rs#Cart::fill"]);
    }

    #[test]
    fn test_files_are_told_by_their_names() {
        for file in [
            "tests/core.rs",
            "core/examples/shot.rs",
            "src/links/tests.rs",
            "shop/cart_test.go",
            "test_cart.py",
            "src/Cart.test.tsx",
            "web/cart.spec.ts",
            "Shop.Tests/Cart.cs",
            "src/CartTests.cs",
            "test/cart_test.dart",
        ] {
            assert!(is_test_file(file), "{file}");
        }
        for file in ["src/main.rs", "src/latest.ts", "contest/entry.py", "src/Test.cs", "src/testing.rs"] {
            assert!(!is_test_file(file), "{file}");
        }
    }
}
