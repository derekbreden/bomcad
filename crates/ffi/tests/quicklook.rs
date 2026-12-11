//! The Quick Look calls: a picture of exactly the size asked, clear at the corners with the model
//! in the middle, and facts that match the file.
use bomcad_ffi::{bc_bytes_free, bc_file_facts, bc_file_png, bc_free};
use serde_json::Value;
use std::ffi::{CStr, CString};

fn repo(path: &str) -> String {
    format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"))
}

/// The picture as straight RGBA rows, its width and height.
fn picture(path: &str, width: u32, height: u32) -> Option<(Vec<u8>, u32, u32)> {
    let path = CString::new(path).unwrap();
    let mut length = 0usize;
    let bytes = unsafe { bc_file_png(path.as_ptr(), width, height, &mut length) };
    if bytes.is_null() {
        assert_eq!(length, 0);
        return None;
    }
    let png = unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec();
    unsafe { bc_bytes_free(bytes, length) };
    let image = bomcad_render::image::Image::decode(&png).unwrap();
    Some((image.rgba, image.width, image.height))
}

fn facts(path: &str) -> Value {
    let path = CString::new(path).unwrap();
    let reply = unsafe { bc_file_facts(path.as_ptr()) };
    assert!(!reply.is_null());
    let value = serde_json::from_str(unsafe { CStr::from_ptr(reply) }.to_str().unwrap()).unwrap();
    unsafe { bc_free(reply) };
    value
}

fn alpha(rgba: &[u8], width: u32, x: u32, y: u32) -> u8 {
    rgba[((y * width + x) * 4 + 3) as usize]
}

#[test]
fn a_model_is_drawn_at_exactly_the_size_asked_clear_at_the_corners() {
    for (width, height) in [(256, 256), (300, 200), (40, 40)] {
        let (rgba, w, h) = picture(&repo("examples/bracket/bracket.mesh"), width, height).expect("a picture");
        assert_eq!((w, h), (width, height));
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(alpha(&rgba, w, x, y), 0, "corner {x},{y} of {w}x{h} is not clear");
        }
        assert_eq!(alpha(&rgba, w, w / 2, h / 2), 255, "the middle of {w}x{h} is not the model");
    }
}

#[test]
fn every_model_format_is_drawn() {
    for path in ["examples/bracket/bracket.glb", "examples/bracket/bracket.3mf", "examples/bracket/stl/bracket.stl", "examples/pump-mount/cad/pump-mount.mesh"] {
        let (_, w, h) = picture(&repo(path), 128, 96).unwrap_or_else(|| panic!("no picture of {path}"));
        assert_eq!((w, h), (128, 96));
    }
}

#[test]
fn a_models_facts_count_its_solids_and_measure_it() {
    let found = facts(&repo("examples/bracket/bracket.mesh"));
    assert_eq!(found["ok"], true, "{found}");
    assert_eq!(found["kind"], "model");
    let scene = bomcad_io::load(std::path::Path::new(&repo("examples/bracket/bracket.mesh")), &Default::default()).unwrap();
    assert_eq!(found["solids"].as_u64().unwrap() as usize, scene.solids.len());
    assert_eq!(found["triangles"].as_u64().unwrap() as usize, scene.triangle_count());
    let [lo, hi] = scene.bounds().unwrap();
    let size: Vec<f64> = found["size_mm"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    for k in 0..3 {
        assert!((size[k] - (hi[k] - lo[k])).abs() < 1e-3, "size {size:?} against {lo:?}..{hi:?}");
    }
    assert!(found["line"].as_str().unwrap().starts_with(&format!("{} solids · ", scene.solids.len())), "{found}");
}

#[test]
fn a_sliced_file_shows_the_slicers_picture_and_its_stated_facts() {
    let path = repo("crates/print/tests/data/limit_switch.gcode.3mf");
    let (rgba, w, h) = picture(&path, 200, 150).expect("the plate picture");
    assert_eq!((w, h), (200, 150));
    assert!(rgba.chunks_exact(4).any(|p| p[3] != 0));
    let found = facts(&path);
    assert_eq!(found["kind"], "print", "{found}");
    assert_eq!(found["layers"], 40);
    assert_eq!(found["seconds"].as_f64(), Some(286.0));
    assert_eq!(found["grams"].as_f64(), Some(0.65));
    assert_eq!(found["line"], "40 layers · 4 min 46 s · 0.65 g filament");
}

/// A plain G-code file with no picture: `layers` layers of 0.3 mm, each a 20 mm square's wall.
fn square_gcode(layers: usize) -> String {
    let mut lines = vec![";FLAVOR:Marlin".to_owned(), format!(";LAYER_COUNT:{layers}"), "G28".into(), "G90".into(), "M83".into()];
    for layer in 0..layers {
        lines.push(format!(";LAYER:{layer}"));
        lines.push(format!("G1 Z{:.2} F3000", (layer + 1) as f64 * 0.3));
        lines.push(";TYPE:WALL-OUTER".into());
        lines.push("G0 X100 Y100 F9000".into());
        for (x, y) in [(120, 100), (120, 120), (100, 120), (100, 100)] {
            lines.push(format!("G1 X{x} Y{y} E0.8 F1800"));
        }
    }
    lines.join("\n") + "\n"
}

#[test]
fn a_sliced_file_with_no_picture_is_outlined() {
    let file = std::env::temp_dir().join(format!("bomcad-quicklook-{}.gcode", std::process::id()));
    std::fs::write(&file, square_gcode(30)).unwrap();
    let path = file.to_string_lossy().into_owned();
    let (rgba, w, h) = picture(&path, 128, 128).expect("an outline");
    assert_eq!((w, h), (128, 128));
    assert_eq!(alpha(&rgba, w, 0, 0), 0);
    assert!(rgba.chunks_exact(4).filter(|p| p[3] == 255).count() > 100);
    let found = facts(&path);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(found["layers"], 30, "{found}");
}

#[test]
fn a_file_that_is_not_a_model_is_refused_without_a_crash() {
    assert!(picture(&repo("README.md"), 64, 64).is_none());
    assert!(picture(&repo("examples/bracket/bracket.mesh"), 0, 64).is_none());
    assert_eq!(facts(&repo("README.md"))["ok"], false);
    assert!(unsafe { bc_file_png(std::ptr::null(), 64, 64, std::ptr::null_mut()) }.is_null());
    let reply = unsafe { bc_file_facts(std::ptr::null()) };
    assert!(!reply.is_null());
    unsafe { bc_free(reply) };
}
