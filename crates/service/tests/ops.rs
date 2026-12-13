//! Every op against the two example projects, each reply checked for what it means. Each test
//! also writes its op's reply to `fixtures/<op>.json`, with paths and times made the same on
//! every machine, for the app's tests to decode.
use bomcad_service::Service;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().to_path_buf()
}

struct Engine {
    service: Service,
    cache: PathBuf,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cache);
    }
}

fn engine() -> Engine {
    let cache = std::env::temp_dir().join(format!("bomcad-service-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&cache);
    let service = Service::new(&cache).unwrap();
    let cache = cache.canonicalize().unwrap();
    Engine { service, cache }
}

impl Engine {
    fn reply(&self, request: Value) -> Value {
        serde_json::from_str(&self.service.call(&request.to_string())).unwrap()
    }

    fn ask(&self, request: Value) -> Value {
        let reply = self.reply(request.clone());
        assert_eq!(reply["ok"], true, "{request} → {reply}");
        reply["result"].clone()
    }

    fn fail(&self, request: Value) -> Value {
        let reply = self.reply(request.clone());
        assert_eq!(reply["ok"], false, "{request} → {reply}");
        reply["error"].clone()
    }

    /// The sample, unpacked and opened: its root and handle.
    fn sample(&self) -> (PathBuf, String) {
        let root = PathBuf::from(self.ask(json!({"op": "project.sample"}))["root"].as_str().unwrap());
        let open = self.ask(json!({"op": "project.open", "root": root}));
        (root, open["project"].as_str().unwrap().to_owned())
    }

    /// Writes `reply` as the fixture for `op`, with machine-specific values replaced.
    fn fixture(&self, op: &str, reply: &Value, root: &Path) {
        fn clean(value: &mut Value, swaps: &[(String, &str)]) {
            match value {
                Value::String(s) => {
                    for (from, to) in swaps {
                        if s.contains(from.as_str()) {
                            *s = s.replace(from.as_str(), to);
                        }
                    }
                    // A thumbnail's name is a digest of its model and look; a time read is now.
                    if s.starts_with("/path/to/cache/thumbs/") {
                        *s = "/path/to/cache/thumbs/thumbnail.png".into();
                    }
                    *s = steady_times(s);
                }
                Value::Array(items) => items.iter_mut().for_each(|v| clean(v, swaps)),
                Value::Object(map) => {
                    if map.get("label").and_then(Value::as_str) == Some("Measured at") {
                        map.insert("value".into(), json!("2025-12-10 09:30 UTC"));
                        if let Some(time) = map.get_mut("time") {
                            *time = json!("2025-12-10T09:30:00Z");
                        }
                    }
                    for (key, v) in map.iter_mut() {
                        if ["elapsed_ms", "took_ms", "load_ms"].contains(&key.as_str()) && v.is_number() {
                            *v = json!(1.0);
                        } else if (key == "modified" || key == "at") && v.is_number() {
                            *v = json!(1765359000.0);
                        } else if key == "resident" && v.is_boolean() {
                            *v = json!(true);
                        } else {
                            clean(v, swaps);
                        }
                    }
                }
                _ => (),
            }
        }
        let mut reply = reply.clone();
        let swaps = [(root.to_string_lossy().into_owned(), "/path/to/project"), (self.cache.to_string_lossy().into_owned(), "/path/to/cache")];
        clean(&mut reply, &swaps);
        let text = serde_json::to_string_pretty(&reply).unwrap() + "\n";
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(format!("{op}.json"));
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }
}

/// `text` with every time written `YYYY-MM-DD HH:MM UTC` made one fixed time.
fn steady_times(text: &str) -> String {
    let bytes = text.as_bytes();
    let shape = b"0000-00-00 00:00 UTC";
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let fits = bytes.len() >= i + shape.len()
            && shape.iter().zip(&bytes[i..i + shape.len()]).all(|(want, got)| if *want == b'0' { got.is_ascii_digit() } else { want == got });
        if fits {
            out.push_str("2025-12-10 09:30 UTC");
            i += shape.len();
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

fn titles(list: &Value) -> Vec<String> {
    list["sections"].as_array().unwrap().iter().map(|s| s["title"].as_str().unwrap().to_owned()).collect()
}

fn names(section: &Value) -> Vec<&str> {
    section["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect()
}

fn section<'a>(details: &'a Value, title: &str) -> &'a Value {
    details["sections"].as_array().unwrap().iter().find(|s| s["title"] == title).unwrap_or_else(|| panic!("no section {title} in {details}"))
}

fn value<'a>(section: &'a Value, label: &str) -> &'a str {
    section["rows"].as_array().unwrap().iter().find(|r| r["label"] == label).and_then(|r| r["value"].as_str()).unwrap_or_else(|| panic!("no row {label} in {section}"))
}

#[test]
fn the_sample_opens_with_everything_in_its_place() {
    let e = engine();
    let sample = e.reply(json!({"op": "project.sample"}));
    let root = PathBuf::from(sample["result"]["root"].as_str().unwrap());
    assert!(root.join("parts.json").is_file());
    e.fixture("project.sample", &sample, &root);
    let reply = e.reply(json!({"op": "project.open", "root": root}));
    e.fixture("project.open", &reply, &root);
    let open = &reply["result"];
    assert_eq!((open["id"].as_str(), open["name"].as_str()), (Some("pump-mount"), Some("Pump mount")));
    assert_eq!(open["places"], json!(["parts", "build", "checks", "changes", "guides"]));
    assert_eq!(open["problems"], json!([]));
    assert_eq!(open["counts"]["parts"], 8);
    assert_eq!(open["counts"]["kinds"], json!({"assembly": 1, "made": 3, "bought": 3, "tool": 1}));
    assert_eq!((open["counts"]["fits"].as_u64(), open["counts"]["rules"].as_u64()), (Some(2), Some(3)));
    let again = e.ask(json!({"op": "project.open", "root": root}));
    assert_eq!(again["project"], open["project"], "opening an open root returns the same handle");
    let handle = open["project"].as_str().unwrap();
    let closed = e.reply(json!({"op": "project.close", "project": handle}));
    e.fixture("project.close", &closed, &root);
    assert_eq!(closed["result"], json!({}));
    let gone = e.fail(json!({"op": "parts.list", "project": handle}));
    assert_eq!(gone["code"], "not_found");
}

#[test]
fn parts_are_listed_roots_first_then_by_kind() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "parts.list", "project": p}));
    e.fixture("parts.list", &reply, &root);
    let list = &reply["result"];
    assert_eq!(titles(list), ["Products", "Made", "Bought", "Tools"]);
    let sections = list["sections"].as_array().unwrap();
    assert_eq!(names(&sections[0]), ["PM-0001"]);
    assert_eq!(names(&sections[1]), ["PM-0002", "PM-0003", "PM-0006"]);
    assert_eq!(names(&sections[2]), ["PM-0004", "PM-0005", "PM-0008"]);
    assert_eq!(names(&sections[3]), ["PM-0007"]);
    let bracket = &sections[1]["items"][1];
    assert_eq!((bracket["title"].as_str(), bracket["subtitle"].as_str(), bracket["kind"].as_str()), (Some("Bracket"), Some("PM-0003"), Some("made")));
    assert_eq!(bracket["views"], json!(["3d", "print", "fit"]));
    assert_eq!(bracket["marks"], json!({"print": true, "failing": false, "assembly": true}), "made from filament its bom lists");
    let screw = &sections[2]["items"][1];
    assert_eq!(screw["views"], json!([]), "a bought part with no model has no view");
    let found = e.ask(json!({"op": "parts.list", "project": p, "query": "SCREW"}));
    assert_eq!(titles(&found), ["Bought", "Tools"], "the jig's description names screw holes");
    assert_eq!(names(&found["sections"][0]), ["PM-0005"]);
    let none = e.ask(json!({"op": "parts.list", "project": p, "query": "zzz"}));
    assert_eq!(none["sections"], json!([]));
}

#[test]
fn details_read_the_model_and_the_catalog() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "part.details", "project": p, "name": "PM-0001"}));
    e.fixture("part.details", &reply, &root);
    let details = &reply["result"];
    assert_eq!(details["item"]["name"], "PM-0001");
    assert_eq!(value(section(details, "Identity"), "Kind"), "assembly");
    let model = section(details, "Model");
    assert_eq!(value(model, "File"), "cad/pump-mount.mesh");
    assert_eq!(value(model, "Size"), "100 × 60 × 50.5 mm");
    assert_eq!(value(model, "Solids"), "6");
    assert_eq!(value(section(details, "Groups"), "Fasteners"), "screw-*", "a model's groups have a section of their own");
    assert!(model["rows"].as_array().unwrap().iter().all(|r| !r["label"].as_str().unwrap().starts_with("Group")));
    let contains = &section(details, "Contains and used in")["rows"][0];
    let children: Vec<&str> = contains["links"].as_array().unwrap().iter().map(|l| l["title"].as_str().unwrap()).collect();
    assert_eq!(children, ["1 × Base plate", "1 × Bracket", "1 × Pump", "2 × Screw, M4 × 10, socket head", "1 × Cover"]);
    assert_eq!(contains["links"][1]["view"], json!({"view": "3d", "name": "PM-0003"}));
    let guides = &section(details, "Documents")["rows"][0];
    assert_eq!(guides["links"][0]["view"], json!({"view": "guide", "name": "docs/assembly.pdf"}));

    let base = e.ask(json!({"op": "part.details", "project": p, "name": "base"}));
    assert_eq!(base["item"]["name"], "PM-0002", "an alias finds its part");
    assert_eq!(value(section(&base, "Model"), "Size"), "100 × 60 × 5 mm");
    assert_eq!(value(section(&base, "Model"), "Solids"), "1 of 6");
    assert_eq!(value(section(&base, "More"), "finish"), "clear anodized");
    let used = &section(&base, "Contains and used in")["rows"][0];
    assert_eq!((used["label"].as_str(), used["links"][0]["title"].as_str()), (Some("Used in"), Some("Pump mount")));

    let missing = e.fail(json!({"op": "part.details", "project": p, "name": "PM-0009"}));
    assert_eq!(missing["code"], "not_found");
    assert!(missing["hint"].as_str().unwrap().starts_with("nearest: PM-000"), "{missing}");
}

#[test]
fn a_thumbnail_is_drawn_once_and_announced() {
    let e = engine();
    let (root, p) = e.sample();
    let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
    let sink = heard.clone();
    e.service.subscribe(move |event| sink.lock().unwrap().push(serde_json::from_str(event).unwrap()));
    let reply = e.reply(json!({"op": "thumb", "project": p, "name": "PM-0003", "px": 64}));
    let path = PathBuf::from(reply["result"]["path"].as_str().unwrap());
    e.fixture("thumb", &reply, &root);
    let png = std::fs::read(&path).unwrap();
    assert_eq!(&png[1..4], b"PNG");
    let (width, height) = (u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap()));
    assert_eq!((width, height, png[25]), (64, 48, 6), "64 × 48, RGBA");
    let events: Vec<Value> = heard.lock().unwrap().iter().filter(|e| e["event"] == "thumb.ready").cloned().collect();
    assert_eq!(events, [json!({"event": "thumb.ready", "project": p, "name": "PM-0003", "path": path})]);
    let again = e.ask(json!({"op": "thumb", "project": p, "name": "PM-0003", "px": 64}));
    assert_eq!(again["path"], json!(path));
    let list = e.ask(json!({"op": "parts.list", "project": p}));
    assert_eq!(list["sections"][1]["items"][1]["thumb"], json!(path), "the list carries a thumbnail once drawn");
    assert!(list["sections"][1]["items"][0].get("thumb").is_none());
    let none = e.fail(json!({"op": "thumb", "project": p, "name": "PM-0005", "px": 64}));
    assert_eq!(none["code"], "not_found");
    let big = e.fail(json!({"op": "thumb", "project": p, "name": "PM-0003", "px": 9000}));
    assert_eq!(big["code"], "bad_request");
}

#[test]
fn links_parse_and_format() {
    let e = engine();
    let root = repo();
    let reply = e.reply(json!({"op": "link.parse", "link": "https://bomcad.com/open#3d/PM-0003?cam=1,-1,0.6&highlight=bracket"}));
    e.fixture("link.parse", &reply, &root);
    assert_eq!(reply["result"]["view"], json!({"view": "3d", "name": "PM-0003", "cam": [1, -1, 0.6], "highlight": ["bracket"]}));
    let reply = e.reply(json!({"op": "link.format", "view": {"view": "fit", "name": "pump-on-bracket", "pose": "apart"}, "carrier": "direct"}));
    e.fixture("link.format", &reply, &root);
    assert_eq!(reply["result"]["link"], "bomcad:fit/pump-on-bracket?pose=apart");
    let refused = e.fail(json!({"op": "link.parse", "link": "bomcad:3d/x?layer=2"}));
    assert_eq!((refused["code"].as_str(), refused["message"].as_str()), (Some("bad_request"), Some("layer is an option of print views, not 3d")));
    e.fixture("error", &json!({"ok": false, "elapsed_ms": 1.0, "error": refused}), &root);
    let carrier = e.fail(json!({"op": "link.format", "view": {"view": "parts"}, "carrier": "email"}));
    assert_eq!(carrier["message"], "carrier must be web or direct, not \"email\"");
}

#[test]
fn views_resolve_to_what_a_stage_draws() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "view.resolve", "project": p, "view": {"view": "fit", "name": "pump-on-bracket"}}));
    e.fixture("view.resolve", &reply, &root);
    let fit = &reply["result"];
    assert_eq!(fit["title"], "Pump bolted to the bracket");
    assert_eq!(fit["stage"]["scene"]["file"], json!(root.join("cad/pump-mount.mesh")));
    assert_eq!(fit["stage"]["fit"], json!({"a": ["pump"], "b": ["bracket"], "pull": [1.0, 0.0, 0.0], "meant": [0.05, 0.3]}));
    assert_eq!((fit["view"]["pose"].as_str(), fit["view"]["map"].as_bool(), fit["view"]["project"].as_str()), (Some("seated"), Some(true), Some("pump-mount")));
    let clear = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "fit", "name": "cover-over-pump"}}));
    assert_eq!(clear["stage"]["fit"]["meant"], json!([0.5, null]));
    let pair = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "fit", "name": "pump+cover"}}));
    assert_eq!((pair["stage"]["fit"]["a"].clone(), pair["stage"]["fit"]["b"].clone()), (json!(["pump"]), json!(["cover"])));
    let base = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "PM-0002", "cam": [0, -1, 0]}}));
    assert_eq!((base["title"].as_str(), base["subtitle"].as_str()), (Some("Base plate"), Some("PM-0002 · Pump mount")));
    assert_eq!(base["stage"]["solids"], json!(["base"]));
    assert_eq!((base["view"]["cam"].clone(), base["view"]["edges"].clone()), (json!([0, -1, 0]), json!(true)));
    let print = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "print", "name": "bracket", "layer": 3}}));
    assert_eq!(print["stage"]["print"], json!({"file": root.join("prints/bracket.gcode.3mf"), "plate": 1}));
    assert_eq!(print["stage"]["scene"]["file"], json!(root.join("cad/bracket.stl")));
    assert_eq!((print["view"]["layer"].as_u64(), print["view"]["color"].as_str()), (Some(3), Some("type")));
    let check = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "check", "name": "rule:pump-clears-the-cover-by-1-mm"}}));
    assert_eq!((check["title"].as_str(), check["stage"].clone()), (Some("pump clears the cover by 1 mm"), Value::Null), "a check's title is its statement");
    let check = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "check", "name": "print:PM-0003"}}));
    assert_eq!(check["title"], "Bracket print");
    assert_eq!(e.fail(json!({"op": "view.resolve", "project": p, "view": {"view": "check", "name": "rule:nope"}}))["code"], "not_found");
    let of_part = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "fit", "name": "PM-0004"}}));
    assert_eq!(of_part["title"], "Pump bolted to the bracket", "the part's first declared fit is shown");
    assert_eq!(of_part["stage"]["fit"]["a"], json!(["pump"]));
    assert_eq!(of_part["view"]["name"], "PM-0004");
    let fits: Vec<&str> = of_part["fits"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
    assert_eq!(fits, ["pump-on-bracket", "cover-over-pump"], "and the others are offered");
    let alone = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "fit", "name": "PM-0002"}}));
    assert_eq!((alone["title"].as_str(), alone["subtitle"].as_str()), (Some("Base plate"), Some("PM-0002 · Pump mount")));
    assert_eq!((alone["stage"]["fit"].clone(), alone["stage"]["solids"].clone(), alone["fits"].clone()), (Value::Null, json!(["base"]), json!([])), "no declared fit: the app asks what to check against");
    let nothing = e.fail(json!({"op": "view.resolve", "project": p, "view": {"view": "fit", "name": "nope"}}));
    assert_eq!((nothing["message"].as_str(), nothing["hint"].as_str()), (Some("no fit or part named \"nope\""), Some("the fits are pump-on-bracket, cover-over-pump")));
    let guide = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "guide", "name": "docs/assembly.pdf"}}));
    assert_eq!((guide["title"].as_str(), guide["stage"].clone()), (Some("Assembling the pump mount"), Value::Null));

    let stage = e.service.resolve_stage(&p, &json!({"view": "3d", "name": "cad/pump-mount.mesh"})).unwrap();
    assert_eq!(stage.scene.unwrap().path, root.join("cad/pump-mount.mesh"));
    assert_eq!(stage.title, "Pump mount", "a model file a part shows is that part");
    let fit = e.service.resolve_stage(&p, &json!({"view": "fit", "name": "cover-over-pump"})).unwrap().fit.unwrap();
    assert_eq!((fit.a, fit.b, fit.pull), (vec!["cover".to_owned()], vec!["pump".to_owned()], Some([0.0, 0.0, 1.0])));
    assert!(e.service.resolve_stage(&p, &json!({"view": "3d", "name": "PM-0005"})).is_err());
    assert!(e.service.resolve_stage("p99", &json!({"view": "parts"})).is_err());

    let nothing = e.fail(json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "pmp"}}));
    assert_eq!((nothing["code"].as_str(), nothing["hint"].as_str()), (Some("not_found"), Some("nearest: pump")));
    let bad = e.fail(json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "PM-0002", "layer": 2}}));
    assert_eq!(bad["code"], "bad_request");
}

/// Lists the checks until none is still being measured, for at most a minute.
fn settled(e: &Engine, p: &str) -> Value {
    let started = std::time::Instant::now();
    loop {
        let reply = e.reply(json!({"op": "checks.list", "project": p}));
        if !reply["result"]["checks"].as_array().unwrap().iter().any(|c| c["state"] == "measuring") {
            return reply;
        }
        assert!(started.elapsed().as_secs() < 60, "still measuring after a minute: {reply}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn checks_are_measured_in_the_background_and_listed_at_once() {
    let e = engine();
    let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
    let sink = heard.clone();
    e.service.subscribe(move |event| sink.lock().unwrap().push(serde_json::from_str(event).unwrap()));
    let (root, p) = e.sample();
    let first = e.ask(json!({"op": "checks.list", "project": p}));
    for check in first["checks"].as_array().unwrap() {
        let state = check["state"].as_str().unwrap();
        assert!(state == "pass" || state == "measuring", "{check}");
        if state == "measuring" {
            assert_eq!(check["reason"], "Being measured in the background; this updates on its own.");
        }
    }
    let reply = settled(&e, &p);
    e.fixture("checks.list", &reply, &root);
    let states: Vec<(String, String)> = reply["result"]["checks"].as_array().unwrap().iter().map(|c| (c["id"].as_str().unwrap().to_owned(), c["state"].as_str().unwrap().to_owned())).collect();
    let expect = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    assert_eq!(
        states,
        expect(&[
            ("catalog", "pass"),
            ("rule:pump-clears-the-cover-by-1-mm", "pass"),
            ("rule:no-part-cuts-into-another", "pass"),
            ("rule:pump-slides-out-20-mm-along-x", "pass"),
            ("fit:pump-on-bracket", "pass"),
            ("fit:cover-over-pump", "pass"),
            ("print:PM-0003", "pass"),
            ("solids:PM-0001", "pass"),
        ])
    );
    let events: Vec<Value> = heard.lock().unwrap().iter().filter(|e| e["event"] == "checks.changed").cloned().collect();
    assert_eq!(
        events[0],
        json!({"event": "checks.changed", "project": p, "measuring": 7, "ids": ["rule:pump-clears-the-cover-by-1-mm", "rule:no-part-cuts-into-another", "rule:pump-slides-out-20-mm-along-x", "fit:pump-on-bracket", "fit:cover-over-pump", "print:PM-0003", "solids:PM-0001"]}),
        "the first event names every check to be measured"
    );
    assert_eq!(events.len(), 8, "then one event a check");
    assert_eq!(events[7]["measuring"], 0);
    let listed = &reply["result"]["checks"];
    let one = |id: &str| listed.as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(one("rule:pump-clears-the-cover-by-1-mm")["evidence_view"], json!({"view": "3d", "name": "cad/pump-mount.mesh", "highlight": ["pump", "cover"]}));
    assert_eq!(one("rule:no-part-cuts-into-another")["evidence_view"]["highlight"], json!(["base", "bracket"]), "the worst pair is lit");
    assert_eq!(one("fit:pump-on-bracket")["evidence_view"], json!({"view": "fit", "name": "pump-on-bracket"}));
    assert!((one("fit:pump-on-bracket")["evidence"]["least_mm"].as_f64().unwrap() - 0.2).abs() < 1e-4);
    assert_eq!(one("print:PM-0003")["evidence_view"], json!({"view": "print", "name": "PM-0003"}));
    assert_eq!(one("catalog")["evidence_view"], Value::Null, "the catalog has nothing to draw");
    assert!(one("solids:PM-0001")["at"].as_f64().unwrap() > 1.7e9, "a measured check says when");

    let reply = e.reply(json!({"op": "check.run", "project": p}));
    e.fixture("check.run", &reply, &root);
    let run = &reply["result"]["checks"];
    let state = |id: &str| run.as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(state("fit:pump-on-bracket")["state"], "pass");
    assert!(state("fit:pump-on-bracket")["measured"].as_str().unwrap().starts_with("Fits. Least clearance 0.200 mm (meant 0.05 to 0.30)."));
    assert!(state("fit:cover-over-pump")["measured"].as_str().unwrap().starts_with("Fits. Least clearance 1.500 mm (meant 0.50 and up)."));
    assert!(state("rule:pump-clears-the-cover-by-1-mm")["measured"].as_str().unwrap().starts_with("1.500 mm"));
    assert_eq!(state("solids:PM-0001")["measured"], "6 of 6 solids assigned");
    assert_eq!(state("solids:PM-0001")["evidence_view"], json!({"view": "3d", "name": "PM-0001"}));
    assert_eq!(state("solids:PM-0001")["at"], one("solids:PM-0001")["at"], "inputs unchanged since the background measured it: kept, not measured again");
    assert_eq!(reply["result"]["counts"], json!({"pass": 8}));
    let one_run = e.ask(json!({"op": "check.run", "project": p, "id": "catalog"}));
    assert_eq!(one_run["checks"].as_array().unwrap().len(), 1);
    assert_eq!(e.fail(json!({"op": "check.run", "project": p, "id": "rule:nope"}))["code"], "not_found");

    let rules = root.join("bomcad.rules.toml");
    let text = std::fs::read_to_string(&rules).unwrap();
    std::fs::write(&rules, text.replace("pump clears the cover by 1 mm", "pump clears the cover by one mm")).unwrap();
    let changed = e.ask(json!({"op": "project.refresh", "project": p, "paths": [rules]}));
    assert_eq!(changed["changed"], json!([{"kind": "rules", "names": ["bomcad.rules.toml"]}]));
    let again = settled(&e, &p);
    let after = |id: &str| again["result"]["checks"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(after("rule:pump-clears-the-cover-by-one-mm")["state"], "pass", "the renamed rule is measured");
    assert!(after("rule:pump-clears-the-cover-by-one-mm")["at"].as_f64() > one("rule:pump-clears-the-cover-by-1-mm")["at"].as_f64());
    assert_eq!(after("rule:no-part-cuts-into-another")["at"], one("rule:no-part-cuts-into-another")["at"], "an unchanged rule is not measured again");
    std::fs::write(&rules, text).unwrap();
}

#[test]
fn a_check_with_nothing_to_measure_says_why_in_words() {
    let e = engine();
    let dir = std::env::temp_dir().join(format!("bomcad-unmeasured-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bomcad.rules.toml"), "[[rule]]\nname = \"a clears b\"\ngap = [\"a\", \"b\"]\nmin = 1.0\n").unwrap();
    let root = dir.canonicalize().unwrap();
    let p = e.ask(json!({"op": "project.open", "root": root}))["project"].as_str().unwrap().to_owned();
    let listed = settled(&e, &p);
    let rule = &listed["result"]["checks"][0];
    assert_eq!((rule["state"].as_str(), rule["reason"].as_str()), (Some("unmeasured"), Some("There is no scene to measure: name scene in the rules file or in bomcad.toml.")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fits_and_prints_are_measured_from_their_files() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "fit.measure", "project": p, "fit": "pump-on-bracket"}));
    let fit = &reply["result"];
    assert_eq!((fit["state"].as_str(), fit["meant"].clone(), fit["pull"].clone()), (Some("fits"), json!([0.05, 0.3]), json!([1.0, 0.0, 0.0])));
    assert!((fit["least"]["mm"].as_f64().unwrap() - 0.2).abs() < 1e-4, "{}", fit["least"]);
    assert!((fit["least"]["at"][0].as_f64().unwrap() - 50.2).abs() < 1e-4, "the least is on the pump's end face");
    let mut short = reply.clone();
    short["result"]["report"] = json!("(the fit crate's whole report)");
    e.fixture("fit.measure", &short, &root);
    let pair = e.ask(json!({"op": "fit.measure", "project": p, "a": "cover", "b": "pump"}));
    assert!((pair["least"]["mm"].as_f64().unwrap() - 1.5).abs() < 1e-4);
    assert_eq!(pair["meant"], json!([0.5, null]), "two solids with no fit are meant to be clear");
    assert_eq!(e.fail(json!({"op": "fit.measure", "project": p, "a": "cover"}))["code"], "bad_request");
    assert_eq!(e.fail(json!({"op": "fit.measure", "project": p, "a": "cover", "b": "nothing"}))["code"], "not_found");

    let reply = e.reply(json!({"op": "print.summary", "project": p, "name": "PM-0003"}));
    e.fixture("print.summary", &reply, &root);
    let print = &reply["result"];
    assert_eq!((print["layers"].as_u64(), print["plate"].as_u64(), print["stale"].as_bool()), (Some(156), Some(1), Some(false)), "the bracket in 0.28 mm layers");
    assert_eq!(print["file"], json!(root.join("prints/bracket.gcode.3mf")));
    assert_eq!(print["slicer"], "BambuStudio 02.08.02.61", "a real slice");
    assert_eq!(print["filament"][0]["material"], "PETG");
    assert_eq!(e.fail(json!({"op": "print.summary", "project": p, "name": "PM-0004"}))["code"], "not_found");
}

#[test]
fn changes_guides_and_refresh() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "changes.list", "project": p}));
    e.fixture("changes.list", &reply, &root);
    let change = &reply["result"]["changes"][0];
    assert_eq!((change["id"].as_str(), change["title"].as_str()), (Some("2026-12-10-0930-thicker-foot"), Some("Bracket foot thickened to 4 mm")));
    assert!(Path::new(change["pairs"][0]["before"].as_str().unwrap()).is_file());
    assert!(Path::new(change["pairs"][0]["after"].as_str().unwrap()).is_file());
    let dir = root.join("changes/2026-12-10-0930-thicker-foot");
    assert_eq!(change["pictures"], json!([dir.join("1-after.png"), dir.join("1-before.png"), dir.join("2-after.png"), dir.join("2-before.png")]));
    assert_eq!(
        change["pairs"],
        json!([
            {"label": "1", "number": 1, "caption": "The bracket foot, 3 mm before and 4 mm after", "before": dir.join("1-before.png"), "after": dir.join("1-after.png")},
            {"label": "2", "number": 2, "caption": "The foot from the side, close: 3 mm before, 4 mm after, on the 5 mm base plate", "before": dir.join("2-before.png"), "after": dir.join("2-after.png")}
        ])
    );
    let reply = e.reply(json!({"op": "change.get", "project": p, "id": "2026-12-10-0930-thicker-foot"}));
    e.fixture("change.get", &reply, &root);
    assert!(reply["result"]["body"].as_str().unwrap().starts_with("The 3 mm foot flexed"));
    assert_eq!(reply["result"]["views"][0]["cam"], json!([1, -1.25, 0.8]));
    let reply = e.reply(json!({"op": "guides.list", "project": p}));
    e.fixture("guides.list", &reply, &root);
    let guide = &reply["result"]["guides"][0];
    assert_eq!((guide["name"].as_str(), guide["title"].as_str(), guide["pages"].as_u64()), (Some("docs/assembly.pdf"), Some("Assembling the pump mount"), Some(1)));
    assert_eq!(guide["parts"], json!(["PM-0001", "PM-0003"]));
    assert_eq!(guide["section"], "docs");

    let model = root.join("cad/bracket.stl");
    let bytes = std::fs::read(&model).unwrap();
    std::fs::write(&model, &bytes).unwrap();
    let reply = e.reply(json!({"op": "project.refresh", "project": p, "paths": [model]}));
    e.fixture("project.refresh", &reply, &root);
    assert_eq!(reply["result"]["changed"], json!([{"kind": "model", "names": ["PM-0003"]}]));
    let quiet = e.ask(json!({"op": "project.refresh", "project": p}));
    assert_eq!(quiet["changed"], json!([]));
    let outside = e.fail(json!({"op": "project.refresh", "project": p, "paths": ["/elsewhere/x.stl"]}));
    assert_eq!(outside["code"], "bad_request");
}

#[test]
fn scene_questions_take_a_project_and_a_name() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "gap", "project": p, "name": "PM-0001", "a": "pump", "b": "bracket"}));
    e.fixture("gap", &reply, &root);
    let gap = reply["result"]["data"]["gap"]["clearance_mm"].as_f64().unwrap();
    assert!((gap - 0.2).abs() < 1e-5, "{gap}");
    let by_path = e.ask(json!({"op": "gap", "scene": root.join("cad/pump-mount.mesh"), "a": "cover", "b": "pump"}));
    assert!((by_path["data"]["gap"]["clearance_mm"].as_f64().unwrap() - 1.5).abs() < 1e-5);
    let reply = e.reply(json!({"op": "where", "project": p, "name": "PM-0003"}));
    e.fixture("where", &reply, &root);
    assert_eq!(reply["result"]["data"]["parts"][0]["name"], "bracket");
    let ambiguous = e.fail(json!({"op": "gap", "project": p, "name": "PM-0001", "a": "screw", "b": "base"}));
    assert_eq!(ambiguous["code"], "ambiguous");
    let unknown = e.fail(json!({"op": "gap", "project": p, "name": "PM-0001", "a": "pump", "b": "base", "c": 1}));
    assert_eq!(unknown["code"], "bad_request");
    let relative = e.fail(json!({"op": "info", "scene": "cad/pump-mount.mesh"}));
    assert_eq!(relative["code"], "bad_request");
}

#[test]
fn requests_are_read_strictly() {
    let e = engine();
    let (_, p) = e.sample();
    let error = e.fail(json!({"op": "parts.list", "project": p, "filter": "x"}));
    assert_eq!((error["code"].as_str(), error["message"].as_str()), (Some("bad_request"), Some("parts.list has no key \"filter\"; it takes project, query")));
    let error = e.fail(json!({"op": "thumb", "project": p, "name": "PM-0003", "px": "64"}));
    assert_eq!(error["message"], "px must be a whole number");
    let error = e.fail(json!({"op": "project.open", "root": "examples/bracket"}));
    assert_eq!(error["message"], "root must be an absolute path, not \"examples/bracket\"");
    let error = e.fail(json!({"op": "parts.list"}));
    assert_eq!(error["message"], "parts.list needs project");
    let error = e.fail(json!({"op": "build.plan", "project": p, "quantity": 0}));
    assert_eq!(error["message"], "Choose a build quantity from 1 to 1,000,000.");
}

#[test]
fn the_sample_plans_costs_stock_and_what_to_buy() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "build.plan", "project": p, "quantity": 2}));
    e.fixture("build.plan", &reply, &root);
    let plan = &reply["result"];
    assert_eq!((plan["id"].as_str(), plan["currency"].as_str(), plan["hourlyRate"].as_f64()), (Some("PM-0001"), Some("USD"), Some(40.0)));
    assert_eq!(plan["minutes"], 44.0);
    assert_eq!(plan["toBuy"], json!({"cost": 26.2, "unpriced": 0, "lines": 2, "sellers": 2}));
    assert_eq!(plan["buildable"]["quantity"], 1);
    let one = e.ask(json!({"op": "build.plan", "project": p, "quantity": 1}));
    assert_eq!(one["toBuy"]["lines"], 0, "the stock covers one build");
}

#[test]
fn the_bracket_opens_by_discovery_alone() {
    let e = engine();
    let root = repo().join("examples/bracket").canonicalize().unwrap();
    let open = e.ask(json!({"op": "project.open", "root": root}));
    assert_eq!((open["id"].as_str(), open["name"].as_str()), (Some("bracket"), Some("bracket")));
    assert_eq!(open["places"], json!(["parts", "checks"]));
    assert_eq!(open["problems"], json!([]));
    let p = open["project"].as_str().unwrap();
    let list = e.ask(json!({"op": "parts.list", "project": p}));
    assert_eq!(titles(&list), ["Products", "stl"]);
    assert_eq!(names(&list["sections"][0]), ["bracket"]);
    assert_eq!(list["sections"][1]["items"].as_array().unwrap().len(), 10);
    assert_eq!(list["sections"][1]["items"][0], json!({"name": "stl/base_plate", "title": "base_plate", "subtitle": "stl/base_plate", "kind": "file", "views": ["3d"], "marks": {"print": false, "failing": false}}));
    let details = e.ask(json!({"op": "part.details", "project": p, "name": "bracket"}));
    let model = section(&details, "Model");
    assert_eq!(value(model, "File"), "bracket.mesh");
    assert_eq!(value(model, "Solids"), "10");
    assert_eq!(value(model, "Also drawn by"), "bracket.step, bracket.3mf, bracket.glb");
    assert_eq!(value(model, "Size"), "120 × 80 × 59.8 mm");
    let solids = &section(&details, "Contains and used in")["rows"][0];
    assert_eq!(solids["links"].as_array().unwrap().len(), 10);
    assert_eq!(solids["links"][2]["view"], json!({"view": "3d", "name": "bracket", "only": ["motor"]}));
    let stage = e.service.resolve_stage(p, &json!({"view": "3d", "name": "bracket", "highlight": ["motor"]})).unwrap();
    assert_eq!(stage.scene.as_ref().unwrap().path, root.join("bracket.mesh"));
    assert!(stage.solids.is_empty());
    assert_eq!(stage.view["highlight"], json!(["motor"]));
    let stl = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "stl/motor.stl"}}));
    assert_eq!((stl["title"].as_str(), stl["subtitle"].as_str()), (Some("motor"), Some("stl/motor · bracket")));
    let thumb = e.ask(json!({"op": "thumb", "project": p, "name": "bracket", "px": 96}));
    assert!(Path::new(thumb["path"].as_str().unwrap()).is_file());

    let checks = e.ask(json!({"op": "check.run", "project": p}));
    let failing: Vec<&str> = checks["checks"].as_array().unwrap().iter().filter(|c| c["state"] == "fail").map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        failing,
        ["rule:no-part-cuts-into-another", "rule:carriage-can-travel-12-5-mm-toward-the-bracket"],
        "the limit switch is sunk 0.4 mm into the plate, and the carriage has 12 mm to travel, by design"
    );
    let unmeasured: Vec<&str> = checks["checks"].as_array().unwrap().iter().filter(|c| c["state"] == "unmeasured").map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(unmeasured, ["rule:the-encoder-clears-the-motor"], "there is no encoder");
}

#[test]
fn the_sample_carries_every_file_of_its_folder() {
    let folder = repo().join("examples/pump-mount");
    let mut on_disk = Vec::new();
    let mut stack = vec![folder.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !entry.file_name().to_string_lossy().starts_with('.') {
                on_disk.push(path.strip_prefix(&folder).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    on_disk.sort();
    let e = engine();
    let root = PathBuf::from(e.ask(json!({"op": "project.sample"}))["root"].as_str().unwrap());
    let mut unpacked = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            if entry.path().is_dir() {
                stack.push(entry.path());
            } else {
                unpacked.push(entry.path().strip_prefix(&root).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    unpacked.sort();
    assert_eq!(unpacked, on_disk);
    let total: u64 = on_disk.iter().map(|f| std::fs::metadata(folder.join(f)).unwrap().len()).sum();
    assert!(total < 1_000_000, "the sample is {total} bytes");
}

#[test]
fn details_answer_for_every_view() {
    let e = engine();
    let (root, p) = e.sample();
    settled(&e, &p);
    let reply = e.reply(json!({"op": "view.details", "project": p, "view": {"view": "fit", "name": "pump-on-bracket"}}));
    e.fixture("view.details", &reply, &root);
    let fit = &reply["result"];
    assert_eq!(fit["title"], "Pump bolted to the bracket");
    let shown = section(fit, "Fit");
    assert_eq!((value(shown, "Kind"), value(shown, "Meant"), value(shown, "Pull")), ("Fixed", "0.05 mm to 0.3 mm", "+X"));
    let sides = &section(fit, "Sides")["rows"];
    assert_eq!((sides[0]["label"].as_str(), sides[0]["links"][0]["title"].as_str()), (Some("Moves"), Some("Pump")));
    assert_eq!(sides[1]["links"][0]["view"], json!({"view": "3d", "name": "PM-0003"}));
    let measured = section(fit, "Measured");
    assert_eq!((value(measured, "State"), value(measured, "Least clearance")), ("Passes", "0.2 mm"));
    assert!(value(measured, "Measured at").ends_with(" UTC"));

    let check = e.ask(json!({"op": "view.details", "project": p, "view": {"view": "check", "name": "rule:pump-clears-the-cover-by-1-mm"}}));
    let rows = section(&check, "Check");
    assert_eq!((value(rows, "Statement"), value(rows, "State"), value(rows, "Meant")), ("pump clears the cover by 1 mm", "Passes", "at least 1 mm"));
    assert!(value(rows, "Measured").starts_with("1.500 mm"));
    let evidence = rows["rows"].as_array().unwrap().iter().find(|r| r["label"] == "Evidence").unwrap();
    assert_eq!(evidence["links"][0]["view"]["view"], "3d");
    let all = e.ask(json!({"op": "view.details", "project": p, "view": {"view": "check"}}));
    assert_eq!(value(section(&all, "Checks"), "Passes"), "8");

    let print = e.ask(json!({"op": "view.details", "project": p, "view": {"view": "print", "name": "PM-0003"}}));
    let summary = section(&print, "Print");
    assert_eq!((value(summary, "Layers"), value(summary, "Time"), value(summary, "Material")), ("156", "37 min", "PETG"));
    let slice = summary["rows"].as_array().unwrap().iter().find(|r| r["label"] == "Slice").unwrap();
    assert_eq!(slice["value"], "Matches the current model");
    assert!(slice["help"].as_str().unwrap().starts_with("Matching geometry"), "the evidence stays at hand: {slice}");
    assert!(summary["rows"].as_array().unwrap().iter().all(|r| r["label"] != "Next"));
    assert_eq!(value(summary, "File"), "prints/bracket.gcode.3mf", "a path in the details is from the project's root");
    assert_eq!(print["item"]["name"], "PM-0003");
    assert_eq!(print["sections"].as_array().unwrap().iter().filter(|s| s["title"] == "Print").count(), 1, "the summary stands for the part's print section");

    let part = e.ask(json!({"op": "view.details", "project": p, "view": {"view": "3d", "name": "PM-0001", "pick": ["solid: pump", "click: x=10.000 y=20.000 z=30.000"]}}));
    let selection = &section(&part, "Selection")["rows"];
    assert_eq!(selection, &json!([{"label": "Pick", "copy": "solid: pump\nclick: x=10.000 y=20.000 z=30.000"}]), "a selection is one row holding the whole pick");
    assert_eq!(part["item"]["name"], "PM-0001");
    assert_eq!(value(section(&part, "Groups"), "Fasteners"), "screw-*");

    let alone = e.ask(json!({"op": "view.details", "project": p, "view": {"view": "fit", "name": "PM-0002"}}));
    assert_eq!(value(section(&alone, "Fit"), "Against"), "Nothing yet: choose what to check this part against.");
    assert_eq!(alone["item"]["name"], "PM-0002");
    let change = e.ask(json!({"op": "view.details", "project": p, "view": {"view": "change", "name": "2026-12-10-0930-thicker-foot"}}));
    assert_eq!(value(section(&change, "Change"), "Pictures"), "2 pairs");
    let date = section(&change, "Change")["rows"].as_array().unwrap().iter().find(|r| r["label"] == "Date").unwrap().clone();
    assert_eq!(date["time"], date["value"], "a change's date is a moment the app writes in the person's format");
    let details = e.ask(json!({"op": "part.details", "project": p, "name": "PM-0003"}));
    assert_eq!(details["item"]["name"], "PM-0003", "part.details still answers");
}

#[test]
fn the_fit_choices_of_a_part_offer_its_fits_first() {
    let e = engine();
    let (_, p) = e.sample();
    settled(&e, &p);
    let choices = e.ask(json!({"op": "fit.choices", "project": p, "name": "PM-0004"}));
    assert_eq!(choices["side"], json!(["pump"]));
    assert_eq!(
        choices["fits"],
        json!([{"id": "pump-on-bracket", "name": "Pump bolted to the bracket", "state": "pass"}, {"id": "cover-over-pump", "name": "Cover clears the pump", "state": "pass"}])
    );
    let near: Vec<(&str, f64)> = choices["neighbours"].as_array().unwrap().iter().map(|n| (n["name"].as_str().unwrap(), n["mm"].as_f64().unwrap())).collect();
    assert_eq!(near.iter().map(|n| n.0).collect::<Vec<_>>()[..2], ["bracket", "cover"], "{near:?}");
    assert!((near[0].1 - 0.2).abs() < 1e-4 && (near[1].1 - 1.5).abs() < 1e-4, "{near:?}");
    assert_eq!(choices["solids"], json!(["base", "bracket", "cover", "screw-1", "screw-2"]));
}

/// A flat scene file of boxes, each `[name, [x0, y0, z0], [x1, y1, z1]]`.
fn boxes(path: &Path, boxes: &[(&str, [f32; 3], [f32; 3])]) {
    let solids = boxes
        .iter()
        .map(|(name, lo, hi)| {
            let corner = |k: usize| [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 { lo[2] } else { hi[2] }];
            let positions: Vec<[f32; 3]> = (0..8).map(corner).collect();
            let indices = vec![0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4, 6, 1, 3, 5, 3, 7, 5];
            bomcad_scene::Solid { name: name.to_string(), normals: vec![[0.0, 0.0, 1.0]; 8], positions, indices, faces: vec![[0, 11]], ..Default::default() }
        })
        .collect();
    let scene = bomcad_scene::Scene { digest: String::new(), format: bomcad_scene::Format::Payload, units: bomcad_scene::Units::Millimetre, up: bomcad_scene::Up::Z, solids, meta: json!({}) };
    std::fs::write(path, bomcad_io::write_payload(&scene).unwrap()).unwrap();
}

/// Whether every pixel on a PNG's outer edge is fully clear.
fn clear_border(png: &Path) -> bool {
    let image = bomcad_render::image::Image::decode(&std::fs::read(png).unwrap()).unwrap();
    let (w, h) = (image.width as usize, image.height as usize);
    let alpha = |x: usize, y: usize| image.rgba[(y * w + x) * 4 + 3];
    (0..w).all(|x| alpha(x, 0) == 0 && alpha(x, h - 1) == 0) && (0..h).all(|y| alpha(0, y) == 0 && alpha(w - 1, y) == 0)
}

#[test]
fn a_thumbnail_frames_every_point_it_draws() {
    let e = engine();
    let dir = e.cache.join("framing");
    std::fs::create_dir_all(dir.join("cad")).unwrap();
    boxes(&dir.join("cad/plate.mesh"), &[("plate", [0.0, 0.0, 0.0], [200.0, 200.0, 2.0])]);
    boxes(&dir.join("cad/tall.mesh"), &[("tall", [0.0, 0.0, 0.0], [10.0, 10.0, 300.0])]);
    boxes(&dir.join("cad/assembly.mesh"), &[("frame", [0.0, 0.0, 0.0], [400.0, 400.0, 20.0]), ("post", [380.0, 0.0, 20.0], [400.0, 20.0, 260.0])]);
    std::fs::write(
        dir.join("parts.json"),
        r#"{"schema": 1, "parts": [
            {"id": "plate", "name": "Plate", "kind": "made", "models": [{"file": "cad/plate.mesh"}]},
            {"id": "tall", "name": "Tall", "kind": "made", "models": [{"file": "cad/tall.mesh"}]},
            {"id": "post", "name": "Post", "kind": "made", "models": [{"file": "cad/assembly.mesh", "solids": ["post"]}]}
        ]}"#,
    )
    .unwrap();
    let p = e.ask(json!({"op": "project.open", "root": dir}))["project"].as_str().unwrap().to_owned();
    for name in ["plate", "tall", "post"] {
        for px in [64, 256] {
            let thumb = e.ask(json!({"op": "thumb", "project": p, "name": name, "px": px}));
            let png = PathBuf::from(thumb["path"].as_str().unwrap());
            assert!(clear_border(&png), "{name} at {px} px touches the edge: {}", png.display());
            let image = bomcad_render::image::Image::decode(&std::fs::read(&png).unwrap()).unwrap();
            let drawn = image.rgba.chunks(4).filter(|p| p[3] > 0).count();
            assert!(drawn > (px * px * 3 / 4 / 100) as usize, "{name} at {px} px draws something: {drawn} pixels");
        }
    }
}

#[test]
fn a_fit_reads_only_the_solids_it_needs() {
    let e = engine();
    let dir = e.cache.join("only-what-a-fit-needs");
    std::fs::create_dir_all(dir.join("cad")).unwrap();
    std::fs::copy(repo().join("examples/pump-mount/cad/pump-mount.mesh"), dir.join("cad/pump-mount.mesh")).unwrap();
    std::fs::write(dir.join("bomcad.toml"), "scene = \"cad/pump-mount.mesh\"\n\n[[fit]]\nid = \"pump-on-bracket\"\na = \"pump\"\nb = \"bracket\"\nkind = \"fixed\"\npull = [1, 0, 0]\ntravel = 5\n").unwrap();
    let p = e.ask(json!({"op": "project.open", "root": dir}))["project"].as_str().unwrap().to_owned();
    let held = |e: &Engine| -> Vec<u64> { e.service.scene_status()["cache"]["scenes"].as_array().unwrap().iter().map(|s| s["solids"].as_u64().unwrap()).collect() };
    let pair = e.ask(json!({"op": "fit.measure", "project": p, "a": "cover", "b": "pump"}));
    assert!((pair["least"]["mm"].as_f64().unwrap() - 1.5).abs() < 1e-4, "{pair}");
    assert!(held(&e).iter().all(|n| *n < 6), "of six solids, only some were read: {:?}", held(&e));
    let declared = settled_fit(&e, &p);
    assert!((declared["least"]["mm"].as_f64().unwrap() - 0.2).abs() < 1e-4, "{declared}");
    assert!(declared["travel"]["free_mm"].as_f64().unwrap() >= 5.0, "{declared}");
    assert!(held(&e).iter().all(|n| *n < 6), "swept along the pull, still only some: {:?}", held(&e));
}

fn settled_fit(e: &Engine, p: &str) -> Value {
    settled(e, p);
    e.ask(json!({"op": "fit.measure", "project": p, "fit": "pump-on-bracket"}))
}

#[test]
fn a_gltf_s_stated_unit_reaches_links_thumbnails_and_measures() {
    let e = engine();
    let dir = e.cache.join("gltf-units");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(repo().join("examples/bracket/bracket.glb"), dir.join("bracket.glb")).unwrap();
    let open = e.ask(json!({"op": "project.open", "root": dir}));
    assert_eq!(open["problems"][0]["file"], "bracket.glb", "{open}");
    assert_eq!(open["problems"][0]["key"], "units");
    std::fs::write(dir.join("bomcad.toml"), "[files]\nunits = \"mm\"\n").unwrap();
    let p = open["project"].as_str().unwrap();
    e.ask(json!({"op": "project.refresh", "project": p}));
    let p = e.ask(json!({"op": "project.open", "root": dir}))["project"].as_str().unwrap().to_owned();
    let open = e.ask(json!({"op": "project.open", "root": dir}));
    assert_eq!(open["problems"], json!([]), "{open}");
    let glb = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "bracket"}}));
    assert_eq!(glb["stage"]["scene"]["units"], "mm", "the stage reads millimetres");
    let info = e.ask(json!({"op": "info", "project": p, "name": "bracket"}));
    assert!((info["bounds_mm"][1][0].as_f64().unwrap() - 120.0).abs() < 1e-3, "120 mm long, not 120 m: {info}");
    let thumb = e.ask(json!({"op": "thumb", "project": p, "name": "bracket", "px": 64}));
    assert!(Path::new(thumb["path"].as_str().unwrap()).is_file());
}

/// `reply` with the times a version was read and a comparison took made the same on every run.
fn steady(mut reply: Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(map) => {
                for (key, v) in map.iter_mut() {
                    match key.as_str() {
                        "seen" if v.is_number() => *v = json!(1765359000.0),
                        "ms" if v.is_number() => *v = json!(1.0),
                        _ => walk(v),
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(walk),
            _ => (),
        }
    }
    walk(&mut reply);
    reply
}

/// The versions the engine keeps of a part's model, once it has noted at least `n`.
fn versions(e: &Engine, p: &str, name: &str, n: usize) -> Value {
    for _ in 0..400 {
        let reply = e.reply(json!({"op": "versions.list", "project": p, "name": name}));
        if reply["result"]["versions"].as_array().is_some_and(|v| v.len() >= n) {
            return reply;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the engine did not keep {n} versions of {name}");
}

/// `stl` (a binary STL) with every vertex at its largest x moved `by` mm further along x.
fn stretched(stl: &[u8], by: f32) -> Vec<u8> {
    let mut out = stl.to_vec();
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    let x_at = |t: usize, v: usize| 84 + t * 50 + 12 + v * 12;
    let read = |at: usize| f32::from_le_bytes(stl[at..at + 4].try_into().unwrap());
    let most = (0..count).flat_map(|t| (0..3).map(move |v| (t, v))).map(|(t, v)| read(x_at(t, v))).fold(f32::MIN, f32::max);
    for t in 0..count {
        for v in 0..3 {
            if read(x_at(t, v)) == most {
                out[x_at(t, v)..x_at(t, v) + 4].copy_from_slice(&(most + by).to_le_bytes());
            }
        }
    }
    out
}

#[test]
fn an_earlier_version_is_kept_and_compared() {
    let e = engine();
    let (root, p) = e.sample();
    e.ask(json!({"op": "info", "project": p, "name": "PM-0003"}));
    let first = versions(&e, &p, "PM-0003", 1)["result"].clone();
    assert_eq!(first["file"], "cad/bracket.stl");
    assert_eq!(first["previous"], Value::Null);
    let missing = e.fail(json!({"op": "compare.summary", "project": p, "name": "PM-0003"}));
    assert_eq!(missing["message"], "no earlier version of cad/bracket.stl is kept");

    let model = root.join("cad/bracket.stl");
    std::fs::write(&model, stretched(&std::fs::read(&model).unwrap(), 2.0)).unwrap();
    e.ask(json!({"op": "project.refresh", "project": p, "paths": [model]}));
    let changes = e.ask(json!({"op": "changes.list", "project": p}));
    assert_eq!(changes["on_disk"][0]["file"], "cad/bracket.stl");
    assert_eq!(changes["on_disk"][0]["previous"], true);

    let resolved = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "PM-0003", "compare": "difference"}}));
    let before = first["versions"][0]["digest"].as_str().unwrap();
    assert_eq!(resolved["view"]["was"], &before[..12]);
    let listed = versions(&e, &p, "PM-0003", 2);
    e.fixture("versions.list", &steady(listed.clone()), &root);
    assert_eq!(listed["result"]["versions"][1]["digest"], before);
    assert_eq!(listed["result"]["versions"][0]["current"], true);
    assert_eq!(listed["result"]["previous"], before);

    let summary = e.reply(json!({"op": "compare.summary", "project": p, "name": "PM-0003"}));
    e.fixture("compare.summary", &steady(summary.clone()), &root);
    let s = &summary["result"]["summary"];
    assert_eq!((s["changed"].as_u64(), s["same"].as_u64()), (Some(1), Some(0)), "{s}");
    assert!(s["added_mm3"].as_f64().unwrap() > 0.0 && s["removed_mm3"].as_f64().unwrap().abs() < 1e-6, "{s}");
    assert!((s["moved_mm"].as_f64().unwrap() - 2.0).abs() < 1e-4, "{s}");
    assert_eq!(s["shape_changed"], true);
    assert!(summary["result"]["words"].as_str().unwrap().starts_with(&format!("Against {}, first read ", &before[..12])), "{summary}");
    assert_eq!(summary["result"]["view"], json!({"view": "3d", "name": "PM-0003", "compare": "difference", "was": &before[..12]}));

    let earlier = e.ask(json!({"op": "view.resolve", "project": p, "view": {"view": "3d", "name": "PM-0003", "was": "previous"}}));
    assert!(earlier["stage"]["scene"]["file"].as_str().unwrap().starts_with(e.cache.join("history").to_str().unwrap()), "{earlier}");
    let details = e.ask(json!({"op": "view.details", "project": p, "view": {"view": "3d", "name": "PM-0003", "compare": "wipe"}}));
    assert!(value(section(&details, "Compare"), "Summary").starts_with("1 solid changed shape (bracket):"), "{details}");
    assert_eq!(value(section(&details, "Compare"), "Digest"), &before[..12]);
    let against = section(&details, "Compare")["rows"].as_array().unwrap().iter().find(|r| r["label"] == "Against").unwrap().clone();
    assert_eq!((against["lead"].as_str(), against["time"].as_str().map(|t| t.ends_with('Z'))), (Some("The version read"), Some(true)), "{against}");
    let thumb = e.ask(json!({"op": "thumb", "project": p, "name": "PM-0003", "px": 64, "was": "previous"}));
    assert!(Path::new(thumb["path"].as_str().unwrap()).is_file());
}

#[test]
fn kept_versions_have_a_limit_the_person_sets_and_can_clear() {
    let e = engine();
    let (root, p) = e.sample();
    e.ask(json!({"op": "info", "project": p, "name": "PM-0003"}));
    versions(&e, &p, "PM-0003", 1);
    let storage = e.reply(json!({"op": "versions.storage"}));
    // The index's size follows the times it records.
    let mut shown = storage.clone();
    shown["result"]["bytes"] = json!(1024);
    e.fixture("versions.storage", &shown, &root);
    assert!(storage["result"]["bytes"].as_u64().unwrap() > 0);
    assert_eq!(storage["result"]["limit"], 1u64 << 30);
    let cleared = e.reply(json!({"op": "versions.clear"}));
    e.fixture("versions.clear", &cleared, &root);
    assert_eq!(cleared["result"]["bytes"], 0);
    let off = e.ask(json!({"op": "versions.storage", "limit": 0}));
    assert_eq!(off, json!({"bytes": 0, "limit": 0}));
    e.ask(json!({"op": "info", "project": p, "name": "PM-0003"}));
    assert_eq!(e.ask(json!({"op": "versions.list", "project": p, "name": "PM-0003"}))["versions"], json!([]));
}
