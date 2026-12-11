//! Pictures of scenes built in code, drawn on this machine's GPU and read back.

use bomcad_render::cli::{self, RenderArgs};
use bomcad_render::image::read_png;
use bomcad_render::job::{Job, Pair, Pixel, Section};
use bomcad_render::{Renderer, twin};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;

/// An axis-aligned box as a B-rep would export it: six faces of two triangles, each face its own
/// four corners and normal.
fn cuboid(name: &str, lo: [f32; 3], hi: [f32; 3], color: Option<[f64; 3]>) -> Solid {
    let mut s = Solid { name: name.into(), color, ..Solid::default() };
    for axis in 0..3 {
        for side in [0, 1] {
            let base = s.positions.len() as u32;
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let w = if side == 0 { lo[axis] } else { hi[axis] };
            let mut n = [0.0f32; 3];
            n[axis] = if side == 0 { -1.0 } else { 1.0 };
            for (a, b) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
                let mut p = [0.0f32; 3];
                p[axis] = w;
                p[u] = if a == 0 { lo[u] } else { hi[u] };
                p[v] = if b == 0 { lo[v] } else { hi[v] };
                s.positions.push(p);
                s.normals.push(n);
            }
            let t = (s.indices.len() / 3) as u32;
            // Counter-clockwise seen from outside.
            if side == 1 {
                s.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
            } else {
                s.indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
            }
            s.faces.push([t, t + 1]);
        }
    }
    s
}

fn scene(digest: &str) -> Arc<Scene> {
    Arc::new(Scene {
        digest: digest.into(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids: vec![
            cuboid("block", [-20.0, -20.0, 0.0], [20.0, 20.0, 30.0], Some([0.6, 0.1, 0.05])),
            cuboid("pin/1", [30.0, -5.0, 0.0], [40.0, 5.0, 50.0], None),
            cuboid("pin/2", [45.0, -5.0, 0.0], [55.0, 5.0, 50.0], None),
            cuboid("far", [300.0, 300.0, 0.0], [310.0, 310.0, 10.0], None),
        ],
        meta: serde_json::json!({"src": "built in code"}),
    })
}

fn out(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bomcad-render-tests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn pixel(path: &std::path::Path, x: u32, y: u32) -> [u8; 4] {
    let img = read_png(path).unwrap();
    let at = ((y * img.width + x) * 4) as usize;
    [img.rgba[at], img.rgba[at + 1], img.rgba[at + 2], img.rgba[at + 3]]
}

#[test]
fn a_plain_picture_is_written_at_its_size_with_the_model_in_it() {
    let s = scene("plain");
    let path = out("plain.png");
    let job = Job { out: Some(path.clone()), size: Some("320x240".into()), ..Job::default() };
    let report = Renderer::new().render(&s, &job).unwrap();
    assert_eq!((report["width"].as_u64(), report["height"].as_u64()), (Some(320), Some(240)));
    assert_eq!(report["digest"], "plain");
    assert_eq!(report["scene"]["bodies"], 3, "pin/1 and pin/2 are one body");
    assert_eq!(report["bodies"]["solid"].as_array().unwrap().len(), 3);
    assert_eq!(report["camera"]["view_proj"].as_array().unwrap().len(), 16);
    let img = read_png(&path).unwrap();
    let bg = [0x1a, 0x1a, 0x2e];
    let drawn = img.rgba.chunks_exact(4).filter(|p| p[..3] != bg).count();
    assert!(drawn > 320 * 240 / 50, "the model covers some of the frame ({drawn} px)");
}

#[test]
fn a_name_that_matches_nothing_is_an_error_not_an_empty_picture() {
    let s = scene("unmatched");
    let path = out("unmatched.png");
    let _ = std::fs::remove_file(&path);
    for job in [
        Job { out: Some(path.clone()), highlight: vec!["blok".into()], ..Job::default() },
        Job { out: Some(path.clone()), only: vec!["nothing-*".into()], ..Job::default() },
        Job { out: Some(path.clone()), xray: vec!["*".into()], select: vec!["pins".into()], ..Job::default() },
        Job { out: Some(path.clone()), gap: vec![Pair(["block".into(), "nope".into()])], ..Job::default() },
        Job { out: Some(path.clone()), near: Some("nope".into()), ..Job::default() },
    ] {
        let e = Renderer::new().render(&s, &job).unwrap_err().to_string();
        assert!(e.contains("matched no body"), "{e}");
        assert!(!path.exists(), "no picture is written");
    }
    let e = Renderer::new()
        .render(&s, &Job { out: Some(path.clone()), highlight: vec!["blok".into()], ..Job::default() })
        .unwrap_err()
        .to_string();
    assert!(e.contains("block"), "the error names the nearest body: {e}");
}

#[test]
fn a_second_picture_reuses_the_device_and_the_scene() {
    let s = scene("warm");
    let mut r = Renderer::new();
    let job = |n: &str| Job { out: Some(out(n)), size: Some("200x150".into()), ..Job::default() };
    let first = r.render(&s, &job("warm1.png")).unwrap();
    let second = r.render(&s, &job("warm2.png")).unwrap();
    assert!(first["ms"]["gpu_init"].is_number() && first["ms"]["build"].is_number());
    assert!(second["ms"]["gpu_init"].is_null() && second["ms"]["build"].is_null() && second["ms"]["upload"].is_null());
    assert_eq!(r.status()["scenes"][0]["digest"], "warm");
    assert_eq!(std::fs::read(out("warm1.png")).unwrap(), std::fs::read(out("warm2.png")).unwrap());
}

#[test]
fn a_pick_names_the_body_under_the_pixel() {
    let s = scene("pick");
    let job = Job {
        out: Some(out("pick.png")),
        size: Some("400x300".into()),
        view: Some("front".into()),
        only: vec!["block".into()],
        context: Some("drop".into()),
        pick: vec![Pixel([200.0, 150.0]), Pixel([2.0, 2.0])],
        ..Job::default()
    };
    let report = Renderer::new().render(&s, &job).unwrap();
    assert_eq!(report["picks"][0]["name"], "block");
    assert!((report["picks"][0]["at"][1].as_f64().unwrap() + 20.0).abs() < 1e-6, "front face at y = -20");
    assert_eq!(report["picks"][0]["face"], 2, "the -Y face is the block's third face");
    assert!(report["picks"][1]["name"].is_null());
}

#[test]
fn a_section_fills_the_cut_flat() {
    let s = scene("section");
    let base = Job {
        size: Some("300x300".into()),
        view: Some("front".into()),
        ortho: true,
        only: vec!["block".into()],
        context: Some("drop".into()),
        no_fog: true,
        no_ground: true,
        ..Job::default()
    };
    let cut = Job { out: Some(out("cut.png")), section: Some(Section { at: [0.0, 0.0, 0.0], normal: [0.0, -1.0, 0.0] }), ..base.clone() };
    let whole = Job { out: Some(out("whole.png")), ..base };
    let mut r = Renderer::new();
    r.render(&s, &whole).unwrap();
    r.render(&s, &cut).unwrap();
    // The centre pixel looks at the -Y face whole, and at the flat cap where the front half is cut away.
    let (a, b) = (pixel(&out("whole.png"), 150, 150), pixel(&out("cut.png"), 150, 150));
    assert_ne!(a, b);
    // The cap is the block's red mixed most of the way to a steel blue-grey: far greener than
    // the red face it replaces.
    assert!(b[1] as i32 > a[1] as i32 + 20, "{a:?} {b:?}");
    // Unlit and flat: the same colour across the cut.
    assert_eq!(pixel(&out("cut.png"), 120, 170)[..3], b[..3]);
}

#[test]
fn views_write_a_frame_each_and_twin_joins_two_at_one_scale() {
    let s = scene("views");
    let base = out("v.png");
    let job = Job { out: Some(base.clone()), size: Some("160x120".into()), views: vec!["top".into(), "front".into()], ..Job::default() };
    let report = Renderer::new().render(&s, &job).unwrap();
    assert_eq!(report["shots"].as_array().unwrap().len(), 2);
    let (top, front) = (out("v.top.png"), out("v.front.png"));
    assert!(top.exists() && front.exists());
    let joined = twin(&out("v.twin.png"), &top, &front).unwrap();
    assert_eq!(joined["width"], 160 * 2 + 3);
}

#[test]
fn vs_draws_two_bodies_at_one_span() {
    let s = scene("vs");
    let job = Job { out: Some(out("vs.png")), size: Some("200x160".into()), vs: Some(Pair(["block".into(), "pin".into()])), ..Job::default() };
    let report = Renderer::new().render(&s, &job).unwrap();
    assert_eq!(report["width"], 403);
    let halves = report["halves"].as_array().unwrap();
    assert_eq!(halves[0]["camera"]["half"], halves[1]["camera"]["half"], "one span for both halves");
    // block is 40 mm across and pin's box 50 mm tall: the larger sets the span.
    assert!((report["span"].as_f64().unwrap() - 50.0 / 2.0 * 1.15).abs() < 1e-9);
}

#[test]
fn near_ranks_the_neighbourhood_by_box_distance() {
    let s = scene("near");
    let job = Job { out: Some(out("near.png")), size: Some("400x300".into()), near: Some("block".into()), within: Some(15.0), ..Job::default() };
    let report = Renderer::new().render(&s, &job).unwrap();
    let near = report["near"].as_array().unwrap();
    assert_eq!(near.len(), 1, "pin is 10 mm away, far is out of reach: {near:?}");
    assert_eq!(near[0]["name"], "pin");
    assert_eq!(near[0]["box_mm"], 10.0);
    assert_eq!(report["selected"][0], "block");
}

#[test]
fn a_look_burns_in_its_legend_and_grid() {
    let s = scene("look");
    let job = Job { out: Some(out("look.png")), look: true, ortho: true, view: Some("top".into()), only: vec!["block".into(), "pin".into()], ..Job::default() };
    let report = Renderer::new().render(&s, &job).unwrap();
    assert_eq!(report["width"], 1400);
    let legend: Vec<&str> = report["legend"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
    assert_eq!(legend[0], "built in code");
    assert!(legend.iter().any(|l| l.starts_with("grid ")), "{legend:?}");
    let text = report["text"].as_array().unwrap();
    // Seen from above with the front (-Y) at the top, +X runs to the left.
    assert!(text.iter().any(|t| t.as_str().unwrap().contains("labelled  pin block")), "{text:?}");
}

#[test]
fn the_command_line_reads_flags_and_jobs() {
    #[derive(Parser)]
    struct Cmd {
        #[command(flatten)]
        render: RenderArgs,
    }
    let a = Cmd::try_parse_from(["render", "x.png", "--highlight", "block,pin", "--xray", "*", "--section=-1,0,2:0,-1,0", "--cam", "-1,-1,1", "--no-ground"]).unwrap().render;
    let jobs = a.jobs().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].highlight, ["block", "pin"]);
    assert!(!jobs[0].ground());
    assert_eq!(jobs[0].section.as_ref().unwrap().at, [-1.0, 0.0, 2.0]);

    let file = out("jobs.json");
    std::fs::write(&file, r#"[{"out": "a.png", "only": "block"}, {"out": "b.png", "views": "top,front", "size": "64x64"}]"#).unwrap();
    let a = Cmd::try_parse_from(["render", "--jobs", file.to_str().unwrap(), "--size", "100x80", "--no-fog"]).unwrap().render;
    let jobs = a.jobs().unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0].size(), "100x80", "a key left out takes the flag");
    assert!(!jobs[0].fog());
    assert_eq!(jobs[2].out.as_ref().unwrap().to_str(), Some("b.front.png"));
    assert_eq!(jobs[2].size(), "64x64");

    let bad = Cmd::try_parse_from(["render", "x.png", "--clip", "w:0,1"]).unwrap().render;
    assert!(bad.jobs().is_err());

    let s = scene("cli");
    let p = out("cli.png");
    let a = Cmd::try_parse_from(["render", p.to_str().unwrap(), "--size", "120x90", "--gap", "block,pin"]).unwrap().render;
    let report = cli::run(&s, &a).unwrap();
    assert_eq!(report["reports"][0]["gaps"][0]["mm"], 10.0);
    assert!(report["text"][0].as_str().unwrap().starts_with("wrote "));
    let a = Cmd::try_parse_from(["render", "--list"]).unwrap().render;
    let list = cli::run(&s, &a).unwrap();
    assert_eq!(list["bodies"].as_array().unwrap().len(), 3);
    assert_eq!(list["bodies"][2]["solids"], 2);
}

#[test]
fn a_solid_without_faces_draws_its_creases() {
    let mut s = (*scene("creases")).clone();
    for solid in &mut s.solids {
        solid.faces.clear();
    }
    s.digest = "creases".into();
    let report = Renderer::new()
        .render(&Arc::new(s), &Job { out: Some(out("creases.png")), size: Some("100x100".into()), edges: true, ..Job::default() })
        .unwrap();
    // Four boxes of twelve edges each.
    assert_eq!(report["scene"]["segments"], 48);
}

#[test]
fn a_scene_with_a_bad_index_is_refused() {
    let mut s = (*scene("bad")).clone();
    s.solids[0].indices[0] = 999;
    s.digest = "bad".into();
    let e = Renderer::new().render(&Arc::new(s), &Job { out: Some(out("bad.png")), ..Job::default() }).unwrap_err();
    assert!(e.to_string().contains("block"), "{e}");
}
