//! The formats. Each gives its triangles as they are, with Z pointing up.

use crate::{Soup, Vector};

fn number(bytes: &[u8]) -> f32 {
    f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

pub(crate) fn stl(bytes: &[u8]) -> Result<Soup, String> {
    const HEAD: usize = 84;
    const EACH: usize = 50;
    let count = bytes
        .get(80..HEAD)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    let needed = count.map(|count| HEAD as u64 + EACH as u64 * u64::from(count));
    let is_whole = needed.is_some_and(|needed| bytes.len() as u64 >= needed);
    // Some binary files start with this word too, but have the right length.
    let says_text = bytes.trim_ascii_start().starts_with(b"solid");
    let is_text = says_text && needed != Some(bytes.len() as u64);
    if is_text {
        return stl_text(bytes);
    }
    let Some(count) = count.filter(|_| is_whole) else {
        return Err("This STL file is not complete.".into());
    };
    let triangles = bytes[HEAD..]
        .as_chunks::<EACH>()
        .0
        .iter()
        .take(count as usize);
    let corners = triangles.map(|triangle| {
        // The normal comes first, but is often wrong.
        [12, 24, 36].map(|at| [0, 4, 8].map(|along| number(&triangle[at + along..])))
    });
    Ok(Soup {
        corners: corners.collect(),
        colors: Vec::new(),
    })
}

fn stl_text(bytes: &[u8]) -> Result<Soup, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut words = text.split_ascii_whitespace();
    let mut points: Vec<Vector> = Vec::new();
    while let Some(word) = words.next() {
        if !word.eq_ignore_ascii_case("vertex") {
            continue;
        }
        let mut next = || words.next().and_then(|word| word.parse().ok());
        match (next(), next(), next()) {
            (Some(x), Some(y), Some(z)) => points.push([x, y, z]),
            _ => return Err("This STL file has a point without a place.".into()),
        }
    }
    Ok(Soup {
        corners: points.as_chunks::<3>().0.to_vec(),
        colors: Vec::new(),
    })
}

/// Y points up in most of these.
fn upright([x, y, z]: Vector) -> Vector {
    [x, -z, y]
}

pub(crate) fn obj(bytes: &[u8]) -> Result<Soup, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut points: Vec<Vector> = Vec::new();
    let mut soup = Soup::default();
    let mut face = Vec::new();
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("v") => {
                let mut next = || words.next().and_then(|word| word.parse().ok());
                let (Some(x), Some(y), Some(z)) = (next(), next(), next()) else {
                    return Err("This OBJ file has a point without a place.".into());
                };
                points.push(upright([x, y, z]));
            }
            Some("f") => {
                face.clear();
                for word in words {
                    let index = word.split('/').next().and_then(|i| i.parse::<i64>().ok());
                    // Negative ones count back from the last point.
                    let index = index.and_then(|index| match index {
                        0 => None,
                        1.. => usize::try_from(index - 1).ok(),
                        _ => points.len().checked_add_signed(index as isize),
                    });
                    let point = index.and_then(|index| points.get(index));
                    let point = point.ok_or("This OBJ file refers to a missing point.")?;
                    face.push(*point);
                }
                let fans = face.windows(2).skip(1);
                soup.corners
                    .extend(fans.map(|two| [face[0], two[0], two[1]]));
            }
            _ => {}
        }
    }
    Ok(soup)
}

pub(crate) fn gltf(bytes: &[u8]) -> Result<Soup, String> {
    let broken = |error: gltf::Error| match error {
        gltf::Error::ExternalReferenceInSliceImport => {
            "This glTF file keeps its shape in other files, which are not read.".to_owned()
        }
        error => format!("This glTF file cannot be read: {error}"),
    };
    let gltf::Gltf { document, blob } = gltf::Gltf::from_slice(bytes).map_err(broken)?;
    let buffers = gltf::import_buffers(&document, None, blob).map_err(broken)?;
    let mut soup = Soup::default();
    let scene = document
        .default_scene()
        .or_else(|| document.scenes().next());
    let still = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];
    let roots = scene.iter().flat_map(|scene| scene.nodes());
    let mut waiting: Vec<_> = roots.map(|node| (node, still)).collect();
    while let Some((node, outer)) = waiting.pop() {
        let place = times(outer, node.transform().matrix());
        waiting.extend(node.children().map(|child| (child, place)));
        for part in node.mesh().iter().flat_map(|mesh| mesh.primitives()) {
            let reader = part.reader(|buffer| buffers.get(buffer.index()).map(|data| &data.0[..]));
            let Some(points) = reader.read_positions() else {
                continue;
            };
            let points: Vec<Vector> = points.map(|p| upright(moved(place, p))).collect();
            let indices: Vec<u32> = match reader.read_indices() {
                Some(indices) => indices.into_u32().collect(),
                None => (0..points.len() as u32).collect(),
            };
            let triangles: Vec<[u32; 3]> = match part.mode() {
                gltf::mesh::Mode::Triangles => indices.as_chunks::<3>().0.to_vec(),
                gltf::mesh::Mode::TriangleStrip => {
                    let strips = indices.windows(3).enumerate();
                    let strips = strips.map(|(index, c)| match index % 2 {
                        0 => [c[0], c[1], c[2]],
                        _ => [c[1], c[0], c[2]],
                    });
                    strips.collect()
                }
                gltf::mesh::Mode::TriangleFan => {
                    let fans = indices.windows(2).skip(1);
                    fans.map(|two| [indices[0], two[0], two[1]]).collect()
                }
                // Lines and single points.
                _ => continue,
            };
            let [red, green, blue, _] =
                part.material().pbr_metallic_roughness().base_color_factor();
            let color = [red, green, blue].map(on_screen);
            for triangle in triangles {
                let [a, b, c] = triangle.map(|index| points.get(index as usize).copied());
                let (Some(a), Some(b), Some(c)) = (a, b, c) else {
                    return Err("This glTF file refers to a missing point.".into());
                };
                soup.corners.push([a, b, c]);
                soup.colors.push(color);
            }
        }
    }
    Ok(soup)
}

/// A colour that is given as an amount of light.
fn on_screen(light: f32) -> u8 {
    let light = light.clamp(0., 1.);
    let value = match light <= 0.003_130_8 {
        true => light * 12.92,
        false => 1.055 * light.powf(1. / 2.4) - 0.055,
    };
    (value * 255.).round() as u8
}

type Matrix = [[f32; 4]; 4];

/// Both are lists of columns.
fn times(a: Matrix, b: Matrix) -> Matrix {
    b.map(|column| {
        std::array::from_fn(|row| (0..4).map(|index| a[index][row] * column[index]).sum())
    })
}

fn moved(by: Matrix, [x, y, z]: Vector) -> Vector {
    std::array::from_fn(|row| by[0][row] * x + by[1][row] * y + by[2][row] * z + by[3][row])
}
