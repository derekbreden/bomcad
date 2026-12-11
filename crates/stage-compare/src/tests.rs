use super::*;
use bomcad_render::image::Image;
use bomcad_render::model::Stage;
use bomcad_render::viewport::Emit;
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};

const W: u32 = 320;
const H: u32 = 240;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bomcad-stage-compare-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("project/cad")).unwrap();
    dir.canonicalize().unwrap()
}

/// A box with four vertices a face, as a CAD exporter writes one.
fn boxed(name: &str, lo: [f32; 3], hi: [f32; 3]) -> Solid {
    let corner = |i: usize| [if i & 1 == 1 { hi[0] } else { lo[0] }, if i & 2 == 2 { hi[1] } else { lo[1] }, if i & 4 == 4 { hi[2] } else { lo[2] }];
    let faces: [([usize; 4], [f32; 3]); 6] = [
        ([0, 2, 6, 4], [-1.0, 0.0, 0.0]),
        ([1, 5, 7, 3], [1.0, 0.0, 0.0]),
        ([0, 4, 5, 1], [0.0, -1.0, 0.0]),
        ([2, 3, 7, 6], [0.0, 1.0, 0.0]),
        ([0, 1, 3, 2], [0.0, 0.0, -1.0]),
        ([4, 6, 7, 5], [0.0, 0.0, 1.0]),
    ];
    let mut solid = Solid { name: name.into(), ..Solid::default() };
    for (quad, normal) in faces {
        let at = solid.positions.len() as u32;
        for c in quad {
            solid.positions.push(corner(c));
            solid.normals.push(normal);
        }
        solid.indices.extend([at, at + 2, at + 1, at, at + 3, at + 2]);
        let face = solid.faces.len() as u32 * 2;
        solid.faces.push([face, face + 1]);
    }
    solid
}

/// A flat scene file of `solids`; `revision` makes each one written a different size.
fn write(path: &Path, solids: Vec<Solid>, revision: &str) {
    let scene = Scene { digest: String::new(), format: Format::Payload, units: Units::Millimetre, up: Up::Z, solids, meta: json!({ "revision": revision }) };
    std::fs::write(path, bomcad_io::write_payload(&scene).unwrap()).unwrap();
}

struct Bench {
    _dir: PathBuf,
    viewport: Arc<Viewport>,
    events: Receiver<Value>,
    comparing: Arc<Comparing>,
}

impl Bench {
    fn png(&self) -> Image {
        let png = self.viewport.png(W, H).unwrap();
        if let Some(dir) = std::env::var_os("BOMCAD_COMPARE_PICTURES") {
            let n = std::fs::read_dir(&dir).map_or(0, |d| d.count());
            std::fs::write(Path::new(&dir).join(format!("{n:02}.png")), &png).unwrap();
        }
        Image::decode(&png).unwrap()
    }

    fn command(&self, command: Value) -> Value {
        self.comparing.command(&command).expect("the companion's own command").unwrap()
    }

    /// The pixel a world point falls on.
    fn pixel(&self, p: [f64; 3]) -> [f64; 2] {
        let info = self.viewport.camera_info().unwrap();
        let m: Vec<f64> = info["view_proj"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let clip: Vec<f64> = (0..4).map(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r]).collect();
        [(clip[0] / clip[3] + 1.0) / 2.0 * f64::from(W), (1.0 - clip[1] / clip[3]) / 2.0 * f64::from(H)]
    }
}

/// A project whose model was read as `before`, then rewritten as `after`, compared on an off-screen
/// stage looking along +Y from the front, orthographic.
fn bench(name: &str, before: Vec<Solid>, after: Vec<Solid>, mode: &str) -> Bench {
    let dir = folder(name);
    let root = dir.join("project");
    let file = root.join("cad/part.mesh");
    write(&file, before, "a");
    let service = Service::new(&dir.join("cache")).unwrap();
    let opened: Value = serde_json::from_str(&service.call(&json!({"op": "project.open", "root": root}).to_string())).unwrap();
    let project = opened["result"]["project"].as_str().unwrap().to_owned();
    let view = json!({"view": "3d", "name": "cad/part.mesh"});
    service.resolve_stage(&project, &view).unwrap();
    let ask = json!({"op": "versions.list", "project": project, "name": "cad/part.mesh"}).to_string();
    let kept = (0..400).any(|_| {
        let reply: Value = serde_json::from_str(&service.call(&ask)).unwrap();
        let some = reply["result"]["versions"].as_array().is_some_and(|v| !v.is_empty());
        if !some {
            std::thread::sleep(Duration::from_millis(25));
        }
        some
    });
    assert!(kept, "the engine keeps the version it read");
    write(&file, after, "bb");
    let view = json!({"view": "3d", "name": "cad/part.mesh", "compare": mode, "cam": [0, -1, 0], "up": [0, 0, 1], "target": [20.5, 15, 5], "span": 26});
    let spec = service.resolve_stage(&project, &view).unwrap();
    let (sender, events) = channel::<Value>();
    let sender = Mutex::new(sender);
    let emit: Emit = Arc::new(move |event| {
        let _ = sender.lock().unwrap_or_else(|e| e.into_inner()).send(event);
    });
    let viewport = Viewport::new(Stage::new(), None, emit);
    viewport.resize(W, H, 1.0);
    let comparing = Comparing::open(&viewport, &service, &spec, false).unwrap();
    let bench = Bench { _dir: dir, viewport, events, comparing };
    let started = Instant::now();
    while bench.command(json!({"do": "compare.report"}))["status"] == "comparing" {
        assert!(started.elapsed() < Duration::from_secs(60), "the comparison is made within a minute");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(bench.command(json!({"do": "compare.report"}))["status"], "ready");
    let compare_scene = || {
        let solids = bench.viewport.command(&json!({"do": "solids"})).ok();
        let names = solids.as_ref().and_then(|s| s["solids"].as_array()).cloned().unwrap_or_default();
        !bench.viewport.loading() && names.iter().any(|s| s["name"].as_str().is_some_and(|n| n.starts_with(bomcad_compare::WAS)))
    };
    while !compare_scene() {
        assert!(started.elapsed() < Duration::from_secs(60), "the stage shows the compare scene within a minute");
        std::thread::sleep(Duration::from_millis(20));
    }
    while bench.events.try_recv().is_ok() {}
    bench
}

fn wall() -> (Vec<Solid>, Vec<Solid>) {
    (vec![boxed("wall", [0.0; 3], [40.0, 30.0, 10.0])], vec![boxed("wall", [0.0; 3], [41.0, 30.0, 10.0])])
}

/// Whether a pixel is the comparison's blue: far bluer than the slate stage or the grey model.
fn tinted(image: &Image, x: usize, y: usize) -> bool {
    let p = &image.rgba[(y * image.width as usize + x) * 4..][..4];
    i32::from(p[2]) - i32::from(p[0]) > 90
}

#[test]
fn a_wipe_at_either_end_is_one_version_alone() {
    let (before, after) = wall();
    let b = bench("ends", before, after, "wipe");
    b.command(json!({"do": "compare.wipe", "at": 0.0}));
    let wiped_left = b.png();
    b.command(json!({"do": "compare.mode", "mode": "flip"}));
    let after_alone = b.png();
    assert!(wiped_left.rgba == after_alone.rgba, "at 0 the wipe shows the current version alone");
    b.command(json!({"do": "compare.mode", "mode": "wipe"}));
    b.command(json!({"do": "compare.wipe", "at": 1.0}));
    let wiped_right = b.png();
    b.command(json!({"do": "compare.mode", "mode": "flip"}));
    b.command(json!({"do": "compare.flip", "before": true}));
    let before_alone = b.png();
    assert!(wiped_right.rgba == before_alone.rgba, "at 1 the wipe shows the earlier version alone");
    assert!(after_alone.rgba != before_alone.rgba, "the two versions differ on screen");
    b.command(json!({"do": "compare.mode", "mode": "wipe"}));
    b.command(json!({"do": "compare.wipe", "at": 0.5}));
    let halves = b.png();
    let column = |image: &Image, x: usize| (0..H as usize).map(|y| image.rgba[(y * W as usize + x) * 4..][..4].to_vec()).collect::<Vec<_>>();
    let right = (W as usize * 3) / 4;
    assert_eq!(column(&halves, right), column(&after_alone, right), "right of the divider is the current version");
    assert_eq!(b.comparing.state()["compare"], "wipe");
}

#[test]
fn the_difference_tints_only_where_the_geometry_differs() {
    let (before, after) = wall();
    let b = bench("difference", before, after, "difference");
    let image = b.png();
    let (lo, hi) = (b.pixel([40.0, 0.0, 5.0])[0], b.pixel([41.0, 0.0, 5.0])[0]);
    let mut count = 0;
    for y in 0..H as usize {
        for x in 0..W as usize {
            if tinted(&image, x, y) {
                count += 1;
                assert!((x as f64) >= lo.min(hi) - 2.0 && (x as f64) <= lo.max(hi) + 2.0, "a tinted pixel at {x},{y} is outside the added wall, {lo}..{hi}");
            }
        }
    }
    assert!(count > 0, "the added wall is tinted");
    b.command(json!({"do": "compare.mode", "mode": "flip"}));
    let plain = b.png();
    assert!(!(0..H as usize).any(|y| (0..W as usize).any(|x| tinted(&plain, x, y))), "flip tints nothing");
    let report = b.command(json!({"do": "compare.report"}));
    assert_eq!(report["summary"]["changed"], 1);
    assert!((report["summary"]["added_mm3"].as_f64().unwrap() - 300.0).abs() < 1e-3);
}

#[test]
fn identical_solids_are_drawn_once_for_both_versions() {
    let base = boxed("base", [0.0; 3], [40.0, 30.0, 4.0]);
    let before = vec![base.clone(), boxed("post", [10.0, 10.0, 4.0], [20.0, 20.0, 10.0])];
    let after = vec![base, boxed("post", [10.0, 10.0, 4.0], [20.0, 20.0, 12.0])];
    let b = bench("shared", before, after, "wipe");
    let solids: Vec<String> = b.viewport.command(&json!({"do": "solids"})).unwrap()["solids"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(solids.iter().filter(|s| s.ends_with("base")).count(), 1, "{solids:?}");
    assert!(solids.contains(&"was:post".to_owned()), "{solids:?}");
    assert_eq!(b.command(json!({"do": "compare.report"}))["computed"], 1);
}
