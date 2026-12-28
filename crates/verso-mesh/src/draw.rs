//! Draws a mesh into a picture, line by line of the display.

use crate::{Mesh, Vector, dot, minus, unit};
use rayon::prelude::*;

/// From where a model is seen, and how large. Angles are in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// How far one walked around it. Zero is in front, and it grows to the right.
    pub around: f32,
    /// How far above the ground one looks from. A quarter turn is the top.
    pub above: f32,
    /// The point of the model that is at `middle`.
    pub center: Vector,
    /// Where that is in the picture.
    pub middle: [f32; 2],
    /// Pixels for each unit of the model.
    pub scale: f32,
}

impl View {
    /// Where right, up and towards the viewer are.
    fn axes(&self) -> [Vector; 3] {
        let (sin, cos) = self.around.sin_cos();
        let (high, flat) = self.above.sin_cos();
        [
            [cos, sin, 0.],
            [-sin * high, cos * high, flat],
            [sin * flat, -cos * flat, high],
        ]
    }
}

/// Where the light comes from: over the left shoulder.
const LIGHT: Vector = [-0.35, 0.5, 0.79];
/// How much of the colour is left where it does not reach.
const SHADE: f32 = 0.32;
const EDGE: [u8; 3] = [28, 32, 40];

struct Canvas<'a> {
    width: usize,
    /// The first line that it has.
    top: usize,
    lines: usize,
    colors: &'a mut [[u8; 4]],
    /// How near what was drawn is.
    depths: Vec<f32>,
}

impl Canvas<'_> {
    fn triangle(&mut self, corners: [Vector; 3], light: impl FnOnce() -> [f32; 3], color: [u8; 3]) {
        let [a, b, c] = corners;
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        let range = |axis: usize, from: usize, end: usize| {
            let low = a[axis].min(b[axis]).min(c[axis]) - 0.5;
            let high = a[axis].max(b[axis]).max(c[axis]) - 0.5;
            let first = (low.ceil().max(0.) as usize).max(from);
            let last = ((high.floor() + 1.).max(0.) as usize).min(end);
            first..last
        };
        let rows = range(1, self.top, self.top + self.lines);
        let columns = range(0, 0, self.width);
        if area == 0. || rows.is_empty() || columns.is_empty() {
            return;
        }
        let light = light();
        // How much each corner counts, and how that changes to the right.
        let weight = |from: Vector, to: Vector, x: f32, y: f32| {
            ((to[0] - from[0]) * (y - from[1]) - (to[1] - from[1]) * (x - from[0])) / area
        };
        let steps = [(b, c), (c, a), (a, b)].map(|(from, to)| -(to[1] - from[1]) / area);
        for row in rows {
            let (x, y) = (columns.start as f32 + 0.5, row as f32 + 0.5);
            let start = [(b, c), (c, a), (a, b)].map(|(from, to)| weight(from, to, x, y));
            let line = (row - self.top) * self.width;
            for column in columns.clone() {
                let along = (column - columns.start) as f32;
                let weights: Vector = std::array::from_fn(|i| start[i] + steps[i] * along);
                // A little more than nothing, so that there are no gaps.
                if weights.iter().any(|weight| *weight < -1e-5) {
                    continue;
                }
                let depth = dot(weights, [a[2], b[2], c[2]]);
                let at = line + column;
                if depth > self.depths[at] {
                    self.depths[at] = depth;
                    let light = dot(weights, light);
                    let [red, green, blue] = color.map(|part| (f32::from(part) * light) as u8);
                    self.colors[at] = [red, green, blue, u8::MAX];
                }
            }
        }
    }

    /// `nearer` lifts it over the surfaces that it belongs to.
    fn line(&mut self, [from, to]: [Vector; 2], nearer: f32, thick: usize) {
        let along = minus(to, from);
        let steps = along[0].abs().max(along[1].abs());
        if !steps.is_finite() {
            return;
        }
        // Only the part in these lines, as it may go far beyond the picture.
        let (mut first, mut last) = (0_f32, 1_f32);
        let sides = [
            (from[0], along[0], self.width as f32),
            (from[1] - self.top as f32, along[1], self.lines as f32),
        ];
        for (start, along, end) in sides {
            if along == 0. {
                if start < -2. || start > end + 2. {
                    return;
                }
                continue;
            }
            let (a, b) = ((-2. - start) / along, (end + 2. - start) / along);
            first = first.max(a.min(b));
            last = last.min(a.max(b));
        }
        if first > last {
            return;
        }
        let steps = steps.max(1.);
        let offset = (thick as f32 - 1.) / 2.;
        for step in (first * steps) as usize..=(last * steps).ceil() as usize {
            let part = (step as f32 / steps).min(1.);
            let depth = from[2] + along[2] * part + nearer;
            let x = from[0] + along[0] * part - offset;
            let y = from[1] + along[1] * part - offset;
            for (over, down) in (0..thick * thick).map(|n| (n % thick, n / thick)) {
                let (x, y) = (x.floor() + over as f32, y.floor() + down as f32);
                let top = self.top as f32;
                if x < 0. || y < top || x >= self.width as f32 || y >= top + self.lines as f32 {
                    continue;
                }
                let at = (y as usize - self.top) * self.width + x as usize;
                if depth > self.depths[at] {
                    let [red, green, blue] = EDGE;
                    self.colors[at] = [red, green, blue, u8::MAX];
                }
            }
        }
    }
}

/// Draws a mesh. Each pixel is red, green, blue and how much covers what is
/// behind. With more than one sample along each side of a pixel, it is smooth
/// but takes longer.
pub fn draw(mesh: &Mesh, view: &View, [width, height]: [usize; 2], samples: usize) -> Vec<[u8; 4]> {
    let samples = samples.max(1);
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let fine = samples as f32;
    let [right, up, towards] = view.axes();
    let points = mesh.points.par_iter().map(|point| {
        let from = minus(*point, view.center);
        [
            (view.middle[0] + dot(from, right) * view.scale) * fine,
            (view.middle[1] - dot(from, up) * view.scale) * fine,
            dot(from, towards) * view.scale * fine,
        ]
    });
    let points = points.collect::<Vec<_>>();
    let light = unit(LIGHT);
    let shade = |normal: Vector| {
        let seen = [dot(normal, right), dot(normal, up), dot(normal, towards)];
        // Of an open surface, both sides can be seen.
        let seen = if seen[2] < 0. { seen.map(|v| -v) } else { seen };
        SHADE + (1. - SHADE) * dot(seen, light).max(0.) + 0.12 * seen[2].powi(12)
    };
    let size = mesh.size();
    let nearer = dot(size, size).sqrt() * view.scale * fine * 0.0015 + 0.5;

    // Every thread draws some lines of the whole picture.
    let parts = (rayon::current_num_threads() * 4).min(height);
    let lines = height.div_ceil(parts);
    let faces = sort(&mesh.triangles, &points, lines * samples, parts);
    let edges = sort(&mesh.edges, &points, lines * samples, parts);
    let mut picture = vec![[0_u8; 4]; width * height];
    picture
        .par_chunks_mut(width * lines)
        .enumerate()
        .for_each(|(part, picture)| {
            let wide = width * samples;
            let mut colors = vec![[0; 4]; picture.len() * samples * samples];
            let mut canvas = Canvas {
                width: wide,
                top: part * lines * samples,
                lines: colors.len() / wide,
                depths: vec![f32::NEG_INFINITY; colors.len()],
                colors: &mut colors,
            };
            for index in faces.iter().flat_map(|some| &some[part]) {
                let index = *index as usize;
                let corners = &mesh.triangles[index];
                let corners = corners.map(|corner| points[corner as usize]);
                let light = || mesh.normals[index].map(shade);
                canvas.triangle(corners, light, mesh.colors[index]);
            }
            for index in edges.iter().flat_map(|some| &some[part]) {
                let edge = mesh.edges[*index as usize];
                canvas.line(edge.map(|end| points[end as usize]), nearer, samples);
            }
            shrink(&colors, picture, width, samples);
        });
    picture
}

/// Finds what is in which part of the picture, so that each thread only looks
/// at what it has to draw. Each part has `lines` lines.
fn sort<const N: usize>(
    shapes: &[[u32; N]],
    points: &[Vector],
    lines: usize,
    parts: usize,
) -> Vec<Vec<Vec<u32>>> {
    const EACH: usize = 1 << 15;
    let some = shapes.par_chunks(EACH).enumerate().map(|(chunk, shapes)| {
        let mut sorted = vec![Vec::new(); parts];
        for (index, corners) in shapes.iter().enumerate() {
            let heights = corners.map(|corner| points[corner as usize][1]);
            let low = heights.iter().copied().fold(f32::INFINITY, f32::min);
            let high = heights.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            // Lines are thicker than nothing.
            let part = |height: f32| (height / lines as f32).floor();
            let (first, last) = (part(low - 3.), part(high + 3.));
            if last < 0. || first >= parts as f32 {
                continue;
            }
            let last = (last as usize).min(parts - 1);
            for sorted in &mut sorted[first.max(0.) as usize..=last] {
                sorted.push((chunk * EACH + index) as u32);
            }
        }
        sorted
    });
    some.collect()
}

/// Mixes the samples of each pixel.
fn shrink(from: &[[u8; 4]], to: &mut [[u8; 4]], width: usize, samples: usize) {
    if samples == 1 {
        to.copy_from_slice(from);
        return;
    }
    for (index, pixel) in to.iter_mut().enumerate() {
        let (column, line) = (index % width * samples, index / width * samples);
        let mut sum = [0_u32; 3];
        let mut covered = 0;
        for row in line..line + samples {
            let start = row * width * samples + column;
            for sample in &from[start..start + samples] {
                if sample[3] > 0 {
                    covered += 1;
                    for (sum, part) in sum.iter_mut().zip(sample) {
                        *sum += u32::from(*part);
                    }
                }
            }
        }
        if covered > 0 {
            let [red, green, blue] = sum.map(|sum| (sum / covered) as u8);
            let all = (samples * samples) as u32;
            *pixel = [red, green, blue, (covered * 255 / all) as u8];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::cuboid;
    use std::f32::consts::FRAC_PI_2;

    /// How many pixels wide and high what is drawn is.
    fn measure(picture: &[[u8; 4]], width: usize) -> [usize; 2] {
        let covered = picture
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[3] > 127);
        let places: Vec<_> = covered.map(|(at, _)| [at % width, at / width]).collect();
        [0, 1].map(|axis| {
            let along = places.iter().map(|place| place[axis]);
            let (low, high) = (along.clone().min().unwrap(), along.max().unwrap());
            high - low + 1
        })
    }

    #[test]
    fn each_side_is_seen_from_where_it_is() {
        let mesh = Mesh::read(cuboid([10., 20., 30.]).as_bytes(), "stl", None).unwrap();
        let near = |a: [usize; 2], b: [usize; 2]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2);
        for (around, above, seen) in [
            (0., 0., [20, 60]),
            (FRAC_PI_2, 0., [40, 60]),
            (0., FRAC_PI_2, [20, 40]),
        ] {
            let view = View {
                around,
                above,
                center: [5., 10., 15.],
                middle: [60., 50.],
                scale: 2.,
            };
            for samples in [1, 2] {
                let picture = draw(&mesh, &view, [120, 100], samples);
                let is = measure(&picture, 120);
                assert!(near(is, seen), "{is:?} instead of {seen:?}");
                // In the middle is the flat side, which is lit and whole.
                let middle = picture[50 * 120 + 60];
                assert!(middle[3] == 255 && middle[2] > 100, "{middle:?}");
            }
        }
    }

    #[test]
    fn what_is_in_front_hides_what_is_behind() {
        // Two sheets, the red one in front, that is at a smaller Y.
        let sheet = |y: f32| [[0., y, 0.], [10., y, 0.], [0., y, 10.]];
        let mesh = Mesh::new(crate::Soup {
            corners: vec![sheet(5.), sheet(1.)],
            colors: vec![[0, 0, 200], [200, 0, 0]],
            ..Default::default()
        });
        let mesh = mesh.unwrap();
        let view = |around| View {
            around,
            above: 0.,
            center: [3., 3., 3.],
            middle: [20., 20.],
            scale: 3.,
        };
        let middle = |around| draw(&mesh, &view(around), [40, 40], 1)[20 * 40 + 20];
        assert!(middle(0.)[0] > 60 && middle(0.)[2] == 0);
        let behind = middle(std::f32::consts::PI);
        assert!(behind[2] > 60 && behind[0] == 0);
    }

    #[test]
    fn nothing_breaks_far_outside() {
        let mesh = Mesh::read(cuboid([1e6, 1e-6, 1.]).as_bytes(), "stl", None).unwrap();
        for scale in [1e-6, 1., 1e6] {
            let view = View {
                around: 0.6,
                above: 0.4,
                center: [0.; 3],
                middle: [-300., 1e5],
                scale,
            };
            assert_eq!(draw(&mesh, &view, [30, 20], 2).len(), 600);
        }
    }
}
