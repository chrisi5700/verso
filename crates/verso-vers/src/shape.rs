//! Simple shapes, from which everything is put together.

use crate::space::{Place, UP, V, chance};
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub corners: [V; 3],
    pub normals: [V; 3],
    /// As amounts of light.
    pub color: V,
    /// How much it shines by itself.
    pub glow: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub faces: Vec<Face>,
}

/// A colour as it is written in web pages, as amounts of light.
pub fn hex(color: u32) -> V {
    let part = |shift: u32| {
        let part = (color >> shift & 255) as f32 / 255.;
        match part <= 0.04045 {
            true => part / 12.92,
            false => ((part + 0.055) / 1.055).powf(2.4),
        }
    };
    V(part(16), part(8), part(0))
}

impl Shape {
    fn face(&mut self, corners: [V; 3], normals: [V; 3]) {
        let [a, b, c] = corners;
        let across = (b - a).cross(c - a);
        if across.length() < 1e-9 {
            return;
        }
        // All of them are seen from outside.
        let out = normals[0] + normals[1] + normals[2];
        let turned = across.dot(out) < 0.;
        let order = if turned { [0, 2, 1] } else { [0, 1, 2] };
        self.faces.push(Face {
            corners: order.map(|i| corners[i]),
            normals: order.map(|i| normals[i]),
            color: V::all(1.),
            glow: 0.,
        });
    }

    fn quad(&mut self, corners: [V; 4], normals: [V; 4]) {
        for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
            self.face([a, b, c].map(|i| corners[i]), [a, b, c].map(|i| normals[i]));
        }
    }

    /// Every face is flat, as if it had been cut.
    pub fn flat(mut self) -> Self {
        for face in &mut self.faces {
            let [a, b, c] = face.corners;
            face.normals = [(b - a).cross(c - a).unit(); 3];
        }
        self
    }

    pub fn color(mut self, color: u32) -> Self {
        let color = hex(color);
        for face in &mut self.faces {
            face.color = color;
        }
        self
    }

    /// Faces differ a little, like planks or leaves do.
    pub fn uneven(mut self, much: f32, seed: u32) -> Self {
        for (index, face) in self.faces.iter_mut().enumerate() {
            let by = 1. + (chance(seed.wrapping_add(index as u32 / 2)) - 0.5) * much;
            face.color = face.color * by;
        }
        self
    }

    pub fn glow(mut self, glow: f32) -> Self {
        for face in &mut self.faces {
            face.glow = glow;
        }
        self
    }

    pub fn put(mut self, place: &Place) -> Self {
        for face in &mut self.faces {
            face.corners = face.corners.map(|p| place.point(p));
            face.normals = face.normals.map(|n| place.normal(n));
        }
        self
    }

    pub fn at(self, x: f32, y: f32, z: f32) -> Self {
        self.put(&Place::at(V(x, y, z)))
    }

    pub fn add(&mut self, other: Self) {
        self.faces.extend(other.faces);
    }
}

/// A box around the origin with round edges. With one step they are cut off.
pub fn rounded(size: V, radius: f32, steps: usize) -> Shape {
    let half = size * 0.5;
    let radius = radius.min(half.0).min(half.1).min(half.2);
    let inner = half - V::all(radius);
    // Where the lines of the grid are on each side, from -1 to 1.
    let lines = |half: f32| {
        let bends = (0..=steps).map(|i| {
            let angle = PI / 4. * (1. - i as f32 / steps as f32);
            half - radius + radius * angle.tan()
        });
        let bends = bends.collect::<Vec<_>>();
        let mut lines = bends.iter().map(|line| -line).collect::<Vec<_>>();
        lines.extend(bends.iter().rev());
        lines
    };
    let mut shape = Shape::default();
    for axis in 0..3 {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let (across, along) = (lines(half.axis(u)), lines(half.axis(v)));
        for side in [-1., 1.] {
            let corner = |i: usize, j: usize| {
                let mut p = [0.; 3];
                p[axis] = half.axis(axis) * side;
                (p[u], p[v]) = (across[i], along[j]);
                let p = V(p[0], p[1], p[2]);
                let core = p.low(inner).high(-inner);
                let normal = match radius > 0. {
                    true => (p - core).unit(),
                    false => {
                        let mut n = [0.; 3];
                        n[axis] = side;
                        V(n[0], n[1], n[2])
                    }
                };
                (core + normal * radius, normal)
            };
            for i in 0..across.len() - 1 {
                for j in 0..along.len() - 1 {
                    let corners = [
                        corner(i, j),
                        corner(i + 1, j),
                        corner(i + 1, j + 1),
                        corner(i, j + 1),
                    ];
                    let points = match radius > 0. {
                        true => corners.map(|(point, _)| point),
                        false => corners.map(|(point, n)| {
                            let mut p = [point.0, point.1, point.2];
                            p[axis] = half.axis(axis) * side;
                            let _ = n;
                            V(p[0], p[1], p[2])
                        }),
                    };
                    shape.quad(points, corners.map(|(_, normal)| normal));
                }
            }
        }
    }
    shape
}

/// A block that stands on the ground, with its edges cut off.
pub fn block(size: V, cut: f32) -> Shape {
    rounded(size, cut, 1).flat().at(0., 0., size.2 / 2.)
}

/// Turns an outline of distances and heights around Z.
pub fn turned(outline: &[(f32, f32)], sides: usize) -> Shape {
    let mut shape = Shape::default();
    // Whether it goes up on the outside, and so which side is out.
    let first = (0., outline[0].1);
    let last = (0., outline[outline.len() - 1].1);
    let round = [&[first], outline, &[last, first]].concat();
    let area: f32 = round
        .windows(2)
        .map(|p| p[0].0 * p[1].1 - p[1].0 * p[0].1)
        .sum();
    let out_is = area.signum();
    let slopes: Vec<_> = outline
        .windows(2)
        .map(|pair| {
            let (out, up) = (pair[1].0 - pair[0].0, pair[1].1 - pair[0].1);
            (V(up, 0., -out) * out_is).unit()
        })
        .collect();
    let slope = |i: usize| {
        let before = slopes[i.saturating_sub(1).min(slopes.len() - 1)];
        let after = slopes[i.min(slopes.len() - 1)];
        (before + after).unit()
    };
    for side in 0..sides {
        let corner = |i: usize, side: usize| {
            let (sin, cos) = (side as f32 / sides as f32 * TAU).sin_cos();
            let (out, up) = outline[i];
            let n = slope(i);
            (V(out * cos, out * sin, up), V(n.0 * cos, n.0 * sin, n.2))
        };
        for i in 0..outline.len() - 1 {
            let corners = [
                corner(i, side),
                corner(i, side + 1),
                corner(i + 1, side + 1),
                corner(i + 1, side),
            ];
            shape.quad(corners.map(|c| c.0), corners.map(|c| c.1));
        }
    }
    shape
}

/// A ball, where more detail makes it rounder.
pub fn ball(radius: V, detail: usize) -> Shape {
    // They are needed many times for each picture.
    static ROUND: [OnceLock<Shape>; 4] = [const { OnceLock::new() }; 4];
    let round = ROUND[detail.min(3)].get_or_init(|| round(detail.min(3)));
    round.clone().put(&Place::default().stretch(radius))
}

fn round(detail: usize) -> Shape {
    let g = (1. + 5_f32.sqrt()) / 2.;
    let points = [
        V(-1., g, 0.),
        V(1., g, 0.),
        V(-1., -g, 0.),
        V(1., -g, 0.),
        V(0., -1., g),
        V(0., 1., g),
        V(0., -1., -g),
        V(0., 1., -g),
        V(g, 0., -1.),
        V(g, 0., 1.),
        V(-g, 0., -1.),
        V(-g, 0., 1.),
    ];
    const FACES: [[usize; 3]; 20] = [
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];
    let mut faces: Vec<_> = FACES
        .iter()
        .map(|face| face.map(|i| points[i].unit()))
        .collect();
    for _ in 0..detail {
        faces = faces
            .into_iter()
            .flat_map(|[a, b, c]| {
                let (ab, bc, ca) = ((a + b).unit(), (b + c).unit(), (c + a).unit());
                [[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]
            })
            .collect();
    }
    let mut shape = Shape::default();
    for face in faces {
        shape.face(face, face);
    }
    shape
}

/// A ball whose surface goes in and out, such as the crown of a tree.
pub fn lump(radius: V, detail: usize, seed: u32) -> Shape {
    let mut shape = ball(V::all(1.), detail);
    for face in &mut shape.faces {
        face.corners = face.corners.map(|p| {
            let key = (p * 50. + V::all(200.)) * 1.;
            let key = (key.0.round() as u32) * 7919 + (key.1.round() as u32) * 104_729;
            let key = key.wrapping_add((p.2 * 50. + 200.).round() as u32 * 1_299_709);
            p * (0.9 + 0.2 * chance(key.wrapping_add(seed)))
        });
    }
    shape.put(&Place::default().stretch(radius)).flat()
}

/// A round bar through points, with its ends closed and as thick as it says
/// at each.
pub fn bar(points: &[(V, f32)], sides: usize) -> Shape {
    let mut shape = Shape::default();
    let along = |i: usize| {
        let before = points[i.saturating_sub(1)].0;
        let after = points[(i + 1).min(points.len() - 1)].0;
        (after - before).unit()
    };
    // The same side for all, so that it does not twist.
    let [first, _] = along(0).sides();
    let corner = |i: usize, side: usize| {
        let along = along(i);
        let x = (first - along * first.dot(along)).unit();
        let (sin, cos) = (side as f32 / sides as f32 * TAU).sin_cos();
        let out = x * cos + along.cross(x) * sin;
        (points[i].0 + out * points[i].1, out)
    };
    for side in 0..sides {
        for i in 0..points.len() - 1 {
            let corners = [
                corner(i, side),
                corner(i, side + 1),
                corner(i + 1, side + 1),
                corner(i + 1, side),
            ];
            shape.quad(corners.map(|c| c.0), corners.map(|c| c.1));
        }
        for (i, out) in [(0, -1.), (points.len() - 1, 1.)] {
            let normal = along(i) * out;
            shape.face(
                [points[i].0, corner(i, side).0, corner(i, side + 1).0],
                [normal; 3],
            );
        }
    }
    shape
}

/// A flat outline that goes up from the ground.
pub fn slab(outline: &[(f32, f32)], height: f32) -> Shape {
    let mut shape = Shape::default();
    let count = outline.len() as f32;
    let middle = outline
        .iter()
        .fold(V::default(), |sum, p| sum + V(p.0, p.1, 0.))
        * (1. / count);
    for (index, &(x, y)) in outline.iter().enumerate() {
        let (to_x, to_y) = outline[(index + 1) % outline.len()];
        let (a, b) = (V(x, y, 0.), V(to_x, to_y, 0.));
        let up = UP * height;
        let out = (b - a).cross(UP).unit();
        let out = if out.dot(a - middle) < 0. { -out } else { out };
        shape.quad([a, b, b + up, a + up], [out; 4]);
        shape.face([middle + up, a + up, b + up], [UP; 3]);
        shape.face([middle, a, b], [-UP; 3]);
    }
    shape
}
