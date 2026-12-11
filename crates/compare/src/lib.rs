//! What changed between two versions of a model, solid by solid.
//!
//! Solids are matched by name. A solid whose triangles are the same in both versions is the same
//! and nothing is computed for it. Any other is measured by how far each version's surface
//! stands from the other's, against what tessellation explains there ([`measure`]): one whose
//! surfaces nowhere stand further apart than their facets explain was re-meshed, its shape
//! unchanged. One that changed and is closed in both versions has its volume added and removed
//! measured with the boolean engine, stated only as finely as the two meshes allow.
//!
//! [`compare`] and [`compare_files`] answer the [`Summary`] and the compare scene a stage draws:
//! every solid of the current version, the earlier version of each solid that changed shape,
//! was re-meshed or was removed as `was:<name>`, and for each solid that changed shape the
//! current version tinted where it changed as `tinted:<name>` and the earlier surface that stood
//! outside the current one as `removed:<name>`. No geometry is made that neither version has.

mod measure;
mod writer;

pub use measure::FLOOR_MM;

use anyhow::{Result, bail};
use bomcad_manifold::{Manifold, MeshGL64};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use measure::{Measured, Surface};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

/// The colours of a comparison (`app/DESIGN.md`, "Colour and type"), as `0xRRGGBB` in sRGB:
/// blue for what was added, orange for what was removed, told apart by more than red against
/// green.
pub mod colors {
    pub const ADDED: u32 = 0x38bdf8;
    pub const REMOVED: u32 = 0xfb7c45;
}

/// The earlier version of a solid in the compare scene.
pub const WAS: &str = "was:";
/// The current version of a solid that changed shape, tinted where it changed.
pub const TINTED: &str = "tinted:";
/// The earlier surface of a solid that changed shape, where it stood outside the current one.
pub const REMOVED: &str = "removed:";

/// Changes the compare scene and summary; one made by another version is made again.
pub const VERSION: u32 = 7;

/// What happened to one solid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Same,
    /// Its triangles differ, but its shape does not beyond what the facets explain.
    Remeshed,
    /// Moved whole, its shape unchanged.
    Moved,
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
    /// Volume the current version has that the earlier did not, mm³, rounded to `precision_mm3`;
    /// `None` when it is less than that, when the shape did not change, or when not measurable.
    pub added_mm3: Option<f64>,
    pub removed_mm3: Option<f64>,
    /// The volume the two meshes' facets can enclose between them: what a volume is rounded to.
    pub precision_mm3: Option<f64>,
    /// The farthest a surface moved beyond what tessellation explains, mm.
    pub moved_mm: Option<f64>,
    /// The farthest any point of one mesh lies from the other, mm.
    pub mesh_mm: Option<f64>,
    /// The whole solid moved by this translation without changing shape, mm.
    pub moved_by: Option<[f64; 3]>,
    pub size_before: Option<[f64; 3]>,
    pub size_after: Option<[f64; 3]>,
    /// Too many triangles for its volumes to be measured ([`MEASURED_TRIANGLES`]).
    #[serde(default)]
    pub large: bool,
}

/// The most triangles a changed solid may have, in its two versions together, for its volumes
/// added and removed to be measured: past it the boolean engine takes seconds and gigabytes.
pub const MEASURED_TRIANGLES: usize = 400_000;

/// What changed between two versions, in numbers and in words.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Summary {
    pub same: usize,
    pub remeshed: usize,
    #[serde(default)]
    pub moved: usize,
    pub changed: usize,
    pub added: usize,
    pub removed: usize,
    /// Whether the model is not what it was beyond re-meshing: a solid changed shape, moved, was
    /// added or was removed.
    pub shape_changed: bool,
    /// Every solid that is not the same: the current version's in its order, then the removed.
    pub solids: Vec<SolidChange>,
    /// Totals over the solids that changed shape, were added or were removed, as the solids
    /// state them; `None` when any of them is open.
    pub added_mm3: Option<f64>,
    pub removed_mm3: Option<f64>,
    pub precision_mm3: f64,
    /// The farthest a surface moved beyond what tessellation explains, mm.
    pub moved_mm: f64,
    /// The farthest any point of one mesh lies from the other, mm.
    pub mesh_mm: f64,
    /// The size of everything, before and after, mm.
    pub size_before: Option<[f64; 3]>,
    pub size_after: Option<[f64; 3]>,
    /// The summary as one or two sentences.
    pub words: String,
}

impl Summary {
    pub fn names(&self, change: Change) -> Vec<String> {
        self.solids.iter().filter(|s| s.change == change).map(|s| s.name.clone()).collect()
    }
}

/// A comparison made in memory: what changed, and the scene a stage draws it from.
pub struct Comparison {
    pub summary: Summary,
    pub scene: Scene,
    /// How many solids were measured (those whose triangles differ), and how long it took, ms.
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

/// Where solids are read from: a scene in memory, or a file a solid at a time.
trait Source {
    fn names(&self) -> Result<Vec<String>>;
    fn read(&self, i: usize) -> Result<Solid>;
}

impl Source for Scene {
    fn names(&self) -> Result<Vec<String>> {
        Ok(self.solids.iter().map(|s| s.name.clone()).collect())
    }
    fn read(&self, i: usize) -> Result<Solid> {
        Ok(self.solids[i].clone())
    }
}

impl Source for bomcad_io::Stream {
    fn names(&self) -> Result<Vec<String>> {
        Ok(self.outline()?.names)
    }
    fn read(&self, i: usize) -> Result<Solid> {
        bomcad_io::Stream::read(self, i)
    }
}

/// The union of two boxes.
fn grow(b: &mut Option<[[f64; 3]; 2]>, by: Option<[[f64; 3]; 2]>) {
    if let Some([lo, hi]) = by {
        *b = Some(match *b {
            None => [lo, hi],
            Some([a, c]) => [std::array::from_fn(|k| a[k].min(lo[k])), std::array::from_fn(|k| c[k].max(hi[k]))],
        });
    }
}

fn size_of(bounds: Option<[[f64; 3]; 2]>) -> Option<[f64; 3]> {
    bounds.map(|[lo, hi]| std::array::from_fn(|k| hi[k] - lo[k]))
}

/// Compares `before` with `after`, handing each solid of the compare scene to `put` as it is
/// made and telling `progress` how many solids are done of how many; `progress` answering false
/// stops the comparison.
fn run(
    before: &dyn Source,
    after: &dyn Source,
    options: &Options,
    identical: bool,
    put: &mut dyn FnMut(Solid) -> Result<()>,
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<(Summary, usize)> {
    let earlier_names = before.names()?;
    let later_names = after.names()?;
    let mut earlier: HashMap<&str, usize> = earlier_names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let removed: Vec<usize> = {
        let later: std::collections::HashSet<&str> = later_names.iter().map(String::as_str).collect();
        (0..earlier_names.len()).filter(|&i| !later.contains(earlier_names[i].as_str())).collect()
    };
    let total = later_names.len() + removed.len();
    let mut summary = Summary {
        same: 0,
        remeshed: 0,
        moved: 0,
        changed: 0,
        added: 0,
        removed: 0,
        shape_changed: false,
        solids: Vec::new(),
        added_mm3: Some(0.0),
        removed_mm3: Some(0.0),
        precision_mm3: 0.0,
        moved_mm: 0.0,
        mesh_mm: 0.0,
        size_before: None,
        size_after: None,
        words: String::new(),
    };
    let (mut box_before, mut box_after) = (None, None);
    let mut computed = 0;
    for (n, name) in later_names.iter().enumerate() {
        if !progress(n, total) {
            bail!("the comparison was stopped");
        }
        let solid = after.read(n)?;
        grow(&mut box_after, solid.bounds());
        match earlier.remove(name.as_str()) {
            None => {
                summary.added += 1;
                summary.solids.push(whole(&solid, Change::Added));
                put(solid)?;
            }
            Some(_) if identical => {
                summary.same += 1;
                grow(&mut box_before, solid.bounds());
                put(solid)?;
            }
            Some(i) => {
                let old = before.read(i)?;
                grow(&mut box_before, old.bounds());
                if old.indices == solid.indices && old.positions == solid.positions {
                    summary.same += 1;
                    put(solid)?;
                    continue;
                }
                computed += 1;
                let (change, made) = pair(&old, &solid, options)?;
                match change.change {
                    Change::Remeshed => summary.remeshed += 1,
                    Change::Moved => summary.moved += 1,
                    _ => summary.changed += 1,
                }
                summary.solids.push(change);
                put(solid)?;
                for piece in made {
                    put(piece)?;
                }
            }
        }
    }
    for (k, i) in removed.into_iter().enumerate() {
        if !progress(later_names.len() + k, total) {
            bail!("the comparison was stopped");
        }
        let mut old = before.read(i)?;
        grow(&mut box_before, old.bounds());
        summary.removed += 1;
        summary.solids.push(whole(&old, Change::Removed));
        old.name = format!("{WAS}{}", old.name);
        put(old)?;
    }
    progress(total, total);
    summary.size_before = size_of(box_before);
    summary.size_after = size_of(box_after);
    for s in summary.solids.iter().filter(|s| !matches!(s.change, Change::Remeshed | Change::Moved)) {
        let measured = s.closed && !s.large;
        summary.added_mm3 = summary.added_mm3.zip(if measured { Some(s.added_mm3.unwrap_or(0.0)) } else { None }).map(|(a, b)| a + b);
        summary.removed_mm3 = summary.removed_mm3.zip(if measured { Some(s.removed_mm3.unwrap_or(0.0)) } else { None }).map(|(a, b)| a + b);
        summary.precision_mm3 += s.precision_mm3.unwrap_or(0.0);
        summary.moved_mm = summary.moved_mm.max(s.moved_mm.unwrap_or(0.0));
    }
    summary.mesh_mm = summary.solids.iter().filter_map(|s| s.mesh_mm).fold(0.0, f64::max);
    summary.shape_changed = summary.changed + summary.moved + summary.added + summary.removed > 0;
    summary.words = words(&summary);
    Ok((summary, computed))
}

/// Compares `before` with `after`, in memory.
pub fn compare(before: &Scene, after: &Scene, options: &Options) -> Result<Comparison> {
    let started = Instant::now();
    let mut solids = Vec::new();
    let identical = before.digest == after.digest && !before.digest.is_empty();
    let (summary, computed) = run(before, after, options, identical, &mut |s| {
        solids.push(s);
        Ok(())
    }, &mut |_, _| true)?;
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

/// What [`compare_files`] made.
pub struct Outcome {
    pub summary: Summary,
    pub computed: usize,
}

/// Compares the flat scene file `before` with the model file `after` (read with
/// `after_options`), a solid at a time, writing the compare scene to `out`: no more than one
/// solid of each version is held at once. `progress` hears how many solids are done of how many
/// and stops the comparison by answering false.
pub fn compare_files(
    before: &Path,
    after: &Path,
    after_options: &bomcad_io::LoadOptions,
    out: &Path,
    options: &Options,
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Outcome> {
    let earlier = bomcad_io::stream(before, &Default::default())?;
    let later = bomcad_io::stream(after, after_options)?;
    let mut writer = writer::Writer::new(out)?;
    let made = run(&earlier, &later, options, false, &mut |s| writer.put(&s), progress);
    let (summary, computed) = match made {
        Ok(made) => made,
        Err(e) => {
            let _ = std::fs::remove_file(out.with_extension("arrays"));
            return Err(e);
        }
    };
    let mut meta = Map::new();
    meta.insert("compare".into(), json!({ "version": VERSION, "before": earlier.digest(), "after": later.digest() }));
    writer.finish(meta)?;
    Ok(Outcome { summary, computed })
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
        precision_mm3: None,
        moved_mm: None,
        mesh_mm: None,
        moved_by: None,
        size_before: if change == Change::Removed { size } else { None },
        size_after: if change == Change::Added { size } else { None },
        large: false,
    }
}

/// The closed solid of a mesh, its seams joined, or `None` when the surface does not close.
fn closed(solid: &Solid) -> Option<Manifold> {
    if solid.indices.is_empty() {
        return None;
    }
    let vertices: Vec<f64> = solid.positions.iter().flatten().map(|&v| f64::from(v)).collect();
    let indices: Vec<u64> = solid.indices.iter().map(|&i| u64::from(i)).collect();
    let gl = MeshGL64::new(&vertices, 3, &indices).ok()?;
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

/// `value` to the precision `precision` allows: rounded to the power of ten at or below it, at
/// least a tenth of a mm³; `None` when it is less than the precision.
pub fn to_precision(value: f64, precision: f64) -> Option<f64> {
    if value < precision {
        return None;
    }
    let step = if precision <= 0.1 { 0.1 } else { 10f64.powf(precision.log10().floor()) };
    Some((value / step).round() * step)
}

/// A changed solid measured, and the pieces the compare scene draws it with.
fn pair(before: &Solid, after: &Solid, options: &Options) -> Result<(SolidChange, Vec<Solid>)> {
    let mut was = before.clone();
    was.name = format!("{WAS}{}", after.name);
    if let Some(by) = translation(before, after) {
        let far = (by[0] * by[0] + by[1] * by[1] + by[2] * by[2]).sqrt();
        if far > FLOOR_MM {
            let moved = SolidChange {
                name: after.name.clone(),
                change: Change::Moved,
                closed: false,
                added_mm3: None,
                removed_mm3: None,
                precision_mm3: None,
                moved_mm: Some(far),
                mesh_mm: Some(far),
                moved_by: Some(by),
                size_before: size_of(before.bounds()),
                size_after: size_of(after.bounds()),
                large: false,
            };
            return Ok((moved, vec![was]));
        }
    }
    let (earlier, later) = std::thread::scope(|s| {
        let earlier = s.spawn(|| Surface::new(before));
        (earlier.join(), Surface::new(after))
    });
    let earlier = earlier.map_err(|_| anyhow::anyhow!("measuring {} failed", before.name))?;
    let (forward, back) = std::thread::scope(|s| {
        let back = s.spawn(|| measure::measure(&earlier, &later));
        (measure::measure(&later, &earlier), back.join())
    });
    let back = back.map_err(|_| anyhow::anyhow!("measuring {} failed", before.name))?;
    let (mesh_a, moved_a) = forward.reach();
    let (mesh_b, moved_b) = back.reach();
    let mut change = SolidChange {
        name: after.name.clone(),
        change: Change::Remeshed,
        closed: false,
        added_mm3: None,
        removed_mm3: None,
        precision_mm3: None,
        moved_mm: None,
        mesh_mm: Some(mesh_a.max(mesh_b)),
        moved_by: translation(before, after),
        size_before: size_of(before.bounds()),
        size_after: size_of(after.bounds()),
        large: false,
    };
    if !forward.changed() && !back.changed() {
        change.closed = true;
        return Ok((change, vec![was]));
    }
    let mut pieces = vec![was, tinted(after, &later, &earlier, &forward, options)];
    pieces.extend(stood_out(before, &earlier, &later, &back, &after.name));
    change.change = Change::Changed;
    change.moved_mm = Some(moved_a.max(moved_b));
    let precision = earlier.enclosed() + later.enclosed();
    change.closed = earlier.closes() && later.closes();
    if change.closed {
        change.precision_mm3 = Some(precision);
    }
    let measurable = later.changed_volume(&forward) + earlier.changed_volume(&back) >= precision;
    change.large = (before.indices.len() + after.indices.len()) / 3 > MEASURED_TRIANGLES;
    let measurable = measurable && !change.large;
    if let (true, true, Some(a), Some(b)) = (change.closed, measurable, closed(after), closed(before)) {
        let (added, removed) = std::thread::scope(|s| {
            let removed = s.spawn(|| b.difference(&a).volume());
            (a.difference(&b).volume(), removed.join().unwrap_or(0.0))
        });
        change.added_mm3 = to_precision(added.max(0.0), precision);
        change.removed_mm3 = to_precision(removed.max(0.0), precision);
    }
    Ok((change, pieces))
}

/// Linear RGB as a vertex colour.
fn rgb(c: [f64; 3]) -> [f32; 3] {
    c.map(|v| v as f32)
}

/// How deep a triangle a change crosses is split.
const SPLITS: u32 = 4;

/// A corner of a triangle being drawn: where it is, how it is shaded, and how it stands.
#[derive(Clone, Copy)]
struct Corner {
    p: [f64; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [f32; 3],
    stand: measure::Stand,
}

impl Corner {
    fn of(solid: &Solid, v: usize, color: [f32; 3], stand: measure::Stand) -> Corner {
        Corner {
            p: solid.positions[v].map(f64::from),
            normal: solid.normals[v],
            uv: solid.uv.as_ref().map_or([0.0; 2], |u| u[v]),
            color,
            stand,
        }
    }

    /// Halfway to `other`, measured against `to`.
    fn toward(&self, other: &Corner, to: &Surface, own: f64) -> Corner {
        let half = |a: f32, b: f32| (a + b) / 2.0;
        let n: [f32; 3] = std::array::from_fn(|k| half(self.normal[k], other.normal[k]));
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
        let p = std::array::from_fn(|k| (self.p[k] + other.p[k]) / 2.0);
        Corner {
            p,
            normal: n.map(|c| c / l),
            uv: std::array::from_fn(|k| half(self.uv[k], other.uv[k])),
            color: std::array::from_fn(|k| half(self.color[k], other.color[k])),
            stand: to.stand(p, own),
        }
    }
}

fn changed_alike(c: &[&Corner; 3]) -> bool {
    c.iter().all(|k| k.stand.changed && (k.stand.distance > 0.0) == (c[0].stand.distance > 0.0))
}

/// A solid's triangles refined where a change crosses them: each triangle there split into four,
/// level by level, and each neighbour with a corner on one of its edges split too (in two, when
/// only one edge is), so the surface stays whole, with no corner left on another's edge.
struct Refined {
    corners: Vec<Corner>,
    /// Each triangle's corners, and the triangle of the solid it came from.
    triangles: Vec<([u32; 3], usize)>,
}

fn refine(solid: &Solid, from: &Surface, to: &Surface, measured: &Measured, color: &dyn Fn(usize) -> [f32; 3]) -> Refined {
    let mut corners: Vec<Corner> = (0..solid.positions.len()).map(|v| Corner::of(solid, v, color(v), measured.vertex[v])).collect();
    let mut triangles: Vec<([u32; 3], usize)> = (0..solid.indices.len() / 3).map(|t| ([0, 1, 2].map(|k| solid.indices[t * 3 + k]), t)).collect();
    let mut candidates: Vec<usize> = (0..triangles.len()).filter(|&t| measured.samples(solid, t).iter().any(|s| s.changed)).collect();
    let edge = |a: u32, b: u32| (a.min(b), a.max(b));
    let edges_of = |c: &[u32; 3]| [edge(c[0], c[1]), edge(c[1], c[2]), edge(c[2], c[0])];
    for level in 0..SPLITS {
        let wanted: Vec<bool> = parallel(&candidates, |&t| {
            let (c, source) = &triangles[t];
            let k = c.map(|v| &corners[v as usize]);
            let longest = (0..3).map(|j| measure::len(measure::sub(k[(j + 1) % 3].p, k[j].p))).fold(0.0, f64::max);
            if longest <= from.fine || changed_alike(&k) {
                return false;
            }
            if level == 0 || k.iter().any(|c| c.stand.changed) {
                return true;
            }
            let centre = std::array::from_fn(|a| (k[0].p[a] + k[1].p[a] + k[2].p[a]) / 3.0);
            to.stand(centre, from.chord[*source]).changed
        });
        let mut marked = vec![false; triangles.len()];
        let mut work: Vec<usize> = candidates.iter().zip(&wanted).filter(|(_, w)| **w).map(|(t, _)| *t).collect();
        if work.is_empty() {
            break;
        }
        let mut beside: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (t, (c, _)) in triangles.iter().enumerate() {
            for e in edges_of(c) {
                beside.entry(e).or_default().push(t);
            }
        }
        let mut split: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
        while let Some(t) = work.pop() {
            if std::mem::replace(&mut marked[t], true) {
                continue;
            }
            for e in edges_of(&triangles[t].0) {
                if split.insert(e) {
                    for &u in &beside[&e] {
                        if !marked[u] && edges_of(&triangles[u].0).iter().filter(|e| split.contains(e)).count() >= 2 {
                            work.push(u);
                        }
                    }
                }
            }
        }
        let mut order: Vec<(u32, u32)> = split.iter().copied().collect();
        order.sort_unstable();
        let made: Vec<Corner> = parallel(&order, |&(a, b)| {
            let source = beside[&(a, b)].iter().map(|&t| triangles[t].1).next().unwrap_or(0);
            corners[a as usize].toward(&corners[b as usize], to, from.chord[source])
        });
        let first = corners.len() as u32;
        let middle: HashMap<(u32, u32), u32> = order.iter().enumerate().map(|(n, e)| (*e, first + n as u32)).collect();
        corners.extend(made);
        let mut next = Vec::with_capacity(triangles.len() + split.len() * 2);
        let mut next_candidates = Vec::new();
        for (t, (c, source)) in triangles.iter().enumerate() {
            let mid = |a: u32, b: u32| middle[&edge(a, b)];
            if marked[t] {
                let [a, b, d] = *c;
                let (ab, bd, da) = (mid(a, b), mid(b, d), mid(d, a));
                for piece in [[a, ab, da], [ab, b, bd], [da, bd, d], [ab, bd, da]] {
                    next_candidates.push(next.len());
                    next.push((piece, *source));
                }
                continue;
            }
            match (0..3).find(|&k| split.contains(&edge(c[k], c[(k + 1) % 3]))) {
                Some(k) => {
                    let (a, b, d) = (c[k], c[(k + 1) % 3], c[(k + 2) % 3]);
                    let m = mid(a, b);
                    next.push(([a, m, d], *source));
                    next.push(([m, b, d], *source));
                }
                None => next.push((*c, *source)),
            }
        }
        triangles = next;
        candidates = next_candidates;
    }
    Refined { corners, triangles }
}

/// `f` of each item, on a few threads, in order.
fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    let chunk = items.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let parts: Vec<_> = items.chunks(chunk).map(|part| s.spawn(|| part.iter().map(&f).collect::<Vec<R>>())).collect();
        parts.into_iter().flat_map(|p| p.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    })
}

/// The current version of a solid, tinted where it stands apart from the earlier one: blue where
/// it stands outside (added), orange where inside (removed). Where a change crosses a triangle,
/// the triangle is refined, so the change's edge is drawn where it lies.
fn tinted(after: &Solid, later: &Surface, earlier: &Surface, forward: &Measured, options: &Options) -> Solid {
    let base = rgb(after.color.unwrap_or(options.base));
    let (added, removed) = (rgb(srgb_linear(colors::ADDED)), rgb(srgb_linear(colors::REMOVED)));
    let own = |v: usize| after.colors.as_ref().map_or(base, |c| c[v]);
    let mut refined = refine(after, later, earlier, forward, &own);
    for c in &mut refined.corners {
        if c.stand.changed {
            c.color = if c.stand.distance > 0.0 { added } else { removed };
        }
    }
    let face = |t: usize| after.face_of(t as u32).unwrap_or(0) as u32;
    if !after.faces.is_empty() {
        refined.triangles.sort_by_key(|(_, t)| face(*t));
    }
    // A vertex colour multiplies the solid's own, which its feature edges are drawn in.
    let over = |c: [f32; 3]| std::array::from_fn(|k| c[k] / base[k].max(1e-3));
    let mut out = Solid {
        name: format!("{TINTED}{}", after.name),
        color: Some(base.map(f64::from)),
        positions: refined.corners.iter().map(|c| c.p.map(|v| v as f32)).collect(),
        normals: refined.corners.iter().map(|c| c.normal).collect(),
        colors: Some(refined.corners.iter().map(|c| over(c.color)).collect()),
        uv: after.uv.as_ref().map(|_| refined.corners.iter().map(|c| c.uv).collect()),
        indices: refined.triangles.iter().flat_map(|(c, _)| *c).collect(),
        ..Solid::default()
    };
    if !after.faces.is_empty() {
        let mut start = 0u32;
        for (n, (_, t)) in refined.triangles.iter().enumerate() {
            let last = n + 1 == refined.triangles.len() || face(refined.triangles[n + 1].1) != face(*t);
            if last {
                out.faces.push([start, n as u32]);
                start = n as u32 + 1;
            }
        }
    }
    out
}

/// The earlier surface where it stood outside the current one by more than tessellation
/// explains: what was removed, as it was.
fn stood_out(before: &Solid, earlier: &Surface, later: &Surface, back: &Measured, name: &str) -> Option<Solid> {
    let outside = |s: &measure::Stand| s.changed && s.distance > 0.0;
    if !(0..before.indices.len() / 3).any(|t| back.samples(before, t).iter().any(outside)) {
        return None;
    }
    let refined = refine(before, earlier, later, back, &|_| [1.0; 3]);
    let mut out = Solid { name: format!("{REMOVED}{name}"), color: Some(srgb_linear(colors::REMOVED)), ..Solid::default() };
    let mut kept: HashMap<u32, u32> = HashMap::new();
    for (c, _) in &refined.triangles {
        if c.iter().filter(|&&v| outside(&refined.corners[v as usize].stand)).count() < 2 {
            continue;
        }
        for &v in c {
            let at = *kept.entry(v).or_insert_with(|| {
                let corner = &refined.corners[v as usize];
                out.positions.push(corner.p.map(|x| x as f32));
                out.normals.push(corner.normal);
                (out.positions.len() - 1) as u32
            });
            out.indices.push(at);
        }
    }
    (!out.indices.is_empty()).then_some(out)
}

/// `0xRRGGBB` in sRGB as linear RGB.
pub fn srgb_linear(hex: u32) -> [f64; 3] {
    [(hex >> 16) & 0xff, (hex >> 8) & 0xff, hex & 0xff].map(|c| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    })
}

/// A length as a person reads it: up to three decimals, no trailing zeros.
pub fn mm(value: f64) -> String {
    let text = format!("{value:.3}");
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

/// A volume as the precision allows: the figure, or that it is too small to measure from these
/// meshes.
pub fn volume(value: f64, precision: f64) -> String {
    match to_precision(value, precision) {
        Some(v) => mm3(v),
        None if value <= 0.0 && precision <= 0.1 => mm3(0.0),
        None => "too small to measure from these meshes".into(),
    }
}

fn words(s: &Summary) -> String {
    let remeshed = if s.remeshed == 1 { "1 solid was re-meshed".to_owned() } else { format!("{} solids were re-meshed", s.remeshed) };
    if !s.shape_changed {
        return if s.remeshed == 0 {
            "Nothing changed: every solid is the same.".into()
        } else {
            format!(
                "The file was re-meshed: the shape is unchanged. {} and the two meshes differ by at most {} mm, within what their facets explain.",
                remeshed,
                mm(s.mesh_mm)
            )
        };
    }
    let named = |change: Change| {
        let names = s.names(change);
        if names.len() <= 4 { format!(" ({})", names.join(", ")) } else { String::new() }
    };
    let mut what = Vec::new();
    for (n, change, said) in [(s.changed, Change::Changed, "changed shape"), (s.moved, Change::Moved, "moved"), (s.added, Change::Added, "added"), (s.removed, Change::Removed, "removed")] {
        if n > 0 {
            let counted = if what.is_empty() { count(n, "solid") } else { n.to_string() };
            what.push(format!("{counted} {said}{}", named(change)));
        }
    }
    let mut out = what.join(", ");
    let moved_alone = s.changed + s.added + s.removed == 0 && s.moved > 4;
    if moved_alone {
        out.clear();
    } else if s.changed + s.added + s.removed == 0 {
        out.push('.');
    } else {
        match (s.added_mm3, s.removed_mm3) {
            (Some(a), Some(r)) => match (to_precision(a, s.precision_mm3), to_precision(r, s.precision_mm3)) {
                (None, None) if s.precision_mm3 > 0.1 => out.push_str(": the volume added and removed is too small to measure from these meshes."),
                _ => out.push_str(&format!(": {} added, {} removed.", volume(a, s.precision_mm3), volume(r, s.precision_mm3))),
            },
            _ if s.solids.iter().any(|c| c.large && c.closed) => out.push_str(&format!(
                ": the volume was not measured, because a solid that changed has more than {} triangles.",
                MEASURED_TRIANGLES.to_string().as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap_or_default()).collect::<Vec<_>>().join(",")
            )),
            _ => out.push_str(": the volume could not be measured, because a surface is open."),
        }
        if s.moved_mm > 0.0 {
            out.push_str(&format!(" Surfaces moved up to {} mm.", mm(s.moved_mm)));
        }
    }
    let moved: Vec<&SolidChange> = s.solids.iter().filter(|c| c.change == Change::Moved).collect();
    let far = |c: &SolidChange| mm(c.moved_mm.unwrap_or(0.0));
    if !moved.is_empty() && moved.len() <= 4 {
        let alike = moved.iter().all(|c| far(c) == far(moved[0]));
        let names: Vec<&str> = moved.iter().map(|c| c.name.as_str()).collect();
        let list = match names.as_slice() {
            [one] => (*one).to_owned(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => String::new(),
        };
        if alike {
            out.push_str(&format!(" {list} moved {} mm without changing shape.", far(moved[0])));
        } else {
            let each: Vec<String> = moved.iter().map(|c| format!("{} {} mm", c.name, far(c))).collect();
            out.push_str(&format!(" Moved without changing shape: {}.", each.join(", ")));
        }
    } else if moved.len() > 4 {
        let most = moved.iter().filter_map(|c| c.moved_mm).fold(0.0, f64::max);
        out.push_str(&format!(" {} solids moved up to {} mm without changing shape.", moved.len(), mm(most)));
        if moved_alone {
            out = out.trim_start().to_owned();
        }
    }
    if s.remeshed > 0 {
        out.push_str(&format!(" {remeshed} without changing shape."));
    }
    match (s.size_before, s.size_after) {
        (Some(b), Some(a)) if b.iter().zip(&a).all(|(x, y)| (x - y).abs() < 0.0005) => out.push_str(&format!(" Size {}, as before.", size(a))),
        (Some(b), Some(a)) => out.push_str(&format!(" Size {}, was {}.", size(a), size(b))),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests;
