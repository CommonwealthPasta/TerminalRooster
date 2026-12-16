//! Where the parts go when the whole project is shown: each in the one that
//! holds it, larger the more code it has. Side by side, what uses the others
//! stands more to the left, and what is used more to the right.
//!
//! Parts stay about where they are while the project changes: each keeps
//! its column, and makes room for what is new in it.

use std::collections::HashMap;

use iced::{Point, Rectangle, Size};
use termroost_core::code_map::scene::{Arrow, Block, Part};
use termroost_core::code_map::whole::Whole;

use super::layout::{Ties, in_order};

/// How wide the map is for its height, until it is known what space there is.
const SHAPE: f32 = 1.3;
/// How many pixels a function of one line gets, about, where the map is
/// drawn at its own size: enough to read its name in.
const ROOM: f32 = 1000.0;
/// How wide a part is best for its height: a function is a line of text,
/// others have more in them.
const LINE: f32 = 4.6;
const FILE: f32 = 1.9;
const FOLDER: f32 = 1.3;
/// How much more room a part with more in it gets than the one beside it:
/// with 1, as much more as it has, and small parts would be slivers.
const EVEN: f32 = 0.72;
/// No file or folder gets less than this much of what it is in: there has to
/// be room for a name. Less where there are many.
const LEAST: f32 = 0.03;
const MANY: usize = 6;
/// The room over what is in a part, for its name: at least so much, and so
/// much of how large it is.
const HEAD: f32 = 22.0;
const HEAD_SHARE: f32 = 0.045;
/// More parts than this are put into columns the simple way.
const MOST_WEIGHED: usize = 400;

/// Where each part of a [`Whole`] is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nest {
    /// In the order of [`Whole::nodes`].
    pub places: Vec<Rectangle>,
    /// The room for each one's name, over what is in it.
    pub heads: Vec<f32>,
    pub size: Size,
    /// What stands in which column of each part.
    columns: HashMap<Part, Vec<Vec<Part>>>,
}

/// How much room a function or type gets. In steps, so that a line more
/// doesn't move everything.
fn weight(block: &Block) -> f32 {
    if block.outside {
        return 8.0;
    }
    ((block.lines as f32).sqrt() * 2.0).round().clamp(3.0, 13.0) / 2.0
}

/// Arranges all of `whole`, with `between` its parts, `shape` times as wide
/// as it is high. What was arranged before (`kept`) stays where it is.
pub fn nest(whole: &Whole, between: &[Arrow], shape: Option<f32>, kept: Option<&Nest>) -> Nest {
    let n = whole.nodes.len();
    let mut weights: Vec<f32> = whole.nodes.iter().map(|node| weight(&node.block)).collect();
    // What is in a part comes after it. Names and edges take some room too.
    for (at, node) in whole.nodes.iter().enumerate().rev() {
        if !node.parts.is_empty() || matches!(node.block.part, Part::File(_) | Part::Folder(_)) {
            weights[at] = node.parts.iter().map(|part| weights[*part]).sum::<f32>() * 1.12 + 4.0;
        }
    }
    let all = weights.first().copied().unwrap_or_default() * ROOM;
    let before = kept.filter(|kept| !kept.columns.is_empty()).map(|kept| kept.size.width / kept.size.height);
    let shape = before.or(shape).unwrap_or(SHAPE);
    let size = Size::new((all * shape).sqrt(), (all / shape).sqrt());
    // From here on, only how much each gets beside the others counts.
    for (node, weight) in whole.nodes.iter().zip(&mut weights) {
        if matches!(node.block.part, Part::File(_) | Part::Folder(_)) {
            *weight = weight.powf(EVEN);
        }
    }
    for node in &whole.nodes {
        let is_item = |at: &usize| matches!(whole.nodes[*at].block.part, Part::Item(_) | Part::Outside(_));
        let share = LEAST * MANY as f32 / node.parts.len().max(MANY) as f32;
        let least = node.parts.iter().map(|at| weights[*at]).sum::<f32>() * share;
        for at in node.parts.iter().filter(|at| !is_item(at)) {
            weights[*at] = weights[*at].max(least);
        }
    }

    // What uses what within each part, by their order in it.
    let mut order_in = vec![0; n];
    for node in &whole.nodes {
        node.parts.iter().enumerate().for_each(|(i, part)| order_in[*part] = i);
    }
    let mut ties: Vec<Ties> = whole.nodes.iter().map(|node| Ties::none(node.parts.len())).collect();
    for arrow in between {
        if let Some(up) = whole.nodes[arrow.from].up {
            ties[up].add(order_in[arrow.from], order_in[arrow.to], arrow);
        }
    }

    let mut nest = Nest { places: vec![Rectangle::default(); n], heads: vec![0.0; n], size, columns: HashMap::new() };
    if n > 0 {
        nest.places[0] = Rectangle::with_size(size);
    }
    for (at, node) in whole.nodes.iter().enumerate().filter(|(_, node)| !node.parts.is_empty()) {
        let place = nest.places[at];
        let large = (place.width * place.height).sqrt();
        let head = if at == 0 { 0.0 } else { (large * HEAD_SHARE).max(HEAD).min(place.height * 0.3) };
        nest.heads[at] = head;
        let edge = if at == 0 { 0.0 } else { (large * 0.008).clamp(2.0, 18.0) };
        let room = Rectangle {
            x: place.x + edge,
            y: place.y + head,
            width: (place.width - 2.0 * edge).max(1.0),
            height: (place.height - head - edge).max(1.0),
        };
        let part = &node.block.part;
        let before = kept.and_then(|kept| kept.columns.get(part));
        let columns = before.and_then(|before| keep_columns(whole, at, before, &weights));
        let columns = columns.unwrap_or_else(|| {
            let (alone, tied): (Vec<usize>, Vec<usize>) = (0..node.parts.len()).partition(|i| ties[at].alone(*i));
            let order = in_order(&tied, &ties[at]).into_iter().chain(alone);
            let order: Vec<usize> = order.map(|i| node.parts[i]).collect();
            let about: Vec<(f32, f32)> =
                order.iter().map(|part| (weights[*part], wanted(&whole.nodes[*part].block))).collect();
            let mut left = order.into_iter();
            in_columns(&about, room.size()).into_iter().map(|many| left.by_ref().take(many).collect()).collect()
        });
        place_columns(&columns, room, &weights, (large * 0.007).clamp(3.0, 16.0), &mut nest.places);
        let named = |column: &Vec<usize>| column.iter().map(|at| whole.nodes[*at].block.part.clone()).collect();
        nest.columns.insert(part.clone(), columns.iter().map(named).collect());
    }
    nest
}

fn wanted(block: &Block) -> f32 {
    match block.part {
        Part::Item(_) | Part::Outside(_) => LINE,
        Part::File(_) => FILE,
        Part::Folder(_) => FOLDER,
    }
}

/// The columns of a part as they were, with what is new in the one that has
/// least. `None` when nothing of them is left.
fn keep_columns(whole: &Whole, up: usize, before: &[Vec<Part>], weights: &[f32]) -> Option<Vec<Vec<usize>>> {
    let there = |part: &Part| whole.find(part).filter(|at| whole.nodes[*at].up == Some(up));
    let mut columns: Vec<Vec<usize>> = before.iter().map(|column| column.iter().filter_map(there).collect()).collect();
    columns.retain(|column| !column.is_empty());
    if columns.is_empty() {
        return None;
    }
    let mut is_placed = vec![false; whole.nodes.len()];
    columns.iter().flatten().for_each(|at| is_placed[*at] = true);
    let heavy = |column: &Vec<usize>| column.iter().map(|at| weights[*at]).sum::<f32>();
    for new in whole.nodes[up].parts.iter().filter(|part| !is_placed[**part]) {
        let least = columns.iter_mut().min_by(|a, b| heavy(a).total_cmp(&heavy(b)));
        least.expect("there is one").push(*new);
    }
    Some(columns)
}

/// How far a part this wide and high is from how it is best: 1 is just so.
fn off(width: f32, height: f32, wanted: f32) -> f32 {
    let shape = width / height.max(f32::EPSILON) / wanted;
    shape.max(1.0 / shape.max(f32::EPSILON)).min(1000.0)
}

/// How many parts go into each column, in their order, so that they come
/// out closest to the shape each is best in. `parts` has how much room each
/// gets, and that shape.
fn in_columns(parts: &[(f32, f32)], room: Size) -> Vec<usize> {
    let all: f32 = parts.iter().map(|(weight, _)| weight).sum();
    let per = room.width * room.height / all.max(f32::EPSILON);
    let n = parts.len();
    // Of one column: how far off what is in it is.
    let cost = |column: &[(f32, f32)]| -> f32 {
        let width = column.iter().map(|(weight, _)| weight).sum::<f32>() * per / room.height;
        column.iter().map(|(weight, wanted)| off(width, weight * per / width, *wanted).powi(2)).sum()
    };
    if n > MOST_WEIGHED {
        // As many columns, all about as wide, as make the cells so.
        let shape = parts.iter().map(|(_, wanted)| wanted).sum::<f32>() / n as f32;
        let columns = (n as f32 * room.width / room.height / shape).sqrt().ceil().max(1.0) as usize;
        let mut counts = vec![0; columns];
        let mut before = 0.0;
        for (weight, _) in parts {
            let at = ((before + weight / 2.0) / all * columns as f32) as usize;
            counts[at.min(columns - 1)] += 1;
            before += weight;
        }
        counts.retain(|count| *count > 0);
        return counts;
    }
    // The best way to arrange the first so many, and where its last column
    // starts.
    let mut best: Vec<(f32, usize)> = vec![(0.0, 0)];
    for end in 1..=n {
        let starts = (end.saturating_sub(100)..end).map(|start| (best[start].0 + cost(&parts[start..end]), start));
        best.push(starts.min_by(|a, b| a.0.total_cmp(&b.0)).expect("there is one"));
    }
    let mut counts = Vec::new();
    let mut end = n;
    while end > 0 {
        let start = best[end].1;
        counts.push(end - start);
        end = start;
    }
    counts.reverse();
    counts
}

/// Fills `room` with the columns, with `gap` between the parts.
fn place_columns(columns: &[Vec<usize>], room: Rectangle, weights: &[f32], gap: f32, places: &mut [Rectangle]) {
    let heavy = |column: &[usize]| column.iter().map(|at| weights[*at]).sum::<f32>();
    let all: f32 = columns.iter().map(|column| heavy(column)).sum();
    let mut x = room.x;
    for column in columns {
        let weight = heavy(column);
        let width = room.width * weight / all.max(f32::EPSILON);
        let mut y = room.y;
        for at in column {
            let height = room.height * weights[*at] / weight.max(f32::EPSILON);
            // No more than leaves something of a small part.
            let (across, down) = (gap.min(width * 0.2), gap.min(height * 0.2));
            places[*at] =
                Rectangle::new(Point::new(x + across / 2.0, y + down / 2.0), Size::new(width - across, height - down));
            y += height;
        }
        x += width;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use termroost_core::code_map::graph::{About, Graph, Place, Uses};
    use termroost_core::code_map::outline::ItemKind;
    use termroost_core::code_map::scene::{Options, Sight};

    use super::*;

    /// A map of files with functions of so many lines in them, and what
    /// uses what.
    fn graph(files: &[(&str, &[(&str, usize)])], uses: &[(&str, &str)]) -> Graph {
        let mut graph = Graph::default();
        let mut called = BTreeMap::new();
        for (file, functions) in files {
            let about = About { kind: None, line: 0, lines: 100, test: false, text: 0 };
            graph.places.insert(Place::top((*file).into()), about);
            for (line, (name, lines)) in functions.iter().enumerate() {
                let place = Place { file: (*file).into(), name: (*name).into(), nth: 0 };
                let kind = Some(ItemKind::Function);
                graph.places.insert(place.clone(), About { kind, line, lines: *lines, ..about });
                called.insert(*name, place);
            }
        }
        for (from, to) in uses {
            let ends = (called[from].clone(), called[to].clone());
            graph.uses.insert(ends, Uses { calls: 1, ..Uses::default() });
        }
        graph
    }

    fn whole(graph: &Graph) -> Whole {
        Sight { now: graph, before: None, options: Options::default() }.whole()
    }

    /// Each part is in the one that holds it, below its name, and beside the
    /// others.
    fn check(whole: &Whole, nest: &Nest) {
        let inside = |a: &Rectangle, b: &Rectangle| {
            a.x >= b.x - 0.1
                && a.y >= b.y - 0.1
                && a.x + a.width <= b.x + b.width + 0.1
                && a.y + a.height <= b.y + b.height + 0.1
        };
        for (at, node) in whole.nodes.iter().enumerate() {
            let place = nest.places[at];
            assert!(place.width > 0.0 && place.height > 0.0, "{:?} is {place:?}", node.block.part);
            for (i, part) in node.parts.iter().enumerate() {
                let one = nest.places[*part];
                assert!(inside(&one, &place) && one.y >= place.y + nest.heads[at], "{one:?} in {place:?}");
                for other in &node.parts[i + 1..] {
                    let shared = one.intersection(&nest.places[*other]);
                    assert!(shared.is_none_or(|s| s.width * s.height < 0.1), "{one:?} over {:?}", nest.places[*other]);
                }
            }
        }
    }

    fn place(whole: &Whole, nest: &Nest, label: &str) -> Rectangle {
        nest.places[whole.nodes.iter().position(|n| n.block.label == label).expect(label)]
    }

    #[test]
    fn what_uses_stands_left_of_what_is_used() {
        let graph = graph(
            &[
                ("core/lib.rs", &[("load", 30), ("read", 5), ("parse", 12)]),
                ("app/main.rs", &[("main", 20), ("draw", 40)]),
                ("app/view.rs", &[("rows", 9)]),
            ],
            &[("main", "load"), ("draw", "load"), ("draw", "rows"), ("load", "read"), ("read", "parse")],
        );
        let whole = whole(&graph);
        let nest = nest(&whole, &whole.between(), Some(2.0), None);
        check(&whole, &nest);
        assert!((nest.size.width / nest.size.height - 2.0).abs() < 0.01);
        let x = |label: &str| place(&whole, &nest, label).center_x();
        assert!(x("app") < x("core"));
        assert!(place(&whole, &nest, "draw").height >= place(&whole, &nest, "main").height, "it has more lines");
    }

    #[test]
    fn many_parts_come_out_in_a_shape_to_read() {
        // Both ways of making columns.
        for many in [90, 700] {
            let names: Vec<String> = (0..many).map(|i| format!("f{i:03}")).collect();
            let functions: Vec<(&str, usize)> =
                names.iter().enumerate().map(|(i, name)| (name.as_str(), 1 + i * 7 % 50)).collect();
            let graph = graph(&[("a.rs", &functions), ("b.rs", &[("other", 3)])], &[]);
            let whole = whole(&graph);
            let nest = nest(&whole, &whole.between(), None, None);
            check(&whole, &nest);
            let shapes = whole.nodes.iter().zip(&nest.places);
            let shapes =
                shapes.filter(|(node, _)| node.block.kind.is_some()).map(|(_, place)| place.width / place.height);
            let mut shapes: Vec<f32> = shapes.collect();
            shapes.sort_by(f32::total_cmp);
            let middle = shapes[shapes.len() / 2];
            assert!((2.0..9.0).contains(&middle), "{many}: {middle}");
        }
    }

    #[test]
    fn parts_keep_their_places_as_the_project_changes() {
        let uses = [("a", "b"), ("b", "c"), ("c", "d")];
        let before =
            graph(&[("w.rs", &[("a", 9), ("x", 9)]), ("x.rs", &[("b", 9)]), ("y.rs", &[("c", 9), ("d", 9)])], &uses);
        let (old, first) = (whole(&before), nest(&whole(&before), &whole(&before).between(), None, None));
        // A line more is no change of size, and `d` now uses all others.
        let after = graph(
            &[("w.rs", &[("a", 9), ("x", 10)]), ("x.rs", &[("b", 9)]), ("y.rs", &[("c", 9), ("d", 9)])],
            &[("d", "a"), ("d", "b"), ("d", "c")],
        );
        let new = whole(&after);
        let same = nest(&new, &new.between(), None, Some(&first));
        let near = |a: &Rectangle, b: &Rectangle| {
            a.position().distance(b.position()) < 0.1 && (a.width - b.width).abs() + (a.height - b.height).abs() < 0.1
        };
        assert!(same.places.iter().zip(&first.places).all(|(a, b)| near(a, b)), "{same:?}");
        // A file more: each is in the order it was in.
        let after = graph(
            &[("w.rs", &[("a", 9)]), ("x.rs", &[("b", 9)]), ("y.rs", &[("c", 9), ("d", 9)]), ("z.rs", &[("e", 9)])],
            &uses,
        );
        let new = whole(&after);
        let second = nest(&new, &new.between(), None, Some(&first));
        check(&new, &second);
        let order = |whole: &Whole, nest: &Nest| {
            let mut files = ["w.rs", "x.rs", "y.rs"];
            files.sort_by(|a, b| {
                let (a, b) = (place(whole, nest, a), place(whole, nest, b));
                a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y))
            });
            files
        };
        assert_eq!(order(&new, &second), order(&old, &first));
    }

    #[test]
    fn a_project_with_nothing_in_it() {
        let whole = whole(&Graph::default());
        check(&whole, &nest(&whole, &[], None, None));
        assert_eq!(nest(&Whole::default(), &[], None, None).places, []);
    }
}
