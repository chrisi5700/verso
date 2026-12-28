//! STEP and IGES files, whose exact surfaces are turned into triangles.
//!
//! The library that does this may crash, run forever or ask for all memory if a
//! file is damaged. So this program starts itself once more to do it, see
//! [`serve`].

use crate::{MAX_TRIANGLES, Soup};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

/// The argument with which a program is to call [`serve`].
pub const READ_CAD: &str = "read-cad-file";

/// How long reading a file may take.
const PATIENCE: Duration = Duration::from_secs(90);
const TOO_SLOW: i32 = 75;
/// How much memory it may take, in kilobytes. Only Linux keeps to it.
const MEMORY: u64 = 8 << 20;
/// How deep it may go. A program starts with only 1 MB for that on Windows.
const STACK: usize = 64 << 20;
/// What an answer starts with, for the case that the program is another version.
const MESH: &[u8] = b"verso mesh 1\n";
const PROBLEM: &[u8] = b"verso problem\n";
const BROKEN: &str = "This CAD file cannot be read. It may be damaged.";
/// How many bytes one triangle takes in an answer.
const EACH: usize = 9 * 4 + 3 + 4;

/// Reads a file. `helper` is a program that calls [`serve`]. Without one, it is
/// read right here.
pub(crate) fn read(bytes: &[u8], helper: Option<&Path>) -> Result<Soup, String> {
    let Some(helper) = helper else {
        return convert(bytes);
    };
    let start = |error: std::io::Error| format!("The CAD file could not be read: {error}");
    let mut child = command(helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(start)?;
    let (input, output) = (child.stdin.take(), child.stdout.take());
    let mut answer = Vec::new();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            // Fails if it ended early, and then there is no answer either.
            let _ = input.map(|mut input| input.write_all(bytes));
        });
        output.map(|mut output| output.read_to_end(&mut answer))
    })
    .transpose()
    .map_err(start)?;
    let status = child.wait().map_err(start)?;
    if status.code() == Some(TOO_SLOW) {
        return Err("This CAD file takes too long to read.".into());
    }
    if let Some(problem) = answer.strip_prefix(PROBLEM) {
        return Err(String::from_utf8_lossy(problem).into_owned());
    }
    let soup = answer.strip_prefix(MESH).filter(|_| status.success());
    soup.and_then(unpack).ok_or(BROKEN.into())
}

fn command(helper: &Path) -> Command {
    if cfg!(unix) {
        let limited = format!("ulimit -v {MEMORY} 2>/dev/null; exec \"$0\" \"$@\"");
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(limited).arg(helper).arg(READ_CAD);
        return command;
    }
    let mut command = Command::new(helper);
    command.arg(READ_CAD);
    command
}

/// Reads a CAD file from the standard input, and writes its triangles to the
/// standard output.
pub fn serve() {
    // Also if nobody waits for the answer any more.
    std::thread::spawn(|| {
        std::thread::sleep(PATIENCE);
        std::process::exit(TOO_SLOW);
    });
    let mut bytes = Vec::new();
    let read = std::io::stdin().read_to_end(&mut bytes);
    let soup = read.and_then(|_| {
        let worker = std::thread::Builder::new().stack_size(STACK);
        worker.spawn(move || convert(&bytes))
    });
    let soup = soup.map_err(|error| error.to_string()).and_then(|worker| {
        let crashed = |_| Err(BROKEN.into());
        worker.join().unwrap_or_else(crashed)
    });
    let answer = match soup {
        Ok(soup) => [MESH, &pack(&soup)].concat(),
        Err(problem) => [PROBLEM, problem.as_bytes()].concat(),
    };
    // Fails if nobody waits for it.
    let _ = std::io::stdout().write_all(&answer);
}

fn pack(soup: &Soup) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8 + soup.corners.len() * EACH);
    for count in soup.missing {
        bytes.extend(count.to_le_bytes());
    }
    let triangles = soup.corners.iter().zip(&soup.colors).zip(&soup.faces);
    for ((corners, color), face) in triangles {
        bytes.extend(corners.iter().flatten().flat_map(|v| v.to_le_bytes()));
        bytes.extend(color);
        bytes.extend(face.to_le_bytes());
    }
    bytes
}

fn unpack(bytes: &[u8]) -> Option<Soup> {
    let four = |at: usize| Some(*bytes.get(at..)?.first_chunk::<4>()?);
    let mut soup = Soup {
        missing: [u32::from_le_bytes(four(0)?), u32::from_le_bytes(four(4)?)],
        is_exact: true,
        ..Soup::default()
    };
    let (triangles, rest) = bytes[8..].as_chunks::<EACH>();
    if !rest.is_empty() {
        return None;
    }
    for triangle in triangles {
        let (numbers, _) = triangle.as_chunks::<4>();
        let corner = |n: usize| [0, 1, 2].map(|axis| f32::from_le_bytes(numbers[n * 3 + axis]));
        soup.corners.push([0, 1, 2].map(corner));
        soup.colors.push([triangle[36], triangle[37], triangle[38]]);
        let face = [39, 40, 41, 42].map(|at| triangle[at]);
        soup.faces.push(u32::from_le_bytes(face));
    }
    Some(soup)
}

fn convert(bytes: &[u8]) -> Result<Soup, String> {
    let model = stepwright::read(bytes);
    let model = model.map_err(|error| format!("This CAD file cannot be read: {error}"))?;
    let options = stepwright::TessOptions {
        relative: 0.0005,
        // About thirty sides for a full circle.
        angular: 0.2,
        ..Default::default()
    };
    let shapes = stepwright::tessellate(&model, &options).meshes;
    let mut soup = Soup {
        is_exact: true,
        ..Soup::default()
    };
    for part in model.instances() {
        let Some(shape) = shapes.get(part.body) else {
            continue;
        };
        let mesh = &shape.mesh;
        let missing = shape.failed_faces.len() as u32;
        soup.missing[0] += missing;
        soup.missing[1] += missing + mesh.groups.len() as u32;
        if soup.corners.len() + mesh.indices.len() > MAX_TRIANGLES {
            return Err("This CAD file is too detailed to show.".into());
        }
        let points = mesh.positions.iter().map(|point| {
            let point = part.xform.point(*point);
            [point.x as f32, point.y as f32, point.z as f32]
        });
        let points: Vec<_> = points.collect();
        for &(first, count, color) in &mesh.groups {
            let face = soup.faces.last().map_or(0, |face| face + 1);
            let color = color.or(part.color).map_or(crate::PLAIN, |color| {
                [color[0], color[1], color[2]].map(|part| (part.clamp(0., 1.) * 255.).round() as u8)
            });
            for triangle in &mesh.indices[first as usize..(first + count) as usize] {
                soup.corners
                    .push(triangle.map(|corner| points[corner as usize]));
                soup.colors.push(color);
                soup.faces.push(face);
            }
        }
    }
    Ok(soup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_what_was_asked_for() {
        let soup = Soup {
            corners: vec![[[1., 2., 3.], [4., 5., 6.], [7., 8., 9.5]]; 2],
            colors: vec![[1, 2, 3], [4, 5, 6]],
            faces: vec![7, 70_000],
            missing: [1, 9],
            is_exact: true,
        };
        let bytes = pack(&soup);
        let same = unpack(&bytes).unwrap();
        assert_eq!(same.corners, soup.corners);
        assert_eq!((same.colors, same.faces), (soup.colors, soup.faces));
        assert_eq!(same.missing, soup.missing);
        assert!(unpack(&bytes[..bytes.len() - 1]).is_none() && unpack(&[]).is_none());
    }
}
