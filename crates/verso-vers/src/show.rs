//! What happens in the house. For now, everybody plays what agents will do.

use crate::cast::{Hold, Kind, Pose, act, blink};
use crate::light::{Eye, Lamp, Mood, Stage};
use crate::model::{House, Mesh};
use crate::paint::{Canvas, Painter};
use crate::scene::{Part, Scene};
use crate::space::{Place, V, chance, ease, mix};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// How long one job takes, in seconds.
const JOB: f32 = 20.;
/// After this long, everything begins again.
pub const LOOP: f32 = 120.;

/// Places in the house where something happens.
struct Places {
    fire: V,
    chimney: V,
    pillow: V,
    /// Where those who wait sit, the next one first.
    seats: [V; 2],
}

/// A view of the house, as large as its picture.
pub struct World {
    places: Places,
    stage: Stage,
    canvas: Canvas,
}

impl World {
    /// Takes seconds, as it works out the light. The quick one is ready much
    /// sooner, but rough.
    pub fn new(
        painter: &Painter,
        [width, height]: [usize; 2],
        mood: Mood,
        quick: bool,
    ) -> Result<Self, String> {
        let house = House::read()?;
        let places = Places {
            fire: house.place("at-fire")?,
            chimney: house.place("at-chimney")?,
            pillow: house.place("at-pillow")?,
            seats: [house.place("at-seat-1")?, house.place("at-seat-2")?],
        };
        let mut lamps = vec![Lamp {
            at: house.place("at-lamp")?,
            light: V(0.9, 0.62, 0.34),
        }];
        lamps.extend(house.places("at-bulb").map(|at| Lamp {
            at,
            light: V(0.066, 0.042, 0.021),
        }));
        let faces = house.faces(match mood {
            Mood::Day => "window-day",
            Mood::Evening => "window-evening",
        });
        let [right, up, _] = Eye::axes();
        // As large as fits, with the chimney and its smoke.
        let (mut low, mut high) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        let corners = faces.iter().flat_map(|face| face.corners);
        for p in corners.chain([places.chimney + V(0., 0., 0.9)]) {
            let (x, y) = (p.dot(right), p.dot(up));
            low = (low.0.min(x), low.1.min(y));
            high = (high.0.max(x), high.1.max(y));
        }
        let room = |length: usize| length as f32 * 0.95;
        let scale = (room(width) / (high.0 - low.0)).min(room(height) / (high.1 - low.1));
        let eye = Eye {
            center: right * (low.0.midpoint(high.0)) + up * (low.1.midpoint(high.1)),
            scale,
            size: [width, height],
        };
        let mut stage = Stage::new(&faces, lamps, places.fire, eye, mood, quick);
        let canvas = painter.canvas(&stage);
        (stage.pixels, stage.nears) = Default::default();
        Ok(Self {
            places,
            stage,
            canvas,
        })
    }

    pub fn size(&self) -> [usize; 2] {
        self.stage.eye.size
    }

    /// Draws the world at this time in seconds into a texture of its size, on
    /// a colour of red, green and blue.
    pub fn draw(
        &self,
        painter: &Painter,
        time: f32,
        under: [f32; 3],
        encoder: &mut wgpu::CommandEncoder,
        into: &wgpu::TextureView,
    ) {
        let time = time.rem_euclid(LOOP);
        let scene = play(time, &self.places);
        let (stage, flame) = (&self.stage, flame(time));
        let [red, green, blue] = under;
        let values = [flame, red, green, blue];
        painter.paint(&self.canvas, stage, &scene, values, encoder, into);
    }
}

/// How often something happens that takes this long, and how far it is.
fn every(time: f32, period: f32) -> f32 {
    time.rem_euclid(period)
}

/// From 0 to 1 and back, between these times.
fn bump(time: f32, from: f32, to: f32) -> f32 {
    let part = ((time - from) / (to - from)).clamp(0., 1.);
    (part * PI).sin()
}

/// How bright the fire is. It flares up when wood is thrown in.
fn flame(time: f32) -> f32 {
    let flicker =
        (time * 9.1).sin() * 0.05 + (time * 14.7).sin() * 0.04 + (time * 5.3).sin() * 0.05;
    let at = every(every(time, JOB), 5.) - THROWN;
    let flare = if at > 0. && every(time, JOB) < 15. {
        (-at * 1.6).exp() * 0.6
    } else {
        0.
    };
    1. + flicker + flare
}

/// When in its round of five seconds the log is in the fire.
const THROWN: f32 = 3.1;

struct Stop {
    time: f32,
    at: V,
    /// Where it looks while it stays.
    facing: f32,
}

fn stop(time: f32, x: f32, y: f32, facing: f32) -> Stop {
    Stop {
        time,
        at: V(x, y, 0.),
        facing,
    }
}

/// Where somebody is who goes from one stop to the next: the place, where it
/// faces, and how fast it goes.
fn walk(stops: &[Stop], time: f32) -> (V, f32, f32) {
    let place = |time: f32| {
        let after = stops.partition_point(|stop| stop.time <= time);
        let (Some(from), to) = (stops.get(after.saturating_sub(1)), stops.get(after)) else {
            return (V::default(), 0.);
        };
        let Some(to) = to.filter(|_| after > 0) else {
            return (from.at, from.facing);
        };
        let way = to.at - from.at;
        if way.length() < 0.01 {
            return (from.at, from.facing);
        }
        let part = (time - from.time) / (to.time - from.time);
        (from.at + way * part, way.1.atan2(way.0))
    };
    // Corners are cut, and turning takes a moment.
    let (mut at, mut facing) = (V::default(), V::default());
    const PARTS: i32 = 6;
    for part in -PARTS..=PARTS {
        let (here, angle) = place(time + part as f32 * 0.035);
        at += here;
        facing += V(angle.cos(), angle.sin(), 0.);
    }
    let count = (2 * PARTS + 1) as f32;
    let speed = (place(time + 0.1).0 - place(time - 0.1).0).length() / 0.2;
    (at * (1. / count), facing.1.atan2(facing.0), speed)
}

/// Everything that moves at this time.
fn play(time: f32, places: &Places) -> Scene {
    let mut scene = Scene::default();
    for turn in 0..3 {
        builder(time + turn as f32 * JOB, turn as f32, places, &mut scene);
    }
    family(time, &mut scene);
    ringer(time, &mut scene);
    writer(time, &mut scene);
    readers(time, &mut scene);
    sleeper(time, places, &mut scene);
    fire(time, places, &mut scene);
    smoke(time, places, &mut scene);
    scene
}

fn breath(time: f32, who: f32) -> f32 {
    1. + (time * 2.1 + who * 2.).sin() * 0.018
}

/// Works at the furnace, goes to the end of the queue and moves up in it.
fn builder(time: f32, who: f32, places: &Places, scene: &mut Scene) {
    let round = every(time, JOB * 3.);
    let at_fire = (2.28, 1.72);
    let [next, last] = places.seats;
    let out = FRAC_PI_2;
    let stops = [
        stop(0., at_fire.0, at_fire.1, 0.),
        stop(16.2, at_fire.0, at_fire.1, 0.3),
        stop(17.1, 3.1, 2.95, 0.),
        stop(19.3, 6.5, 2.85, 0.),
        stop(20.1, last.0, 1.45, out),
        stop(20.4, last.0, 1.45, out),
        stop(20.75, last.0, last.1, out),
        stop(37.8, last.0, last.1, out),
        stop(38.7, next.0, next.1, out),
        stop(57.2, next.0, next.1, out),
        stop(57.55, next.0, 1.5, out),
        stop(57.7, next.0, 1.5, out),
        stop(59.3, 2.9, 1.78, 0.),
        stop(59.8, at_fire.0, at_fire.1, 0.),
        stop(60., at_fire.0, at_fire.1, 0.),
    ];
    let (mut at, mut facing, speed) = walk(&stops, round);
    let on_seat = (20.58..57.38).contains(&round);
    let moves_up = (37.8..38.7).contains(&round);
    let jump = bump(round, 20.4, 20.75) * 0.5 + bump(round, 57.2, 57.55) * 0.35;
    // Up to the seat, and down from it.
    at.2 = ease(20.45, 20.7, round) * ease(57.5, 57.25, round) * next.2 + jump;
    let mut pose = Pose {
        tall: breath(time, who),
        eyes: blink(time, who),
        step: time * 11.,
        walks: if on_seat { 0. } else { (speed / 1.2).min(1.) },
        ..Pose::default()
    };
    if moves_up {
        // Three little hops to the side.
        let hop = ((round - 37.8) / 0.9 * PI * 3.).sin().abs();
        at.2 += hop * 0.12;
        pose.tall = 0.94 + hop * 0.1;
        facing = out;
    }
    if on_seat {
        pose.sits = true;
        pose.walks = 0.35 + 0.65 * ease(0.2, 0.8, (time * 0.35 + who).sin());
        pose.step = time * 4.2;
        facing = out;
        // Looks at who works, and at what comes by.
        let glance = ease(0.3, 0.6, (time * 0.55 + who * 2.).sin());
        pose.look = [-0.2 + glance * 1.1, 0.];
        facing += glance * 0.35;
        pose.sway = (time * 1.1 + who).sin() * 0.03;
        // The next one cannot wait.
        if round > 54. {
            pose.tall = 1. + (time * 9.).sin().abs() * 0.05;
            pose.look = [1., 0.1];
            facing = out + 0.5;
            pose.smile = 0.6;
        }
    }
    let squash = bump(round, 20.72, 21.05) + bump(round, 57.5, 57.75);
    pose.tall -= squash * 0.16 - bump(round, 20.45, 20.7) * 0.1;
    if round < 16.2 {
        stoke(round, &mut pose, &mut facing, places.fire, scene);
    }
    // Done!
    for start in [15.05, 15.5] {
        let hop = bump(round, start, start + 0.38);
        if hop > 0. {
            at.2 += hop * 0.32;
            pose.tall = 0.95 + hop * 0.14;
            pose.hands = [hop; 2];
        }
    }
    if (14.9..16.2).contains(&round) {
        pose.smile = 1.;
        facing = PI / 4.;
    }
    if (16.2..20.4).contains(&round) {
        pose.smile = 0.7;
    }
    (pose.at, pose.facing) = (at, facing);
    act(Kind::Claudlet, &pose, scene);
}

/// Takes a log from the pile, turns and throws it into the fire.
fn stoke(round: f32, pose: &mut Pose, facing: &mut f32, fire: V, scene: &mut Scene) {
    let to_pile = -1.9;
    let to_fire = -0.42;
    if round >= 15. {
        return;
    }
    let at = every(round, 5.);
    let turned = ease(0.3, 0.75, at) * ease(1.95, 1.5, at);
    *facing = mix(to_fire, to_pile, turned);
    // Bends down for it, and carries it up.
    pose.lean = bump(at, 0.7, 1.5) * 0.35;
    let carries = (1.1..THROWN - 0.42).contains(&at);
    let throw = bump(at, THROWN - 0.75, THROWN - 0.2);
    pose.lean += (at > THROWN - 0.48) as u32 as f32 * throw * 0.3
        - (at <= THROWN - 0.48) as u32 as f32 * throw * 0.22;
    pose.tall -= bump(at, THROWN - 0.8, THROWN - 0.45) * 0.1;
    pose.hands = [mix(
        0.12,
        0.48,
        ease(0.8, 1.2, at) * ease(THROWN - 0.1, THROWN - 0.3, at),
    ); 2];
    if carries {
        pose.hold = Hold::Log;
        pose.sway = (round * 8.).sin() * 0.03;
    }
    let fly = (at - (THROWN - 0.42)) / 0.42;
    if (0. ..1.).contains(&fly) {
        let from = V(2.68, 1.55, 0.55);
        let mut way = from.towards(fire - V(0., 0.25, 0.2), fly);
        way.2 += (fly * PI).sin() * 0.28;
        let place = Place::at(way).yaw(1.2 - fly).roll(fly * 3.);
        let body = scene.body(vec![(way, 0.12)]);
        scene.put(Some(body), Mesh::Log, place);
    }
    // The flash makes it blink and lean back.
    let flash = bump(at, THROWN, THROWN + 0.9);
    if flash > 0. {
        pose.lean -= flash * 0.18;
        pose.eyes = pose.eyes.min(1. - flash * 0.6);
        pose.smile = 0.8;
    }
    if at > THROWN + 1. {
        pose.look = [0.5 * (round * 1.3).sin(), 0.];
        pose.sway = (round * 3.1).sin() * 0.035;
    }
}

/// One with its subagents, which follow it like ducklings.
fn family(time: f32, scene: &mut Scene) {
    const ROUND: f32 = 30.;
    let way = |time: f32| {
        let stops = [
            stop(0., 4.1, 4.2, 0.9),
            stop(2.5, 4.1, 4.2, 0.9),
            stop(4.6, 5.9, 3.7, 0.),
            stop(6.6, 6.5, 5.6, 0.8),
            stop(8., 5.3, 6.6, 0.8),
            stop(12.5, 5.3, 6.6, 0.8),
            stop(14.3, 3.8, 6.8, 0.),
            stop(16.1, 3.5, 5.3, 0.),
            stop(18.2, 5.1, 4.7, 0.75),
            stop(26.5, 5.1, 4.7, 0.75),
            stop(27.9, 4.1, 4.2, 0.9),
            stop(30., 4.1, 4.2, 0.9),
        ];
        walk(&stops, every(time, ROUND))
    };
    let (at, facing, speed) = way(time);
    let round = every(time, ROUND);
    let walks = (speed / 0.9).min(1.);
    // Counts them, and is glad that all are there.
    let counts = (8.6..11.9).contains(&round);
    let plays = (19.5..25.8).contains(&round);
    let mut pose = Pose {
        at,
        facing,
        tall: breath(time, 7.),
        eyes: blink(time, 7.),
        step: time * 11.,
        walks,
        ..Pose::default()
    };
    if counts {
        pose.look = [((round - 8.6) * 2.).sin(), -0.6];
        pose.lean = 0.1;
        pose.smile = if round > 11. { 1. } else { 0.5 };
    }
    if plays {
        pose.smile = if (22.5..24.).contains(&round) {
            1.
        } else {
            0.6
        };
        pose.sway = (time * 5.).sin() * 0.09;
        pose.hands = [
            0.5 + 0.35 * (time * 5.).sin(),
            0.5 - 0.35 * (time * 5.).sin(),
        ];
        pose.tall = 0.97 + (time * 10.).sin() * 0.03;
    }
    act(Kind::Claudlet, &pose, scene);
    for child in 0..3 {
        let number = child as f32;
        let late = 0.62 + number * 0.44;
        let (_, mut facing, speed) = way(time - late);
        let walks = (speed / 0.9).min(1.);
        // Beside each other when it stops, which takes them a moment.
        let mut at = V::default();
        const PARTS: i32 = 5;
        for part in -PARTS..=PARTS {
            let (behind, facing, speed) = way(time - late + part as f32 * 0.07);
            let still = 1. - (speed / 0.9).min(1.);
            let (sin, cos) = (facing + PI + (number - 1.) * 0.75).sin_cos();
            at += behind + V(cos, sin, 0.) * (0.72 * still);
        }
        at = at * (1. / (2 * PARTS + 1) as f32);
        let circle = ease(19.3, 20.2, round) * ease(25.9, 25., round);
        if circle > 0. {
            let angle = number / 3. * TAU + (round - 19.5) * 1.5;
            let (sin, cos) = angle.sin_cos();
            let around = V(5.1 + cos * 1.12, 4.7 + sin * 1.12, 0.);
            at = at.towards(around, circle);
            // The short way round.
            let turn = (angle + FRAC_PI_2 - facing + PI).rem_euclid(TAU) - PI;
            facing += turn * circle;
        }
        let moves = walks.max(circle);
        // They have to hop to keep up.
        let hop = (time * 10. + number * 1.1).sin().abs();
        at.2 = hop * 0.17 * moves;
        let mut small = Pose {
            at,
            facing,
            size: 0.43,
            tall: breath(time * 1.5, number) + (hop - 0.5) * 0.2 * moves,
            eyes: blink(time, number + 11.),
            step: time * 17. + number,
            walks: moves,
            smile: 0.5 * moves,
            hands: [0.5 * hop * moves; 2],
            ..Pose::default()
        };
        if counts {
            small.look = [0., 0.9];
            // Each one says "here".
            let turn = bump(round, 9. + number * 0.7, 9.4 + number * 0.7);
            small.at.2 += turn * 0.22;
            small.hands = [turn; 2];
            small.facing = PI / 4. + (number - 1.) * 0.2;
        }
        act(Kind::Claudlet, &small, scene);
    }
}

/// Needs an answer, and holds up its bell until there is one.
fn ringer(time: f32, scene: &mut Scene) {
    let at = every(time, 6.);
    let ring = if at < 1.1 {
        (at * 24.).sin() * ease(1.1, 0.3, at)
    } else {
        0.
    };
    let hop = bump(at, 0., 0.35) + bump(at, 0.4, 0.75) * 0.7;
    let pose = Pose {
        at: V(7.05, 4.55, hop * 0.13),
        facing: PI / 4. + 0.05,
        tall: breath(time, 3.) + hop * 0.06,
        hands: [0.97, 0.1],
        hold: Hold::Bell(ring * 0.5),
        eyes: blink(time, 3.),
        look: [0., 0.35],
        sway: ring * 0.05,
        smile: 0.35,
        ..Pose::default()
    };
    act(Kind::Claudlet, &pose, scene);
}

/// Writes at the desk. Stops now and then to read what it wrote.
fn writer(time: f32, scene: &mut Scene) {
    let at = every(time, 10.);
    let types = ease(0., 0.3, at) * ease(7.2, 6.9, at);
    let beat = time * 15.;
    let thinks = ease(7.3, 7.8, at) * ease(10., 9.6, at);
    let pose = Pose {
        at: V(1.05, 6.3, 0.42),
        facing: mix(0.3, 0.62, thinks),
        tall: breath(time, 4.) + (beat * 2.).sin().abs() * 0.015 * types,
        sits: true,
        walks: 0.2,
        step: time * 3.,
        hands: [
            0.42 + beat.sin() * 0.1 * types,
            mix(0.42 - beat.sin() * 0.1 * types, 0.72, thinks),
        ],
        lean: 0.1 * types,
        sway: thinks * 0.12,
        look: [((at * 1.1).fract() - 0.5) * types, mix(-0.35, 0.7, thinks)],
        eyes: blink(time, 4.),
        smile: 0.3,
        ..Pose::default()
    };
    act(Kind::Claudlet, &pose, scene);
}

/// A dot with a book, and a small one that wants to see it too.
fn readers(time: f32, scene: &mut Scene) {
    let at = every(time, 6.);
    let float = (time * 1.6).sin() * 0.06;
    let page = ((at - 4.6) / 0.7).clamp(0., 1.);
    // Once per loop it finds something good.
    let wow = bump(every(time, 24.), 19.2, 21.2).min(0.6) / 0.6;
    let pose = Pose {
        at: V(1.75, 3.75, 0.3 + float + wow * 0.18),
        facing: 0.42,
        // The book is heavy.
        tall: 0.95 + (time * 1.6 - 0.8).sin() * 0.03 + wow * 0.1,
        hold: Hold::Book(page),
        look: [0.6 - (at * 0.85).fract() * 1.2, mix(-0.75, 0.5, wow)],
        eyes: blink(time, 5.) * mix(0.82, 1.12, wow),
        lean: 0.12 - wow * 0.15,
        smile: 0.4 * wow,
        ..Pose::default()
    };
    act(Kind::Dot, &pose, scene);
    let float = (time * 2.7).sin() * 0.07;
    let peeks = ease(0.1, 0.5, (time * 0.5).sin());
    let small = Pose {
        at: V(2.15, 4.62 - peeks * 0.12, 0.28 + float + peeks * 0.3),
        facing: mix(0.5, -0.5, peeks),
        size: 0.44,
        tall: 1. + (time * 2.7 - 0.8).sin() * 0.05,
        look: [-0.5 * peeks, 0.2 - peeks * 0.5],
        eyes: blink(time, 6.),
        smile: 0.5,
        hands: [0.2 + peeks * 0.4; 2],
        ..Pose::default()
    };
    act(Kind::Dot, &small, scene);
}

/// Has reached a limit, and sleeps until it is over.
fn sleeper(time: f32, places: &Places, scene: &mut Scene) {
    let breath = (time * 1.25).sin();
    let pose = Pose {
        at: places.pillow + V(0., 0.14, 0.02),
        facing: FRAC_PI_2 - 0.35,
        lean: -0.5,
        sway: 0.1,
        tall: 0.95 + breath * 0.035,
        eyes: 0.,
        ..Pose::default()
    };
    let who = act(Kind::Dot, &pose, scene);
    scene.bodies[who].push((V(0.78, 1.5, 0.5), 0.45));
    // It lies over them, and moves with their breath.
    let blanket = Place::at(V(0.78, 1.25, 0.47)).stretch(V(1., 1., 1. + breath * 0.08));
    scene.put(Some(who), Mesh::Blanket, blanket);
    for index in 0..3 {
        let age = every(time + index as f32 * 1.6, 4.8) / 4.8;
        let size = ease(0., 0.15, age) * ease(1., 0.75, age) * mix(0.15, 0.32, age);
        if size < 0.01 {
            continue;
        }
        let at = V(0.95 + (age * 7.).sin() * 0.09, 0.95, 1.25 + age * 1.5);
        let place = Place::at(at)
            .yaw(-PI / 4.)
            .stretch(V(-size, size, size))
            .roll((age * 6.).sin() * 0.2);
        scene.put(None, Mesh::Letter, place);
    }
}

fn fire(time: f32, places: &Places, scene: &mut Scene) {
    let strong = flame(time).min(1.45);
    for (index, (x, y, wide, tall, mesh)) in [
        (-0.2, 0.66, 0.17, 0.42, Mesh::Flame),
        (0.22, 0.64, 0.16, 0.38, Mesh::Flame),
        (0.02, 0.62, 0.23, 0.6, Mesh::Flame),
        (-0.08, 0.74, 0.14, 0.4, Mesh::FlameInner),
        (0.12, 0.75, 0.12, 0.32, Mesh::FlameInner),
        (0.02, 0.8, 0.085, 0.22, Mesh::FlameCore),
    ]
    .into_iter()
    .enumerate()
    {
        let beat = time * (6.5 + index as f32 * 0.8) + index as f32 * 2.;
        let tall = tall * (0.8 + 0.18 * beat.sin() + 0.1 * (beat * 1.7).sin()) * strong;
        let place = Place::at(V(places.fire.0 + x, y, 0.26));
        scene.parts.push(Part {
            mesh,
            place: place.stretch(V(wide, wide, tall)),
            body: None,
            bend: [beat * 0.8, 0.55],
        });
    }
    // Sparks.
    for index in 0..7 {
        let way = time * 0.8 + index as f32 * 0.37;
        let age = every(way, 1.);
        let side = chance(index * 13 + way as u32) - 0.5;
        let sway = (age * 9. + index as f32).sin() * 0.05;
        let at = V(
            places.fire.0 + side * 0.6 + sway,
            0.85 + age * 0.35,
            0.4 + age * 0.95,
        );
        let size = 0.022 * (1. - age);
        scene.put(None, Mesh::Spark, Place::at(at).scale(size));
    }
}

fn smoke(time: f32, places: &Places, scene: &mut Scene) {
    for index in 0..5 {
        let age = every(time + index as f32 * 1.1, 5.5) / 5.5;
        let size = 0.3 * ease(0., 0.45, age) * ease(1., 0.55, age) + 0.02;
        if size < 0.05 {
            continue;
        }
        let drift = V(
            -age * age * 0.5,
            age * 0.25 + (age * 5. + index as f32).sin() * 0.08,
            age * 1.25 + 0.05,
        );
        // Each one is turned, so that they look different.
        let place = Place::at(places.chimney + drift).yaw(index as f32 * 2.4);
        scene.put(None, Mesh::Puff, place.scale(size));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::Surface;

    #[test]
    fn it_can_be_drawn_at_any_size_and_time() {
        // Needs something that draws, if only the processor.
        let Ok(surface) = Surface::new() else {
            return;
        };
        let painter = Painter::new(surface.device(), surface.queue(), Surface::FORMAT).unwrap();
        for [width, height] in [[1, 1], [90, 20], [60, 80]] {
            let size = [width, height];
            let world = World::new(&painter, size, Mood::Evening, height == 20).unwrap();
            let mut seen = Vec::new();
            for time in [0., 3., 1e6] {
                let picture = surface.picture(size, |encoder, view| {
                    world.draw(&painter, time, [0., 1., 0.], encoder, view);
                });
                let picture = picture.unwrap();
                assert_eq!(picture.len(), width * height * 4);
                seen.push(picture);
            }
            if width > 1 {
                // There is a house, on the right colour, and somebody moves.
                assert_eq!(seen[0][..4], [0, 255, 0, 255]);
                assert!(seen[0].as_chunks().0.iter().any(|p| *p != [0, 255, 0, 255]));
                assert!(seen[0] != seen[1]);
            }
        }
    }

    #[test]
    fn nobody_jumps_from_one_place_to_another() {
        let places_in_house = Places {
            fire: V(3.5, 0.95, 0.62),
            chimney: V::default(),
            pillow: V::default(),
            seats: [V(5.55, 0.78, 0.46), V(6.65, 0.78, 0.46)],
        };
        let places = |time: f32| {
            let mut scene = Scene::default();
            for turn in 0..3 {
                let (time, who) = (time + turn as f32 * JOB, turn as f32);
                builder(time, who, &places_in_house, &mut scene);
            }
            family(time, &mut scene);
            scene.bodies.retain(|body| body.len() == 3);
            scene
                .bodies
                .iter()
                .map(|body| body[0].0)
                .collect::<Vec<_>>()
        };
        const STEP: f32 = 1. / 20.;
        // Both begin again after this.
        const ROUND: f32 = JOB * 3.;
        let mut before = places(0.);
        let builders = |places: &[V]| {
            let pairs = [(0, 1), (1, 2), (2, 0)];
            let apart = pairs.map(|(a, b)| {
                let way = places[a] - places[b];
                V(way.0, way.1, 0.).length()
            });
            apart.into_iter().fold(f32::MAX, f32::min)
        };
        for frame in 1..=(ROUND / STEP) as u32 {
            let time = frame as f32 * STEP;
            let now = places(time.rem_euclid(ROUND));
            assert_eq!(before.len(), now.len());
            for (who, (a, b)) in before.iter().zip(&now).enumerate() {
                let far = (*b - *a).length();
                assert!(far < 0.4, "{who} goes {far} at {time}");
            }
            assert!(builders(&now) > 0.7, "two meet at {time}");
            before = now;
        }
    }
}
