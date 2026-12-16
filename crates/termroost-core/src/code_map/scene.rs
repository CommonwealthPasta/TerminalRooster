//! What the map shows from where one stands: the parts of a folder, of a
//! file, or one function with all it has to do with, and the arrows between
//! them. Everything outside is there too, as the few large parts it is in,
//! so nothing a part uses is left out.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::graph::{About, Graph, Note, Place, Uses};
use super::outline::ItemKind;

/// Where one stands on the map.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// A folder, from the project's; `""` is the project's own.
    Folder(Arc<str>),
    File(Arc<str>),
    /// One function or type, with each that uses it or is used by it.
    Item(Place),
}

impl Default for Scope {
    fn default() -> Self {
        Scope::Folder("".into())
    }
}

/// What is left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Show what is there for tests, and examples.
    pub tests: bool,
    /// Show where a type is only named, too.
    pub types: bool,
}

/// A part of the project, as large as what it stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    Folder(Arc<str>),
    File(Arc<str>),
    /// A function, a type, or the top level of a file.
    Item(Place),
    /// Something that isn't code of the project ([`Place::outside`]).
    Outside(Place),
}

impl Part {
    /// A place by itself.
    pub fn of(place: Place) -> Part {
        if place.outside_name().is_some() { Part::Outside(place) } else { Part::Item(place) }
    }

    /// Where one stands to see what is in it.
    pub fn scope(&self) -> Scope {
        match self {
            Part::Folder(folder) => Scope::Folder(folder.clone()),
            Part::File(file) => Scope::File(file.clone()),
            Part::Item(place) | Part::Outside(place) => Scope::Item(place.clone()),
        }
    }

    /// Whether `place` is in it, or is it.
    fn holds(&self, place: &Place, tree: &Tree) -> bool {
        match self {
            Part::Folder(folder) => tree.is_under(&place.file, folder),
            Part::File(file) => place.file == *file,
            Part::Item(item) | Part::Outside(item) => place == item,
        }
    }
}

/// How something differs from the map compared with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    Changed,
}

/// A part as it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub part: Part,
    pub label: String,
    /// It is not in what one looks at, but has to do with it.
    pub outside: bool,
    pub kind: Option<ItemKind>,
    /// How many functions are in it.
    pub functions: usize,
    pub lines: usize,
    pub change: Option<Change>,
    /// How many functions and types in it came, went or changed.
    pub changed: usize,
}

/// One part uses another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrow {
    /// Places among [`Scene::blocks`].
    pub from: usize,
    pub to: usize,
    pub uses: Uses,
    pub change: Option<Change>,
    /// What was said of it.
    pub notes: Vec<Note>,
}

/// What is drawn between two parts, as the uses behind it are gone through.
#[derive(Default)]
pub(super) struct Strand {
    uses: Uses,
    /// How many are as they were, came, and went.
    changes: [usize; 3],
    notes: Vec<Note>,
}

impl Strand {
    pub fn add(&mut self, uses: Uses, change: Option<Change>, notes: &[Note]) {
        if change != Some(Change::Removed) {
            self.uses.add(uses);
        }
        self.changes[match change {
            None | Some(Change::Changed) => 0,
            Some(Change::Added) => 1,
            Some(Change::Removed) => 2,
        }] += 1;
        self.notes.extend_from_slice(notes);
    }

    pub fn arrow(self, from: usize, to: usize) -> Arrow {
        let change = match self.changes {
            [_, 0, 0] => None,
            [0, _, 0] => Some(Change::Added),
            [0, 0, _] => Some(Change::Removed),
            _ => Some(Change::Changed),
        };
        Arrow { from, to, uses: self.uses, change, notes: self.notes }
    }
}

/// The most parts a folder is shown as, when some of its folders are passed
/// over for what is in them.
const MOST_OPENED: usize = 24;

/// All that is shown at once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scene {
    /// Those inside first, each kind in the order of their names.
    pub blocks: Vec<Block>,
    pub arrows: Vec<Arrow>,
}

/// One function that uses another, behind an arrow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub from: Place,
    pub to: Place,
    pub uses: Uses,
    pub change: Option<Change>,
    /// What was said of it.
    pub notes: Vec<Note>,
}

/// The folders of the files that are shown.
pub(super) struct Tree {
    /// The folder each file is in.
    folder_of: HashMap<Arc<str>, String>,
    /// What is directly in each folder: folders, and whether files are too.
    folders: BTreeMap<String, (BTreeSet<String>, bool)>,
}

impl Tree {
    fn of<'a>(files: impl Iterator<Item = &'a Arc<str>>) -> Tree {
        let files: BTreeSet<&Arc<str>> = files.collect();
        let holding: BTreeSet<&str> = files.iter().flat_map(|f| above(f)).collect();
        let mut tree = Tree { folder_of: HashMap::new(), folders: BTreeMap::new() };
        for file in files {
            // Rust keeps the rest of module `git.rs` in folder `git`: they
            // are one part.
            let own = file.strip_suffix(".rs").filter(|module| holding.contains(module));
            let folder = own.unwrap_or_else(|| above(file).next().unwrap_or_default());
            tree.folder_of.insert(file.clone(), folder.to_owned());
            tree.folders.entry(folder.to_owned()).or_default().1 = true;
            let mut below = folder;
            while !below.is_empty() {
                let up = above(below).next().unwrap_or_default();
                tree.folders.entry(up.to_owned()).or_default().0.insert(below.to_owned());
                below = up;
            }
        }
        tree
    }

    pub fn folder(&self, file: &str) -> &str {
        self.folder_of.get(file).map(String::as_str).unwrap_or_default()
    }

    fn is_under(&self, file: &str, folder: &str) -> bool {
        is_within(self.folder(file), folder)
    }

    /// `folder`, or the first one down from it that holds more than one
    /// other folder: nobody needs to stop at `src`.
    pub fn down(&self, folder: &str) -> String {
        let mut at = folder.to_owned();
        while let Some((folders, false)) = self.folders.get(&at)
            && folders.len() == 1
            && let Some(only) = folders.first()
        {
            at.clone_from(only);
        }
        at
    }

    /// The part directly in `folder` that `file` is in.
    pub fn part_in(&self, folder: &str, file: &Arc<str>) -> Part {
        let holding = self.folder(file);
        if holding == folder {
            return Part::File(file.clone());
        }
        let first = below(holding, folder).split('/').next().unwrap_or_default();
        let join =
            |folder: &str, name: &str| if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") };
        let child = self.down(&join(folder, first));
        // `crates` only holds the parts there are: they stand for themselves.
        if child != holding && self.opens(folder, &child) {
            let next = below(holding, &child).split('/').next().unwrap_or_default();
            return Part::Folder(self.down(&join(&child, next)).into());
        }
        Part::Folder(child.into())
    }

    /// Whether `child`, in `folder`, holds nothing but a few folders.
    fn opens(&self, folder: &str, child: &str) -> bool {
        let count = |folder: &str| self.folders.get(folder).map_or(0, |(folders, _)| folders.len());
        let only_folders = self.folders.get(child).is_some_and(|(_, files)| !files);
        only_folders && count(folder) + count(child) <= MOST_OPENED
    }

    /// What `folder` is called: its name, with those of the folders above
    /// that hold nothing else.
    fn label<'a>(&self, folder: &'a str) -> &'a str {
        let holds_more =
            |above: &&str| self.folders.get(*above).is_some_and(|(folders, files)| *files || folders.len() > 1);
        plain(below(folder, above(folder).find(holds_more).unwrap_or_default()))
    }
}

/// The places that are shown, with how each changed.
pub(super) type Shown<'a> = BTreeMap<&'a Place, (&'a About, Option<Change>)>;

/// The folders of the files among `places`.
pub(super) fn tree_of(places: &Shown<'_>) -> Tree {
    Tree::of(places.keys().filter(|p| p.outside_name().is_none()).map(|p| &p.file))
}

/// The folders `path` is in, the innermost first; the last is `""`.
fn above(path: &str) -> impl Iterator<Item = &str> {
    let mut at = Some(path);
    std::iter::from_fn(move || {
        let here = at.filter(|p| !p.is_empty())?;
        let up = here.rsplit_once('/').map_or("", |(folder, _)| folder);
        at = Some(up);
        Some(up)
    })
}

fn is_within(folder: &str, outer: &str) -> bool {
    outer.is_empty() || folder.strip_prefix(outer).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The innermost folder that holds both.
fn common<'a>(a: &'a str, b: &str) -> &'a str {
    if is_within(b, a) {
        return a;
    }
    above(a).find(|folder| is_within(b, folder)).unwrap_or_default()
}

/// The map now, and the one it is compared with.
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub now: &'a Graph,
    pub before: Option<&'a Graph>,
    pub options: Options,
}

impl<'a> Sight<'a> {
    /// Every place that is shown, with how it changed.
    pub(super) fn places(&self) -> Shown<'a> {
        let mut places = BTreeMap::new();
        for (place, about) in self.now.places.iter().filter(|(_, about)| self.shows(about)) {
            let change = self.before.and_then(|before| match before.places.get(place) {
                None => Some(Change::Added),
                Some(old) if old.text != about.text => Some(Change::Changed),
                Some(_) => None,
            });
            places.insert(place, (about, change));
        }
        for (place, about) in self.before.iter().flat_map(|b| &b.places).filter(|(_, about)| self.shows(about)) {
            places.entry(place).or_insert((about, Some(Change::Removed)));
        }
        places
    }

    fn shows(&self, about: &About) -> bool {
        self.options.tests || !about.test
    }

    /// What is left of `uses` with what isn't shown taken out.
    fn counted(&self, uses: Uses) -> Option<Uses> {
        let uses = if self.options.types { uses } else { uses.without_types() };
        (uses != Uses::default()).then_some(uses)
    }

    /// Every use that is shown, with how it changed.
    pub(super) fn uses(&self, places: &Shown<'a>) -> Vec<Detail> {
        let shown = |from: &Place, to: &Place| places.contains_key(from) && places.contains_key(to);
        let said = |graph: &Graph, from: &Place, to: &Place| {
            graph.said.get(&(from.clone(), to.clone())).cloned().unwrap_or_default()
        };
        let mut all = Vec::new();
        for ((from, to), uses) in self.now.uses.iter().filter(|((from, to), _)| shown(from, to)) {
            let Some(uses) = self.counted(*uses) else { continue };
            let new = self.before.is_some_and(|before| {
                before.uses.get(&(from.clone(), to.clone())).and_then(|u| self.counted(*u)).is_none()
            });
            let notes = said(self.now, from, to);
            all.push(Detail { from: from.clone(), to: to.clone(), uses, change: new.then_some(Change::Added), notes });
        }
        for ((from, to), uses) in self.before.iter().flat_map(|b| &b.uses).filter(|((from, to), _)| shown(from, to)) {
            let Some(uses) = self.counted(*uses) else { continue };
            if self.now.uses.get(&(from.clone(), to.clone())).and_then(|u| self.counted(*u)).is_none() {
                let notes = self.before.map(|before| said(before, from, to)).unwrap_or_default();
                all.push(Detail { from: from.clone(), to: to.clone(), uses, change: Some(Change::Removed), notes });
            }
        }
        all
    }

    /// The folder to start at: the first that holds more than one thing.
    pub fn start(&self) -> Scope {
        let places = self.places();
        Scope::Folder(tree_of(&places).down("").into())
    }

    /// What is shown from `scope`.
    pub fn scene(&self, scope: &Scope) -> Scene {
        let places = self.places();
        let tree = tree_of(&places);
        let part_of = |place: &Place| -> (Part, bool) {
            if place.outside_name().is_some() {
                return (Part::Outside(place.clone()), !matches!(scope, Scope::Item(item) if item == place));
            }
            let (folder, inside) = match scope {
                Scope::Folder(folder) => (&**folder, tree.is_under(&place.file, folder)),
                Scope::File(file) if place.file == *file => return (Part::Item(place.clone()), false),
                Scope::File(file) => (tree.folder(file), false),
                Scope::Item(item) => return (Part::Item(place.clone()), place != item),
            };
            let common = common(folder, tree.folder(&place.file));
            (tree.part_in(common, &place.file), !inside)
        };

        let mut blocks: BTreeMap<(bool, Part), Block> = BTreeMap::new();
        for (place, (about, change)) in &places {
            if matches!(scope, Scope::Item(item) if *place != item) {
                continue;
            }
            let (part, outside) = part_of(place);
            // The top level of a file is as its whole text: that changed
            // with anything in it.
            let change = change.filter(|c| *c != Change::Changed || !matches!(&part, Part::Item(p) if p.is_top()));
            let block = blocks.entry((outside, part.clone())).or_insert_with(|| Block {
                label: label(&part, outside, &tree),
                part,
                outside,
                kind: about.kind,
                functions: 0,
                lines: 0,
                change,
                changed: 0,
            });
            // All of it came, or went, or it changed.
            if block.change != change {
                block.change = Some(Change::Changed);
            }
            if place.is_top() {
                block.lines += about.lines;
            } else {
                block.functions += usize::from(about.kind == Some(ItemKind::Function));
                block.changed += usize::from(change.is_some());
            }
            if matches!(block.part, Part::Item(_)) {
                block.lines = about.lines;
            }
        }

        // A part, and whether it is outside; and what is drawn between two.
        type End = (bool, Part);
        let mut arrows: BTreeMap<(End, End), Strand> = BTreeMap::new();
        for detail in self.uses(&places) {
            let (from, to) = (part_of(&detail.from), part_of(&detail.to));
            let (from, to) = ((from.1, from.0), (to.1, to.0));
            // Between two parts outside: nothing to do with what is shown.
            if from == to || (from.0 && to.0) {
                continue;
            }
            if let Scope::Item(_) = scope {
                for (end, place) in [(&from, &detail.from), (&to, &detail.to)] {
                    let Some((about, change)) = places.get(place) else { continue };
                    blocks.entry(end.clone()).or_insert_with(|| Block {
                        part: end.1.clone(),
                        label: label(&end.1, end.0, &tree),
                        outside: end.0,
                        kind: about.kind,
                        functions: 1,
                        lines: about.lines,
                        change: *change,
                        changed: 0,
                    });
                }
            }
            arrows.entry((from, to)).or_default().add(detail.uses, detail.change, &detail.notes);
        }

        // Outside, only what has to do with what is inside; nor a file's
        // top level, or a type, that nothing is drawn to.
        let drawn: BTreeSet<&(bool, Part)> = arrows.keys().flat_map(|(from, to)| [from, to]).collect();
        blocks.retain(|key, block| {
            let plain = block.kind == Some(ItemKind::Function) || !matches!(block.part, Part::Item(_) | Part::Outside(_));
            let alone = matches!(scope, Scope::Item(item) if matches!(&block.part, Part::Item(p) | Part::Outside(p) if p == item));
            drawn.contains(key) || alone || (!key.0 && (plain || (self.options.types && block.kind.is_some())))
        });
        let index: HashMap<&(bool, Part), usize> = blocks.keys().enumerate().map(|(i, key)| (key, i)).collect();
        let arrows = arrows.into_iter().map(|((from, to), strand)| strand.arrow(index[&from], index[&to])).collect();
        Scene { blocks: blocks.into_values().collect(), arrows }
    }

    /// What is behind an arrow between two parts: which function uses which.
    /// Without one of them, all that uses the other, or that it uses.
    pub fn details(&self, from: Option<&Part>, to: Option<&Part>) -> Vec<Detail> {
        let places = self.places();
        let tree = tree_of(&places);
        let inside = |part: Option<&Part>, place: &Place| part.is_none_or(|part| part.holds(place, &tree));
        // Within one part is not from it, nor to it.
        let within = |d: &Detail| match (from, to) {
            (Some(part), None) => part.holds(&d.to, &tree),
            (None, Some(part)) => part.holds(&d.from, &tree),
            _ => false,
        };
        let mut all = self.uses(&places);
        all.retain(|d| inside(from, &d.from) && inside(to, &d.to) && !within(d));
        all
    }

    /// Of each of `parts` but the last, whether it has to do with the next:
    /// something in the one uses something in the other, or the one is in the
    /// other.
    pub fn joined(&self, parts: &[Part]) -> Vec<bool> {
        let places = self.places();
        let tree = tree_of(&places);
        let mut uses = self.uses(&places);
        uses.retain(|d| d.change != Some(Change::Removed));
        let is_joined = |ends: &[Part]| {
            let (a, b) = (&ends[0], &ends[1]);
            let ties =
                |from: &Part, to: &Part| uses.iter().any(|d| from.holds(&d.from, &tree) && to.holds(&d.to, &tree));
            places.keys().any(|place| a.holds(place, &tree) && b.holds(place, &tree)) || ties(a, b) || ties(b, a)
        };
        parts.windows(2).map(is_joined).collect()
    }

    /// What changed in what is shown from `scope`: the functions and types,
    /// and what came to use what, or no longer does.
    pub fn changes(&self, scope: &Scope) -> (Vec<(Place, Change)>, Vec<Detail>) {
        let places = self.places();
        let tree = tree_of(&places);
        let inside = |place: &Place| match scope {
            Scope::Folder(folder) => place.outside_name().is_none() && tree.is_under(&place.file, folder),
            Scope::File(file) => place.file == *file,
            Scope::Item(item) => place == item,
        };
        let changed = places.iter().filter(|(place, _)| !place.is_top() && inside(place));
        let changed = changed.filter_map(|(place, (_, change))| Some(((*place).clone(), (*change)?))).collect();
        let mut uses = self.uses(&places);
        // One that came or went with a function it has is told by that.
        let there = |place: &Place| {
            places.get(place).is_none_or(|(_, change)| *change == Some(Change::Changed) || change.is_none())
        };
        uses.retain(|d| d.change.is_some() && (inside(&d.from) || inside(&d.to)) && there(&d.from) && there(&d.to));
        (changed, uses)
    }

    /// What is said of the places in `part` themselves.
    pub fn notes(&self, part: &Part) -> Vec<(&'a Place, &'a Note)> {
        let places = self.places();
        let tree = tree_of(&places);
        let here = self.now.notes.iter().filter(|(place, _)| part.holds(place, &tree));
        here.flat_map(|(place, notes)| notes.iter().map(move |note| (place, note))).collect()
    }

    /// The way to `scope` from the top: each part it is in, and its name.
    pub fn way(&self, scope: &Scope) -> Vec<(String, Scope)> {
        let places = self.places();
        let tree = tree_of(&places);
        let file = match scope {
            Scope::Folder(_) => None,
            Scope::File(file) => Some(file),
            Scope::Item(place) => Some(&place.file),
        };
        let folder = match scope {
            Scope::Folder(folder) => folder.to_string(),
            Scope::File(file) => tree.folder(file).to_owned(),
            Scope::Item(place) => tree.folder(&place.file).to_owned(),
        };
        // Nothing of the project leads there: from the top, straight to it.
        if let Scope::Item(place) = scope
            && let Some(name) = place.outside_name()
        {
            let top = Scope::Folder(tree.down("").into());
            return vec![(String::new(), top), (name.to_owned(), scope.clone())];
        }
        let mut way: Vec<(String, Scope)> = Vec::new();
        let mut at = String::new();
        loop {
            let here = tree.down(&at);
            if !is_within(&folder, &here) {
                break;
            }
            let outer = way.last().map(|(_, scope)| match scope {
                Scope::Folder(folder) => folder.to_string(),
                _ => String::new(),
            });
            let name = outer.map_or(String::new(), |outer| plain(below(&here, &outer)).to_owned());
            way.push((name, Scope::Folder(here.as_str().into())));
            if here == folder {
                break;
            }
            let first = below(&folder, &here).split('/').next().unwrap_or_default();
            at = if here.is_empty() { first.to_owned() } else { format!("{here}/{first}") };
        }
        if let Some(file) = file {
            way.push((name_of(file).to_owned(), Scope::File(file.clone())));
        }
        if let Scope::Item(place) = scope {
            way.push((place.name.to_string(), scope.clone()));
        }
        way
    }
}

/// `path` as seen from `folder`, which it is in.
fn below<'a>(path: &'a str, folder: &str) -> &'a str {
    if folder.is_empty() { path } else { path.get(folder.len() + 1..).unwrap_or(path) }
}

/// A folder's name without the `src` all of it is in.
fn plain(folder: &str) -> &str {
    folder.strip_suffix("/src").unwrap_or(folder)
}

/// A file's name with the folder it is in: many are called `mod.rs`.
pub fn with_folder(file: &str) -> &str {
    let folder = file.rfind('/').and_then(|at| file[..at].rfind('/'));
    folder.map_or(file, |at| &file[at + 1..])
}

pub(super) fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(super) fn label(part: &Part, outside: bool, tree: &Tree) -> String {
    match part {
        Part::Folder(folder) => tree.label(folder).to_owned(),
        // There may be one called so inside.
        Part::File(file) if outside => with_folder(file).to_owned(),
        Part::File(file) => name_of(file).to_owned(),
        Part::Item(place) if place.is_top() => name_of(&place.file).to_owned(),
        Part::Item(place) => place.name.to_string(),
        Part::Outside(place) => place.outside_name().unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A map of `file name` places (`file` alone is its top) that use one
    /// another: `from > to`.
    pub fn graph(places: &[&str], uses: &[(&str, &str)]) -> Graph {
        let place = |text: &str| {
            let (file, name) = text.split_once(' ').unwrap_or((text, ""));
            Place { file: file.into(), name: name.into(), nth: 0 }
        };
        let mut graph = Graph::default();
        for text in places {
            let place = place(text);
            let test = super::super::graph::is_test_file(&place.file);
            let kind = match place.name.chars().next() {
                None => None,
                Some(c) if c.is_uppercase() && !place.name.contains(':') => Some(ItemKind::Type),
                Some(_) => Some(ItemKind::Function),
            };
            graph.places.entry(Place::top(place.file.clone())).or_insert(About {
                kind: None,
                line: 0,
                lines: 100,
                test,
                text: 0,
            });
            graph.places.insert(place, About { kind, line: 3, lines: 10, test, text: 0 });
        }
        for (from, to) in uses {
            let to = place(to);
            let function = graph.places[&to].kind == Some(ItemKind::Function);
            let uses =
                if function { Uses { calls: 1, ..Uses::default() } } else { Uses { types: 1, ..Uses::default() } };
            graph.uses.entry((place(from), to)).or_default().add(uses);
        }
        graph
    }

    pub fn shop() -> Graph {
        graph(
            &[
                "app/src/main.rs main",
                "app/src/view.rs draw",
                "app/src/view/list.rs rows",
                "core/src/lib.rs Cart",
                "core/src/lib.rs Cart::total",
                "core/src/store/mod.rs load",
                "core/src/store/disk.rs read",
                "core/tests/all.rs works",
            ],
            &[
                ("app/src/main.rs main", "app/src/view.rs draw"),
                ("app/src/view.rs draw", "app/src/view/list.rs rows"),
                ("app/src/view/list.rs rows", "core/src/lib.rs Cart::total"),
                ("app/src/main.rs main", "core/src/store/mod.rs load"),
                ("core/src/lib.rs Cart::total", "core/src/store/mod.rs load"),
                ("core/src/store/mod.rs load", "core/src/store/disk.rs read"),
                ("core/src/store/disk.rs read", "core/src/lib.rs Cart"),
                ("core/tests/all.rs works", "core/src/store/mod.rs load"),
            ],
        )
    }

    fn sight(now: &Graph) -> Sight<'_> {
        Sight { now, before: None, options: Options::default() }
    }

    fn shown(scene: &Scene) -> (Vec<String>, Vec<String>) {
        let mark = |change: Option<Change>| match change {
            None => "",
            Some(Change::Added) => " +",
            Some(Change::Removed) => " -",
            Some(Change::Changed) => " ~",
        };
        let name = |b: &Block| if b.outside { format!("({})", b.label) } else { b.label.clone() };
        let blocks = scene.blocks.iter().map(|b| format!("{}{}", name(b), mark(b.change))).collect();
        let arrow = |a: &Arrow| {
            let (from, to) = (&scene.blocks[a.from], &scene.blocks[a.to]);
            format!("{} > {} {}{}", name(from), name(to), a.uses.calls + a.uses.types, mark(a.change))
        };
        (blocks, scene.arrows.iter().map(arrow).collect())
    }

    fn folder(path: &str) -> Scope {
        Scope::Folder(path.into())
    }

    #[test]
    fn the_whole_project_is_its_largest_parts() {
        let now = shop();
        assert_eq!(sight(&now).start(), folder(""));
        let (blocks, arrows) = shown(&sight(&now).scene(&folder("")));
        assert_eq!(blocks, ["app", "core"], "folders with one folder in them are passed over");
        assert_eq!(arrows, ["app > core 2"]);
    }

    #[test]
    fn a_folder_of_folders_is_passed_over_for_what_is_in_it() {
        let now = graph(
            &["crates/app/src/main.rs main", "crates/core/src/lib.rs load", "xtask/src/main.rs run"],
            &[("crates/app/src/main.rs main", "crates/core/src/lib.rs load")],
        );
        let (blocks, arrows) = shown(&sight(&now).scene(&folder("")));
        assert_eq!(blocks, ["app", "core", "xtask"]);
        assert_eq!(arrows, ["app > core 1"]);
        // From inside one, the others are there by the same names.
        let (blocks, _) = shown(&sight(&now).scene(&folder("crates/core/src")));
        assert_eq!(blocks, ["lib.rs", "(app)"]);
    }

    #[test]
    fn a_folder_shows_what_is_in_it_and_whom_it_deals_with() {
        let now = shop();
        let (blocks, arrows) = shown(&sight(&now).scene(&folder("core/src")));
        assert_eq!(blocks, ["store", "lib.rs", "(app)"]);
        assert_eq!(arrows, ["lib.rs > store 1", "(app) > store 1", "(app) > lib.rs 1"]);
        // A type that is only named, when that is asked for.
        let types = Sight { options: Options { types: true, tests: false }, ..sight(&now) };
        let (_, arrows) = shown(&types.scene(&folder("core/src")));
        assert!(arrows.contains(&"store > lib.rs 1".to_owned()), "{arrows:?}");
    }

    #[test]
    fn a_rust_module_is_one_part_with_its_folder() {
        let now = shop();
        let (blocks, arrows) = shown(&sight(&now).scene(&folder("app/src")));
        assert_eq!(blocks, ["view", "main.rs", "(core)"]);
        assert_eq!(arrows, ["view > (core) 1", "main.rs > view 1", "main.rs > (core) 1"]);
        let (blocks, arrows) = shown(&sight(&now).scene(&folder("app/src/view")));
        assert_eq!(blocks, ["view.rs", "list.rs", "(core)", "(src/main.rs)"]);
        assert!(arrows.contains(&"view.rs > list.rs 1".to_owned()), "{arrows:?}");
    }

    #[test]
    fn a_file_shows_its_functions() {
        let now = shop();
        let (blocks, arrows) = shown(&sight(&now).scene(&Scope::File("core/src/store/mod.rs".into())));
        assert_eq!(blocks, ["load", "(app)", "(src/lib.rs)", "(store/disk.rs)"]);
        assert_eq!(arrows, ["load > (store/disk.rs) 1", "(app) > load 1", "(src/lib.rs) > load 1"]);
    }

    #[test]
    fn a_function_shows_each_it_deals_with() {
        let now = shop();
        let load = Place { file: "core/src/store/mod.rs".into(), name: "load".into(), nth: 0 };
        let (blocks, arrows) = shown(&sight(&now).scene(&Scope::Item(load.clone())));
        assert_eq!(blocks, ["load", "(main)", "(Cart::total)", "(read)"]);
        assert_eq!(arrows, ["load > (read) 1", "(main) > load 1", "(Cart::total) > load 1"]);
        // And the test that calls it, when those are asked for.
        let tests = Sight { options: Options { tests: true, types: false }, ..sight(&now) };
        assert!(shown(&tests.scene(&Scope::Item(load))).0.contains(&"(works)".to_owned()));
    }

    #[test]
    fn what_changed_since_is_marked() {
        let before = shop();
        let mut now = graph(
            &[
                "app/src/main.rs main",
                "app/src/view.rs draw",
                "app/src/view/list.rs rows",
                "core/src/lib.rs Cart",
                "core/src/lib.rs Cart::total",
                "core/src/net.rs fetch",
                "core/src/store/mod.rs load",
            ],
            &[
                ("app/src/main.rs main", "app/src/view.rs draw"),
                ("app/src/view.rs draw", "app/src/view/list.rs rows"),
                ("app/src/view/list.rs rows", "core/src/lib.rs Cart::total"),
                ("core/src/lib.rs Cart::total", "core/src/net.rs fetch"),
            ],
        );
        let total = Place { file: "core/src/lib.rs".into(), name: "Cart::total".into(), nth: 0 };
        now.places.get_mut(&total).unwrap().text = 1;
        let sight = Sight { now: &now, before: Some(&before), options: Options::default() };
        let (blocks, arrows) = shown(&sight.scene(&folder("core/src")));
        assert_eq!(blocks, ["store ~", "lib.rs ~", "net.rs +", "(app)"]);
        assert_eq!(arrows, ["lib.rs > store 0 -", "lib.rs > net.rs 1 +", "(app) > store 0 -", "(app) > lib.rs 1"]);
        let (changed, uses) = sight.changes(&folder("core/src"));
        let changed: Vec<String> = changed.iter().map(|(place, change)| format!("{} {change:?}", place.name)).collect();
        assert_eq!(changed, ["Cart::total Changed", "fetch Added", "read Removed"]);
        let uses: Vec<String> =
            uses.iter().map(|d| format!("{} > {} {:?}", d.from.name, d.to.name, d.change)).collect();
        assert_eq!(
            uses,
            ["main > load Some(Removed)", "Cart::total > load Some(Removed)"],
            "not what came or went with `fetch` and `read`"
        );
        let (blocks, _) = shown(&sight.scene(&folder("core/src/store")));
        assert!(blocks.contains(&"disk.rs -".to_owned()), "{blocks:?}");
    }

    #[test]
    fn a_guess_at_a_type_is_left_out_with_the_types() {
        let now = shop();
        let mut before = shop();
        let place = |file: &str, name: &str| Place { file: file.into(), name: name.into(), nth: 0 };
        let ends = (place("app/src/view.rs", "draw"), place("core/src/lib.rs", "Cart"));
        before.uses.insert(ends, Uses { types: 1, guessed_types: 1, ..Uses::default() });
        let sight = |types| Sight { now: &now, before: Some(&before), options: Options { types, tests: false } };
        assert!(sight(false).changes(&folder("")).1.is_empty());
        assert_eq!(sight(true).changes(&folder("")).1.len(), 1, "gone, as types are asked for");
    }

    #[test]
    fn an_arrow_is_made_of_single_uses() {
        let now = shop();
        let sight = sight(&now);
        let (app, core) = (Part::Folder("app/src".into()), Part::Folder("core/src".into()));
        let of = |details: Vec<Detail>| -> Vec<String> {
            details.iter().map(|d| format!("{} > {}", d.from.name, d.to.name)).collect()
        };
        assert_eq!(of(sight.details(Some(&app), Some(&core))), ["main > load", "rows > Cart::total"]);
        assert_eq!(of(sight.details(None, Some(&core))), ["main > load", "rows > Cart::total"], "not its own");
        assert!(sight.details(Some(&core), Some(&app)).is_empty());
    }

    #[test]
    fn parts_are_joined_by_what_is_in_them() {
        let mut now = shop();
        let place = |file: &str, name: &str| Place { file: file.into(), name: name.into(), nth: 0 };
        let (main, load) =
            (Part::Item(place("app/src/main.rs", "main")), Part::Item(place("core/src/store/mod.rs", "load")));
        let rows = Part::Item(place("app/src/view/list.rs", "rows"));
        let (app, core) = (Part::Folder("app".into()), Part::Folder("core".into()));
        let view = Part::File("app/src/view.rs".into());
        // With tests, `core` is passed over for `core/src` and `core/tests`.
        for tests in [false, true] {
            let sight = Sight { options: Options { tests, types: true }, ..sight(&now) };
            let joined = |a: &Part, b: &Part| {
                let there = sight.joined(&[a.clone(), b.clone()]);
                assert_eq!(there, sight.joined(&[b.clone(), a.clone()]));
                there[0]
            };
            assert!(joined(&main, &load) && joined(&app, &core) && joined(&view, &rows));
            assert!(joined(&core, &load), "it is in there");
            assert!(!joined(&main, &rows) && !joined(&view, &core));
        }
        let before = now.clone();
        now.uses.retain(|(from, _), _| &*from.name != "main");
        let sight = Sight { before: Some(&before), ..sight(&now) };
        assert_eq!(sight.joined(&[main, load]), [false], "not any more");
        assert!(sight.joined(&[app]).is_empty() && sight.joined(&[]).is_empty());
    }

    #[test]
    fn what_is_said_is_on_the_map() {
        use super::super::said::Said;
        let one = |from: &str, to: Option<&str>, outside: bool, label: &str, seen: String| Said {
            from: from.into(),
            to: to.map(str::to_owned),
            outside,
            label: label.into(),
            seen,
        };
        let mut now = shop();
        now.say(&[
            one(
                "app/src/main.rs#main",
                Some("core/src/store/disk.rs#read"),
                false,
                "Over a pipe",
                Said::seen_as(0, Some(0)),
            ),
            one("core/src/store/mod.rs#load", Some("Sentry"), true, "Reports errors", Said::seen_as(9, None)),
            one("core/src/lib.rs#Cart", None, false, "Kept for a day", Said::seen_as(0, None)),
            one("core/src/gone.rs#f", Some("Sentry"), true, "x", String::new()),
        ]);
        let sight = sight(&now);
        let scene = sight.scene(&folder(""));
        assert_eq!(shown(&scene).0, ["app", "core", "(Sentry)"]);
        let notes: Vec<_> = scene.arrows.iter().flat_map(|a| &a.notes).map(|n| (n.label.as_str(), n.stale)).collect();
        assert_eq!(notes, [("Over a pipe", false), ("Reports errors", true)], "`load` changed since");
        assert_eq!(now.broken.len(), 1);
        let of_core = sight.notes(&Part::Folder("core/src".into()));
        assert_eq!(of_core[0].1.label, "Kept for a day");

        // Standing at it, who deals with it.
        let sentry = Scope::Item(Place::outside("Sentry"));
        assert_eq!(shown(&sight.scene(&sentry)).0, ["Sentry", "(load)"]);
        let way: Vec<String> = sight.way(&sentry).into_iter().map(|(name, _)| name).collect();
        assert_eq!(way, ["", "Sentry"]);
        // Also where all the code is in one folder, which is the top then.
        let mut small = graph(&["src/a.rs a"], &[]);
        small.say(&[one("src/a.rs#a", Some("Sentry"), true, "Reports errors", String::new())]);
        let way = Sight { now: &small, before: None, options: Options::default() }.way(&sentry);
        assert_eq!(way, [(String::new(), folder("src")), ("Sentry".into(), sentry)]);
    }

    #[test]
    fn the_way_down_names_each_part() {
        let now = shop();
        let names = |scope: &Scope| -> Vec<String> { sight(&now).way(scope).into_iter().map(|(n, _)| n).collect() };
        assert_eq!(names(&folder("")), [""]);
        assert_eq!(names(&folder("core/src/store")), ["", "core", "store"]);
        assert_eq!(names(&Scope::File("core/src/store/mod.rs".into())), ["", "core", "store", "mod.rs"]);
        let load = Place { file: "core/src/store/mod.rs".into(), name: "load".into(), nth: 0 };
        assert_eq!(names(&Scope::Item(load)), ["", "core", "store", "mod.rs", "load"]);
        assert_eq!(names(&Scope::File("app/src/view.rs".into())), ["", "app", "view", "view.rs"]);
    }
}
