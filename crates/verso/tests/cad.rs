//! The program starts itself to read CAD files, which needs the real one.

use std::path::Path;
use verso_mesh::Mesh;

fn read(bytes: &[u8]) -> Result<Mesh, String> {
    let program = Path::new(env!("CARGO_BIN_EXE_verso"));
    Mesh::read(bytes, "step", Some(program))
}

#[test]
fn cad_files_are_read_by_a_second_program() {
    let sample = "../../fixtures/media/models/flange.step";
    let bytes = std::fs::read(sample).unwrap();
    let mesh = read(&bytes).unwrap();
    let here = Mesh::read(&bytes, "step", None).unwrap();
    assert_eq!(mesh.triangles(), here.triangles());
    assert_eq!((mesh.size(), mesh.missing()), (here.size(), [0, 13]));

    for damaged in [&bytes[..0], &bytes[..bytes.len() / 3], b"nothing"] {
        assert!(!read(damaged).err().unwrap().is_empty());
    }
}
