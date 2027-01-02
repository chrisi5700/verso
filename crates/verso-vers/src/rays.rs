//! Finds what a ray of light meets first.

use crate::model::Face;
use crate::space::{Place, V};

/// How many faces are looked at one by one.
const FEW: usize = 4;

#[derive(Clone, Copy)]
pub struct Node {
    pub low: V,
    pub high: V,
    /// The first face, or where the second half is.
    pub next: u32,
    /// None if it has halves. The first half comes right after it.
    pub count: u32,
}

/// Faces in boxes in boxes, to find the nearest one without trying all.
#[derive(Clone, Default)]
pub struct Rays {
    pub nodes: Vec<Node>,
    /// In the order in which the boxes have them.
    pub faces: Vec<Face>,
}

pub struct Hit {
    pub far: f32,
    pub face: usize,
}

fn bounds(faces: &[Face]) -> (V, V) {
    let corners = faces.iter().flat_map(|face| face.corners);
    let nothing = (V::all(f32::MAX), V::all(f32::MIN));
    corners.fold(nothing, |(low, high), corner| {
        (low.low(corner), high.high(corner))
    })
}

impl Rays {
    pub fn new(faces: &[Face]) -> Self {
        let mut order: Vec<u32> = (0..faces.len() as u32).collect();
        let mut rays = Self::default();
        if !faces.is_empty() {
            rays.split(faces, &mut order, 0);
        }
        rays.faces = order.iter().map(|&index| faces[index as usize]).collect();
        rays
    }

    /// Many things that have their boxes already, each at its own place. That
    /// is quick, so that furniture can be moved.
    pub fn join<'a>(things: impl IntoIterator<Item = (&'a Self, Place)>) -> Self {
        let mut parts: Vec<Self> = things
            .into_iter()
            .filter(|(thing, _)| !thing.faces.is_empty())
            .map(|(thing, place)| thing.put(&place))
            .collect();
        parts.sort_by(|a, b| {
            let middle = |rays: &Self| rays.nodes[0].low + rays.nodes[0].high;
            let (a, b) = (middle(a), middle(b));
            (a.0 + a.1).total_cmp(&(b.0 + b.1))
        });
        let mut all = Self::default();
        all.halve(&parts);
        all
    }

    fn put(&self, place: &Place) -> Self {
        let node = |node: &Node| {
            let (mut low, mut high) = (V::all(f32::MAX), V::all(f32::MIN));
            for corner in 0..8 {
                let pick = |bit: u32| {
                    if corner & bit == 0 {
                        node.low
                    } else {
                        node.high
                    }
                };
                let corner = place.point(V(pick(1).0, pick(2).1, pick(4).2));
                (low, high) = (low.low(corner), high.high(corner));
            }
            Node { low, high, ..*node }
        };
        Self {
            nodes: self.nodes.iter().map(node).collect(),
            faces: self.faces.iter().map(|face| face.put(place)).collect(),
        }
    }

    fn halve(&mut self, parts: &[Self]) {
        match parts {
            [] => {}
            [one] => {
                let (nodes, faces) = (self.nodes.len() as u32, self.faces.len() as u32);
                self.nodes.extend(one.nodes.iter().map(|node| Node {
                    next: node.next + if node.count == 0 { nodes } else { faces },
                    ..*node
                }));
                self.faces.extend(&one.faces);
            }
            _ => {
                let (first, second) = parts.split_at(parts.len() / 2);
                let own = self.nodes.len();
                let roots = parts.iter().map(|part| part.nodes[0]);
                let all = roots.reduce(|a, b| Node {
                    low: a.low.low(b.low),
                    high: a.high.high(b.high),
                    ..a
                });
                self.nodes.extend(all.map(|all| Node {
                    next: 0,
                    count: 0,
                    ..all
                }));
                self.halve(first);
                self.nodes[own].next = self.nodes.len() as u32;
                self.halve(second);
            }
        }
    }

    fn split(&mut self, faces: &[Face], order: &mut [u32], start: usize) {
        let (mut low, mut high) = (V::all(f32::MAX), V::all(f32::MIN));
        for &index in order.iter() {
            let (from, to) = bounds(&faces[index as usize..][..1]);
            (low, high) = (low.low(from), high.high(to));
        }
        let own = self.nodes.len();
        self.nodes.push(Node {
            low,
            high,
            next: start as u32,
            count: order.len() as u32,
        });
        if order.len() <= FEW {
            return;
        }
        let middle = |index: u32, axis: usize| {
            let corners = faces[index as usize].corners;
            corners.iter().map(|corner| corner.axis(axis)).sum::<f32>()
        };
        let area = |low: V, high: V| {
            let size = high - low;
            size.0 * size.1 + size.1 * size.2 + size.2 * size.0
        };
        // Where both halves together are the smallest.
        let mut best = (f32::MAX, 0, order.len() / 2);
        for axis in 0..3 {
            order.sort_by(|a, b| middle(*a, axis).total_cmp(&middle(*b, axis)));
            let grow = |bounds: &mut (V, V), index: u32| {
                for corner in faces[index as usize].corners {
                    *bounds = (bounds.0.low(corner), bounds.1.high(corner));
                }
                area(bounds.0, bounds.1)
            };
            let nothing = (V::all(f32::MAX), V::all(f32::MIN));
            let mut bounds = nothing;
            let mut after: Vec<f32> = order
                .iter()
                .rev()
                .map(|&index| grow(&mut bounds, index))
                .collect();
            after.reverse();
            bounds = nothing;
            for cut in 1..order.len() {
                let before = grow(&mut bounds, order[cut - 1]);
                let cost = before * cut as f32 + after[cut] * (order.len() - cut) as f32;
                if cost < best.0 {
                    best = (cost, axis, cut);
                }
            }
        }
        let (_, axis, cut) = best;
        order.sort_by(|a, b| middle(*a, axis).total_cmp(&middle(*b, axis)));
        let (first, second) = order.split_at_mut(cut);
        self.split(faces, first, start);
        self.nodes[own].next = self.nodes.len() as u32;
        self.nodes[own].count = 0;
        self.split(faces, second, start + cut);
    }

    /// The nearest face up to this far away. With `any`, the first one found.
    fn look(&self, from: V, to: V, mut far: f32, any: bool) -> Option<Hit> {
        let inverse = V(1. / to.0, 1. / to.1, 1. / to.2);
        let meets = |node: &Node, far: f32| {
            let (a, b) = (
                (node.low - from).times(inverse),
                (node.high - from).times(inverse),
            );
            let (near, end) = (a.low(b), a.high(b));
            let near = near.0.max(near.1).max(near.2).max(0.);
            (near <= end.0.min(end.1).min(end.2).min(far)).then_some(near)
        };
        let mut hit = None;
        if self.nodes.is_empty() {
            return hit;
        }
        let mut waiting = [0_u32; 64];
        let mut count = 1;
        while count > 0 {
            count -= 1;
            let index = waiting[count] as usize;
            let node = &self.nodes[index];
            if meets(node, far).is_none() {
                continue;
            }
            if node.count == 0 {
                let (first, second) = (index + 1, node.next as usize);
                let near = [
                    meets(&self.nodes[first], far),
                    meets(&self.nodes[second], far),
                ];
                let order = match near {
                    [Some(a), Some(b)] if a <= b => [Some(second), Some(first)],
                    [Some(_), Some(_)] => [Some(first), Some(second)],
                    [a, b] => [a.map(|_| first), b.map(|_| second)],
                };
                for half in order.into_iter().flatten() {
                    waiting[count] = half as u32;
                    count += 1;
                }
                continue;
            }
            let start = node.next as usize;
            for (at, face) in (start..).zip(&self.faces[start..start + node.count as usize]) {
                let [corner, one, two] = face.corners;
                let (one, two) = (one - corner, two - corner);
                let p = to.cross(two);
                let area = one.dot(p);
                if area.abs() < 1e-12 {
                    continue;
                }
                let t = from - corner;
                let across = t.dot(p) / area;
                if !(0. ..=1.).contains(&across) {
                    continue;
                }
                let q = t.cross(one);
                let along = to.dot(q) / area;
                if along < 0. || across + along > 1. {
                    continue;
                }
                let distance = two.dot(q) / area;
                if distance > 1e-4 && distance < far {
                    far = distance;
                    hit = Some(Hit { far, face: at });
                    if any {
                        return hit;
                    }
                }
            }
        }
        hit
    }

    pub fn first(&self, from: V, to: V) -> Option<Hit> {
        self.look(from, to, f32::MAX, false)
    }

    pub fn is_blocked(&self, from: V, to: V, far: f32) -> bool {
        self.look(from, to, far, true).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Mesh, meshes};
    use crate::space::{UP, chance};

    #[test]
    fn the_nearest_face_is_found() {
        // Two balls above each other.
        let ball = &meshes(&Default::default()).unwrap()[Mesh::Dot as usize];
        let mut faces = ball.clone();
        faces.extend(ball.iter().map(|face| Face {
            corners: face.corners.map(|corner| corner - UP * 5.),
            ..*face
        }));
        let rays = Rays::new(&faces);
        for seed in 0..200 {
            let (x, y) = (chance(seed) * 0.4 - 0.2, chance(seed + 999) * 0.4 - 0.2);
            let from = V(x, y, 9.);
            let hit = rays.first(from, -UP).unwrap();
            let on_ball = 9. - (0.37_f32.powi(2) - x * x - y * y).sqrt();
            assert!((hit.far - on_ball).abs() < 0.02, "{} {on_ball}", hit.far);
            assert!(!rays.is_blocked(from, UP, 99.));
            assert!(!rays.is_blocked(from, -UP, 8.6));
        }
        assert!(rays.first(V(3., 0., 9.), -UP).is_none());
    }
}
