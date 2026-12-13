//! Assembly print navigation keeps the product selected while the stage shows a component.
use bomcad_link::Carrier;
use bomcad_service::Service;
use serde_json::json;
use std::{fs, path::Path};

#[test]
fn selecting_a_component_uses_its_plate_and_preserves_the_assembly_link() {
    let cache = std::env::temp_dir().join(format!("bomcad-print-assembly-{}", std::process::id()));
    let service = Service::new(&cache).unwrap();
    let root = cache.join("project");
    fs::create_dir_all(root.join("previews")).unwrap();
    let root = root.canonicalize().unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount");
    fs::copy(sample.join("cad/bracket.stl"), root.join("housing.stl")).unwrap();
    fs::copy(sample.join("cad/bracket.stl"), root.join("insert.stl")).unwrap();
    fs::copy(
        sample.join("cad/pump-mount.mesh"),
        root.join("housing.step.mesh"),
    )
    .unwrap();
    fs::copy(
        sample.join("prints/bracket.gcode.3mf"),
        root.join("insert.gcode.3mf"),
    )
    .unwrap();
    fs::write(root.join("housing.step"), "").unwrap();
    fs::write(root.join("set.3mf"), "").unwrap();
    fs::write(
        root.join("bomcad.toml"),
        "[prints]\nfile = \"previews/catalog.json\"\n",
    )
    .unwrap();
    let digest = "2".repeat(64);
    let recording = root.join(format!("previews/{digest}.json.gz"));
    fs::write(&recording, "").unwrap();
    fs::write(
        root.join("previews/catalog.json"),
        json!({
            "cap": {"slice":"set.gcode.3mf", "plate":2, "sha256": digest},
            "base": {"slice":"insert.gcode.3mf", "plate":1, "sha256": digest},
            "other": {"slice":"absent.gcode.3mf", "sha256":"../set"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(root.join("parts.json"), json!({
        "schema": 1, "roots":["assembly"], "parts":[
            {"id":"assembly", "name":"Assembly", "kind":"assembly",
             "bom":[{"part":"base", "quantity":1}, {"part":"cap", "quantity":1, "solids":["upper-*"]}]},
            {"id":"base", "name":"Base", "kind":"made", "models":[{"file":"insert.stl"}]},
            {"id":"cap", "name":"Cap", "kind":"made", "models":[{"file":"housing.step"}]},
            {"id":"other", "name":"Other", "kind":"made", "models":[{"file":"housing.step"}]}
        ]
    }).to_string()).unwrap();
    let opened = service
        .answer(&json!({"op":"project.open", "root":root}))
        .unwrap();
    let project = &opened["project"];
    let resolve = |view: serde_json::Value| {
        service.answer(&json!({"op":"view.resolve", "project":project, "view":view}))
    };
    let auto = resolve(json!({"view":"print","name":"assembly"})).unwrap();
    assert_eq!(auto["prints"].as_array().unwrap().len(), 2);
    assert_eq!(auto["view"]["component"], "base");
    assert_eq!(
        auto["stage"]["print"]["file"],
        json!(root.join("insert.gcode.3mf"))
    );
    let picked = resolve(json!({"view":"print","name":"assembly","solid":"upper-shell"})).unwrap();
    assert_eq!(picked["view"]["name"], "assembly");
    assert_eq!(picked["view"]["component"], "cap");
    assert!(picked.get("unmatchedSolid").is_none());
    let unprinted = resolve(json!({"view":"print","name":"assembly","solid":"fastener"})).unwrap();
    assert_eq!(unprinted["unmatchedSolid"], "fastener");
    assert_eq!(unprinted["printPart"], "base");
    assert_eq!(
        picked["stage"]["print"],
        json!({"file":recording,"plate":2})
    );
    assert_eq!(picked["modelFile"], json!(root.join("housing.stl")));
    assert_eq!(picked["slicerProject"], json!(root.join("set.3mf")));
    let link = bomcad_link::format(&picked["view"], Carrier::Direct).unwrap();
    let round_trip = resolve(bomcad_link::parse(&link).unwrap()).unwrap();
    assert_eq!(picked["stage"], round_trip["stage"]);
    assert!(
        resolve(json!({"view":"print","name":"assembly","component":"cap","plate":1})).is_err()
    );
    assert!(resolve(json!({"view":"print","name":"assembly","component":"other"})).is_err());
    let unsliced = resolve(json!({"view":"print","name":"other"})).unwrap();
    assert!(unsliced["stage"]["print"].is_null());
    assert_eq!(unsliced["modelFile"], json!(root.join("housing.stl")));
    // Work the service started in the background (model history, checks) may still be writing
    // to the cache as it winds down, so the folder is removed as far as it can be.
    drop(service);
    let _ = fs::remove_dir_all(cache);
}
