//! Where the parts of the map go: in columns, so that arrows run from left
//! to right. What uses the others stands left, what is used stands right,
//! and what is outside stands at the two ends.
//!
//! Parts stay where they are while the project changes: one that is new
//! goes below the others of its column.

use std::collections::HashMap;

use iced::{Point, Rectangle, Size};
use termroost_core::code_map::graph::Note;
use termroost_core::code_map::scene::{Arrow, Block, Part, Scene};

pub const HEIGHT: f32 = 46.0;
const MIN_WIDTH: f32 = 110.0;
const MAX_WIDTH: f32 = 260.0;
/// About how wide a letter of a part's name is.
const LETTER: f32 = 7.4;
/// Between two columns, at least: arrows need room to bend.
const COLUMN_GAP: f32 = 80.0;
const ROW_GAP: f32 = 18.0;
/// Between what is arranged and what has to do with nothing.
const BAND_GAP: f32 = 48.0;

/// Where each part of a [`Scene`] is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub places: Vec<Rectangle>,
    pub size: Size,
}

/// How wide a part is drawn.
fn width(block: &Block) -> f32 {
    (block.label.chars().count() as f32 * LETTER + 28.0).clamp(MIN_WIDTH, MAX_WIDTH)
}

/// What is written on an arrow of which this was said.
pub fn tag(notes: &[Note]) -> Option<String> {
    let cut = |label: &str, most: usize| {
        let long = label.chars().count() > most;
        label.chars().take(if long { most - 1 } else { most }).chain(long.then_some('…')).collect::<String>()
    };
    match notes {
        [] => None,
        [one] => Some(cut(&one.label, 30)),
        [one, rest @ ..] => Some(format!("{} +{}", cut(&one.label, 24), rest.len())),
    }
}

/// How wide what is written on an arrow is drawn.
pub fn tag_width(tag: &str) -> f32 {
    tag.chars().count() as f32 * 6.2 + 14.0
}

/// The room between two columns: what is written on an arrow goes there,
/// with some of the arrow to see at either end.
fn gap(scene: &Scene) -> f32 {
    let tags = scene.arrows.iter().filter_map(|a| tag(&a.notes));
    tags.map(|tag| tag_width(&tag) + 64.0).fold(COLUMN_GAP, f32::max)
}

/// How much an arrow stands for.
pub fn strength(arrow: &Arrow) -> u32 {
    arrow.uses.calls + arrow.uses.types + arrow.uses.said
}

/// Uses between parts, each way, by how much.
#[derive(Clone, Debug)]
pub struct Ties {
    uses: Vec<Vec<(usize, f32)>>,
    used_by: Vec<Vec<(usize, f32)>>,
}

impl Ties {
    fn of(scene: &Scene) -> Ties {
        let mut ties = Ties::none(scene.blocks.len());
        scene.arrows.iter().for_each(|arrow| ties.add(arrow.from, arrow.to, arrow));
        ties
    }

    /// Between so many parts, none yet.
    pub fn none(parts: usize) -> Ties {
        Ties { uses: vec![Vec::new(); parts], used_by: vec![Vec::new(); parts] }
    }

    /// That `from` uses `to` as much as `arrow` says.
    pub fn add(&mut self, from: usize, to: usize, arrow: &Arrow) {
        // One that is gone counts a little: it is still drawn.
        let weight = strength(arrow).max(1) as f32;
        self.uses[from].push((to, weight));
        self.used_by[to].push((from, weight));
    }

    /// Those between `groups` of the parts.
    pub fn between(&self, groups: &[Vec<usize>]) -> Ties {
        let group_of: HashMap<usize, usize> =
            groups.iter().enumerate().flat_map(|(at, group)| group.iter().map(move |part| (*part, at))).collect();
        let mut ties = Ties::none(groups.len());
        for (at, part) in groups.iter().enumerate().flat_map(|(at, group)| group.iter().map(move |part| (at, part))) {
            let others = self.uses[*part].iter().filter_map(|(to, weight)| Some((*group_of.get(to)?, *weight)));
            for (other, weight) in others.filter(|(other, _)| *other != at) {
                ties.uses[at].push((other, weight));
                ties.used_by[other].push((at, weight));
            }
        }
        ties
    }

    pub fn alone(&self, at: usize) -> bool {
        self.uses[at].is_empty() && self.used_by[at].is_empty()
    }
}

/// Arranges all of `scene` afresh.
pub fn plan(scene: &Scene) -> Plan {
    let ties = Ties::of(scene);
    let n = scene.blocks.len();
    let inside: Vec<usize> = (0..n).filter(|&i| !scene.blocks[i].outside && !ties.alone(i)).collect();
    let alone: Vec<usize> = (0..n).filter(|&i| ties.alone(i)).collect();
    let weigh = |ends: &[(usize, f32)]| ends.iter().map(|(_, w)| w).sum::<f32>();
    let (left, right): (Vec<usize>, Vec<usize>) = (0..n)
        .filter(|&i| scene.blocks[i].outside && !ties.alone(i))
        .partition(|&i| weigh(&ties.uses[i]) >= weigh(&ties.used_by[i]));

    let mut columns = vec![left];
    columns.extend(split_tall(in_columns(&inside, &ties), inside.len()));
    columns.push(right);
    columns.retain(|column| !column.is_empty());
    untangle(&mut columns, &ties, n);

    let mut places = vec![Rectangle::default(); n];
    let tall = |count: usize| count as f32 * (HEIGHT + ROW_GAP) - ROW_GAP;
    let height = columns.iter().map(|c| tall(c.len())).fold(0.0, f32::max);
    let gap = gap(scene);
    let mut x = 0.0;
    for column in &columns {
        let wide = column.iter().map(|&i| width(&scene.blocks[i])).fold(0.0, f32::max);
        let mut y = (height - tall(column.len())) / 2.0;
        for &i in column {
            places[i] = Rectangle::new(Point::new(x, y), Size::new(wide, HEIGHT));
            y += HEIGHT + ROW_GAP;
        }
        x += wide + gap;
    }
    let mut size = Size::new((x - gap).max(0.0), height);

    // Below, in rows: what nothing is drawn to or from.
    if !alone.is_empty() {
        let room = size.width.max((alone.len() as f32).sqrt() * 2.0 * (MIN_WIDTH + ROW_GAP)).max(600.0);
        let (mut x, mut y) = (0.0, if size.height > 0.0 { size.height + BAND_GAP } else { 0.0 });
        for i in alone {
            let wide = width(&scene.blocks[i]);
            if x > 0.0 && x + wide > room {
                x = 0.0;
                y += HEIGHT + ROW_GAP;
            }
            places[i] = Rectangle::new(Point::new(x, y), Size::new(wide, HEIGHT));
            x += wide + ROW_GAP;
            size = Size::new(size.width.max(x - ROW_GAP), y + HEIGHT);
        }
    }
    Plan { places, size }
}

/// Arranges `scene` with each part that has a place in `kept` still there.
/// All afresh when none has one.
pub fn keep(scene: &Scene, kept: &HashMap<Part, Rectangle>) -> Plan {
    if !scene.blocks.iter().any(|b| kept.contains_key(&b.part)) {
        return plan(scene);
    }
    let ties = Ties::of(scene);
    let mut placed: Vec<Option<Rectangle>> = scene.blocks.iter().map(|b| kept.get(&b.part).copied()).collect();
    for i in 0..placed.len() {
        if placed[i].is_some() {
            continue;
        }
        let of = |ends: &[(usize, f32)]| ends.iter().find_map(|(j, _)| placed[*j]);
        // Right of what uses it, else left of what it uses, else where the
        // first column is.
        let x = match (of(&ties.used_by[i]), of(&ties.uses[i])) {
            (Some(user), _) => user.x + user.width + COLUMN_GAP,
            (None, Some(used)) => used.x - COLUMN_GAP - width(&scene.blocks[i]),
            (None, None) => 0.0,
        };
        // In the column that is there already, if one is about there.
        let near = placed.iter().flatten().map(|r| r.x).min_by(|a, b| (a - x).abs().total_cmp(&(b - x).abs()));
        let x = near.filter(|near| (near - x).abs() < COLUMN_GAP).unwrap_or(x);
        let wide = width(&scene.blocks[i]);
        let in_the_way = placed.iter().flatten().filter(|r| r.x < x + wide && x < r.x + r.width);
        let y = in_the_way.map(|r| r.y + r.height + ROW_GAP).fold(0.0, f32::max);
        placed[i] = Some(Rectangle::new(Point::new(x, y), Size::new(wide, HEIGHT)));
    }
    let mut places: Vec<Rectangle> = placed.into_iter().flatten().collect();
    // One may have gone left of all others.
    let left = places.iter().map(|r| r.x).fold(0.0, f32::min);
    places.iter_mut().for_each(|r| r.x -= left);
    let right = places.iter().map(|r| r.x + r.width).fold(0.0, f32::max);
    let bottom = places.iter().map(|r| r.y + r.height).fold(0.0, f32::max);
    Plan { places, size: Size::new(right, bottom) }
}

/// The parts inside in columns, what uses before what is used.
fn in_columns(inside: &[usize], ties: &Ties) -> Vec<Vec<usize>> {
    let order = in_order(inside, ties);
    let at: HashMap<usize, usize> = order.iter().enumerate().map(|(at, &i)| (i, at)).collect();
    // Each one column after the last that uses it, going by the order.
    let mut column: HashMap<usize, usize> = HashMap::new();
    for &i in &order {
        let after = ties.used_by[i].iter().filter(|(user, _)| at.get(user).is_some_and(|user| *user < at[&i]));
        let here = after.filter_map(|(user, _)| column.get(user)).map(|c| c + 1).max().unwrap_or(0);
        column.insert(i, here);
    }
    let deep = column.values().max().map_or(0, |c| c + 1);
    // Parts that all use one another make a chain as long as they are many:
    // the order alone is cut into as many columns as make the map about as
    // wide as it is high. A column takes the room of some three rows.
    let fewest = if inside.len() <= 12 { 4.0 } else { 3.0 };
    let most = (inside.len() as f32 / 3.0).sqrt().ceil().max(fewest) as usize;
    let mut columns = vec![Vec::new(); deep.min(most)];
    for (at, &i) in order.iter().enumerate() {
        let here = if deep > most { at * most / order.len() } else { column[&i] };
        columns[here].push(i);
    }
    columns
}

/// The parts in an order that has most uses go forward: from the ends, each
/// time the part that nothing left uses, or that uses nothing left, and
/// where all go round in circles, the one that uses most for how much it is
/// used (Eades, Lin and Smyth).
pub fn in_order(inside: &[usize], ties: &Ties) -> Vec<usize> {
    let mut left: Vec<usize> = inside.to_vec();
    let mut is_left = vec![false; ties.uses.len()];
    inside.iter().for_each(|&i| is_left[i] = true);
    // How much each uses of what is left, and is used by it.
    let weigh = |ends: &[(usize, f32)]| ends.iter().filter(|(i, _)| is_left[*i]).map(|(_, w)| w).sum::<f32>();
    let mut uses: Vec<f32> = ties.uses.iter().map(|ends| weigh(ends)).collect();
    let mut used: Vec<f32> = ties.used_by.iter().map(|ends| weigh(ends)).collect();
    let (mut first, mut last) = (Vec::new(), Vec::new());
    while !left.is_empty() {
        let (at, to) = if let Some(at) = left.iter().position(|&i| uses[i] == 0.0) {
            (at, &mut last)
        } else if let Some(at) = left.iter().position(|&i| used[i] == 0.0) {
            (at, &mut first)
        } else {
            // The first of several alike, so the same project looks the same.
            let gain = |at: usize| uses[left[at]] - used[left[at]];
            let best = (1..left.len()).fold(0, |best, at| if gain(at) > gain(best) { at } else { best });
            (best, &mut first)
        };
        let gone = left.remove(at);
        to.push(gone);
        ties.used_by[gone].iter().for_each(|(i, w)| uses[*i] -= w);
        ties.uses[gone].iter().for_each(|(i, w)| used[*i] -= w);
    }
    last.reverse();
    first.extend(last);
    first
}

/// Columns too tall for how many parts there are, as several.
fn split_tall(columns: Vec<Vec<usize>>, parts: usize) -> Vec<Vec<usize>> {
    let most = ((parts as f32 * 3.0).sqrt() * 1.3).ceil().max(8.0) as usize;
    let split = |column: Vec<usize>| {
        let pieces = column.len().div_ceil(most).max(1);
        let tall = column.len().div_ceil(pieces).max(1);
        column.chunks(tall).map(<[usize]>::to_vec).collect::<Vec<_>>()
    };
    columns.into_iter().flat_map(split).collect()
}

/// Puts the parts of each column at about the height of those they are tied
/// to, so that fewer arrows cross.
fn untangle(columns: &mut [Vec<usize>], ties: &Ties, n: usize) {
    let mut height = vec![0.5; n];
    let note = |column: &[usize], height: &mut Vec<f32>| {
        for (at, &i) in column.iter().enumerate() {
            height[i] = (at as f32 + 0.5) / column.len() as f32;
        }
    };
    columns.iter().for_each(|column| note(column, &mut height));
    for _ in 0..12 {
        for column in columns.iter_mut() {
            let wanted = |i: usize| {
                let ends = || ties.uses[i].iter().chain(&ties.used_by[i]);
                // A hundred uses pull more than one, not a hundred times.
                let weight: f32 = ends().map(|(_, w)| w.sqrt()).sum();
                ends().map(|(j, w)| height[*j] * w.sqrt()).sum::<f32>() / weight.max(f32::EPSILON)
            };
            let mut by: Vec<(f32, usize)> = column.iter().map(|&i| (wanted(i), i)).collect();
            by.sort_by(|a, b| a.0.total_cmp(&b.0));
            *column = by.into_iter().map(|(_, i)| i).collect();
            note(column, &mut height);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use termroost_core::code_map::graph::Uses;

    /// Parts by name (`(x)`: outside) and what uses what.
    fn scene(blocks: &[&str], arrows: &[(&str, &str)]) -> Scene {
        let at = |name: &str| blocks.iter().position(|b| b.trim_matches(['(', ')']) == name).unwrap();
        Scene {
            blocks: blocks
                .iter()
                .map(|name| Block {
                    part: Part::File(name.trim_matches(['(', ')']).into()),
                    label: (*name).to_owned(),
                    outside: name.starts_with('('),
                    kind: None,
                    functions: 1,
                    lines: 1,
                    change: None,
                    changed: 0,
                })
                .collect(),
            arrows: arrows
                .iter()
                .map(|(from, to)| Arrow {
                    from: at(from),
                    to: at(to),
                    uses: Uses { calls: 1, ..Uses::default() },
                    change: None,
                    notes: Vec::new(),
                })
                .collect(),
        }
    }

    fn apart(plan: &Plan) {
        for (i, a) in plan.places.iter().enumerate() {
            assert!(a.x >= 0.0 && a.y >= 0.0 && a.x + a.width <= plan.size.width + 0.1, "{a:?} in {:?}", plan.size);
            assert!(a.y + a.height <= plan.size.height + 0.1, "{a:?} in {:?}", plan.size);
            for b in &plan.places[i + 1..] {
                assert!(a.intersection(b).is_none(), "{a:?} over {b:?}");
            }
        }
    }

    #[test]
    fn what_uses_stands_left_of_what_is_used() {
        let scene = scene(
            &["disk", "main", "store", "(app)", "(net)"],
            &[("main", "store"), ("store", "disk"), ("app", "main"), ("disk", "net")],
        );
        let plan = plan(&scene);
        apart(&plan);
        let x = |i: usize| plan.places[i].x;
        assert!(x(3) < x(1) && x(1) < x(2) && x(2) < x(0) && x(0) < x(4), "{:?}", plan.places);
    }

    #[test]
    fn a_crowd_that_uses_one_another_is_no_endless_row() {
        let names: Vec<String> = (0..60).map(|i| format!("part{i:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut uses = Vec::new();
        for i in 0..60 {
            for step in [1, 7, 13] {
                uses.push((names[i], names[(i + step) % 60]));
            }
        }
        let plan = plan(&scene(&names, &uses));
        apart(&plan);
        let ratio = plan.size.width / plan.size.height;
        assert!((0.4..6.0).contains(&ratio), "{:?}", plan.size);
    }

    #[test]
    fn there_is_room_for_what_is_written_on_an_arrow() {
        let mut scene = scene(&["a", "b"], &[("a", "b")]);
        let note = |label: &str| Note { label: label.into(), stale: false };
        scene.arrows[0].notes = vec![note("GET /orders/{id}/lines?all=true&page=2"), note("POST /orders")];
        let tag = tag(&scene.arrows[0].notes).unwrap();
        assert_eq!(tag, "GET /orders/{id}/lines?… +1");
        let plan = plan(&scene);
        let between = plan.places[1].x - (plan.places[0].x + plan.places[0].width);
        assert!(between > tag_width(&tag) + 40.0, "{between}");
    }

    #[test]
    fn what_has_to_do_with_nothing_goes_below() {
        let plan = plan(&scene(&["a", "b", "c", "d"], &[("a", "b")]));
        apart(&plan);
        assert!(plan.places[2].y > plan.places[0].y + HEIGHT && plan.places[3].y == plan.places[2].y);
        assert!(plan.places[2].y > plan.places[1].y + HEIGHT);
    }

    #[test]
    fn parts_stay_where_they_are() {
        let before = scene(&["a", "b", "c"], &[("a", "b"), ("b", "c")]);
        let first = plan(&before);
        let kept: HashMap<Part, Rectangle> =
            before.blocks.iter().map(|b| b.part.clone()).zip(first.places.iter().copied()).collect();
        // `b` is gone; `d`, which `a` uses, is new.
        let after = scene(&["a", "c", "d"], &[("a", "d"), ("d", "c")]);
        let second = keep(&after, &kept);
        apart(&second);
        assert_eq!((second.places[0], second.places[1]), (first.places[0], first.places[2]));
        assert_eq!(keep(&before, &HashMap::new()), first, "nothing to keep");
    }
}
