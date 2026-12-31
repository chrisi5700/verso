//! Where the branches are on the map. The same branches always get the same
//! places, and what builds on something surrounds it.

use crate::branches::Branches;
use std::f32::consts::{PI, TAU};

/// Commits drawn between a branch and what it builds on.
const MOST_DOTS: usize = 12;
/// Names are cut short beyond this.
pub const MOST_LETTERS: usize = 22;
/// About as wide as a letter of the code font at the size of the map.
const LETTER: f32 = 7.5;
const LABEL_HEIGHT: f32 = 36.;
/// Between the middle of a branch and that of what it builds on.
const NEAR: f32 = 108.;
const GAP: f32 = 12.;
/// The window is wider than it is high.
const STRETCH: f32 = 1.15;
const ROUNDS: usize = 200;
/// What has this many branches on top of each other is drawn as a column.
const STACK: usize = 4;
/// Between two rows of a column, and the least there can be.
const ROW: f32 = 62.;
const LEAST_ROW: f32 = 47.;
/// How far a branch is beside the one it leaves a column from.
const LANE: f32 = 46.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// The middle of the circle.
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    /// Where its name is.
    pub side: Side,
    pub label_width: f32,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn shift(&mut self, x: f32, y: f32) {
        self.left += x;
        self.right += x;
        self.top += y;
        self.bottom += y;
    }

    fn overlaps(&self, other: &Self) -> bool {
        let across = self.left < other.right && other.left < self.right;
        across && self.top < other.bottom && other.top < self.bottom
    }

    /// Whether a straight line goes through it.
    fn is_crossed(&self, from: (f32, f32), to: (f32, f32)) -> bool {
        let (mut enter, mut leave) = (0.0_f32, 1.0_f32);
        for (start, end, low, high) in [
            (from.0, to.0, self.left, self.right),
            (from.1, to.1, self.top, self.bottom),
        ] {
            let way = end - start;
            if way.abs() < 0.001 {
                if start <= low || start >= high {
                    return false;
                }
                continue;
            }
            let (a, b) = ((low - start) / way, (high - start) / way);
            enter = enter.max(a.min(b));
            leave = leave.min(a.max(b));
        }
        enter < leave
    }
}

impl Spot {
    /// How far the name is from the middle.
    pub fn label_distance(&self) -> f32 {
        // Room for the frame around what is checked out.
        self.radius + 14.
    }

    /// Only its name.
    fn label(&self) -> Rect {
        let (reach, wide) = (self.label_distance(), self.label_width);
        let half = LABEL_HEIGHT / 2.;
        let (left, top) = match self.side {
            Side::Right => (self.x + reach, self.y - half),
            Side::Left => (self.x - reach - wide, self.y - half),
            Side::Below => (self.x - wide / 2., self.y + reach),
            Side::Above => (self.x - wide / 2., self.y - reach - LABEL_HEIGHT),
        };
        Rect {
            left,
            top,
            right: left + wide,
            bottom: top + LABEL_HEIGHT,
        }
    }

    /// The circle and its name.
    fn rect(&self) -> Rect {
        let around = self.radius + 8.;
        let mut rect = Rect {
            left: self.x - around,
            top: self.y - around,
            right: self.x + around,
            bottom: self.y + around,
        };
        let reach = self.label_distance();
        match self.side {
            Side::Left => rect.left = self.x - reach - self.label_width,
            Side::Right => rect.right = self.x + reach + self.label_width,
            Side::Above => rect.top = self.y - reach - LABEL_HEIGHT,
            Side::Below => rect.bottom = self.y + reach + LABEL_HEIGHT,
        }
        let half = LABEL_HEIGHT / 2.;
        match self.side {
            Side::Left | Side::Right => {
                rect.top = rect.top.min(self.y - half);
                rect.bottom = rect.bottom.max(self.y + half);
            }
            Side::Above | Side::Below => {
                rect.left = rect.left.min(self.x - self.label_width / 2.);
                rect.right = rect.right.max(self.x + self.label_width / 2.);
            }
        }
        rect
    }
}

/// The places of all branches, and how much room they take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub spots: Vec<Spot>,
    pub width: f32,
    pub height: f32,
    pub spurs: Vec<Spur>,
}

/// A short line that leaves a branch or the line below it. On it are commits
/// that only one side has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spur {
    pub index: usize,
    /// Whether they are on the remote and not here.
    pub incoming: bool,
    pub from: (f32, f32),
    /// Its direction, of length 1.
    pub way: (f32, f32),
    pub dots: usize,
}

impl Spur {
    /// How many commits have a dot.
    const MOST: usize = 6;

    /// Where a commit is. The newest one is at the end.
    pub fn dot(&self, index: usize) -> (f32, f32) {
        let far = 13. + 9. * (self.dots - 1 - index) as f32;
        (
            self.from.0 + self.way.0 * far,
            self.from.1 + self.way.1 * far,
        )
    }

    pub fn end(&self) -> (f32, f32) {
        self.dot(0)
    }
}

/// How the commits are spread on the line between a branch and its base: how
/// far the first one is from the branch, how far they are from each other, and
/// how many there are.
pub fn spread(length: f32, radius: f32, commits: usize) -> (f32, f32, usize) {
    let from = radius + 13.;
    // A short line has room for fewer of them.
    let most = ((length - from - 18.) / 4.).max(1.) as usize;
    let shown = commits.min(MOST_DOTS).min(most);
    let room = length - from - 52.;
    (from, (room / shown.max(1) as f32).clamp(4., 9.), shown)
}

impl Layout {
    /// `labels` are the two lines beside each branch. If there is less room
    /// than it would like, everything moves closer together.
    pub fn new(branches: &Branches, labels: &[(String, String)], room: (f32, f32)) -> Self {
        let mut layout = Self::places(branches, labels, room);
        layout.spurs = layout.find_spurs(branches);
        layout
    }

    /// Where commits that only one side has leave the others.
    fn find_spurs(&self, branches: &Branches) -> Vec<Spur> {
        let mut spurs = Vec::new();
        for (index, node) in branches.nodes.iter().enumerate() {
            let Some(apart) = &node.apart else {
                continue;
            };
            let spot = &self.spots[index];
            let dots = |count: usize| count.min(Spur::MOST);
            let incoming = dots(apart.incoming.len());
            let circle = (spot.x, spot.y, spot.radius);
            let around = |start: f32| {
                let turns = (0..24).map(move |turn| start + turn as f32 * TAU / 24.);
                turns.collect::<Vec<_>>()
            };
            let Some(base) = node.base.map(|base| &self.spots[base]) else {
                // It has no line for its own commits, so they get one too.
                let own = node.commits.iter().filter(|c| apart.own.contains(&c.oid));
                let own = dots(own.count());
                let mut start = 0.;
                if incoming > 0 {
                    let angles = around(start);
                    let spur =
                        self.spur(branches, (index, true, incoming), circle, &angles, &spurs);
                    start = spur.way.1.atan2(spur.way.0);
                    spurs.push(spur);
                }
                if own > 0 {
                    let mut angles = around(start);
                    if incoming > 0 {
                        // Beside the other one, like a fork.
                        angles = [3., -3., 4., -4., 5., -5., 6., -6., 8., -8., 12.]
                            .map(|turn| start + turn * TAU / 24.)
                            .to_vec();
                    }
                    spurs.push(self.spur(branches, (index, false, own), circle, &angles, &spurs));
                }
                continue;
            };
            if incoming == 0 {
                continue;
            }
            let (across, down) = (base.x - spot.x, base.y - spot.y);
            let length = across.hypot(down).max(1.);
            let own = node.commits.iter();
            let own = own.take_while(|c| apart.own.contains(&c.oid)).count();
            let back = (-down).atan2(-across);
            let (from, step, shown) = spread(length, spot.radius, node.commits.len());
            let (start, turns) = match own {
                // They go on where the branch ends.
                0 => (circle, [0., 0.4, -0.4, 0.8, -0.8, 1.2, -1.2, 1.6, -1.6]),
                _ => {
                    let far = from + step * own.min(shown) as f32;
                    let (x, y) = (across / length * far, down / length * far);
                    let start = (spot.x + x, spot.y + y, 0.);
                    (start, [1., -1., 1.2, -1.2, 1.4, -1.4, 1.7, -1.7, 2.])
                }
            };
            let angles = turns.map(|turn| back + turn);
            spurs.push(self.spur(branches, (index, true, incoming), start, &angles, &spurs));
        }
        spurs
    }

    /// Takes the first of the directions among those with the least in the way.
    /// It starts at a distance from a point.
    fn spur(
        &self,
        branches: &Branches,
        (index, incoming, dots): (usize, bool, usize),
        (x, y, away): (f32, f32, f32),
        angles: &[f32],
        others: &[Spur],
    ) -> Spur {
        let nodes = branches.nodes.iter().enumerate();
        let lines = nodes.filter_map(|(at, node)| Some((at, node.base?)));
        let ends = |spot: &Spot| (spot.x, spot.y);
        let lines = lines
            // It may leave from its own line.
            .filter(|&(at, _)| at != index)
            .map(|(at, base)| (ends(&self.spots[at]), ends(&self.spots[base])));
        let others = others.iter().map(|spur| (spur.from, spur.end()));
        let lines: Vec<_> = lines.chain(others).collect();
        let framed = branches.tree_with(&branches.nodes[index].name).is_some();
        let spurs = angles.iter().map(|angle| {
            let way = (angle.cos(), angle.sin());
            let away = match away > 0. && framed {
                // The frame around what is checked out is a square.
                true => (away + 7.) / way.0.abs().max(way.1.abs()),
                false => away,
            };
            let from = (x + way.0 * away, y + way.1 * away);
            Spur {
                index,
                incoming,
                from,
                way,
                dots,
            }
        });
        let in_the_way = |spur: &Spur| {
            let (from, end) = (spur.from, spur.end());
            // With the last dot and a little room.
            let to = (end.0 + spur.way.0 * 10., end.1 + spur.way.1 * 10.);
            let names = self.spots.iter().filter(|spot| {
                let mut name = spot.label();
                name.left -= 6.;
                name.right += 6.;
                name.is_crossed(from, to)
            });
            let circles = self.spots.iter().enumerate().filter(|(at, spot)| {
                let around = spot.radius + 10.;
                let circle = Rect {
                    left: spot.x - around,
                    top: spot.y - around,
                    right: spot.x + around,
                    bottom: spot.y + around,
                };
                *at != index && circle.is_crossed(from, to)
            });
            let lines = lines.iter().filter(|(a, b)| crosses((from, to), (*a, *b)));
            3 * (names.count() + circles.count()) + lines.count()
        };
        let best = spurs.min_by_key(in_the_way);
        best.expect("there is always a direction")
    }

    fn places(branches: &Branches, labels: &[(String, String)], room: (f32, f32)) -> Self {
        // How much too large it is, in the direction in which that is worse.
        let excess = |layout: &Self| (layout.width / room.0).max(layout.height / room.1);
        let mut best: Option<Self> = None;
        // Columns may be as high as the room, or go on beside themselves.
        let heights = match Family::new(branches).stacks().is_empty() {
            true => &[1.][..],
            false => &[1., 0.7, 0.45],
        };
        for space in [1., 0.85, 0.7, 0.55] {
            // Far too many need no attempts with more room.
            if space > 0.6 && best.as_ref().is_some_and(|best| excess(best) > 2.) {
                continue;
            }
            for &high in heights {
                let layout = Self::clear(branches, labels, (space, high * room.1), room);
                let is_better = |best| excess(&layout) < excess(best) - 0.01;
                if best.as_ref().is_none_or(is_better) {
                    best = Some(layout);
                }
                if best.as_ref().is_some_and(|best| excess(best) <= 1.) {
                    return best.unwrap_or_default();
                }
            }
        }
        best.unwrap_or_default()
    }

    /// Makes columns of more stacks as long as lines go through names.
    fn clear(
        branches: &Branches,
        labels: &[(String, String)],
        (space, high): (f32, f32),
        room: (f32, f32),
    ) -> Self {
        let family = Family::new(branches);
        let mut columns = family.stacks();
        let mut best = Self::spaced(branches, labels, &family, &columns, (space, high), room);
        let mut crossed = best.crossed(&family);
        for _ in 0..3 {
            let before = columns.len();
            for index in crossed.iter().flat_map(|&(line, name)| [line, name]) {
                let top = family.top[index];
                if family.size[top] > 1 && family.base[top].is_some() && !columns.contains(&top) {
                    columns.push(top);
                }
            }
            if columns.len() == before {
                break;
            }
            let layout = Self::spaced(branches, labels, &family, &columns, (space, high), room);
            let now = layout.crossed(&family);
            if now.len() < crossed.len() {
                (best, crossed) = (layout, now);
            }
        }
        best
    }

    /// Where the line below a branch goes through the name of another.
    fn crossed(&self, family: &Family) -> Vec<(usize, usize)> {
        let spots = &self.spots;
        let labels: Vec<_> = spots.iter().map(Spot::label).collect();
        let lines = family.base.iter().enumerate();
        let lines = lines.filter_map(|(index, base)| Some((index, (*base)?)));
        let crossed = lines.flat_map(|(index, base)| {
            let (from, to) = (&spots[base], &spots[index]);
            let labels = labels.iter().enumerate();
            let crossed =
                labels.filter(|(_, name)| name.is_crossed((from.x, from.y), (to.x, to.y)));
            crossed.map(move |(name, _)| (index, name))
        });
        crossed.collect()
    }

    fn spaced(
        branches: &Branches,
        labels: &[(String, String)],
        family: &Family,
        columns: &[usize],
        (space, high): (f32, f32),
        room: (f32, f32),
    ) -> Self {
        let nodes = &branches.nodes;
        let has_columns = |index: usize| columns.iter().any(|&top| family.base[top] == Some(index));
        let in_column = |index: usize| columns.contains(&family.top[index]);
        // Those around each branch. Columns are placed after them.
        let mut children = family.children.clone();
        for children in &mut children {
            children.retain(|&child| !columns.contains(&child));
        }
        let mut leaves = vec![1.0_f32; nodes.len()];
        for index in (0..nodes.len()).rev() {
            let sum: f32 = children[index].iter().map(|&child| leaves[child]).sum();
            leaves[index] = sum.max(1.);
        }
        let spot = |index: usize| {
            let node = &nodes[index];
            let radius = match (node.main, node.default) {
                (_, true) => 26.,
                (true, _) => 18. + family.children[index].len().min(6) as f32,
                _ => 13. + family.children[index].len().min(4) as f32,
            };
            let (name, note) = &labels[index];
            let letters = name.chars().count().min(MOST_LETTERS);
            // The line below is in a narrower font.
            let letters = (letters as f32).max(note.chars().count() as f32 * 0.8);
            Spot {
                x: 0.,
                y: 0.,
                radius,
                side: Side::Right,
                label_width: letters * LETTER,
            }
        };
        let mut spots: Vec<_> = (0..nodes.len()).map(spot).collect();
        let mut angles = vec![0.0_f32; nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            let own = &children[index];
            let total = leaves[index];
            // Around a main branch except where its name is, and away from the
            // base of others.
            let (mut from, spread) = match node.base {
                // Columns are level with it, so its name is above.
                None if has_columns(index) => (0.45, 1.5 * PI - 1.35),
                None => (0.45, TAU - 0.9),
                Some(_) => {
                    let spread = (0.7 * own.len() as f32).min(PI * 0.9);
                    (angles[index] - spread / 2., spread)
                }
            };
            let crowded = node.base.is_none() && total > 9.;
            for (place, &child) in own.iter().enumerate() {
                let part = spread * leaves[child] / total;
                let angle = from + part / 2.;
                from += part;
                angles[child] = angle;
                let commits = nodes[child].commits.len().min(8) as f32;
                let mut far = spots[index].radius + (NEAR + commits * 5.) * space;
                if crowded {
                    far *= if place % 2 == 0 { 1. } else { 1.4 };
                }
                spots[child].x = spots[index].x + angle.cos() * far * STRETCH;
                spots[child].y = spots[index].y + angle.sin() * far;
            }
        }

        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut group = vec![0; nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            group[index] = match node.base {
                Some(base) => group[base],
                None => {
                    groups.push(Vec::new());
                    groups.len() - 1
                }
            };
            groups[group[index]].push(index);
        }
        // The columns of each group, and the lines to them.
        let blocks: Vec<_> = groups
            .iter()
            .map(|members| {
                let own = columns.iter().copied();
                let own = own.filter(|&top| family.base[top] == Some(members[0]));
                let blocks =
                    own.map(|top| Block::new(top, branches, family, &spots, (space, high)));
                Blocks::new(blocks.collect())
            })
            .collect();
        let around: Vec<Vec<usize>> = groups
            .iter()
            .map(|members| members.iter().copied().filter(|&m| !in_column(m)).collect())
            .collect();
        // Names move to where no line is, which changes how much room they need.
        for _ in 0..3 {
            for &index in around.iter().flatten() {
                if has_columns(index) {
                    spots[index].side = Side::Above;
                    continue;
                }
                let near = children[index].iter().copied();
                spots[index].side = free_side(&spots, index, near.chain(nodes[index].base));
            }
            for (members, blocks) in around.iter().zip(&blocks) {
                let lines = blocks.lines(&spots[members[0]]);
                separate(&mut spots, members, &lines);
            }
        }
        for ((members, all), blocks) in around.iter().zip(&groups).zip(&blocks) {
            let lines = blocks.lines(&spots[members[0]]);
            clear_names(&mut spots, members, members, family, &lines);
            blocks.place(&mut spots, members, space);
            // Lines to further columns are not level.
            clear_names(&mut spots, members, all, family, &lines);
        }
        let (width, height) = arrange(&mut spots, &groups, room);
        Self {
            spots,
            width,
            height,
            spurs: Vec::new(),
        }
    }
}

/// What builds on what.
struct Family {
    base: Vec<Option<usize>>,
    /// In the order of their names.
    children: Vec<Vec<usize>>,
    /// How many there are with all that builds on it, and how many of them are
    /// on top of each other.
    size: Vec<usize>,
    height: Vec<usize>,
    /// The branch right on a main one that each belongs to, or itself.
    top: Vec<usize>,
}

impl Family {
    fn new(branches: &Branches) -> Self {
        let nodes = &branches.nodes;
        let mut children = vec![Vec::new(); nodes.len()];
        let mut top: Vec<_> = (0..nodes.len()).collect();
        // Everything comes after what it builds on.
        for (index, node) in nodes.iter().enumerate() {
            if let Some(base) = node.base {
                children[base].push(index);
                if nodes[base].base.is_some() {
                    top[index] = top[base];
                }
            }
        }
        for children in &mut children {
            children.sort_by(|&a, &b| nodes[a].name.cmp(&nodes[b].name));
        }
        let (mut size, mut height) = (vec![1; nodes.len()], vec![1; nodes.len()]);
        for index in (0..nodes.len()).rev() {
            if let Some(base) = nodes[index].base {
                size[base] += size[index];
                height[base] = height[base].max(height[index] + 1);
            }
        }
        Self {
            base: nodes.iter().map(|node| node.base).collect(),
            children,
            size,
            height,
            top,
        }
    }

    /// What is too high to be drawn around its main branch.
    fn stacks(&self) -> Vec<usize> {
        let all = 0..self.base.len();
        let high = |&index: &usize| {
            let on_main = self.base[index].is_some() && self.top[index] == index;
            on_main && self.height[index] >= STACK
        };
        all.filter(high).collect()
    }
}

/// A stack as a column: each branch has a row of its own, below the one it
/// builds on. What else builds on that one is further out. If there is no room
/// below, it goes on beside itself in the other direction.
struct Block {
    rows: Vec<Row>,
    height: f32,
    /// How far names reach back beyond the first one.
    before: f32,
}

#[derive(Clone)]
struct Row {
    index: usize,
    /// Seen from the first one, which is at 0.
    x: f32,
    y: f32,
    turn: Turn,
}

/// Whether the column goes on beside this row, and in which direction it went.
#[derive(Clone, Copy, PartialEq)]
enum Turn {
    No,
    AtEnd,
    AtStart,
}

impl Block {
    fn new(
        top: usize,
        branches: &Branches,
        family: &Family,
        spots: &[Spot],
        (space, high): (f32, f32),
    ) -> Self {
        let mut rows: Vec<Row> = Vec::new();
        let mut last = 0.0_f32;
        // With where it leaves its base, and how far out it is from there.
        let mut open = vec![(top, 0., 0., 0.)];
        while let Some((index, x, from, out)) = open.pop() {
            let commits = branches.nodes[index].commits.len().min(8) as f32;
            let row = ((ROW + commits * 5.) * space).max(LEAST_ROW);
            let y = match rows.is_empty() {
                true => 0.,
                // Steep enough to miss the name of its base.
                false => (last + row).max(from + out * 0.8),
            };
            let turn = Turn::No;
            rows.push(Row { index, x, y, turn });
            last = y;
            // The largest is last and goes straight on. So a line passes only
            // what is further out than itself.
            let mut children = family.children[index].clone();
            children.sort_by_key(|&child| family.size[child]);
            for (place, &child) in children.iter().rev().enumerate() {
                let out = place as f32 * LANE;
                open.push((child, x + out, y, out));
            }
        }
        // What leaves it can make the way back longer than the way there. Then
        // it would get where other columns are.
        let folded = Self::folded(&rows, family, spots, high);
        folded.unwrap_or(Self {
            rows,
            height: last,
            before: 0.,
        })
    }

    fn folded(rows: &[Row], family: &Family, spots: &[Spot], high: f32) -> Option<Self> {
        let mut rows = rows.to_vec();
        let mut most = (high - 150.).max(3. * LEAST_ROW);
        // Where the current part starts, before and after folding.
        let (mut start, mut from, mut left, mut down) = (0., 0., 0., true);
        let (mut right, mut height, mut before) = (0.0_f32, 0.0_f32, 0.0_f32);
        for place in 0..rows.len() {
            let next = rows.get(place + 1).map(|next| next.y);
            let row = &mut rows[place];
            let (spot, y) = (&spots[row.index], row.y - start);
            right = right.max(row.x + spot.label_distance() + spot.label_width);
            // All that follows has to build on this one, and only one directly.
            let straight = row.x == 0. && family.children[row.index].len() == 1;
            let turns = straight && next.is_some_and(|next| next - start > most);
            row.x += left;
            row.y = if down { from + y } else { from - y };
            height = height.max(row.y);
            if let (true, Some(next)) = (turns, next) {
                row.turn = if down { Turn::AtEnd } else { Turn::AtStart };
                let half = spot.label_width / 2.;
                if left == 0. {
                    before = half;
                    // The way back must not get beyond the first one.
                    most = row.y;
                }
                (start, from) = (next, row.y);
                left += right.max(half) + 40.;
                right = 0.;
                down = !down;
            }
        }
        let fits = rows.iter().all(|row| row.y >= 0.);
        fits.then_some(Self {
            rows,
            height,
            before,
        })
    }
}

type Line = ((f32, f32), (f32, f32));

/// Whether two straight lines meet.
fn crosses(one: Line, two: Line) -> bool {
    let side = |(from, to): Line, at: (f32, f32)| {
        (to.0 - from.0) * (at.1 - from.1) - (to.1 - from.1) * (at.0 - from.0) > 0.
    };
    side(one, two.0) != side(one, two.1) && side(two, one.0) != side(two, one.1)
}

/// The columns beside one main branch. Each hangs or stands in a corner, so
/// that a level line leads to it.
struct Blocks {
    /// To the right and down, left and down, right and up, left and up.
    corners: [Vec<Block>; 4],
}

impl Blocks {
    const WAYS: [(f32, f32); 4] = [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)];

    fn new(mut blocks: Vec<Block>) -> Self {
        blocks.sort_by(|a, b| b.height.total_cmp(&a.height));
        let mut corners: [Vec<Block>; 4] = Default::default();
        for block in blocks {
            let height = |corner: &[Block]| -> f32 {
                corner.iter().map(|block| block.height + 2. * ROW).sum()
            };
            let lowest =
                (0..4).min_by(|&a, &b| height(&corners[a]).total_cmp(&height(&corners[b])));
            corners[lowest.unwrap_or(0)].push(block);
        }
        for corner in &mut corners {
            corner.sort_by(|a, b| b.before.total_cmp(&a.before));
        }
        Self { corners }
    }

    /// How far from the middle the first row in a corner is.
    fn first_row(&self, corner: usize) -> f32 {
        let other = (corner + 2) % 4;
        match self.corners[other].is_empty() {
            true => 0.,
            false => LEAST_ROW / 2. + 4.,
        }
    }

    /// The room that the lines to the columns need.
    fn lines(&self, main: &Spot) -> Vec<Rect> {
        let used = (0..4).filter(|&corner| !self.corners[corner].is_empty());
        let lines = used.map(|corner| {
            let far = main.x + Self::WAYS[corner].0 * 20. * NEAR;
            let half = self.first_row(corner) + 6.;
            Rect {
                left: main.x.min(far),
                top: main.y - half,
                right: main.x.max(far),
                bottom: main.y + half,
            }
        });
        lines.collect()
    }

    /// Puts the columns outside of what is around the main branch, which is
    /// the first of `around`.
    fn place(&self, spots: &mut [Spot], around: &[usize], space: f32) {
        let main = spots[around[0]];
        let rects: Vec<_> = around.iter().map(|&index| spots[index].rect()).collect();
        for (corner, (across, down)) in Self::WAYS.into_iter().enumerate() {
            let mut from = self.first_row(corner);
            let blocks = &self.corners[corner];
            let height: f32 = blocks.iter().map(|block| block.height + 2. * ROW).sum();
            let (a, b) = (
                main.y + down * (from - ROW),
                main.y + down * (from + height),
            );
            let beside = rects
                .iter()
                .filter(|rect| rect.bottom > a.min(b) && rect.top < a.max(b));
            let far = beside.map(|rect| match across > 0. {
                true => rect.right - main.x,
                false => main.x - rect.left,
            });
            let far = far.fold(0., f32::max) + 30. + 50. * space;
            for block in blocks {
                // The lines to those below pass the name at its turn.
                let spare = if blocks.len() == 1 { 30. } else { 0. };
                let far = far + (block.before - spare).max(0.);
                for row in &block.rows {
                    let spot = &mut spots[row.index];
                    spot.x = main.x + across * (far + row.x);
                    spot.y = main.y + down * (from + row.y);
                    spot.side = match (row.turn, down > 0.) {
                        (Turn::No, _) if across > 0. => Side::Right,
                        (Turn::No, _) => Side::Left,
                        (Turn::AtEnd, true) | (Turn::AtStart, false) => Side::Below,
                        _ => Side::Above,
                    };
                }
                // The name at a turn is below it.
                from += block.height + if block.before > 0. { 2. * ROW } else { ROW };
            }
        }
    }
}

/// Where the name of a branch is furthest from the lines to it.
fn free_side(spots: &[Spot], index: usize, near: impl Iterator<Item = usize>) -> Side {
    let spot = &spots[index];
    let lines = near.map(|other| (spots[other].y - spot.y).atan2(spots[other].x - spot.x));
    let lines: Vec<_> = lines.collect();
    // Seen from the middle, a name takes more room above or below.
    let sides = [
        (Side::Right, 0., 0.4),
        (Side::Left, PI, 0.4),
        (Side::Below, PI / 2., 1.),
        (Side::Above, -PI / 2., 1.),
    ];
    let mut best = (Side::Right, f32::MIN);
    for (side, angle, taken) in sides {
        let apart = lines.iter().map(|line| {
            let apart = (line - angle).rem_euclid(TAU);
            apart.min(TAU - apart)
        });
        let free = apart.fold(PI, f32::min) - taken;
        // A little better is not worth a name on another side than usual.
        if free > best.1 + 0.05 {
            best = (side, free);
        }
    }
    best.0
}

/// Moves branches apart that cover each other, and out of the way of `lines`.
/// The first one stays.
fn separate(spots: &mut [Spot], members: &[usize], lines: &[Rect]) {
    let mut rects: Vec<_> = members.iter().map(|&index| spots[index].rect()).collect();
    for _ in 0..ROUNDS {
        let mut moved = false;
        for line in lines {
            for rect in &mut rects[1..] {
                if rect.overlaps(line) {
                    moved = true;
                    let by = match rect.top + rect.bottom < line.top + line.bottom {
                        true => line.top - rect.bottom - 1.,
                        false => line.bottom - rect.top + 1.,
                    };
                    rect.shift(0., by);
                }
            }
        }
        for a in 0..rects.len() {
            for b in a + 1..rects.len() {
                let (one, two) = (rects[a], rects[b]);
                let across = one.right.min(two.right) - one.left.max(two.left) + GAP;
                let down = one.bottom.min(two.bottom) - one.top.max(two.top) + GAP;
                if across <= 0. || down <= 0. {
                    continue;
                }
                moved = true;
                let share = if a == 0 { 0. } else { 0.5 };
                let sign = |a: f32, b: f32| if a <= b { 1. } else { -1. };
                let (x, y) = if across < down {
                    let sign = sign(one.left + one.right, two.left + two.right);
                    (across * sign, 0.)
                } else {
                    (0., down * sign(one.top + one.bottom, two.top + two.bottom))
                };
                rects[a].shift(-x * share, -y * share);
                rects[b].shift(x * (1. - share), y * (1. - share));
            }
        }
        if !moved {
            break;
        }
    }
    for (&index, now) in members.iter().zip(&rects) {
        let before = spots[index].rect();
        spots[index].x += now.left - before.left;
        spots[index].y += now.top - before.top;
    }
}

/// Finds other places for branches whose name or line is in the way of another,
/// if nothing builds on them. `members` can move, and `lines` stay free.
fn clear_names(
    spots: &mut [Spot],
    members: &[usize],
    all: &[usize],
    family: &Family,
    lines: &[Rect],
) {
    let ends = |spots: &[Spot], index: usize| {
        let base = family.base[index]?;
        let (from, to) = (&spots[base], &spots[index]);
        Some(((from.x, from.y), (to.x, to.y)))
    };
    let is_clear = |spots: &[Spot], index: usize| {
        let (name, own) = (spots[index].label(), ends(spots, index));
        members
            .iter()
            .filter(|&&other| other != index)
            .all(|&other| {
                let line = ends(spots, other);
                let through = line.is_some_and(|(from, to)| name.is_crossed(from, to));
                let other = spots[other].label();
                !through && !own.is_some_and(|(from, to)| other.is_crossed(from, to))
            })
    };
    for &index in members {
        let Some(base) = family.base[index] else {
            continue;
        };
        if family.size[index] > 1 || is_clear(spots, index) {
            continue;
        }
        let (before, middle) = (spots[index], spots[base]);
        let sides = [Side::Right, Side::Left, Side::Below, Side::Above];
        let turns = [0., 0.15, -0.15, 0.3, -0.3, 0.5, -0.5];
        let places = (0..24).flat_map(|step| {
            let far = 1. + step as f32 * 0.1;
            turns.into_iter().flat_map(move |turn| {
                let (sin, cos) = f32::sin_cos(turn);
                sides.map(|side| (far * cos, far * sin, side))
            })
        });
        let (across, down) = (before.x - middle.x, before.y - middle.y);
        let mut fits = false;
        for (cos, sin, side) in places {
            spots[index].x = middle.x + across * cos - down * sin;
            spots[index].y = middle.y + across * sin + down * cos;
            spots[index].side = side;
            let rect = spots[index].rect();
            let mut others = all.iter().filter(|&&other| other != index);
            fits = !others.any(|&other| rect.overlaps(&spots[other].rect()))
                && !lines.iter().any(|line| rect.overlaps(line))
                && is_clear(spots, index);
            if fits {
                break;
            }
        }
        if !fits {
            spots[index] = before;
        }
    }
}

/// Puts the main branches with what surrounds them beside each other, and
/// below each other where there is room. The first one is the default one.
fn arrange(spots: &mut [Spot], groups: &[Vec<usize>], room: (f32, f32)) -> (f32, f32) {
    struct Column {
        groups: Vec<usize>,
        width: f32,
        height: f32,
    }
    let around = |members: &[usize]| {
        let rects = members.iter().map(|&index| spots[index].rect());
        rects.reduce(|a, b| Rect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        })
    };
    let rects: Vec<_> = groups.iter().filter_map(|group| around(group)).collect();
    let size = |index: usize| {
        let rect = rects[index];
        (rect.right - rect.left, rect.bottom - rect.top)
    };
    let mut order: Vec<_> = (0..rects.len()).collect();
    order[1.min(rects.len())..].sort_by(|&a, &b| size(b).1.total_cmp(&size(a).1));
    let between = GAP;
    let mut columns: Vec<Column> = Vec::new();
    for index in order {
        let (width, height) = size(index);
        let used: f32 = columns.iter().map(|column| column.width + between).sum();
        let below = columns.iter().position(|column| {
            column.height + between + height <= room.1 && width <= column.width * 1.2
        });
        let place = below.or_else(|| {
            if columns.is_empty() || used + width <= room.0 {
                return None;
            }
            let ends = columns.iter().enumerate();
            let shortest = ends.min_by(|a, b| a.1.height.total_cmp(&b.1.height));
            shortest.map(|(place, _)| place)
        });
        match place {
            Some(place) => {
                let column = &mut columns[place];
                column.groups.push(index);
                column.width = column.width.max(width);
                column.height += between + height;
            }
            None => columns.push(Column {
                groups: vec![index],
                width,
                height,
            }),
        }
    }
    let high = columns.iter().fold(0., |most, c| c.height.max(most));
    let mut left = 0.;
    for column in columns {
        let mut top = (high - column.height) / 2.;
        for index in column.groups {
            let (rect, (width, height)) = (rects[index], size(index));
            let free = (column.width - width) / 2.;
            for &member in &groups[index] {
                spots[member].x += left + free - rect.left;
                spots[member].y += top - rect.top;
            }
            top += height + between;
        }
        left += column.width + between;
    }
    ((left - between).max(0.), high)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches::{
        Known,
        tests::{sample, with_remote},
    };
    use verso_git::Repository;

    #[test]
    fn nothing_covers_anything_else() {
        let directory = tempfile::tempdir().unwrap();
        let repository = Repository::discover(&sample(directory.path())).unwrap();
        let mut map = Branches::read(&repository, 14, &Known::default(), &[]).unwrap();
        // Many more, on a main branch and on one that builds on it.
        for index in 0..60 {
            let mut node = map.nodes[3].clone();
            node.name = format!("feat/another-branch-{index}");
            node.base = Some(if index % 3 == 0 { 2 } else { 0 });
            map.nodes.push(node);
        }
        let labels = map.nodes.iter().map(|n| (n.name.clone(), "4 days".into()));
        let labels: Vec<_> = labels.collect();
        let layout = Layout::new(&map, &labels, (1000., 600.));
        assert_eq!(layout, Layout::new(&map, &labels, (1000., 600.)));
        let rects: Vec<_> = layout.spots.iter().map(Spot::rect).collect();
        for a in &rects {
            assert!(a.left >= -1. && a.right <= layout.width + 1.);
            assert!(a.top >= -1. && a.bottom <= layout.height + 1.);
        }
        assert_eq!(covered(&layout), 0);
    }

    #[test]
    fn commits_of_one_side_leave_where_nothing_is() {
        let directory = tempfile::tempdir().unwrap();
        let root = with_remote(directory.path());
        let repository = Repository::discover(&root).unwrap();
        let map = Branches::read(&repository, 14, &Known::default(), &[]).unwrap();
        let labels = map.nodes.iter().map(|n| (n.name.clone(), "4 days".into()));
        let layout = Layout::new(&map, &labels.collect::<Vec<_>>(), (1000., 600.));
        let spurs = layout.spurs.iter();
        let spurs: Vec<_> = spurs
            .map(|spur| (&*map.nodes[spur.index].name, spur.incoming, spur.dots))
            .collect();
        assert_eq!(spurs, [("main", true, 1), ("feat/two", true, 1)]);
        for spur in &layout.spurs {
            for spot in &layout.spots {
                assert!(!spot.label().is_crossed(spur.from, spur.end()));
            }
        }
    }

    fn covered(layout: &Layout) -> usize {
        let rects: Vec<_> = layout.spots.iter().map(Spot::rect).collect();
        let pairs = rects.iter().enumerate();
        let covered = pairs.map(|(index, a)| {
            let others = rects[index + 1..].iter();
            others.filter(|b| a.overlaps(b)).count()
        });
        covered.sum()
    }

    #[test]
    fn no_line_goes_through_a_name() {
        let directory = tempfile::tempdir().unwrap();
        let repository = Repository::discover(&sample(directory.path())).unwrap();
        let start = Branches::read(&repository, 14, &Known::default(), &[]).unwrap();
        // How many are in each stack, how many leave each from its middle, and
        // how many are alone.
        for (stacks, beside, alone) in [
            (&[15][..], 0, 5),
            (&[15], 3, 8),
            (&[12, 6], 1, 10),
            (&[8, 7, 6, 5, 4], 2, 6),
            (&[3, 3, 2], 1, 6),
        ] {
            let mut map = start.clone();
            let add = |map: &mut Branches, name: String, base: usize| {
                let mut node = start.nodes[3].clone();
                node.name = name;
                node.base = Some(base);
                map.nodes.push(node);
                map.nodes.len() - 1
            };
            for (stack, &count) in stacks.iter().enumerate() {
                let mut base = 0;
                for index in 0..count {
                    base = add(&mut map, format!("{stack}{index}-a-rather-long-name"), base);
                    if index == count / 2 {
                        for side in 0..beside {
                            let side = add(&mut map, format!("{stack}-beside-{side}"), base);
                            add(&mut map, format!("{stack}-more-{side}"), side);
                        }
                    }
                }
            }
            for index in 0..alone {
                add(&mut map, format!("fix/alone-{index}"), 0);
            }
            let labels = map.nodes.iter().map(|n| (n.name.clone(), "4 days".into()));
            let labels: Vec<_> = labels.collect();
            for room in [(1200., 800.), (1000., 590.)] {
                let layout = Layout::new(&map, &labels, room);
                let crossed = layout.crossed(&Family::new(&map));
                assert_eq!(covered(&layout), 0, "{stacks:?}");
                // So many stacks leave hardly any room between them.
                let most = usize::from(stacks.len() > 4);
                assert!(crossed.len() <= most, "{stacks:?} {crossed:?}");
                if stacks.len() == 1 && beside == 0 {
                    let size = (layout.width, layout.height);
                    assert!(
                        size.0 <= room.0 * 1.05 && size.1 <= room.1 * 1.05,
                        "{size:?}"
                    );
                }
            }
        }
    }
}
