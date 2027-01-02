//! What gives light, and from where all is seen. The light on what never moves
//! is worked out in `bake`.

use crate::rays::Rays;
use crate::scene::Body;
use crate::space::{UP, V, chance, ease};
use std::sync::LazyLock;

/// Where the sun is, one step away.
pub const SUN: V = V(0.622_4, 0.301_2, 0.722_4);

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
    pub lamps: f32,
    pub fire: f32,
    /// What shines on everybody so that they are seen well.
    pub soft: f32,
}

impl Mood {
    pub fn air(self) -> Air {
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

/// What stays, as it looks from one place.
pub struct Stage {
    pub eye: Eye,
    pub rays: Rays,
    pub fire: V,
    pub lamps: Vec<Lamp>,
    pub air: Air,
}

impl Stage {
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
