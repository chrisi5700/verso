//! Who lives in the house. Each pose is calculated, so they can do anything at
//! any time and never have to finish a movement first.

use crate::catalog::Slot;
use crate::model::Mesh;
use crate::scene::Scene;
use crate::space::{Place, V, ease, mix};
use std::f32::consts::{FRAC_PI_2, PI};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Claudlet,
    Dot,
    /// A command that nobody but the reader runs.
    Parcel,
}

impl Kind {
    pub const PROVIDERS: [Self; 2] = [Self::Claudlet, Self::Dot];

    /// What its provider is called in `.vers` files.
    pub fn provider(self) -> &'static str {
        match self {
            Self::Claudlet => "claude",
            Self::Dot => "codex",
            Self::Parcel => "",
        }
    }
}

/// What it has in its hands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Hold {
    #[default]
    Nothing,
    /// How far it has swung.
    Bell(f32),
    Log,
    /// How far the page is turned.
    Book(f32),
    /// Where the pencil is, from its left to its right.
    Pad(f32),
    /// How high it is lifted.
    Hammer(f32),
    Flag {
        failed: bool,
        wave: f32,
    },
    /// How far something is put into it.
    Bag(f32),
}

/// What somebody wears: where, and which mesh it is.
pub type Look = Vec<(Slot, usize)>;

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub at: V,
    /// Where it faces, from X towards Y.
    pub facing: f32,
    /// How tall it is at the moment. It gets wider as it gets flatter.
    pub tall: f32,
    /// Forwards, and to its left.
    pub lean: f32,
    pub sway: f32,
    /// How far along it is in its steps, and how large they are.
    pub step: f32,
    pub walks: f32,
    /// How high its hands are: 0 hangs down, 1 is above its head.
    pub hands: [f32; 2],
    /// Where it looks: to its left, and up.
    pub look: [f32; 2],
    /// 1 if its eyes are open.
    pub eyes: f32,
    /// Below 0 it is sad.
    pub smile: f32,
    pub sits: bool,
    pub hold: Hold,
    pub size: f32,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            at: V::default(),
            facing: PI / 4.,
            tall: 1.,
            lean: 0.,
            sway: 0.,
            step: 0.,
            walks: 0.,
            hands: [0.; 2],
            look: [0.; 2],
            eyes: 1.,
            smile: 0.,
            sits: false,
            hold: Hold::Nothing,
            size: 1.,
        }
    }
}

/// When it blinks. Everybody does at another time.
pub fn blink(time: f32, who: f32) -> f32 {
    let at = (time + who * 1.7).rem_euclid(3.9 + who.sin() * 0.7);
    // Sometimes twice.
    let twice = if ((who * 3.) as u32).is_multiple_of(2) {
        0.32
    } else {
        9.
    };
    let one = |start: f32| ((at - start - 0.09).abs() / 0.09).min(1.);
    one(0.).min(one(twice))
}

/// Parts of one body, as they are added.
struct Parts<'a> {
    scene: &'a mut Scene,
    body: usize,
}

impl Parts<'_> {
    fn put(&mut self, mesh: Mesh, place: Place) {
        self.scene.put(Some(self.body), mesh, place);
    }

    /// An eye on a surface that faces X.
    fn eye(&mut self, place: &Place, pose: &Pose, [wide, high]: [f32; 2]) {
        let happy = pose.smile > 0.9;
        if pose.eyes < 0.2 || happy {
            // A little bow, upwards if it is glad and downwards if it sleeps.
            let bend = if happy { 1. } else { -0.7 };
            let by = V(1., wide / 0.05, high / 0.088 * bend);
            self.put(Mesh::EyeClosed, place.stretch(by));
            return;
        }
        let open = high * pose.eyes;
        self.put(Mesh::Eye, place.stretch(V(1., wide, open)));
        for (mesh, size, side, up) in [
            (Mesh::Glint, 0.36, 0.3, 0.42),
            (Mesh::GlintSmall, 0.18, -0.3, -0.36),
        ] {
            let at = V(0.026, wide * side, open * up);
            let by = V(1., wide * size, wide * size * pose.eyes);
            self.put(mesh, place.move_by(at).stretch(by));
        }
    }

    fn smile(&mut self, place: &Place, pose: &Pose) {
        if pose.smile.abs() > 0.05 && pose.eyes > 0.2 {
            // Never so flat that it is too thin to be seen.
            let much = mix(0.5, 1., pose.smile.abs()) * pose.smile.signum();
            self.put(Mesh::Smile, place.stretch(V(1., 1., much)));
        }
    }

    fn held(&mut self, hold: Hold, place: &Place) {
        match hold {
            Hold::Nothing => {}
            Hold::Bell(swing) => {
                // It hangs from its handle.
                let place = place.move_by(V(0., 0., 0.4)).pitch(swing);
                let place = place.move_by(V(0., 0., -0.4)).scale(1.15);
                let place = place.move_by(V(0., 0., 0.02));
                self.put(Mesh::Bell, place);
                let at = V(0., -swing * 0.12, -0.03);
                self.put(Mesh::Clapper, place.move_by(at));
            }
            Hold::Pad(along) => {
                let place = place.roll(-0.75);
                self.put(Mesh::Pad, place);
                let at = V(0.02, mix(-0.09, 0.09, along), 0.04);
                self.put(Mesh::Pencil, place.move_by(at));
            }
            Hold::Hammer(up) => self.put(Mesh::Hammer, place.roll(mix(1.15, -0.35, up))),
            Hold::Flag { failed, wave } => {
                let mesh = if failed { Mesh::FlagFailed } else { Mesh::Flag };
                self.put(mesh, place.pitch(wave));
            }
            Hold::Bag(down) => {
                let flat = 1. - down * 0.12;
                self.put(Mesh::Bag, place.stretch(V(1., 1., flat)));
                let at = V(-0.05, 0., mix(0.5, 0.2, down));
                self.put(Mesh::Pad, place.move_by(at).roll(-1.3).scale(0.7));
            }
            Hold::Log => self.put(Mesh::Log, place.yaw(FRAC_PI_2)),
            Hold::Book(page) => {
                // The cover is what others see of it.
                let place = place.roll(-1.12);
                self.put(Mesh::Book, place);
                if page > 0. && page < 1. {
                    let turning = place.move_by(V(0., 0., 0.055));
                    let turning = turning.pitch(mix(0.25, PI - 0.25, page));
                    self.put(Mesh::Page, turning);
                }
            }
        }
    }
}

/// Adds somebody to the scene, and says which body it is.
pub fn act(kind: Kind, pose: &Pose, look: &Look, scene: &mut Scene) -> usize {
    match kind {
        Kind::Claudlet => claudlet(pose, look, scene),
        Kind::Dot => dot(pose, look, scene),
        Kind::Parcel => {
            let place = Place::at(pose.at).yaw(pose.facing).scale(pose.size);
            let body = scene.body(vec![(place.point(V(0., 0., 0.2)), 0.24 * pose.size)]);
            scene.put(Some(body), Mesh::Parcel, place);
            body
        }
    }
}

/// Where its legs begin.
const LEGS: [(f32, f32); 6] = [
    (0.15, 0.28),
    (0.17, 0.),
    (0.15, -0.28),
    (-0.15, 0.28),
    (-0.17, 0.),
    (-0.15, -0.28),
];

fn claudlet(pose: &Pose, look: &Look, scene: &mut Scene) -> usize {
    let baby = ease(0.9, 0.5, pose.size);
    let ground = Place::at(pose.at).yaw(pose.facing).scale(pose.size);
    let wide = 1. / pose.tall.sqrt();
    let leg = if pose.sits { 0. } else { 0.17 };
    let bob = (pose.step * 2.).sin().abs() * 0.045 * pose.walks;
    let rock = pose.step.sin() * 0.07 * pose.walks;
    let body = ground
        .move_by(V(0., 0., leg * pose.tall.min(1.1) + bob))
        .roll(pose.lean)
        .pitch(pose.sway + rock)
        .stretch(V(wide, wide, pose.tall));
    let high = 0.28;
    let middle = body.point(V(0., 0., high));
    let side = body.direction(V(0., 1., 0.)) * 0.2;
    let radius = 0.31 * pose.size;
    let balls = vec![
        (middle, radius * 1.08),
        (middle + side, radius),
        (middle - side, radius),
    ];
    let who = scene.body(balls);
    let mut parts = Parts { scene, body: who };
    parts.put(Mesh::Claudlet, body.move_by(V(0., 0., high)));

    for (index, (x, y)) in LEGS.into_iter().enumerate() {
        if pose.sits {
            if x < 0. {
                continue;
            }
            // They dangle over the edge.
            let swing = (pose.step + index as f32 * 1.3).sin() * 0.25 * pose.walks;
            let knee = body.move_by(V(0.24, y, 0.07)).roll(-0.5 + swing);
            parts.put(Mesh::LegSitting, knee);
            continue;
        }
        // Three feet are always on the ground.
        let phase = pose.step + if index % 2 == 0 { 0. } else { PI };
        let lift = phase.sin().max(0.) * 0.09 * pose.walks;
        let along = phase.cos() * -0.09 * pose.walks;
        let top = body.point(V(x, y, 0.12));
        let foot = ground.point(V(x + along, y, lift + 0.075));
        let thick = 0.078 * pose.size;
        let axes = [V(thick, 0., 0.), V(0., thick, 0.), top - foot];
        parts.put(Mesh::Leg, Place::new(axes, foot));
    }

    let (gaze, lift) = (pose.look[0] * 0.07, pose.look[1] * 0.05);
    let eyes = mix(1., 1.3, baby);
    for side in [-1., 1.] {
        let left = side * mix(0.155, 0.17, baby) + gaze;
        let place = body.move_by(V(0.272, left, high + 0.05 + lift));
        parts.eye(&place, pose, [0.05 * eyes, 0.088 * eyes]);
        let at = V(0.275, side * 0.275 + gaze * 0.6, high - 0.075 + lift * 0.6);
        parts.put(Mesh::ClaudletCheek, body.move_by(at));
        let hand = pose.hands[usize::from(side > 0.)];
        let angle = mix(-0.95, 1.2, hand);
        let out = V(
            0.16 * hand.min(1.),
            side * angle.cos() * 0.2,
            angle.sin() * mix(0.24, 0.36, hand),
        );
        let [one, other] = out.unit().sides();
        let arm = Place::new([out, one, other], V(0.02, side * 0.38, high - 0.05));
        parts.put(Mesh::Arm, body.then(&arm));
    }
    let mouth = V(0.285, gaze, high - 0.075 + lift);
    parts.smile(&body.move_by(mouth), pose);
    // A bag stands on the floor.
    let body_lift = if pose.sits { 0. } else { leg };
    let hands = body.move_by(match pose.hold {
        Hold::Bell(_) => V(0.2, -0.56, 0.3),
        Hold::Log => V(0.42, 0., 0.3),
        Hold::Flag { .. } => V(0.16, -0.56, 0.12),
        Hold::Hammer(_) => V(0.3, -0.42, 0.34),
        Hold::Bag(_) => V(0.52, 0., -0.02 - body_lift),
        _ => V(0.46, 0., 0.24),
    });
    parts.held(pose.hold, &hands);
    for (slot, mesh) in look {
        let at = match slot {
            Slot::Head => V(0., 0., 0.56),
            // Where it looks.
            Slot::Face => V(0., gaze, lift),
            Slot::Neck | Slot::Body => V::default(),
        };
        let place = body.move_by(at);
        parts.scene.put_model(Some(who), *mesh, place);
    }
    who
}

fn dot(pose: &Pose, look: &Look, scene: &mut Scene) -> usize {
    let baby = ease(0.9, 0.5, pose.size);
    let radius = 0.37;
    let wide = 1. / pose.tall.sqrt();
    let body = Place::at(pose.at + V(0., 0., radius * pose.size))
        .yaw(pose.facing)
        .scale(pose.size)
        .roll(pose.lean)
        .pitch(pose.sway)
        .stretch(V(wide, wide, pose.tall));
    let who = scene.body(vec![(body.origin(), radius * pose.size)]);
    let mut parts = Parts { scene, body: who };
    parts.put(Mesh::Dot, body);
    // There is no room for it under a hat.
    if !look.iter().any(|(slot, _)| *slot == Slot::Head) {
        parts.put(Mesh::Curl, body);
    }

    let eyes = mix(1., 1.16, baby);
    let on = |left: f32, up: f32| {
        let place = body.yaw(left).roll(-up);
        place.move_by(V(radius - 0.006, 0., 0.))
    };
    let (gaze, lift) = (pose.look[0] * 0.25, pose.look[1] * 0.25);
    for side in [-1., 1.] {
        let place = on(side * 0.4 + gaze, 0.1 + lift);
        parts.eye(&place, pose, [0.062 * eyes, 0.1 * eyes]);
        let place = on(side * 0.72 + gaze * 0.7, -0.19 + lift * 0.7);
        parts.put(Mesh::DotCheek, place);
        let hand = pose.hands[usize::from(side > 0.)];
        let at = match pose.hold {
            Hold::Book(_) => V(0.46, side * 0.29, -0.16),
            _ => V(0.16, side * (0.45 - 0.08 * hand), mix(-0.14, 0.36, hand)),
        };
        parts.put(Mesh::Hand, body.move_by(at));
    }
    parts.smile(&on(gaze, -0.14 + lift), pose);
    let hands = match pose.hold {
        Hold::Bell(_) | Hold::Flag { .. } => V(0.16, -0.5, -0.2),
        Hold::Hammer(_) => V(0.3, -0.42, 0.),
        Hold::Bag(_) => V(0.54, 0., -0.36),
        _ => V(0.5, 0., -0.17),
    };
    parts.held(pose.hold, &body.move_by(hands));
    for (slot, mesh) in look {
        let place = match slot {
            Slot::Head => body.move_by(V(0., 0., radius)),
            Slot::Face => body.yaw(gaze).roll(-lift),
            Slot::Neck | Slot::Body => body,
        };
        parts.scene.put_model(Some(who), *mesh, place);
    }
    who
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::meshes;

    #[test]
    fn nobody_sinks_into_the_ground() {
        let meshes = meshes(&Default::default()).unwrap();
        for kind in [Kind::Claudlet, Kind::Dot] {
            for step in 0..20 {
                for (tall, size) in [(1., 1.), (0.8, 1.), (1.2, 0.4)] {
                    let pose = Pose {
                        step: step as f32 * 0.4,
                        walks: 1.,
                        tall,
                        size,
                        ..Pose::default()
                    };
                    let mut scene = Scene::default();
                    act(kind, &pose, &Look::new(), &mut scene);
                    let corners = scene.parts.iter().flat_map(|part| {
                        let corners = meshes[part.mesh].iter().flat_map(|f| f.corners);
                        corners.map(|corner| part.place.point(corner).2)
                    });
                    let lowest = corners.fold(f32::MAX, f32::min);
                    assert!(lowest > -0.06, "{kind:?} {lowest}");
                }
            }
        }
    }
}
