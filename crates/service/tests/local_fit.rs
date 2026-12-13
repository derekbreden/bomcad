//! Two solids picked in an assembly must stay in that assembly across links and mode changes.
use bomcad_link::Carrier;
use bomcad_service::{Service, meant_of};
use serde_json::json;
use std::{fs, path::Path};

#[test]
fn picks_are_solid_names_in_the_open_assembly() {
    let cache = std::env::temp_dir().join(format!("bomcad-local-fit-{}", std::process::id()));
    let service = Service::new(&cache).unwrap();
    let root = cache.join("fixture");
    fs::create_dir_all(&root).unwrap();
    let cad = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount/cad");
    for name in ["bracket.stl", "pump-mount.mesh"] {
        fs::copy(cad.join(name), root.join(name)).unwrap();
    }
    fs::write(root.join("bomcad.toml"), "scene = \"bracket.stl\"\n").unwrap();
    // The catalog calls a *different* file "pump". A pick of the pump must ignore that alias.
    fs::write(root.join("parts.json"), json!({
        "schema": 1, "roots": ["tool"], "parts": [
            {"id": "tool", "name": "Tool", "kind": "assembly", "models": [{"file": "pump-mount.mesh"}]},
            {"id": "pump", "name": "Spare", "kind": "made", "models": [{"file": "bracket.stl"}]}
        ]
    }).to_string()).unwrap();
    let opened = service.answer(&json!({"op": "project.open", "root": root})).unwrap();
    let handle = opened["project"].as_str().unwrap();
    let resolve = |view: serde_json::Value| service.resolve_stage(handle, &view);
    let chooser = resolve(json!({"view": "fit", "name": "tool"})).unwrap();
    assert!(chooser.fit.is_none());
    assert!(chooser.scene.as_ref().unwrap().path.ends_with("pump-mount.mesh"));
    let first = resolve(json!({"view": "fit", "name": "tool", "moving": "pump"})).unwrap();
    assert!(first.fit.is_none());
    assert_eq!(first.view["select"], json!(["pump"]));
    assert_eq!(first.scene, chooser.scene);
    let view = json!({"view": "fit", "name": "tool", "moving": "pump", "fixed": "cover", "pose": "apart"});
    let link = bomcad_link::format(&view, Carrier::Direct).unwrap();
    let back = bomcad_link::parse(&link).unwrap();
    assert_eq!(back, view);
    let spec = resolve(back).unwrap();
    assert_eq!(spec.scene, chooser.scene);
    let pair = spec.fit.unwrap();
    assert_eq!(pair.a, ["pump"]);
    assert_eq!(pair.b, ["cover"]);
    let inputs = service.fit_inputs(&spec.scene.unwrap(), &pair).unwrap();
    let report = bomcad_fit::measure(&inputs.prepared, &inputs.a, &inputs.b, &inputs.around, &meant_of(&pair), &Default::default()).unwrap();
    assert!((report.least.unwrap().mm - 1.5).abs() < 0.001);
    assert!(report.poses.apart.is_some());
    let agent = service.answer(&json!({"op":"fit.measure", "project":handle, "model":"tool", "a":"pump", "b":"cover"})).unwrap();
    assert!((agent["least"]["mm"].as_f64().unwrap() - 1.5).abs() < 0.001);
    assert_eq!(agent["view"]["name"], "tool");
    assert_eq!(agent["view"]["moving"], "pump");
    assert_eq!(agent["view"]["fixed"], "cover");
    assert_eq!(agent["meant"], serde_json::Value::Null);
    assert!(service.answer(&json!({"op":"fit.measure", "project":handle, "model":"tool", "a":"pump", "b":"absent"})).is_err());
    for invalid in [
        json!({"view": "fit", "name": "tool", "fixed": "cover"}),
        json!({"view": "fit", "name": "tool", "moving": "pump", "fixed": "PUMP"}),
        json!({"view": "fit", "name": "tool", "moving": "*", "fixed": "cover"}),
        json!({"view": "3d", "name": "tool", "moving": "pump"}),
    ] {
        assert!(resolve(invalid).is_err());
    }
    // Work the service started in the background (model history, checks) may still be writing
    // to the cache as it winds down, so the folder is removed as far as it can be.
    drop(service);
    let _ = fs::remove_dir_all(cache);
}
