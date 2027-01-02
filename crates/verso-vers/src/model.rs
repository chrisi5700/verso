//! Reads the models. They are `.glb` files, which Blender and Verso open too.

use crate::files::Files;
use crate::space::{Place, V};
use gltf::{Gltf, Node};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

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
    /// Where its own X axis points, from X towards Y.
    pub facing: f32,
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
        facing: {
            let ahead = back(place.direction(V(1., 0., 0.)));
            ahead.1.atan2(ahead.0)
        },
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
    Pad,
    Pencil,
    Hammer,
    Flag,
    FlagFailed,
    Bag,
    /// A command that nobody but the reader runs.
    Parcel,
    /// A question mark.
    Badge,
    /// Shows where something will be, or that it cannot be there.
    Tile,
    TileTaken,
}

/// Where each of them is, in the same order.
const MESHES: [(&str, &str); 36] = [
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
    ("tools", "pad"),
    ("tools", "pencil"),
    ("tools", "hammer"),
    ("tools", "flag"),
    ("tools", "flag-failed"),
    ("tools", "bag"),
    ("tools", "parcel"),
    ("tools", "badge"),
    ("tools", "tile"),
    ("tools", "tile-taken"),
];

/// The faces of each `Mesh`, in their order.
pub fn meshes(from: &Files) -> Result<Vec<Vec<Face>>, String> {
    let mut files: HashMap<&str, Vec<Thing>> = HashMap::new();
    let find = |(name, part): (&'static str, &str)| {
        let things = match files.entry(name) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                let path = format!("models/cast/{name}.glb");
                let bytes = from
                    .read(&path)
                    .ok_or_else(|| format!("{path} is missing"))?;
                new.insert(read(&bytes).map_err(|error| format!("{path}: {error}"))?)
            }
        };
        let found = things.iter_mut().find(|thing| thing.name == part);
        let thing = found.ok_or_else(|| format!("cast/{name}.glb has no {part}"))?;
        Ok(std::mem::take(&mut thing.faces))
    };
    MESHES.into_iter().map(find).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mesh_is_in_the_files() {
        let meshes = meshes(&Files::default()).unwrap();
        assert!(meshes.iter().all(|faces| !faces.is_empty()));
        assert_eq!(meshes.len(), Mesh::TileTaken as usize + 1);
        assert_eq!(MESHES[Mesh::Book as usize].1, "book");
    }

    #[test]
    fn surfaces_face_outwards() {
        for face in meshes(&Files::default()).unwrap().into_iter().flatten() {
            let [a, b, c] = face.corners;
            let across = (b - a).cross(c - a);
            assert!(across.dot(face.normals[0]) > -1e-3, "{face:?}");
        }
    }
}
