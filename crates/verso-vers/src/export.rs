//! Used once: writes what the code builds as glTF files.
use crate::cast::log;
use crate::house;
use crate::shape::*;
use crate::space::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::f32::consts::TAU;

type Node = (&'static str, V, Option<Shape>);

fn srgb(v: f32) -> u8 {
    let v = v.clamp(0., 1.);
    let s = if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    };
    (s * 255.).round() as u8
}

fn write(path: &str, nodes: Vec<Node>) {
    let mut bin: Vec<u8> = vec![];
    let (mut views, mut accessors, mut meshes, mut out, mut materials) =
        (vec![], vec![], vec![], vec![], vec![]);
    let mut known: BTreeMap<([u8; 3], u32), usize> = BTreeMap::new();
    let gl = |v: V| [v.0, v.2, -v.1];
    for (name, at, shape) in nodes {
        let mut node = json!({ "name": name, "translation": gl(at) });
        if let Some(shape) = shape {
            let mut groups: BTreeMap<usize, Vec<&Face>> = BTreeMap::new();
            for face in &shape.faces {
                let c = face.color;
                let key = (
                    [srgb(c.0), srgb(c.1), srgb(c.2)],
                    (face.glow * 100.).round() as u32,
                );
                let id = *known.entry(key).or_insert_with(|| {
                    let [r, g, b] = key.0;
                    let l = hex(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b));
                    let mut m = json!({ "name": format!("{r:02x}{g:02x}{b:02x}{}", if key.1 > 0 { " glowing" } else { "" }),
                        "pbrMetallicRoughness": { "baseColorFactor": [l.0, l.1, l.2, 1.], "metallicFactor": 0., "roughnessFactor": 0.9 } });
                    if key.1 > 0 {
                        m["emissiveFactor"] = json!([l.0, l.1, l.2]);
                        m["extensions"] = json!({ "KHR_materials_emissive_strength": { "emissiveStrength": key.1 as f32 / 100. } });
                    }
                    materials.push(m);
                    materials.len() - 1
                });
                groups.entry(id).or_default().push(face);
            }
            let mut primitives = vec![];
            for (material, faces) in groups {
                let mut index: BTreeMap<[u32; 6], u32> = BTreeMap::new();
                let (mut points, mut normals, mut indices) = (vec![], vec![], vec![]);
                for face in faces {
                    for i in 0..3 {
                        let (p, n) = (gl(face.corners[i] - at), gl(face.normals[i]));
                        let key = [p[0], p[1], p[2], n[0], n[1], n[2]]
                            .map(|v| ((v * 1e5).round() / 1e5 + 0.).to_bits());
                        let next = points.len() as u32;
                        let at = *index.entry(key).or_insert_with(|| {
                            points.push(p);
                            normals.push(n);
                            next
                        });
                        indices.push(at);
                    }
                }
                let mut put = |bytes: Vec<u8>,
                               kind: &str,
                               component: u32,
                               count: usize,
                               target: u32,
                               bounds: Option<(Value, Value)>| {
                    views.push(json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len(), "target": target }));
                    bin.extend(bytes);
                    while bin.len() % 4 != 0 {
                        bin.push(0);
                    }
                    let mut a = json!({ "bufferView": views.len() - 1, "componentType": component, "count": count, "type": kind });
                    if let Some((low, high)) = bounds {
                        a["min"] = low;
                        a["max"] = high;
                    }
                    accessors.push(a);
                    accessors.len() - 1
                };
                let bytes = |v: &Vec<[f32; 3]>| {
                    v.iter()
                        .flatten()
                        .flat_map(|f| f.to_le_bytes())
                        .collect::<Vec<_>>()
                };
                let low: [f32; 3] = std::array::from_fn(|a| {
                    points
                        .iter()
                        .map(|p: &[f32; 3]| p[a])
                        .fold(f32::MAX, f32::min)
                });
                let high: [f32; 3] = std::array::from_fn(|a| {
                    points
                        .iter()
                        .map(|p: &[f32; 3]| p[a])
                        .fold(f32::MIN, f32::max)
                });
                let p = put(
                    bytes(&points),
                    "VEC3",
                    5126,
                    points.len(),
                    34962,
                    Some((json!(low), json!(high))),
                );
                let n = put(bytes(&normals), "VEC3", 5126, normals.len(), 34962, None);
                let i = put(
                    indices
                        .iter()
                        .flat_map(|i| (*i as u16).to_le_bytes())
                        .collect(),
                    "SCALAR",
                    5123,
                    indices.len(),
                    34963,
                    None,
                );
                assert!(points.len() < 65536);
                primitives.push(json!({ "attributes": { "POSITION": p, "NORMAL": n }, "indices": i, "material": material }));
            }
            node["mesh"] = json!(meshes.len());
            meshes.push(json!({ "name": name, "primitives": primitives }));
        }
        out.push(node);
    }
    let all: Vec<_> = (0..out.len()).collect();
    let root = json!({ "asset": { "version": "2.0", "generator": "Verso" }, "scene": 0, "scenes": [{ "nodes": all }],
        "nodes": out, "meshes": meshes, "materials": materials, "accessors": accessors, "bufferViews": views,
        "buffers": [{ "byteLength": bin.len() }], "extensionsUsed": ["KHR_materials_emissive_strength"] });
    let mut text = root.to_string().into_bytes();
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let mut file = b"glTF".to_vec();
    for n in [
        2,
        (12 + 8 + text.len() + 8 + bin.len()) as u32,
        text.len() as u32,
    ] {
        file.extend(n.to_le_bytes());
    }
    file.extend(b"JSON");
    file.extend(text);
    file.extend((bin.len() as u32).to_le_bytes());
    file.extend(b"BIN\0");
    file.extend(&bin);
    println!(
        "{path}: {} KB, {} materials",
        file.len() / 1024,
        known.len()
    );
    std::fs::write(path, file).unwrap();
}

pub fn run(folder: &str) {
    let coral = 0xE07A55;
    let dark = 0xC4603F;
    let ink = 0x2A1F2B;
    let o = V::default();
    let one = |name, shape| (name, o, Some(shape));
    write(
        &format!("{folder}/claudlet.glb"),
        vec![
            one("body", rounded(V(0.56, 0.8, 0.56), 0.2, 4).color(coral)),
            // From the foot at 0 to the body at 1, one thick.
            one(
                "leg",
                bar(
                    &[
                        (V(0., 0., 1.), 0.95),
                        (V(0., 0., 0.4), 1.),
                        (o, 1.08),
                        (V(0., 0., -0.24), 0.95),
                        (V(0., 0., -0.34), 0.5),
                    ],
                    9,
                )
                .color(dark),
            ),
            one(
                "leg-sitting",
                rounded(V(0.15, 0.15, 0.24), 0.07, 2)
                    .at(0., 0., -0.1)
                    .color(dark),
            ),
            // Along X, where 1 is the hand.
            one(
                "arm",
                bar(
                    &[
                        (V(-0.25, 0., 0.), 0.085),
                        (V(0.5, 0., 0.), 0.083),
                        (V(1., 0., 0.), 0.088),
                        (V(1.2, 0., 0.), 0.072),
                        (V(1.32, 0., 0.), 0.035),
                    ],
                    9,
                )
                .color(coral),
            ),
            one("cheek", ball(V(0.012, 0.06, 0.036), 1).color(0xF2918A)),
        ],
    );
    let curl: Vec<_> = (0..=10)
        .map(|i| {
            let part = i as f32 / 10.;
            let angle = part * TAU * 0.8;
            let out = 0.1 * (1. - part * 0.55);
            (
                V(
                    -angle.sin() * out * 1.1 - part * 0.02,
                    0.,
                    0.445 - angle.cos() * out,
                ),
                0.042 * (1. - part * 0.55),
            )
        })
        .collect();
    write(
        &format!("{folder}/dot.glb"),
        vec![
            one("body", ball(V::all(0.37), 3).color(0x7F93F5)),
            one("curl", bar(&curl, 8).color(0x7F93F5)),
            one("hand", ball(V(0.075, 0.07, 0.08), 2).color(0xA9B7FF)),
            one("cheek", ball(V(0.012, 0.055, 0.034), 1).color(0xC79BEA)),
        ],
    );
    let arc = |f: &dyn Fn(f32) -> V, thick: f32| {
        let points: Vec<_> = (0..=6).map(|i| (f(i as f32 / 3. - 1.), thick)).collect();
        bar(&points, 6).color(ink)
    };
    write(
        &format!("{folder}/face.glb"),
        vec![
            // One wide, one high, and facing X.
            one("eye", ball(V(0.028, 1., 1.), 1).color(ink)),
            one(
                "glint",
                ball(V(0.012, 1., 1.), 0).color(0xFFFFFF).glow(1.15),
            ),
            one(
                "glint-small",
                ball(V(0.01, 1., 1.), 0).color(0xFFFFFF).glow(0.8),
            ),
            one(
                "eye-closed",
                arc(&|a| V(0.01, a * 0.0625, (0.5 - a * a) * 0.0484), 0.015),
            ),
            one("smile", arc(&|a| V(0., a * 0.035, a * a * 0.028), 0.007)),
        ],
    );
    let mut bell = turned(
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
    )
    .color(0xF6C445);
    bell.add(turned(&[(0.15, 0.07), (0.168, 0.085), (0.15, 0.1)], 14).color(0xD99A2B));
    bell.add(turned(&[(0., 0.42), (0.05, 0.4), (0.05, 0.3), (0., 0.28)], 8).color(0x8A5A3C));
    let mut book = Shape::default();
    for side in [-1., 1.] {
        let half = Place::default().pitch(side * 0.22);
        book.add(
            block(V(0.34, 0.25, 0.03), 0.008)
                .color(0xB6413F)
                .at(0., side * 0.128, 0.)
                .put(&half),
        );
        book.add(
            block(V(0.3, 0.225, 0.035), 0.008)
                .color(0xFFF6E3)
                .at(0., side * 0.118, 0.022)
                .put(&half),
        );
        for line in 0..4 {
            let text = block(V(0.014, 0.15, 0.004), 0.).color(0xB9A89A);
            book.add(
                text.at(line as f32 * 0.05 - 0.085, side * 0.12, 0.056)
                    .put(&half),
            );
        }
    }
    let star = turned(&[(0., 0.), (0.055, 0.), (0.055, 0.012), (0., 0.012)], 5).color(0xF6C445);
    book.add(star.put(&Place::default().pitch(-0.22).move_by(V(0., -0.128, -0.014))));
    let tongue = |color, glow| {
        let mut t = ball(V::all(1.), 2).flat();
        for face in &mut t.faces {
            face.corners = face.corners.map(|p| {
                let up = (p.2 * 0.5 + 0.5).clamp(0., 1.);
                let thin = (1. - up * up * 0.93) * 1.15;
                V(p.0 * thin, p.1 * thin * 0.6, up * up.sqrt())
            });
        }
        t.flat().color(color).glow(glow)
    };
    let mut letter = Shape::default();
    for z in [-0.5, 0.35] {
        letter.add(block(V(0.9, 0.2, 0.2), 0.03).at(0., 0., z));
    }
    letter.add(
        block(V(0.2, 0.19, 1.), 0.03)
            .at(0., 0., -0.5)
            .put(&Place::at(V(0., 0., 0.02)).roll(0.72)),
    );
    let mut blanket = house::blanket(0.03);
    blanket = blanket.at(-0.78, -1.25, -0.47);
    write(
        &format!("{folder}/things.glb"),
        vec![
            one("bell", bell),
            one("clapper", ball(V::all(0.055), 1).color(0xA86B1F)),
            one("log", log(0.52, 0.095)),
            one("book", book),
            one(
                "page",
                block(V(0.29, 0.22, 0.006), 0.)
                    .color(0xFFFBEF)
                    .at(0., 0.112, 0.),
            ),
            one("blanket", blanket),
            // One wide and one high.
            one("flame", tongue(0xFF7422, 1.1)),
            one("flame-inner", tongue(0xFFB844, 1.3)),
            one("flame-core", tongue(0xFFE9A0, 1.5)),
            one("spark", ball(V::all(1.), 0).color(0xFFC861).glow(1.6)),
            one("puff", lump(V(1., 1., 0.85), 1, 0).color(0xFFF4E8)),
            one("letter", letter.color(0xFFFFFF).glow(0.95)),
        ],
    );
    write(&format!("{folder}/house.glb"), house::parts());
}
