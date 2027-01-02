//! The light on what never moves. It is worked out carefully once, with soft
//! shadows, for every pixel of the picture.

use crate::model::Face;
use crate::rays::Rays;
use crate::scene::Body;
use crate::space::{UP, V, chance, ease};
use rayon::prelude::*;
use std::f32::consts::TAU;
use std::sync::LazyLock;

/// How the light of the sun and the sky is spread.
const SKY_RAYS: usize = 14;
const SUN_RAYS: usize = 3;
const FIRE_RAYS: usize = 2;

/// Where the sun is, one step away.
pub const SUN: V = V(0.622_4, 0.301_2, 0.722_4);
const FIRE_LIGHT: V = V(1., 0.42, 0.12);

/// The light outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Day,
    Evening,
}

/// How bright everything is that gives light.
#[derive(Clone, Copy)]
pub struct Air {
    pub sun: V,
    pub sky: V,
    pub horizon: V,
    /// What people have lit.
    lamps: f32,
    pub fire: f32,
    /// What shines on everybody so that they are seen well.
    pub soft: f32,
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
    pub fn see(&self, p: V) -> V {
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
pub struct Pixel {
    pub at: V,
    pub normal: V,
    /// What gets there from the sky and the lamps, from the sun, and from the
    /// fire. What moves can take some of each away.
    pub sky: V,
    pub sun: V,
    pub fire: V,
    pub cover: f32,
}

/// What stays, as it looks from one place.
pub struct Stage {
    pub eye: Eye,
    rays: Rays,
    pub fire: V,
    lamps: Vec<Lamp>,
    pub air: Air,
    /// Emptied once the graphics card has them.
    pub pixels: Vec<Pixel>,
    /// How near everything is, for `fine` times as many pixels each way.
    pub nears: Vec<f32>,
    pub fine: usize,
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

impl Stage {
    /// Takes a moment. If it has to be quick, edges are rough.
    pub fn new(
        faces: &[Face],
        lamps: Vec<Lamp>,
        fire: V,
        eye: Eye,
        mood: Mood,
        quick: bool,
    ) -> Self {
        // Samples along each side of a pixel.
        let steps = if quick { 1 } else { 2 };
        let air = mood.air();
        let rays = Rays::new(faces);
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
            let face = &faces[hit.face];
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
            faces,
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
        };
        stage.add_halos();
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

    /// What gets to somebody from the lamps, from all sides.
    pub fn lamps_at(&self, body: &Body) -> V {
        let Some((at, _)) = body.first() else {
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
    pub fn reached(&self, body: &Body) -> (f32, f32) {
        let Some((at, radius)) = body.first() else {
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

/// What gives light to what stays.
struct Lights<'a> {
    faces: &'a [Face],
    rays: &'a Rays,
    lamps: &'a [Lamp],
    fire: V,
    air: Air,
}

impl Lights<'_> {
    fn skylight(&self, spot: &Spot, seed: u32) -> V {
        let Self {
            faces,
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
                    let face = &faces[hit.face];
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
