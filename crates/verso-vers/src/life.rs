//! What happens in the houses. Everybody does there what their chat does.

use crate::cast::{Hold, Kind, Look, Pose, act, blink};
use crate::model::Mesh;
use crate::room::{Room, Spot, Tile};
use crate::scene::{Part, Scene};
use crate::space::{Place, V, chance, ease, mix};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::f32::consts::{PI, TAU};

/// The place where the work is done.
pub const HOUSE: &str = "house";
/// Towards who looks at the picture.
const VIEWER: f32 = PI / 4.;
/// Short steps do not send anybody across the room.
const PATIENCE: f32 = 1.2;
/// After such a pause, everybody is where they have to be by now.
const MISSED: f32 = 1.5;

/// What a chat does, as far as Verso knows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Doing {
    /// Between two turns.
    #[default]
    Idle,
    Think,
    /// Reads or searches.
    Read,
    Edit,
    /// Runs something that is not in the queue.
    Command,
    Write,
    /// Waits for its subagents.
    Watch,
    /// Its command from the queue runs.
    Tend,
    /// Waits in the queue, and how many are before it.
    Queue(usize),
    /// Needs an answer.
    Ask,
    /// Stopped with something to say.
    News,
    Failed,
    /// Makes its context smaller.
    Pack,
    /// Has reached a limit.
    Rest,
    Unknown,
}

/// Somebody who is to be seen: a chat, a subagent, or a command that nobody
/// but the reader runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Guest {
    pub id: u64,
    pub kind: Kind,
    /// Who it works for. Those are small.
    pub parent: Option<u64>,
    pub doing: Doing,
}

/// What there is to know from outside.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub guests: Vec<Guest>,
    /// Whether something from the queue runs, here or in another Verso.
    pub burns: bool,
}

/// What somebody is after.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goal {
    /// One of the spots of the room.
    Spot(usize),
    Floor(Tile),
}

/// How somebody passes the time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pastime {
    Look,
    Sit,
    Dance,
    Spot,
}

struct Resident {
    guest: Guest,
    place: String,
    at: V,
    facing: f32,
    goal: Goal,
    way: Vec<V>,
    /// From where it jumps, and when it began.
    jump: Option<(V, f32)>,
    /// Whether it is where it wants to be, and since when.
    there: Option<f32>,
    /// What it will do next, and since when that is known.
    next: (Doing, f32),
    pose: Pose,
    steps: f32,
    speed: f32,
    /// When it came, and when it last finished something.
    came: f32,
    glad: f32,
    pastime: Pastime,
    /// When it looks for something else to do.
    bored: f32,
    /// How often that happened.
    turns: u32,
}

/// Where somebody was drawn, to find them with the mouse.
#[derive(Clone, Debug)]
pub struct Seen {
    pub id: u64,
    pub middle: V,
    pub radius: f32,
}

#[derive(Default)]
pub struct Life {
    residents: Vec<Resident>,
    time: f32,
    /// How much the fire burns, from embers at 0.
    fire: f32,
}

fn every(time: f32, period: f32) -> f32 {
    time.rem_euclid(period)
}

/// From 0 to 1 and back, between these times.
fn bump(time: f32, from: f32, to: f32) -> f32 {
    let part = ((time - from) / (to - from)).clamp(0., 1.);
    (part * PI).sin()
}

/// When in its round of five seconds the log is in the fire.
const THROWN: f32 = 3.1;
const ROUND: f32 = 5.;

/// Another number for everybody, to do things at different times.
fn own(id: u64) -> f32 {
    chance(id as u32 ^ (id >> 32) as u32) * 50.
}

impl Resident {
    fn new(guest: Guest, room: &Room, time: f32) -> Self {
        Self {
            place: HOUSE.into(),
            at: room.middle(room.door),
            facing: PI + VIEWER,
            goal: Goal::Floor(room.door),
            way: Vec::new(),
            jump: None,
            there: None,
            next: (guest.doing, time),
            pose: Pose::default(),
            steps: 0.,
            speed: 0.,
            came: time,
            glad: f32::MIN,
            pastime: Pastime::Look,
            bored: 0.,
            turns: 0,
            guest,
        }
    }

    fn is_small(&self) -> bool {
        self.guest.parent.is_some()
    }

    fn size(&self) -> f32 {
        if self.is_small() { 0.45 } else { 1. }
    }

    fn spot<'a>(&self, room: &'a Room) -> Option<&'a Spot> {
        match self.goal {
            Goal::Spot(index) => room.spots.get(index),
            Goal::Floor(_) => None,
        }
    }
}

/// What to look for in a room, the best first.
fn spots_for(doing: Doing) -> &'static [&'static str] {
    match doing {
        Doing::Think => &["think", "write"],
        Doing::Read => &["read"],
        Doing::Edit => &["edit"],
        Doing::Command => &["command"],
        Doing::Write => &["write", "think"],
        Doing::Tend => &["tend"],
        Doing::Rest => &["rest"],
        Doing::Idle => &["idle"],
        _ => &[],
    }
}

impl Life {
    /// Goes on to this time in seconds.
    pub fn go_on(&mut self, time: f32, live: &Live, rooms: &BTreeMap<String, Room>) {
        let Some(house) = rooms.get(HOUSE) else {
            return;
        };
        let passed = time - self.time;
        let missed = !(0. ..MISSED).contains(&passed);
        let passed = if missed { 0. } else { passed };
        self.time = time;
        self.meet(live, house);
        // Who is here first chooses first.
        for index in 0..self.residents.len() {
            self.decide(index, rooms);
        }
        for one in &mut self.residents {
            let Some(room) = rooms.get(&one.place) else {
                continue;
            };
            if missed {
                one.arrive(room, time);
            } else {
                one.walk(room, time, passed);
            }
        }
        self.face_others();
        let wanted = if live.burns { 1. } else { 0. };
        self.fire = match missed {
            true => wanted,
            false => mix(wanted, self.fire, (-passed * 1.5).exp()),
        };
        for one in &mut self.residents {
            let room = rooms.get(&one.place);
            one.change_pose(time, if missed { 10. } else { passed }, room);
        }
    }

    /// Takes in who came, who left and what they do.
    fn meet(&mut self, live: &Live, house: &Room) {
        let now: HashMap<u64, &Guest> = live.guests.iter().map(|g| (g.id, g)).collect();
        self.residents.retain(|one| now.contains_key(&one.guest.id));
        let time = self.time;
        for one in &mut self.residents {
            let guest = now[&one.guest.id];
            (one.guest.kind, one.guest.parent) = (guest.kind, guest.parent);
            if one.next.0 != guest.doing {
                one.next = (guest.doing, time);
            }
            let calm = [
                Doing::Think,
                Doing::Read,
                Doing::Edit,
                Doing::Command,
                Doing::Write,
            ];
            let can_wait = calm.contains(&one.guest.doing) && calm.contains(&guest.doing);
            if one.guest.doing != guest.doing && (!can_wait || time - one.next.1 > PATIENCE) {
                if one.guest.doing == Doing::Tend && guest.doing != Doing::Failed {
                    one.glad = time;
                }
                one.guest.doing = guest.doing;
                one.there = None;
                one.bored = 0.;
            }
        }
        let known: HashSet<u64> = self.residents.iter().map(|one| one.guest.id).collect();
        let new = live
            .guests
            .iter()
            .filter(|guest| !known.contains(&guest.id));
        for guest in new {
            self.residents
                .push(Resident::new(guest.clone(), house, time));
        }
        // In the order of the chats, parents before their children.
        let order: HashMap<u64, usize> = live.guests.iter().map(|g| g.id).zip(0..).collect();
        self.residents.sort_by_key(|one| order[&one.guest.id]);
    }

    /// Chooses where somebody goes.
    fn decide(&mut self, index: usize, rooms: &BTreeMap<String, Room>) {
        let one = &self.residents[index];
        let time = self.time;
        let (id, doing) = (one.guest.id, one.guest.doing);
        let is_bored = doing == Doing::Idle && time >= one.bored;
        let mut place = one.place.clone();
        if doing != Doing::Idle {
            // Work is at the house, and calls at once.
            place = HOUSE.into();
        } else if is_bored && one.turns % 3 == 2 && !one.is_small() {
            // A visit to another building.
            let all: Vec<_> = rooms.keys().collect();
            let pick = chance(id as u32 ^ one.turns.wrapping_mul(77)) * all.len() as f32;
            place.clone_from(all[(pick as usize).min(all.len() - 1)]);
        }
        let Some(room) = rooms.get(&place) else {
            return;
        };
        if let Some(parent) = one.guest.parent {
            let parent = self.residents.iter().find(|other| other.guest.id == parent);
            place = parent.map_or(place, |parent| parent.place.clone());
        }
        let others = self.residents.iter().enumerate();
        let others = others.filter(|(i, other)| *i != index && other.place == place);
        let goals: Vec<Goal> = others.map(|(_, other)| other.goal).collect();
        let Some(goal) = self.goal(index, room, &goals, is_bored) else {
            return;
        };
        let one = &mut self.residents[index];
        if is_bored {
            one.turns += 1;
            one.bored = time + 7. + chance(id as u32 ^ one.turns) * 12.;
            one.there = one.there.map(|_| time);
            let dice = chance((id as u32).wrapping_mul(31) ^ one.turns);
            one.pastime = match goal {
                Goal::Spot(_) => Pastime::Spot,
                _ if dice < 0.45 => Pastime::Look,
                _ if dice < 0.85 => Pastime::Sit,
                _ => Pastime::Dance,
            };
        }
        if one.place != place {
            one.place.clone_from(&place);
            one.at = room.middle(room.door);
            (one.there, one.jump) = (None, None);
            one.goal = Goal::Floor(room.door);
            one.way.clear();
        }
        if one.goal != goal {
            one.goal = goal;
            one.there = None;
            one.set_out(room, time);
        }
    }

    fn goal(&self, index: usize, room: &Room, taken: &[Goal], is_bored: bool) -> Option<Goal> {
        let one = &self.residents[index];
        let doing = one.guest.doing;
        let reserved: HashSet<Tile> = taken
            .iter()
            .filter_map(|goal| match goal {
                Goal::Floor(tile) => Some(*tile),
                Goal::Spot(index) => room.spots.get(*index).map(|spot| spot.from),
            })
            .collect();
        // Two tiles apart, as everybody is wider than one.
        let apart = |tile: Tile, least: i32| {
            reserved.iter().all(|other| {
                let far = (other[0] - tile[0]).abs().max((other[1] - tile[1]).abs());
                far >= least
            })
        };
        let is_open = |tile: Tile| room.is_free(tile) && room.is_inside(tile) && apart(tile, 2);
        let is_wide = |tile: Tile| is_open(tile) && apart(tile, 3);
        let keep = |is_good: bool| match one.goal {
            Goal::Floor(tile) => (is_good && is_open(tile)).then_some(one.goal),
            Goal::Spot(_) => None,
        };
        let floor = |at: V| {
            let near = room.nearest(at, 5, is_wide);
            let near = near.or_else(|| room.nearest(at, 8, is_open));
            let near =
                near.or_else(|| room.nearest(at, 16, |tile| room.is_free(tile) && apart(tile, 1)));
            near.map(Goal::Floor)
        };
        let close = |at: V, most: f32| match one.goal {
            Goal::Floor(tile) => (room.middle(tile) - at).length() < most,
            Goal::Spot(_) => false,
        };
        if let Some(parent) = one.guest.parent {
            // Small ones stay around who they work for.
            let parent = self
                .residents
                .iter()
                .find(|other| other.guest.id == parent)?;
            let at = match parent.spot(room) {
                Some(spot) => room.middle(spot.from),
                None => match parent.goal {
                    Goal::Floor(tile) => room.middle(tile),
                    Goal::Spot(_) => parent.at,
                },
            };
            let free = |tile: Tile| room.is_free(tile) && apart(tile, 1);
            if let Goal::Floor(tile) = one.goal
                && close(at, 1.5)
                && free(tile)
            {
                return Some(one.goal);
            }
            // In front of it rather than behind.
            return room.nearest(at + V(0.3, 0.3, 0.), 6, free).map(Goal::Floor);
        }
        let front = [0, 1].map(|axis| room.info.tiles[axis] as f32 / 2. - 0.9);
        match doing {
            Doing::Queue(before) => {
                let seats: Vec<_> = (0..room.spots.len())
                    .filter(|&i| room.spots[i].what == "queue")
                    .collect();
                if let Some(&seat) = seats.get(before) {
                    return Some(Goal::Spot(seat));
                }
                let line = seats.last().map(|&seat| &room.spots[seat]);
                let at = line.map_or(room.middle(room.door), |spot| room.middle(spot.from));
                let behind = before.saturating_sub(seats.len()) as f32;
                let at = at + V(0., 0.8 + behind * 0.9, 0.);
                return keep(close(at, 0.6)).or_else(|| floor(at));
            }
            Doing::Ask | Doing::News | Doing::Failed => {
                let at = V(front[0], front[1], 0.);
                return keep(close(at, 3.)).or_else(|| floor(at));
            }
            Doing::Watch | Doing::Pack | Doing::Unknown => {
                let at = V(front[0] - 2.5, front[1] - 1., 0.);
                return keep(true).or_else(|| floor(at));
            }
            _ => {}
        }
        if doing == Doing::Idle {
            if !is_bored {
                return Some(one.goal);
            }
            let seed = (one.guest.id as u32).wrapping_mul(7919) ^ one.turns.wrapping_mul(104_729);
            let free: Vec<_> = (0..room.spots.len())
                .filter(|&i| room.spots[i].what == "idle" && !taken.contains(&Goal::Spot(i)))
                .collect();
            if chance(seed) < 0.55 && !free.is_empty() && !one.is_small() {
                let pick = (chance(seed ^ 5) * free.len() as f32) as usize;
                return Some(Goal::Spot(free[pick.min(free.len() - 1)]));
            }
            let [wide, deep] = room.info.tiles.map(|tiles| tiles as f32 / 2.);
            let at = V(wide * chance(seed ^ 1), deep * chance(seed ^ 2), 0.);
            return floor(at);
        }
        let names = spots_for(doing);
        let is_free = |goal: &Goal| !taken.contains(goal);
        if let Goal::Spot(index) = one.goal
            && is_free(&one.goal)
            && room
                .spots
                .get(index)
                .is_some_and(|spot| names.contains(&&*spot.what))
        {
            return Some(one.goal);
        }
        for name in names {
            let mut all = (0..room.spots.len()).filter(|&i| room.spots[i].what == *name);
            if let Some(index) = all.find(|&i| is_free(&Goal::Spot(i))) {
                return Some(Goal::Spot(index));
            }
        }
        // All taken: on the floor beside it.
        let beside = room.spots.iter().find(|spot| names.contains(&&*spot.what));
        let at = beside.map_or(V(4., 4., 0.), |spot| room.middle(spot.from));
        keep(close(at, 2.8)).or_else(|| floor(at))
    }

    /// Who waits for small ones looks at them, and they look back.
    fn face_others(&mut self) {
        let at: HashMap<u64, V> = self.residents.iter().map(|o| (o.guest.id, o.at)).collect();
        let mut children: HashMap<u64, Vec<V>> = HashMap::new();
        for one in &self.residents {
            if let Some(parent) = one.guest.parent {
                children.entry(parent).or_default().push(one.at);
            }
        }
        for one in self.residents.iter_mut().filter(|one| one.there.is_some()) {
            let other = match one.guest.parent {
                Some(parent) if one.guest.doing == Doing::Think => at.get(&parent).copied(),
                _ if one.guest.doing == Doing::Watch => children.get(&one.guest.id).map(|all| {
                    let sum = all.iter().fold(V::default(), |sum, at| sum + *at);
                    sum * (1. / all.len() as f32)
                }),
                _ => None,
            };
            if let Some(other) = other {
                let way = other - one.at;
                one.facing = way.1.atan2(way.0);
            }
        }
    }

    /// How bright the fire is now.
    pub fn flame(&self, place: &str) -> f32 {
        let time = self.time;
        let flicker =
            (time * 9.1).sin() * 0.05 + (time * 14.7).sin() * 0.04 + (time * 5.3).sin() * 0.05;
        // It flares up when wood is thrown in.
        let flare = self.tends(place).map_or(0., |one| {
            let at = every(time - one.there.unwrap_or(time), ROUND) - THROWN;
            if at > 0. { (-at * 1.6).exp() * 0.6 } else { 0. }
        });
        mix(0.22, 1., self.fire) * (1. + flicker) + flare
    }

    fn tends(&self, place: &str) -> Option<&Resident> {
        let mut all = self.residents.iter();
        all.find(|one| {
            let tends = one.guest.doing == Doing::Tend && one.there.is_some();
            tends && one.place == place && one.guest.kind != Kind::Parcel
        })
    }

    /// How many are in each place.
    pub fn count(&self, place: &str) -> usize {
        let here = self.residents.iter().filter(|one| one.place == place);
        here.filter(|one| !one.is_small()).count()
    }

    /// Everything that moves in a place, and who is where. `looks` says what
    /// each kind wears.
    pub fn play(&self, place: &str, room: &Room, looks: &[Look; 3]) -> (Scene, Vec<Seen>) {
        let mut scene = Scene::default();
        let mut seen = Vec::new();
        let time = self.time;
        for one in self.residents.iter().filter(|one| one.place == place) {
            let mut pose = one.pose;
            pose.size *= ease(0., 0.35, time - one.came + 0.02).max(0.05);
            let who = act(
                one.guest.kind,
                &pose,
                &looks[one.guest.kind as usize],
                &mut scene,
            );
            let balls = &scene.bodies[who];
            let (middle, radius) = balls[0];
            seen.push(Seen {
                id: one.guest.id,
                middle,
                radius: radius * 1.35,
            });
            if one.there.is_some() {
                self.add_things(one, who, room, &mut scene);
            }
        }
        for mark in &room.marks {
            match &*mark.name {
                "fire" => {
                    let fire = Place::at(mark.at).yaw(mark.facing);
                    self.add_fire(&fire, place, &mut scene);
                }
                "smoke" => self.add_smoke(mark.at, &mut scene),
                _ => {}
            }
        }
        (scene, seen)
    }

    /// What belongs to what somebody does.
    fn add_things(&self, one: &Resident, who: usize, room: &Room, scene: &mut Scene) {
        let time = self.time + own(one.guest.id);
        match one.guest.doing {
            Doing::Rest => {
                let blanket = room.marks.iter().filter(|mark| mark.name == "blanket");
                let near = blanket.min_by(|a, b| {
                    let far = |at: V| (at - one.at).length();
                    far(a.at).total_cmp(&far(b.at))
                });
                if let Some(mark) = near.filter(|_| one.spot(room).is_some()) {
                    let breath = (time * 1.25).sin();
                    let place = Place::at(mark.at).yaw(mark.facing);
                    let place = place.stretch(V(1., 1., 1. + breath * 0.08));
                    scene.put(Some(who), Mesh::Blanket, place);
                    scene.bodies[who].push((place.point(V(0., 0.25, 0.03)), 0.45));
                }
                for index in 0..3 {
                    let age = every(time + index as f32 * 1.6, 4.8) / 4.8;
                    let size = ease(0., 0.15, age) * ease(1., 0.75, age) * mix(0.15, 0.32, age);
                    let up = V((age * 7.).sin() * 0.09 + 0.17, 0.23, 0.75 + age * 1.5);
                    let place = facing_viewer(one.at + up, size);
                    scene.put(None, Mesh::Letter, place.roll((age * 6.).sin() * 0.2));
                }
            }
            Doing::Unknown => {
                let up = V(0., 0., 1.15 + (time * 2.).sin() * 0.05);
                scene.put(None, Mesh::Badge, facing_viewer(one.at + up, 0.3));
            }
            Doing::Tend if one.guest.kind != Kind::Parcel => {
                let at = every(self.time - one.there.unwrap_or(self.time), ROUND);
                let fly = (at - (THROWN - 0.42)) / 0.42;
                let fire = room.marks.iter().find(|mark| mark.name == "fire");
                if let Some(fire) = fire.filter(|_| (0. ..1.).contains(&fly)) {
                    let (sin, cos) = one.pose.facing.sin_cos();
                    let from = one.at + V(cos, sin, 0.) * 0.45 + V(0., 0., 0.55);
                    let mut way = from.towards(fire.at - V(0., 0., 0.2), fly);
                    way.2 += (fly * PI).sin() * 0.28;
                    let body = scene.body(vec![(way, 0.12)]);
                    let place = Place::at(way).yaw(1.2 - fly).roll(fly * 3.);
                    scene.put(Some(body), Mesh::Log, place);
                }
            }
            _ => {}
        }
    }

    fn add_fire(&self, fire: &Place, place: &str, scene: &mut Scene) {
        let (time, strong) = (self.time, self.flame(place).min(1.45));
        for (index, (x, y, wide, tall, mesh)) in [
            (-0.2, -0.29, 0.17, 0.42, Mesh::Flame),
            (0.22, -0.31, 0.16, 0.38, Mesh::Flame),
            (0.02, -0.33, 0.23, 0.6, Mesh::Flame),
            (-0.08, -0.21, 0.14, 0.4, Mesh::FlameInner),
            (0.12, -0.2, 0.12, 0.32, Mesh::FlameInner),
            (0.02, -0.15, 0.085, 0.22, Mesh::FlameCore),
        ]
        .into_iter()
        .enumerate()
        {
            let beat = time * (6.5 + index as f32 * 0.8) + index as f32 * 2.;
            let tall = tall * (0.8 + 0.18 * beat.sin() + 0.1 * (beat * 1.7).sin()) * strong;
            let wide = wide * (0.5 + 0.5 * strong.min(1.));
            let at = fire.move_by(V(x, y, -0.36));
            scene.parts.push(Part {
                mesh: mesh as usize,
                place: at.stretch(V(wide, wide, tall)),
                body: None,
                bend: [beat * 0.8, 0.55],
            });
        }
        let sparks = (7. * self.fire) as u32;
        for index in 0..sparks {
            let way = time * 0.8 + index as f32 * 0.37;
            let age = every(way, 1.);
            let side = chance(index * 13 + way as u32) - 0.5;
            let sway = (age * 9. + index as f32).sin() * 0.05;
            let at = V(side * 0.6 + sway, -0.1 + age * 0.35, age * 0.95 - 0.22);
            let size = 0.022 * (1. - age);
            scene.put(None, Mesh::Spark, fire.move_by(at).scale(size));
        }
    }

    fn add_smoke(&self, chimney: V, scene: &mut Scene) {
        for index in 0..5 {
            let age = every(self.time + index as f32 * 1.1, 5.5) / 5.5;
            let size = 0.3 * ease(0., 0.45, age) * ease(1., 0.55, age) + 0.02;
            let size = size * mix(0.45, 1., self.fire);
            if size < 0.05 {
                continue;
            }
            let drift = V(
                -age * age * 0.5,
                age * 0.25 + (age * 5. + index as f32).sin() * 0.08,
                age * 1.25 + 0.05,
            );
            // Each one is turned, so that they look different.
            let place = Place::at(chimney + drift).yaw(index as f32 * 2.4);
            scene.put(None, Mesh::Puff, place.scale(size));
        }
    }
}

/// Something flat that is made to be seen from the front.
fn facing_viewer(at: V, size: f32) -> Place {
    Place::at(at).yaw(-PI / 4.).stretch(V(-size, size, size))
}

impl Resident {
    /// Begins to go where it wants to be.
    fn set_out(&mut self, room: &Room, time: f32) {
        let to = match self.goal {
            Goal::Floor(tile) => tile,
            Goal::Spot(index) => match room.spots.get(index) {
                Some(spot) => spot.from,
                None => return,
            },
        };
        let floor = self.at.2.min(0.05);
        if self.at.2 > 0.2 {
            // Down from a seat first.
            self.jump = Some((self.at, time));
        }
        let from = V(self.at.0, self.at.1, floor);
        self.way = room.way(from, to);
    }

    /// Is where it wants to be at once.
    fn arrive(&mut self, room: &Room, time: f32) {
        let (at, facing) = self.end(room);
        (self.at, self.facing) = (at, facing);
        self.way.clear();
        self.jump = None;
        // Everybody is at another point of what they do.
        self.there = Some(time - own(self.guest.id));
        self.came = time - 1.;
        self.glad = f32::MIN;
    }

    fn end(&self, room: &Room) -> (V, f32) {
        match (self.goal, self.spot(room)) {
            (_, Some(spot)) => (spot.at, spot.facing),
            (Goal::Floor(tile), _) => (room.middle(tile), self.stand_facing()),
            _ => (self.at, self.facing),
        }
    }

    /// Where it looks when it stands on the floor.
    fn stand_facing(&self) -> f32 {
        VIEWER + (chance(self.guest.id as u32 ^ self.turns) - 0.5) * 0.9
    }

    fn walk(&mut self, room: &Room, time: f32, passed: f32) {
        self.speed = 0.;
        if let Some((from, began)) = self.jump {
            const LONG: f32 = 0.35;
            let part = ((time - began) / LONG).clamp(0., 1.);
            let is_up = self.way.is_empty();
            let to = match self.way.first() {
                // Not further than one can jump.
                Some(next) => {
                    let way = *next - from;
                    let flat = V(way.0, way.1, 0.);
                    let to = from + flat.unit() * flat.length().min(0.9);
                    V(to.0, to.1, next.2)
                }
                None => self.end(room).0,
            };
            self.at = from.towards(to, part);
            self.at.2 += (part * PI).sin() * 0.35;
            if part >= 1. {
                self.at = to;
                self.jump = None;
                if is_up {
                    self.there = Some(time);
                }
            }
            return;
        }
        if self.there.is_some() {
            return;
        }
        // Small ones are quick, and everybody hurries if it is far.
        let far: f32 = self
            .way
            .first()
            .map_or(0., |next| (*next - self.at).length());
        let far = far
            + self
                .way
                .windows(2)
                .map(|w| (w[1] - w[0]).length())
                .sum::<f32>();
        let idles = self.guest.doing == Doing::Idle && !self.is_small();
        let speed = if idles {
            0.9
        } else {
            mix(1.5, 3., ease(2., 7., far))
        };
        let mut left = speed * passed;
        while left > 0.
            && let Some(next) = self.way.first().copied()
        {
            let way = next - self.at;
            let long = way.length();
            if long > 0.02 {
                let wanted = way.1.atan2(way.0);
                self.facing = turn(self.facing, wanted, passed * 14.);
            }
            if long <= left {
                self.at = next;
                self.way.remove(0);
                left -= long;
            } else {
                self.at += way * (left / long);
                left = 0.;
            }
            self.speed = speed;
        }
        self.steps += self.speed * passed * 9. / self.size().sqrt();
        if self.way.is_empty() {
            let (end, facing) = self.end(room);
            if (end - self.at).length() > 0.05 {
                self.jump = Some((self.at, time));
            } else {
                self.there = Some(time);
            }
            self.facing = facing;
        }
    }

    /// What it looks like now. Everything changes a little at a time, so that
    /// nothing has to be finished first.
    fn change_pose(&mut self, time: f32, passed: f32, room: Option<&Room>) {
        let wanted = self.wanted_pose(time, room);
        let part = 1. - (-passed * 14.).exp();
        let old = self.pose;
        let toward = |from: f32, to: f32| mix(from, to, part);
        self.pose = Pose {
            at: self.at + V(0., 0., wanted.at.2),
            facing: turn(old.facing, wanted.facing, passed * 10.),
            tall: toward(old.tall, wanted.tall),
            lean: toward(old.lean, wanted.lean),
            sway: toward(old.sway, wanted.sway),
            walks: toward(old.walks, wanted.walks),
            hands: [0, 1].map(|i| toward(old.hands[i], wanted.hands[i])),
            look: [0, 1].map(|i| toward(old.look[i], wanted.look[i])),
            smile: toward(old.smile, wanted.smile),
            ..wanted
        };
    }

    /// Its height above where it is comes back in `at`.
    fn wanted_pose(&self, time: f32, room: Option<&Room>) -> Pose {
        let id = own(self.guest.id);
        let now = time + id;
        let mut pose = Pose {
            facing: self.facing,
            size: self.size(),
            tall: 1. + (now * 2.1).sin() * 0.018,
            eyes: blink(now, id),
            step: self.steps,
            ..Pose::default()
        };
        if self.guest.kind == Kind::Parcel {
            let beat = (self.steps * 0.6).sin().abs();
            pose.at.2 = if self.speed > 0. { beat * 0.2 } else { 0. };
            pose.facing = VIEWER;
            return pose;
        }
        if self.speed > 0. {
            pose.walks = 1.;
            pose.smile = if self.is_small() { 0.6 } else { 0.2 };
            if self.is_small() {
                let hop = (self.steps * 0.6).sin().abs();
                pose.at.2 = hop * 0.15;
                pose.tall += (hop - 0.5) * 0.2;
                pose.hands = [hop * 0.5; 2];
            }
        }
        if self.jump.is_some() {
            pose.tall = 1.12;
            pose.hands = [0.5; 2];
            return pose;
        }
        // Done!
        let glad = time - self.glad;
        if (0. ..0.9).contains(&glad) {
            let hop = bump(every(glad, 0.45), 0., 0.38);
            pose.at.2 = hop * 0.32;
            pose.tall = 0.95 + hop * 0.14;
            pose.hands = [hop; 2];
            pose.smile = 1.;
            return pose;
        }
        let Some(there) = self.there else {
            return pose;
        };
        let spot = room.and_then(|room| self.spot(room));
        pose.sits = spot.is_some_and(|spot| spot.at.2 > 0.25);
        if pose.sits {
            pose.walks = 0.35 + 0.65 * ease(0.2, 0.8, (now * 0.35).sin());
            pose.step = now * 4.2;
        }
        // Landing on a seat or the floor.
        pose.tall -= bump(time - there, 0., 0.3) * 0.14;
        self.act(now, time - there, spot, &mut pose);
        pose
    }

    fn act(&self, now: f32, since: f32, spot: Option<&Spot>, pose: &mut Pose) {
        match self.guest.doing {
            Doing::Think => {
                // Draws, and looks up now and then to find out what comes next.
                let at = every(now, 7.);
                let thinks = ease(4.4, 4.9, at) * ease(7., 6.5, at);
                let draws = (now * 9.).sin() * (1. - thinks);
                pose.hold = Hold::Pad(draws * 0.5 + 0.5);
                pose.hands = [0.34 + draws * 0.06, mix(0.34, 0.72, thinks)];
                pose.look = [thinks * (now * 1.3).sin(), mix(-0.6, 0.85, thinks)];
                pose.sway = thinks * 0.1 + (now * 1.2).sin() * 0.02;
                pose.lean = 0.1 * (1. - thinks);
            }
            Doing::Read => {
                let at = every(now, 6.);
                let wow = bump(every(now, 24.), 19.2, 21.2).min(0.6) / 0.6;
                pose.hold = Hold::Book(((at - 4.6) / 0.7).clamp(0., 1.));
                pose.hands = [0.36; 2];
                pose.look = [0.6 - (at * 0.85).fract() * 1.2, mix(-0.75, 0.5, wow)];
                pose.eyes *= mix(0.82, 1.12, wow);
                pose.lean = 0.1 - wow * 0.15;
                pose.smile = 0.7 * wow;
                pose.at.2 = wow * 0.08;
            }
            Doing::Edit => {
                // Three blows, and a look at what has become of it.
                let at = every(now, 2.6);
                let blow = if at < 1.5 { every(at, 0.5) / 0.5 } else { 0. };
                let up = ease(0., 0.6, blow) * ease(1., 0.85, blow);
                let checks = ease(1.6, 1.9, at) * ease(2.6, 2.3, at);
                pose.hold = Hold::Hammer(up);
                pose.hands = [mix(0.3, 0.85, up), 0.3];
                pose.lean = 0.12 - up * 0.12 + checks * 0.16;
                pose.look = [0.3 * checks * (now * 4.).sin(), -0.5];
                pose.tall += up * 0.04 - bump(blow, 0.85, 1.) * 0.04;
            }
            Doing::Command => {
                // Turns a handle.
                let (sin, cos) = (now * 6.).sin_cos();
                pose.hands = [0.42 + sin * 0.16, 0.42 + cos * 0.16];
                pose.sway = cos * 0.05;
                pose.lean = 0.1 + sin * 0.04;
                pose.look = [0., -0.4];
                pose.smile = 0.2;
            }
            Doing::Write => {
                let at = every(now, 10.);
                let types = ease(0., 0.3, at) * ease(8.2, 7.9, at);
                let beat = now * 15.;
                pose.tall += (beat * 2.).sin().abs() * 0.015 * types;
                pose.hands = [beat.sin(), -beat.sin()].map(|s| 0.42 + s * 0.1 * types);
                pose.lean = 0.1 * types;
                pose.look = [((at * 1.1).fract() - 0.5) * types, -0.35];
                pose.smile = 0.3;
                if spot.is_none() {
                    pose.hold = Hold::Pad(beat.sin() * 0.5 + 0.5);
                }
            }
            Doing::Watch => {
                pose.look = [(now * 0.9).sin() * 0.7, -0.6];
                pose.smile = 0.5 + 0.6 * ease(0.6, 0.9, (now * 0.4).sin());
                pose.sway = (now * 1.4).sin() * 0.05;
                pose.lean = 0.08;
            }
            Doing::Tend => self.stoke(every(since, ROUND), now, pose),
            Doing::Queue(before) => {
                let glance = ease(0.3, 0.6, (now * 0.55).sin());
                pose.look = [-0.2 + glance * 1.1, 0.];
                pose.facing += glance * 0.35;
                pose.sway = (now * 1.1).sin() * 0.03;
                // The next one cannot wait.
                if before == 0 && every(now, 9.) > 6.5 {
                    pose.tall += (now * 9.).sin().abs() * 0.05;
                    pose.smile = 0.6;
                }
            }
            Doing::Ask => {
                let at = every(since, 6.);
                let ring = (at * 24.).sin() * ease(1.1, 0.3, at);
                let hop = bump(at, 0., 0.35) + bump(at, 0.4, 0.75) * 0.7;
                pose.facing = VIEWER + 0.05;
                pose.at.2 = hop * 0.13;
                pose.hands = [0.97, 0.1];
                pose.hold = Hold::Bell(ring * 0.5);
                pose.look = [0., 0.35];
                pose.sway = ring * 0.05;
                pose.smile = 0.35;
            }
            Doing::News | Doing::Failed => {
                let failed = self.guest.doing == Doing::Failed;
                let wave = (now * if failed { 1.6 } else { 3.2 }).sin();
                pose.facing = VIEWER;
                pose.hands = [if failed { 0.7 } else { 0.92 + wave * 0.05 }, 0.1];
                pose.hold = Hold::Flag {
                    failed,
                    wave: wave * 0.14,
                };
                pose.look = [0., if failed { -0.5 } else { 0.3 }];
                pose.smile = if failed { -0.7 } else { 0.8 };
                pose.tall -= if failed { 0.05 } else { 0. };
            }
            Doing::Pack => {
                let at = every(now, 1.5) / 1.5;
                let down = bump(at, 0., 0.6);
                pose.hold = Hold::Bag(down);
                pose.lean = 0.05 + down * 0.3;
                pose.hands = [mix(0.6, 0.15, down), mix(0.6, 0.15, down)];
                pose.look = [0., -0.7];
            }
            Doing::Rest => {
                let breath = (now * 1.25).sin();
                pose.eyes = 0.;
                pose.tall = 0.95 + breath * 0.035;
                pose.sits = true;
                pose.walks = 0.;
                if spot.is_some() {
                    (pose.lean, pose.sway) = (-0.5, 0.1);
                }
            }
            Doing::Unknown => {
                pose.look = [(now * 0.7).sin() * 0.6, 0.2];
            }
            Doing::Idle => self.pass_time(now, spot, pose),
        }
    }

    fn pass_time(&self, now: f32, spot: Option<&Spot>, pose: &mut Pose) {
        let glance = (now * 0.5).sin();
        match self.pastime {
            Pastime::Spot if spot.is_some() => {
                pose.hands = [
                    0.36 + (now * 2.3).sin() * 0.1,
                    0.36 - (now * 1.9).sin() * 0.1,
                ];
                pose.look = [glance * 0.4, -0.3];
                pose.lean = 0.07;
                pose.smile = 0.5 + 0.6 * ease(0.7, 0.9, (now * 0.3).sin());
            }
            Pastime::Look | Pastime::Spot => {
                pose.look = [glance, (now * 0.37).sin() * 0.4];
                pose.facing += glance * 0.4;
                pose.smile = 0.3;
            }
            Pastime::Sit => {
                pose.sits = true;
                pose.walks = 0.3;
                pose.step = now * 2.5;
                pose.look = [glance * 0.6, 0.3];
                pose.sway = (now * 1.1).sin() * 0.06;
                pose.smile = 0.5;
                // A little nap.
                if every(now, 21.) > 15. {
                    pose.eyes = 0.;
                    pose.lean = 0.12;
                    pose.smile = 0.;
                }
            }
            Pastime::Dance => {
                let beat = now * 5.;
                pose.sway = beat.sin() * 0.11;
                pose.hands = [0.5 + 0.35 * beat.sin(), 0.5 - 0.35 * beat.sin()];
                pose.at.2 = (beat * 0.5).sin().abs() * 0.05;
                pose.smile = 1.;
            }
        }
    }

    /// Takes a log from the pile, turns and throws it into the fire.
    fn stoke(&self, at: f32, now: f32, pose: &mut Pose) {
        let turned = ease(0.3, 0.75, at) * ease(1.95, 1.5, at);
        pose.facing = self.facing - turned * 1.48;
        // Bends down for it, and carries it up.
        pose.lean = bump(at, 0.7, 1.5) * 0.35;
        let throw = bump(at, THROWN - 0.75, THROWN - 0.2);
        pose.lean += if at > THROWN - 0.48 {
            throw * 0.3
        } else {
            throw * -0.22
        };
        pose.tall -= bump(at, THROWN - 0.8, THROWN - 0.45) * 0.1;
        let up = ease(0.8, 1.2, at) * ease(THROWN - 0.1, THROWN - 0.3, at);
        pose.hands = [mix(0.12, 0.48, up); 2];
        if (1.1..THROWN - 0.42).contains(&at) {
            pose.hold = Hold::Log;
            pose.sway = (now * 8.).sin() * 0.03;
        }
        // The flash makes it blink and lean back.
        let flash = bump(at, THROWN, THROWN + 0.9);
        if flash > 0. {
            pose.lean -= flash * 0.18;
            pose.eyes = pose.eyes.min(1. - flash * 0.6);
            pose.smile = 0.8;
        }
        if at > THROWN + 1. {
            pose.look = [0.5 * (now * 1.3).sin(), 0.];
            pose.sway = (now * 3.1).sin() * 0.035;
        }
    }
}

/// From one direction towards another, by no more than this much.
fn turn(from: f32, to: f32, most: f32) -> f32 {
    let way = (to - from + PI).rem_euclid(TAU) - PI;
    from + way.clamp(-most, most)
}
