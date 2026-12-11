//! Reads any CAD export into a `bomcad_scene::Scene`, and writes scenes back out.
//!
//! Every reader ends in world millimetres, +Z up, right-handed, and checks what it produced:
//! indices in range, finite coordinates, ordered face ranges, one source group per face. A file
//! a reader does not understand is an error naming the construct, never a partial scene.
//! `FORMATS.md` beside this crate describes each format.
use anyhow::{Context, Result, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path};

mod gltf;
mod obj;
mod payload;
mod shared;
mod step;
mod stl;
mod threemf;

pub use step::{NodeConverter, StepConverter, set_step_converter};

/// How to read a file whose units or up axis the file does not state.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadOptions {
    /// Overrides the format's default unit (glTF: metres; everything else: millimetres).
    pub units: Option<Units>,
    /// Overrides the format's default up axis (glTF: +Y; everything else: +Z).
    pub up: Option<Up>,
}

/// The format a path's name states, if it is one bomcad reads.
pub fn format_of(path: &Path) -> Option<Format> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let ext = name.rsplit_once('.')?.1;
    Some(match ext {
        "mesh" => Format::Payload,
        "glb" => Format::Glb,
        "gltf" => Format::Gltf,
        "stl" => Format::Stl,
        "3mf" => Format::ThreeMf,
        "obj" => Format::Obj,
        "step" | "stp" => Format::Step,
        _ => return None,
    })
}

/// Read `path` into world millimetres, +Z up.
pub fn load(path: &Path, options: &LoadOptions) -> Result<Scene> {
    let format = format_of(path).with_context(|| {
        format!(
            "{}: bomcad reads .mesh, .step.mesh, .glb, .gltf, .stl, .3mf, .obj, .step and .stp files",
            path.display()
        )
    })?;
    if format == Format::Step {
        return step::load(path, options).with_context(|| format!("{}", path.display()));
    }
    let bytes = std::fs::read(path).with_context(|| format!("{}: cannot read", path.display()))?;
    decode(&bytes, format, options, Some(path)).with_context(|| format!("{}", path.display()))
}

/// Read a file's bytes. `origin` is where they came from: it names single-solid files, locates
/// shared-scene assets and glTF external buffers, and is passed to the STEP helper.
pub fn decode(bytes: &[u8], format: Format, options: &LoadOptions, origin: Option<&Path>) -> Result<Scene> {
    let mut scene = match format {
        Format::Payload => payload::decode(bytes, origin)?,
        Format::Glb | Format::Gltf => gltf::decode(bytes, format, options, origin)?,
        Format::Stl => stl::decode(bytes, options, origin)?,
        Format::ThreeMf => threemf::decode(bytes, options)?,
        Format::Obj => obj::decode(bytes, options, origin)?,
        Format::Step => step::decode(bytes, options, origin)?,
    };
    for solid in &mut scene.solids {
        check(solid)?;
    }
    if scene.digest.is_empty() {
        scene.digest = digest(bytes);
    }
    Ok(scene)
}

/// What a file holds, without decoding geometry where the format allows it.
#[derive(Clone, Debug)]
pub struct Outline {
    pub digest: String,
    pub format: Format,
    pub units: Units,
    pub up: Up,
    /// Solid names in file order; `load_selected` and `bounds_selected` index into this.
    pub names: Vec<String>,
    pub meta: serde_json::Value,
}

fn read_file(path: &Path) -> Result<(Format, Vec<u8>)> {
    let format = format_of(path).with_context(|| {
        format!("{}: bomcad reads .mesh, .step.mesh, .glb, .gltf, .stl, .3mf, .obj, .step and .stp files", path.display())
    })?;
    let bytes = std::fs::read(path).with_context(|| format!("{}: cannot read", path.display()))?;
    Ok((format, bytes))
}

/// The solid names, digest and header facts of `path`. A flat scene file is read from its header
/// alone (a shared scene opens none of its assets); every other format is loaded whole.
pub fn outline(path: &Path, options: &LoadOptions) -> Result<Outline> {
    let (format, bytes) = read_file(path)?;
    if format == Format::Payload {
        let (names, meta) = payload::outline(&bytes).with_context(|| format!("{}", path.display()))?;
        return Ok(Outline { digest: digest(&bytes), format, units: Units::Millimetre, up: Up::Z, names, meta });
    }
    let scene = load(path, options)?;
    Ok(Outline {
        names: scene.solids.iter().map(|s| s.name.clone()).collect(),
        digest: scene.digest,
        format: scene.format,
        units: scene.units,
        up: scene.up,
        meta: scene.meta,
    })
}

/// Only the solids at these indices of `Outline.names`, in that order. `Scene.digest` is the
/// whole file's digest. A flat scene file reads only the selected arrays and assets; every other
/// format is loaded whole and then selected.
pub fn load_selected(path: &Path, options: &LoadOptions, keep: &[usize]) -> Result<Scene> {
    let (format, bytes) = read_file(path)?;
    let mut scene = if format == Format::Payload {
        payload::decode_selected(&bytes, Some(path), Some(keep)).with_context(|| format!("{}", path.display()))?
    } else {
        let mut scene = load(path, options)?;
        let count = scene.solids.len();
        scene.solids = keep
            .iter()
            .map(|&k| {
                scene.solids.get(k).cloned().with_context(|| format!("{}: solid index {k} is out of range ({count} solids)", path.display()))
            })
            .collect::<Result<_>>()?;
        scene
    };
    for solid in &scene.solids {
        check(solid).with_context(|| format!("{}", path.display()))?;
    }
    if format != Format::Step {
        scene.digest = digest(&bytes);
    }
    Ok(scene)
}

/// World bounds of the solids at these indices of `Outline.names`, in that order. A flat scene
/// file scans only their position arrays (and a shared scene opens only their assets); every
/// other format is loaded whole.
pub fn bounds_selected(path: &Path, options: &LoadOptions, keep: &[usize]) -> Result<Vec<[[f64; 3]; 2]>> {
    let (format, bytes) = read_file(path)?;
    if format == Format::Payload {
        return payload::bounds(&bytes, Some(path), keep).with_context(|| format!("{}", path.display()));
    }
    let scene = load_selected(path, options, keep)?;
    Ok(scene.solids.iter().map(|s| s.bounds().expect("checked solids have vertices")).collect())
}

/// The version 3 flat scene file for `scene`.
pub fn write_payload(scene: &Scene) -> Result<Vec<u8>> {
    payload::write(scene)
}

/// A binary glTF of `scene`: one node and one mesh per solid, shown upright at true size.
pub fn write_glb(scene: &Scene) -> Result<Vec<u8>> {
    gltf::write(scene)
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Every invariant the scene type promises, checked on what a reader produced.
pub(crate) fn check(solid: &Solid) -> Result<()> {
    let name = &solid.name;
    ensure!(!solid.indices.is_empty(), "solid {name} has no triangles");
    ensure!(solid.indices.len() % 3 == 0, "solid {name}: index count is not a multiple of 3");
    let count = solid.positions.len();
    ensure!(
        solid.indices.iter().all(|&i| (i as usize) < count),
        "solid {name}: vertex index out of range"
    );
    ensure!(
        solid.positions.iter().flatten().all(|v| v.is_finite()),
        "solid {name}: non-finite coordinate"
    );
    ensure!(solid.normals.len() == count, "solid {name}: normal count differs from vertex count");
    ensure!(
        solid.normals.iter().flatten().all(|v| v.is_finite()),
        "solid {name}: non-finite normal"
    );
    if let Some(colors) = &solid.colors {
        ensure!(colors.len() == count, "solid {name}: vertex colour count differs from vertex count");
    }
    if let Some(uv) = &solid.uv {
        ensure!(uv.len() == count, "solid {name}: UV count differs from vertex count");
    }
    let triangles = solid.triangle_count() as u32;
    ensure!(
        solid.faces.iter().all(|f| f[0] <= f[1] && f[1] < triangles),
        "solid {name}: face range outside its triangles"
    );
    ensure!(
        solid.faces.windows(2).all(|w| w[0][1] < w[1][0]),
        "solid {name}: face ranges overlap or are out of order"
    );
    if let Some(sources) = &solid.face_sources {
        ensure!(
            sources.len() == solid.faces.len(),
            "solid {name}: {} face source groups for {} faces",
            sources.len(),
            solid.faces.len()
        );
    }
    Ok(())
}

/// Area-weighted vertex normals.
pub(crate) fn area_normals(positions: &[[f32; 3]], indices: &[u32]) -> Result<Vec<[f32; 3]>> {
    let mut sums = vec![[0f64; 3]; positions.len()];
    for tri in indices.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|k| tri[k] as usize);
        ensure!(a.max(b).max(c) < positions.len(), "vertex index out of range");
        let p = [a, b, c].map(|i| positions[i].map(f64::from));
        let u = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
        let v = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        for i in [a, b, c] {
            for k in 0..3 {
                sums[i][k] += n[k];
            }
        }
    }
    Ok(sums.into_iter().map(|n| unit(n).map(|v| v as f32)).collect())
}

pub(crate) fn unit(n: [f64; 3]) -> [f64; 3] {
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > 0.0 && len.is_finite() { n.map(|v| v / len) } else { [0.0; 3] }
}

/// A row-major 3x4 affine frame: rotation and scale columns, then translation.
pub(crate) type Frame = [[f64; 4]; 3];
pub(crate) const IDENTITY: Frame = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]];

pub(crate) fn compose(a: &Frame, b: &Frame) -> Frame {
    std::array::from_fn(|r| {
        std::array::from_fn(|c| {
            (0..3).map(|k| a[r][k] * b[k][c]).sum::<f64>() + if c == 3 { a[r][3] } else { 0.0 }
        })
    })
}

/// The frame that takes file coordinates in `units` with `up` to millimetres, +Z up.
pub(crate) fn world_frame(units: Units, up: Up) -> Frame {
    let s = units.to_mm();
    match up {
        Up::Z => [[s, 0., 0., 0.], [0., s, 0., 0.], [0., 0., s, 0.]],
        Up::Y => [[s, 0., 0., 0.], [0., 0., -s, 0.], [0., s, 0., 0.]],
    }
}

/// Places a solid's positions and normals by `frame`, keeping outward winding.
pub(crate) fn place(solid: &mut Solid, frame: &Frame) -> Result<()> {
    if *frame == IDENTITY {
        return Ok(());
    }
    let a = frame;
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    ensure!(det.is_finite() && det.abs() > 1e-300, "solid {}: singular placement", solid.name);
    for p in &mut solid.positions {
        let q = p.map(f64::from);
        *p = std::array::from_fn(|r| (a[r][3] + (0..3).map(|c| a[r][c] * q[c]).sum::<f64>()) as f32);
    }
    let co = [
        [a[1][1] * a[2][2] - a[1][2] * a[2][1], a[1][2] * a[2][0] - a[1][0] * a[2][2], a[1][0] * a[2][1] - a[1][1] * a[2][0]],
        [a[0][2] * a[2][1] - a[0][1] * a[2][2], a[0][0] * a[2][2] - a[0][2] * a[2][0], a[0][1] * a[2][0] - a[0][0] * a[2][1]],
        [a[0][1] * a[1][2] - a[0][2] * a[1][1], a[0][2] * a[1][0] - a[0][0] * a[1][2], a[0][0] * a[1][1] - a[0][1] * a[1][0]],
    ];
    for n in &mut solid.normals {
        let q = n.map(f64::from);
        let m: [f64; 3] = std::array::from_fn(|r| (0..3).map(|c| co[r][c] * q[c]).sum::<f64>() * det.signum());
        *n = unit(m).map(|v| v as f32);
    }
    if det < 0.0 {
        for tri in solid.indices.chunks_exact_mut(3) {
            tri.swap(1, 2);
        }
    }
    Ok(())
}

/// Names that repeat get `/1`, `/2`, ... in order; names already unique are kept.
pub(crate) fn unique_names(names: Vec<String>) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in &names {
        *counts.entry(name).or_default() += 1;
    }
    let repeated: Vec<bool> = names.iter().map(|n| counts[n.as_str()] > 1).collect();
    let mut taken: std::collections::HashSet<String> =
        names.iter().zip(&repeated).filter(|(_, r)| !**r).map(|(n, _)| n.clone()).collect();
    let mut next: HashMap<String, usize> = HashMap::new();
    names
        .iter()
        .zip(repeated)
        .map(|(name, repeated)| {
            if !repeated {
                return name.clone();
            }
            let k = next.entry(name.clone()).or_insert(0);
            loop {
                *k += 1;
                let candidate = format!("{name}/{k}");
                if taken.insert(candidate.clone()) {
                    return candidate;
                }
            }
        })
        .collect()
}

/// sRGB channel in 0..=1 to linear.
pub(crate) fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Positions welded where they are exactly equal (`-0` equals `0`), with indices remapped.
pub(crate) fn weld(corners: &[[f32; 3]]) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut seen: HashMap<[u32; 3], u32> = HashMap::with_capacity(corners.len() / 2);
    let mut positions = Vec::new();
    let indices = corners
        .iter()
        .map(|p| {
            let key = p.map(|v| if v == 0.0 { 0 } else { v.to_bits() });
            *seen.entry(key).or_insert_with(|| {
                positions.push(*p);
                positions.len() as u32 - 1
            })
        })
        .collect();
    (positions, indices)
}

/// A solid from triangle corners: welded, with area-weighted normals.
pub(crate) fn solid_from_corners(name: String, corners: &[[f32; 3]]) -> Result<Solid> {
    ensure!(corners.iter().flatten().all(|v| v.is_finite()), "solid {name}: non-finite coordinate");
    let (positions, indices) = weld(corners);
    let normals = area_normals(&positions, &indices)?;
    Ok(Solid { name, positions, normals, indices, ..Solid::default() })
}

pub(crate) fn file_stem(origin: Option<&Path>, fallback: &str) -> String {
    origin
        .and_then(|p| p.file_stem())
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Units and up axis for a file that states neither.
pub(crate) fn defaults(options: &LoadOptions, units: Units, up: Up) -> (Units, Up) {
    (options.units.unwrap_or(units), options.up.unwrap_or(up))
}

#[cfg(test)]
mod tests;
