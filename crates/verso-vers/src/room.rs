//! A place as its inhabitants know it: what stands where, which tiles are
//! free, and what can be done at which spot.

use crate::catalog::{On, PlaceInfo, Placed};
use crate::home::{Home, Piece, collide, tiles, turned};
use crate::library::{Library, Mark};
use crate::space::{Place, V};
use std::collections::{HashSet, VecDeque};
use std::f32::consts::FRAC_PI_2;

pub const TILE: f32 = 0.5;
/// How high the grass is. The floor is at 0.
const GRASS: f32 = -0.14;

pub type Tile = [i32; 2];

/// Where somebody can do something, such as read.
#[derive(Clone, Debug)]
pub struct Spot {
    /// What is done there.
    pub what: String,
    pub at: V,
    pub facing: f32,
    /// The free tile from where it is reached.
    pub from: Tile,
}

#[derive(Clone, Debug)]
pub struct Room {
    pub info: PlaceInfo,
    pub pieces: Vec<(Piece, Placed)>,
    pub spots: Vec<Spot>,
    /// All other named places: lamps, the fire, the door.
    pub marks: Vec<Mark>,
    pub door: Tile,
    /// What belongs to the building itself and cannot be moved.
    fixed: HashSet<Tile>,
    /// The same for each of the two walls.
    fixed_walls: [HashSet<i32>; 2],
    blocked: HashSet<Tile>,
}

fn tile_of(at: V) -> Tile {
    [at.0, at.1].map(|along| (along / TILE).floor() as i32)
}

/// Where something is that takes these tiles.
pub fn place_of(size: [i32; 2], on: On, at: Tile, turn: u8) -> Place {
    let [wide, deep] = turned(size, turn);
    let middle = |from: i32, long: i32| (from as f32 + long as f32 / 2.) * TILE;
    let height = if on == On::Yard { GRASS } else { 0. };
    Place::at(V(middle(at[0], wide), middle(at[1], deep), height))
        .yaw(-FRAC_PI_2 * f32::from(turn % 4))
}

impl Room {
    pub fn new(library: &Library, home: &Home, id: &str) -> Option<Self> {
        let info = library.catalog.place(id)?.clone();
        let shell = library.model(id)?;
        let mut fixed = HashSet::new();
        let mut fixed_walls = [HashSet::new(), HashSet::new()];
        for face in &shell.still.faces {
            for corner in face.corners {
                // What stands on the floor or the grass.
                let ground = match is_inside(&info, tile_of(corner)) {
                    true => 0.,
                    false => GRASS,
                };
                if corner.0 > 0.2 && corner.1 > 0.2 && corner.2 > ground + 0.3 && corner.2 < 1. {
                    fixed.insert(tile_of(corner));
                }
                // What hangs on the walls.
                for (wall, [along, deep]) in [[corner.0, corner.1], [corner.1, corner.0]]
                    .into_iter()
                    .enumerate()
                {
                    if (0.055..0.4).contains(&deep) && (1.1..2.4).contains(&corner.2) {
                        fixed_walls[wall].insert((along / TILE).floor() as i32);
                    }
                }
            }
        }
        let door = shell.marks.iter().find(|mark| mark.name == "door");
        let last = [info.tiles[0] - 1, info.tiles[1] - 1];
        let mut room = Self {
            door: door.map_or(last, |door| tile_of(door.at)),
            marks: shell.marks.clone(),
            pieces: home.pieces(id),
            spots: Vec::new(),
            fixed,
            fixed_walls,
            blocked: HashSet::new(),
            info,
        };
        room.settle(library);
        Some(room)
    }

    /// Finds out what the pieces make possible.
    fn settle(&mut self, library: &Library) {
        self.blocked = self.fixed.clone();
        let mut uses = Vec::new();
        for (_, placed) in &self.pieces {
            let Some((size, on)) = library.catalog.shape(&placed.item) else {
                continue;
            };
            if matches!(on, On::Floor | On::Yard) {
                self.blocked.extend(tiles(placed.at, size, placed.turn));
            }
            let place = place_of(size, on, placed.at, placed.turn);
            let marks = library.model(&placed.item).map(|model| &model.marks);
            for mark in marks.into_iter().flatten() {
                let ahead = V(mark.facing.cos(), mark.facing.sin(), 0.);
                let ahead = place.direction(ahead);
                let mark = Mark {
                    name: mark.name.clone(),
                    at: place.point(mark.at),
                    facing: ahead.1.atan2(ahead.0),
                };
                match mark.name.strip_prefix("use-") {
                    Some(what) => uses.push((what.to_owned(), mark)),
                    None => self.marks.push(mark),
                }
            }
        }
        let reached = self.reached();
        for (what, mark) in uses {
            let near = self.nearest(mark.at, 3, |tile| reached.contains(&tile));
            if let Some(from) = near {
                self.spots.push(Spot {
                    what,
                    at: mark.at,
                    facing: mark.facing,
                    from,
                });
            }
        }
    }

    pub fn middle(&self, tile: Tile) -> V {
        let height = if is_inside(&self.info, tile) {
            0.
        } else {
            GRASS
        };
        let [x, y] = tile.map(|along| (along as f32 + 0.5) * TILE);
        V(x, y, height)
    }

    pub fn is_free(&self, tile: Tile) -> bool {
        let most = [0, 1].map(|axis| self.info.tiles[axis] + self.info.yard);
        let is_there = (0..2).all(|axis| (0..most[axis]).contains(&tile[axis]));
        // The corner of the island is round.
        let corner = (0..2).map(|axis| (tile[axis] - most[axis] + 2).max(0));
        is_there && corner.sum::<i32>() < 3 && !self.blocked.contains(&tile)
    }

    pub fn is_inside(&self, tile: Tile) -> bool {
        is_inside(&self.info, tile)
    }

    /// Every tile that can be walked to from the door.
    fn reached(&self) -> HashSet<Tile> {
        let door = self.nearest(self.middle(self.door), 6, |tile| self.is_free(tile));
        let mut found: HashSet<_> = door.into_iter().collect();
        let mut waiting: VecDeque<_> = door.into_iter().collect();
        while let Some([x, y]) = waiting.pop_front() {
            for next in [[x + 1, y], [x - 1, y], [x, y + 1], [x, y - 1]] {
                if self.is_free(next) && found.insert(next) {
                    waiting.push_back(next);
                }
            }
        }
        found
    }

    /// The tile for which this holds that is the nearest to a point, up to so
    /// many tiles away.
    pub fn nearest(&self, at: V, most: i32, is_good: impl Fn(Tile) -> bool) -> Option<Tile> {
        let [x, y] = tile_of(at);
        let around = (-most..=most).flat_map(|a| (-most..=most).map(move |b| [x + a, y + b]));
        let far = |tile: Tile| {
            let away = self.middle(tile) - at;
            away.0 * away.0 + away.1 * away.1
        };
        around
            .filter(|tile| is_good(*tile))
            .min_by(|a, b| far(*a).total_cmp(&far(*b)))
    }

    /// The way from one point to another over free tiles, without the start.
    /// Straight there if there is none.
    pub fn way(&self, from: V, to: Tile) -> Vec<V> {
        let end = self.middle(to);
        let Some(start) = self.nearest(from, 4, |tile| self.is_free(tile)) else {
            return vec![end];
        };
        // From the end, so that it can be read from the start.
        let mut next = std::collections::HashMap::from([(to, to)]);
        let mut waiting = VecDeque::from([to]);
        while let Some(at) = waiting.pop_front() {
            if at == start {
                break;
            }
            let [x, y] = at;
            for (a, b) in [
                (1, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (1, -1),
                (-1, 1),
                (-1, -1),
            ] {
                let tile = [x + a, y + b];
                let is_open = self.is_free([x + a, y]) && self.is_free([x, y + b]);
                if self.is_free(tile) && is_open && !next.contains_key(&tile) {
                    next.insert(tile, at);
                    waiting.push_back(tile);
                }
            }
        }
        if !next.contains_key(&start) {
            return vec![end];
        }
        let mut all = vec![start];
        let mut at = start;
        while at != to {
            at = next[&at];
            all.push(at);
        }
        // Straight on as far as nothing is in the way.
        let mut way = Vec::new();
        let (mut here, mut index) = (from, 0);
        while index < all.len() {
            let ahead = (index..all.len()).rev();
            let mut free = ahead.filter(|&i| self.sees(here, self.middle(all[i])));
            let furthest = free.next().unwrap_or(index);
            here = self.middle(all[furthest]);
            way.push(here);
            index = furthest + 1;
        }
        way
    }

    /// Whether the way between two points is free, with some room beside it.
    fn sees(&self, from: V, to: V) -> bool {
        let way = to - from;
        let way = V(way.0, way.1, 0.);
        let steps = (way.length() / 0.12).ceil().max(1.) as i32;
        let side = V(-way.1, way.0, 0.).unit() * 0.2;
        (1..=steps).all(|step| {
            let at = from + way * (step as f32 / steps as f32);
            [at + side, at - side]
                .into_iter()
                .all(|at| self.is_free(tile_of(at)))
        })
    }

    /// All tiles of the pieces that something would run into. They also keep
    /// room for those who use them, which cannot be seen otherwise.
    pub fn in_the_way(
        &self,
        library: &Library,
        placed: &Placed,
        instead: Option<&Piece>,
    ) -> Vec<Tile> {
        let Some((size, on)) = library.catalog.shape(&placed.item) else {
            return Vec::new();
        };
        let taken: HashSet<_> = tiles(placed.at, size, placed.turn).collect();
        let mut all = Vec::new();
        for (piece, other) in &self.pieces {
            let Some((other_size, other_on)) = library.catalog.shape(&other.item) else {
                continue;
            };
            // Things on different walls meet only in the corner.
            let meets = on != On::Wall || other.turn % 2 == placed.turn % 2;
            if Some(piece) == instead || !meets || !collide(on, other_on) {
                continue;
            }
            let own: Vec<_> = tiles(other.at, other_size, other.turn).collect();
            if own.iter().any(|tile| taken.contains(tile)) {
                all.extend(own);
            }
        }
        all
    }

    /// Why something cannot be there, if so. `instead` is the piece that is
    /// moved there.
    pub fn refuses(
        &self,
        library: &Library,
        placed: &Placed,
        instead: Option<&Piece>,
    ) -> Option<&'static str> {
        let (size, on) = library.catalog.shape(&placed.item)?;
        let taken: HashSet<_> = tiles(placed.at, size, placed.turn).collect();
        let inside = |tile: &Tile| self.is_inside(*tile);
        let most = [0, 1].map(|axis| self.info.tiles[axis] + self.info.yard);
        let there = |tile: &Tile| (0..2).all(|axis| (0..most[axis]).contains(&tile[axis]));
        match on {
            On::Floor | On::Rug if !taken.iter().all(inside) => return Some("It belongs inside"),
            On::Yard if !taken.iter().all(|tile| there(tile) && !inside(tile)) => {
                return Some("It belongs outside");
            }
            On::Wall => {
                // Each wall has its own turn.
                let wall = usize::from(placed.turn % 2);
                let along = taken.iter().map(|tile| tile[wall]);
                let on_wall = placed.turn < 2 && placed.at[1 - wall] == 0;
                if !on_wall || !taken.iter().all(inside) {
                    return Some("It belongs on a wall");
                }
                if along
                    .into_iter()
                    .any(|at| self.fixed_walls[wall].contains(&at))
                {
                    return Some("Something is there already");
                }
            }
            _ => {}
        }
        if on != On::Wall && taken.iter().any(|tile| self.fixed.contains(tile)) {
            return Some("Something is there already");
        }
        let others = self
            .pieces
            .iter()
            .filter(|(piece, _)| Some(piece) != instead);
        if !self.in_the_way(library, placed, instead).is_empty() {
            return Some("Something is there already");
        }
        // Everything has to be reached afterwards as well.
        let mut then = self.clone();
        then.pieces = others.cloned().collect();
        then.pieces.push((Piece::Item(usize::MAX), placed.clone()));
        then.spots.clear();
        then.settle(library);
        let uses = |placed: &Placed| {
            let marks = library.model(&placed.item).map(|model| &model.marks);
            let marks = marks.into_iter().flatten();
            marks.filter(|mark| mark.name.starts_with("use-")).count()
        };
        let all: usize = then.pieces.iter().map(|(_, placed)| uses(placed)).sum();
        (then.spots.len() < all).then_some("Nobody could get past it")
    }
}

fn is_inside(info: &PlaceInfo, tile: Tile) -> bool {
    (0..2).all(|axis| (0..info.tiles[axis]).contains(&tile[axis]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_way_goes_around_furniture() {
        let library = Library::load(&Default::default()).unwrap();
        let home = Home::read("", &library.catalog, 1).unwrap();
        let room = Room::new(&library, &home, "house").unwrap();
        assert!(room.is_free(room.door));
        for what in ["tend", "queue", "read", "write", "rest"] {
            assert!(room.spots.iter().any(|spot| spot.what == what), "{what}");
        }
        for spot in &room.spots {
            let mut at = room.middle(room.door);
            let way = room.way(at, spot.from);
            for next in way {
                for part in 0..=20 {
                    let tile = tile_of(at.towards(next, part as f32 / 20.));
                    assert!(room.is_free(tile), "{tile:?} on the way to {}", spot.what);
                }
                at = next;
            }
        }
    }

    #[test]
    fn furniture_stays_out_of_the_way() {
        let library = Library::load(&Default::default()).unwrap();
        let home = Home::read("", &library.catalog, 1).unwrap();
        let room = Room::new(&library, &home, "house").unwrap();
        let refuses = |item: &str, at, turn, instead| {
            let item = item.to_owned();
            room.refuses(&library, &Placed { item, at, turn }, instead)
        };
        for (piece, placed) in &room.pieces {
            let own = refuses(&placed.item, placed.at, placed.turn, Some(piece));
            assert_eq!(own, None, "{}", placed.item);
        }
        assert!(refuses("bench", [3, 0], 0, None).is_some(), "on the hearth");
        assert!(
            refuses("bench", [14, 14], 0, None).is_some(),
            "on the grass"
        );
        assert_eq!(refuses("bench", [12, 13], 0, None), None);
    }
}
