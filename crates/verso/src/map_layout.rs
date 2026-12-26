//! Where the branches are on the map. The same branches always get the same
//! places, and what builds on something surrounds it.

use crate::branches::Branches;
use std::f32::consts::{PI, TAU};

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

impl Spot {
    /// How far the name is from the middle.
    pub fn label_distance(&self) -> f32 {
        // Room for the frame around what is checked out.
        self.radius + 14.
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
}

impl Layout {
    /// `labels` are the two lines beside each branch. If there is less room
    /// than it would like, everything moves closer together.
    pub fn new(branches: &Branches, labels: &[(String, String)], room: (f32, f32)) -> Self {
        let mut layout = Self::spaced(branches, labels, 1., room);
        for space in [0.85, 0.7, 0.55] {
            if layout.width <= room.0 && layout.height <= room.1 {
                break;
            }
            layout = Self::spaced(branches, labels, space, room);
        }
        layout
    }

    fn spaced(
        branches: &Branches,
        labels: &[(String, String)],
        space: f32,
        room: (f32, f32),
    ) -> Self {
        let nodes = &branches.nodes;
        let mut children = vec![Vec::new(); nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            if let Some(base) = node.base {
                children[base].push(index);
            }
        }
        for children in &mut children {
            children.sort_by(|&a, &b| nodes[a].name.cmp(&nodes[b].name));
        }
        // Everything comes after what it builds on.
        let mut leaves = vec![1.0_f32; nodes.len()];
        for index in (0..nodes.len()).rev() {
            let sum: f32 = children[index].iter().map(|&child| leaves[child]).sum();
            leaves[index] = sum.max(1.);
        }
        let spot = |index: usize| {
            let node = &nodes[index];
            let radius = match (node.main, node.default) {
                (_, true) => 26.,
                (true, _) => 18. + children[index].len().min(6) as f32,
                _ => 13. + children[index].len().min(4) as f32,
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
        // Names move to where no line is, which changes how much room they need.
        for _ in 0..3 {
            for index in 0..nodes.len() {
                let near = children[index].iter().copied().chain(nodes[index].base);
                spots[index].side = free_side(&spots, index, near);
            }
            for members in &groups {
                separate(&mut spots, members);
            }
        }
        let (width, height) = arrange(&mut spots, &groups, room);
        Self {
            spots,
            width,
            height,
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

/// Moves branches apart that cover each other. The first one stays.
fn separate(spots: &mut [Spot], members: &[usize]) {
    for _ in 0..ROUNDS {
        let mut moved = false;
        for (place, &a) in members.iter().enumerate() {
            for &b in &members[place + 1..] {
                let (one, two) = (spots[a].rect(), spots[b].rect());
                let across = one.right.min(two.right) - one.left.max(two.left) + GAP;
                let down = one.bottom.min(two.bottom) - one.top.max(two.top) + GAP;
                if across <= 0. || down <= 0. {
                    continue;
                }
                moved = true;
                let share = if place == 0 { 0. } else { 0.5 };
                let sign = |a: f32, b: f32| if a <= b { 1. } else { -1. };
                if across < down {
                    let by = across * sign(one.left + one.right, two.left + two.right);
                    spots[a].x -= by * share;
                    spots[b].x += by * (1. - share);
                } else {
                    let by = down * sign(one.top + one.bottom, two.top + two.bottom);
                    spots[a].y -= by * share;
                    spots[b].y += by * (1. - share);
                }
            }
        }
        if !moved {
            return;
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
    use crate::branches::{Known, tests::sample};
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
        let mut covered = 0;
        for (index, a) in rects.iter().enumerate() {
            assert!(a.left >= -1. && a.right <= layout.width + 1.);
            assert!(a.top >= -1. && a.bottom <= layout.height + 1.);
            for b in &rects[index + 1..] {
                let apart = a.right <= b.left || b.right <= a.left;
                covered += usize::from(!(apart || a.bottom <= b.top || b.bottom <= a.top));
            }
        }
        assert_eq!(covered, 0);
    }
}
