//! Face mode on solids that state no CAD faces, as most STL, OBJ, GLB and 3MF files are: a click
//! selects the face-like region under it, and `bomcad pick read` reads the pick the 3D view
//! writes back to the same region.

use bomcad_render::probe::{FaceKind, Probe, face_pick};
use bomcad_scene::Scene;
use glam::DVec3;
use std::path::PathBuf;
use std::sync::Arc;

fn sample(file: &str) -> Scene {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount").join(file);
    bomcad_io::load(&path, &bomcad_io::LoadOptions::default()).unwrap()
}

fn probe(scene: &Scene, name: &str) -> Probe {
    let solid = scene.solids.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no solid {name}"));
    assert!(solid.faces.is_empty(), "{name} states no faces");
    Probe::new(Arc::new(solid.clone()))
}

fn area(probe: &Probe, triangles: &[u32]) -> f64 {
    let s = &probe.solid;
    triangles
        .iter()
        .map(|&t| {
            let [a, b, c] = [0, 1, 2].map(|k| {
                let p = s.positions[s.indices[t as usize * 3 + k] as usize];
                DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)
            });
            (b - a).cross(c - a).length() / 2.0
        })
        .sum()
}

#[test]
fn a_click_on_the_brackets_upright_selects_its_whole_face() {
    let scene = sample("cad/bracket.stl");
    let probe = probe(&scene, &scene.solids[0].name);
    let at = DVec3::new(50.0, 30.0, 30.0);
    let (t, d) = probe.nearest(at).unwrap();
    assert!(d < 1e-3, "{d}");
    let region = probe.region(t);
    assert!((area(&probe, &region) - 1740.0).abs() < 0.5, "{} mm²", area(&probe, &region));
    let FaceKind::Plane { n, .. } = probe.region_kind(&region) else { panic!("{:?}", probe.region_kind(&region)) };
    assert!(n.x.abs() > 0.999, "{n}");

    let mut text = bomcad_pick::compose(&bomcad_pick::Compose { file: None, picks: vec![face_pick(&FaceKind::Plane { n, thru: at })] }).unwrap();
    text.push('\n');
    let report = bomcad_pick::read(&scene, None, &text, &bomcad_pick::Options::default()).unwrap();
    match &report.picks[0].drawn.measured {
        bomcad_pick::read::Measured::Plane { region, .. } => {
            assert_eq!(region.kind, "flat region");
            assert_eq!(region.triangles, probe.region(t).len());
            assert!((region.area - 1740.0).abs() < 0.5);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_click_on_the_pumps_side_selects_the_cylinder_up_to_its_creases() {
    let scene = sample("cad/pump-mount.mesh");
    let pump = probe(&scene, "pump");
    let at = DVec3::new(63.406, 16.594, 38.656);
    let (t, d) = pump.nearest(at).unwrap();
    assert!(d < 0.05, "{d}");
    let region = pump.region(t);
    assert!(region.len() > 8, "the side is many facets: {}", region.len());
    assert!(matches!(pump.region_kind(&region), FaceKind::Cylinder { .. }), "{:?}", pump.region_kind(&region));

    let text = format!("solid: pump\nface: x={:.3} y={:.3} z={:.3}", at.x, at.y, at.z);
    let report = bomcad_pick::read(&scene, None, &text, &bomcad_pick::Options::default()).unwrap();
    let face = report.picks.iter().find_map(|p| match &p.drawn.measured {
        bomcad_pick::read::Measured::Face { region } => Some(region.clone()),
        _ => None,
    });
    let face = face.expect("a face reading");
    assert_eq!(face.kind, "smooth region");
    assert_eq!(face.triangles, region.len());
}
