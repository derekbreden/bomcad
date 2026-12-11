//! The fixtures are the contract: every case round-trips byte for byte, and every refusal gives
//! its reason.
use bomcad_link::{Carrier, format, parse, same_thing};
use serde_json::{Value, json};

fn fixture(name: &str) -> Vec<Value> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn every_case_round_trips_in_both_carriers() {
    let cases = fixture("links.json");
    assert!(cases.len() >= 30, "{} cases", cases.len());
    for case in &cases {
        let name = &case["name"];
        let view = &case["view"];
        let (web, direct) = (case["link"].as_str().unwrap(), case["direct"].as_str().unwrap());
        assert_eq!(format(view, Carrier::Web).as_deref(), Ok(web), "{name}");
        assert_eq!(format(view, Carrier::Direct).as_deref(), Ok(direct), "{name}");
        assert_eq!(parse(web).as_ref(), Ok(view), "{name}");
        assert_eq!(parse(direct).as_ref(), Ok(view), "{name}");
    }
}

#[test]
fn the_cases_cover_every_view_and_option() {
    let cases = fixture("links.json");
    let keys: Vec<String> = cases.iter().flat_map(|c| c["view"].as_object().unwrap().keys().cloned().collect::<Vec<_>>()).collect();
    for option in [
        "in", "project", "camera", "cam", "up", "target", "distance", "span", "only", "hide", "xray", "ghost", "highlight",
        "select", "section", "clip", "edges", "rulers", "pick", "plate", "layer", "time", "color", "pose", "map", "page", "quantity",
    ] {
        assert!(keys.iter().any(|k| k == option), "no case uses {option}");
    }
    for view in bomcad_link::VIEWS {
        assert!(cases.iter().any(|c| c["view"]["view"] == view), "no case shows {view}");
    }
}

#[test]
fn other_spellings_read_to_one_canonical_link() {
    for case in fixture("accepted.json") {
        let name = &case["name"];
        let view = parse(case["link"].as_str().unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(view, case["view"], "{name}");
        assert_eq!(format(&view, Carrier::Web).unwrap(), case["canonical"].as_str().unwrap(), "{name}");
    }
}

#[test]
fn refused_links_say_why() {
    let cases = fixture("refused.json");
    for case in &cases {
        let link = case["link"].as_str().unwrap();
        match parse(link) {
            Ok(view) => panic!("{link} was read as {view}"),
            Err(e) => assert_eq!(e.0, case["reason"].as_str().unwrap(), "{link}"),
        }
    }
}

#[test]
fn views_a_writer_refuses() {
    let refused = |view: Value| format(&view, Carrier::Web).unwrap_err().0;
    assert_eq!(refused(json!([])), "a view is a JSON object with \"view\"");
    assert_eq!(refused(json!({"view": "3d", "name": 4})), "name must be text");
    assert_eq!(refused(json!({"view": "3d", "name": "a", "cam": "1,0,0"})), "cam must be three numbers [x, y, z]");
    assert_eq!(refused(json!({"view": "3d", "name": "a", "only": "motor"})), "only must be a list of globs");
    assert_eq!(refused(json!({"view": "3d", "name": "a", "only": ["a,b"]})), "only must be a list of globs");
    assert_eq!(refused(json!({"view": "print", "name": "a", "layer": 0})), "layer must be a whole number from 1");
    assert_eq!(refused(json!({"view": "print", "name": "a", "layer": 2.5})), "layer must be a whole number from 1");
    assert_eq!(refused(json!({"view": "3d", "name": "a", "edges": 0})), "edges must be true or false");
    assert_eq!(refused(json!({"view": "3d", "name": "a", "future": 3})), "option \"future\" is not one bomcad knows, so its value must be text");
    assert_eq!(refused(json!({"view": "3d", "name": "a", "section": {"at": [0, 0, 0]}})), "section must be {\"at\": [x, y, z], \"normal\": [x, y, z]}");
    assert_eq!(refused(json!({"view": "fit", "name": "a", "layer": 3})), "layer is an option of print views, not fit");
    assert_eq!(refused(json!({"view": "3d", "name": "a", "pick": ["nonsense"]})), "pick is not pick text: line 1: not a pick line (a pick line starts with `label:`): nonsense");
}

#[test]
fn the_same_thing_ignores_cameras() {
    let a = parse("bomcad:3d/bracket?cam=1,0,0").unwrap();
    let b = parse("https://bomcad.com/open#3d/bracket?highlight=motor").unwrap();
    let c = parse("bomcad:3d/bracket?project=other").unwrap();
    assert!(same_thing(&a, &b));
    assert!(!same_thing(&a, &c));
}
