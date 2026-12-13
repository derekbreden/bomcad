//! The inspector's links navigate real catalog objects. Arbitrary fields remain available
//! in part.details for agents, without having to parse those fields in the app.
use bomcad_service::Service;
use serde_json::{Value, json};
use std::{fs, path::Path};

fn section<'a>(answer: &'a Value, name: &str) -> &'a [Value] {
    answer["sections"].as_array().unwrap().iter().find(|s| s["title"] == name).unwrap()["rows"].as_array().unwrap()
}

#[test]
fn an_assembly_exposes_documents_components_and_named_navigation() {
    let cache = std::env::temp_dir().join(format!("bomcad-inspector-{}", std::process::id()));
    let service = Service::new(&cache).unwrap();
    let root = cache.join("project");
    let parts = root.join("parts");
    fs::create_dir_all(&parts).unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount");
    fs::copy(sample.join("cad/pump-mount.mesh"), parts.join("mount.step.mesh")).unwrap();
    fs::copy(sample.join("cad/bracket.stl"), parts.join("fixture.stl")).unwrap();
    fs::copy(sample.join("prints/bracket.gcode.3mf"), parts.join("bracket.gcode.3mf")).unwrap();
    fs::write(parts.join("list.md"), "## Parts list").unwrap();
    fs::write(parts.join("instructions.md"), "# Assembly").unwrap();
    fs::write(root.join("bomcad.toml"), "[parts]\nfile = \"parts/items.json\"\nbase = \"parts\"\n").unwrap();
    let catalog = json!({
        "schema": 1, "roots": ["mount"], "parts": [
            {"id": "mount", "name": "Pump mount", "kind": "assembly",
             "models": [{"file": "mount.step", "groups": [{"name": "Hardware", "solids": ["screw-*", "washer-*"]}]}],
             "documents": [{"title": "Instructions", "file": "instructions.md"}],
             "bom": {"source": "list.md", "items": [
                 {"part": "bracket", "quantity": 1, "solids": ["bracket"]},
                 {"part": "fixture", "quantity": 1, "solids": ["base"]},
                 {"part": "screw", "quantity": 2, "solids": ["screw-*"]},
                 {"part": "pump", "quantity": 1, "solids": ["pump"]}
             ]},
             "relations": [
                 {"kind": "used-with", "material": "screw"}, {"kind": "used-with", "part": "screw"},
                 {"kind": "tool-for", "part": "mount"}, {"kind": "tool-for", "part": "missing"}
             ],
             "contexts": [{"material": "fixture"}]},
            {"id": "bracket", "name": "Support", "kind": "made", "prints": [{"file": "bracket.gcode.3mf"}]},
            {"id": "fixture", "name": "Fixture", "kind": "tool", "models": [{"file": "fixture.stl"}]},
            {"id": "screw", "name": "Socket screw", "kind": "bought"},
            {"id": "pump", "name": "Pump", "kind": "bought", "models": [{"file": "fixture.stl"}]}
        ]
    });
    fs::write(parts.join("items.json"), catalog.to_string()).unwrap();
    let handle = service.answer(&json!({"op": "project.open", "root": root})).unwrap()["project"].clone();
    let details = |view: Value| service.answer(&json!({"op": "view.details", "project": handle, "view": view})).unwrap();
    let panel = details(json!({"view": "3d", "name": "mount"}));
    assert!(panel["sections"].as_array().unwrap().iter().all(|s| s["title"] != "More"));
    assert_eq!(section(&panel, "Model")[0]["value"], "parts/mount.step.mesh");
    assert_eq!(section(&panel, "Documents"), &[json!({"label": "Instructions", "value": "parts/instructions.md"}), json!({"label": "Parts list", "value": "parts/list.md"})]);
    assert_eq!(section(&panel, "Groups")[0]["links"][0]["view"], json!({"view":"3d","name":"mount","only":["screw-*","washer-*"]}));
    let related = section(&panel, "Related parts");
    assert_eq!(related.len(), 2);
    assert_eq!(related[0]["label"], "Shown in");
    assert_eq!(related[0]["links"][0]["view"], json!({"view":"3d","name":"fixture"}));
    assert_eq!(related[1], json!({"label": "Used with", "links": [{"title": "Socket screw", "view": {"view": "parts", "name": "screw"}}]}));
    let print = &panel["components"][0]["print"];
    assert_eq!(print, &json!({"view": "print", "name": "mount", "component": "bracket"}));
    let printed = details(print.clone());
    assert_eq!(printed["item"]["name"], "bracket");
    assert!(section(&printed, "Print").iter().any(|r| r["label"] == "Layers"));
    assert_eq!(panel["components"][1]["print"], json!({"view": "print", "name": "fixture"}));
    let unsliced = details(panel["components"][1]["print"].clone());
    assert!(unsliced["sections"].as_array().unwrap().iter().all(|s| s["title"] != "Print"));
    assert!(panel["components"][2].get("print").is_none());
    assert!(panel["components"][3].get("print").is_none());
    let first = details(json!({"view": "fit", "name": "mount", "moving": "pump"}));
    assert_eq!(section(&first, "Fit")[0]["value"], "pump");
    let pair = details(json!({"view": "fit", "name": "mount", "moving": "pump", "fixed": "cover"}));
    assert!(section(&pair, "Fit").iter().all(|r| r["label"] != "Meant"));
    assert_eq!(section(&pair, "Sides")[1]["value"], "cover");
    let raw = service.answer(&json!({"op":"part.details","project":handle,"name":"mount"})).unwrap();
    assert!(section(&raw, "More").iter().any(|r| r["label"] == "relations"));
    // Work the service started in the background (model history, checks) may still be writing
    // to the cache as it winds down, so the folder is removed as far as it can be.
    drop(service);
    let _ = fs::remove_dir_all(cache);
}
