//! What changed between two versions of a model, solid by solid.
//!
//! Solids are matched by name. A solid whose triangles are byte for byte the same in both is the
//! same and nothing is computed for it. A changed solid that is closed in both versions is split
//! with the boolean engine into what it kept, what was added and what was removed, and their
//! volumes measured; one that is open in either is measured by how far each surface lies from
//! the other, and its volume is reported as not measurable.
//!
//! [`compare`] answers the [`Summary`] and the compare scene a stage draws: every solid of the
//! current version once, the earlier version of each changed or removed solid as `was:<name>`,
//! and the pieces of each changed solid as `kept:<name>`, `added:<name>` and `removed:<name>`.

mod normals;

use anyhow::{Result, ensure};
use bomcad_manifold::{Manifold, MeshGL64};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use parry3d_f64::{math::Point, query::PointQuery, shape::TriMesh};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// The colours of a comparison (`app/DESIGN.md`, "Colour and type"), as `0xRRGGBB` in sRGB:
/// blue for what was added, orange for what was removed, told apart by more than red against
/// green.
pub mod colors {
    pub const ADDED: u32 = 0x38bdf8;
    pub const REMOVED: u32 = 0xfb7c45;
}

/// The earlier version of a changed or removed solid in the compare scene.
pub const WAS: &str = "was:";
/// What a changed solid kept: the current version less what was added.
pub const KEPT: &str = "kept:";
/// What a changed solid gained.
pub const ADDED: &str = "added:";
/// What a changed solid lost.
pub const REMOVED: &str = "removed:";

/// Surfaces closer than this are the same surface, mm.
pub const SAME_MM: f64 = 0.001;
/// Changes the compare scene format; a scene written by another version is made again.
pub const VERSION: u32 = 2;

/// What happened to one solid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Same,
    Changed,
    Added,
    Removed,
}

/// One solid that is not the same in both versions.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct SolidChange {
    pub name: String,
    pub change: Change,
    /// Whether the solid is closed in every version it has, so its volumes could be measured.
    pub closed: bool,
    /// Volume the current version has that the earlier did not, mm³; `None` when not measurable.
    pub added_mm3: Option<f64>,
    /// Volume the earlier version had that the current does not, mm³; `None` when not measurable.
    pub removed_mm3: Option<f64>,
    /// The farthest any point of one version's surface lies from the other's, mm.
    pub moved_mm: Option<f64>,
    /// The whole solid moved by this translation without changing shape, mm.
    pub moved_by: Option<[f64; 3]>,
    pub size_before: Option<[f64; 3]>,
    pub size_after: Option<[f64; 3]>,
}

/// What changed between two versions, in numbers and in words.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Summary {
    pub same: usize,
    pub changed: usize,
    pub added: usize,
    pub removed: usize,
    /// Every solid that is not the same: the current version's in its order, then the removed.
    pub solids: Vec<SolidChange>,
    /// Totals over the solids that changed, were added or were removed; `None` when any of them
    /// is open.
    pub added_mm3: Option<f64>,
    pub removed_mm3: Option<f64>,
    pub moved_mm: f64,
    /// The size of everything, before and after, mm.
    pub size_before: Option<[f64; 3]>,
    pub size_after: Option<[f64; 3]>,
    /// The summary as one or two sentences.
    pub words: String,
}

impl Summary {
    /// The names, in the current version, of the solids drawn as changed.
    pub fn changed_names(&self) -> Vec<String> {
        self.names(Change::Changed)
    }

    pub fn names(&self, change: Change) -> Vec<String> {
        self.solids.iter().filter(|s| s.change == change).map(|s| s.name.clone()).collect()
    }

    /// Whether the solid of this name is open in a version it has.
    pub fn open(&self, name: &str) -> bool {
        self.solids.iter().any(|s| s.name == name && !s.closed)
    }
}

/// A comparison: what changed, and the scene a stage draws it from.
pub struct Comparison {
    pub summary: Summary,
    pub scene: Scene,
    /// How many solids were compared (the changed ones), and how long it took, ms.
    pub computed: usize,
    pub ms: f64,
}

/// What to draw a solid with that states no colour of its own.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub base: [f64; 3],
}

impl Default for Options {
    fn default() -> Self {
        Options { base: [0.25, 0.32, 0.4] }
    }
}

/// The digest of a solid's triangles: its positions and indices, as stored.
pub fn solid_digest(solid: &Solid) -> String {
    let mut hash = Sha256::new();
    for p in &solid.positions {
        for v in p {
            hash.update(v.to_le_bytes());
        }
    }
    hash.update(b"|");
    for i in &solid.indices {
        hash.update(i.to_le_bytes());
    }
    format!("{:x}", hash.finalize())
}

fn size_of(bounds: Option<[[f64; 3]; 2]>) -> Option<[f64; 3]> {
    bounds.map(|[lo, hi]| std::array::from_fn(|k| hi[k] - lo[k]))
}

/// Compares `before` with `after`.
pub fn compare(before: &Scene, after: &Scene, options: &Options) -> Result<Comparison> {
    let started = Instant::now();
    let mut earlier: HashMap<&str, &Solid> = before.solids.iter().map(|s| (s.name.as_str(), s)).collect();
    let mut summary = Summary {
        same: 0,
        changed: 0,
        added: 0,
        removed: 0,
        solids: Vec::new(),
        added_mm3: Some(0.0),
        removed_mm3: Some(0.0),
        moved_mm: 0.0,
        size_before: size_of(before.bounds()),
        size_after: size_of(after.bounds()),
        words: String::new(),
    };
    let mut solids: Vec<Solid> = Vec::with_capacity(after.solids.len());
    let mut was: Vec<Solid> = Vec::new();
    let mut pieces: Vec<Solid> = Vec::new();
    let mut computed = 0;
    let identical = before.digest == after.digest && !before.digest.is_empty();
    for solid in &after.solids {
        solids.push(solid.clone());
        let Some(old) = earlier.remove(solid.name.as_str()) else {
            summary.added += 1;
            summary.solids.push(whole(solid, Change::Added));
            continue;
        };
        if identical || (old.indices == solid.indices && old.positions == solid.positions) {
            summary.same += 1;
            continue;
        }
        computed += 1;
        summary.changed += 1;
        let (change, made) = changed(old, solid, options)?;
        summary.solids.push(change);
        pieces.extend(made);
        let mut old = old.clone();
        old.name = format!("{WAS}{}", solid.name);
        was.push(old);
    }
    for old in &before.solids {
        if earlier.contains_key(old.name.as_str()) {
            summary.removed += 1;
            summary.solids.push(whole(old, Change::Removed));
            let mut old = old.clone();
            old.name = format!("{WAS}{}", old.name);
            was.push(old);
        }
    }
    for s in &summary.solids {
        summary.added_mm3 = summary.added_mm3.zip(s.added_mm3).map(|(a, b)| a + b);
        summary.removed_mm3 = summary.removed_mm3.zip(s.removed_mm3).map(|(a, b)| a + b);
        summary.moved_mm = summary.moved_mm.max(s.moved_mm.unwrap_or(0.0));
    }
    summary.words = words(&summary);
    solids.extend(was);
    solids.extend(pieces);
    let scene = Scene {
        digest: String::new(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: json!({ "compare": { "version": VERSION, "before": before.digest, "after": after.digest } }),
    };
    Ok(Comparison { summary, scene, computed, ms: started.elapsed().as_secs_f64() * 1000.0 })
}

/// A solid that is wholly added or wholly removed.
fn whole(solid: &Solid, change: Change) -> SolidChange {
    let volume = closed(solid).map(|m| m.volume());
    let size = size_of(solid.bounds());
    SolidChange {
        name: solid.name.clone(),
        change,
        closed: volume.is_some(),
        added_mm3: if change == Change::Added { volume } else { Some(0.0) },
        removed_mm3: if change == Change::Removed { volume } else { Some(0.0) },
        moved_mm: None,
        moved_by: None,
        size_before: if change == Change::Removed { size } else { None },
        size_after: if change == Change::Added { size } else { None },
    }
}

/// The closed solid of a mesh, its seams joined, or `None` when the surface does not close. Each
/// vertex carries its normal through booleans, so a piece is shaded as the faces it came from.
fn closed(solid: &Solid) -> Option<Manifold> {
    if solid.indices.is_empty() || solid.normals.len() != solid.positions.len() {
        return None;
    }
    let vertices: Vec<f64> = solid.positions.iter().zip(&solid.normals).flat_map(|(p, n)| [p[0], p[1], p[2], n[0], n[1], n[2]]).map(f64::from).collect();
    let indices: Vec<u64> = solid.indices.iter().map(|&i| u64::from(i)).collect();
    let gl = MeshGL64::new(&vertices, 6, &indices).ok()?;
    let manifold = Manifold::from_meshgl64(&gl.merge()).ok()?;
    (manifold.num_tri() > 0 && manifold.volume() > 0.0).then_some(manifold)
}

/// The translation that takes every vertex of `a` to the same vertex of `b`, when there is one.
fn translation(a: &Solid, b: &Solid) -> Option<[f64; 3]> {
    if a.indices != b.indices || a.positions.len() != b.positions.len() || a.positions.is_empty() {
        return None;
    }
    let d = |i: usize| -> [f64; 3] { std::array::from_fn(|k| f64::from(b.positions[i][k]) - f64::from(a.positions[i][k])) };
    let first = d(0);
    let tolerance = 1e-4 * (1.0 + first.iter().map(|v| v.abs()).fold(0.0, f64::max));
    (0..a.positions.len()).all(|i| d(i).iter().zip(&first).all(|(x, y)| (x - y).abs() <= tolerance)).then_some(first)
}

/// How far each vertex of `from` lies from the surface of `to`, mm: zero for a vertex `to` has
/// too, exactly. `None` when `to` has no surface to measure to.
fn distances(from: &Solid, to: &Solid) -> Option<Vec<f64>> {
    let key = |p: &[f32; 3]| p.map(|v| if v == 0.0 { 0 } else { v.to_bits() });
    let there: HashSet<[u32; 3]> = to.positions.iter().map(key).collect();
    let points: Vec<Point<f64>> = to.positions.iter().map(|p| Point::new(p[0].into(), p[1].into(), p[2].into())).collect();
    let triangles: Vec<[u32; 3]> = to.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
    let mesh = TriMesh::new(points, triangles).ok()?;
    let mut out = vec![0.0; from.positions.len()];
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    let chunk = from.positions.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (slots, positions) in out.chunks_mut(chunk).zip(from.positions.chunks(chunk)) {
            let (mesh, there) = (&mesh, &there);
            s.spawn(move || {
                for (slot, p) in slots.iter_mut().zip(positions) {
                    if !there.contains(&key(p)) {
                        *slot = mesh.distance_to_local_point(&Point::new(p[0].into(), p[1].into(), p[2].into()), false);
                    }
                }
            });
        }
    });
    Some(out)
}

/// A changed solid measured, and the pieces the compare scene draws it with.
fn changed(before: &Solid, after: &Solid, options: &Options) -> Result<(SolidChange, Vec<Solid>)> {
    let mut change = SolidChange {
        name: after.name.clone(),
        change: Change::Changed,
        closed: false,
        added_mm3: None,
        removed_mm3: None,
        moved_mm: None,
        moved_by: translation(before, after),
        size_before: size_of(before.bounds()),
        size_after: size_of(after.bounds()),
    };
    let (forward, back) = std::thread::scope(|s| {
        let back = s.spawn(|| distances(before, after));
        (distances(after, before), back.join().ok().flatten())
    });
    let far = |d: &Option<Vec<f64>>| d.as_ref().map(|d| d.iter().copied().fold(0.0, f64::max));
    change.moved_mm = match (far(&forward), far(&back)) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    let mut pieces = Vec::new();
    let color = after.color.unwrap_or(options.base);
    if let (Some(a), Some(b)) = (closed(after), closed(before)) {
        change.closed = true;
        let ((kept, added), removed) = std::thread::scope(|s| {
            let removed = s.spawn(|| {
                let removed = b.difference(&a);
                removed.num_tri();
                removed
            });
            let split = a.split(&b);
            (split, removed.join().unwrap_or_else(|_| b.difference(&a)))
        });
        change.added_mm3 = Some(added.volume().max(0.0));
        change.removed_mm3 = Some(removed.volume().max(0.0));
        for (prefix, piece) in [(KEPT, &kept), (ADDED, &added), (REMOVED, &removed)] {
            if piece.num_tri() > 0 {
                let mut solid = piece_solid(format!("{prefix}{}", after.name), piece)?;
                solid.color = Some(color);
                pieces.push(solid);
            }
        }
    } else {
        let reach = change.moved_mm.unwrap_or(0.0);
        let shade = |d: f64| ((d - SAME_MM) / (reach * 0.2).max(SAME_MM * 10.0)).clamp(0.0, 1.0) as f32;
        let tint = |hex: u32| {
            let c = srgb_linear(hex);
            [c[0] as f32, c[1] as f32, c[2] as f32]
        };
        let mut kept = after.clone();
        kept.name = format!("{KEPT}{}", after.name);
        let (plain, added) = (color.map(|v| v as f32), tint(colors::ADDED));
        kept.colors = Some(match &forward {
            Some(d) => d.iter().map(|&d| mix(plain, added, shade(d))).collect(),
            None => vec![added; after.positions.len()],
        });
        kept.color = Some([1.0; 3]);
        pieces.push(kept);
        let far_from_after = |t: &[u32]| match &back {
            Some(d) => t.iter().any(|&v| d[v as usize] > SAME_MM),
            None => true,
        };
        let lost: Vec<u32> = before.indices.chunks_exact(3).filter(|t| far_from_after(t)).flatten().copied().collect();
        if !lost.is_empty() {
            let mut removed = normals::solid(format!("{REMOVED}{}", after.name), before.positions.clone(), lost);
            removed.color = Some(srgb_linear(colors::REMOVED));
            pieces.push(removed);
        }
    }
    Ok((change, pieces))
}

/// A boolean's result as a solid, with the normals its vertices carried; a face taken from the
/// solid subtracted faces the other way, so its normals are turned to match.
fn piece_solid(name: String, piece: &Manifold) -> Result<Solid> {
    let (vertices, stride, indices) = piece.to_mesh_f32();
    ensure!(stride >= 6, "the boolean engine gave a mesh of {stride} numbers a vertex, not 6");
    let positions: Vec<[f32; 3]> = vertices.chunks_exact(stride).map(|v| [v[0], v[1], v[2]]).collect();
    let mut normals: Vec<[f32; 3]> = vertices.chunks_exact(stride).map(|v| [v[3], v[4], v[5]]).collect();
    let mut turned = vec![false; positions.len()];
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|k| positions[t[k] as usize]);
        let (u, w) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let face = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
        for &v in t {
            let n = normals[v as usize];
            if face[0] * n[0] + face[1] * n[1] + face[2] * n[2] < 0.0 {
                turned[v as usize] = true;
            }
        }
    }
    for (n, turned) in normals.iter_mut().zip(turned) {
        if turned {
            *n = n.map(|c| -c);
        }
    }
    Ok(Solid { name, positions, normals, indices, ..Solid::default() })
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
}

/// `0xRRGGBB` in sRGB as linear RGB.
pub fn srgb_linear(hex: u32) -> [f64; 3] {
    [(hex >> 16) & 0xff, (hex >> 8) & 0xff, hex & 0xff].map(|c| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    })
}

/// A length as a person reads it: up to two decimals, no trailing zeros.
pub fn mm(value: f64) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

/// A volume as a person reads it: one decimal, thousands grouped.
pub fn mm3(value: f64) -> String {
    let text = format!("{:.1}", value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, "0"));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{}{grouped}.{fraction} mm³", if value < 0.0 { "-" } else { "" })
}

/// A box's size as `a × b × c mm`.
pub fn size(size: [f64; 3]) -> String {
    format!("{} × {} × {} mm", mm(size[0]), mm(size[1]), mm(size[2]))
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn words(s: &Summary) -> String {
    if s.changed + s.added + s.removed == 0 {
        return "Nothing changed: every solid is the same.".into();
    }
    let mut what = Vec::new();
    if s.changed > 0 {
        what.push(format!("{} changed", count(s.changed, "solid")));
    }
    if s.added > 0 {
        what.push(format!("{} added", if what.is_empty() { count(s.added, "solid") } else { s.added.to_string() }));
    }
    if s.removed > 0 {
        what.push(format!("{} removed", if what.is_empty() { count(s.removed, "solid") } else { s.removed.to_string() }));
    }
    let mut out = what.join(", ");
    match (s.added_mm3, s.removed_mm3) {
        (Some(a), Some(r)) => out.push_str(&format!(": {} added, {} removed.", mm3(a), mm3(r))),
        _ => out.push_str(": the volume could not be measured, because a surface is open."),
    }
    let moved: Vec<&SolidChange> = s.solids.iter().filter(|c| c.moved_by.is_some()).collect();
    if let [one] = moved.as_slice()
        && s.changed == 1
    {
        let by = one.moved_by.unwrap_or_default();
        out.push_str(&format!(" {} moved {} mm without changing shape.", one.name, mm((by[0] * by[0] + by[1] * by[1] + by[2] * by[2]).sqrt())));
    } else if s.moved_mm > 0.0 {
        out.push_str(&format!(" Surfaces moved up to {} mm.", mm(s.moved_mm)));
    }
    match (s.size_before, s.size_after) {
        (Some(b), Some(a)) if b.iter().zip(&a).all(|(x, y)| (x - y).abs() < 0.005) => out.push_str(&format!(" Size {}, as before.", size(a))),
        (Some(b), Some(a)) => out.push_str(&format!(" Size {}, was {}.", size(a), size(b))),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests;
