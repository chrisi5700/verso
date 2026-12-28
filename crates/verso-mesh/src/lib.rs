//! 3D models read from files and drawn as pictures.
//!
//! [`Mesh::read`] turns a file into triangles, and [`draw`] shows them the way
//! CAD programs do: in parallel projection, with the sharp edges as lines. It
//! needs no graphics card, so it looks the same everywhere.

mod cad;
mod draw;
mod read;

pub use cad::{READ_CAD, serve};
pub use draw::{View, draw};

use rayon::prelude::*;
use std::collections::HashMap;
use std::path::Path;

pub type Vector = [f32; 3];

/// Where two faces meet at more than this, there is an edge: 25 degrees.
const SHARP: f32 = 0.906;
/// Files with more triangles are not read.
const MAX_TRIANGLES: usize = 12_000_000;
/// What a triangle has if its file names no colour.
const PLAIN: [u8; 3] = [158, 172, 190];

/// A model made of triangles, with Z pointing up.
#[derive(Debug)]
pub struct Mesh {
    points: Vec<Vector>,
    triangles: Vec<[u32; 3]>,
    /// What the light falls on at each corner of each triangle.
    normals: Vec<[Vector; 3]>,
    colors: Vec<[u8; 3]>,
    /// Where the surface turns sharply or ends.
    edges: Vec<[u32; 2]>,
    /// The surface each triangle is a part of, if the file says so.
    faces: Vec<u32>,
    missing: [u32; 2],
    is_exact: bool,
    low: Vector,
    high: Vector,
}

fn add(a: Vector, b: Vector) -> Vector {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn minus(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Vector, b: Vector) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: Vector) -> Vector {
    // Scaled first, as the square of something tiny is nothing.
    let largest = a.iter().fold(0_f32, |most, v| most.max(v.abs()));
    if largest <= 0. || !largest.is_finite() {
        return [0.; 3];
    }
    let a = a.map(|v| v / largest);
    let length = dot(a, a).sqrt();
    a.map(|v| v / length)
}

/// Triangles as they are in a file, before what belongs together is found.
#[derive(Default)]
struct Soup {
    corners: Vec<[Vector; 3]>,
    /// Empty if there are none.
    colors: Vec<[u8; 3]>,
    /// The surface each is a part of. Empty if that is not known.
    faces: Vec<u32>,
    /// How many surfaces could not be read, and how many there are.
    missing: [u32; 2],
    /// Whether it was made from exact surfaces, in millimetres.
    is_exact: bool,
}

/// Files from CAD programs, which have exact surfaces.
fn is_cad(extension: &str) -> bool {
    ["step", "stp", "iges", "igs"].contains(&extension)
}

impl Mesh {
    /// Whether a file with this extension, in lower case, can be read.
    pub fn can_read(extension: &str) -> bool {
        ["stl", "obj", "glb", "gltf"].contains(&extension) || is_cad(extension)
    }

    /// Reads a file. `helper` is a program that calls [`serve`] if it is started
    /// with [`READ_CAD`]. Without one, a damaged CAD file may end this program.
    ///
    /// Fails with a message for the reader.
    pub fn read(bytes: &[u8], extension: &str, helper: Option<&Path>) -> Result<Self, String> {
        let soup = match extension {
            "stl" => read::stl(bytes)?,
            "obj" => read::obj(bytes)?,
            "glb" | "gltf" => read::gltf(bytes)?,
            _ if is_cad(extension) => cad::read(bytes, helper)?,
            _ => return Err("This is not a known 3D model.".into()),
        };
        Self::new(soup)
    }

    fn new(soup: Soup) -> Result<Self, String> {
        if soup.corners.is_empty() {
            return Err("There is nothing to see in this 3D model.".into());
        }
        if soup.corners.len() > MAX_TRIANGLES {
            return Err("This 3D model has too many triangles to show.".into());
        }
        if soup
            .corners
            .iter()
            .flatten()
            .flatten()
            .any(|v| !v.is_finite())
        {
            return Err("This 3D model has points that are nowhere.".into());
        }
        let mut known = HashMap::with_capacity(soup.corners.len() / 2);
        let mut points = Vec::new();
        let mut triangles = Vec::with_capacity(soup.corners.len());
        let mut colors = Vec::with_capacity(soup.corners.len());
        let mut faces = Vec::with_capacity(soup.faces.len());
        for (index, corners) in soup.corners.iter().enumerate() {
            let triangle = corners.map(|corner| {
                // Zero has two signs, which are the same place.
                let key = corner.map(|v| (v + 0.).to_bits());
                *known.entry(key).or_insert_with(|| {
                    points.push(corner);
                    points.len() as u32 - 1
                })
            });
            let [a, b, c] = triangle;
            if a != b && b != c && c != a {
                triangles.push(triangle);
                colors.push(soup.colors.get(index).copied().unwrap_or(PLAIN));
                faces.extend(soup.faces.get(index));
            }
        }
        drop(known);
        let mut low = points[0];
        let mut high = points[0];
        for point in &points {
            for axis in 0..3 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
        let mut mesh = Self {
            points,
            triangles,
            normals: Vec::new(),
            colors,
            edges: Vec::new(),
            faces,
            missing: soup.missing,
            is_exact: soup.is_exact,
            low,
            high,
        };
        mesh.find_edges();
        Ok(mesh)
    }

    /// Finds the edges, and what is round between them.
    fn find_edges(&mut self) {
        let (points, triangles) = (&self.points, &self.triangles);
        // If the file says what belongs together, that is better than a guess.
        let surface = |triangle: usize| self.faces.get(triangle);
        let is_same = |a: usize, b: usize| surface(a).is_some() && surface(a) == surface(b);
        // As long as the triangle is large, so that slivers count for little.
        let faces: Vec<Vector> = triangles
            .par_iter()
            .map(|corners| {
                let [a, b, c] = corners.map(|corner| points[corner as usize]);
                cross(minus(b, a), minus(c, a))
            })
            .collect();
        let units: Vec<Vector> = faces.par_iter().map(|face| unit(*face)).collect();

        // The triangles around each point, one after the other.
        let mut starts = vec![0_u32; points.len() + 1];
        for corner in triangles.iter().flatten() {
            starts[*corner as usize + 1] += 1;
        }
        for index in 1..starts.len() {
            starts[index] += starts[index - 1];
        }
        let mut next = starts.clone();
        let mut around = vec![0_u32; triangles.len() * 3];
        for (index, corners) in triangles.iter().enumerate() {
            for corner in corners {
                let place = &mut next[*corner as usize];
                around[*place as usize] = index as u32;
                *place += 1;
            }
        }
        let around = |point: u32| {
            let point = point as usize;
            &around[starts[point] as usize..starts[point + 1] as usize]
        };

        // In the middle of a fan of thousands, all of them are not needed.
        const MOST: usize = 256;
        self.normals = triangles
            .par_iter()
            .enumerate()
            .map(|(index, corners)| {
                let own = units[index];
                corners.map(|corner| {
                    let near = around(corner).iter().take(MOST);
                    let near = near.map(|&other| other as usize);
                    let round = near
                        .filter(|&other| is_same(index, other) || dot(units[other], own) > SHARP);
                    let sum = round.fold(faces[index], |sum, other| add(sum, faces[other]));
                    unit(sum)
                })
            })
            .collect();

        self.edges = triangles
            .par_iter()
            .enumerate()
            .flat_map_iter(|(index, &[a, b, c])| {
                let (units, is_same, surface) = (&units, &is_same, &surface);
                [[a, b], [b, c], [c, a]]
                    .into_iter()
                    .filter(move |&[from, to]| {
                        let shared = around(from).iter().map(|&other| other as usize);
                        let mut shared = shared
                            .filter(|&other| other != index && triangles[other].contains(&to));
                        match (shared.next(), shared.next()) {
                            (Some(other), None) => {
                                // Each is seen from both sides, and drawn once.
                                let is_edge = match surface(index) {
                                    Some(_) => !is_same(index, other),
                                    None => dot(units[index], units[other]) < SHARP,
                                };
                                index < other && is_edge
                            }
                            // The surface ends here, or several meet.
                            _ => true,
                        }
                    })
            })
            .collect();
    }

    pub fn triangles(&self) -> usize {
        self.triangles.len()
    }

    /// How many surfaces of a CAD file could not be read, and how many it has.
    pub fn missing(&self) -> [u32; 2] {
        self.missing
    }

    /// What lengths are in, if the file says so.
    pub fn unit(&self) -> Option<&'static str> {
        self.is_exact.then_some("mm")
    }

    /// The corners of the box around it.
    pub fn bounds(&self) -> [Vector; 2] {
        [self.low, self.high]
    }

    /// How long it is along each axis.
    pub fn size(&self) -> Vector {
        minus(self.high, self.low)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A box as the text of an STL file.
    pub(crate) fn cuboid([x, y, z]: Vector) -> String {
        let corner = |n: usize| {
            let along = |bit: usize, length: f32| if n >> bit & 1 == 1 { length } else { 0. };
            [along(0, x), along(1, y), along(2, z)]
        };
        let faces = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let mut text = String::from("solid box\n");
        for [a, b, c, d] in faces {
            for triangle in [[a, b, c], [a, c, d]] {
                text.push_str("facet normal 0 0 0\nouter loop\n");
                for [x, y, z] in triangle.map(corner) {
                    text.push_str(&format!("vertex {x} {y} {z}\n"));
                }
                text.push_str("endloop\nendfacet\n");
            }
        }
        text + "endsolid box\n"
    }

    #[test]
    fn a_box_has_twelve_edges() {
        let mesh = Mesh::read(cuboid([1., 2., 3.]).as_bytes(), "stl", None).unwrap();
        assert_eq!((mesh.triangles(), mesh.points.len()), (12, 8));
        assert_eq!(mesh.edges.len(), 12);
        assert_eq!(mesh.size(), [1., 2., 3.]);
        // Its corners are not rounded off.
        let straight = |n: &Vector| n.iter().filter(|v| v.abs() > 0.99).count() == 1;
        assert!(mesh.normals.iter().flatten().all(straight));
    }

    #[test]
    fn the_samples_are_read() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/media/models/");
        let read = |name: &str| {
            let bytes = std::fs::read(format!("{folder}{name}")).unwrap();
            Mesh::read(&bytes, name.rsplit_once('.').unwrap().1, None).unwrap()
        };
        let ring = read("ring-binary.stl");
        for other in [read("ring.obj"), read("ring.glb")] {
            assert_eq!(other.triangles(), ring.triangles());
            for (a, b) in other.size().into_iter().zip(ring.size()) {
                assert!((a - b).abs() < 1e-3, "{:?} {:?}", other.size(), ring.size());
            }
        }
        // It is as round as it can be.
        assert!(ring.edges.is_empty(), "{}", ring.edges.len());
        let mut colors = read("ring.glb").colors;
        colors.dedup();
        assert_eq!(colors.len(), 2);
        assert_eq!(read("ball-text.stl").triangles(), 80);
    }

    #[test]
    fn exact_surfaces_become_triangles() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/media/models/");
        for name in ["flange.step", "flange.iges"] {
            let bytes = std::fs::read(format!("{folder}{name}")).unwrap();
            let mesh = Mesh::read(&bytes, name.rsplit_once('.').unwrap().1, None).unwrap();
            for (is, should) in mesh.size().into_iter().zip([80., 80., 30.]) {
                assert!((is - should).abs() < 0.2, "{name}: {:?}", mesh.size());
            }
            assert_eq!((mesh.missing(), mesh.unit()), ([0, 13], Some("mm")));
            let volume: f32 = mesh
                .triangles
                .iter()
                .map(|corners| {
                    let [a, b, c] = corners.map(|corner| mesh.points[corner as usize]);
                    dot(a, cross(b, c)) / 6.
                })
                .sum();
            // Only a solid has an inside. FreeCAD says how large it is.
            if name.ends_with("step") {
                assert!((volume / 57440.8 - 1.).abs() < 0.01, "{volume}");
                let end = |edge: &[u32; 2]| edge.map(|end| mesh.points[end as usize]);
                // Lines go around the holes, but not down their sides.
                let down = mesh
                    .edges
                    .iter()
                    .map(end)
                    .filter(|[a, b]| a[0] == b[0] && a[1] == b[1]);
                assert_eq!(down.count(), 0);
            }
        }
    }

    #[test]
    fn broken_files_say_so() {
        for (bytes, extension) in [
            (&b""[..], "stl"),
            (b"solid x\nvertex 1 2\n", "stl"),
            (&[0; 84], "stl"),
            (b"v 0 0 0\nf 1 2 3\n", "obj"),
            (b"glTF", "glb"),
            (b"v 0 0 nan\nv 1 0 0\nv 0 1 0\nf 1 2 3\n", "obj"),
        ] {
            assert!(Mesh::read(bytes, extension, None).is_err(), "{bytes:?}");
        }
        // Fewer triangles than it claims to have.
        let mut short = vec![0; 84 + 50];
        short[80] = 9;
        assert!(Mesh::read(&short, "stl", None).is_err());
    }
}
