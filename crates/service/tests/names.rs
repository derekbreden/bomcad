//! Every request that takes a name finds it by the project's one lookup, and refuses one it
//! cannot find, or finds more than once, in the same words. On a copy of the sample.
use bomcad_service::Service;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().to_path_buf()
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn call(service: &Service, request: Value) -> Value {
    serde_json::from_str(&service.call(&request.to_string())).unwrap()
}

fn ask(service: &Service, request: Value) -> Value {
    let reply = call(service, request.clone());
    assert_eq!(reply["ok"], true, "{request} → {reply}");
    reply["result"].clone()
}

#[test]
fn every_name_taking_request_finds_names_alike() {
    let dir = std::env::temp_dir().join(format!("bomcad-names-sample-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("pump-mount");
    copy_folder(&repo().join("examples/pump-mount"), &root);
    std::fs::copy(root.join("cad/bracket.stl"), root.join("cad/twin.stl")).unwrap();
    std::fs::create_dir_all(root.join("spare")).unwrap();
    std::fs::copy(root.join("cad/bracket.stl"), root.join("spare/twin.stl")).unwrap();
    let root = root.canonicalize().unwrap();
    let service = Service::new(&dir.join("cache")).unwrap();
    let p = ask(&service, json!({"op": "project.open", "root": root}))["project"].as_str().unwrap().to_owned();

    let record = ask(&service, json!({"op": "view.details", "project": p, "view": {"view": "parts", "name": "screw"}}));
    assert_eq!(record["item"]["name"], "PM-0005");
    assert_eq!(record["item"]["views"], json!([]));
    let assembly = ask(&service, json!({"op": "part.details", "project": p, "name": "PM-0001"}));
    let children = assembly["sections"].as_array().unwrap().iter().find(|section| section["title"] == "Contains and used in").unwrap();
    assert!(children["rows"][0]["links"].as_array().unwrap().iter().any(|link| link["view"] == json!({"view": "parts", "name": "PM-0005"})));

    for name in ["PM-0003", "pm-0003", "cad/bracket.stl", "Bracket", "bracket", "cad/bracket", "bracket.stl"] {
        let staged = ask(&service, json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": name}}));
        assert_eq!(staged["view"]["name"], name, "the name is kept as given");
        assert!(staged["stage"]["scene"]["file"].as_str().unwrap().ends_with("cad/bracket.stl"), "{name}: {staged}");
        assert_eq!(ask(&service, json!({"op": "part.details", "project": p, "name": name}))["item"]["name"], "PM-0003", "{name}");
        assert_eq!(ask(&service, json!({"op": "print.summary", "project": p, "name": name}))["plate"], 1, "{name}");
        assert!(ask(&service, json!({"op": "versions.list", "project": p, "name": name}))["file"].as_str().unwrap().ends_with("cad/bracket.stl"), "{name}");
        let info = ask(&service, json!({"op": "info", "project": p, "name": name}));
        assert!(info.to_string().contains("bracket.stl"), "{name}: {info}");
    }
    for name in ["assembly", "cad/pump-mount", "pump-mount", "Pump  MOUNT"] {
        let staged = ask(&service, json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": name}}));
        assert!(staged["stage"]["scene"]["file"].as_str().unwrap().ends_with("cad/pump-mount.mesh"), "{name}: {staged}");
    }
    assert_eq!(ask(&service, json!({"op": "bom", "project": p, "name": "pump mount"}))["of"][0]["id"], "PM-0001");

    let fit = ask(&service, json!({"op": "fit.measure", "project": p, "a": "Pump", "b": "bracket"}));
    assert_eq!((fit["a"].as_str(), fit["b"].as_str()), (Some("pump"), Some("bracket")), "a part's name on a side stands for its solids");
    let choices = ask(&service, json!({"op": "fit.choices", "project": p, "name": "Pump", "neighbours": false}));
    assert_eq!(choices["side"], json!(["pump"]));
    assert!(choices["fits"].as_array().unwrap().iter().any(|f| f["id"] == "pump-on-bracket"), "{choices}");
    let fit = ask(&service, json!({"op": "fit.measure", "project": p, "a": "pump", "b": "screw-*"}));
    assert_eq!(fit["b"], "screw-*", "a glob stays a glob");

    let refused = call(&service, json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "Brackt"}}));
    assert_eq!(refused["error"]["code"], "not_found");
    assert_eq!(refused["error"]["message"], "no part or file named \"Brackt\"");
    assert!(refused["error"]["hint"].as_str().unwrap().starts_with("nearest: bracket"), "{refused}");
    for request in [
        json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "twin"}}),
        json!({"op": "part.details", "project": p, "name": "twin.stl"}),
        json!({"op": "versions.list", "project": p, "name": "twin"}),
        json!({"op": "info", "project": p, "name": "twin"}),
    ] {
        let refused = call(&service, request.clone());
        assert_eq!(refused["error"]["code"], "ambiguous", "{request} → {refused}");
        assert!(refused["error"]["message"].as_str().unwrap().ends_with("the file name of 2 models: cad/twin.stl, spare/twin.stl"), "{refused}");
    }

    let project = bomcad_project::Project::open(&root, &Default::default()).unwrap();
    let names = ["PM-0003", "pm-0003", "cad/bracket.stl", "assembly", "Bracket", "cad/pump-mount", "pump-mount"];
    let rounds = 2000;
    let started = Instant::now();
    for _ in 0..rounds {
        for name in names {
            assert!(matches!(project.find(name), bomcad_project::Found::Part(_)), "{name}");
        }
    }
    let each = started.elapsed() / (rounds * names.len() as u32);
    let started = Instant::now();
    let rounds_resolved = 200;
    for _ in 0..rounds_resolved {
        ask(&service, json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "Bracket"}}));
    }
    let resolved = started.elapsed() / rounds_resolved;
    println!("on the sample a lookup takes {each:?}; view.resolve of \"Bracket\" through the engine {resolved:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
