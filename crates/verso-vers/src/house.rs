//! The house and what stands in it. The two walls at the back are at 0.

use crate::cast::log;
use crate::draw::{Lamp, Mood};
use crate::shape::{Shape, ball, bar, block, lump, rounded, slab, turned};
use crate::space::{Place, V, chance};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

pub const SIZE: f32 = 8.;
const GRASS: f32 = -0.14;
const WALL: f32 = 3.1;
/// In the mouth of the furnace.
pub const FIRE: V = V(3.5, 0.95, 0.62);
pub const CHIMNEY: V = V(3.5, 0.42, 4.55);
/// Where those who wait sit, the next one first.
pub const SEATS: [V; 2] = [V(5.55, 0.78, 0.46), V(6.65, 0.78, 0.46)];

const WOOD: u32 = 0xB87E52;
const WOOD_DARK: u32 = 0x8A5A3C;
const WOOD_LIGHT: u32 = 0xD9A871;
const PLASTER: u32 = 0xF3E2C7;
const STONE: u32 = 0xA9A3A8;

pub struct House {
    pub shape: Shape,
    pub lamps: Vec<Lamp>,
}

fn grey(seed: u32) -> u32 {
    [0xA9A3A8, 0x9A949C, 0xB8B1B0, 0x8F8A94][(chance(seed) * 3.99) as usize]
}

pub fn parts() -> Vec<(&'static str, V, Option<Shape>)> {
    let o = V::default();
    let made = |f: &dyn Fn(&mut Shape)| {
        let mut s = Shape::default();
        f(&mut s);
        Some(s)
    };
    let glass = |mood| made(&|s| window(s, mood));
    let mut lamps = vec![];
    let lights = {
        let mut s = Shape::default();
        lights(&mut s, &mut lamps);
        s
    };
    let mut all = vec![
        ("ground", o, made(&ground)),
        ("walls", o, made(&|s| walls(s, Mood::Day))),
        ("window-day", o, glass(Mood::Day)),
        ("window-evening", o, glass(Mood::Evening)),
        ("furnace", V(FIRE.0, 0., 0.), made(&furnace)),
        ("bench", V(6.1, 0., 0.), made(&bench)),
        ("shelf", V(0.02, 3.55, 0.), Some(shelf().at(0.02, 3.55, 0.))),
        ("desk", V(1.95, 6.3, 0.), made(&desk)),
        ("bed", V(0.78, 1.25, 0.), made(&bed)),
        ("rug", V(5., 4.9, 0.), made(&rug)),
        ("lights", o, Some(lights)),
        ("garden", o, made(&garden)),
        ("at-fire", FIRE, None),
        ("at-chimney", CHIMNEY, None),
        ("at-pillow", PILLOW, None),
        ("at-seat-1", SEATS[0], None),
        ("at-seat-2", SEATS[1], None),
        ("at-lamp", V(2.1, 5.5, 1.3), None),
    ];
    all.extend(lamps.iter().map(|lamp| ("at-bulb", lamp.at, None)));
    all
}
pub fn build(mood: Mood) -> House {
    let mut shape = Shape::default();
    ground(&mut shape);
    walls(&mut shape, mood);
    furnace(&mut shape);
    bench(&mut shape);
    shape.add(shelf().at(0.02, 3.55, 0.));
    desk(&mut shape);
    bed(&mut shape);
    rug(&mut shape);
    let mut lamps = vec![Lamp {
        at: V(2.1, 5.5, 1.3),
        light: V(0.9, 0.62, 0.34),
    }];
    lights(&mut shape, &mut lamps);
    garden(&mut shape);
    House { shape, lamps }
}

fn ground(shape: &mut Shape) {
    // The island has round corners, and earth under the grass.
    let outline = |from: f32, to: f32, round: f32| {
        let mut points = Vec::new();
        for (x, y, start) in [(1., 1., 0.), (0., 1., 1.), (0., 0., 2.), (1., 0., 3.)] {
            let (low, high) = (from + round, to - round);
            let middle = (
                if x > 0. { high } else { low },
                if y > 0. { high } else { low },
            );
            for step in 0..=4 {
                let angle = (start + step as f32 / 4.) * FRAC_PI_2;
                let (sin, cos) = angle.sin_cos();
                points.push((middle.0 + cos * round, middle.1 + sin * round));
            }
        }
        points
    };
    let low = -0.75;
    shape.add(
        slab(&outline(low, 9.95, 1.2), 0.3)
            .color(0x8FBF62)
            .at(0., 0., GRASS - 0.3),
    );
    shape.add(
        slab(&outline(low + 0.06, 9.89, 1.15), 0.45)
            .color(0x9B6B4A)
            .at(0., 0., GRASS - 0.75),
    );
    shape.add(
        slab(&outline(low + 0.3, 9.65, 1.), 0.35)
            .color(0x7E543C)
            .at(0., 0., GRASS - 1.1),
    );
    // Planks.
    const PLANKS: usize = 13;
    let wide = (SIZE + 0.2) / PLANKS as f32;
    for row in 0..PLANKS {
        let mut from = -0.02;
        let mut piece = 0;
        while from < SIZE + 0.18 {
            let seed = (row * 31 + piece) as u32;
            let long = (2. + 2. * chance(seed)).min(SIZE + 0.2 - from);
            let long = if SIZE + 0.2 - from - long < 0.6 {
                SIZE + 0.2 - from
            } else {
                long
            };
            let color =
                [0xC99461, 0xD3A06C, 0xBF8A59, 0xCE9A68][(chance(seed + 9) * 3.99) as usize];
            let plank = block(V(long - 0.015, wide - 0.018, 0.14), 0.012).color(color);
            shape.add(plank.at(from + long / 2., (row as f32 + 0.5) * wide, -0.14));
            from += long;
            piece += 1;
        }
    }
}

fn walls(shape: &mut Shape, _: Mood) {
    let thick = 0.24;
    let long = SIZE + 0.2;
    // The one at the left, along X.
    let wall = block(V(long + thick, thick, WALL), 0.03).color(PLASTER);
    shape.add(wall.at((long - thick) / 2., -thick / 2., 0.));
    // The one at the right has a window.
    let (from, to, low, high) = (5.55, 7.05, 1.25, 2.45);
    for (a, b, z, tall) in [
        (0., from, 0., WALL),
        (to, long, 0., WALL),
        (from, to, 0., low),
        (from, to, high, WALL - high),
    ] {
        let part = block(V(thick, b - a, tall), 0.).color(PLASTER);
        shape.add(part.at(-thick / 2., (a + b) / 2., z));
    }
    for (y, z, wide, tall) in [
        (6.3, low - 0.06, 1.72, 0.1),
        (6.3, high - 0.03, 1.66, 0.1),
        (from, low, 0.1, high - low),
        (to, low, 0.1, high - low),
        (6.3, low, 0.055, high - low),
    ] {
        shape.add(
            block(V(thick + 0.12, wide, tall), 0.015)
                .color(WOOD)
                .at(-0.1, y, z),
        );
    }
    shape.add(
        block(V(0.06, 1.5, 0.05), 0.)
            .color(WOOD)
            .at(-0.1, 6.3, 1.85),
    );
    // Wood below and beams on top.
    for along in 0..14 {
        let at = (along as f32 + 0.5) * long / 14.;
        let color = if along % 2 == 0 { 0x6F9A8D } else { 0x78A497 };
        let panel = |x: f32, y: f32| block(V(x, y, 0.86), 0.02).color(color);
        shape.add(panel(long / 14. - 0.012, 0.05).at(at, 0.02, 0.));
        shape.add(panel(0.05, long / 14. - 0.012).at(0.02, at, 0.));
    }
    shape.add(
        block(V(long, 0.1, 0.08), 0.02)
            .color(WOOD_LIGHT)
            .at(long / 2., 0.04, 0.86),
    );
    shape.add(
        block(V(0.1, long, 0.08), 0.02)
            .color(WOOD_LIGHT)
            .at(0.04, long / 2., 0.86),
    );
    let top = block(V(long + 0.34, 0.36, 0.16), 0.03).color(WOOD_DARK);
    shape.add(top.at(long / 2. - 0.12, -0.12, WALL - 0.02));
    let top = block(V(0.36, long + 0.34, 0.16), 0.03).color(WOOD_DARK);
    shape.add(top.at(-0.12, long / 2. - 0.12, WALL - 0.02));
    for (x, y) in [(long - 0.02, -0.12), (-0.12, long - 0.02), (-0.12, -0.12)] {
        shape.add(
            block(V(0.32, 0.32, WALL + 0.05), 0.03)
                .color(WOOD_DARK)
                .at(x, y, 0.),
        );
    }
    // Pictures, and a clock.
    for (y, z, wide, tall, colors) in [
        (1.05, 1.55, 0.62, 0.78, [0x7FB6C9, 0xF0C46B]),
        (1.85, 1.75, 0.5, 0.5, [0xE79A83, 0xFBE9C9]),
    ] {
        shape.add(
            block(V(0.06, wide, tall), 0.015)
                .color(WOOD_DARK)
                .at(0.04, y, z),
        );
        let inner = block(V(0.02, wide - 0.12, tall - 0.12), 0.).color(colors[0]);
        shape.add(inner.at(0.07, y, z + 0.06));
        let hill = ball(V(0.012, wide * 0.3, tall * 0.18), 1).color(colors[1]);
        shape.add(hill.at(0.085, y, z + tall * 0.34));
    }
    let clock = turned(&[(0., 0.09), (0.26, 0.09), (0.33, 0.05), (0.33, 0.)], 20).color(WOOD);
    let face = turned(&[(0., 0.1), (0.25, 0.1), (0.25, 0.05)], 20).color(0xFFF7E6);
    let on_wall = Place::at(V(6.1, 0.01, 2.2)).pitch(-FRAC_PI_2);
    shape.add(clock.put(&on_wall));
    shape.add(face.put(&on_wall));
    for (angle, long) in [(0.6, 0.2), (2.4, 0.14)] {
        let hand = block(V(long, 0.03, 0.01), 0.)
            .color(0x4A3A3A)
            .at(long / 2., 0., 0.105);
        shape.add(hand.put(&on_wall.yaw(angle)));
    }
}

fn furnace(shape: &mut Shape) {
    let (wide, deep) = (1.9, 1.15);
    let middle = FIRE.0;
    // Two sides, the back and what lies on top leave the mouth open.
    let stone = |shape: &mut Shape, size: V, at: V, seed: u32| {
        shape.add(block(size, 0.05).color(grey(seed)).at(at.0, at.1, at.2));
    };
    for row in 0..5 {
        let z = row as f32 * 0.25 + 0.12;
        for side in [-1., 1.] {
            let shift = if row % 2 == 0 { 0. } else { 0.14 };
            let split = deep * 0.5 + shift;
            let x = middle + side * (wide / 2. - 0.21);
            let seed = row * 7 + side as i32 as u32 % 97;
            stone(
                shape,
                V(0.42, split - 0.015, 0.24),
                V(x, split / 2., z),
                seed,
            );
            let rest = deep - split;
            stone(
                shape,
                V(0.42, rest - 0.015, 0.24),
                V(x, split + rest / 2., z),
                seed + 3,
            );
        }
    }
    shape.add(
        block(V(wide - 0.1, 0.2, 1.4), 0.02)
            .color(0x4B4048)
            .at(middle, 0.1, 0.12),
    );
    shape.add(
        block(V(wide + 0.24, deep + 0.22, 0.14), 0.04)
            .color(0x8F8A94)
            .at(middle, deep / 2., 0.),
    );
    // The arch.
    for index in 0..7 {
        let angle = PI * (index as f32 + 0.5) / 7.;
        let place = Place::at(V(middle, deep - 0.06, 0.86)).roll(FRAC_PI_2 - angle);
        let wedge = block(V(0.27, 0.3, 0.26), 0.035).color([0xC9B7A6, 0xBBA898][index % 2]);
        shape.add(wedge.at(0., 0., 0.5).put(&place));
    }
    for (x, z, w, h) in [(-0.72, 1.37, 0.46, 0.28), (0.72, 1.37, 0.46, 0.28)] {
        stone(
            shape,
            V(w, deep, h),
            V(middle + x, deep / 2., z),
            (x * 10. + 30.) as u32,
        );
    }
    shape.add(block(V(1.1, deep - 0.2, 0.3), 0.02).color(0x6B616A).at(
        middle,
        deep / 2. - 0.1,
        1.38,
    ));
    let shelf = block(V(wide + 0.34, deep + 0.3, 0.14), 0.035).color(WOOD_DARK);
    shape.add(shelf.at(middle, deep / 2. + 0.05, 1.66));
    for row in 0..11 {
        let part = row as f32 / 10.;
        let size = 1.25 - 0.5 * part.min(0.6) / 0.6;
        let at = V(middle, 0.42, 1.8 + row as f32 * 0.25);
        let color = grey(row * 5 + 2);
        shape.add(
            block(V(size, size * 0.64, 0.245), 0.04)
                .color(color)
                .at(at.0, at.1, at.2),
        );
    }
    shape.add(
        block(V(0.95, 0.72, 0.13), 0.03)
            .color(0x7C7480)
            .at(middle, 0.42, 4.5),
    );
    // What stands on the shelf: a kettle, and a plant in a pot.
    let kettle = [
        (0., 0.34),
        (0.05, 0.33),
        (0.06, 0.29),
        (0.15, 0.26),
        (0.2, 0.14),
        (0.17, 0.),
        (0., 0.),
    ];
    shape.add(
        turned(&kettle, 12)
            .color(0xD88A4A)
            .at(middle + 0.68, 0.85, 1.8),
    );
    let spout = bar(&[(V(0.15, 0., 0.1), 0.04), (V(0.3, 0., 0.24), 0.025)], 6).color(0xD88A4A);
    shape.add(spout.at(middle + 0.68, 0.85, 1.8));
    shape.add(pot(0.15, 0xE8DCC8, 5).at(middle - 0.75, 0.88, 1.8));
    // Embers, and the logs on them.
    for index in 0..9 {
        let (x, y) = (chance(index + 400) - 0.5, chance(index + 500) - 0.5);
        let ember = lump(V::all(0.1), 1, index)
            .color(0xFF7A2E)
            .glow(0.9 + chance(index + 60));
        shape.add(ember.at(middle + x * 0.75, 0.62 + y * 0.45, 0.18));
    }
    for (angle, y) in [(0.3, 0.6), (-0.35, 0.72)] {
        shape.add(log(0.75, 0.085).put(&Place::at(V(middle, y, 0.3)).yaw(angle)));
    }
    // The pile to take from.
    for (row, count) in [(0, 4), (1, 3), (2, 2)] {
        for index in 0..count {
            let along = (index as f32 - (count - 1) as f32 / 2.) * 0.215;
            let place = Place::at(V(1.98 + along, 0.5, 0.11 + row as f32 * 0.185));
            shape.add(log(0.7, 0.105).put(&place.yaw(FRAC_PI_2)));
        }
    }
}

fn bench(shape: &mut Shape) {
    let (from, to) = (5.05, 7.2);
    let (middle, long) = ((from + to) / 2., to - from);
    for row in 0..2 {
        let seat = block(V(long, 0.29, 0.09), 0.025).color([WOOD, 0xC08658][row]);
        shape.add(seat.at(middle, 0.52 + row as f32 * 0.31, 0.37));
    }
    for x in [from + 0.2, to - 0.2] {
        shape.add(
            block(V(0.14, 0.52, 0.37), 0.02)
                .color(WOOD_DARK)
                .at(x, 0.67, 0.),
        );
        shape.add(
            block(V(0.12, 0.1, 0.62), 0.02)
                .color(WOOD_DARK)
                .at(x, 0.36, 0.4),
        );
    }
    shape.add(
        block(V(long, 0.08, 0.24), 0.025)
            .color(0xC08658)
            .at(middle, 0.33, 0.78),
    );
    for (seat, color) in SEATS.iter().zip([0xE9B44C, 0x7FA68F]) {
        let cushion = rounded(V(0.86, 0.56, 0.11), 0.05, 2).color(color);
        shape.add(cushion.at(seat.0, 0.68, 0.49));
    }
}

fn shelf() -> Shape {
    let mut shape = Shape::default();
    let (deep, wide, high) = (0.5, 2.3, 2.5);
    for y in [-wide / 2., 0., wide / 2.] {
        shape.add(
            block(V(deep, 0.09, high), 0.02)
                .color(WOOD_DARK)
                .at(deep / 2., y, 0.),
        );
    }
    shape.add(
        block(V(0.04, wide, high), 0.)
            .color(0x6E4630)
            .at(0.04, 0., 0.),
    );
    const BOOKS: [u32; 9] = [
        0xC8553D, 0x3F7D8C, 0xE9B44C, 0x6B8F5E, 0x8C5A86, 0xF1E3CB, 0x4F6BA8, 0xD98E6B, 0x9BBFB3,
    ];
    for row in 0..5 {
        let z = row as f32 * 0.6 + 0.04;
        let board = block(V(deep + 0.02, wide + 0.09, 0.07), 0.02).color(WOOD);
        shape.add(board.at(deep / 2., 0., z.min(high - 0.06)));
        if row == 4 {
            break;
        }
        for (half, start) in [(0, -wide / 2. + 0.07), (1, 0.07)] {
            let end = start + wide / 2. - 0.14;
            let mut at = start;
            let mut index = 0;
            while at < end - 0.06 {
                let seed = row * 100 + half * 40 + index;
                let thick = 0.06 + 0.06 * chance(seed);
                let tall = 0.32 + 0.14 * chance(seed + 7);
                index += 1;
                // Some room is left for other things.
                if (row, half) == (1, 1) && index > 4 || (row, half) == (3, 0) && index > 6 {
                    break;
                }
                let color = BOOKS[(chance(seed + 3) * 8.99) as usize];
                let book = block(V(0.34, thick - 0.008, tall), 0.01).color(color);
                let mut place = Place::at(V(0.3, at + thick / 2., z + 0.07));
                if chance(seed + 11) > 0.9 {
                    place = place.pitch(0.16);
                    at += 0.05;
                }
                shape.add(book.put(&place));
                let band = block(V(0.345, thick - 0.006, 0.035), 0.).color(0xFBE7B8);
                shape.add(band.at(0., 0., tall * 0.7).put(&place));
                at += thick;
            }
        }
    }
    shape.add(pot(0.13, 0xD9795B, 3).at(0.3, 0.85, 0.71));
    let globe = ball(V::all(0.16), 1).flat().color(0x6FA8B8).uneven(0.5, 8);
    shape.add(globe.at(0.3, -0.28, 2.1));
    shape.add(
        turned(&[(0.1, 0.), (0.03, 0.06), (0.02, 0.1)], 8)
            .color(WOOD_LIGHT)
            .at(0.3, -0.28, 1.91),
    );
    shape.add(pot(0.15, 0xF0E4D0, 9).at(0.28, 0.75, 2.5));
    shape
}

/// A plant in a pot as wide as this.
fn pot(size: f32, color: u32, seed: u32) -> Shape {
    let outline = [
        (0., 0.),
        (0.7, 0.),
        (0.95, 1.1),
        (1.08, 1.12),
        (1.08, 1.4),
        (0.9, 1.4),
        (0., 1.3),
    ];
    let outline = outline.map(|(out, up)| (out * size, up * size));
    let mut shape = turned(&outline, 10).flat().color(color);
    for leaf in 0..9 {
        let angle = leaf as f32 * 2.4;
        let out = 0.5 + 0.5 * chance(seed * 20 + leaf);
        let place = Place::at(V(0., 0., size * 1.3))
            .yaw(angle)
            .roll(0.25 + out * 0.75);
        let green = [0x5E9B5A, 0x78B36A, 0x4C8552][leaf as usize % 3];
        let blade = ball(V(size * 0.3, size * 0.1, size * 0.95), 1)
            .flat()
            .color(green);
        shape.add(blade.at(0., 0., size * 0.85).put(&place));
    }
    shape
}

fn desk(shape: &mut Shape) {
    let (x, y) = (1.95, 6.3);
    shape.add(block(V(0.95, 2.1, 0.09), 0.03).color(WOOD).at(x, y, 0.56));
    for side in [-1., 1.] {
        for front in [-1., 1.] {
            let leg = block(V(0.1, 0.1, 0.56), 0.015).color(WOOD_DARK);
            shape.add(leg.at(x + front * 0.37, y + side * 0.93, 0.));
        }
    }
    shape.add(
        block(V(0.06, 1.86, 0.2), 0.)
            .color(WOOD_DARK)
            .at(x + 0.4, y, 0.36),
    );
    // A typewriter.
    let low = 0.65;
    shape.add(
        block(V(0.44, 0.6, 0.11), 0.035)
            .color(0x4C8C8A)
            .at(x - 0.05, y, low),
    );
    shape.add(
        block(V(0.22, 0.54, 0.14), 0.05)
            .color(0x5BA09D)
            .at(x + 0.05, y, low + 0.1),
    );
    let roll = bar(&[(V(0., -0.36, 0.), 0.05), (V(0., 0.36, 0.), 0.05)], 8).color(0x3B3540);
    shape.add(roll.at(x + 0.07, y, low + 0.27));
    let sheet = block(V(0.012, 0.36, 0.4), 0.).color(0xFFFBF0);
    shape.add(sheet.put(&Place::at(V(x + 0.09, y, low + 0.27)).roll(0.22)));
    for key in 0..12 {
        let (row, column) = (key / 6, key % 6);
        let at = V(
            x - 0.15 - row as f32 * 0.07,
            y - 0.2 + column as f32 * 0.08,
            low + 0.11,
        );
        shape.add(
            block(V(0.045, 0.05, 0.03), 0.01)
                .color(0xFFF3DC)
                .at(at.0, at.1, at.2),
        );
    }
    // A lamp.
    let foot = turned(&[(0., 0.05), (0.13, 0.04), (0.14, 0.), (0., 0.)], 12).color(0xC98B3C);
    shape.add(foot.at(2.1, 5.5, low));
    let pole = bar(&[(V(0., 0., 0.), 0.02), (V(0., 0., 0.5), 0.02)], 6).color(0xC98B3C);
    shape.add(pole.at(2.1, 5.5, low));
    let shade = turned(&[(0.1, 0.3), (0.13, 0.3), (0.27, 0.), (0.24, 0.)], 14).color(0xFFD98A);
    shape.add(shade.glow(1.05).at(2.1, 5.5, low + 0.42));
    // Paper, a mug.
    for sheet in 0..4 {
        let place =
            Place::at(V(2.05, 6.98, low + sheet as f32 * 0.012)).yaw(0.2 * sheet as f32 - 0.2);
        shape.add(block(V(0.36, 0.28, 0.012), 0.).color(0xFFF8E8).put(&place));
    }
    let mug = [
        (0., 0.),
        (0.075, 0.),
        (0.08, 0.15),
        (0.065, 0.15),
        (0.06, 0.11),
        (0., 0.11),
    ];
    shape.add(turned(&mug, 10).color(0xE8896B).at(2.22, 5.85, low));
    // A stool.
    shape.add(
        turned(
            &[
                (0., 0.42),
                (0.25, 0.42),
                (0.27, 0.37),
                (0.25, 0.32),
                (0., 0.32),
            ],
            14,
        )
        .color(0xE9B44C)
        .at(1.02, y, 0.),
    );
    for leg in 0..3 {
        let (sin, cos) = (leg as f32 / 3. * TAU).sin_cos();
        let leg = bar(
            &[
                (V(cos * 0.14, sin * 0.14, 0.34), 0.03),
                (V(cos * 0.2, sin * 0.2, 0.), 0.028),
            ],
            6,
        );
        shape.add(leg.color(WOOD_DARK).at(1.02, y, 0.));
    }
}

/// The pillow of the bed.
pub const PILLOW: V = V(0.78, 0.72, 0.52);

fn bed(shape: &mut Shape) {
    let (x, y) = (0.78, 1.25);
    shape.add(block(V(1.2, 2.1, 0.24), 0.04).color(WOOD).at(x, y, 0.1));
    shape.add(
        block(V(1.26, 0.12, 0.95), 0.05)
            .color(WOOD_DARK)
            .at(x, 0.2, 0.),
    );
    shape.add(
        block(V(1.26, 0.12, 0.52), 0.05)
            .color(WOOD_DARK)
            .at(x, 2.3, 0.),
    );
    shape.add(
        rounded(V(1.1, 1.95, 0.22), 0.08, 2)
            .color(0xFFF3E2)
            .at(x, y, 0.4),
    );
    shape.add(
        rounded(V(0.82, 0.5, 0.2), 0.09, 3)
            .color(0xFFFFFF)
            .at(x, 0.58, 0.54),
    );
}

/// The blanket lies over who sleeps there, and moves with their breath.
pub fn blanket(breath: f32) -> Shape {
    let mut shape = Shape::default();
    let wool = rounded(V(1.2, 1.28, 0.34 + breath), 0.13, 3).color(0x6C8FC7);
    shape.add(wool.at(0.78, 1.66, 0.47 + breath / 2.));
    let fold = rounded(V(1.22, 0.24, 0.36 + breath), 0.11, 3).color(0xF2E8D5);
    shape.add(fold.at(0.78, 1.08, 0.475 + breath / 2.));
    for y in [1.45, 1.75, 2.05] {
        let stripe = rounded(V(1.205, 0.07, 0.345 + breath), 0.13, 3).color(0xF0C46B);
        shape.add(stripe.at(0.78, y, 0.472 + breath / 2.));
    }
    shape
}

fn rug(shape: &mut Shape) {
    let rings = [
        (1.75, 0xB6504A),
        (1.55, 0xF0D9B0),
        (1.42, 0xC8655A),
        (0.95, 0xF0D9B0),
        (0.82, 0x4F8A86),
        (0.35, 0xF0C46B),
    ];
    for (index, (radius, color)) in rings.into_iter().enumerate() {
        let high = 0.022 + index as f32 * 0.004;
        let ring = turned(&[(0., high), (radius, high), (radius + 0.01, 0.)], 36).color(color);
        shape.add(ring.at(5., 4.9, 0.));
    }
}

fn lights(shape: &mut Shape, lamps: &mut Vec<Lamp>) {
    // A string of them hangs along both walls.
    let colors = [0xFFD27A, 0xFFB38A, 0xFFE6A8, 0xF7A08C];
    for wall in 0..2 {
        let on = |along: f32, out: f32, z: f32| match wall {
            0 => V(along, out, z),
            _ => V(out, along, z),
        };
        let spans = [(0.15, 2.7), (4.25, 6.1), (6.1, 8.05)];
        let spans = if wall == 0 {
            &spans[1..]
        } else {
            &[(0.15, 2.8), (2.8, 5.45), (5.45, 8.05)][..]
        };
        for &(from, to) in spans {
            let at = |part: f32| {
                let sag = 4. * part * (1. - part) * 0.34;
                on(from + (to - from) * part, 0.09, 2.95 - sag)
            };
            let wire: Vec<_> = (0..=10).map(|i| (at(i as f32 / 10.), 0.011)).collect();
            shape.add(bar(&wire, 4).color(0x5A4038));
            for bulb in 0..5 {
                let place = at((bulb as f32 + 0.5) / 5.);
                let color = colors[(bulb + wall) % 4];
                let light = ball(V(0.055, 0.055, 0.075), 1).color(color).glow(1.25);
                shape.add(light.at(place.0, place.1, place.2 - 0.08));
                lamps.push(Lamp {
                    at: place + on(0., 0.14, -0.1),
                    light: V(0.066, 0.042, 0.021),
                });
            }
        }
    }
}

fn garden(shape: &mut Shape) {
    let tree = |shape: &mut Shape, x: f32, y: f32, size: f32, seed: u32| {
        let trunk = [
            (V(0., 0., -0.1), 0.2),
            (V(0.03, 0., 0.5), 0.13),
            (V(-0.03, 0.04, 1.3), 0.1),
        ];
        let mut tree = bar(&trunk, 7).flat().color(0x8A5F44);
        let greens = [0x6FAE5A, 0x86C268, 0x5E9C55];
        let crown = [
            (0., 0., 1.75, 0.78),
            (0.45, 0.2, 1.45, 0.52),
            (-0.4, -0.25, 1.5, 0.55),
            (0.05, -0.1, 2.3, 0.52),
        ];
        for (index, (x, y, z, r)) in crown.into_iter().enumerate() {
            let crown = lump(V(r, r, r * 0.88), 2, seed + index as u32);
            tree.add(
                crown
                    .color(greens[index % 3])
                    .uneven(0.12, seed)
                    .at(x, y, z),
            );
        }
        shape.add(tree.put(&Place::at(V(x, y, GRASS)).scale(size)));
    };
    tree(shape, 9.05, 0.35, 1., 3);
    tree(shape, 0.35, 9.1, 0.85, 40);
    for (x, y, size, seed) in [
        (8.85, 2.1, 0.4, 5),
        (9.2, 2.6, 0.28, 6),
        (1.9, 8.95, 0.34, 7),
        (9.3, 7.7, 0.36, 9),
    ] {
        let bush = lump(V(size, size, size * 0.8), 2, seed)
            .color(0x74B060)
            .uneven(0.14, seed);
        shape.add(bush.at(x, y, GRASS + size * 0.5));
    }
    // Stones lead to the house.
    for index in 0..4 {
        let (x, y) = (
            8.55 + index as f32 * 0.42,
            5.3 + (index as f32 * 1.9).sin() * 0.16,
        );
        let stone = [(0., 0.07), (0.2, 0.07), (0.25, 0.)];
        let stone = turned(&stone, 7).flat().color(grey(index + 70));
        shape.add(stone.put(&Place::at(V(x, y, GRASS)).yaw(index as f32)));
    }
    const PETALS: [u32; 4] = [0xFFFFFF, 0xF7A8B8, 0xFFD166, 0xB79CED];
    for index in 0..34 {
        let along = chance(index + 1000) * 9. + 0.3;
        let out = 8.45 + chance(index + 2000) * 1.15;
        let (x, y) = if index % 2 == 0 {
            (along, out)
        } else {
            (out, along)
        };
        if index % 2 == 1 && (4.8..5.9).contains(&y) {
            continue;
        }
        if index % 3 == 0 {
            for blade in 0..5 {
                let place = Place::at(V(x, y, GRASS)).yaw(blade as f32 * 1.3).roll(0.35);
                let blade = bar(&[(V(0., 0., 0.), 0.022), (V(0., 0., 0.2), 0.004)], 3).flat();
                shape.add(blade.color(0x6BA84F).put(&place));
            }
            continue;
        }
        let high = 0.14 + 0.12 * chance(index + 50);
        let stem = bar(&[(V(0., 0., 0.), 0.014), (V(0., 0., high), 0.012)], 4).color(0x5E9B4A);
        shape.add(stem.at(x, y, GRASS));
        let color = PETALS[index as usize % 4];
        for petal in 0..5 {
            let (sin, cos) = (petal as f32 / 5. * TAU).sin_cos();
            let petal = ball(V(0.042, 0.042, 0.018), 1).color(color);
            shape.add(petal.at(x + cos * 0.05, y + sin * 0.05, GRASS + high));
        }
        let middle = if color == 0xFFD166 {
            0xC9783A
        } else {
            0xFFC94A
        };
        shape.add(
            ball(V::all(0.03), 1)
                .color(middle)
                .at(x, y, GRASS + high + 0.012),
        );
    }
    for (x, y, size) in [(8.6, 8.75, 1.), (8.75, 8.5, 0.65), (1.1, 8.65, 0.8)] {
        let stem = turned(&[(0.07, 0.), (0.05, 0.1), (0.055, 0.16)], 8).color(0xFFF1DC);
        let cap = turned(
            &[
                (0.02, 0.13),
                (0.17, 0.14),
                (0.15, 0.22),
                (0.08, 0.29),
                (0., 0.31),
            ],
            10,
        );
        let place = Place::at(V(x, y, GRASS)).scale(size);
        shape.add(stem.put(&place));
        shape.add(cap.color(0xD9534A).put(&place));
        for spot in 0..4 {
            let (sin, cos) = (spot as f32 * 1.7).sin_cos();
            let spot = ball(V(0.028, 0.028, 0.014), 1).color(0xFFF7EC);
            shape.add(spot.at(cos * 0.105, sin * 0.105, 0.255).put(&place));
        }
    }
    // A barrel and a letter box at the door.
    let barrel = [
        (0., 0.62),
        (0.22, 0.62),
        (0.24, 0.58),
        (0.29, 0.32),
        (0.24, 0.04),
        (0.22, 0.),
    ];
    shape.add(turned(&barrel, 12).flat().color(WOOD).at(8.5, 1.15, GRASS));
    for z in [0.14, 0.46] {
        let ring = turned(&[(0.27, z), (0.285, z + 0.03), (0.27, z + 0.06)], 12).color(STONE);
        shape.add(ring.at(8.5, 1.15, GRASS));
    }
}

fn window(shape: &mut Shape, mood: Mood) {
    let (from, to, low, high) = (5.55, 7.05, 1.25, 2.45);
    let (sky, bright) = match mood {
        Mood::Day => (0xBFE0F2, 0.95),
        Mood::Evening => (0x5B5FA8, 0.8),
    };
    let glass = block(V(0.02, to - from, high - low), 0.).color(sky);
    shape.add(glass.glow(bright).at(-0.17, 6.3, low));
    if mood == Mood::Evening {
        for (y, z, size) in [
            (5.85, 2.2, 0.03),
            (6.75, 2.05, 0.022),
            (6.1, 1.6, 0.02),
            (6.55, 1.5, 0.025),
        ] {
            let star = ball(V(0.01, size, size), 1).color(0xFFF3C4).glow(1.3);
            shape.add(star.at(-0.15, y, z));
        }
    }
}
