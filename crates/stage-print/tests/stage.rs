//! The print stage drawn off screen over the real limit switch slice: what time zero, the end, a
//! layer and the legend's switches draw, that leaving out buried beads draws the same picture,
//! and that the view's state comes back through a retarget.

use bomcad_print::PrintFile as Sliced;
use bomcad_render::image::Image;
use bomcad_render::model::Stage;
use bomcad_render::viewport::{Emit, Viewport};
use bomcad_service::{Companion, PrintFile, Service, StageSpec};
use bomcad_stage_print::{PrintStage, open_stage};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const W: u32 = 480;
const H: u32 = 360;
const EVERY_GROUP: &str = "part,support,interface,bridge,skirt,tower";

fn sliced() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../print/tests/data/limit_switch.gcode.3mf")
}

fn spec(view: Value) -> StageSpec {
    StageSpec {
        title: "limit_switch.gcode.3mf".into(),
        subtitle: String::new(),
        scene: None,
        solids: Vec::new(),
        print: Some(PrintFile {
            path: sliced(),
            plate: 1,
        }),
        fit: None,
        view,
    }
}

struct Bench {
    view: Arc<Viewport>,
    stage: Arc<PrintStage>,
    heard: Arc<Mutex<Vec<Value>>>,
}

impl Bench {
    /// The limit switch on an off-screen stage through `view`, read and ready.
    fn new(view: Value) -> Bench {
        Self::open(&spec(view))
    }

    fn open(spec: &StageSpec) -> Bench {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let into = heard.clone();
        let emit: Emit = Arc::new(move |e| into.lock().unwrap().push(e));
        let viewport = Viewport::new(Stage::new(), None, emit);
        viewport.resize(W, H, 1.0);
        let service = Service::new(&std::env::temp_dir().join("bomcad-stage-print-tests")).unwrap();
        let stage = open_stage(&viewport, &service, spec, false).unwrap();
        let bench = Bench {
            view: viewport,
            stage,
            heard,
        };
        let start = Instant::now();
        while !bench.said("view.loaded") {
            assert!(
                !bench.said("view.failed"),
                "{:?}",
                bench.heard.lock().unwrap()
            );
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "the plate was not read"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        bench
    }

    fn said(&self, event: &str) -> bool {
        self.heard
            .lock()
            .unwrap()
            .iter()
            .any(|e| e["event"] == event)
    }

    fn tell(&self, command: Value) -> Value {
        self.stage
            .command(&command)
            .expect("a print command")
            .unwrap()
    }

    fn picture(&self) -> Image {
        Image::decode(&self.view.png(W, H).unwrap()).unwrap()
    }

    /// What the stage draws with every group hidden: the plate alone.
    fn plate_alone(&self) -> Image {
        self.tell(json!({"do": "hide", "groups": EVERY_GROUP}));
        let plate = self.picture();
        self.tell(json!({"do": "show", "groups": EVERY_GROUP}));
        plate
    }
}

#[test]
fn a_new_slice_at_the_same_path_requires_a_fresh_stage() {
    let path = std::env::temp_dir().join(format!("bomcad-reslice-{}.gcode.3mf", std::process::id()));
    std::fs::copy(sliced(), &path).unwrap();
    let mut selection = spec(json!({"view": "print"}));
    selection.print.as_mut().unwrap().path = path.clone();
    let bench = Bench::open(&selection);
    selection.view["layer"] = json!(2);
    assert!(bench.stage.retarget(&selection));
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount/prints/bracket.gcode.3mf"),
        &path,
    ).unwrap();
    assert!(!bench.stage.retarget(&selection));
    std::fs::remove_file(path).unwrap();
}

/// The pixels where two pictures differ by more than a small step.
fn changed(a: &Image, b: &Image) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for (i, (p, q)) in a
        .rgba
        .chunks_exact(4)
        .zip(b.rgba.chunks_exact(4))
        .enumerate()
    {
        if p.iter().zip(q).any(|(x, y)| x.abs_diff(*y) > 8) {
            out.push((i as u32 % a.width, i as u32 / a.width));
        }
    }
    out
}

/// A straight-down or straight-on orthographic view `span` mm high about `target`.
fn ortho(cam: [f64; 3], up: [f64; 3], target: [f64; 3], span: f64) -> Value {
    json!({"view": "print", "cam": cam, "up": up, "target": target, "span": span})
}

fn summary() -> bomcad_print::Summary {
    Sliced::open(&sliced()).unwrap().read(1).unwrap().summary
}

#[test]
fn nothing_is_drawn_at_time_zero() {
    let bench = Bench::new(json!({"view": "print", "time": 0}));
    let plate = bench.plate_alone();
    assert!(
        changed(&bench.picture(), &plate).is_empty(),
        "something is drawn before the print starts"
    );
    bench.tell(json!({"do": "seek", "end": true}));
    assert!(
        changed(&bench.picture(), &plate).len() > 50,
        "the finished print draws nothing"
    );
}

#[test]
fn the_finished_print_spans_its_build_volume() {
    let volume = summary().build_volume.unwrap();
    let centre = [
        (volume.min[0] + volume.max[0]) / 2.0,
        (volume.min[1] + volume.max[1]) / 2.0,
        (volume.min[2] + volume.max[2]) / 2.0,
    ];
    let span = 10.0;
    let mm = 2.0 * span / H as f64;
    let extent = |bench: &Bench| {
        let pixels = changed(&bench.picture(), &bench.plate_alone());
        let xs = pixels.iter().map(|p| p.0);
        let ys = pixels.iter().map(|p| p.1);
        let (x0, x1) = (
            xs.clone().min().unwrap() as f64,
            xs.max().unwrap() as f64 + 1.0,
        );
        let (y0, y1) = (
            ys.clone().min().unwrap() as f64,
            ys.max().unwrap() as f64 + 1.0,
        );
        (
            (x0 - W as f64 / 2.0) * mm,
            (x1 - W as f64 / 2.0) * mm,
            (H as f64 / 2.0 - y1) * mm,
            (H as f64 / 2.0 - y0) * mm,
        )
    };
    // From above: x and y. A bead reaches half its width (0.23 mm) past the path's ends and edges.
    let top = Bench::new(ortho([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], centre, span));
    let (left, right, near, far) = extent(&top);
    let reach = 0.23 + 2.0 * mm;
    for (drawn, path, what) in [
        (left, volume.min[0] - centre[0], "low x"),
        (right, volume.max[0] - centre[0], "high x"),
        (near, volume.min[1] - centre[1], "low y"),
        (far, volume.max[1] - centre[1], "high y"),
    ] {
        assert!(
            (drawn - path).abs() <= reach,
            "{what}: drawn to {drawn:.3} mm from the centre, the moves reach {path:.3}"
        );
    }
    // From the front: z. The top layer's beads end at its height; the first layer's sit on the bed.
    let front = Bench::new(ortho([0.0, -1.0, 0.0], [0.0, 0.0, 1.0], centre, span));
    let (_, _, bottom, top_z) = extent(&front);
    assert!(
        (top_z - (volume.max[2] - centre[2])).abs() <= 2.0 * mm,
        "the top is drawn at {:.3}, the last layer is at {:.3}",
        top_z + centre[2],
        volume.max[2]
    );
    assert!(
        (bottom + centre[2]).abs() <= 2.0 * mm,
        "the bottom is drawn at {:.3}, not on the bed",
        bottom + centre[2]
    );
}

#[test]
fn a_layer_draws_only_the_layers_up_to_it() {
    let tp = Sliced::open(&sliced()).unwrap().read(1).unwrap();
    let n = 12;
    let (z, above) = (tp.layers[n - 1].z as f64, tp.layers[n].z as f64);
    let span = 10.0;
    let mm = 2.0 * span / H as f64;
    let bench = Bench::new(ortho(
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [90.0, 90.0, 4.0],
        span,
    ));
    bench.tell(json!({"do": "seek", "layer": n}));
    let pixels = changed(&bench.picture(), &bench.plate_alone());
    let top_row = pixels
        .iter()
        .map(|p| p.1)
        .min()
        .expect("layer 12 draws something") as f64;
    let drawn = 4.0 + (H as f64 / 2.0 - top_row) * mm;
    assert!(
        drawn <= z + 2.0 * mm,
        "layer {n} tops out at {z} mm, but beads are drawn up to {drawn:.3} mm"
    );
    assert!(
        drawn >= z - 2.0 * mm,
        "layer {n} tops out at {z} mm, but nothing is drawn above {drawn:.3} mm"
    );
    assert!(drawn < above, "layer {} ({above} mm) is drawn too", n + 1);
    assert_eq!(
        bench.tell(json!({"do": "seek", "layer": n}))["layer"],
        json!(n)
    );
}

#[test]
fn hiding_a_group_removes_its_pixels() {
    let tp = Sliced::open(&sliced()).unwrap().read(1).unwrap();
    let bridge = tp
        .moves
        .iter()
        .find(|m| m.feature() == bomcad_print::Feature::Bridge)
        .expect("the slice has bridges");
    let bench = Bench::new(ortho(
        [0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0],
        [90.0, 90.0, 4.0],
        8.0,
    ));
    bench.tell(json!({"do": "seek", "layer": bridge.layer}));
    let plate = bench.plate_alone();
    let all = bench.picture();
    bench.tell(json!({"do": "hide", "group": "bridge"}));
    assert!(
        !changed(&all, &bench.picture()).is_empty(),
        "hiding the bridges of layer {} changes nothing",
        bridge.layer
    );
    bench.tell(json!({"do": "hide", "group": "part"}));
    assert!(
        changed(&bench.picture(), &plate).is_empty(),
        "with the part and the bridges hidden, something is still drawn"
    );
    bench.tell(json!({"do": "show", "group": "bridge"}));
    assert!(
        !changed(&bench.picture(), &plate).is_empty(),
        "the bridges alone draw nothing"
    );
    assert_eq!(bench.stage.state()["hidden"], json!("part"));
}

#[test]
fn leaving_out_buried_beads_draws_the_same_picture() {
    let bench = Bench::new(json!({"view": "print"}));
    for (moment, look) in [
        (json!({"do": "seek", "end": true}), [0.5, -1.0, 0.7]),
        (json!({"do": "seek", "end": true}), [-1.0, 0.4, 0.3]),
        (json!({"do": "seek", "time": 150}), [0.2, -0.3, 1.0]),
        (json!({"do": "seek", "layer": 20}), [1.0, 1.0, 0.8]),
    ] {
        bench.tell(moment);
        bench
            .view
            .command(&json!({"do": "look", "dir": look}))
            .unwrap();
        bench.view.command(&json!({"do": "frame"})).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        let ours = bench.picture();
        bench.stage.draw_everything(true);
        let every = bench.picture();
        bench.stage.draw_everything(false);
        let differ = changed(&ours, &every).len();
        assert!(
            differ * 1000 <= (W * H) as usize,
            "{differ} pixels differ from drawing every bead"
        );
    }
}

#[test]
fn state_round_trips_through_retarget() {
    let first = Bench::new(json!({"view": "print"}));
    first.tell(json!({"do": "seek", "time": 123.5}));
    first.tell(json!({"do": "color", "by": "height"}));
    first.tell(json!({"do": "hide", "group": "bridge"}));
    first.tell(json!({"do": "travel", "on": true}));
    first.tell(json!({"do": "speed", "speed": 300}));
    let state = first.stage.state();
    assert_eq!(state["time"], json!(123.5));
    assert_eq!(state["color"], json!("height"));
    assert_eq!(state["hidden"], json!("bridge"));
    assert_eq!(state["travel"], json!("1"));
    assert_eq!(state["speed"], json!("300"));

    let second = Bench::new(json!({"view": "print"}));
    let mut view = json!({"view": "print"});
    view.as_object_mut().unwrap().extend(state.clone());
    assert!(second.stage.retarget(&spec(view)));
    assert_eq!(second.stage.state(), state);
    assert!(
        changed(&first.picture(), &second.picture()).is_empty(),
        "the same state draws a different picture"
    );

    let mut other_plate = spec(json!({"view": "print", "plate": 2}));
    other_plate.print.as_mut().unwrap().plate = 2;
    assert!(
        !second.stage.retarget(&other_plate),
        "a new plate is read again"
    );
}

#[test]
fn playing_moves_the_moment_and_pausing_holds_it() {
    let bench = Bench::new(json!({"view": "print", "time": 10}));
    bench.tell(json!({"do": "play", "speed": 60}));
    std::thread::sleep(Duration::from_millis(500));
    let playing = bench.stage.state();
    assert_eq!(playing["playing"], json!("1"));
    bench.tell(json!({"do": "pause"}));
    let paused = bench.stage.state();
    let t = paused["time"].as_f64().unwrap();
    assert!(
        t > 30.0 && t < 60.0,
        "half a second at 60 s a second from 10 s is {t}"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(bench.stage.state()["time"], paused["time"]);
    assert!(bench.said("print.time"), "playback told the app nothing");
}
