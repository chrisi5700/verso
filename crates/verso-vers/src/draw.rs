//! Turns shapes into pictures. What never moves is lit carefully once, with
//! soft shadows. What moves is drawn over it in every frame.

use crate::rays::Rays;
use crate::shape::{Face, Shape};
use crate::space::{UP, V, chance, ease};
use rayon::prelude::*;
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::f32::consts::TAU;
use std::sync::LazyLock;

/// Samples along each side of a pixel, for what moves.
const FINER: usize = 3;

/// How the light of the sun and the sky is spread.
const SKY_RAYS: usize = 14;
const SUN_RAYS: usize = 3;
const FIRE_RAYS: usize = 2;

/// Where the sun is, one step away.
const SUN: V = V(0.622_4, 0.301_2, 0.722_4);
const FIRE_LIGHT: V = V(1., 0.42, 0.12);

/// The light outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Day,
    Evening,
}

/// How bright everything is that gives light.
#[derive(Clone, Copy)]
struct Air {
    sun: V,
    sky: V,
    horizon: V,
    /// What people have lit.
    lamps: f32,
    fire: f32,
    /// What shines on everybody so that they are seen well.
    soft: f32,
}

impl Mood {
    fn air(self) -> Air {
        match self {
            Self::Day => Air {
                sun: V(1.62, 1.26, 0.88),
                sky: V(0.52, 0.62, 0.86),
                horizon: V(0.74, 0.62, 0.6),
                lamps: 1.,
                fire: 1.,
                soft: 0.,
            },
            Self::Evening => Air {
                sun: V(0.5, 0.3, 0.3),
                sky: V(0.2, 0.25, 0.52),
                horizon: V(0.42, 0.27, 0.4),
                lamps: 2.6,
                fire: 1.6,
                soft: 0.3,
            },
        }
    }
}

/// From where everything is seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eye {
    /// The point in the middle of the picture.
    pub center: V,
    /// Pixels for each unit.
    pub scale: f32,
    pub size: [usize; 2],
}

impl Eye {
    /// Where right, up and towards the viewer are.
    pub fn axes() -> [V; 3] {
        // Asked for with every corner.
        static AXES: LazyLock<[V; 3]> = LazyLock::new(|| {
            let towards = V(1., 1., 0.86).unit();
            let right = UP.cross(towards).unit();
            [right, towards.cross(right), towards]
        });
        *AXES
    }

    /// Where a point is in the picture, and how near it is.
    fn see(&self, p: V) -> V {
        let [right, up, towards] = Self::axes();
        let from = p - self.center;
        let [width, height] = self.size.map(|length| length as f32 / 2.);
        V(
            width + from.dot(right) * self.scale,
            height - from.dot(up) * self.scale,
            from.dot(towards),
        )
    }
}

/// A light that shines a few steps far.
pub struct Lamp {
    pub at: V,
    pub light: V,
}

/// Something that moves.
#[derive(Default)]
pub struct Actor {
    pub shape: Shape,
    /// Balls that are about as large, for its shadow.
    pub balls: Vec<(V, f32)>,
}

#[derive(Clone, Copy, Default)]
struct Spot {
    at: V,
    normal: V,
    color: V,
    glow: f32,
    near: f32,
    hit: bool,
}

#[derive(Clone, Copy, Default)]
struct Light {
    sky: V,
    /// Whether that was worked out here, and not only nearby.
    known: f32,
    sun: f32,
    fire: f32,
}

#[derive(Clone, Copy, Default)]
struct Pixel {
    at: V,
    normal: V,
    sky: V,
    sun: V,
    fire: V,
    cover: f32,
}

/// What stays, as it looks from one place.
pub struct Stage {
    eye: Eye,
    rays: Rays,
    fire: V,
    lamps: Vec<Lamp>,
    air: Air,
    pixels: Vec<Pixel>,
    fine: usize,
    nears: Vec<f32>,
    /// The picture without what changes.
    still: Vec<[u8; 4]>,
}

fn sky(air: &Air, to: V) -> V {
    match to.2 > 0. {
        true => air.horizon.towards(air.sky, to.2.sqrt()),
        false => air.horizon * 0.55,
    }
}

/// A direction on the side where `normal` points, more often straight away.
fn scatter(normal: V, u: f32, v: f32) -> V {
    let [x, y] = normal.sides();
    let (sin, cos) = (u * TAU).sin_cos();
    let out = v.sqrt();
    (x * (cos * out) + y * (sin * out) + normal * (1. - v).max(0.).sqrt()).unit()
}

fn fire_at(fire: V, from: V, normal: V) -> f32 {
    let to = fire - from;
    let square = to.dot(to);
    let facing = (normal.dot(to.unit()) * 0.85 + 0.15).max(0.);
    5.2 * facing / (0.9 + square) * ease(6.5, 2., square.sqrt())
}

/// How amounts of light from 0 to 4 are shown.
static SHOWN: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let one = |step: usize| {
        let part = step as f32 / STEPS * 0.92;
        // Bright things keep their colour.
        let part = match part < 0.62 {
            true => part,
            false => 0.62 + 0.38 * (1. - (-(part - 0.62) / 0.38).exp()),
        };
        let part = match part <= 0.0031308 {
            true => part * 12.92,
            false => 1.055 * part.powf(1. / 2.4) - 0.055,
        };
        (part * 255. + 0.5) as u8
    };
    (0..4 * STEPS as usize).map(one).collect()
});
const STEPS: f32 = 4096.;

fn show(light: V) -> [u8; 3] {
    let shown = &*SHOWN;
    let most = shown.len() - 1;
    [light.0, light.1, light.2].map(|part| shown[((part * STEPS) as usize).min(most)])
}

impl Stage {
    /// Takes a moment. If it has to be quick, edges are rough.
    pub fn new(
        shape: &Shape,
        lamps: Vec<Lamp>,
        fire: V,
        eye: Eye,
        mood: Mood,
        quick: bool,
    ) -> Self {
        // Samples along each side of a pixel.
        let steps = if quick { 1 } else { 2 };
        let air = mood.air();
        let rays = Rays::new(&shape.faces);
        let [width, height] = eye.size.map(|length| length * steps);
        let [right, up, towards] = Eye::axes();
        let fine = eye.scale * steps as f32;
        let corner = eye.center - right * (width as f32 / 2. / fine)
            + up * (height as f32 / 2. / fine)
            + towards * 60.;
        let spots = (0..width * height).into_par_iter().map(|index| {
            let (x, y) = ((index % width) as f32 + 0.5, (index / width) as f32 + 0.5);
            let from = corner + right * (x / fine) - up * (y / fine);
            let Some(hit) = rays.first(from, -towards) else {
                return Spot {
                    near: f32::MIN,
                    ..Spot::default()
                };
            };
            let face = &shape.faces[hit.face];
            let [a, b, c] = face.normals;
            let normal = a * (1. - hit.across - hit.along) + b * hit.across + c * hit.along;
            Spot {
                at: from - towards * hit.far,
                normal: normal.unit(),
                color: face.color,
                glow: face.glow,
                near: 60. - hit.far,
                hit: true,
            }
        });
        let spots: Vec<Spot> = spots.collect();
        let all = Lights {
            shape,
            rays: &rays,
            lamps: &lamps,
            fire,
            air,
        };
        let lights = spots.par_iter().enumerate().map(|(index, spot)| {
            if !spot.hit || spot.glow > 0. {
                return Light::default();
            }
            let mut light = all.direct(spot, index as u32);
            // That of the sky changes slowly, so every fourth will do.
            let (x, y) = (index % width, index / width);
            if (x + y / 2 % 2) % 2 == 0 && y % 2 == 0 {
                light.sky = all.skylight(spot, index as u32);
                light.known = 1.;
            }
            light
        });
        let mut lights: Vec<Light> = lights.collect();
        // Small things may have none near them.
        let missing = (0..spots.len()).into_par_iter().filter(|&index| {
            let spot = &spots[index];
            let lacks = spot.hit && spot.glow <= 0. && lights[index].known == 0.;
            lacks
                && !around(index, width, spots.len(), 1)
                    .any(|(at, _)| lights[at].known > 0. && is_same_side(spot, &spots[at]))
        });
        let missing: Vec<_> = missing.collect();
        let found: Vec<_> = missing
            .par_iter()
            .map(|&index| all.skylight(&spots[index], index as u32))
            .collect();
        for (index, sky) in missing.into_iter().zip(found) {
            (lights[index].sky, lights[index].known) = (sky, 1.);
        }
        for step in [1, 2, 4] {
            lights = calm(&lights, &spots, width, step);
        }
        let mut stage = Self {
            eye,
            rays,
            fire,
            lamps,
            air,
            nears: spots.iter().map(|spot| spot.near).collect(),
            pixels: gather(&lights, &spots, eye.size, steps, &air),
            fine: steps,
            still: Vec::new(),
        };
        stage.add_halos();
        stage.still = stage
            .pixels
            .par_iter()
            .map(|p| plain(p, 1., 1., 1.))
            .collect();
        stage
    }

    /// The air around lamps shines a little.
    fn add_halos(&mut self) {
        let lamps: Vec<_> = self
            .lamps
            .iter()
            .map(|lamp| (self.eye.see(lamp.at), lamp.light))
            .collect();
        let wide = 0.34 * self.eye.scale;
        let [width, _] = self.eye.size;
        let much = self.air.lamps - 0.6;
        self.pixels
            .par_iter_mut()
            .enumerate()
            .for_each(|(index, pixel)| {
                let (x, y) = ((index % width) as f32, (index / width) as f32);
                for (at, light) in &lamps {
                    let far = ((x - at.0).powi(2) + (y - at.1).powi(2)).sqrt() / wide;
                    if far < 1. {
                        let light = light.towards(V::all(light.0), 0.15) * (0.9 / (light.0 + 0.35));
                        pixel.sky += light * ((1. - far).powi(3) * much * 0.55);
                    }
                }
            });
    }

    pub fn eye(&self) -> &Eye {
        &self.eye
    }

    /// The picture with what moves. Each pixel is red, green, blue and how
    /// much it covers, multiplied already. `flame` is how bright the fire is.
    pub fn draw(&self, actors: &[Actor], flame: f32) -> Vec<[u8; 4]> {
        // More of them would mostly wait for each other, and builds need them.
        static FEW: LazyLock<Option<ThreadPool>> =
            LazyLock::new(|| ThreadPoolBuilder::new().num_threads(3).build().ok());
        match &*FEW {
            Some(few) => few.install(|| self.draw_now(actors, flame)),
            None => self.draw_now(actors, flame),
        }
    }

    fn draw_now(&self, actors: &[Actor], flame: f32) -> Vec<[u8; 4]> {
        let [width, height] = self.eye.size;
        let shadows: Vec<_> = actors.iter().map(|actor| self.shadow(actor)).collect();
        let mut picture = self.still.clone();
        picture
            .par_chunks_mut(width.max(1))
            .enumerate()
            .for_each(|(y, line)| {
                let here: Vec<_> = shadows
                    .iter()
                    .zip(actors)
                    .filter(|([_, top, _, end], _)| (*top..*end).contains(&y))
                    .collect();
                for (x, shown) in line.iter_mut().enumerate() {
                    let pixel = &self.pixels[y * width + x];
                    if pixel.cover == 0. {
                        continue;
                    }
                    let (mut sun, mut sky) = (1., 1.);
                    for ([left, _, right, _], actor) in &here {
                        if !(*left..*right).contains(&x) {
                            continue;
                        }
                        for ball in &actor.balls {
                            let (from_sun, from_sky) = shade(pixel, *ball);
                            sun *= from_sun;
                            sky *= from_sky;
                        }
                    }
                    if sun * sky < 0.995 || pixel.fire.0 > 0.02 {
                        *shown = plain(pixel, sun, sky, flame);
                    }
                }
            });
        let mut order: Vec<_> = actors
            .iter()
            .filter(|a| !a.shape.faces.is_empty())
            .collect();
        let near = |actor: &Actor| {
            let at = actor
                .balls
                .first()
                .map_or_else(|| actor.shape.faces[0].corners[0], |ball| ball.0);
            self.eye.see(at).2
        };
        order.sort_by(|a, b| near(a).total_cmp(&near(b)));
        let tiles: Vec<_> = order
            .par_iter()
            .filter_map(|actor| self.tile(actor, flame))
            .collect();
        for (left, top, wide, tile) in tiles {
            for (index, [red, green, blue, cover]) in tile.into_iter().enumerate() {
                let (x, y) = (left + index % wide, top + index / wide);
                if cover == 0 || x >= width || y >= height {
                    continue;
                }
                let under = &mut picture[y * width + x];
                let left = 255 - u32::from(cover);
                let new = [red, green, blue, cover];
                *under = std::array::from_fn(|i| {
                    new[i] + ((u32::from(under[i]) * left + 127) / 255) as u8
                });
            }
        }
        picture
    }

    /// The part of the picture that its shadow can reach: left, top, right and
    /// bottom.
    fn shadow(&self, actor: &Actor) -> [usize; 4] {
        let mut area = [f32::MAX, f32::MAX, 0., 0.];
        let sun = SUN;
        for (at, radius) in &actor.balls {
            let ground = *at - sun * ((at.2 + 0.2) / sun.2);
            for at in [*at, ground] {
                let seen = self.eye.see(at);
                let wide = radius * REACH * self.eye.scale;
                area = [
                    area[0].min(seen.0 - wide),
                    area[1].min(seen.1 - wide),
                    area[2].max(seen.0 + wide),
                    area[3].max(seen.1 + wide),
                ];
            }
        }
        area.map(|edge| edge.max(0.) as usize)
    }

    /// Draws one that moves, unless it is out of the picture.
    fn tile(&self, actor: &Actor, flame: f32) -> Option<(usize, usize, usize, Vec<[u8; 4]>)> {
        let [width, height] = self.eye.size;
        let faces = &actor.shape.faces;
        let seen: Vec<[V; 3]> = faces
            .iter()
            .map(|face| face.corners.map(|corner| self.eye.see(corner)))
            .collect();
        let (mut low, mut high) = (V::all(f32::MAX), V::all(f32::MIN));
        for corner in seen.iter().flatten() {
            (low, high) = (low.low(*corner), high.high(*corner));
        }
        let (left, top) = (
            low.0.floor().max(0.) as usize,
            low.1.floor().max(0.) as usize,
        );
        let right = (high.0.ceil().max(0.) as usize).min(width);
        let end = (high.1.ceil().max(0.) as usize).min(height);
        if left >= right || top >= end {
            return None;
        }
        let (wide, tall) = (right - left, end - top);
        let (sun, fire) = self.reached(actor);
        let lit = Lit {
            stage: self,
            sun,
            fire: fire * flame,
            lamps: self.lamps_at(actor),
        };
        let fine = FINER as f32;
        let across = wide * FINER;
        let mut nears = vec![f32::MIN; across * tall * FINER];
        let mut colors = vec![V::default(); nears.len()];
        for (face, corners) in faces.iter().zip(&seen) {
            let [a, b, c] =
                corners.map(|p| V((p.0 - left as f32) * fine, (p.1 - top as f32) * fine, p.2));
            let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
            // What faces away is hidden by the rest.
            if area >= 0. {
                continue;
            }
            let lit: [V; 3] =
                std::array::from_fn(|i| lit.color(face, face.corners[i], face.normals[i]));
            let range = |a: f32, b: f32, c: f32, end: usize| {
                let first = (a.min(b).min(c) - 0.5).ceil().max(0.) as usize;
                let last = (a.max(b).max(c) - 0.5).floor().max(-1.) + 1.;
                first..(last as usize).min(end)
            };
            // How much each corner counts at the start of a line, and how that
            // changes to the right.
            let edges = [(b, c), (c, a), (a, b)];
            let change = edges.map(|(from, to)| (from.1 - to.1) / area);
            let columns = range(a.0, b.0, c.0, across);
            for y in range(a.1, b.1, c.1, tall * FINER) {
                let (px, py) = (columns.start as f32 + 0.5, y as f32 + 0.5);
                let start = edges.map(|(from, to)| {
                    ((to.0 - from.0) * (py - from.1) - (to.1 - from.1) * (px - from.0)) / area
                });
                // Which part of the line is inside.
                let (mut from, mut end) = (0_f32, columns.len() as f32);
                for (start, change) in start.iter().zip(change) {
                    let meets = (-1e-4 - start) / change;
                    if change > 0. {
                        from = from.max(meets.floor());
                    } else if change < 0. {
                        end = end.min(meets.ceil() + 1.);
                    }
                }
                let inside = from as usize..(end.max(0.) as usize).min(columns.len());
                for step in inside {
                    let (x, along) = (columns.start + step, step as f32);
                    let first = start[0] + change[0] * along;
                    let second = start[1] + change[1] * along;
                    let third = start[2] + change[2] * along;
                    if first.min(second).min(third) < -1e-4 {
                        continue;
                    }
                    let near = first * a.2 + second * b.2 + third * c.2;
                    let at = y * across + x;
                    if near > nears[at] {
                        nears[at] = near;
                        colors[at] = lit[0] * first + lit[1] * second + lit[2] * third;
                    }
                }
            }
        }
        let steps = self.fine;
        let tile = (0..wide * tall).map(|index| {
            let (x, y) = (index % wide, index / wide);
            let mut sum = V::default();
            let mut count = 0;
            for sample in 0..FINER * FINER {
                let (sx, sy) = (sample % FINER, sample / FINER);
                let at = (y * FINER + sy) * across + x * FINER + sx;
                if nears[at] == f32::MIN {
                    continue;
                }
                let behind = ((top + y) * steps + sy * steps / FINER) * width * steps;
                let behind = self.nears[behind + (left + x) * steps + sx * steps / FINER];
                if nears[at] > behind {
                    sum += colors[at];
                    count += 1;
                }
            }
            if count == 0 {
                return [0; 4];
            }
            let cover = count as f32 / (FINER * FINER) as f32;
            let [red, green, blue] =
                show(sum * (1. / count as f32)).map(|part| (f32::from(part) * cover) as u8);
            [red, green, blue, (cover * 255.) as u8]
        });
        Some((left, top, wide, tile.collect()))
    }

    /// What gets to it from the lamps, from all sides.
    fn lamps_at(&self, actor: &Actor) -> V {
        let Some((at, _)) = actor.balls.first() else {
            return V::default();
        };
        let light = self.lamps.iter().map(|lamp| {
            let to = lamp.at - *at;
            let far = to.length();
            let free = far < 4. && !self.rays.is_blocked(*at, to.unit(), far - 0.16);
            let much = if free {
                ease(4., 1.5, far) / (0.25 + far * far)
            } else {
                0.
            };
            lamp.light * (much * self.air.lamps * 0.6)
        });
        light.fold(V::default(), |sum, light| sum + light)
    }

    /// How much of the sun and of the fire gets to it.
    fn reached(&self, actor: &Actor) -> (f32, f32) {
        let Some((at, radius)) = actor.balls.first() else {
            return (1., 0.);
        };
        const RAYS: u32 = 6;
        let sun = SUN;
        let count = |to: &dyn Fn(V) -> (V, f32)| {
            let free = (0..RAYS).filter(|seed| {
                let spread = V(chance(*seed), chance(seed + 50), chance(seed + 90));
                let from = *at + (spread - V::all(0.5)) * (radius * 1.4);
                let (to, far) = to(from);
                !self.rays.is_blocked(from, to, far)
            });
            free.count() as f32 / RAYS as f32
        };
        let fire = count(&|from| ((self.fire - from).unit(), (self.fire - from).length() - 0.1));
        (count(&|_| (sun, 60.)), fire)
    }
}

/// The light on something that moves, which needs no rays of its own.
struct Lit<'a> {
    stage: &'a Stage,
    sun: f32,
    fire: f32,
    lamps: V,
}

impl Lit<'_> {
    fn color(&self, face: &Face, at: V, normal: V) -> V {
        if face.glow > 0. {
            return face.color * face.glow;
        }
        let air = &self.stage.air;
        let [_, _, towards] = Eye::axes();
        // The light also gets a little around the edge, as with soft things.
        let sunny = ((normal.dot(SUN) + 0.2) / 1.2).max(0.) * self.sun;
        let over = normal.2 * 0.5 + 0.5;
        let over = over * (1.25 - 0.25 * over);
        let close = ease(-0.1, 0.35, at.2) * 0.35 + 0.65;
        let sky = (air.horizon * 0.5).towards(air.sky.towards(air.horizon, 0.35), over) * close;
        let rim = (1. - normal.dot(towards).max(0.)).powi(3) * 0.3 * over;
        let fire = match self.fire > 0. {
            true => fire_at(self.stage.fire, at, normal) * self.fire * air.fire,
            false => 0.,
        };
        let light = air.sun * sunny
            + sky * (0.95 + rim)
            + self.lamps * (0.4 + 0.6 * over)
            + FIRE_LIGHT * fire
            + V(1., 0.8, 0.72) * (air.soft * (0.55 + 0.45 * over));
        face.color.times(light)
    }
}

/// What gives light to what stays.
struct Lights<'a> {
    shape: &'a Shape,
    rays: &'a Rays,
    lamps: &'a [Lamp],
    fire: V,
    air: Air,
}

impl Lights<'_> {
    fn skylight(&self, spot: &Spot, seed: u32) -> V {
        let Self {
            shape,
            rays,
            lamps,
            air,
            ..
        } = self;
        let sun = SUN;
        let from = spot.at + spot.normal * 2e-3;
        let random = |n: u32| chance(seed.wrapping_mul(131).wrapping_add(n));
        let (turn, lift) = (random(1), random(2));
        let mut all = V::default();
        for ray in 0..SKY_RAYS {
            // Spread evenly, but differently at every point.
            let u = (ray as f32 * 0.618_034 + turn).fract();
            let v = (ray as f32 + lift) / SKY_RAYS as f32;
            let to = scatter(spot.normal, u, v);
            all += match rays.first(from, to) {
                None => sky(air, to),
                Some(hit) => {
                    let face = &shape.faces[hit.face];
                    let sunny = face.normals[0].dot(sun).max(0.) * 0.45;
                    let far = ease(0., 3., hit.far) * 0.3 + 0.7;
                    let glow = V(1., 0.8, 0.6) * (face.glow.min(1.5) * 0.8);
                    face.color.times(air.sky * 0.32 + air.sun * sunny) * far + glow
                }
            };
        }
        let mut sky = all * (1. / SKY_RAYS as f32);
        for lamp in *lamps {
            let to = lamp.at - from;
            let far = to.length();
            let facing = spot.normal.dot(to.unit()).max(0.);
            if far < 4. && facing > 0. && !rays.is_blocked(from, to.unit(), far - 0.16) {
                sky += lamp.light * (air.lamps * facing / (0.25 + far * far) * ease(4., 1.5, far));
            }
        }
        sky
    }

    fn direct(&self, spot: &Spot, seed: u32) -> Light {
        let Self { rays, fire, .. } = self;
        let sun = SUN;
        let from = spot.at + spot.normal * 2e-3;
        let random = |n: u32| chance(seed.wrapping_mul(131).wrapping_add(n));
        let facing = spot.normal.dot(sun).max(0.);
        let spread =
            |n: u32, much: f32| V(random(n) - 0.5, random(n + 1) - 0.5, random(n + 2) - 0.5) * much;
        let mut sunny = 0.;
        if facing > 0. {
            for ray in 0..SUN_RAYS as u32 {
                let to = (sun + spread(10 + ray * 3, 0.07)).unit();
                if !rays.is_blocked(from, to, 80.) {
                    sunny += facing / SUN_RAYS as f32;
                }
            }
        }
        let mut warm = fire_at(*fire, from, spot.normal);
        if warm > 0. {
            let free = (0..FIRE_RAYS as u32).filter(|ray| {
                let to = *fire + spread(40 + ray * 3, 0.5) - from;
                !rays.is_blocked(from, to.unit(), to.length() - 0.05)
            });
            warm *= free.count() as f32 / FIRE_RAYS as f32;
        }
        Light {
            sky: V::default(),
            known: 0.,
            sun: sunny,
            fire: warm,
        }
    }
}

/// The places near one in a picture, and how much each counts.
fn around(
    index: usize,
    width: usize,
    count: usize,
    step: usize,
) -> impl Iterator<Item = (usize, f32)> {
    const WEIGHT: [f32; 5] = [0.0625, 0.25, 0.375, 0.25, 0.0625];
    let (x, y) = (index % width, index / width);
    (0..25).filter_map(move |n| {
        let (over, down) = (n % 5, n / 5);
        let to_x = (x + over * step).checked_sub(2 * step)?;
        let to_y = (y + down * step).checked_sub(2 * step)?;
        let at = to_y * width + to_x;
        (to_x < width && at < count).then_some((at, WEIGHT[over] * WEIGHT[down]))
    })
}

fn is_same_side(one: &Spot, other: &Spot) -> bool {
    let apart = (other.at - one.at).dot(one.normal).abs();
    other.hit && apart < 0.03 && other.normal.dot(one.normal) > 0.9
}

/// Takes the noise out of the light, but not across corners and edges.
fn calm(lights: &[Light], spots: &[Spot], width: usize, step: usize) -> Vec<Light> {
    let one = |index: usize| {
        let (own, mut light) = (&spots[index], lights[index]);
        if !own.hit {
            return light;
        }
        let (mut sky, mut known) = (V::default(), 0.);
        let (mut sun, mut fire, mut total) = (0., 0., 0.);
        for (at, weight) in around(index, width, spots.len(), step) {
            if !is_same_side(own, &spots[at]) {
                continue;
            }
            let other = &lights[at];
            sky += other.sky * (weight * other.known);
            known += weight * other.known;
            sun += other.sun * weight;
            fire += other.fire * weight;
            total += weight;
        }
        if known > 0. {
            (light.sky, light.known) = (sky * (1. / known), 1.);
        }
        // Shadows keep their edges.
        if step < 4 && total > 0. {
            (light.sun, light.fire) = (sun / total, fire / total);
        }
        light
    };
    (0..spots.len()).into_par_iter().map(one).collect()
}

fn gather(
    lights: &[Light],
    spots: &[Spot],
    [width, height]: [usize; 2],
    steps: usize,
    air: &Air,
) -> Vec<Pixel> {
    let one = |index: usize| {
        let (x, y) = (index % width, index / width);
        let mut pixel = Pixel::default();
        let mut count = 0.;
        for sample in 0..steps * steps {
            let at = (y * steps + sample / steps) * width * steps + x * steps + sample % steps;
            let (spot, light) = (&spots[at], &lights[at]);
            if !spot.hit {
                continue;
            }
            count += 1.;
            pixel.at += spot.at;
            pixel.normal += spot.normal;
            pixel.sky += spot.color.times(light.sky + V::all(spot.glow));
            pixel.sun += spot.color.times(air.sun) * light.sun;
            pixel.fire += spot.color.times(FIRE_LIGHT) * (light.fire * air.fire);
        }
        if count > 0. {
            let part = 1. / count;
            pixel.at = pixel.at * part;
            pixel.normal = pixel.normal.unit();
            pixel.sky = pixel.sky * part;
            pixel.sun = pixel.sun * part;
            pixel.fire = pixel.fire * part;
            pixel.cover = count / (steps * steps) as f32;
        }
        pixel
    };
    (0..width * height).into_par_iter().map(one).collect()
}

fn plain(pixel: &Pixel, sun: f32, sky: f32, flame: f32) -> [u8; 4] {
    let light = pixel.sky * sky + pixel.sun * sun + pixel.fire * (flame * (0.4 + 0.6 * sky));
    let [red, green, blue] = show(light).map(|part| (f32::from(part) * pixel.cover) as u8);
    [red, green, blue, (pixel.cover * 255.) as u8]
}

/// How many times its own size a ball keeps the light of the sky away.
const REACH: f32 = 2.4;

/// How much of the sun and the sky a ball leaves for a place.
fn shade(pixel: &Pixel, (center, radius): (V, f32)) -> (f32, f32) {
    let to = center - pixel.at;
    let square = to.dot(to);
    let along = to.dot(SUN);
    let mut from_sun = 1.;
    if along > 0. {
        let beside = square - along * along;
        // Softer the further away it falls.
        let soft = radius * (0.12 + 0.1 * along);
        // Most places are not in it, which is quickly seen.
        if beside < (radius + soft) * (radius + soft) {
            from_sun -= ease(radius + soft, radius - soft, beside.max(0.).sqrt()) * 0.96;
        }
    }
    let reach = radius * REACH;
    if square > reach * reach {
        return (from_sun, 1.);
    }
    let far = square.sqrt();
    let facing = (pixel.normal.dot(to) / far * 0.7 + 0.3).max(0.);
    let close = (radius / far).min(1.);
    let from_sky = 1. - facing * close * close * close * 0.8 * ease(reach, radius * 1.4, far);
    (from_sun, from_sky)
}
