use super::*;
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde_json::{Value, json};
use std::path::PathBuf;

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/scenes")
}

/// An axis-aligned box as 12 triangles over 8 shared corners, outward winding.
pub fn cube(name: &str, at: [f32; 3], size: f32) -> Solid {
    let positions: Vec<[f32; 3]> = (0..8)
        .map(|i| [at[0] + size * (i & 1) as f32, at[1] + size * ((i >> 1) & 1) as f32, at[2] + size * ((i >> 2) & 1) as f32])
        .collect();
    let indices = vec![
        0, 2, 1, 1, 2, 3, // -z
        4, 5, 6, 5, 7, 6, // +z
        0, 1, 4, 1, 5, 4, // -y
        2, 6, 3, 3, 6, 7, // +y
        0, 4, 2, 2, 4, 6, // -x
        1, 3, 5, 3, 7, 5, // +x
    ];
    let normals = area_normals(&positions, &indices).unwrap();
    Solid { name: name.into(), positions, normals, indices, ..Solid::default() }
}

pub fn scene(solids: Vec<Solid>) -> Scene {
    Scene { digest: "0".repeat(64), format: Format::Payload, units: Units::Millimetre, up: Up::Z, solids, meta: json!({}) }
}

/// A cube with six two-triangle faces, each with a source record, a colour and a feature.
pub fn faced_cube() -> Solid {
    let mut solid = cube("block", [1.0, 2.0, 3.0], 10.0);
    solid.color = Some([0.5, 0.25, 0.125]);
    solid.faces = (0..6).map(|f| [2 * f, 2 * f + 1]).collect();
    solid.face_sources = Some((0..6).map(|f| vec![json!({"src": format!("block.rs:{f}"), "op": "extrude"})]).collect());
    solid.features = vec![json!({"id": "top", "label": "top face", "triangles": [[2, 3]]})];
    solid
}

#[test]
fn cube_normals_point_outward() {
    let c = cube("c", [0.0; 3], 1.0);
    assert!(c.normals[7].iter().all(|&v| v > 0.5));
    assert!(c.normals[0].iter().all(|&v| v < -0.5));
}

#[test]
fn format_follows_the_extension() {
    assert_eq!(format_of(Path::new("a/b.step.mesh")), Some(Format::Payload));
    assert_eq!(format_of(Path::new("B.GLB")), Some(Format::Glb));
    assert_eq!(format_of(Path::new("x.stp")), Some(Format::Step));
    assert_eq!(format_of(Path::new("x.3mf")), Some(Format::ThreeMf));
    assert_eq!(format_of(Path::new("x.dwg")), None);
}

#[test]
fn repeated_names_are_numbered() {
    let names = unique_names(vec!["a".into(), "b".into(), "a".into(), "a/1".into()]);
    assert_eq!(names, vec!["a/2", "b", "a/3", "a/1"]);
}

mod payload_files;
mod gltf_files;
mod mesh_files;
mod stream_files;
