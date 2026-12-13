//! A fit's side that shares its name with the file it sits in is the solid, not the whole file.
use bomcad_service::Service;
use serde_json::json;
use std::{fs, path::Path};

#[test]
fn a_solid_named_like_its_file_is_one_side() {
    let cache = std::env::temp_dir().join(format!("bomcad-fit-sides-{}", std::process::id()));
    let service = Service::new(&cache).unwrap();
    let root = cache.join("fixture");
    fs::create_dir_all(&root).unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/bracket/bracket.mesh");
    // Discovery names the part `bracket` after the file; one of its ten solids is `bracket` too.
    fs::copy(sample, root.join("bracket.mesh")).unwrap();
    fs::write(root.join("bomcad.toml"), "scene = \"bracket.mesh\"\n").unwrap();
    let opened = service.answer(&json!({"op": "project.open", "root": root})).unwrap();
    let project = opened["project"].as_str().unwrap();
    let fit = service.answer(&json!({"op": "fit.measure", "project": project, "a": "motor", "b": "bracket"})).unwrap();
    assert_eq!(fit["a"], "motor", "{fit}");
    assert_eq!(fit["b"], "bracket", "{fit}");
    // The motor's front face lies against the bracket's upright.
    assert!(fit["least"]["mm"].as_f64().unwrap().abs() < 0.001, "{fit}");
    drop(service);
    let _ = fs::remove_dir_all(cache);
}
