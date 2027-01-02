//! All models, ready to be drawn. The program has them in itself. With the
//! folder of them in `VERSO_VERS_MODELS`, they are read from there instead, to
//! see changes without building Verso again.

use crate::cast::Kind;
use crate::catalog::Catalog;
use crate::model::{Face, Thing, meshes, read};
use crate::rays::Rays;
use crate::space::{Place, V};
use rust_embed::Embed;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Embed)]
#[folder = "models/"]
struct Files;

pub fn file(name: &str) -> Option<Cow<'static, [u8]>> {
    if let Some(folder) = std::env::var_os("VERSO_VERS_MODELS")
        && let Ok(bytes) = std::fs::read(PathBuf::from(folder).join(name))
    {
        return Some(bytes.into());
    }
    Files::get(name).map(|file| file.data)
}

pub fn catalog() -> Result<Catalog, String> {
    let text = file("catalog.toml").ok_or("catalog.toml is missing")?;
    let text = std::str::from_utf8(&text).map_err(|error| error.to_string())?;
    Catalog::read(text)
}

/// How a part of a model moves by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// Hangs from where it is and goes to and fro.
    Swing,
    /// Turns around an axis that points up.
    Spin,
    /// Goes up and down.
    Bob,
    /// Swims in a circle around where it is.
    Circle,
    /// Is there only while something burns.
    Burn,
}

const MOTIONS: [(&str, Motion); 5] = [
    ("swing", Motion::Swing),
    ("spin", Motion::Spin),
    ("bob", Motion::Bob),
    ("circle", Motion::Circle),
    ("burn", Motion::Burn),
];

pub struct Model {
    /// What stays, for the light.
    pub still: Rays,
    /// The same to be drawn while it is moved.
    pub mesh: usize,
    /// What moves by itself: which mesh it is and around where.
    pub moving: Vec<(usize, Motion, V)>,
    /// Parts of which only some are seen, such as the window at night.
    pub options: Vec<(String, Rays)>,
    /// Clothes can have their own shape for each kind: `for-dot`.
    fits: Vec<(String, usize)>,
    pub marks: Vec<Mark>,
}

impl Model {
    /// The mesh of something to wear.
    pub fn mesh_for(&self, kind: Kind) -> usize {
        let name = match kind {
            Kind::Dot => "for-dot",
            _ => "for-claudlet",
        };
        let own = self.fits.iter().find(|(fits, _)| fits == name);
        own.map_or(self.mesh, |(_, mesh)| *mesh)
    }
}

/// A named place in a model.
#[derive(Clone, Debug)]
pub struct Mark {
    /// Without what comes after a dot, as Blender needs every name to differ.
    pub name: String,
    pub at: V,
    pub facing: f32,
}

pub struct Library {
    pub catalog: Catalog,
    /// The faces of everything that can be drawn by itself. The first ones
    /// are those of `Mesh`.
    pub meshes: Vec<Vec<Face>>,
    models: HashMap<String, Model>,
}

impl Library {
    /// Takes a moment.
    pub fn load() -> Result<Self, String> {
        let catalog = catalog()?;
        let mut all = Self {
            meshes: meshes()?,
            models: HashMap::new(),
            catalog,
        };
        let catalog = all.catalog.clone();
        let places = catalog.places.iter().map(|place| ("places", &place.id));
        let items = catalog.items.iter().map(|item| ("items", &item.id));
        let wears = catalog.wears.iter().map(|wear| ("wear", &wear.id));
        let arts = catalog.arts.iter().map(|art| ("art", &art.id));
        for (folder, id) in places.chain(items).chain(wears).chain(arts) {
            let name = format!("{folder}/{id}.glb");
            let bytes = file(&name).ok_or_else(|| format!("{name} is missing"))?;
            let things = read(&bytes).map_err(|error| format!("{name}: {error}"))?;
            all.add(id.clone(), things);
        }
        Ok(all)
    }

    fn add(&mut self, id: String, things: Vec<Thing>) {
        let mut still = Vec::new();
        let (mut moving, mut options, mut marks) = (Vec::new(), Vec::new(), Vec::new());
        let mut fits = Vec::new();
        for thing in things {
            let word = thing.name.split(['-', '.', ' ']).next().unwrap_or_default();
            let motion = MOTIONS.iter().find(|(name, _)| *name == word);
            if thing.faces.is_empty() {
                let name = thing.name.split('.').next().unwrap_or_default();
                marks.push(Mark {
                    name: name.to_owned(),
                    at: thing.at,
                    facing: thing.facing,
                });
            } else if let Some((_, motion)) = motion {
                // Around itself, as it is turned there.
                let back = Place::at(-thing.at);
                let faces = thing.faces.iter().map(|face| face.put(&back)).collect();
                moving.push((self.meshes.len(), *motion, thing.at));
                self.meshes.push(faces);
            } else if word == "for" {
                fits.push((thing.name, self.meshes.len()));
                self.meshes.push(thing.faces);
            } else if word == "window" {
                options.push((thing.name, Rays::new(&thing.faces)));
            } else {
                still.extend(thing.faces);
            }
        }
        let model = Model {
            still: Rays::new(&still),
            mesh: self.meshes.len(),
            moving,
            options,
            fits,
            marks,
        };
        self.meshes.push(still);
        self.models.insert(id, model);
    }

    /// What can be done at an item, such as `read`, and by how many. What
    /// has a lamp is for `light`.
    pub fn uses(&self, id: &str) -> Vec<(&str, usize)> {
        let mut all: Vec<(&str, usize)> = Vec::new();
        let item = self.catalog.item(id);
        for mark in item
            .and_then(|_| self.model(id))
            .iter()
            .flat_map(|model| &model.marks)
        {
            let (what, count) = match &*mark.name {
                "lamp" | "bulb" => ("light", 0),
                name => match name.strip_prefix("use-") {
                    Some(what) => (what, 1),
                    None => continue,
                },
            };
            match all.iter_mut().find(|(known, _)| *known == what) {
                Some((_, known)) => *known += count,
                None => all.push((what, count)),
            }
        }
        all
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.get(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::On;
    use std::collections::HashSet;

    #[test]
    fn everything_in_the_catalog_has_a_model() {
        let library = Library::load().unwrap();
        let catalog = &library.catalog;
        let ids = catalog.items.iter().map(|item| &item.id);
        let ids = ids.chain(catalog.wears.iter().map(|wear| &wear.id));
        let ids = ids.chain(catalog.arts.iter().map(|art| &art.id));
        let ids: Vec<_> = ids.chain(catalog.places.iter().map(|p| &p.id)).collect();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
        for id in ids {
            let model = library.model(id).unwrap();
            assert!(
                !model.still.faces.is_empty() || !model.moving.is_empty() || !model.fits.is_empty(),
                "{id} has nothing to see"
            );
        }
    }

    #[test]
    fn items_say_what_they_are_used_for() {
        let library = Library::load().unwrap();
        assert_eq!(library.uses("chess"), [("idle", 2)]);
        assert_eq!(library.uses("desk").len(), 2);
        assert_eq!(library.uses("lanterns"), [("light", 0)]);
        assert!(library.uses("rug").is_empty());
        assert!(library.uses("museum").is_empty());
    }

    #[test]
    fn items_keep_to_their_tiles() {
        let library = Library::load().unwrap();
        let catalog = &library.catalog;
        let items = catalog.items.iter().map(|i| (&i.id, i.size, i.on));
        let arts = catalog.arts.iter().map(|a| (&a.id, a.size, a.on));
        for (id, [wide, deep], on) in items.chain(arts) {
            let Some(root) = library.model(id).unwrap().still.nodes.first() else {
                continue;
            };
            // A little may stick out. What is on a wall can be higher up.
            let (x, y) = (wide as f32 / 4. + 0.13, deep as f32 / 4. + 0.13);
            let fits = root.low.0 > -x && root.high.0 < x && root.low.1 > -y && root.high.1 < y;
            assert!(fits, "{id}: {:?} {:?}", root.low, root.high);
            assert!(on == On::Yard || root.low.2 > -0.08, "{id} {:?}", root.low);
        }
    }
}
