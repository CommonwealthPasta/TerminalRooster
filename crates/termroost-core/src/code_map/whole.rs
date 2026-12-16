//! The whole project at once: every folder, file and function, each in the
//! one that holds it, and which uses which among all of them. How much of
//! that can be told apart is up to how closely one looks, so arrows are
//! given for the parts that can ([`Whole::arrows_of`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::graph::Place;
use super::outline::ItemKind;
use super::scene::{Arrow, Block, Change, Part, Sight, Strand, label, tree_of};

/// A part, the one it is in, and what is in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub block: Block,
    /// Its place among [`Whole::nodes`]; `None` for the project itself.
    pub up: Option<usize>,
    pub parts: Vec<usize>,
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
        self.nodes.push(Node { block: empty(part, label), up: Some(up), parts: Vec::new() });
        at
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
        whole.nodes.push(Node { block: empty(project, String::new()), up: None, parts: Vec::new() });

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
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph::Graph;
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
