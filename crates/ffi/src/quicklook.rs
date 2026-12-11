//! Finder's view of one file: a picture at an exact size and a line of facts, with no engine and
//! no window, for the Quick Look extensions. A model is drawn from the parts list's camera
//! direction, orthographic and framed so every vertex fits, in the stage's colours on a clear
//! background with its contact shadow. A sliced file shows the slicer's own plate picture, read without its G-code, or for a
//! small file with no picture, the toolpath's outline.
//!
//! Each call reads only the file it is given, so it works from inside a sandboxed extension. A
//! file past the size the extensions can draw within their memory and time is refused before it
//! is read.

use anyhow::{Context, Result, bail};
use bomcad_print::{PrintFile, Toolpath};
use bomcad_render::image::Image;
use serde_json::{Value, json};
use std::{
    ffi::c_char,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{Arc, Mutex},
};

/// The camera direction of every parts-list thumbnail (`bomcad-service`'s `thumbs::CAMERA`).
const CAMERA: [f64; 3] = [1.0, -1.25, 0.8];
/// The parts list's orthographic margin, here over the model's own extent in the frame.
const MARGIN: f64 = 1.04;
/// The most a drawing may take, in megabytes: about half the 1,324 MB macOS 26 lets a Quick Look
/// extension use on an 8 GB Mac.
const BUDGET_MB: f64 = 700.0;
/// What the GPU device, its pipelines and a preview-sized frame take before any model, in
/// megabytes (a thumbnail's frame takes less).
const BASE_MB: f64 = 200.0;
/// The largest plate of G-code whose toolpath is read to draw an outline when the file carries
/// no picture: about 140 MB, and under a second for a thumbnail, two for a preview.
const MAX_OUTLINE_GCODE_BYTES: u64 = 64 << 20;
/// How much of a plain G-code file's head and tail is read for its stated facts.
const SCAN_BYTES: u64 = 1 << 20;
/// The width of the clear band at the frame's edge the contact shadow fades out over, as a
/// fraction of the shorter side.
const SHADOW_FADE: f64 = 0.12;

/// One picture at a time: a draw's peak memory is the most an extension holds.
static DRAWING: Mutex<()> = Mutex::new(());

/// What a file is, by its name and, for a `.3mf`, by what is inside it.
enum Kind {
    Model,
    Sliced(PrintFile),
}

fn kind(path: &Path) -> Result<Kind> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
    if name.ends_with(".gcode") || name.ends_with(".gco") {
        return Ok(Kind::Sliced(PrintFile::open(path)?));
    }
    if name.ends_with(".3mf") && sliced_container(path)? {
        return Ok(Kind::Sliced(PrintFile::open(path)?));
    }
    match bomcad_io::format_of(path) {
        Some(bomcad_scene::Format::Step) => bail!("{}: a STEP file is drawn once it is converted to a scene file", path.display()),
        Some(_) => Ok(Kind::Model),
        None => bail!("{}: bomcad draws .mesh, .glb, .gltf, .stl, .3mf, .obj, .gcode and .gcode.3mf files", path.display()),
    }
}

/// Whether a 3MF holds sliced plates (`Metadata/plate_N.gcode`), read from its zip directory.
fn sliced_container(path: &Path) -> Result<bool> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let Ok(archive) = zip::ZipArchive::new(file) else { return Ok(false) };
    Ok(archive.file_names().flatten().any(|n| n.starts_with("Metadata/plate_") && n.ends_with(".gcode")))
}

/// What reading and drawing one triangle costs in each format, in kilobytes, and how many bytes of
/// file a triangle takes where the file does not state its count. Measured peaks drawing
/// 1600 × 1200: a scene file of 848,000 triangles 346 MB and of 1.3 million 401 MB; 633,000
/// triangles as STL 389 MB, OBJ 323 MB, GLB 318 MB, and as 3MF (43 MB of model XML) 647 MB.
fn cost(format: bomcad_scene::Format) -> (f64, u64) {
    use bomcad_scene::Format::*;
    match format {
        Payload => (0.18, 27),
        Stl => (0.31, 50),
        Obj => (0.2, 34),
        Glb => (0.2, 24),
        Gltf => (0.2, 32),
        ThreeMf => (0.72, 68),
        Step => (0.3, 30),
    }
}

/// How many triangles a model holds, read cheaply: from a scene file's header, a binary STL's
/// count or a 3MF's directory, else estimated from the file's size.
fn triangles_estimated(path: &Path, format: bomcad_scene::Format) -> Result<u64> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let bytes = file.metadata()?.len();
    let per_triangle = cost(format).1;
    Ok(match format {
        bomcad_scene::Format::Payload => {
            let mut length = [0u8; 4];
            file.read_exact(&mut length).with_context(|| format!("{}: no scene header", path.display()))?;
            let length = u32::from_le_bytes(length) as u64;
            if length > bytes.min(64 << 20) {
                bail!("{}: a scene header of {length} bytes is past the file's end", path.display());
            }
            let mut head = vec![0; length as usize];
            file.read_exact(&mut head)?;
            let head: Value = serde_json::from_slice(&head).with_context(|| format!("{}: the scene header is not JSON", path.display()))?;
            if head["v"].as_u64() == Some(4) {
                bail!("{}: a shared scene's solids live in other files, which Quick Look may not open", path.display());
            }
            head["meshes"].as_array().into_iter().flatten().filter_map(|m| m["idx"][1].as_u64()).sum::<u64>() / 3
        }
        bomcad_scene::Format::Stl => {
            let mut head = [0u8; 84];
            match file.read_exact(&mut head) {
                Ok(()) if !head.starts_with(b"solid") || binary_stl(bytes, &head) => u32::from_le_bytes([head[80], head[81], head[82], head[83]]) as u64,
                _ => bytes / 250,
            }
        }
        bomcad_scene::Format::ThreeMf => {
            let mut archive = zip::ZipArchive::new(file).with_context(|| format!("{} is not a readable zip container", path.display()))?;
            let mut model = 0;
            for index in 0..archive.len() {
                let entry = archive.by_index_raw(index)?;
                if entry.name().is_ok_and(|n| n.starts_with("3D/") && n.ends_with(".model")) {
                    model += entry.size();
                }
            }
            model / per_triangle
        }
        _ => bytes / per_triangle,
    })
}

/// An STL whose header begins `solid` is still binary when its count fits its length exactly.
fn binary_stl(bytes: u64, head: &[u8; 84]) -> bool {
    84 + 50 * u32::from_le_bytes([head[80], head[81], head[82], head[83]]) as u64 == bytes
}

/// Refuses `triangles` of a format past the budget.
fn within_budget(path: &Path, format: bomcad_scene::Format, triangles: u64) -> Result<()> {
    let megabytes = BASE_MB + triangles as f64 * cost(format).0 / 1024.0;
    if megabytes > BUDGET_MB {
        bail!(
            "{}: {triangles} triangles would take about {megabytes:.0} MB to draw, past the {BUDGET_MB:.0} MB a Quick Look extension may use",
            path.display()
        );
    }
    Ok(())
}

fn format(path: &Path) -> Result<bomcad_scene::Format> {
    bomcad_io::format_of(path).with_context(|| format!("{}: not a model bomcad reads", path.display()))
}

/// Reads a model the extensions can draw within their memory, refusing a larger one before it
/// is read.
fn load(path: &Path) -> Result<bomcad_scene::Scene> {
    let format = format(path)?;
    within_budget(path, format, triangles_estimated(path, format)?)?;
    let scene = bomcad_io::load(path, &bomcad_io::LoadOptions::default())?;
    within_budget(path, format, scene.triangle_count() as u64)?;
    Ok(scene)
}

/// The picture of a file, exactly `width` × `height` pixels, as PNG bytes; `None` for a sliced
/// file with neither a picture nor a toolpath small enough to outline.
pub fn picture(path: &Path, width: u32, height: u32) -> Result<Option<Vec<u8>>> {
    if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        bail!("a picture is 1 to 4096 pixels a side, not {width}x{height}");
    }
    let _one = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
    let image = match kind(path)? {
        Kind::Model => model_picture(path, width, height)?,
        Kind::Sliced(file) => match file.thumbnail(1)? {
            Some(png) => Some(fit(&Image::decode(&png).context("the slicer's plate picture")?, width, height)),
            None if file.plate(1)?.bytes <= MAX_OUTLINE_GCODE_BYTES => Some(outline(&file.read(1)?, width, height)),
            None => None,
        },
    };
    image.map(|i| i.png()).transpose()
}

fn model_picture(path: &Path, width: u32, height: u32) -> Result<Option<Image>> {
    let scene = Arc::new(load(path)?);
    // The renderer draws 16 pixels a side and up; a smaller picture is drawn larger and reduced.
    let up = (64.0 / width.min(height) as f64).max(1.0);
    let (w, h) = ((width as f64 * up).round() as u32, (height as f64 * up).round() as u32);
    let out = std::env::temp_dir().join(format!("bomcad-quicklook-{}-{:?}.png", std::process::id(), std::thread::current().id()));
    let (target, span) = framing(&scene, w, h);
    let job: bomcad_render::job::Job = serde_json::from_value(json!({
        "size": format!("{w}x{h}"),
        "stage": true,
        "transparent": true,
        "no-fog": true,
        "cam": CAMERA,
        "frame": "look",
        "target": target,
        "span": span,
        "out": out,
    }))
    .context("the thumbnail job")?;
    let drawn = bomcad_render::Renderer::new().render(&scene, &job);
    let png = std::fs::read(&out);
    let _ = std::fs::remove_file(&out);
    drawn?;
    let mut image = Image::decode(&png.context("reading the drawn picture back")?)?;
    fade_shadow_at_edges(&mut image);
    Ok(Some(if up > 1.0 { fit(&image, width, height) } else { image }))
}

/// The camera's forward, right and up, as the renderer's camera from `CAMERA` with +Z up has them.
fn basis() -> ([f64; 3], [f64; 3], [f64; 3]) {
    let forward = normalise([-CAMERA[0], -CAMERA[1], -CAMERA[2]]);
    let right = normalise(cross(forward, [0.0, 0.0, 1.0]));
    (forward, right, cross(right, forward))
}

/// The point looked at and the orthographic half-height that fit every vertex of the scene
/// inside a `width` × `height` frame with the parts list's margin, whatever the frame's shape.
fn framing(scene: &bomcad_scene::Scene, width: u32, height: u32) -> ([f64; 3], f64) {
    let (forward, right, up) = basis();
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for p in scene.solids.iter().flat_map(|s| &s.positions) {
        let p = p.map(f64::from);
        for (k, v) in [dot(p, right), dot(p, up), dot(p, forward)].into_iter().enumerate() {
            lo[k] = lo[k].min(v);
            hi[k] = hi[k].max(v);
        }
    }
    if lo[0] > hi[0] {
        return ([0.0; 3], 1.0);
    }
    let centre: [f64; 3] = std::array::from_fn(|k| (lo[k] + hi[k]) / 2.0);
    let target = std::array::from_fn(|k| right[k] * centre[0] + up[k] * centre[1] + forward[k] * centre[2]);
    let half = ((hi[1] - lo[1]) / 2.0).max((hi[0] - lo[0]) / 2.0 * height as f64 / width as f64).max(0.5);
    (target, half * MARGIN)
}

/// The contact shadow reaches past a frame fitted to the model; where it meets the frame's edge it
/// fades out, so the picture has no hard edge. The shadow is the frame's only clear black.
fn fade_shadow_at_edges(image: &mut Image) {
    let (w, h) = (image.width as usize, image.height as usize);
    let band = (w.min(h) as f64 * SHADOW_FADE).max(1.0);
    for y in 0..h {
        for x in 0..w {
            let px = &mut image.rgba[(y * w + x) * 4..(y * w + x) * 4 + 4];
            if px[3] == 255 || px[0] > 8 || px[1] > 8 || px[2] > 8 {
                continue;
            }
            let edge = (x.min(w - 1 - x).min(y).min(h - 1 - y)) as f64;
            let t = (edge / band).min(1.0);
            px[3] = (px[3] as f64 * t * t * (3.0 - 2.0 * t)).round() as u8;
        }
    }
    image.opaque = false;
}

/// `image` scaled to fit inside `width` × `height`, centred on a clear frame of exactly that size.
fn fit(image: &Image, width: u32, height: u32) -> Image {
    let scale = (width as f64 / image.width as f64).min(height as f64 / image.height as f64);
    let (w, h) = (((image.width as f64 * scale).round() as u32).clamp(1, width), ((image.height as f64 * scale).round() as u32).clamp(1, height));
    let scaled = if scale < 1.0 { image.fit_inside(w.max(h)) } else { image.clone() };
    let mut out = Image { width, height, rgba: vec![0; (width * height * 4) as usize], opaque: false };
    let (ox, oy) = ((width - w) / 2, (height - h) / 2);
    for y in 0..h {
        for x in 0..w {
            let sample = bilinear(&scaled, (x as f64 + 0.5) * scaled.width as f64 / w as f64 - 0.5, (y as f64 + 0.5) * scaled.height as f64 / h as f64 - 0.5);
            let at = (((oy + y) * width + ox + x) * 4) as usize;
            out.rgba[at..at + 4].copy_from_slice(&sample);
        }
    }
    out
}

/// The colour at a point between pixels, blended with alpha so a clear pixel lends no colour.
fn bilinear(image: &Image, x: f64, y: f64) -> [u8; 4] {
    let (w, h) = (image.width as i64, image.height as i64);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let mut acc = [0f64; 4];
    for (dx, dy, weight) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
        let px = (x0 as i64 + dx).clamp(0, w - 1);
        let py = (y0 as i64 + dy).clamp(0, h - 1);
        let p = &image.rgba[((py * w + px) * 4) as usize..((py * w + px) * 4 + 4) as usize];
        let a = p[3] as f64 / 255.0;
        for c in 0..3 {
            acc[c] += weight * p[c] as f64 * a;
        }
        acc[3] += weight * a;
    }
    let alpha = acc[3];
    let colour = |c: f64| if alpha > 0.0 { (c / alpha).round().clamp(0.0, 255.0) as u8 } else { 0 };
    [colour(acc[0]), colour(acc[1]), colour(acc[2]), (alpha * 255.0).round().clamp(0.0, 255.0) as u8]
}

/// The toolpath's extruding moves from the thumbnail camera, on a clear frame, each layer a shade
/// lighter than the one below, in the first filament's colour.
fn outline(toolpath: &Toolpath, width: u32, height: u32) -> Image {
    let (_, right, up) = basis();
    let project = |p: [f64; 3]| (dot(p, right), -dot(p, up), p[2]);
    let first = toolpath.layers.first().map_or(0, |l| l.first as usize).max(1);
    let segments: Vec<((f64, f64, f64), (f64, f64, f64))> = (first..toolpath.moves.len())
        .filter(|&i| toolpath.moves[i].extrudes())
        .map(|i| (project(toolpath.point(i - 1)), project(toolpath.point(i))))
        .collect();
    let mut out = Image { width, height, rgba: vec![0; (width * height * 4) as usize], opaque: false };
    if segments.is_empty() {
        return out;
    }
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for (a, b) in &segments {
        for p in [a, b] {
            for (k, v) in [p.0, p.1, p.2].into_iter().enumerate() {
                lo[k] = lo[k].min(v);
                hi[k] = hi[k].max(v);
            }
        }
    }
    let span = ((hi[0] - lo[0]) / width as f64).max((hi[1] - lo[1]) / height as f64).max(1e-6) * MARGIN;
    let centre = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    let to_px = |p: (f64, f64, f64)| ((p.0 - centre[0]) / span + width as f64 / 2.0, (p.1 - centre[1]) / span + height as f64 / 2.0);
    let colour = visible(toolpath.summary.filament.first().and_then(|f| f.color.as_deref()).and_then(hex).unwrap_or(GREY));
    let pen = (width.min(height) as f64 / 160.0).max(1.0);
    let rise = (hi[2] - lo[2]).max(1e-6);
    for (a, b) in segments {
        let shade = 0.55 + 0.45 * ((a.2.max(b.2) - lo[2]) / rise);
        let rgba = [colour[0] as f64 * shade, colour[1] as f64 * shade, colour[2] as f64 * shade].map(|c| c.round().min(255.0) as u8);
        stroke(&mut out, to_px(a), to_px(b), pen, [rgba[0], rgba[1], rgba[2], 255]);
    }
    out
}

/// A straight line `pen` pixels wide.
fn stroke(image: &mut Image, a: (f64, f64), b: (f64, f64), pen: f64, rgba: [u8; 4]) {
    let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()) * 2.0).ceil().max(1.0) as usize;
    let half = pen / 2.0;
    for s in 0..=steps {
        let t = s as f64 / steps as f64;
        let (x, y) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let (x0, x1) = ((x - half).round().max(0.0) as i64, (x + half).round().min(image.width as f64 - 1.0) as i64);
        let (y0, y1) = ((y - half).round().max(0.0) as i64, (y + half).round().min(image.height as f64 - 1.0) as i64);
        for py in y0..=y1 {
            for px in x0..=x1 {
                let at = ((py as u32 * image.width + px as u32) * 4) as usize;
                image.rgba[at..at + 4].copy_from_slice(&rgba);
            }
        }
    }
}

/// The outline's colour when the file names no filament colour.
const GREY: [u8; 3] = [0xB4, 0xBC, 0xC4];

/// A filament colour lifted toward grey when it is too dark to read on a dark Finder window.
fn visible(colour: [u8; 3]) -> [u8; 3] {
    let luminance = 0.2126 * colour[0] as f64 + 0.7152 * colour[1] as f64 + 0.0722 * colour[2] as f64;
    if luminance >= 80.0 {
        return colour;
    }
    std::array::from_fn(|k| (colour[k] as f64 * 0.4 + GREY[k] as f64 * 0.6).round() as u8)
}

fn hex(text: &str) -> Option<[u8; 3]> {
    let digits = text.trim().trim_start_matches('#');
    if digits.len() < 6 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn normalise(v: [f64; 3]) -> [f64; 3] {
    let length = dot(v, v).sqrt().max(1e-12);
    v.map(|c| c / length)
}

/// What a person reads under the picture, as `{"ok": true, "kind", ..., "line"}`.
pub fn facts(path: &Path) -> Result<Value> {
    match kind(path)? {
        Kind::Model => model_facts(path),
        Kind::Sliced(file) => print_facts(path, &file),
    }
}

fn model_facts(path: &Path) -> Result<Value> {
    let (solids, triangles, bounds) = if format(path)? == bomcad_scene::Format::Payload {
        let triangles = triangles_estimated(path, bomcad_scene::Format::Payload)?;
        within_budget(path, bomcad_scene::Format::Payload, triangles)?;
        let outline = bomcad_io::outline(path, &bomcad_io::LoadOptions::default())?;
        let all: Vec<usize> = (0..outline.names.len()).collect();
        let boxes = bomcad_io::bounds_selected(path, &bomcad_io::LoadOptions::default(), &all)?;
        let bounds = boxes.iter().copied().reduce(|[a, b], [lo, hi]| {
            [std::array::from_fn(|k| a[k].min(lo[k])), std::array::from_fn(|k| b[k].max(hi[k]))]
        });
        (outline.names.len(), triangles, bounds)
    } else {
        let scene = load(path)?;
        (scene.solids.len(), scene.triangle_count() as u64, scene.bounds())
    };
    let size = bounds.map(|[lo, hi]| [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]);
    let mut line = format!("{solids} {}", if solids == 1 { "solid" } else { "solids" });
    if let Some([x, y, z]) = size {
        line.push_str(&format!(" · {} × {} × {} mm", millimetres(x), millimetres(y), millimetres(z)));
    }
    Ok(json!({ "ok": true, "kind": "model", "solids": solids, "triangles": triangles, "size_mm": size, "line": line }))
}

/// A length as a person reads it: whole millimetres from 100, one decimal below.
fn millimetres(v: f64) -> String {
    if v >= 100.0 { format!("{v:.0}") } else { format!("{:.1}", v).trim_end_matches(".0").to_owned() }
}

/// Facts the slicer stated, from the container's metadata and the G-code's head and tail.
#[derive(Default)]
struct Stated {
    layers: Option<u64>,
    seconds: Option<f64>,
    grams: Option<f64>,
}

fn print_facts(path: &Path, file: &PrintFile) -> Result<Value> {
    let plate = file.plate(1)?;
    let mut stated = Stated { seconds: plate.seconds, grams: plate.grams, ..Stated::default() };
    let mut text = String::new();
    if file.is_archive() {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;
        archive.by_name(&plate.member)?.take(SCAN_BYTES).read_to_string(&mut text).ok();
    } else {
        let mut f = File::open(path)?;
        let length = f.metadata()?.len();
        let mut head = Vec::new();
        (&mut f).take(SCAN_BYTES).read_to_end(&mut head)?;
        text.push_str(&String::from_utf8_lossy(&head));
        if length > SCAN_BYTES {
            f.seek(SeekFrom::Start(length.saturating_sub(SCAN_BYTES).max(SCAN_BYTES)))?;
            let mut tail = Vec::new();
            f.read_to_end(&mut tail)?;
            text.push('\n');
            text.push_str(&String::from_utf8_lossy(&tail));
        }
    }
    read_stated(&text, &mut stated);
    let mut parts = Vec::new();
    if file.plates().len() > 1 {
        parts.push(format!("plate 1 of {}", file.plates().len()));
    }
    if let Some(layers) = stated.layers {
        parts.push(format!("{layers} {}", if layers == 1 { "layer" } else { "layers" }));
    }
    if let Some(seconds) = stated.seconds {
        parts.push(duration(seconds));
    }
    if let Some(grams) = stated.grams {
        parts.push(format!("{} g filament", if grams >= 10.0 { format!("{grams:.0}") } else { format!("{grams:.2}") }));
    }
    Ok(json!({
        "ok": true,
        "kind": "print",
        "plates": file.plates().len(),
        "layers": stated.layers,
        "seconds": stated.seconds,
        "grams": stated.grams,
        "picture": plate.thumbnail.is_some() || !file.is_archive() && file.thumbnail(1)?.is_some(),
        "line": parts.join(" · "),
    }))
}

/// The layer count, total time and filament weight the slicers write in G-code comments: Bambu
/// Studio and OrcaSlicer in the head, PrusaSlicer at the end, Cura in the head.
fn read_stated(text: &str, stated: &mut Stated) {
    for line in text.lines() {
        let Some(comment) = line.trim().strip_prefix(';') else { continue };
        let comment = comment.trim();
        let after = |key: &str| comment.strip_prefix(key).map(|v| v.trim_start_matches([' ', ':', '=']).trim());
        if let Some(v) = after("total layer number").or_else(|| after("total layers count")).or_else(|| after("LAYER_COUNT")) {
            stated.layers = stated.layers.or_else(|| v.parse().ok());
        } else if let Some(at) = comment.find("total estimated time:") {
            let v = comment[at + "total estimated time:".len()..].trim();
            stated.seconds = stated.seconds.or_else(|| parse_duration(v));
        } else if let Some(v) = after("estimated printing time (normal mode)") {
            stated.seconds = stated.seconds.or_else(|| parse_duration(v));
        } else if let Some(v) = after("TIME") {
            stated.seconds = stated.seconds.or_else(|| v.parse().ok());
        } else if let Some(v) = after("total filament weight [g]").or_else(|| after("total filament used [g]")).or_else(|| after("filament used [g]")) {
            let grams: f64 = v.split(',').filter_map(|g| g.trim().parse::<f64>().ok()).sum();
            stated.grams = stated.grams.or((grams > 0.0).then_some(grams));
        }
    }
}

/// `1d 2h 3m 4s` (any of the parts) in seconds.
fn parse_duration(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut any = false;
    for part in text.split_whitespace() {
        let (number, unit) = part.split_at(part.find(|c: char| c.is_ascii_alphabetic())?);
        let n: f64 = number.parse().ok()?;
        total += n * match unit {
            "d" => 86_400.0,
            "h" => 3_600.0,
            "m" => 60.0,
            "s" => 1.0,
            _ => return None,
        };
        any = true;
    }
    any.then_some(total)
}

/// A print's length as a person reads it: `2 h 5 min`, `4 min 46 s`.
fn duration(seconds: f64) -> String {
    let s = seconds.round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    match (h, m) {
        (0, 0) => format!("{s} s"),
        (0, _) => format!("{m} min {s} s"),
        _ => format!("{h} h {m} min"),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_file_png(path: *const c_char, width_px: u32, height_px: u32, out_length: *mut usize) -> *mut u8 {
    crate::guarded(std::ptr::null_mut(), || {
        if out_length.is_null() {
            return std::ptr::null_mut();
        }
        unsafe { *out_length = 0 };
        let Some(path) = (unsafe { crate::text(path) }) else { return std::ptr::null_mut() };
        let Ok(Some(png)) = picture(Path::new(path), width_px, height_px) else { return std::ptr::null_mut() };
        let mut bytes = png.into_boxed_slice();
        let length = bytes.len();
        let pointer = bytes.as_mut_ptr();
        std::mem::forget(bytes);
        unsafe { *out_length = length };
        pointer
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_file_facts(path: *const c_char) -> *mut c_char {
    crate::guarded(crate::failed("internal", "the engine stopped while reading the file"), || {
        let Some(path) = (unsafe { crate::text(path) }) else {
            return crate::failed("bad_request", "a path is UTF-8 text");
        };
        match facts(Path::new(path)) {
            Ok(found) => crate::reply(&found),
            Err(e) => crate::failed("unreadable", &format!("{e:#}")),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stated_facts_are_read_from_each_slicers_comments() {
        let mut bambu = Stated::default();
        read_stated("; HEADER_BLOCK_START\n; model printing time: 4m 27s; total estimated time: 4m 46s\n; total layer number: 40\n; total filament weight [g] : 0.65\n", &mut bambu);
        assert_eq!((bambu.layers, bambu.seconds, bambu.grams), (Some(40), Some(286.0), Some(0.65)));
        let mut prusa = Stated::default();
        read_stated("; filament used [g] = 3.20, 1.05\n; estimated printing time (normal mode) = 1h 2m 3s\n; total layers count = 120\n", &mut prusa);
        assert_eq!((prusa.layers, prusa.seconds), (Some(120), Some(3723.0)));
        assert!((prusa.grams.unwrap() - 4.25).abs() < 1e-9);
        let mut cura = Stated::default();
        read_stated(";FLAVOR:Marlin\n;TIME:6000\n;LAYER_COUNT:133\n", &mut cura);
        assert_eq!((cura.layers, cura.seconds, cura.grams), (Some(133), Some(6000.0), None));
    }

    #[test]
    fn a_scene_past_the_budget_is_refused_from_its_header_alone() {
        let path = std::env::temp_dir().join(format!("bomcad-quicklook-{}.mesh", std::process::id()));
        let head = br#"{"v": 3, "meshes": [{"name": "huge", "pos": [0, 30000000], "idx": [0, 30000000]}]} "#;
        let mut bytes = (head.len() as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(head);
        std::fs::write(&path, &bytes).unwrap();
        let refused = picture(&path, 64, 64).unwrap_err().to_string();
        let _ = std::fs::remove_file(&path);
        assert!(refused.contains("10000000 triangles") && refused.contains("past the 700 MB"), "{refused}");
    }

    #[test]
    fn a_dark_filament_is_lifted_and_a_light_one_kept() {
        assert_eq!(visible([0, 0, 0]), [108, 113, 118]);
        assert_eq!(visible([0x00, 0xAE, 0x42]), [0x00, 0xAE, 0x42]);
    }

    #[test]
    fn durations_read_and_print_as_people_write_them() {
        assert_eq!(parse_duration("1d 2h 3m 4s"), Some(93_784.0));
        assert_eq!(parse_duration("soon"), None);
        assert_eq!(duration(286.0), "4 min 46 s");
        assert_eq!(duration(7_500.0), "2 h 5 min");
    }
}
