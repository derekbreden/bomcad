//! A stage drawn off screen over the example bracket: what a pixel picks, what hiding and cutting
//! change, and that the stage draws what `bomcad render` draws.

use bomcad_render::Renderer;
use bomcad_render::camera::Camera;
use bomcad_render::image::Image;
use bomcad_render::job::Job;
use bomcad_render::model::Stage;
use bomcad_render::probe::Probe;
use bomcad_render::scene::Aabb;
use bomcad_render::view;
use bomcad_render::viewport::{Emit, Mode, Show, Viewport};
use glam::DVec3;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const W: u32 = 400;
const H: u32 = 300;

fn bracket() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/bracket/bracket.mesh")
}

struct Stagehand {
    view: Arc<Viewport>,
    heard: Arc<Mutex<Vec<Value>>>,
}

impl Stagehand {
    fn new() -> Stagehand {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let into = heard.clone();
        let emit: Emit = Arc::new(move |e| into.lock().unwrap().push(e));
        let view = Viewport::new(Stage::new(), None, emit);
        view.resize(W, H, 1.0);
        Stagehand { view, heard }
    }

    /// Shows the bracket with `view` and waits until it is loaded.
    fn show(&self, view: Value, keep_camera: bool) {
        let before = self.loads();
        self.view.show(Show {
            path: bracket(),
            options: Default::default(),
            view,
            solids: Vec::new(),
            keep_camera,
            label: "bracket.mesh".into(),
        });
        let start = Instant::now();
        while self.loads() == before {
            let failed: Vec<Value> = self.heard.lock().unwrap().iter().filter(|e| e["event"] == "view.failed").cloned().collect();
            assert!(failed.is_empty(), "{failed:?}");
            assert!(start.elapsed() < Duration::from_secs(60), "the bracket did not load");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn loads(&self) -> usize {
        self.heard.lock().unwrap().iter().filter(|e| e["event"] == "view.loaded").count()
    }

    fn camera(&self) -> Camera {
        self.view.camera().expect("a model is shown")
    }
}

#[test]
fn turning_the_opening_view_keeps_the_assembly_in_frame_until_zoomed() {
    let stage = Stagehand::new();
    stage.show(json!({}), false);
    let start = stage.view.view_state();
    let scene = bomcad_io::load(&bracket(), &Default::default()).unwrap();
    for _ in 0..24 {
        stage.view.orbit(50.0, 0.0);
        let camera = stage.camera();
        for p in scene.solids.iter().flat_map(|s| &s.positions) {
            let (x, y, _) = camera.to_screen(DVec3::from(p.map(f64::from)));
            assert!((0.0..W as f64).contains(&x) && (0.0..H as f64).contains(&y), "off the stage at {x}, {y}");
        }
    }
    assert_eq!(stage.view.view_state(), start);
    stage.view.zoom(3.0, 125.0, 140.0);
    let close = stage.view.view_state();
    stage.view.orbit(300.0, 0.0);
    let turned = stage.view.view_state();
    assert_eq!(turned["target"], close["target"]);
    assert_eq!(turned["distance"], close["distance"]);
}

#[test]
fn print_auto_fit_clears_the_dock_and_respects_a_saved_camera() {
    let stage = Stagehand::new();
    let view = &stage.view;
    let print = Aabb { min: [70.0, 70.0, 0.0], max: [110.0, 110.0, 43.5] };
    let bed = Aabb { min: [0.0; 3], max: [180.0, 180.0, 43.5] };
    view.resize(748, 760, 1.0);
    view.show_layers(&json!({"cam": [0.5, -1.0, 0.7]}), false).unwrap();
    view.set_bounds(print, bed);
    let dock = |bottom: f64| {
        view.command(&json!({"do": "backdrop", "frame": [0, 0, 748, 760], "insets": [0, 0.14, 0.1, bottom]})).unwrap();
    };
    for bottom in [0.18, 0.25] {
        dock(bottom);
        let c = stage.camera();
        for x in [70.0, 110.0] {
            for y in [70.0, 110.0] {
                for z in [0.0, 43.5] {
                    let (sx, sy, _) = c.to_screen(DVec3::new(x, y, z));
                    assert!(sx < 748.0 * 0.901 && sy < 760.0 * (1.001 - bottom), "print under the controls at {sx}, {sy}");
                }
            }
        }
    }
    let saved = view.view_state();
    view.show_layers(&saved, false).unwrap();
    dock(0.18);
    assert_eq!(view.view_state(), saved);
}

/// The bracket's solids read from its file, each ready to measure a point against.
fn solids() -> Vec<(String, Probe)> {
    let scene = bomcad_io::load(&bracket(), &Default::default()).unwrap();
    scene.solids.into_iter().map(|s| (s.name.clone(), Probe::new(Arc::new(s)))).collect()
}

#[test]
fn a_pixel_picks_the_solid_under_it_and_a_point_on_that_solid() {
    let stage = Stagehand::new();
    stage.show(json!({"cam": [1, -1, 0.8]}), false);
    let solids = solids();
    let camera = stage.camera();
    let mut hits = 0;
    for (x, y) in [(200.0, 150.0), (180.0, 140.0), (220.0, 160.0), (190.0, 165.0), (215.0, 135.0)] {
        let Some(found) = stage.view.find(x, y, Mode::Face).unwrap() else { continue };
        hits += 1;
        // The point lies on the solid it names, and on the ray through the pixel.
        let probe = &solids.iter().find(|(n, _)| *n == found.solid).unwrap().1;
        let (_, off) = probe.nearest(found.point).unwrap();
        assert!(off < 0.01, "{} at {} lies {off} mm off its surface", found.solid, found.point);
        let (sx, sy, _) = camera.to_screen(found.point);
        assert!((sx - x).abs() < 0.5 && (sy - y).abs() < 0.5, "{} projects to {sx},{sy}, not {x},{y}", found.point);
        // No other solid's surface is met nearer the eye along that ray.
        let (from, dir) = bomcad_render::pick::pixel_ray(&camera, x, y);
        let along = (found.point - from).dot(dir);
        for (name, other) in &solids {
            if let Some(h) = other.cast(from, dir) {
                assert!(h.distance >= along - 1e-3 || *name == found.solid, "{name} stands in front of {} at {x},{y}", found.solid);
            }
        }
        assert!(found.text.contains(&format!("solid: {}", found.solid)), "{}", found.text);
    }
    assert!(hits >= 4, "the bracket fills the middle of the frame ({hits} hits)");
}

#[test]
fn hiding_a_solid_changes_what_its_pixel_picks() {
    let stage = Stagehand::new();
    stage.show(json!({"cam": [1, -1, 0.8]}), false);
    let first = stage.view.find(200.0, 150.0, Mode::Part).unwrap().expect("the bracket fills the middle");
    let behind = first.point;
    stage.show(json!({"hide": [first.solid.clone()]}), true);
    match stage.view.find(200.0, 150.0, Mode::Part).unwrap() {
        Some(next) => {
            assert_ne!(next.solid, first.solid);
            let camera = stage.camera();
            assert!(next.point.distance(camera.eye) > behind.distance(camera.eye), "what is picked now stood behind it");
        }
        None => {}
    }
}

#[test]
fn a_section_removes_the_side_its_normal_points_to() {
    let stage = Stagehand::new();
    // From the front (-Y), cut at y = 40 with the normal toward the eye: the near half goes.
    stage.show(json!({"view": "front"}), false);
    let ys = |stage: &Stagehand| -> Vec<f64> {
        let mut ys = Vec::new();
        for i in 0..13 {
            for j in 0..10 {
                let (x, y) = (80.0 + i as f64 * 20.0, 60.0 + j as f64 * 20.0);
                if let Some(f) = stage.view.find(x, y, Mode::Part).unwrap() {
                    ys.push(f.point.y);
                }
            }
        }
        ys
    };
    let whole = ys(&stage);
    assert!(whole.iter().any(|&y| y < 39.0), "whole, the front faces stand before y = 40");
    stage.show(json!({"view": "front", "section": "60,40,30:0,-1,0"}), true);
    let cut = ys(&stage);
    assert!(cut.len() > 20, "the cut model still fills the frame ({} hits)", cut.len());
    assert!(cut.iter().all(|&y| y >= 40.0 - 1e-3), "every point picked lies on the kept side: {:?}", cut.iter().filter(|&&y| y < 40.0).collect::<Vec<_>>());
    assert!(cut.iter().any(|&y| (y - 40.0).abs() < 1e-3), "a cut solid is picked on its cap");
}

#[test]
fn zooming_keeps_the_point_under_the_pointer() {
    let stage = Stagehand::new();
    stage.show(json!({}), false);
    let before = stage.camera();
    let (x, y) = (130.0, 90.0);
    let at = before.unproject(x / W as f64 * 2.0 - 1.0, 1.0 - y / H as f64 * 2.0, before.target_depth());
    stage.view.zoom(2.0, x, y);
    let after = stage.camera();
    let (sx, sy, _) = after.to_screen(at);
    assert!((sx - x).abs() < 1e-6 && (sy - y).abs() < 1e-6, "{at} moved to {sx},{sy}");
    let d = |c: &Camera| c.eye.distance(c.target);
    assert!((d(&before) / d(&after) - 2.0).abs() < 1e-9);
    // A turntable orbit keeps the target and +Z up.
    stage.view.orbit(120.0, -40.0);
    let turned = stage.camera();
    assert!(turned.target.distance(after.target) < 1e-9);
    assert_eq!(turned.up, DVec3::Z);
}

#[test]
fn the_stage_draws_what_render_draws_of_the_same_view() {
    let stage = Stagehand::new();
    stage.show(json!({"cam": [1, -1, 0.6], "xray": ["cover"], "select": ["motor"]}), false);
    // The View as a link writes it, its numbers rounded, shown again: both draw from those numbers.
    stage.show(stage.view.view_state(), false);
    let png = stage.view.png(W, H).unwrap();
    let live = Image::decode(&png).unwrap();
    let out = std::env::temp_dir().join(format!("bomcad-stage-{}.png", std::process::id()));
    let mut job: Job = view::job_of(&stage.view.view_state()).unwrap();
    job.stage = true;
    job.size = Some(format!("{W}x{H}"));
    job.out = Some(out.clone());
    let scene = Arc::new(bomcad_io::load(&bracket(), &Default::default()).unwrap());
    Renderer::new().render(&scene, &job).unwrap();
    let still = bomcad_render::image::read_png(&out).unwrap();
    assert_eq!((live.width, live.height), (still.width, still.height));
    let differ = live.rgba.chunks_exact(4).zip(still.rgba.chunks_exact(4)).filter(|(a, b)| (0..3).any(|k| a[k].abs_diff(b[k]) > 2)).count();
    assert!(differ * 1000 < (W * H) as usize, "{differ} of {} pixels differ by more than 2", W * H);
    // The light studio reaches #FCFDFD at the top centre, give or take its dither.
    let top = &live.rgba[((W / 2) * 4) as usize..((W / 2) * 4 + 3) as usize];
    assert!(top.iter().zip([0xfcu8, 0xfd, 0xfd]).all(|(a, b)| a.abs_diff(b) <= 1), "{top:?}");
}

#[test]
fn appearance_changes_the_picture_without_changing_the_link_or_pick() {
    let stage = Stagehand::new();
    stage.show(json!({}), false);
    let link = stage.view.view_state();
    let pick = || stage.view.find(200.0, 150.0, Mode::Part).unwrap().unwrap().solid;
    let before = pick();
    for (dark, rgb) in [(true, [0x33, 0x3a, 0x42]), (false, [0xfc, 0xfd, 0xfd])] {
        stage.view.command(&json!({"do": "backdrop", "frame": [20, 100, 640, 480], "dark": dark})).unwrap();
        let image = Image::decode(&stage.view.png(W, H).unwrap()).unwrap();
        let i = ((W / 2) * 4) as usize;
        let top = &image.rgba[i..i+3];
        assert!(top.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 1), "{top:?}");
        assert_eq!(stage.view.view_state(), link);
        assert_eq!(before, pick());
    }
}

#[test]
fn one_file_read_two_ways_is_two_models() {
    let stage = Stage::new();
    let plain = bomcad_io::LoadOptions::default();
    let inches = bomcad_io::LoadOptions { units: Some(bomcad_scene::Units::Inch), up: None };
    let first = stage.model(&bracket(), plain).unwrap();
    assert!(Arc::ptr_eq(&first, &stage.model(&bracket(), plain).unwrap()));
    let other = stage.model(&bracket(), inches).unwrap();
    assert!(!Arc::ptr_eq(&first, &other));
    assert_eq!(first.digest, other.digest);
    assert_eq!(stage.status()["models"].as_array().unwrap().len(), 2);
}
