//! The loop a person or an agent runs on a copy of the sample with nothing but Python and one
//! engine: change a dimension in `pump_mount.py`, run it, and the open project sees the new
//! model, the print check fails with what to do next, and the bracket compares as changed.
use bomcad_service::Service;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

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

fn ask(service: &Service, request: Value) -> Value {
    let reply: Value = serde_json::from_str(&service.call(&request.to_string())).unwrap();
    assert_eq!(reply["ok"], true, "{request} → {reply}");
    reply["result"].clone()
}

/// The versions the engine keeps of a part's model, once it has noted at least `n`.
fn versions(service: &Service, p: &str, name: &str, n: usize) -> Value {
    for _ in 0..400 {
        let listed = ask(service, json!({"op": "versions.list", "project": p, "name": name}));
        if listed["versions"].as_array().is_some_and(|v| v.len() >= n) {
            return listed;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the engine did not keep {n} versions of {name}");
}

#[test]
fn a_dimension_changed_in_the_script_reaches_the_checks_and_the_comparison() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 is not on this machine; the sample's rebuild is not tested");
        return;
    }
    let dir = std::env::temp_dir().join(format!("bomcad-sample-loop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("pump-mount");
    copy_folder(&repo().join("examples/pump-mount"), &root);
    let root = root.canonicalize().unwrap();
    let service = Service::new(&dir.join("cache")).unwrap();

    let p = ask(&service, json!({"op": "project.open", "root": root}))["project"].as_str().unwrap().to_owned();
    let run = |id: &str| ask(&service, json!({"op": "check.run", "project": p, "id": id}))["checks"][0].clone();
    assert_eq!(run("print:PM-0003")["state"], "pass", "the slice is of the bracket as it is");
    ask(&service, json!({"op": "info", "project": p, "name": "PM-0003"}));
    versions(&service, &p, "PM-0003", 1);

    let script = root.join("pump_mount.py");
    let text = std::fs::read_to_string(&script).unwrap();
    assert!(text.contains("FOOT_T = 4.0\n"));
    std::fs::write(&script, text.replace("FOOT_T = 4.0\n", "FOOT_T = 6.0\n")).unwrap();
    let rebuilt = Command::new("python3").arg("-I").arg(&script).current_dir(&root).output().unwrap();
    assert!(rebuilt.status.success(), "{}", String::from_utf8_lossy(&rebuilt.stderr));

    let refreshed = ask(&service, json!({"op": "project.refresh", "project": p}));
    let models: Vec<&str> = refreshed["changed"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["kind"] == "model")
        .flat_map(|c| c["names"].as_array().unwrap().iter().filter_map(Value::as_str))
        .collect();
    assert!(models.contains(&"PM-0003") && models.contains(&"PM-0001"), "{refreshed}");

    let summary = ask(&service, json!({"op": "print.summary", "project": p, "name": "PM-0003"}));
    assert_eq!(summary["stale"], true, "{summary}");
    assert!(summary["slice"]["next"].as_str().is_some_and(|n| !n.is_empty()), "{summary}");
    let check = run("print:PM-0003");
    assert_eq!(check["state"], "fail", "{check}");
    assert!(!check["measured"].as_str().unwrap().contains(".stl"), "the sentence names no file: {check}");
    assert_eq!(check["next"], summary["slice"]["next"], "{check}");

    ask(&service, json!({"op": "info", "project": p, "name": "PM-0003"}));
    versions(&service, &p, "PM-0003", 2);
    let compared = ask(&service, json!({"op": "compare.summary", "project": p, "name": "PM-0003"}));
    let s = &compared["summary"];
    assert_eq!(s["changed"].as_u64(), Some(1), "{s}");
    assert!(s["added_mm3"].as_f64().unwrap() > 0.0, "a thicker foot adds material: {s}");

    // The script run again writes the same files anew: each is still one change on disk.
    std::thread::sleep(Duration::from_millis(1100));
    let again = Command::new("python3").arg("-I").arg(&script).current_dir(&root).output().unwrap();
    assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
    ask(&service, json!({"op": "project.refresh", "project": p}));
    let listed = ask(&service, json!({"op": "changes.list", "project": p}));
    let mut files: Vec<&str> = listed["on_disk"].as_array().unwrap().iter().filter_map(|e| e["file"].as_str()).collect();
    files.sort_unstable();
    assert_eq!(files, ["cad/bracket.stl", "cad/pump-mount.mesh"], "{listed}");
    assert_eq!(listed["on_disk"][0]["previous"], true, "the bracket's earlier version is kept: {listed}");

    drop(service);
    let _ = std::fs::remove_dir_all(&dir);
}
