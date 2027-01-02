//! Reads the models. They are `.glb` files, which Blender and Verso open too.

use crate::space::{Place, V};
use gltf::{Gltf, Node};

#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub corners: [V; 3],
    pub normals: [V; 3],
    /// As amounts of light.
    pub color: V,
    /// How much it shines by itself.
    pub glow: f32,
}

impl Face {
    pub fn put(&self, place: &Place) -> Self {
        Self {
            corners: self.corners.map(|corner| place.point(corner)),
            normals: self.normals.map(|normal| place.normal(normal)),
            ..*self
        }
    }
}

/// A named thing in a file. Some only mark a place and have no faces.
pub struct Thing {
    pub name: String,
    pub at: V,
    pub faces: Vec<Face>,
}

/// Y points up in the files, and Z here.
fn turned([x, y, z]: [f32; 3]) -> V {
    V(x, -z, y)
}

pub fn read(file: &[u8]) -> Result<Vec<Thing>, String> {
    let file = Gltf::from_slice(file).map_err(|error| error.to_string())?;
    let bytes = file.blob.as_deref().unwrap_or_default();
    let mut all = Vec::new();
    for node in file.scenes().flat_map(|scene| scene.nodes()) {
        add(&node, &Place::default(), bytes, &mut all);
    }
    Ok(all)
}

fn add(node: &Node, parent: &Place, bytes: &[u8], all: &mut Vec<Thing>) {
    let [x, y, z, at] = node.transform().matrix();
    let axis = |[x, y, z, _]: [f32; 4]| V(x, y, z);
    let place = parent.then(&Place::new([axis(x), axis(y), axis(z)], axis(at)));
    let back = |v: V| turned([v.0, v.1, v.2]);
    let mut faces = Vec::new();
    let parts = node.mesh().into_iter().flat_map(|mesh| mesh.primitives());
    for part in parts {
        let material = part.material();
        let [red, green, blue, _] = material.pbr_metallic_roughness().base_color_factor();
        let shines = material.emissive_factor() != [0.; 3];
        let glow = match shines {
            true => material.emissive_strength().unwrap_or(1.),
            false => 0.,
        };
        let reader = part.reader(|_| Some(bytes));
        let (Some(points), Some(normals)) = (reader.read_positions(), reader.read_normals()) else {
            continue;
        };
        let points: Vec<V> = points
            .map(|[x, y, z]| back(place.point(V(x, y, z))))
            .collect();
        let normals: Vec<V> = normals
            .map(|[x, y, z]| back(place.normal(V(x, y, z))))
            .collect();
        let order: Vec<usize> = match reader.read_indices() {
            Some(order) => order.into_u32().map(|index| index as usize).collect(),
            None => (0..points.len()).collect(),
        };
        for corners in order.as_chunks::<3>().0 {
            faces.push(Face {
                corners: corners.map(|index| points[index]),
                normals: corners.map(|index| normals[index]),
                color: V(red, green, blue),
                glow,
            });
        }
    }
    all.push(Thing {
        name: node.name().unwrap_or_default().to_owned(),
        at: back(place.origin()),
        faces,
    });
    for child in node.children() {
        add(&child, &place, bytes, all);
    }
}

/// Everything that is drawn where a scene says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mesh {
    Claudlet,
    /// From the foot at 0 up to the body at 1, and one thick.
    Leg,
    LegSitting,
    /// Along X, and the hand is at 1.
    Arm,
    ClaudletCheek,
    Dot,
    Curl,
    Hand,
    DotCheek,
    /// One wide, one high, and facing X.
    Eye,
    Glint,
    GlintSmall,
    EyeClosed,
    Smile,
    Bell,
    Clapper,
    Log,
    Book,
    Page,
    Blanket,
    /// One wide and one high.
    Flame,
    FlameInner,
    FlameCore,
    Spark,
    Puff,
    Letter,
}

/// Where each of them is, in the same order.
const MESHES: [(&str, &str); 26] = [
    ("claudlet", "body"),
    ("claudlet", "leg"),
    ("claudlet", "leg-sitting"),
    ("claudlet", "arm"),
    ("claudlet", "cheek"),
    ("dot", "body"),
    ("dot", "curl"),
    ("dot", "hand"),
    ("dot", "cheek"),
    ("face", "eye"),
    ("face", "glint"),
    ("face", "glint-small"),
    ("face", "eye-closed"),
    ("face", "smile"),
    ("things", "bell"),
    ("things", "clapper"),
    ("things", "log"),
    ("things", "book"),
    ("things", "page"),
    ("things", "blanket"),
    ("things", "flame"),
    ("things", "flame-inner"),
    ("things", "flame-core"),
    ("things", "spark"),
    ("things", "puff"),
    ("things", "letter"),
];

/// The faces of each `Mesh`, in their order.
pub fn meshes() -> Result<Vec<Vec<Face>>, String> {
    let files = [
        ("claudlet", &include_bytes!("../models/claudlet.glb")[..]),
        ("dot", include_bytes!("../models/dot.glb")),
        ("face", include_bytes!("../models/face.glb")),
        ("things", include_bytes!("../models/things.glb")),
    ];
    let mut things = Vec::new();
    for (file, bytes) in files {
        let read = read(bytes).map_err(|error| format!("{file}.glb: {error}"))?;
        things.extend(read.into_iter().map(|thing| (file, thing)));
    }
    let find = |(file, name): (&str, &str)| {
        let found = things
            .iter_mut()
            .find(|(from, thing)| *from == file && thing.name == name);
        let (_, thing) = found.ok_or_else(|| format!("{file}.glb has no {name}"))?;
        Ok(std::mem::take(&mut thing.faces))
    };
    MESHES.into_iter().map(find).collect()
}

/// The house, and the places in it where something happens.
pub struct House {
    things: Vec<Thing>,
}

impl House {
    pub fn read() -> Result<Self, String> {
        let things = read(include_bytes!("../models/house.glb"))
            .map_err(|error| format!("house.glb: {error}"))?;
        Ok(Self { things })
    }

    /// What is seen of it if the window shows this.
    pub fn faces(&self, window: &str) -> Vec<Face> {
        let things = self.things.iter();
        let seen = things.filter(|t| !t.name.starts_with("window-") || t.name == window);
        seen.flat_map(|thing| &thing.faces).copied().collect()
    }

    /// Every place with this name. Blender adds numbers to names that are
    /// there already, as in `at-bulb.001`.
    pub fn places(&self, name: &str) -> impl Iterator<Item = V> {
        let things = self.things.iter();
        let found = things.filter(move |thing| {
            let rest = thing.name.strip_prefix(name);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        });
        found.map(|thing| thing.at)
    }

    pub fn place(&self, name: &str) -> Result<V, String> {
        let place = self.places(name).next();
        place.ok_or_else(|| format!("house.glb has no {name}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mesh_is_in_the_files() {
        let meshes = meshes().unwrap();
        assert!(meshes.iter().all(|faces| !faces.is_empty()));
        assert_eq!(meshes.len(), Mesh::Letter as usize + 1);
        assert_eq!(MESHES[Mesh::Book as usize].1, "book");
    }

    #[test]
    fn surfaces_face_outwards() {
        // The two walls are at 0 and the floor lies on the ground.
        let house = House::read().unwrap();
        let up = |face: &&Face| face.normals[0].2 > 0.9;
        assert!(house.faces("window-day").iter().filter(up).count() > 100);
        for face in meshes().unwrap().into_iter().flatten() {
            let [a, b, c] = face.corners;
            let across = (b - a).cross(c - a);
            assert!(across.dot(face.normals[0]) > -1e-3, "{face:?}");
        }
    }
}
