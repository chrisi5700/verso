//! Points, directions and how things are placed. X and Y lie on the ground and
//! Z points up.

use std::ops::{Add, AddAssign, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V(pub f32, pub f32, pub f32);

pub const UP: V = V(0., 0., 1.);

impl V {
    pub fn all(value: f32) -> Self {
        Self(value, value, value)
    }

    pub fn dot(self, o: Self) -> f32 {
        self.0 * o.0 + self.1 * o.1 + self.2 * o.2
    }

    pub fn cross(self, o: Self) -> Self {
        Self(
            self.1 * o.2 - self.2 * o.1,
            self.2 * o.0 - self.0 * o.2,
            self.0 * o.1 - self.1 * o.0,
        )
    }

    /// Part by part, as light and colours are multiplied.
    pub fn times(self, o: Self) -> Self {
        Self(self.0 * o.0, self.1 * o.1, self.2 * o.2)
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn unit(self) -> Self {
        let length = self.length();
        if length > 1e-12 {
            self * (1. / length)
        } else {
            UP
        }
    }

    pub fn low(self, o: Self) -> Self {
        Self(self.0.min(o.0), self.1.min(o.1), self.2.min(o.2))
    }

    pub fn high(self, o: Self) -> Self {
        Self(self.0.max(o.0), self.1.max(o.1), self.2.max(o.2))
    }

    pub fn axis(self, axis: usize) -> f32 {
        [self.0, self.1, self.2][axis]
    }

    pub fn towards(self, o: Self, part: f32) -> Self {
        self + (o - self) * part
    }

    /// Two directions at right angles to this one and each other.
    pub fn sides(self) -> [Self; 2] {
        let other = if self.2.abs() < 0.9 {
            UP
        } else {
            V(1., 0., 0.)
        };
        let side = other.cross(self).unit();
        [side, self.cross(side)]
    }
}

impl Add for V {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self(self.0 + o.0, self.1 + o.1, self.2 + o.2)
    }
}

impl AddAssign for V {
    fn add_assign(&mut self, o: Self) {
        *self = *self + o;
    }
}

impl Sub for V {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self(self.0 - o.0, self.1 - o.1, self.2 - o.2)
    }
}

impl Mul<f32> for V {
    type Output = Self;
    fn mul(self, by: f32) -> Self {
        Self(self.0 * by, self.1 * by, self.2 * by)
    }
}

impl Neg for V {
    type Output = Self;
    fn neg(self) -> Self {
        self * -1.
    }
}

/// Where something is, how it is turned and how it is stretched.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// Where its own axes point.
    axes: [V; 3],
    at: V,
}

impl Default for Place {
    fn default() -> Self {
        Self::at(V::default())
    }
}

impl Place {
    pub fn new(axes: [V; 3], at: V) -> Self {
        Self { axes, at }
    }

    pub fn axes(&self) -> [V; 3] {
        self.axes
    }

    pub fn at(at: V) -> Self {
        Self {
            axes: [V(1., 0., 0.), V(0., 1., 0.), UP],
            at,
        }
    }

    pub fn origin(&self) -> V {
        self.at
    }

    pub fn point(&self, p: V) -> V {
        self.at + self.direction(p)
    }

    /// The other way round, for places that are only turned and moved.
    pub fn back(&self, p: V) -> V {
        self.back_direction(p - self.at)
    }

    pub fn back_direction(&self, d: V) -> V {
        let [x, y, z] = self.axes;
        V(x.dot(d), y.dot(d), z.dot(d))
    }

    pub fn direction(&self, d: V) -> V {
        self.axes[0] * d.0 + self.axes[1] * d.1 + self.axes[2] * d.2
    }

    /// Where a surface faces afterwards, which stretching changes differently.
    pub fn normal(&self, n: V) -> V {
        let [x, y, z] = self.axes;
        let turned = y.cross(z) * n.0 + z.cross(x) * n.1 + x.cross(y) * n.2;
        // Mirrored things are turned inside out.
        turned.unit() * x.cross(y).dot(z).signum()
    }

    /// What is placed in this by another place.
    pub fn then(&self, inner: &Self) -> Self {
        Self {
            axes: inner.axes.map(|axis| self.direction(axis)),
            at: self.point(inner.at),
        }
    }

    pub fn move_by(&self, by: V) -> Self {
        self.then(&Self::at(by))
    }

    pub fn stretch(&self, by: V) -> Self {
        let [x, y, z] = self.axes;
        Self {
            axes: [x * by.0, y * by.1, z * by.2],
            at: self.at,
        }
    }

    pub fn scale(&self, by: f32) -> Self {
        self.stretch(V::all(by))
    }

    fn turn(&self, angle: f32, from: usize, to: usize) -> Self {
        let (sin, cos) = angle.sin_cos();
        let mut axes = self.axes;
        axes[from] = self.axes[from] * cos + self.axes[to] * sin;
        axes[to] = self.axes[to] * cos - self.axes[from] * sin;
        Self { axes, at: self.at }
    }

    /// Around X, from Y towards Z.
    pub fn pitch(&self, angle: f32) -> Self {
        self.turn(angle, 1, 2)
    }

    /// Around Y, from Z towards X.
    pub fn roll(&self, angle: f32) -> Self {
        self.turn(angle, 2, 0)
    }

    /// Around Z, from X towards Y.
    pub fn yaw(&self, angle: f32) -> Self {
        self.turn(angle, 0, 1)
    }
}

/// Goes from 0 to 1 between two values, and starts and ends gently.
pub fn ease(from: f32, to: f32, value: f32) -> f32 {
    let part = ((value - from) / (to - from)).clamp(0., 1.);
    part * part * (3. - 2. * part)
}

pub fn mix(from: f32, to: f32, part: f32) -> f32 {
    from + (to - from) * part
}

/// A number from 0 to 1 that looks random, but is the same every time.
pub fn chance(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    x ^= x >> 15;
    x = x.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 13;
    x = x.wrapping_mul(0xC2B2_AE35);
    x ^= x >> 16;
    x as f32 / u32::MAX as f32
}
