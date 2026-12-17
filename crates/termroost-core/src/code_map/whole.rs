//! The whole project at once: every folder, file and function, each in the
//! one that holds it, and which uses which among all of them. How much of
//! that can be told apart is up to how closely one looks, so arrows are
//! given for the parts that can ([`Whole::arrows_of`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use super::Language;
use super::graph::Place;
use super::outline::ItemKind;
use super::scene::{Arrow, Block, Change, Part, Sight, Strand, label, tree_of};
use super::tauri::{Apps, Side};

/// A part, the one it is in, and what is in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub block: Block,
    /// Its place among [`Whole::nodes`]; `None` for the project itself.
    pub up: Option<usize>,
    pub parts: Vec<usize>,
    /// A number it shares with those beside it that it has to do with, if
    /// only through code elsewhere.
    pub isle: usize,
    /// The same, by what the code of one language uses of itself: the two
    /// sides of a Tauri app, or a request and what is said to answer it, are
    /// a piece each.
    pub piece: usize,
}

/// Everything there is on the map.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Whole {
    /// The project itself first, and each part after the one it is in.
    pub nodes: Vec<Node>,
    /// Each use between two of them, as small as the code has them: from a
    /// function, or from a file for its top level.
    pub uses: Vec<Arrow>,
    at: HashMap<Part, usize>,
}

impl Whole {
    pub fn find(&self, part: &Part) -> Option<usize> {
        self.at.get(part).copied()
    }

    /// Where `part` is to be looked for: itself, or for a folder the map
    /// passes over, the part that has all that is in it.
    pub fn nearest(&self, part: &Part) -> Option<usize> {
        let Part::Folder(folder) = part else { return self.find(part) };
        let is_below = |at: usize| match &self.nodes[at].block.part {
            Part::Folder(path) | Part::File(path) => {
                folder.is_empty() || path.strip_prefix(&**folder).is_some_and(|rest| rest.starts_with('/'))
            }
            _ => false,
        };
        self.find(part).or_else(|| {
            let outermost = |at: &usize| is_below(*at) && self.nodes[*at].up.is_none_or(|up| !is_below(up));
            let mut below = (0..self.nodes.len()).filter(outermost);
            let first = below.next()?;
            if below.next().is_none() { Some(first) } else { self.nodes[first].up.or(Some(first)) }
        })
    }

    /// Of each part, whether it is `outer` or in it.
    fn inside(&self, outer: usize) -> Vec<bool> {
        let mut inside = vec![false; self.nodes.len()];
        for (at, node) in self.nodes.iter().enumerate() {
            inside[at] = at == outer || node.up.is_some_and(|up| inside[up]);
        }
        inside
    }

    /// What `node` is in, the innermost first.
    pub fn above(&self, node: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(self.nodes[node].up, |at| self.nodes[*at].up)
    }

    /// Whether `node` is `outer`, or in it.
    pub fn is_in(&self, node: usize, outer: usize) -> bool {
        node == outer || self.above(node).any(|at| at == outer)
    }

    /// What `part`, with all that is in it, has to do with the rest: the
    /// arrows from it and those to it. `stands` has the part that is to stand
    /// for each of the others, itself or one it is in, as what can't be told
    /// apart from what is around it.
    pub fn arrows_of(&self, part: usize, stands: &[usize]) -> Vec<Arrow> {
        let inside = self.inside(part);
        let mut strands: BTreeMap<(usize, usize), Strand> = BTreeMap::new();
        for one in self.uses.iter().filter(|one| inside[one.from] != inside[one.to]) {
            // What is in the same one as the part is told apart from it.
            let end = |at: usize| match stands[at] {
                _ if inside[at] => part,
                stand if self.is_in(part, stand) => at,
                stand => stand,
            };
            strands.entry((end(one.from), end(one.to))).or_default().add(one.uses, one.change, &one.notes);
        }
        strands.into_iter().map(|((from, to), strand)| strand.arrow(from, to)).collect()
    }

    /// The arrows between the parts of each part: every use is drawn once,
    /// between the two largest parts that it crosses from one to the other.
    pub fn between(&self) -> Vec<Arrow> {
        let way = |node: usize| {
            let mut way: Vec<usize> = std::iter::once(node).chain(self.above(node)).collect();
            way.reverse();
            way
        };
        let ways: Vec<Vec<usize>> = (0..self.nodes.len()).map(way).collect();
        let mut strands: BTreeMap<(usize, usize), Strand> = BTreeMap::new();
        for one in &self.uses {
            let apart = ways[one.from].iter().zip(&ways[one.to]).find(|(from, to)| from != to);
            // Else one is in the other.
            if let Some((from, to)) = apart {
                strands.entry((*from, *to)).or_default().add(one.uses, one.change, &one.notes);
            }
        }
        strands.into_iter().map(|((from, to), strand)| strand.arrow(from, to)).collect()
    }

    /// The part `part` in `up`, put there if it isn't yet.
    fn part(&mut self, part: Part, up: usize, name: impl FnOnce(&Part) -> String) -> usize {
        if let Some(at) = self.find(&part) {
            return at;
        }
        let at = self.nodes.len();
        self.at.insert(part.clone(), at);
        self.nodes[up].parts.push(at);
        let label = name(&part);
        self.nodes.push(Node { block: empty(part, label), up: Some(up), parts: Vec::new(), isle: 0, piece: 0 });
        at
    }

    /// The file that `node` is in, or is.
    fn file_of(&self, node: usize) -> Option<usize> {
        std::iter::once(node).chain(self.above(node)).find(|at| matches!(self.nodes[*at].block.part, Part::File(_)))
    }

    /// Works out which parts of each folder belong together, by which part
    /// uses which, and whether it does so in the code.
    fn tell_apart(&mut self, uses: &[(usize, usize, bool)]) {
        let language = |file: usize| match &self.nodes[file].block.part {
            Part::File(path) => Language::of(Path::new(&**path)).map(Language::package),
            _ => None,
        };
        let ends = uses.iter().filter_map(|(from, to, code)| Some((self.file_of(*from)?, self.file_of(*to)?, *code)));
        let mut ends: Vec<(usize, usize, bool)> = ends.collect();
        ends.extend(self.sides_unmet(&ends));
        let files = self.count_files();
        let isles = self.tied(ends.iter().map(|(from, to, _)| (*from, *to)));
        let within = ends.iter().filter(|(from, to, code)| *code && language(*from) == language(*to));
        let pieces = self.tied(within.map(|(from, to, _)| (*from, *to)));
        for up in 0..self.nodes.len() {
            for isle in self.gathered(&self.nodes[up].parts, &isles, &files) {
                for piece in self.gathered(&isle, &pieces, &files) {
                    for part in &piece {
                        (self.nodes[*part].isle, self.nodes[*part].piece) = (isle[0], piece[0]);
                    }
                }
            }
        }
        // What isn't code stands with the first that has to do with it.
        for (from, to, _) in uses {
            let first = std::iter::once(*from).chain(self.above(*from)).find(|at| self.nodes[*at].up == Some(0));
            if let Some(first) = first.filter(|_| matches!(self.nodes[*to].block.part, Part::Outside(_)))
                && self.nodes[*to].isle == *to
            {
                (self.nodes[*to].isle, self.nodes[*to].piece) = (self.nodes[first].isle, self.nodes[first].piece);
            }
        }
    }

    /// The two sides of each Tauri app in which nothing says where they
    /// meet, as joined though not by code: its windows may be written in what
    /// isn't read, such as Vue. `ends` has the files that use each other.
    fn sides_unmet(&self, ends: &[(usize, usize, bool)]) -> Vec<(usize, usize, bool)> {
        let path = |at: usize| match &self.nodes[at].block.part {
            Part::File(path) => Some(&**path),
            _ => None,
        };
        let files = || (0..self.nodes.len()).filter_map(|at| Some((at, path(at)?)));
        let apps = Apps::of(files().map(|(_, file)| file));
        let side = |at: usize| apps.side_of(path(at)?);
        let met: HashSet<&str> = (ends.iter())
            .filter_map(|(from, to, _)| Some((side(*from)?, side(*to)?)))
            .filter(|((one, from), (other, to))| one == other && (*from == Side::Window) != (*to == Side::Window))
            .map(|((app, _), _)| app)
            .collect();
        let mut sides: BTreeMap<&str, (Vec<usize>, Option<usize>)> = BTreeMap::new();
        for (at, file) in files() {
            let Some((app, side)) = apps.side_of(file).filter(|(app, _)| !met.contains(app)) else { continue };
            let (windows, shell) = sides.entry(app).or_default();
            match side {
                Side::Window => windows.push(at),
                Side::Shell => *shell = shell.or(Some(at)),
                Side::Rust => {}
            }
        }
        let tied = sides.into_values().filter_map(|(windows, shell)| Some((windows, shell?)));
        tied.flat_map(|(windows, shell)| windows.into_iter().map(move |window| (window, shell, false))).collect()
    }

    /// Of each part, the group it is in with those beside it, where files
    /// that use one another tie together all that they are in.
    fn tied(&self, uses: impl Iterator<Item = (usize, usize)>) -> Vec<usize> {
        let mut files = Groups::new(self.nodes.len());
        uses.for_each(|(from, to)| files.join(from, to));
        let mut parts = Groups::new(self.nodes.len());
        let mut first: HashMap<(usize, usize), usize> = HashMap::new();
        for file in (0..self.nodes.len()).filter(|at| matches!(self.nodes[*at].block.part, Part::File(_))) {
            let group = files.of(file);
            for part in std::iter::once(file).chain(self.above(file)) {
                let Some(up) = self.nodes[part].up else { break };
                parts.join(*first.entry((up, group)).or_insert(part), part);
            }
        }
        (0..self.nodes.len()).map(|part| parts.of(part)).collect()
    }

    /// How many files are in each part.
    fn count_files(&self) -> Vec<usize> {
        let mut files = vec![0; self.nodes.len()];
        for (at, node) in self.nodes.iter().enumerate().rev() {
            files[at] += usize::from(matches!(node.block.part, Part::File(_)));
            if let Some(up) = node.up {
                files[up] += files[at];
            }
        }
        files
    }

    /// `parts`, which are beside one another, by the groups they are in. It
    /// is folders that are told apart: the files beside them stay together,
    /// and where those have nothing to do with anything, they go with the
    /// largest group. That is the one with most `files`, so that writing in
    /// them doesn't make it another.
    fn gathered(&self, parts: &[usize], group: &[usize], files: &[usize]) -> Vec<Vec<usize>> {
        let is_folder = |part: &usize| matches!(self.nodes[*part].block.part, Part::Folder(_));
        if !parts.iter().any(is_folder) {
            return if parts.is_empty() { Vec::new() } else { vec![parts.to_vec()] };
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for part in parts.iter().filter(|part| !matches!(self.nodes[**part].block.part, Part::Outside(_))) {
            groups.entry(group[*part]).or_default().push(*part);
        }
        let (mut apart, loose): (Vec<_>, Vec<_>) =
            groups.into_values().partition(|group: &Vec<usize>| group.iter().any(is_folder));
        let has_own = loose.iter().any(|group| group.len() > 1);
        let loose: Vec<usize> = loose.into_iter().flatten().collect();
        let count = |group: &Vec<usize>| group.iter().map(|part| files[*part]).sum::<usize>();
        match apart.iter_mut().min_by_key(|group| std::cmp::Reverse(count(group))) {
            Some(largest) if !has_own => largest.extend(loose),
            _ => apart.push(loose),
        }
        let outside = parts.iter().filter(|part| matches!(self.nodes[**part].block.part, Part::Outside(_)));
        apart.extend(outside.map(|part| vec![*part]));
        apart
    }
}

/// Things that are put together two at a time.
struct Groups(Vec<usize>);

impl Groups {
    fn new(things: usize) -> Groups {
        Groups((0..things).collect())
    }

    /// The group that `thing` is in, by the first thing in it.
    fn of(&mut self, mut thing: usize) -> usize {
        while self.0[thing] != thing {
            self.0[thing] = self.0[self.0[thing]];
            thing = self.0[thing];
        }
        thing
    }

    fn join(&mut self, one: usize, other: usize) {
        let (one, other) = (self.of(one), self.of(other));
        self.0[one.max(other)] = one.min(other);
    }
}

fn empty(part: Part, label: String) -> Block {
    let outside = matches!(part, Part::Outside(_));
    Block { part, label, outside, kind: None, functions: 0, lines: 0, change: None, changed: 0 }
}

impl Sight<'_> {
    /// All of it, the folders as they are shown when one goes from one into
    /// the next ([`Sight::scene`]).
    pub fn whole(&self) -> Whole {
        let places = self.places();
        let tree = tree_of(&places);
        let top: Arc<str> = tree.down("").into();
        let project = Part::Folder(top.clone());
        let mut whole = Whole::default();
        whole.at.insert(project.clone(), 0);
        whole.nodes.push(Node { block: empty(project, String::new()), up: None, parts: Vec::new(), isle: 0, piece: 0 });

        let mut at: HashMap<&Place, usize> = HashMap::new();
        // How many of what is in each part stayed, and how many didn't.
        let mut fates: Vec<[bool; 4]> = Vec::new();
        let mut first_line: Vec<usize> = Vec::new();
        for (place, (about, change)) in &places {
            let name = |part: &Part| label(part, false, &tree);
            let node = if place.outside_name().is_some() {
                whole.part(Part::Outside((*place).clone()), 0, name)
            } else {
                let file = match whole.find(&Part::File(place.file.clone())) {
                    Some(file) => file,
                    None => {
                        let (mut up, mut folder) = (0, top.clone());
                        loop {
                            let part = tree.part_in(&folder, &place.file);
                            let next = whole.part(part.clone(), up, name);
                            match part {
                                Part::Folder(inner) => (up, folder) = (next, inner),
                                _ => break next,
                            }
                        }
                    }
                };
                if place.is_top() { file } else { whole.part(Part::Item((*place).clone()), file, name) }
            };
            at.insert(place, node);
            fates.resize(whole.nodes.len(), [false; 4]);
            first_line.resize(whole.nodes.len(), 0);
            first_line[node] = about.line;
            let block = &mut whole.nodes[node].block;
            block.kind = about.kind;
            block.lines = about.lines;
            let counted = usize::from(!place.is_top());
            let function = usize::from(about.kind == Some(ItemKind::Function));
            // The top level of a file is as its whole text, and stands for the
            // file: that changed with anything in it.
            let fate = match *change {
                None => 0,
                Some(Change::Added) => 1,
                Some(Change::Removed) => 2,
                Some(Change::Changed) => 3,
            };
            let mut up = Some(node);
            while let Some(here) = up {
                fates[here][fate] = true;
                let Node { block, up: next, .. } = &mut whole.nodes[here];
                if here != node {
                    block.lines += if place.is_top() { about.lines } else { 0 };
                }
                block.functions += function;
                block.changed += counted * usize::from(change.is_some());
                up = *next;
            }
        }
        for (node, fate) in whole.nodes.iter_mut().zip(&fates) {
            node.block.change = match fate {
                [_, false, false, false] => None,
                [false, true, false, false] => Some(Change::Added),
                [false, false, true, false] => Some(Change::Removed),
                _ => Some(Change::Changed),
            };
        }
        // What is in a file, as it is written there.
        for at in 0..whole.nodes.len() {
            if matches!(whole.nodes[at].block.part, Part::File(_)) {
                whole.nodes[at].parts.sort_by_key(|part| first_line[*part]);
            }
        }
        let uses = self.uses(&places).into_iter();
        let uses =
            uses.map(|d| Arrow { from: at[&d.from], to: at[&d.to], uses: d.uses, change: d.change, notes: d.notes });
        whole.uses = uses.collect();
        // A type that is named ties the two together, though it isn't drawn.
        let naming = self.now.uses.iter().filter(|(_, uses)| uses.types > 0);
        let naming = naming.filter_map(|((from, to), _)| Some((*at.get(from)?, *at.get(to)?, true)));
        let drawn = whole.uses.iter().map(|one| (one.from, one.to, one.uses.calls + one.uses.types > 0));
        // So does what may be used, where both ends are shown.
        let unsure = self.now.unsure.iter().flat_map(|one| {
            let shown = |places: &BTreeSet<Place>| places.iter().filter_map(|place| at.get(place).copied()).collect();
            let (by, of): (Vec<usize>, Vec<usize>) = (shown(&one.by), shown(&one.of));
            let first = by.first().copied().zip(of.first().copied());
            let all = first.map(|(user, used)| {
                let of = of.into_iter().map(move |of| (user, of, true));
                by.into_iter().map(move |by| (by, used, true)).chain(of)
            });
            all.into_iter().flatten()
        });
        whole.tell_apart(&drawn.chain(naming).chain(unsure).collect::<Vec<_>>());
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph::{Graph, Unsure};
    use super::super::scene::Options;
    use super::super::scene::tests::{graph, shop};
    use super::*;

    fn whole(now: &Graph) -> Whole {
        Sight { now, before: None, options: Options::default() }.whole()
    }

    /// The parts, each as far in as it is.
    fn outline(whole: &Whole) -> Vec<String> {
        fn add(whole: &Whole, at: usize, deep: usize, to: &mut Vec<String>) {
            to.push(format!("{}{}", "  ".repeat(deep), whole.nodes[at].block.label));
            for part in &whole.nodes[at].parts {
                add(whole, *part, deep + 1, to);
            }
        }
        let mut lines = Vec::new();
        for part in &whole.nodes[0].parts {
            add(whole, *part, 0, &mut lines);
        }
        lines
    }

    fn named(whole: &Whole, arrows: &[Arrow]) -> Vec<String> {
        let name = |at: usize| &whole.nodes[at].block.label;
        arrows.iter().map(|a| format!("{} > {} {}", name(a.from), name(a.to), a.uses.calls + a.uses.types)).collect()
    }

    #[test]
    fn everything_is_in_what_holds_it() {
        let now = shop();
        let whole = whole(&now);
        let expected = [
            "app",
            "  main.rs",
            "    main",
            "  view",
            "    view.rs",
            "      draw",
            "    list.rs",
            "      rows",
            "core",
            "  lib.rs",
            "    Cart",
            "    Cart::total",
            "  store",
            "    disk.rs",
            "      read",
            "    mod.rs",
            "      load",
        ];
        assert_eq!(outline(&whole), expected);
        let of = |label: &str| whole.nodes.iter().find(|n| n.block.label == label).unwrap();
        assert_eq!((whole.nodes[0].block.functions, of("app").block.functions, of("store").block.functions), (6, 3, 2));
        assert_eq!((of("store").block.lines, of("mod.rs").block.lines, of("load").block.lines), (200, 100, 10));
        for (at, node) in whole.nodes.iter().enumerate() {
            assert_eq!(whole.find(&node.block.part), Some(at));
            assert!(node.up.is_none_or(|up| up < at && whole.nodes[up].parts.contains(&at)));
        }
    }

    #[test]
    fn arrows_go_between_what_can_be_told_apart() {
        let now = shop();
        let whole = whole(&now);
        // Each use once, where it crosses from one part into another.
        let mut between = named(&whole, &whole.between());
        between.sort();
        assert_eq!(
            between,
            ["app > core 2", "lib.rs > store 1", "main.rs > view 1", "mod.rs > disk.rs 1", "view.rs > list.rs 1"]
        );

        // With `app` closed, and `core` open down to its files.
        let app = whole.find(&Part::Folder("app/src".into())).unwrap();
        let core = whole.find(&Part::Folder("core/src".into())).unwrap();
        let stands: Vec<usize> = (0..whole.nodes.len())
            .map(|at| {
                let closed = |n: &usize| *n == app || matches!(whole.nodes[*n].block.part, Part::File(_));
                std::iter::once(at).chain(whole.above(at)).filter(closed).last().unwrap_or(at)
            })
            .collect();
        let of = |part: usize| named(&whole, &whole.arrows_of(part, &stands));
        assert_eq!(of(core), ["app > core 2"]);
        assert_eq!(of(app), ["app > lib.rs 1", "app > mod.rs 1"]);
        // A function in a file that is closed, by itself.
        let item = |file: &str, name: &str| Part::Item(Place { file: file.into(), name: name.into(), nth: 0 });
        let load = whole.find(&item("core/src/store/mod.rs", "load")).unwrap();
        assert_eq!(of(load), ["app > load 1", "lib.rs > load 1", "load > disk.rs 1"]);
        let draw = whole.find(&item("app/src/view.rs", "draw")).unwrap();
        assert_eq!(of(draw), ["main > draw 1", "draw > rows 1"], "all in `app`, which is closed");
    }

    #[test]
    fn what_changed_is_told_of_all_it_is_in() {
        let before = shop();
        let mut now = shop();
        now.places.retain(|place, _| &*place.file != "core/src/store/disk.rs");
        now.uses.retain(|(from, to), _| now.places.contains_key(from) && now.places.contains_key(to));
        let new = graph(&["net/src/lib.rs fetch"], &[]);
        now.places.extend(new.places);
        let total = Place { file: "core/src/lib.rs".into(), name: "Cart::total".into(), nth: 0 };
        now.places.get_mut(&total).unwrap().text = 1;
        let whole = Sight { now: &now, before: Some(&before), options: Options::default() }.whole();
        let of = |label: &str| {
            let block = &whole.nodes.iter().find(|n| n.block.label == label).unwrap().block;
            (block.change, block.changed)
        };
        assert_eq!(of("app"), (None, 0));
        assert_eq!(of("net"), (Some(Change::Added), 1));
        assert_eq!(of("disk.rs"), (Some(Change::Removed), 1));
        assert_eq!(of("store"), (Some(Change::Changed), 1));
        assert_eq!(of("core"), (Some(Change::Changed), 2));
        assert_eq!(of("Cart"), (None, 0));
        let gone: Vec<_> = whole.uses.iter().filter(|a| a.change == Some(Change::Removed)).cloned().collect();
        assert_eq!(gone.len(), 1, "`load` read it; a type that was only named isn't counted");

        // What is in no function: the file changed all the same.
        let mut now = shop();
        now.places.get_mut(&Place::top("app/src/main.rs".into())).unwrap().text = 1;
        let whole = Sight { now: &now, before: Some(&before), options: Options::default() }.whole();
        let of = |label: &str| whole.nodes.iter().find(|n| n.block.label == label).unwrap().block.change;
        assert_eq!((of("main.rs"), of("app")), (Some(Change::Changed), Some(Change::Changed)));
        assert_eq!((of("main"), of("core")), (None, None));
    }

    /// The parts of `up` that belong together: isles, and the pieces of each.
    fn together(whole: &Whole, up: usize) -> Vec<Vec<Vec<&str>>> {
        let mut isles: BTreeMap<usize, BTreeMap<usize, Vec<&str>>> = BTreeMap::new();
        for part in &whole.nodes[up].parts {
            let node = &whole.nodes[*part];
            isles.entry(node.isle).or_default().entry(node.piece).or_default().push(&node.block.label);
        }
        isles.into_values().map(|pieces| pieces.into_values().collect()).collect()
    }

    #[test]
    fn folders_that_have_nothing_to_do_with_each_other_are_told_apart() {
        let mut now = graph(
            &[
                "pack/main.py pack",
                "pack/sign.py sign",
                "src/app.ts main",
                "src/cart.ts Cart",
                "src/views/list.ts rows",
                "src/views/old.ts old",
                "src-tauri/src/lib.rs load",
                "strip/main.py strip",
                "vite.config.ts",
            ],
            &[
                ("pack/main.py pack", "pack/sign.py sign"),
                ("src/app.ts main", "src-tauri/src/lib.rs load"),
                ("src/app.ts main", "src/views/list.ts rows"),
            ],
        );
        // A file that has to do with nothing is no folder to set apart. The
        // two sides are in different languages.
        let wanted =
            vec![vec![vec!["pack"]], vec![vec!["src-tauri"], vec!["src", "vite.config.ts"]], vec![vec!["strip"]]];
        assert_eq!(together(&whole(&now), 0), wanted);

        // What isn't code stands with what has to do with it, and joins
        // nothing.
        let one = |from: &str, to: &str| super::super::said::Said {
            from: from.into(),
            to: Some(to.into()),
            outside: !to.contains('#'),
            label: "Asks".into(),
            seen: String::new(),
        };
        now.say(&[one("pack/main.py#pack", "Sentry"), one("strip/main.py#strip", "Sentry")]);
        assert_eq!(together(&whole(&now), 0)[0], [["Sentry", "pack"]]);
        assert_eq!(together(&whole(&now), 0).len(), 3);
        // What was said to join two of them does, as two programs.
        now.say(&[one("pack/main.py#pack", "strip/main.py#strip")]);
        assert_eq!(together(&whole(&now), 0)[0], [vec!["Sentry", "pack"], vec!["strip"]]);
    }

    #[test]
    fn folders_that_may_have_to_do_with_each_other_are_not_told_apart() {
        let mut now = graph(&["app/main.go main", "cart/cart.go New", "pack/main.go pack", "user/user.go New"], &[]);
        assert_eq!(together(&whole(&now), 0).len(), 4);
        let place =
            |(file, name): (&str, &str)| now.places.keys().find(|p| &*p.file == file && &*p.name == name).cloned();
        let by = place(("app/main.go", "main"));
        let of = [("cart/cart.go", "New"), ("user/user.go", "New")].map(place);
        now.unsure = [Unsure { by: by.into_iter().collect(), of: of.into_iter().flatten().collect() }].into();
        assert_eq!(together(&whole(&now), 0), [vec![vec!["app", "cart", "user"]], vec![vec!["pack"]]]);

        // What isn't shown ties nothing to what is.
        now.places.get_mut(&Place { file: "app/main.go".into(), name: "main".into(), nth: 0 }).unwrap().test = true;
        assert_eq!(together(&whole(&now), 0).len(), 4);
        let options = Options { tests: true, ..Options::default() };
        assert_eq!(together(&Sight { now: &now, before: None, options }.whole(), 0).len(), 2);
    }

    #[test]
    fn saying_something_of_two_places_parts_nothing() {
        let mut now = graph(&["a/x.rs f", "b/y.rs Y", "c/z.rs z"], &[("a/x.rs f", "b/y.rs Y")]);
        let wanted = [vec![vec!["a", "b"]], vec![vec!["c"]]];
        assert_eq!(together(&whole(&now), 0), wanted);
        let said = super::super::said::Said {
            from: "a/x.rs#f".into(),
            to: Some("b/y.rs#Y".into()),
            outside: false,
            label: "Fills it".into(),
            seen: String::new(),
        };
        now.say(&[said]);
        let uses = now.uses.values().next().unwrap();
        assert_eq!((uses.calls, uses.types, uses.said), (0, 1, 1), "it only names the type");
        assert_eq!(together(&whole(&now), 0), wanted);
    }

    #[test]
    fn the_sides_of_a_tauri_app_belong_together_though_nothing_is_known_to_join_them() {
        // The windows are in files that aren't read, such as Vue's.
        let places = [
            "app/pack/main.py pack",
            "app/src-tauri/src/lib.rs load",
            "app/src/main.ts start",
            "app/tools/make.js make",
            "web/src/main.ts home",
        ];
        let isles = |uses: &[(&str, &str)]| {
            let whole = whole(&graph(&places, uses));
            let isles = together(&whole, 0).into_iter();
            let isles = isles.map(|isle| isle.into_iter().map(|piece| piece.join("+")).collect::<Vec<_>>().join(" "));
            isles.collect::<Vec<_>>()
        };
        assert_eq!(isles(&[]), ["pack", "src-tauri src tools", "web"]);
        // It is known what calls the Rust side: that, and nothing else.
        let calls = [("app/src/main.ts start", "app/src-tauri/src/lib.rs load")];
        assert_eq!(isles(&calls), ["pack", "src-tauri src", "tools", "web"]);
    }

    #[test]
    fn files_beside_folders_stay_with_the_same_as_code_is_written() {
        let of = |lines: [usize; 2]| {
            let mut now = graph(&["api/a.ts a", "eslint.config.ts", "web/b.ts b", "web/c.ts c"], &[]);
            for (file, lines) in ["api/a.ts", "web/b.ts"].into_iter().zip(lines) {
                now.places.get_mut(&Place::top(file.into())).unwrap().lines = lines;
            }
            let whole = whole(&now);
            let isles = together(&whole, 0).into_iter().map(|isle| isle.concat().join(" "));
            isles.collect::<Vec<_>>()
        };
        // With those that have most files, whichever has more lines now.
        let wanted = ["api", "eslint.config.ts web"];
        assert_eq!(
            (of([300, 100]), of([100, 300])),
            (wanted.map(str::to_owned).into(), wanted.map(str::to_owned).into())
        );
    }

    #[test]
    fn what_ties_folders_together_may_be_elsewhere_or_not_drawn() {
        let places = [
            "app/main.rs main",
            "lib/a/one.rs one",
            "lib/b/two.rs two",
            "lib/b/two.rs Two",
            "lib/c/three.rs three",
            "lib/all.rs",
        ];
        let of_lib = |uses: &[(&str, &str)]| {
            let now = graph(&places, uses);
            let whole = whole(&now);
            let lib = whole.find(&Part::Folder("lib".into())).expect("it has a file of its own");
            let folders = |isle: Vec<Vec<&str>>| {
                let labels = isle.concat().into_iter().filter(|label| *label != "all.rs");
                labels.collect::<Vec<_>>().join(" ")
            };
            together(&whole, lib).into_iter().map(folders).collect::<Vec<_>>()
        };
        assert_eq!(of_lib(&[]), ["a", "b", "c"]);
        // By `main`, which uses both.
        let through = [("app/main.rs main", "lib/a/one.rs one"), ("app/main.rs main", "lib/b/two.rs two")];
        assert_eq!(of_lib(&through), ["a b", "c"]);
        // A type that is only named.
        assert_eq!(of_lib(&[("lib/c/three.rs three", "lib/b/two.rs Two")]), ["a", "b c"]);
    }

    #[test]
    fn a_folder_that_is_passed_over_is_found_by_what_is_in_it() {
        let now = graph(&["crates/app/src/main.rs main", "crates/core/src/lib.rs load", "xtask/src/main.rs run"], &[]);
        let whole = whole(&now);
        let at = |folder: &str| {
            let at = whole.nearest(&Part::Folder(folder.into()));
            at.map(|at| whole.nodes[at].block.label.as_str())
        };
        assert_eq!(at("crates/core"), Some("core"));
        assert_eq!(at("crates/core/src"), Some("core"));
        assert_eq!(at("crates"), Some(""), "the project, which has both");
        assert_eq!(at(""), Some(""));
        assert_eq!(at("docs"), None);
    }

    #[test]
    fn a_project_of_one_file_and_of_none() {
        let now = graph(&["main.py run"], &[]);
        assert_eq!(outline(&whole(&now)), ["main.py", "  run"]);
        let none = Graph::default();
        assert_eq!(whole(&none).nodes.len(), 1);
    }
}
