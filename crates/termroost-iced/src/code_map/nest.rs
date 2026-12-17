//! Where the parts go when the whole project is shown: each in the one that
//! holds it, larger the more code it has. Side by side, what uses the others
//! stands more to the left, and what is used more to the right. Folders that
//! have nothing to do with each other stand well apart, and large parts of
//! the program a little.
//!
//! Parts stay about where they are while the project changes: each keeps
//! its column, and makes room for what is new in it. Where some come to have
//! to do with each other, or no longer do, only the gaps between them change.

use std::collections::{HashMap, HashSet};

use iced::{Rectangle, Size};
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

/// What is told apart in a part: first what has nothing to do with each
/// other, in each of those what only meets across languages, and in those the
/// parts themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum By {
    Isle,
    Piece,
    Part,
}

impl By {
    fn next(self) -> By {
        match self {
            By::Isle => By::Piece,
            By::Piece | By::Part => By::Part,
        }
    }
}

/// What lies in one place in a part: one of its parts, or several. Those were
/// put together when all was arranged, and stay so.
#[derive(Clone, Debug, PartialEq)]
enum Cell<T> {
    One(T),
    Many(Lines<T>),
}

/// Columns of cells.
#[derive(Clone, Debug, PartialEq)]
struct Lines<T> {
    /// They lie on their side: each is a row.
    are_rows: bool,
    lines: Vec<Vec<Cell<T>>>,
}

impl<T> Cell<T> {
    /// Looks at each part in it.
    fn each(&self, see: &mut impl FnMut(&T)) {
        match self {
            Cell::One(part) => see(part),
            Cell::Many(lines) => lines.lines.iter().flatten().for_each(|cell| cell.each(see)),
        }
    }

    /// The same, of what each part is `to`; without those that are nothing.
    fn map<U>(&self, to: &impl Fn(&T) -> Option<U>) -> Option<Cell<U>> {
        let lines = match self {
            Cell::One(part) => return to(part).map(Cell::One),
            Cell::Many(lines) => lines,
        };
        let line = |line: &Vec<Cell<T>>| line.iter().filter_map(|cell| cell.map(to)).collect();
        let mut left: Vec<Vec<Cell<U>>> = lines.lines.iter().map(line).collect();
        left.retain(|line| !line.is_empty());
        match &mut left[..] {
            [] => None,
            [line] if line.len() == 1 => line.pop(),
            _ => Some(Cell::Many(Lines { are_rows: lines.are_rows, lines: left })),
        }
    }
}

/// Where each part of a [`Whole`] is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nest {
    /// In the order of [`Whole::nodes`].
    pub places: Vec<Rectangle>,
    /// The room for each one's name, over what is in it.
    pub heads: Vec<f32>,
    pub size: Size,
    /// How what is in each part lies in it.
    cells: HashMap<Part, Cell<Part>>,
    /// What has nothing to do with each other stands apart.
    is_apart: bool,
}

/// How much is known of what uses what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    /// Too little to set apart what seems to have nothing to do with each
    /// other.
    Little,
    /// All but what is being asked about, such as what was just written. What
    /// is new gets a place for now, and is put by what it has to do with once
    /// that is known.
    Most,
    All,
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
pub fn nest(whole: &Whole, between: &[Arrow], shape: Option<f32>, kept: Option<&Nest>, known: Known) -> Nest {
    let n = whole.nodes.len();
    let mut weights: Vec<f32> = whole.nodes.iter().map(|node| weight(&node.block)).collect();
    // What is in a part comes after it. Names and edges take some room too.
    for (at, node) in whole.nodes.iter().enumerate().rev() {
        if !node.parts.is_empty() || matches!(node.block.part, Part::File(_) | Part::Folder(_)) {
            weights[at] = node.parts.iter().map(|part| weights[*part]).sum::<f32>() * 1.12 + 4.0;
        }
    }
    let all = weights.first().copied().unwrap_or_default() * ROOM;
    let kept = kept.filter(|kept| !kept.cells.is_empty());
    let before = kept.map(|kept| kept.size.width / kept.size.height);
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

    let as_before = kept.filter(|_| known == Known::Most).map(|kept| kept.cells.clone());
    let is_for_now = as_before.is_some();
    let mut nest = Nest {
        places: vec![Rectangle::default(); n],
        heads: vec![0.0; n],
        size,
        cells: as_before.unwrap_or_default(),
        // What stands together keeps doing so until all is arranged anew.
        is_apart: kept.map_or(known != Known::Little, |kept| kept.is_apart),
    };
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
        let mut inside = Inside {
            whole,
            weights: &weights,
            order_in: &order_in,
            ties: &ties[at],
            large,
            is_top: at == 0,
            is_apart: nest.is_apart,
            places: &mut nest.places,
        };
        let before = kept.and_then(|kept| kept.cells.get(&node.block.part));
        let cell = before.and_then(|before| inside.keep(before, &node.parts, room.size()));
        let by = if inside.is_apart { By::Isle } else { By::Part };
        let cell = cell.unwrap_or_else(|| inside.arrange(&node.parts, room.size(), by));
        inside.place(&cell, room, by);
        if is_for_now {
            continue;
        }
        let named = cell.map(&|part| Some(whole.nodes[*part].block.part.clone()));
        nest.cells.extend(named.map(|cell| (node.block.part.clone(), cell)));
    }
    nest
}

#[cfg(test)]
impl Nest {
    /// What has a place to keep has the same one in `other`.
    pub fn is_as_kept_in(&self, other: &Nest) -> bool {
        self.cells == other.cells
    }
}

fn wanted(block: &Block) -> f32 {
    match block.part {
        Part::Item(_) | Part::Outside(_) => LINE,
        Part::File(_) => FILE,
        Part::Folder(_) => FOLDER,
    }
}

/// Arranges what is in one part.
struct Inside<'a> {
    whole: &'a Whole,
    weights: &'a [f32],
    /// The place of each part among those beside it, as `ties` has them.
    order_in: &'a [usize],
    ties: &'a Ties,
    /// About how wide and high the part is.
    large: f32,
    /// It is the project itself, whose parts are the largest there are.
    is_top: bool,
    is_apart: bool,
    places: &'a mut [Rectangle],
}

impl Inside<'_> {
    /// A number that `part` shares with those it isn't told apart from.
    fn group(&self, part: usize, by: By) -> usize {
        match by {
            By::Isle => self.whole.nodes[part].isle,
            By::Piece => self.whole.nodes[part].piece,
            By::Part => part,
        }
    }

    /// Whether nothing in `cell` is told apart.
    fn is_one(&self, cell: &Cell<usize>, by: By) -> bool {
        let (mut first, mut is_one) = (None, true);
        cell.each(&mut |part| {
            let group = self.group(*part, by);
            is_one &= *first.get_or_insert(group) == group;
        });
        is_one
    }

    fn heavy(&self, cell: &Cell<usize>) -> f32 {
        let mut sum = 0.0;
        cell.each(&mut |part| sum += self.weights[*part]);
        sum
    }

    /// Arranges `parts` anew, where there is so much `room`.
    fn arrange(&self, parts: &[usize], room: Size, by: By) -> Cell<usize> {
        if let [part] = parts {
            return Cell::One(*part);
        }
        // What stands together, each in the place of its first part.
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut at: HashMap<usize, usize> = HashMap::new();
        for part in parts {
            let group = *at.entry(self.group(*part, by)).or_insert(groups.len());
            if group == groups.len() {
                groups.push(Vec::new());
            }
            groups[group].push(*part);
        }
        if groups.len() == 1 && by != By::Part {
            return self.arrange(parts, room, by.next());
        }
        let weights: Vec<f32> =
            groups.iter().map(|group| group.iter().map(|part| self.weights[*part]).sum::<f32>()).collect();
        let order = self.order(&groups, &weights, by);
        let wanted = |group: usize| match by {
            By::Part => wanted(&self.whole.nodes[groups[group][0]].block),
            By::Isle | By::Piece => FOLDER,
        };
        let about: Vec<(f32, f32)> = order.iter().map(|group| (weights[*group], wanted(*group))).collect();
        let (counts, are_rows) = in_lines(&about, by != By::Part, room);
        let mut left = order.into_iter();
        let lines: Vec<Vec<usize>> = counts.into_iter().map(|many| left.by_ref().take(many).collect()).collect();
        let heavy: Vec<Vec<f32>> =
            lines.iter().map(|line| line.iter().map(|group| weights[*group]).collect()).collect();
        let mut places = in_room(are_rows, &heavy, Rectangle::with_size(room)).into_iter();
        let mut cell = |group: usize| {
            let room = places.next().expect("there is one for each").size();
            self.arrange(&groups[group], room, by.next())
        };
        let lines = lines.into_iter().map(|line| line.into_iter().map(&mut cell).collect()).collect();
        Cell::Many(Lines { are_rows, lines })
    }

    /// What uses the others first, and then what has to do with none of
    /// them: of groups, the largest first.
    fn order(&self, groups: &[Vec<usize>], weights: &[f32], by: By) -> Vec<usize> {
        let of_part = |part: &usize| self.order_in[*part];
        let by_order: Vec<Vec<usize>> = groups.iter().map(|group| group.iter().map(of_part).collect()).collect();
        let ties = self.ties.between(&by_order);
        let (mut alone, tied): (Vec<usize>, Vec<usize>) = (0..groups.len()).partition(|group| ties.alone(*group));
        if by != By::Part {
            alone.sort_by(|a, b| weights[*b].total_cmp(&weights[*a]));
        }
        in_order(&tied, &ties).into_iter().chain(alone).collect()
    }

    /// `parts` as they lay before, with what is new among them. `None` when
    /// none of them was there.
    fn keep(&self, before: &Cell<Part>, parts: &[usize], room: Size) -> Option<Cell<usize>> {
        let here: HashMap<&Part, usize> = parts.iter().map(|at| (&self.whole.nodes[*at].block.part, *at)).collect();
        let mut kept = before.map(&|part| here.get(part).copied())?;
        let mut new: HashSet<usize> = parts.iter().copied().collect();
        kept.each(&mut |part| {
            new.remove(part);
        });
        for part in parts.iter().filter(|part| new.contains(part)) {
            kept = self.add(kept, *part, room);
        }
        Some(kept)
    }

    /// Puts `new` by what it has most to do with in `cell`.
    fn add(&self, cell: Cell<usize>, new: usize, room: Size) -> Cell<usize> {
        let is_with = |part: usize, by: By| self.group(part, by) == self.group(new, by);
        let is_by = |by: &By| {
            let mut any = false;
            cell.each(&mut |part| any |= is_with(*part, *by));
            any
        };
        if !self.is_apart {
            return self.put(cell, new, &|_| true);
        }
        match [By::Piece, By::Isle].into_iter().find(is_by) {
            Some(by) => self.put(cell, new, &|part| is_with(part, by)),
            // It is the first to stand apart: from all that is there.
            None if self.is_one(&cell, By::Isle) => {
                let about = [(self.heavy(&cell), FOLDER), (self.weights[new], FOLDER)];
                let (counts, are_rows) = in_lines(&about, true, room);
                let mut cells = [cell, Cell::One(new)].into_iter();
                let lines = counts.into_iter().map(|many| cells.by_ref().take(many).collect()).collect();
                Cell::Many(Lines { are_rows, lines })
            }
            None => self.put(cell, new, &|_| true),
        }
    }

    /// Puts `new` after the parts that it `is_with`, in the column that has
    /// least of those with such parts.
    fn put(&self, cell: Cell<usize>, new: usize, is_with: &dyn Fn(usize) -> bool) -> Cell<usize> {
        let mut lines = match cell {
            Cell::One(part) => {
                return Cell::Many(Lines { are_rows: false, lines: vec![vec![Cell::One(part), Cell::One(new)]] });
            }
            Cell::Many(lines) => lines,
        };
        let holds = |cell: &Cell<usize>| {
            let mut any = false;
            cell.each(&mut |part| any |= is_with(*part));
            any
        };
        let holders: Vec<(usize, usize)> = (lines.lines.iter().enumerate())
            .flat_map(|(at, line)| (0..line.len()).map(move |i| (at, i)))
            .filter(|(at, i)| holds(&lines.lines[*at][*i]))
            .collect();
        match holders[..] {
            [(at, i)] if matches!(lines.lines[at][i], Cell::Many(_)) => {
                let inner = std::mem::replace(&mut lines.lines[at][i], Cell::One(new));
                lines.lines[at][i] = self.put(inner, new, is_with);
            }
            _ => {
                let heavy = |at: usize| lines.lines[at].iter().map(|cell| self.heavy(cell)).sum::<f32>();
                let least = (0..lines.lines.len())
                    .filter(|at| holders.iter().any(|(holder, _)| holder == at))
                    .min_by(|a, b| heavy(*a).total_cmp(&heavy(*b)))
                    .unwrap_or_default();
                let last = holders.iter().filter(|(at, _)| *at == least).map(|(_, i)| i + 1).max();
                let line = &mut lines.lines[least];
                line.insert(last.unwrap_or(line.len()), Cell::One(new));
            }
        }
        Cell::Many(lines)
    }

    /// What is told apart in `cell`, and the part of `room` that each gets.
    fn told_apart<'c>(
        &self,
        cell: &'c Cell<usize>,
        room: Rectangle,
        by: By,
        to: &mut Vec<(&'c Cell<usize>, Rectangle)>,
    ) {
        match cell {
            Cell::Many(lines) if by == By::Part || !self.is_one(cell, by) => {
                let heavy = |line: &Vec<Cell<usize>>| line.iter().map(|cell| self.heavy(cell)).collect();
                let heavy: Vec<Vec<f32>> = lines.lines.iter().map(heavy).collect();
                let places = in_room(lines.are_rows, &heavy, room);
                let cells = lines.lines.iter().flatten().zip(places);
                cells.for_each(|(cell, place)| self.told_apart(cell, place, by, to));
            }
            _ => to.push((cell, room)),
        }
    }

    /// Fills `room` with what is in `cell`, with gaps between.
    fn place(&mut self, cell: &Cell<usize>, room: Rectangle, by: By) {
        let mut apart = Vec::new();
        self.told_apart(cell, room, by, &mut apart);
        if by == By::Part {
            // The largest parts of the program are a little further apart.
            let gap = if self.is_top { self.large * 0.015 } else { (self.large * 0.007).clamp(3.0, 16.0) };
            for (cell, place) in apart {
                let place = without(place, [gap; 4]);
                cell.each(&mut |part| self.places[*part] = place);
            }
            return;
        }
        let parts: Vec<Vec<(&Cell<usize>, Rectangle)>> = (apart.iter())
            .map(|(cell, place)| {
                let mut parts = Vec::new();
                self.told_apart(cell, *place, By::Part, &mut parts);
                parts
            })
            .collect();
        for (at, (cell, place)) in apart.iter().enumerate() {
            let mut gaps = [0.0_f32; 4];
            for (other, (_, beside)) in apart.iter().enumerate() {
                if other == at || side(place, beside).is_none() {
                    continue;
                }
                for ((one, a), (next, b)) in parts[at].iter().flat_map(|a| parts[other].iter().map(move |b| (*a, *b))) {
                    if let (Some(side), Cell::One(one), Cell::One(next)) = (side(&a, &b), one, next) {
                        gaps[side] = gaps[side].max(self.gap(*one, *next));
                    }
                }
            }
            self.place(cell, without(*place, gaps), by.next());
        }
    }

    /// How much further apart two parts are than those of one piece.
    fn gap(&self, one: usize, other: usize) -> f32 {
        let is_same = |by: By| self.group(one, by) == self.group(other, by);
        match (is_same(By::Isle), is_same(By::Piece)) {
            (false, _) => self.large * 0.05,
            (true, false) => self.large * 0.025,
            (true, true) => 0.0,
        }
    }
}

/// Which side of `one` the other is at, if they touch: left, top, right or
/// bottom.
fn side(one: &Rectangle, other: &Rectangle) -> Option<usize> {
    let touch = |a: f32, b: f32| (a - b).abs() < 0.1;
    let shared = |a: f32, along: f32, b: f32, beside: f32| (a + along).min(b + beside) - a.max(b) > 0.1;
    let (right, bottom) = (one.x + one.width, one.y + one.height);
    if shared(one.y, one.height, other.y, other.height) {
        if touch(other.x + other.width, one.x) {
            return Some(0);
        }
        if touch(right, other.x) {
            return Some(2);
        }
    }
    if shared(one.x, one.width, other.x, other.width) {
        if touch(other.y + other.height, one.y) {
            return Some(1);
        }
        if touch(bottom, other.y) {
            return Some(3);
        }
    }
    None
}

/// `place` without half of the gap at each side, as the other half is what is
/// beside it gives. No more than leaves something of a small part.
fn without(place: Rectangle, [left, top, right, bottom]: [f32; 4]) -> Rectangle {
    let (across, down) = (|gap: f32| gap.min(place.width * 0.2) / 2.0, |gap: f32| gap.min(place.height * 0.2) / 2.0);
    Rectangle {
        x: place.x + across(left),
        y: place.y + down(top),
        width: place.width - across(left) - across(right),
        height: place.height - down(top) - down(bottom),
    }
}

/// How far a part this wide and high is from how it is best: 1 is just so.
fn off(width: f32, height: f32, wanted: f32) -> f32 {
    let shape = width / height.max(f32::EPSILON) / wanted;
    shape.max(1.0 / shape.max(f32::EPSILON)).min(1000.0)
}

/// How far off what is in one `column` is, where a weight of 1 gets `per`
/// of the room.
fn column_misfit(column: &[(f32, f32)], per: f32, height: f32) -> f32 {
    let width = column.iter().map(|(weight, _)| weight).sum::<f32>() * per / height;
    column.iter().map(|(weight, wanted)| off(width, weight * per / width, *wanted).powi(2)).sum()
}

/// How much of `room` a weight of 1 gets.
fn room_per_weight(parts: &[(f32, f32)], room: Size) -> f32 {
    room.width * room.height / parts.iter().map(|(weight, _)| weight).sum::<f32>().max(f32::EPSILON)
}

/// How far off `parts` are with so many (`counts`) in each column of `room`.
fn misfit(parts: &[(f32, f32)], counts: &[usize], room: Size) -> f32 {
    let per = room_per_weight(parts, room);
    let mut left = parts;
    let mut next = |count: &usize| {
        let (column, rest) = left.split_at(*count);
        left = rest;
        column_misfit(column, per, room.height)
    };
    counts.iter().map(&mut next).sum()
}

/// How many parts go into each column, in their order, so that they come
/// out closest to the shape each is best in. `parts` has how much room each
/// gets, and that shape.
fn in_columns(parts: &[(f32, f32)], room: Size) -> Vec<usize> {
    let all: f32 = parts.iter().map(|(weight, _)| weight).sum();
    let per = room_per_weight(parts, room);
    let n = parts.len();
    let cost = |column: &[(f32, f32)]| column_misfit(column, per, room.height);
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

/// The same, and whether they are better as rows, if they may be: small ones
/// beside a large one would be slivers with no room for a name, and may fit
/// better below it.
fn in_lines(parts: &[(f32, f32)], may_be_rows: bool, room: Size) -> (Vec<usize>, bool) {
    let columns = in_columns(parts, room);
    if !may_be_rows {
        return (columns, false);
    }
    let on_side: Vec<(f32, f32)> = parts.iter().map(|(weight, wanted)| (*weight, 1.0 / wanted)).collect();
    let turned = Size::new(room.height, room.width);
    let rows = in_columns(&on_side, turned);
    let is_better = misfit(&on_side, &rows, turned) < misfit(parts, &columns, room);
    if is_better { (rows, true) } else { (columns, false) }
}

/// The part of `room` that each gets of what has these weights, in columns or
/// rows: all of it, with no gaps.
fn in_room(are_rows: bool, weights: &[Vec<f32>], room: Rectangle) -> Vec<Rectangle> {
    let turned = |place: Rectangle| match are_rows {
        true => Rectangle { x: place.y, y: place.x, width: place.height, height: place.width },
        false => place,
    };
    let room = turned(room);
    let all: f32 = weights.iter().flatten().sum();
    let mut places = Vec::new();
    let mut x = room.x;
    for column in weights {
        let heavy: f32 = column.iter().sum();
        let width = room.width * heavy / all.max(f32::EPSILON);
        let mut y = room.y;
        for weight in column {
            let height = room.height * weight / heavy.max(f32::EPSILON);
            places.push(turned(Rectangle { x, y, width, height }));
            y += height;
        }
        x += width;
    }
    places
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
        let nest = nest(&whole, &whole.between(), Some(2.0), None, Known::All);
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
            let nest = nest(&whole, &whole.between(), None, None, Known::All);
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
        let (old, first) = (whole(&before), nest(&whole(&before), &whole(&before).between(), None, None, Known::All));
        // A line more is no change of size, and `d` now uses all others.
        let after = graph(
            &[("w.rs", &[("a", 9), ("x", 10)]), ("x.rs", &[("b", 9)]), ("y.rs", &[("c", 9), ("d", 9)])],
            &[("d", "a"), ("d", "b"), ("d", "c")],
        );
        let new = whole(&after);
        let same = nest(&new, &new.between(), None, Some(&first), Known::All);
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
        let second = nest(&new, &new.between(), None, Some(&first), Known::All);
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

    /// How far two parts are from each other.
    fn apart(whole: &Whole, nest: &Nest, a: &str, b: &str) -> f32 {
        let (a, b) = (place(whole, nest, a), place(whole, nest, b));
        let across = (b.x - a.x - a.width).max(a.x - b.x - b.width);
        across.max((b.y - a.y - a.height).max(a.y - b.y - b.height))
    }

    const SIDES: [(&str, &[(&str, usize)]); 6] = [
        ("src/main.ts", &[("main", 20)]),
        ("src/views/list.ts", &[("rows", 40), ("cell", 30)]),
        ("src/stores/cart.ts", &[("cart", 40), ("total", 30)]),
        ("src-tauri/src/lib.rs", &[("load", 40), ("save", 30)]),
        ("pack/main.py", &[("pack", 9)]),
        ("strip/main.py", &[("strip", 9)]),
    ];

    #[test]
    fn the_less_two_parts_have_to_do_with_each_other_the_further_apart_they_are() {
        let whole = whole(&graph(&SIDES, &[("main", "rows"), ("rows", "cart"), ("cart", "load")]));
        for shape in [0.6, 1.3, 2.5] {
            let nest = nest(&whole, &whole.between(), Some(shape), None, Known::All);
            check(&whole, &nest);
            let apart = |a: &str, b: &str| apart(&whole, &nest, a, b);
            let (parts, sides) = (apart("views", "stores"), apart("src", "src-tauri"));
            assert!(sides > parts * 2.0, "{shape}: {sides} between the two sides, {parts} within one");
            for (one, other) in [("src", "pack"), ("src-tauri", "pack"), ("src", "strip"), ("pack", "strip")] {
                assert!(apart(one, other) > sides * 1.2, "{shape}: {one} and {other}, {sides} between the two sides");
            }
        }
        // Not before it is known what uses what: then nothing seems to.
        let early = nest(&whole, &whole.between(), None, None, Known::Little);
        check(&whole, &early);
        assert!(
            (apart(&whole, &early, "src", "src-tauri") - early.size.width.min(early.size.height) * 0.015).abs() < 9.0
        );
        assert!(!nest(&whole, &whole.between(), None, Some(&early), Known::All).is_apart, "what is looked at stays");
    }

    #[test]
    fn a_folder_comes_to_the_others_once_it_has_to_do_with_them() {
        let uses = [("main", "rows"), ("rows", "cart"), ("cart", "load"), ("pack", "strip")];
        let (before, after) = (whole(&graph(&SIDES, &uses[..3])), whole(&graph(&SIDES, &uses)));
        let first = nest(&before, &before.between(), None, None, Known::All);
        let second = nest(&after, &after.between(), None, Some(&first), Known::All);
        check(&after, &second);
        assert!(apart(&before, &first, "pack", "strip") > apart(&before, &first, "src", "src-tauri"));
        assert!(apart(&after, &second, "pack", "strip") < apart(&after, &second, "src", "src-tauri"));
        assert!(apart(&after, &second, "pack", "src") > apart(&after, &second, "src", "src-tauri"));
        // The others are about where they were.
        for part in ["src", "src-tauri", "views", "stores"] {
            let (was, is) = (place(&before, &first, part), place(&after, &second, part));
            assert!(was.center().distance(is.center()) < first.size.width * 0.03, "{part}: {was:?}, {is:?}");
        }
        // And back.
        let third = nest(&before, &before.between(), None, Some(&second), Known::All);
        check(&before, &third);
        assert!(apart(&before, &third, "pack", "strip") > apart(&before, &third, "src", "src-tauri"));
    }

    #[test]
    fn what_stands_apart_stays_on_the_map() {
        let names: Vec<String> = (0..60).map(|i| format!("f{i}")).collect();
        let large: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 20)).collect();
        for many in 1..=6 {
            let small: Vec<(String, String)> = (0..many).map(|i| (format!("s{i}/x.py"), format!("g{i}"))).collect();
            let small: Vec<(&str, [(&str, usize); 1])> =
                small.iter().map(|(file, name)| (file.as_str(), [(name.as_str(), 3)])).collect();
            let mut files: Vec<(&str, &[(&str, usize)])> = vec![("large/a.rs", &large)];
            files.extend(small.iter().map(|(file, names)| (*file, names.as_slice())));
            let whole = whole(&graph(&files, &[]));
            for shape in [0.3, 0.7, 1.3, 2.0, 4.0] {
                check(&whole, &nest(&whole, &[], Some(shape), None, Known::All));
            }
        }
    }

    /// How far the middle of each part is from where it was, of how wide the
    /// map is.
    fn moved(was: (&Whole, &Nest), is: (&Whole, &Nest), labels: &[&str]) -> Vec<(String, f32)> {
        let middle = |(whole, nest): (&Whole, &Nest), label: &str| place(whole, nest, label).center();
        let far = |label: &&str| middle(was, label).distance(middle(is, label)) / was.1.size.width;
        labels.iter().map(|label| ((*label).to_owned(), far(label))).collect()
    }

    const SIX: [&str; 6] = ["web", "ui", "state", "api", "db", "auth"];

    /// A folder for each of [`SIX`], the later the larger.
    fn six(uses: &[(&str, &str)]) -> Whole {
        let files = SIX.iter().enumerate().map(|(i, name)| {
            let functions: Vec<String> = (0..6 + i).map(|n| format!("{name}{n}")).collect();
            (format!("{name}/a.rs"), functions)
        });
        let files: Vec<(String, Vec<String>)> = files.collect();
        let functions: Vec<Vec<(&str, usize)>> =
            files.iter().map(|(_, names)| names.iter().map(|name| (name.as_str(), 20)).collect()).collect();
        let files: Vec<(&str, &[(&str, usize)])> =
            files.iter().zip(&functions).map(|((file, _), functions)| (file.as_str(), functions.as_slice())).collect();
        whole(&graph(&files, uses))
    }

    #[test]
    fn all_stay_where_they_are_as_groups_join_and_part() {
        let uses = [("web0", "ui0"), ("ui0", "state0"), ("api0", "db0"), ("api1", "auth0"), ("web1", "api0")];
        let (two, one, three) = (six(&uses[..4]), six(&uses), six(&uses[1..4]));
        for shape in [0.6, 1.3, 2.5] {
            let first = nest(&two, &two.between(), Some(shape), None, Known::All);
            let joined = nest(&one, &one.between(), None, Some(&first), Known::All);
            let parted = nest(&two, &two.between(), None, Some(&joined), Known::All);
            // `web` has to do with nothing now, where it stood with others.
            let alone = nest(&three, &three.between(), None, Some(&parted), Known::All);
            [(&one, &joined), (&two, &parted), (&three, &alone)].iter().for_each(|(whole, nest)| check(whole, nest));
            for (was, is) in [
                ((&two, &first), (&one, &joined)),
                ((&one, &joined), (&two, &parted)),
                ((&two, &parted), (&three, &alone)),
            ] {
                let moved = moved(was, is, &SIX);
                assert!(moved.iter().all(|(_, far)| *far < 0.04), "{shape}: {moved:?}");
            }
            assert_eq!(first, parted, "the gaps are as they were");
            // Each change is seen by the gaps.
            let least = |whole: &Whole, nest: &Nest, some: &[&str], others: &[&str]| {
                let pairs = some.iter().flat_map(|a| others.iter().map(move |b| (a, b)));
                pairs.map(|(a, b)| apart(whole, nest, a, b)).fold(f32::MAX, f32::min)
            };
            let (web, api) = SIX.split_at(3);
            let wide = least(&two, &first, web, api);
            assert!(wide > least(&one, &joined, web, api) * 2.0, "{shape}: {wide}");
            assert!(least(&three, &alone, &["web"], &SIX[1..]) > wide * 0.8, "{shape}: {wide}");
        }
    }

    #[test]
    fn files_beside_folders_stay_where_they_are() {
        // Of two groups of about one size, now one and now the other has
        // more files.
        let of = |more: &[&'static str]| {
            let mut files: Vec<(&str, &[(&str, usize)])> = vec![
                ("api/a.ts", &[("a0", 20), ("a1", 20), ("a2", 20)]),
                ("web/a.ts", &[("w0", 20), ("w1", 20), ("w2", 20)]),
                ("eslint.config.ts", &[]),
                ("vite.config.ts", &[]),
            ];
            files.extend(more.iter().map(|file| (*file, &[][..])));
            let mut graph = graph(&files, &[]);
            let lines = if more.is_empty() { 101 } else { 99 };
            graph.places.get_mut(&Place::top("web/a.ts".into())).unwrap().lines = lines;
            whole(&graph)
        };
        let (less, more) = (of(&[]), of(&["web/b.ts"]));
        let with = |whole: &Whole, folder: &str| {
            let isle = |label: &str| whole.nodes.iter().find(|node| node.block.label == label).unwrap().isle;
            isle("vite.config.ts") == isle(folder)
        };
        assert!(with(&less, "api") && with(&more, "web"));
        let first = nest(&less, &[], None, None, Known::All);
        let second = nest(&more, &[], None, Some(&first), Known::All);
        check(&more, &second);
        let moved = moved((&less, &first), (&more, &second), &["api", "web", "eslint.config.ts", "vite.config.ts"]);
        assert!(moved.iter().all(|(_, far)| *far < 0.06), "{moved:?}");
    }

    #[test]
    fn what_is_new_comes_to_what_it_has_to_do_with() {
        let before = six(&[("web0", "ui0"), ("ui0", "state0"), ("api0", "db0"), ("api1", "auth0")]);
        let first = nest(&before, &before.between(), None, None, Known::All);
        let mut files: Vec<(String, String)> = Vec::new();
        for (i, name) in SIX.iter().enumerate() {
            files.extend((0..6 + i).map(|n| (format!("{name}/a.rs"), format!("{name}{n}"))));
        }
        files.extend([("hooks/a.rs".into(), "hooks0".into()), ("pack/a.py".into(), "pack0".into())]);
        let mut by_file: BTreeMap<&str, Vec<(&str, usize)>> = BTreeMap::new();
        files.iter().for_each(|(file, name)| by_file.entry(file).or_default().push((name, 20)));
        let by_file: Vec<(&str, &[(&str, usize)])> =
            by_file.iter().map(|(file, all)| (*file, all.as_slice())).collect();
        let uses = [("web0", "ui0"), ("ui0", "state0"), ("api0", "db0"), ("api1", "auth0"), ("web0", "hooks0")];
        let after = whole(&graph(&by_file, &uses));
        let second = nest(&after, &after.between(), None, Some(&first), Known::All);
        check(&after, &second);
        let nearest = |label: &str, to: &[&str]| {
            to.iter().map(|other| apart(&after, &second, label, other)).fold(f32::MAX, f32::min)
        };
        let gap = nearest("hooks", &["web", "ui", "state"]);
        assert!(nearest("hooks", &["api", "db", "auth"]) > gap * 2.0);
        assert!(nearest("pack", &SIX) > gap * 2.0 && nearest("pack", &["hooks"]) > gap * 2.0);
    }

    #[test]
    fn what_was_just_written_is_put_by_what_it_turns_out_to_have_to_do_with() {
        let uses = [("web0", "ui0"), ("ui0", "state0"), ("api0", "db0"), ("api1", "auth0")];
        let before = six(&uses);
        let with_hooks = |uses: &[(&str, &str)]| {
            let functions: Vec<(String, Vec<String>)> = (SIX.iter().enumerate())
                .map(|(i, name)| (format!("{name}/a.rs"), (0..6 + i).map(|n| format!("{name}{n}")).collect()))
                .chain([("hooks/a.rs".into(), vec!["hooks0".into()]), ("hooks/b.rs".into(), vec!["hooks1".into()])])
                .collect();
            let functions: Vec<(&str, Vec<(&str, usize)>)> = (functions.iter())
                .map(|(file, names)| (file.as_str(), names.iter().map(|name| (name.as_str(), 20)).collect()))
                .collect();
            let files: Vec<(&str, &[(&str, usize)])> =
                functions.iter().map(|(file, names)| (*file, names.as_slice())).collect();
            whole(&graph(&files, uses))
        };
        // Its server has yet to say what uses `hooks`.
        let early = with_hooks(&uses);
        for (user, others) in [("web0", ["web", "ui", "state"]), ("api0", ["api", "db", "auth"])] {
            let after = with_hooks(&[&uses[..], &[(user, "hooks0")]].concat());
            for shape in [0.6, 1.3, 2.5] {
                let first = nest(&before, &before.between(), Some(shape), None, Known::All);
                let for_now = nest(&early, &early.between(), None, Some(&first), Known::Most);
                let again = nest(&early, &early.between(), None, Some(&for_now), Known::Most);
                [&for_now, &again].iter().for_each(|nest| check(&early, nest));
                assert_eq!(for_now, again, "it stays there while that isn't known");
                let settled = nest(&after, &after.between(), None, Some(&again), Known::All);
                let at_once = nest(&after, &after.between(), None, Some(&first), Known::All);
                assert_eq!(settled, at_once, "{shape}: {user}");
                let nearest = |to: &mut dyn Iterator<Item = &str>| {
                    to.map(|other| apart(&after, &settled, "hooks", other)).fold(f32::MAX, f32::min)
                };
                let near = nearest(&mut others.into_iter());
                let far = nearest(&mut SIX.into_iter().filter(|name| !others.contains(name)));
                assert!(far > near * 2.0, "{shape}: {near} from those with {user}, {far} from the others");
            }
        }
    }

    #[test]
    fn a_project_with_nothing_in_it() {
        let whole = whole(&Graph::default());
        check(&whole, &nest(&whole, &[], None, None, Known::All));
        assert_eq!(nest(&Whole::default(), &[], None, None, Known::All).places, []);
    }
}
