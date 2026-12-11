//! The colours a model file states, in every format bomcad reads, reach the picture: each case is
//! a small file written here, read as the app reads it, drawn in the stage's look from the front,
//! and a pixel on each solid's front face must have the solid's hue. A scene file converted from
//! each keeps the same colours.

use bomcad_render::Renderer;
use bomcad_render::image::read_png;
use bomcad_render::job::Job;
use bomcad_render::model::Stage;
use bomcad_render::viewport::{Emit, Show, Viewport};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use glam::DVec3;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const W: u32 = 480;
const H: u32 = 240;

/// A colour a solid is expected to show, as sRGB.
#[derive(Clone, Copy, Debug)]
enum Shows {
    Hue([f64; 3]),
    /// The stage uses neutral metal when the file supplies no colour.
    Neutral,
}

fn dir(case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bomcad-colours-{}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Box `i` of a row along X: 20 mm cubes 30 mm apart, their front faces at y = 0.
fn corners(i: usize) -> Vec<[f32; 3]> {
    let x0 = i as f32 * 30.0;
    let mut v = Vec::new();
    for z in [0.0, 20.0] {
        for y in [0.0, 20.0] {
            for x in [x0, x0 + 20.0] {
                v.push([x, y, z]);
            }
        }
    }
    v
}

/// The cube's twelve triangles, counter-clockwise seen from outside; the first two are its front.
const TRIANGLES: [[u32; 3]; 12] =
    [[0, 1, 5], [0, 5, 4], [0, 2, 3], [0, 3, 1], [4, 5, 7], [4, 7, 6], [2, 6, 7], [2, 7, 3], [0, 4, 6], [0, 6, 2], [1, 3, 7], [1, 7, 5]];

fn linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn hue([r, g, b]: [f64; 3]) -> (f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let chroma = max - min;
    let saturation = if max > 0.0 { chroma / max } else { 0.0 };
    if chroma == 0.0 {
        return (0.0, saturation);
    }
    let h = if max == r {
        ((g - b) / chroma).rem_euclid(6.0)
    } else if max == g {
        (b - r) / chroma + 2.0
    } else {
        (r - g) / chroma + 4.0
    };
    (h * 60.0, saturation)
}

/// Whether a drawn pixel shows `expected`.
fn shows(pixel: [u8; 3], expected: Shows) -> bool {
    let (h, s) = hue(pixel.map(|c| c as f64 / 255.0));
    match expected {
        Shows::Neutral => s < 0.2,
        Shows::Hue(rgb) => {
            let (want, _) = hue(rgb);
            let off = (h - want).abs();
            s > 0.25 && off.min(360.0 - off) < 25.0
        }
    }
}

/// The pixel `to_screen` puts the middle of box `i`'s front face at.
fn sample(png: &bomcad_render::image::Image, at: (f64, f64, f64)) -> [u8; 3] {
    let (x, y) = (at.0.round() as u32, at.1.round() as u32);
    let i = ((y * png.width + x) * 4) as usize;
    [png.rgba[i], png.rgba[i + 1], png.rgba[i + 2]]
}

fn front(i: usize) -> DVec3 {
    DVec3::new(i as f64 * 30.0 + 10.0, 0.0, 10.0)
}

/// Reads `path` as the app does and checks its colours in a picture, in the stage's live view,
/// and in the scene file `convert` writes of it.
fn check(path: &Path, expected: &[Shows]) {
    let scene = bomcad_io::load(path, &Default::default()).unwrap();
    assert_eq!(scene.solids.len(), expected.len(), "{}", path.display());

    // A picture, as `bomcad render --stage` and thumbnails draw it.
    let out = path.with_extension("png");
    let job = Job { out: Some(out.clone()), size: Some(format!("{W}x{H}")), view: Some("front".into()), stage: true, ..Job::default() };
    let report = Renderer::new().render(&Arc::new(scene.clone()), &job).unwrap();
    let m: Vec<f64> = report["camera"]["view_proj"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    let view_proj = glam::DMat4::from_cols_slice(&m);
    let picture = read_png(&out).unwrap();
    for (i, want) in expected.iter().enumerate() {
        let clip = view_proj * front(i).extend(1.0);
        let at = ((clip.x / clip.w + 1.0) / 2.0 * W as f64, (1.0 - clip.y / clip.w) / 2.0 * H as f64, 0.0);
        let got = sample(&picture, at);
        assert!(shows(got, *want), "{} solid {i}: the picture shows {got:?}, not {want:?}", path.display());
    }

    // The live stage, which reads the file a solid at a time.
    let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
    let into = heard.clone();
    let emit: Emit = Arc::new(move |e| into.lock().unwrap().push(e));
    let view = Viewport::new(Stage::new(), None, emit);
    view.resize(W, H, 1.0);
    view.show(Show { path: path.to_owned(), options: Default::default(), view: json!({"view": "front"}), solids: Vec::new(), keep_camera: false, label: String::new() });
    let start = Instant::now();
    while !heard.lock().unwrap().iter().any(|e| e["event"] == "view.loaded") {
        assert!(heard.lock().unwrap().iter().all(|e| e["event"] != "view.failed"), "{:?}", heard.lock().unwrap());
        assert!(start.elapsed() < Duration::from_secs(60), "{} did not load", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
    let live = bomcad_render::image::Image::decode(&view.png(W, H).unwrap()).unwrap();
    let camera = view.camera().unwrap();
    for (i, want) in expected.iter().enumerate() {
        let got = sample(&live, camera.to_screen(front(i)));
        assert!(shows(got, *want), "{} solid {i}: the stage shows {got:?}, not {want:?}", path.display());
    }

    // `convert` to a scene file keeps every colour.
    let again = bomcad_io::decode(&bomcad_io::write_payload(&scene).unwrap(), Format::Payload, &Default::default(), None).unwrap();
    for (a, b) in scene.solids.iter().zip(&again.solids) {
        assert_eq!((a.color, &a.colors), (b.color, &b.colors), "{}: {} after convert", path.display(), a.name);
    }
}

fn obj_faces(base: usize) -> String {
    TRIANGLES.iter().map(|t| format!("f {} {} {}\n", t[0] as usize + base + 1, t[1] as usize + base + 1, t[2] as usize + base + 1)).collect()
}

const RED: [f64; 3] = [0.8, 0.15, 0.1];
const BLUE: [f64; 3] = [0.1, 0.3, 0.75];
const GREEN: [f64; 3] = [0.15, 0.65, 0.2];

#[test]
fn obj_vertex_colours_reach_the_picture() {
    let path = dir("obj-vertex").join("parts.obj");
    let mut text = String::new();
    for (i, c) in [RED, BLUE].iter().enumerate() {
        text += &format!("o part-{i}\n");
        for p in corners(i) {
            text += &format!("v {} {} {} {} {} {}\n", p[0], p[1], p[2], c[0], c[1], c[2]);
        }
        text += &obj_faces(i * 8);
    }
    std::fs::write(&path, text).unwrap();
    check(&path, &[Shows::Hue(RED), Shows::Hue(BLUE)]);
}

#[test]
fn obj_materials_reach_the_picture() {
    let dir = dir("obj-mtl");
    std::fs::write(dir.join("parts.mtl"), format!("newmtl paint\nKd {} {} {}\nnewmtl leaf\nKd {} {} {}\n", RED[0], RED[1], RED[2], GREEN[0], GREEN[1], GREEN[2])).unwrap();
    let mut text = String::from("mtllib parts.mtl\n");
    for i in 0..3 {
        for p in corners(i) {
            text += &format!("v {} {} {}\n", p[0], p[1], p[2]);
        }
    }
    text += "o painted\nusemtl paint\n";
    text += &obj_faces(0);
    text += "o leafy\nusemtl leaf\n";
    text += &obj_faces(8);
    text += "o bare\nusemtl unknown\n";
    text += &obj_faces(16);
    let path = dir.join("parts.obj");
    std::fs::write(&path, text).unwrap();
    check(&path, &[Shows::Hue(RED), Shows::Hue(GREEN), Shows::Neutral]);
}

fn solid(i: usize, name: &str) -> Solid {
    let positions = corners(i);
    let indices: Vec<u32> = TRIANGLES.iter().flatten().copied().collect();
    let normals = vec![[0.0, -1.0, 0.0]; positions.len()];
    Solid { name: name.into(), positions, normals, indices, ..Solid::default() }
}

fn scene(solids: Vec<Solid>) -> Scene {
    Scene { digest: String::new(), format: Format::Payload, units: Units::Millimetre, up: Up::Z, solids, meta: json!({}) }
}

#[test]
fn gltf_materials_and_vertex_colours_reach_the_picture() {
    let mut painted = solid(0, "painted");
    painted.color = Some(RED.map(linear));
    let mut shaded = solid(1, "shaded");
    // Colours that vary over the solid: its front corners one green, its back corners another.
    shaded.colors = Some(corners(1).iter().map(|p| if p[1] == 0.0 { GREEN.map(|c| linear(c) as f32) } else { [0.05, 0.3, 0.05] }).collect());
    let bare = solid(2, "bare");
    let path = dir("glb").join("parts.glb");
    std::fs::write(&path, bomcad_io::write_glb(&scene(vec![painted, shaded, bare])).unwrap()).unwrap();
    check(&path, &[Shows::Hue(RED), Shows::Hue(GREEN), Shows::Neutral]);
}

/// A zip with each file stored uncompressed: what a 3MF is.
fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let crc = |bytes: &[u8]| {
        let mut c = !0u32;
        for &b in bytes {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
        }
        !c
    };
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, text) in files {
        let (at, sum, size) = (out.len() as u32, crc(text.as_bytes()), text.len() as u32);
        let common = |v: &mut Vec<u8>| {
            v.extend(20u16.to_le_bytes());
            // Flags, method (stored), time and date.
            v.extend([0u8; 8]);
            v.extend(sum.to_le_bytes());
            v.extend(size.to_le_bytes());
            v.extend(size.to_le_bytes());
            v.extend((name.len() as u16).to_le_bytes());
            v.extend(0u16.to_le_bytes());
        };
        out.extend(0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend(name.as_bytes());
        out.extend(text.as_bytes());
        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend(20u16.to_le_bytes());
        common(&mut central);
        // Comment length, disk, internal and external attributes.
        central.extend([0u8; 10]);
        central.extend(at.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend(&central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn hex(c: [f64; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", (c[0] * 255.0).round() as u8, (c[1] * 255.0).round() as u8, (c[2] * 255.0).round() as u8)
}

/// A 3MF object: a cube with these attributes, and these attributes on each triangle.
fn object_3mf(id: usize, i: usize, attributes: &str, triangle: impl Fn(usize) -> String) -> String {
    let vertices: String = corners(i).iter().map(|p| format!("<vertex x=\"{}\" y=\"{}\" z=\"{}\"/>", p[0], p[1], p[2])).collect();
    let triangles: String =
        TRIANGLES.iter().enumerate().map(|(t, v)| format!("<triangle v1=\"{}\" v2=\"{}\" v3=\"{}\" {}/>", v[0], v[1], v[2], triangle(t))).collect();
    format!("<object id=\"{id}\" type=\"model\" name=\"part-{i}\" {attributes}><mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh></object>")
}

#[test]
fn three_mf_materials_and_colour_groups_reach_the_picture() {
    let objects = [
        object_3mf(10, 0, "pid=\"1\" pindex=\"1\"", |_| String::new()),
        // A multi-colour print: its front in the group's second colour, the rest in its first.
        object_3mf(11, 1, "pid=\"2\" pindex=\"0\"", |t| if t < 2 { "p1=\"1\"".into() } else { String::new() }),
        // Per-triangle base materials over an object that states none.
        object_3mf(12, 2, "", |_| "pid=\"1\" p1=\"0\"".into()),
        object_3mf(13, 3, "", |_| String::new()),
    ];
    let model = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\" \
         xmlns:m=\"http://schemas.microsoft.com/3dmanufacturing/material/2015/02\"><resources>\
         <basematerials id=\"1\"><base name=\"red\" displaycolor=\"{}\"/><base name=\"blue\" displaycolor=\"{}\"/></basematerials>\
         <m:colorgroup id=\"2\"><m:color color=\"{}\"/><m:color color=\"{}\"/></m:colorgroup>{}</resources>\
         <build><item objectid=\"10\"/><item objectid=\"11\"/><item objectid=\"12\"/><item objectid=\"13\"/></build></model>",
        hex(RED),
        hex(BLUE),
        hex(RED),
        hex(GREEN),
        objects.concat()
    );
    let path = dir("3mf").join("parts.3mf");
    std::fs::write(&path, zip(&[("3D/3dmodel.model", &model)])).unwrap();
    check(&path, &[Shows::Hue(BLUE), Shows::Hue(GREEN), Shows::Hue(RED), Shows::Neutral]);
}

#[test]
fn an_stl_states_no_colour_and_uses_the_stages_neutral_stock() {
    let mut bytes = vec![b' '; 80];
    bytes.extend((TRIANGLES.len() as u32).to_le_bytes());
    let v = corners(0);
    for t in TRIANGLES {
        bytes.extend([0u8; 12]);
        for k in t {
            for c in v[k as usize] {
                bytes.extend(c.to_le_bytes());
            }
        }
        bytes.extend([0u8; 2]);
    }
    let path = dir("stl").join("part.stl");
    std::fs::write(&path, bytes).unwrap();
    check(&path, &[Shows::Neutral]);
}
