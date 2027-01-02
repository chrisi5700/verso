//! Who lives in the house. Each pose is calculated, so they can do anything at
//! any time and never have to finish a movement first.

use crate::draw::Actor;
use crate::shape::{Shape, ball, bar, block, hex, rounded, turned};
use crate::space::{Place, V, ease, mix};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Claudlet,
    Dot,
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
}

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

const CORAL: u32 = 0xE07A55;
const CORAL_DARK: u32 = 0xC4603F;
const BLUE: u32 = 0x7F93F5;
const BLUE_LIGHT: u32 = 0xA9B7FF;
const INK: u32 = 0x2A1F2B;
const BLUSH: u32 = 0xF2918A;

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

/// An eye on a surface that faces X.
fn eye(place: &Place, pose: &Pose, [wide, high]: [f32; 2], happy: bool) -> Shape {
    let mut shape = Shape::default();
    if pose.eyes < 0.2 || happy {
        // A little bow, upwards if it is glad and downwards if it sleeps.
        let bend = if happy { 1. } else { -0.7 };
        let points: Vec<_> = (0..=6)
            .map(|i| {
                let along = i as f32 / 3. - 1.;
                let up = (1. - along * along - 0.5) * high * 0.55 * bend;
                (V(0.01, along * wide * 1.25, up), wide * 0.3)
            })
            .collect();
        shape.add(bar(&points, 6).color(INK));
        return shape.put(place);
    }
    let open = high * pose.eyes;
    shape.add(ball(V(0.028, wide, open), 1).color(INK));
    let glint = ball(V(0.012, wide * 0.34, wide * 0.38 * pose.eyes), 0);
    shape.add(
        glint
            .color(0xFFFFFF)
            .glow(1.15)
            .at(0.026, wide * 0.3, open * 0.42),
    );
    let small = ball(V(0.01, wide * 0.17, wide * 0.19 * pose.eyes), 0);
    shape.add(
        small
            .color(0xFFFFFF)
            .glow(0.8)
            .at(0.026, -wide * 0.3, -open * 0.36),
    );
    shape.put(place)
}

fn smile(wide: f32, much: f32) -> Shape {
    let points: Vec<_> = (0..=6)
        .map(|i| {
            let along = i as f32 / 3. - 1.;
            (
                V(0., along * wide, along * along * wide * 0.8 * much),
                wide * 0.2,
            )
        })
        .collect();
    bar(&points, 6).color(INK)
}

pub fn act(kind: Kind, pose: &Pose) -> Actor {
    match kind {
        Kind::Claudlet => claudlet(pose),
        Kind::Dot => dot(pose),
    }
}

fn claudlet(pose: &Pose) -> Actor {
    let baby = ease(0.9, 0.5, pose.size);
    let mut shape = Shape::default();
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
    let size = V(0.56, 0.8, mix(0.56, 0.58, baby));
    let high = size.2 / 2.;
    shape.add(
        rounded(size, 0.2, 4)
            .color(CORAL)
            .put(&body.move_by(V(0., 0., high))),
    );

    for (index, (x, y)) in [
        (0.15, 0.28),
        (0.17, 0.),
        (0.15, -0.28),
        (-0.15, 0.28),
        (-0.17, 0.),
        (-0.15, -0.28),
    ]
    .into_iter()
    .enumerate()
    {
        // Three feet are always on the ground.
        let phase = pose.step + if index % 2 == 0 { 0. } else { PI };
        let (lift, along) = match pose.sits {
            true => (0., 0.),
            false => (phase.sin().max(0.) * 0.09, phase.cos() * 0.09),
        };
        let (lift, along) = (lift * pose.walks, -along * pose.walks);
        if pose.sits {
            if x < 0. {
                continue;
            }
            // They dangle over the edge.
            let swing = (pose.step + index as f32 * 1.3).sin() * 0.25 * pose.walks;
            let knee = body.move_by(V(0.24, y, 0.07)).roll(-0.5 + swing);
            let foot = rounded(V(0.15, 0.15, 0.24), 0.07, 2).at(0., 0., -0.1);
            shape.add(foot.color(CORAL_DARK).put(&knee));
            continue;
        }
        let top = body.point(V(x, y, 0.12));
        let end = ground.point(V(x + along, y, lift + 0.075));
        let thick = 0.078 * pose.size;
        let foot = bar(
            &[
                (top, thick * 0.95),
                (top.towards(end, 0.6), thick),
                (end, thick * 1.08),
                (end - V(0., 0., 0.05 * pose.size), thick * 0.95),
                (end - V(0., 0., 0.072 * pose.size), thick * 0.5),
            ],
            9,
        );
        shape.add(foot.color(CORAL_DARK));
    }

    let happy = pose.smile > 0.9;
    let (gaze, lift) = (pose.look[0] * 0.07, pose.look[1] * 0.05);
    let eyes = mix(1., 1.3, baby);
    for side in [-1., 1.] {
        let at = V(
            0.272,
            side * mix(0.155, 0.17, baby) + gaze,
            high + 0.05 + lift,
        );
        let eye_place = body.move_by(at);
        shape.add(eye(&eye_place, pose, [0.05 * eyes, 0.088 * eyes], happy));
        let cheek = ball(V(0.012, 0.06, 0.036), 1).color(BLUSH);
        let at = V(0.275, side * 0.275 + gaze * 0.6, high - 0.075 + lift * 0.6);
        shape.add(cheek.put(&body.move_by(at)));
        let hand = pose.hands[usize::from(side > 0.)];
        shape.add(arm(hand, side).put(&body.move_by(V(0.02, side * 0.38, high - 0.05))));
    }
    if pose.smile > 0. && pose.eyes > 0.2 {
        let at = V(0.285, gaze, high - 0.075 + lift);
        shape.add(smile(0.035, pose.smile).put(&body.move_by(at)));
    }
    let hands = body.move_by(match pose.hold {
        Hold::Bell(_) => V(0.2, -0.56, 0.3),
        Hold::Log => V(0.42, 0., 0.3),
        _ => V(0.46, 0., 0.24),
    });
    shape.add(held(pose.hold, &hands));
    let middle = body.point(V(0., 0., high));
    let side = body.direction(V(0., 1., 0.)) * 0.2;
    let radius = 0.31 * pose.size;
    Actor {
        shape,
        balls: vec![
            (middle, radius * 1.08),
            (middle + side, radius),
            (middle - side, radius),
        ],
    }
}

/// An arm of a claudlet, from its shoulder.
fn arm(hand: f32, side: f32) -> Shape {
    let angle = mix(-0.95, 1.2, hand);
    let out = V(
        0.16 * hand.min(1.),
        side * angle.cos() * 0.2,
        angle.sin() * mix(0.24, 0.36, hand),
    );
    let points = [
        (V(0., -side * 0.06, 0.), 0.085),
        (out * 0.5, 0.083),
        (out, 0.088),
        (out * 1.2, 0.072),
        (out * 1.32, 0.035),
    ];
    bar(&points, 9).color(CORAL)
}

fn held(hold: Hold, place: &Place) -> Shape {
    let mut shape = Shape::default();
    match hold {
        Hold::Nothing => {}
        Hold::Bell(swing) => {
            // It hangs from its handle.
            let place = place.move_by(V(0., 0., 0.4)).pitch(swing);
            let place = place.move_by(V(0., 0., -0.4)).scale(1.15);
            let bell = turned(
                &[
                    (0.0, 0.3),
                    (0.07, 0.29),
                    (0.115, 0.24),
                    (0.135, 0.13),
                    (0.17, 0.04),
                    (0.215, 0.),
                    (0.2, -0.015),
                    (0., 0.03),
                ],
                14,
            );
            shape.add(bell.color(0xF6C445));
            shape.add(turned(&[(0.15, 0.07), (0.168, 0.085), (0.15, 0.1)], 14).color(0xD99A2B));
            shape.add(
                ball(V::all(0.055), 1)
                    .color(0xA86B1F)
                    .at(0., -swing * 0.12, -0.03),
            );
            shape.add(
                turned(&[(0., 0.42), (0.05, 0.4), (0.05, 0.3), (0., 0.28)], 8).color(0x8A5A3C),
            );
            shape = shape.put(&place.move_by(V(0., 0., 0.02)));
        }
        Hold::Log => {
            shape.add(log(0.52, 0.095).put(&place.yaw(FRAC_PI_2)));
        }
        Hold::Book(page) => {
            // The cover is what others see of it.
            let place = place.roll(-1.12);
            for side in [-1., 1.] {
                let half = place.pitch(side * 0.22);
                let cover = block(V(0.34, 0.25, 0.03), 0.008).color(0xB6413F);
                shape.add(cover.at(0., side * 0.128, 0.).put(&half));
                let pages = block(V(0.3, 0.225, 0.035), 0.008).color(0xFFF6E3);
                shape.add(pages.at(0., side * 0.118, 0.022).put(&half));
                for line in 0..4 {
                    let text = block(V(0.014, 0.15, 0.004), 0.).color(0xB9A89A);
                    let at = 0.085 - line as f32 * 0.05;
                    shape.add(text.at(-at, side * 0.12, 0.056).put(&half));
                }
            }
            let star = turned(&[(0., 0.), (0.055, 0.), (0.055, 0.012), (0., 0.012)], 5);
            let star = star
                .color(0xF6C445)
                .put(&place.pitch(-0.22).move_by(V(0., -0.128, -0.014)));
            shape.add(star);
            if page > 0. && page < 1. {
                let turning = place
                    .move_by(V(0., 0., 0.055))
                    .pitch(mix(0.25, PI - 0.25, page));
                let sheet = block(V(0.29, 0.22, 0.006), 0.).color(0xFFFBEF);
                shape.add(sheet.at(0., 0.112, 0.).put(&turning));
            }
        }
    }
    shape
}

/// A piece of wood along X.
pub fn log(long: f32, thick: f32) -> Shape {
    let half = long / 2.;
    let mut shape = bar(&[(V(-half, 0., 0.), thick), (V(half, 0., 0.), thick)], 8)
        .flat()
        .color(0x8B5E3C)
        .uneven(0.18, 3);
    let wood = hex(0xE3B985);
    for face in &mut shape.faces {
        if face.normals[0].0.abs() > 0.9 {
            face.color = wood;
        }
    }
    shape
}

fn dot(pose: &Pose) -> Actor {
    let baby = ease(0.9, 0.5, pose.size);
    let mut shape = Shape::default();
    let radius = 0.37;
    let wide = 1. / pose.tall.sqrt();
    let body = Place::at(pose.at + V(0., 0., radius * pose.size))
        .yaw(pose.facing)
        .scale(pose.size)
        .roll(pose.lean)
        .pitch(pose.sway)
        .stretch(V(wide, wide, pose.tall));
    let round = ball(V::all(radius), 3).color(BLUE);

    shape.add(round.put(&body));
    // A curl on its head.
    let curl: Vec<_> = (0..=10)
        .map(|i| {
            let part = i as f32 / 10.;
            let angle = part * TAU * 0.8;
            let out = 0.1 * (1. - part * 0.55);
            let at = V(
                -angle.sin() * out * 1.1 - part * 0.02,
                pose.sway * 0.1 * part,
                0.335 + 0.11 - angle.cos() * out,
            );
            (at, 0.042 * (1. - part * 0.55))
        })
        .collect();
    shape.add(bar(&curl, 8).color(BLUE).put(&body));

    let happy = pose.smile > 0.9;
    let eyes = mix(1., 1.16, baby);
    let on = |left: f32, up: f32| {
        let place = body.yaw(left).roll(-up);
        place.move_by(V(radius - 0.006, 0., 0.))
    };
    let (gaze, lift) = (pose.look[0] * 0.25, pose.look[1] * 0.25);
    for side in [-1., 1.] {
        let place = on(side * 0.4 + gaze, 0.1 + lift);
        shape.add(eye(&place, pose, [0.062 * eyes, 0.1 * eyes], happy));
        let cheek = ball(V(0.012, 0.055, 0.034), 1).color(0xC79BEA);
        shape.add(cheek.put(&on(side * 0.72 + gaze * 0.7, -0.19 + lift * 0.7)));
        let hand = pose.hands[usize::from(side > 0.)];
        let holds = matches!(pose.hold, Hold::Book(_));
        let at = match holds {
            true => V(0.46, side * 0.29, -0.16),
            false => V(0.16, side * (0.45 - 0.08 * hand), mix(-0.14, 0.36, hand)),
        };
        let palm = ball(V(0.075, 0.07, 0.08), 2).color(BLUE_LIGHT);
        shape.add(palm.put(&body.move_by(at)));
    }
    if pose.smile > 0. && pose.eyes > 0.2 {
        shape.add(smile(0.035, pose.smile).put(&on(gaze, -0.14 + lift)));
    }
    shape.add(held(pose.hold, &body.move_by(V(0.5, 0., -0.17))));
    Actor {
        shape,
        balls: vec![(body.origin(), radius * pose.size)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_sinks_into_the_ground() {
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
                    let faces = act(kind, &pose).shape.faces;
                    let corners = faces.iter().flat_map(|face| face.corners);
                    let lowest = corners.map(|corner| corner.2).fold(f32::MAX, f32::min);
                    assert!(lowest > -0.06, "{kind:?} {lowest}");
                }
            }
        }
    }
}
