use super::*;
use bomcad_render::model::Stage;
use bomcad_render::viewport::Emit;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

/// An off-screen stage and the events it raises.
struct Rig {
    viewport: Arc<Viewport>,
    events: mpsc::Receiver<Value>,
    service: Service,
    dir: PathBuf,
}

const W: u32 = 640;
const H: u32 = 480;

fn rig(name: &str) -> Rig {
    let dir = std::env::temp_dir().join(format!("bomcad-stage-fit-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, events) = mpsc::channel();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |event| {
        let _ = tx.lock().unwrap().send(event);
    });
    let viewport = Viewport::new(Stage::new(), None, emit);
    viewport.resize(W, H, 1.0);
    let service = Service::new(&dir.join("cache")).unwrap();
    Rig { viewport, events, service, dir }
}

impl Rig {
    /// Waits for the model to load and the fit to be measured.
    fn settle(&self, fit: &Fit) -> Value {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut loaded = false;
        while !loaded {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(e) if e["event"] == "view.loaded" => loaded = true,
                Ok(e) if e["event"] == "view.failed" => panic!("the stage failed: {e}"),
                Ok(_) => {}
                Err(_) => panic!("the model did not load"),
            }
        }
        loop {
            let report = fit.report();
            if report["status"] != "measuring" {
                return report;
            }
            assert!(Instant::now() < deadline, "the fit was not measured");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn picture(&self) -> Frame {
        let png = self.viewport.png(W, H).unwrap();
        let image = bomcad_render::image::Image::decode(&png).unwrap();
        Frame { rgba: image.rgba, width: image.width }
    }

    /// The pixel a world point lands on.
    fn pixel(&self, p: [f64; 3]) -> (u32, u32) {
        let (x, y, _) = self.viewport.camera().unwrap().to_screen(DVec3::from(p));
        (x.round() as u32, y.round() as u32)
    }
}

struct Frame {
    rgba: Vec<u8>,
    width: u32,
}

impl Frame {
    fn at(&self, (x, y): (u32, u32)) -> [f64; 3] {
        let i = ((y * self.width + x) * 4) as usize;
        [0, 1, 2].map(|k| self.rgba[i + k] as f64)
    }
}

/// Hue in degrees and saturation of an sRGB colour.
fn hue(c: [f64; 3]) -> (f64, f64) {
    let (max, min) = (c.iter().copied().fold(0.0, f64::max), c.iter().copied().fold(255.0, f64::min));
    let delta = max - min;
    if max <= 0.0 || delta <= 0.0 {
        return (0.0, 0.0);
    }
    let [r, g, b] = c;
    let h = if max == r { (g - b) / delta % 6.0 } else if max == g { (b - r) / delta + 2.0 } else { (r - g) / delta + 4.0 };
    ((h * 60.0).rem_euclid(360.0), delta / max)
}

/// Which of `named` colours `c` is, by hue whatever the light on it; `faint` where it is grey
/// (the backdrop, or a faint solid's edges over it).
fn nearest(c: [f64; 3], named: &[(&'static str, u32)]) -> &'static str {
    let (h, s) = hue(c);
    if s < 0.25 {
        return "faint";
    }
    let rgb = |hex: u32| [(hex >> 16) & 255, (hex >> 8) & 255, hex & 255].map(|v| v as f64);
    let apart = |x: f64, y: f64| ((x - y).rem_euclid(360.0)).min((y - x).rem_euclid(360.0));
    named.iter().min_by(|x, y| apart(hue(rgb(x.1)).0, h).total_cmp(&apart(hue(rgb(y.1)).0, h))).unwrap().0
}

const CLEARANCE: [(&str, u32); 4] = [("cuts", colors::CUTS), ("tight", colors::TIGHT), ("meant", colors::MEANT), ("loose", colors::LOOSE)];

/// A box from `lo` to `hi` as OBJ faces wound outward, its vertices numbered from `first`.
fn obj_box(name: &str, lo: [f64; 3], hi: [f64; 3], first: usize) -> String {
    format!("o {name}\n") + &box_faces(lo, hi, first, false)
}

/// A box's vertices and faces, wound outward or, for a cavity, inward.
fn box_faces(lo: [f64; 3], hi: [f64; 3], first: usize, inward: bool) -> String {
    let mut out = String::new();
    for k in 0..8 {
        let x = if matches!(k, 1 | 2 | 5 | 6) { hi[0] } else { lo[0] };
        let y = if matches!(k, 2 | 3 | 6 | 7) { hi[1] } else { lo[1] };
        let z = if k >= 4 { hi[2] } else { lo[2] };
        out += &format!("v {x} {y} {z}\n");
    }
    for mut face in [[1, 4, 3, 2], [5, 6, 7, 8], [1, 2, 6, 5], [4, 8, 7, 3], [1, 5, 8, 4], [2, 3, 7, 6]] {
        if inward {
            face.reverse();
        }
        out += &format!("f {}\n", face.map(|v| (v + first).to_string()).join(" "));
    }
    out
}

/// Three boxes: `b` a 10 mm cube, `a` a 4 mm square bar 0.2 mm off its +X face, and `c` away to
/// the side; `a` leaves along +X.
fn boxes(dir: &Path) -> PathBuf {
    let path = dir.join("boxes.obj");
    let text = obj_box("b", [0.0; 3], [10.0; 3], 0)
        + &obj_box("a", [10.2, 3.0, 3.0], [20.2, 7.0, 7.0], 8)
        + &obj_box("c", [-20.0, 0.0, 0.0], [-15.0, 10.0, 10.0], 16);
    std::fs::write(&path, text).unwrap();
    path
}

fn spec(path: &Path, meant: [f64; 2], kind: &str, view: Value) -> StageSpec {
    let mut view = view;
    view["view"] = json!("fit");
    view["name"] = json!("a+b");
    StageSpec {
        title: "a + b".into(),
        subtitle: String::new(),
        scene: Some(SceneFile { path: path.to_path_buf(), units: Some(bomcad_scene::Units::Millimetre), up: Some(bomcad_scene::Up::Z) }),
        solids: vec!["a".into(), "b".into()],
        print: None,
        fit: Some(FitSides { a: vec!["a".into()], b: vec!["b".into()], pull: Some([1.0, 0.0, 0.0]), meant: Some(meant), kind: Some(kind.into()), travel: None }),
        view,
    }
}

/// The camera that looks at `b`'s +X face from the +X+Y diagonal, level.
fn diagonal() -> Value {
    json!({ "cam": [1, 1, 0], "target": [10, 5, 5], "distance": 45 })
}

#[test]
fn the_two_sides_take_their_colours_and_the_rest_is_faint() {
    let rig = rig("colours");
    let path = boxes(&rig.dir);
    let view = json!({ "map": false, "cam": [0.3, -1, 0.8], "target": [0, 5, 5], "distance": 90 });
    let fit = Fit::open(&rig.viewport, &rig.service, &spec(&path, [0.15, 0.35], "sliding", view), false).unwrap();
    rig.settle(&fit);
    let picture = rig.picture();
    let named = [("a", colors::A), ("b", colors::B)];
    assert_eq!(nearest(picture.at(rig.pixel([15.2, 5.0, 7.0])), &named), "a", "a's top");
    assert_eq!(nearest(picture.at(rig.pixel([5.0, 5.0, 10.0])), &named), "b", "b's top");
    assert_eq!(nearest(picture.at(rig.pixel([-17.5, 5.0, 10.0])), &named), "faint", "c's top, drawn as edges alone");
}

/// The colour on `b`'s meeting face where it shows past `a` drawn apart.
fn meeting_colour(name: &str, meant: [f64; 2], kind: &str) -> &'static str {
    let rig = rig(name);
    let path = boxes(&rig.dir);
    let fit = Fit::open(&rig.viewport, &rig.service, &spec(&path, meant, kind, diagonal()), false).unwrap();
    let report = rig.settle(&fit);
    assert_eq!(report["status"], "measured", "{report}");
    assert!((report["least"]["mm"].as_f64().unwrap() - 0.2).abs() < 1e-6, "{report}");
    fit.command(&json!({ "do": "pose", "pose": "apart" })).unwrap().unwrap();
    std::thread::sleep(layer::SLIDE + Duration::from_millis(50));
    let picture = rig.picture();
    nearest(picture.at(rig.pixel([10.0, 6.2, 5.0])), &CLEARANCE)
}

#[test]
fn a_fit_of_two_tenths_is_as_meant_when_fifteen_to_thirty_five_hundredths_is_meant() {
    assert_eq!(meeting_colour("meant", [0.15, 0.35], "sliding"), "meant");
}

#[test]
fn a_fit_of_two_tenths_is_tight_when_half_a_millimetre_and_up_is_meant() {
    assert_eq!(meeting_colour("tight", [0.5, f64::INFINITY], "clear"), "tight");
}

#[test]
fn apart_moves_a_by_the_clear_distance_and_the_margin_along_the_pull() {
    let rig = rig("apart");
    let path = boxes(&rig.dir);
    let fit = Fit::open(&rig.viewport, &rig.service, &spec(&path, [0.15, 0.35], "sliding", diagonal()), false).unwrap();
    let report = rig.settle(&fit);
    let clear = report["pull"]["clear_mm"].as_f64().unwrap();
    let region = {
        let st = fit.lock();
        let m = st.measured.as_ref().unwrap();
        let mut region = m.region_a;
        region.union(&m.region_b);
        region.size()
    };
    let margin = 2.0_f64.max(0.1 * 10.0).max(0.5 * (region[1].powi(2) + region[2].powi(2)).sqrt());
    let after = fit.command(&json!({ "do": "pose", "pose": "apart" })).unwrap().unwrap();
    assert_eq!(after["pose"], "apart");
    let apart: Vec<f64> = serde_json::from_value(after["apart"]["mm"].clone()).unwrap();
    assert!((apart[0] - (clear + margin)).abs() < 1e-9 && apart[1].abs() < 1e-12 && apart[2].abs() < 1e-12, "{apart:?} for {clear} clear");
    std::thread::sleep(layer::SLIDE + Duration::from_millis(50));
    let drawn: Vec<f64> = serde_json::from_value(fit.report()["drawn_mm"].clone()).unwrap();
    assert_eq!(drawn, apart, "side a is drawn where the pose puts it once the slide ends");
    let picture = rig.picture();
    let named = [("a", colors::A), ("b", colors::B)];
    let end = rig.pixel([20.2 + apart[0] - 0.5, 5.0, 5.0]);
    assert_eq!(nearest(picture.at(end), &named), "a", "a's far end has moved out to where apart puts it");
}

#[test]
fn the_section_removes_the_side_its_normal_points_to() {
    let rig = rig("section");
    let path = boxes(&rig.dir);
    let fit = Fit::open(&rig.viewport, &rig.service, &spec(&path, [0.15, 0.35], "sliding", json!({ "map": false })), false).unwrap();
    let report = rig.settle(&fit);
    assert!(report["sections"].as_u64().unwrap() >= 1, "{report}");
    let n = DVec3::from(fit.lock().measured.as_ref().unwrap().report.sections[0].normal);
    let look = n.cross(DVec3::X).normalize();
    let target = [5.0, 5.0, 5.0];
    rig.viewport.frame_box(Aabb { min: [-2.0; 3], max: [12.0; 3] }, Some((look, n.any_orthonormal_vector()))).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let kept = rig.pixel((DVec3::from(target) - n * 3.0).to_array());
    let cut = rig.pixel((DVec3::from(target) + n * 3.0).to_array());
    let named = [("b", colors::B)];
    let before = rig.picture();
    assert_eq!(nearest(before.at(kept), &named), "b");
    assert_eq!(nearest(before.at(cut), &named), "b");
    fit.command(&json!({ "do": "section", "section": "first" })).unwrap().unwrap();
    let after = rig.picture();
    assert_eq!(nearest(after.at(kept), &named), "b", "the side behind the normal stays");
    assert_eq!(nearest(after.at(cut), &named), "faint", "the side the normal points to is gone");
}

#[test]
fn the_state_round_trips_through_retarget() {
    let rig = rig("state");
    let path = boxes(&rig.dir);
    let fit = Fit::open(&rig.viewport, &rig.service, &spec(&path, [0.15, 0.35], "sliding", json!({})), false).unwrap();
    rig.settle(&fit);
    fit.command(&json!({ "do": "pose", "pose": "apart" })).unwrap().unwrap();
    fit.command(&json!({ "do": "map", "on": false })).unwrap().unwrap();
    fit.command(&json!({ "do": "section", "section": "first" })).unwrap().unwrap();
    let state = Companion::state(fit.as_ref());
    assert_eq!(state["pose"], "apart");
    assert_eq!(state["map"], false);
    let plane = state["section"].clone();
    assert!(serde_json::from_value::<Section>(plane.clone()).is_ok(), "{plane}");

    assert!(fit.retarget(&spec(&path, [0.15, 0.35], "sliding", json!({ "pose": "seated", "map": true }))));
    let reset = Companion::state(fit.as_ref());
    assert_eq!((reset["pose"].as_str(), reset["map"].as_bool(), reset.get("section")), (Some("seated"), Some(true), None));

    let view = Value::Object(state.clone());
    assert!(fit.retarget(&spec(&path, [0.15, 0.35], "sliding", view)));
    let back = Companion::state(fit.as_ref());
    assert_eq!(back, state, "the state a link wrote comes back through retarget");
    assert_eq!(fit.report()["section"], "first");

    let other = spec(&path, [0.15, 0.35], "sliding", json!({}));
    let mut swapped = other.clone();
    swapped.fit.as_mut().unwrap().a = vec!["c".into()];
    assert!(!fit.retarget(&swapped), "a different pair is measured again by a new companion");
}

#[test]
fn a_captive_part_cannot_be_drawn_apart_and_says_why() {
    let rig = rig("captive");
    let path = rig.dir.join("captive.obj");
    let text = obj_box("b", [0.0; 3], [10.0; 3], 0) + &box_faces([2.0; 3], [8.0; 3], 8, true) + &obj_box("a", [3.5; 3], [6.5; 3], 16);
    std::fs::write(&path, text).unwrap();
    let mut spec = spec(&path, [0.15, 0.35], "sliding", json!({}));
    spec.fit.as_mut().unwrap().pull = None;
    let fit = Fit::open(&rig.viewport, &rig.service, &spec, false).unwrap();
    let report = rig.settle(&fit);
    assert_eq!(report["apart"]["available"], false, "{report}");
    let refused = fit.command(&json!({ "do": "pose", "pose": "apart" })).unwrap().unwrap_err();
    assert!(format!("{refused}").contains("cannot be drawn apart"), "{refused}");
    assert_eq!(Companion::state(fit.as_ref())["pose"], "seated");
}

#[test]
fn a_picked_pair_keeps_the_assembly_identity_and_remeasures_when_changed() {
    let rig = rig("picked");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount").canonicalize().unwrap();
    let opened = rig.service.answer(&json!({ "op": "project.open", "root": root })).unwrap();
    let project = opened["project"].as_str().unwrap();
    let screws = rig.service.resolve_stage(project, &json!({"view": "fit", "name": "PM-0005"})).unwrap();
    assert_eq!(screws.solids, ["screw-*"], "a part represented only by a BOM entry remains selectable");
    let resolve = |fixed: &str| {
        rig.service.resolve_stage(project, &json!({ "view": "fit", "name": "PM-0004", "moving": "pump", "fixed": fixed })).unwrap()
    };
    let fit = Fit::open(&rig.viewport, &rig.service, &resolve("cover"), false).unwrap();
    let report = rig.settle(&fit);
    assert_eq!(report["status"], "measured");
    assert!((report["least"]["mm"].as_f64().unwrap() - 1.5).abs() < 0.001);
    let view = rig.viewport.view_state();
    assert_eq!(view["name"], "PM-0004");
    assert_eq!(view["moving"], "pump");
    assert_eq!(view["fixed"], "cover");
    for pose in ["apart", "seated"] {
        let reply = fit.command(&json!({"do": "pose", "pose": pose})).unwrap().unwrap();
        assert_eq!(reply["pose"], pose);
    }
    let next = resolve("bracket");
    assert!(!fit.retarget(&next));
    let changed = Fit::open(&rig.viewport, &rig.service, &next, false).unwrap();
    let updated = rig.settle(&changed);
    assert_eq!(updated["b"], json!(["bracket"]));
    assert!((updated["least"]["mm"].as_f64().unwrap() - 0.2).abs() < 0.001);
}

#[test]
fn the_sample_fits_are_measured_and_named_in_plain_words() {
    let rig = rig("sample");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount").canonicalize().unwrap();
    let opened: Value = serde_json::from_str(&rig.service.call(&json!({ "op": "project.open", "root": root }).to_string())).unwrap();
    let project = opened["result"]["project"].as_str().unwrap().to_owned();
    for id in ["pump-on-bracket", "cover-over-pump"] {
        let spec = rig.service.resolve_stage(&project, &json!({ "view": "fit", "name": id })).unwrap();
        let fit = Fit::open(&rig.viewport, &rig.service, &spec, false).unwrap();
        let report = rig.settle(&fit);
        assert_eq!(report["status"], "measured", "{id}: {report}");
        assert!(["fits", "tight", "loose", "cuts", "unmeasured"].contains(&report["state"].as_str().unwrap()), "{id}: {report}");
        assert!(report["legend"].as_array().is_some_and(|l| !l.is_empty()));
    }
}

/// The direction from the stage's target to its camera.
fn looking_from(rig: &Rig) -> DVec3 {
    let dir: Vec<f64> = rig.viewport.camera_info().unwrap()["dir"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    DVec3::from_slice(&dir).normalize()
}

#[test]
fn a_camera_in_the_link_wins_over_the_fits_framing() {
    let rig = rig("camera");
    let path = boxes(&rig.dir);
    let fit = Fit::open(&rig.viewport, &rig.service, &spec(&path, [0.15, 0.35], "sliding", json!({ "camera": "top" })), false).unwrap();
    rig.settle(&fit);
    std::thread::sleep(Duration::from_millis(200));
    assert!(looking_from(&rig).dot(DVec3::Z) > 0.99, "the named camera: {}", looking_from(&rig));

    assert!(fit.retarget(&spec(&path, [0.15, 0.35], "sliding", json!({ "cam": [0, -1, 0], "target": [5, 5, 5], "distance": 80 }))));
    std::thread::sleep(Duration::from_millis(200));
    assert!(looking_from(&rig).dot(DVec3::NEG_Y) > 0.99, "a link to the fit already shown moves its camera: {}", looking_from(&rig));
}

#[test]
fn tag_and_legend_numbers_read_as_measured() {
    assert_eq!(readout::mm(0.2234), "0.22 mm");
    assert_eq!(readout::mm(-0.05), "-0.050 mm");
    assert_eq!(readout::mm(0.0001), "0.000 mm");
    let legend = readout::legend([0.15, 0.35]);
    let keys: Vec<&str> = legend.iter().map(|b| b["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["cuts", "tight", "meant", "loose"]);
    let press = readout::legend([-0.2, -0.01]);
    let keys: Vec<&str> = press.iter().map(|b| b["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["tight", "meant", "loose"], "interference that is meant is not cutting in");
    assert_eq!(readout::plane(&Section { at: [1.23456, 0.0, -2.0], normal: [0.0, 1.0, 0.0] }), json!({ "at": [1.235, 0.0, -2.0], "normal": [0.0, 1.0, 0.0] }));
}
