//! Every answer is about the folder as it is now: one long-lived engine, a file changed, and a
//! request at once, with no refresh between them.
use bomcad_service::Service;
use serde_json::{Value, json};
use std::path::PathBuf;

struct Engine {
    service: Service,
    cache: PathBuf,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cache);
    }
}

impl Engine {
    fn ask(&self, request: Value) -> Value {
        let reply: Value = serde_json::from_str(&self.service.call(&request.to_string())).unwrap();
        assert_eq!(reply["ok"], true, "{request} → {reply}");
        reply["result"].clone()
    }
}

fn ids(list: &Value, key: &str, id: &str) -> Vec<String> {
    list[key].as_array().unwrap().iter().filter_map(|c| c[id].as_str().map(str::to_owned)).collect()
}

#[test]
fn every_change_to_the_folder_is_seen_by_the_next_request() {
    let cache = std::env::temp_dir().join(format!("bomcad-fresh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let e = Engine { service: Service::new(&cache).unwrap(), cache: cache.canonicalize().unwrap() };
    let root = PathBuf::from(e.ask(json!({"op": "project.sample"}))["root"].as_str().unwrap());
    let open = e.ask(json!({"op": "project.open", "root": root}));
    let p = open["project"].as_str().unwrap().to_owned();
    assert_eq!(open["counts"]["rules"], 3);
    assert_eq!(e.ask(json!({"op": "project.open", "root": root}))["project"], p, "a second open answers from what is held");

    let rules = root.join("bomcad.rules.toml");
    let text = std::fs::read_to_string(&rules).unwrap();
    std::fs::write(&rules, format!("{text}\n[[rule]]\nname = \"pump slides out 30 mm along x\"\nmove = \"pump\"\nby = [30.0, 0.0, 0.0]\nagainst = \"*\"\nmax = 0.0\n")).unwrap();
    let checks = e.ask(json!({"op": "checks.list", "project": p}));
    assert!(ids(&checks, "checks", "id").contains(&"rule:pump-slides-out-30-mm-along-x".to_owned()), "a rule added: {checks}");

    let folder = root.join("changes/2026-12-11-1200-longer-screws");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("entry.md"), "---\ntitle: Longer screws\ndate: 2026-12-11T12:00:00Z\n---\n\nM4 × 12.\n").unwrap();
    let changes = e.ask(json!({"op": "changes.list", "project": p}));
    assert!(ids(&changes, "changes", "id").contains(&"2026-12-11-1200-longer-screws".to_owned()), "a change added: {changes}");
    std::fs::write(folder.join("entry.md"), "---\ntitle: Longer screws, M4 × 12\ndate: 2026-12-11T12:00:00Z\n---\n\nM4 × 12.\n").unwrap();
    let change = e.ask(json!({"op": "change.get", "project": p, "id": "2026-12-11-1200-longer-screws"}));
    assert_eq!(change["title"], "Longer screws, M4 × 12", "a change's entry written in place");

    std::fs::copy(root.join("cad/bracket.stl"), root.join("cad/spacer.stl")).unwrap();
    let parts = e.ask(json!({"op": "parts.list", "project": p, "query": "spacer"}));
    assert!(parts.to_string().contains("cad/spacer.stl"), "a model added: {parts}");

    let catalog = root.join("parts.json");
    let text = std::fs::read_to_string(&catalog).unwrap();
    std::fs::write(&catalog, text.replacen("\"parts\": [", "\"parts\": [\n    { \"id\": \"PM-0008\", \"name\": \"Washer\", \"kind\": \"bought\" },", 1)).unwrap();
    let details = e.ask(json!({"op": "part.details", "project": p, "name": "PM-0008"}));
    assert_eq!(details["item"]["name"], "PM-0008", "a catalog entry added");

    let manifest = root.join("bomcad.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, text.replace("name = \"Pump mount\"", "name = \"Pump mount, rev B\"")).unwrap();
    let open = e.ask(json!({"op": "project.open", "root": root}));
    assert_eq!((open["name"].as_str(), open["project"].as_str()), (Some("Pump mount, rev B"), Some(p.as_str())), "bomcad.toml edited");

    std::fs::remove_file(root.join("cad/spacer.stl")).unwrap();
    let parts = e.ask(json!({"op": "parts.list", "project": p, "query": "spacer"}));
    assert!(!parts.to_string().contains("cad/spacer.stl"), "a model removed: {parts}");
}

#[test]
fn a_print_is_judged_by_the_model_it_carries_not_by_file_times() {
    let cache = std::env::temp_dir().join(format!("bomcad-slices-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let e = Engine { service: Service::new(&cache).unwrap(), cache: cache.canonicalize().unwrap() };
    let root = PathBuf::from(e.ask(json!({"op": "project.sample"}))["root"].as_str().unwrap());
    let model = root.join("cad/bracket.stl");
    let hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    std::fs::File::options().write(true).open(root.join("prints/bracket.gcode.3mf")).unwrap().set_modified(hours_ago).unwrap();
    let p = e.ask(json!({"op": "project.open", "root": root}))["project"].as_str().unwrap().to_owned();
    let check = |e: &Engine| e.ask(json!({"op": "check.run", "project": p, "id": "print:PM-0003"}))["checks"][0].clone();
    let now = check(&e);
    assert_eq!(now["state"], "pass", "sliced long before the model's file time, as a clone may leave it: {now}");
    assert_eq!(now["measured"], "The slice holds the model as it is now");
    assert_eq!(now["evidence"]["said"], "matching geometry · 12720 mm³, 7316 mm², 40 × 40 × 43.5 mm");
    let summary = e.ask(json!({"op": "print.summary", "project": p, "name": "PM-0003"}));
    assert_eq!((summary["stale"].clone(), summary["slice"]["state"].clone()), (json!(false), json!("current")));
    assert_eq!(summary["slice"]["verdict"], "Matches the current model");

    // The foot 1 mm thicker: every vertex at its top moves up.
    let mut stl = std::fs::read(&model).unwrap();
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    for t in 0..count {
        for v in 0..3 {
            let at = 84 + t * 50 + 12 + v * 12 + 8;
            let z = f32::from_le_bytes(stl[at..at + 4].try_into().unwrap());
            if (z - 9.0).abs() < 1e-3 {
                stl[at..at + 4].copy_from_slice(&10.0f32.to_le_bytes());
            }
        }
    }
    std::fs::write(&model, stl).unwrap();
    let stale = check(&e);
    assert_eq!(stale["state"], "fail", "{stale}");
    assert_eq!(stale["measured"], "The slice holds a different shape than the model", "{stale}");
    assert!(stale["evidence"]["said"].as_str().unwrap().starts_with("the slice carries a model of 12720 mm³"), "{stale}");
    assert_eq!(stale["evidence"]["next"], "slice cad/bracket.stl again and save the slice as prints/bracket.gcode.3mf");
    assert_eq!(stale["next"], stale["evidence"]["next"]);
    let summary = e.ask(json!({"op": "print.summary", "project": p, "name": "PM-0003"}));
    assert_eq!((summary["stale"].clone(), summary["slice"]["next"].clone()), (json!(true), stale["evidence"]["next"].clone()));
    assert_eq!(summary["slice"]["verdict"], "Older than the model: slice again");
}
