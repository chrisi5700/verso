//! One place as it is seen: its light, and what is where in the picture.

use crate::cast::{Kind, Look, Pose, act};
use crate::catalog::Placed;
use crate::home::{Piece, tiles};
use crate::library::{Library, Motion};
use crate::life::Seen;
use crate::light::{Air, Eye, Lamp, Mood, Stage};
use crate::model::Mesh;
use crate::paint::{Canvas, Painter};
use crate::rays::Rays;
use crate::room::{Room, TILE, Tile, place_of};
use crate::scene::Scene;
use crate::space::{Place, V};
use std::f32::consts::TAU;

pub struct View {
    stage: Stage,
    canvas: Canvas,
    /// What moves by itself.
    moving: Vec<(usize, Motion, Place, V)>,
}

/// Something that is being moved, and whether it can stay there.
pub struct Ghost<'a> {
    pub placed: &'a Placed,
    pub fits: bool,
    /// What it would run into.
    pub in_the_way: &'a [[i32; 2]],
}

/// What a preview is of.
pub enum Preview<'a> {
    /// An item, a work of art or a place.
    Thing(&'a str),
    Worn(Kind, &'a Look),
}

/// An eye that sees all of these as large as possible.
fn all_of(points: impl Iterator<Item = V>, [width, height]: [usize; 2]) -> Eye {
    let [right, up, _] = Eye::axes();
    let (mut low, mut high) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
    for p in points {
        let (x, y) = (p.dot(right), p.dot(up));
        low = (low.0.min(x), low.1.min(y));
        high = (high.0.max(x), high.1.max(y));
    }
    let fits = |length: usize| length as f32 * 0.95;
    Eye {
        center: right * (low.0.midpoint(high.0)) + up * (low.1.midpoint(high.1)),
        scale: (fits(width) / (high.0 - low.0)).min(fits(height) / (high.1 - low.1)),
        size: [width, height],
    }
}

impl View {
    /// Works out the light. Without the piece that is being moved.
    pub fn new(
        painter: &Painter,
        library: &Library,
        room: &Room,
        mood: Mood,
        [width, height]: [usize; 2],
        without: Option<&Piece>,
    ) -> Option<Self> {
        let shell = library.model(&room.info.id)?;
        let window = match mood {
            Mood::Day => "window-day",
            Mood::Evening => "window-evening",
        };
        let options = shell.options.iter().filter(|(name, _)| name == window);
        let here = Place::default();
        let mut things: Vec<_> = options.map(|(_, rays)| (rays, here)).collect();
        things.push((&shell.still, here));
        let own = shell.moving.iter();
        let mut moving: Vec<_> = own
            .map(|(mesh, how, at)| (*mesh, *how, here, *at))
            .collect();
        for (piece, placed) in &room.pieces {
            let shape = library.catalog.shape(&placed.item);
            let (Some((size, on)), Some(model)) = (shape, library.model(&placed.item)) else {
                continue;
            };
            if Some(piece) == without {
                continue;
            }
            let place = place_of(size, on, placed.at, placed.turn);
            things.push((&model.still, place));
            let own = model.moving.iter();
            moving.extend(own.map(|(mesh, how, at)| (*mesh, *how, place, *at)));
        }
        // With the chimney and its smoke.
        let corners = shell.still.faces.iter().flat_map(|face| face.corners);
        let smoke = room.marks.iter().filter(|mark| mark.name == "smoke");
        let smoke = smoke.map(|mark| mark.at + V(0., 0., 0.9));
        let eye = all_of(corners.chain(smoke), [width, height]);
        let light = |name: &str| match name {
            "lamp" => Some(V(0.9, 0.62, 0.34)),
            "bulb" => Some(V(0.066, 0.042, 0.021)),
            _ => None,
        };
        let lamps = room.marks.iter().filter_map(|mark| {
            let light = light(&mark.name)?;
            Some(Lamp { at: mark.at, light })
        });
        let fire = room.marks.iter().find(|mark| mark.name == "fire");
        let mut air = mood.air();
        if fire.is_none() {
            air.fire = 0.;
        }
        let stage = Stage {
            eye,
            rays: Rays::join(things),
            fire: fire.map_or(V(0., 0., -99.), |fire| fire.at),
            lamps: lamps.collect(),
            air,
        };
        let canvas = painter.canvas(&stage);
        Some(Self {
            stage,
            canvas,
            moving,
        })
    }

    /// One thing by itself, or somebody in clothes, such as for the shop. The
    /// scene with it stays the same.
    pub fn preview(
        painter: &Painter,
        library: &Library,
        what: Preview,
        size: [usize; 2],
    ) -> Option<(Self, Scene)> {
        let here = Place::default();
        let mut things = Vec::new();
        let mut moving = Vec::new();
        let mut corners = Vec::new();
        let mut somebody = None;
        match what {
            Preview::Thing(id) => {
                let model = library.model(id)?;
                let options = model
                    .options
                    .iter()
                    .filter(|(name, _)| name == "window-day");
                things.extend(options.map(|(_, rays)| (rays, here)));
                things.push((&model.still, here));
                let own = model.moving.iter();
                moving.extend(own.map(|(mesh, how, at)| (*mesh, *how, here, *at)));
                corners.extend(model.still.faces.iter().flat_map(|face| face.corners));
                for (mesh, _, at) in &model.moving {
                    let faces = library.meshes[*mesh].iter();
                    corners.extend(faces.flat_map(|face| face.corners).map(|p| p + *at));
                }
            }
            Preview::Worn(kind, look) => {
                // Always as large, whatever it wears.
                let (wide, high) = (0.52, 1.38);
                for x in [-wide, wide] {
                    corners.extend([V(x, -x, 0.), V(x, -x, high)]);
                }
                somebody = Some((kind, look));
            }
        }
        let stage = Stage {
            eye: all_of(corners.into_iter(), size),
            rays: Rays::join(things),
            fire: V(0., 0., -99.),
            lamps: Vec::new(),
            air: Air {
                fire: 0.,
                ..Mood::Day.air()
            },
        };
        let canvas = painter.canvas(&stage);
        let view = Self {
            stage,
            canvas,
            moving,
        };
        let mut scene = Scene::default();
        if let Some((kind, look)) = somebody {
            let pose = Pose {
                smile: 0.5,
                hands: [0.2; 2],
                ..Pose::default()
            };
            act(kind, &pose, look, &mut scene);
        }
        view.add_moving(&mut scene, 0.7, true);
        Some((view, scene))
    }

    pub fn size(&self) -> [usize; 2] {
        self.stage.eye.size
    }

    /// Adds what moves by itself. `burns` is how much the fire does.
    pub fn add_moving(&self, scene: &mut Scene, time: f32, burns: bool) {
        for (index, (mesh, how, place, at)) in self.moving.iter().enumerate() {
            let now = time + index as f32 * 1.7;
            let here = place.move_by(*at);
            let moved = match how {
                Motion::Swing => here.roll((now * 2.6).sin() * 0.3),
                Motion::Spin => here.yaw(now * 0.5),
                Motion::Bob => here.move_by(V(0., 0., (now * 1.7).sin() * 0.035)),
                Motion::Circle => place.yaw(now * 0.45 % TAU).move_by(*at),
                Motion::Burn if !burns => continue,
                Motion::Burn => {
                    let high = 1. + (now * 9.).sin() * 0.14 + (now * 14.3).sin() * 0.08;
                    here.stretch(V(1., 1., high))
                }
            };
            // For its light. It is too small for a shadow.
            let body = scene.body(vec![(moved.origin(), 0.01)]);
            scene.put_model(Some(body), *mesh, moved);
        }
    }

    /// Adds something that is being moved, and the tiles that it takes.
    pub fn add_ghost(&self, scene: &mut Scene, library: &Library, ghost: &Ghost) {
        let Ghost {
            placed,
            fits,
            in_the_way,
        } = ghost;
        let shape = library.catalog.shape(&placed.item);
        let (Some((size, on)), Some(model)) = (shape, library.model(&placed.item)) else {
            return;
        };
        let place = place_of(size, on, placed.at, placed.turn);
        let lifted = place.move_by(V(0., 0., 0.06));
        let wide = size[0].min(size[1]) as f32 * TILE / 2.;
        let body = scene.body(vec![(lifted.point(V(0., 0., 0.4)), wide.min(0.6))]);
        scene.put_model(Some(body), model.mesh, lifted);
        for (mesh, _, at) in &model.moving {
            scene.put_model(Some(body), *mesh, lifted.move_by(*at));
        }
        let mesh = if *fits { Mesh::Tile } else { Mesh::TileTaken };
        let own: Vec<_> = tiles(placed.at, size, placed.turn).collect();
        let others = in_the_way.iter().filter(|tile| !own.contains(tile));
        for [x, y] in own.iter().chain(others) {
            let at = [*x, *y].map(|along| (along as f32 + 0.5) * TILE);
            let at = V(at[0], at[1], place.origin().2 + 0.05);
            scene.put(None, mesh, Place::at(at));
        }
    }

    /// `flame` is how bright the fire is, and `under` the red, green and blue
    /// behind it all.
    pub fn draw(
        &self,
        painter: &Painter,
        scene: &Scene,
        flame: f32,
        [red, green, blue]: [f32; 3],
        encoder: &mut wgpu::CommandEncoder,
        into: &wgpu::TextureView,
    ) {
        let values = [flame, red, green, blue];
        painter.paint(&self.canvas, &self.stage, scene, values, encoder, into);
    }

    /// Where a point is in the picture, in pixels.
    pub fn pixel(&self, at: V) -> [f32; 2] {
        let seen = self.stage.eye.see(at);
        [seen.0, seen.1]
    }

    /// The ray that goes into the picture at a pixel.
    fn ray(&self, [x, y]: [f32; 2]) -> (V, V) {
        let eye = &self.stage.eye;
        let [right, up, towards] = Eye::axes();
        let [width, height] = eye.size.map(|length| length as f32);
        let side = right * ((x - width / 2.) / eye.scale);
        let rise = up * ((height / 2. - y) / eye.scale);
        (eye.center + side + rise + towards * 60., -towards)
    }

    /// Who is there, the nearest first.
    pub fn who_at(&self, all: &[Seen], pixel: [f32; 2]) -> Option<u64> {
        let eye = &self.stage.eye;
        let here = all.iter().filter(|seen| {
            let [x, y] = self.pixel(seen.middle);
            (x - pixel[0]).hypot(y - pixel[1]) < seen.radius * eye.scale
        });
        let near = |seen: &&Seen| eye.see(seen.middle).2;
        let first = here.max_by(|a, b| near(a).total_cmp(&near(b)));
        first.map(|seen| seen.id)
    }

    /// The tile under a pixel: one of the floor, or of the walls for what
    /// hangs there.
    pub fn tile_at(&self, pixel: [f32; 2]) -> Tile {
        let (from, to) = self.ray(pixel);
        let at = from + to * (-from.2 / to.2);
        [at.0, at.1].map(|along| (along / TILE).floor() as i32)
    }

    /// Where a pixel is on one of the walls: how far along it, in tiles.
    pub fn wall_at(&self, pixel: [f32; 2]) -> (u8, i32) {
        let (from, to) = self.ray(pixel);
        let one = from + to * (-from.1 / to.1);
        let other = from + to * (-from.0 / to.0);
        // The wall that the ray meets first is the one that is seen.
        match one.0 >= 0. {
            true => (0, (one.0 / TILE).floor() as i32),
            false => (1, (other.1 / TILE).floor() as i32),
        }
    }

    /// The piece that is seen at a pixel.
    pub fn piece_at(&self, library: &Library, room: &Room, pixel: [f32; 2]) -> Option<Piece> {
        let (from, to) = self.ray(pixel);
        let shell = library.model(&room.info.id)?;
        let mut best = shell.still.first(from, to).map_or(f32::MAX, |hit| hit.far);
        let mut found = None;
        for (piece, placed) in &room.pieces {
            let (Some((size, on)), Some(model)) = (
                library.catalog.shape(&placed.item),
                library.model(&placed.item),
            ) else {
                continue;
            };
            let place = place_of(size, on, placed.at, placed.turn);
            let (own, ahead) = (place.back(from), place.back_direction(to));
            // What lies on the floor is about as near as the floor.
            if let Some(hit) = model.still.first(own, ahead)
                && hit.far < best + 0.1
            {
                best = best.min(hit.far);
                found = Some(piece.clone());
            }
        }
        found
    }
}
