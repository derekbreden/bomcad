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
                }
                Value::Array(items) => items.iter_mut().for_each(|v| clean(v, swaps)),
                Value::Object(map) => {
                    for (key, v) in map.iter_mut() {
                        if ["elapsed_ms", "took_ms", "load_ms"].contains(&key.as_str()) && v.is_number() {
                            *v = json!(1.0);
                        } else if key == "modified" && v.is_number() {
                            *v = json!(1765359000.0);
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
    assert_eq!(open["places"], json!(["parts", "checks", "changes", "guides"]));
    assert_eq!(open["problems"], json!([]));
    assert_eq!(open["counts"]["parts"], 7);
    assert_eq!(open["counts"]["kinds"], json!({"assembly": 1, "made": 3, "bought": 2, "tool": 1}));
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
    assert_eq!(names(&sections[2]), ["PM-0004", "PM-0005"]);
    assert_eq!(names(&sections[3]), ["PM-0007"]);
    let bracket = &sections[1]["items"][1];
    assert_eq!((bracket["title"].as_str(), bracket["subtitle"].as_str(), bracket["kind"].as_str()), (Some("Bracket"), Some("PM-0003"), Some("made")));
    assert_eq!(bracket["views"], json!(["3d", "print", "fit"]));
    assert_eq!(bracket["marks"], json!({"print": true, "failing": false}));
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
    assert_eq!(value(model, "Group Fasteners"), "screw-*");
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

    let missing = e.fail(json!({"op": "part.details", "project": p, "name": "PM-0008"}));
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
    let events = heard.lock().unwrap().clone();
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
    assert_eq!(print["stage"]["print"], json!({"file": root.join("prints/bracket.gcode"), "plate": 1}));
    assert_eq!(print["stage"]["scene"]["file"], json!(root.join("cad/bracket.stl")));
    assert_eq!((print["view"]["layer"].as_u64(), print["view"]["color"].as_str()), (Some(3), Some("type")));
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

#[test]
fn checks_list_cheaply_and_run_when_asked() {
    let e = engine();
    let (root, p) = e.sample();
    let reply = e.reply(json!({"op": "checks.list", "project": p}));
    e.fixture("checks.list", &reply, &root);
    let states: Vec<(String, String)> = reply["result"]["checks"].as_array().unwrap().iter().map(|c| (c["id"].as_str().unwrap().to_owned(), c["state"].as_str().unwrap().to_owned())).collect();
    let expect = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    assert_eq!(
        states,
        expect(&[
            ("catalog", "pass"),
            ("rule:pump-clears-the-cover-by-1-mm", "unmeasured"),
            ("rule:no-part-cuts-into-another", "unmeasured"),
            ("rule:pump-slides-out-20-mm-along-x", "unmeasured"),
            ("fit:pump-on-bracket", "unmeasured"),
            ("fit:cover-over-pump", "unmeasured"),
            ("print:PM-0003", "pass"),
            ("solids:PM-0001", "unmeasured"),
        ])
    );
    let listed = &reply["result"]["checks"];
    let shows = |id: &str| listed.as_array().unwrap().iter().find(|c| c["id"] == id).unwrap()["evidence_view"].clone();
    assert_eq!(shows("rule:pump-clears-the-cover-by-1-mm"), json!({"view": "3d", "name": "cad/pump-mount.mesh", "highlight": ["pump", "cover"]}));
    assert_eq!(shows("rule:no-part-cuts-into-another"), json!({"view": "3d", "name": "cad/pump-mount.mesh"}));
    assert_eq!(shows("fit:pump-on-bracket"), json!({"view": "fit", "name": "pump-on-bracket"}));
    assert_eq!(shows("print:PM-0003"), json!({"view": "print", "name": "PM-0003"}));
    assert_eq!(shows("catalog"), Value::Null, "the catalog has nothing to draw");
    let reply = e.reply(json!({"op": "check.run", "project": p}));
    e.fixture("check.run", &reply, &root);
    let run = &reply["result"]["checks"];
    let state = |id: &str| run.as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(state("fit:pump-on-bracket")["state"], "pass");
    assert!(state("fit:pump-on-bracket")["measured"].as_str().unwrap().starts_with("Fits. Least clearance 0.200 mm (meant 0.05 to 0.30)."));
    assert!(state("fit:cover-over-pump")["measured"].as_str().unwrap().starts_with("Fits. Least clearance 1.500 mm (meant 0.50 and up)."));
    assert_eq!(state("rule:pump-clears-the-cover-by-1-mm")["state"], "pass");
    assert!(state("rule:pump-clears-the-cover-by-1-mm")["measured"].as_str().unwrap().starts_with("1.500 mm"));
    assert_eq!(state("rule:no-part-cuts-into-another")["state"], "pass");
    assert_eq!(state("rule:pump-slides-out-20-mm-along-x")["state"], "pass");
    assert_eq!(state("solids:PM-0001")["measured"], "0 of 6 solids not in the bom");
    assert_eq!(state("rule:no-part-cuts-into-another")["evidence_view"]["highlight"], json!(["base", "bracket"]), "the worst pair is lit");
    assert_eq!(state("solids:PM-0001")["evidence_view"], json!({"view": "3d", "name": "PM-0001"}));
    assert_eq!(reply["result"]["counts"], json!({"pass": 8}));
    let listed = e.ask(json!({"op": "checks.list", "project": p}));
    assert_eq!(listed["counts"], json!({"pass": 8}), "a run is remembered");
    let one = e.ask(json!({"op": "check.run", "project": p, "id": "catalog"}));
    assert_eq!(one["checks"].as_array().unwrap().len(), 1);
    assert_eq!(e.fail(json!({"op": "check.run", "project": p, "id": "rule:nope"}))["code"], "not_found");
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
    assert_eq!((print["layers"].as_u64(), print["plate"].as_u64(), print["stale"].as_bool()), (Some(133), Some(1), Some(false)), "40 mm at 0.3 mm a layer");
    assert_eq!(print["file"], json!(root.join("prints/bracket.gcode")));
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
    assert_eq!(change["pictures"], json!([dir.join("1-after.png"), dir.join("1-before.png")]));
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
    let error = e.fail(json!({"op": "cost.summary", "project": p}));
    assert_eq!(error["code"], "unsupported");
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
