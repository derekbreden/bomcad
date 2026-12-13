//! Geometry questions over a scene: where, around, features, gap, overlap, move, section, ray.
//!
//! Lengths are millimetres and volumes cubic millimetres, in the scene's world frame (+Z up).
//! Every reply names the scene digest, so a measurement can never be mistaken for one of
//! another file. A value that could not be measured is `null` and its field is listed under
//! `unknown`; nothing is estimated in its place.
pub mod cnc_analysis;
pub mod geometry;
pub mod words;

pub use cnc_analysis::{
    AlloyKind, AlloyMassEstimate, BarStockProfile, DetectedHole, DetectedPocket, DisplayUnits,
    HoleKind, MM_PER_INCH, MM2_PER_IN2, MM3_PER_IN3, MeshMassProps, OrientedBoundingBox,
    RecommendedBarStock, SceneCncAnalysis, SolidCncAnalysis, StockAllowances, analyze_scene,
    analyze_solid, mesh_volume_and_area, minimum_volume_obb, recommend_bar_stock,
};

use anyhow::{Result, anyhow, ensure};
use bomcad_scene::Scene;
use geometry::Mesh;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

/// A scene with its collision meshes and closed solids, each built on first use and kept.
///
/// A prepared scene may hold only some solids of its file ([`Prepared::partial`]). Solids are
/// always named by their place in the file, so `#index` and every reply read the same either way.
pub struct Prepared {
    scene: Arc<Scene>,
    /// Every solid name of the file, in file order.
    names: Vec<String>,
    /// For each solid of the file, its place in `scene` when it was loaded.
    local: Vec<Option<usize>>,
    meshes: Vec<OnceLock<std::result::Result<Arc<Mesh>, String>>>,
    bounds: Vec<OnceLock<Option<[[f64; 3]; 2]>>>,
    features: Mutex<BTreeMap<(usize, String), Arc<Mesh>>>,
}

impl Prepared {
    /// A whole scene.
    pub fn new(scene: Arc<Scene>) -> Prepared {
        let names = scene.solids.iter().map(|s| s.name.clone()).collect();
        let local = (0..scene.solids.len()).map(Some).collect();
        Prepared::build(scene, names, local)
    }

    /// Some solids of a file: `scene.solids[k]` is solid `indices[k]` of the file, whose names
    /// are `names` in file order.
    pub fn partial(scene: Arc<Scene>, indices: &[usize], names: Vec<String>) -> Result<Prepared> {
        ensure!(
            indices.len() == scene.solids.len(),
            "{} solids were read for {} asked",
            scene.solids.len(),
            indices.len()
        );
        let mut local = vec![None; names.len()];
        for (k, &i) in indices.iter().enumerate() {
            ensure!(
                i < names.len(),
                "solid #{i} is outside the file's {} solids",
                names.len()
            );
            ensure!(
                names[i] == scene.solids[k].name,
                "solid #{i} read as {:?}, named {:?}",
                scene.solids[k].name,
                names[i]
            );
            local[i] = Some(k);
        }
        Ok(Prepared::build(scene, names, local))
    }

    fn build(scene: Arc<Scene>, names: Vec<String>, local: Vec<Option<usize>>) -> Prepared {
        let n = scene.solids.len();
        Prepared {
            scene,
            names,
            local,
            meshes: (0..n).map(|_| OnceLock::new()).collect(),
            bounds: (0..n).map(|_| OnceLock::new()).collect(),
            features: Mutex::new(BTreeMap::new()),
        }
    }

    /// The solids that were read: all of the file's, or some ([`Prepared::partial`]).
    pub fn scene(&self) -> &Arc<Scene> {
        &self.scene
    }

    /// Every solid name of the file, in file order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Whether every solid of the file was read.
    pub fn is_whole(&self) -> bool {
        self.scene.solids.len() == self.names.len()
    }

    fn require_whole(&self, what: &str) -> Result<()> {
        ensure!(
            self.is_whole(),
            "{what} needs every solid of the scene, and only some were read"
        );
        Ok(())
    }

    fn slot(&self, index: usize) -> Result<usize> {
        self.local
            .get(index)
            .copied()
            .flatten()
            .ok_or_else(|| anyhow!("solid #{index} was not read for this question"))
    }

    /// Solid `index` of the file.
    pub fn solid(&self, index: usize) -> Result<&bomcad_scene::Solid> {
        Ok(&self.scene.solids[self.slot(index)?])
    }

    /// Bytes held: the scene's arrays, plus every collision mesh and solid built so far. An
    /// estimate for cache accounting, not a measured process size.
    pub fn memory_estimate(&self) -> u64 {
        let arrays: u64 = self
            .scene
            .solids
            .iter()
            .map(|s| {
                (s.positions.len() * 12
                    + s.normals.len() * 12
                    + s.indices.len() * 4
                    + s.faces.len() * 8
                    + s.colors.as_ref().map_or(0, |c| c.len() * 12)
                    + s.uv.as_ref().map_or(0, |c| c.len() * 8)) as u64
            })
            .sum();
        let built = |mesh: &Mesh| {
            let (v, t) = (
                mesh.shape.vertices().len() as u64,
                mesh.shape.indices().len() as u64,
            );
            v * 72
                + t * 128
                + if mesh.solid_built() {
                    v * 48 + t * 96
                } else {
                    0
                }
        };
        let meshes: u64 = self
            .meshes
            .iter()
            .filter_map(|m| m.get())
            .filter_map(|m| m.as_ref().ok())
            .map(|m| built(m))
            .sum();
        let features: u64 = self
            .features
            .lock()
            .map(|f| f.values().map(|m| built(m)).sum())
            .unwrap_or(0);
        arrays + meshes + features
    }

    /// The collision mesh of solid `index` of the file.
    pub fn mesh(&self, index: usize) -> Result<Arc<Mesh>> {
        let local = self.slot(index)?;
        self.meshes[local]
            .get_or_init(|| {
                Mesh::of_solid(&self.scene, local, index)
                    .map(Arc::new)
                    .map_err(|e| format!("{e:#}"))
            })
            .clone()
            .map_err(|e| anyhow!(e))
    }

    /// Lowest and highest corner of solid `index` of the file, read from its positions.
    pub fn bounds(&self, index: usize) -> Option<[[f64; 3]; 2]> {
        let local = self.slot(index).ok()?;
        *self.bounds[local].get_or_init(|| self.scene.solids[local].bounds())
    }

    fn feature(&self, index: usize, id: &str) -> Result<Arc<Mesh>> {
        let local = self.slot(index)?;
        let solid = &self.scene.solids[local];
        let record = solid
            .features
            .iter()
            .find(|f| f["id"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(id)))
            .ok_or_else(|| {
                anyhow!(
                    "no feature {id:?} on {:?}; use bomcad features {:?} to list them",
                    solid.name,
                    solid.name
                )
            })?;
        let key = (index, record["id"].as_str().unwrap_or(id).to_owned());
        let mut held = self
            .features
            .lock()
            .map_err(|_| anyhow!("feature cache lock poisoned"))?;
        if let Some(mesh) = held.get(&key) {
            return Ok(mesh.clone());
        }
        let mesh = Arc::new(Mesh::of_feature(&self.scene, local, index, record)?);
        held.insert(key, mesh.clone());
        Ok(mesh)
    }

    /// Solids a selector matches; see [`matches`].
    pub fn matches(&self, selector: &str) -> Vec<usize> {
        matching(&self.names, selector)
    }

    /// The one solid a selector names; see [`one`].
    pub fn one(&self, selector: &str) -> Result<usize> {
        only(&self.names, selector)
    }

    /// The mesh a selector names: one solid, or `body::feature`.
    pub fn select(&self, selector: &str) -> Result<Arc<Mesh>> {
        match selector.split_once("::") {
            Some((body, feature)) => self.feature(self.one(body)?, feature),
            None => self.mesh(self.one(selector)?),
        }
    }
}

/// One question. `answer` replies to it.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    /// Names, bounds and sizes of the solids matching `pattern` (all when empty).
    Where {
        #[serde(default)]
        pattern: String,
    },
    /// Solids whose solid clearance to `part` is at most `within` mm.
    Around { part: String, within: f64 },
    /// Named construction features matching `pattern`.
    Features {
        #[serde(default)]
        pattern: String,
    },
    /// Surface distance, closest points and solid clearance between two solids.
    Gap { a: String, b: String },
    /// Intersection volume of two solids, containment included.
    Overlap { a: String, b: String },
    /// Which solids `part` would intersect after moving by `by` mm.
    Move {
        part: String,
        by: [f64; 3],
        #[serde(default)]
        against: Option<String>,
        #[serde(default = "move_min_volume")]
        min_volume: f64,
    },
    /// The crossing of `part` with the plane normal·point = offset.
    Section {
        part: String,
        normal: [f64; 3],
        offset: f64,
    },
    /// The nearest surface hit along a ray.
    Ray {
        #[serde(default)]
        part: Option<String>,
        origin: [f64; 3],
        direction: [f64; 3],
        #[serde(default = "ray_max")]
        max_distance: f64,
    },
    /// CNC machinability, volumetric, OBB, bar-stock sizing, hole/pocket, and alloy mass analysis.
    CncAnalysis {
        #[serde(default)]
        pattern: String,
        #[serde(default)]
        units: DisplayUnits,
        #[serde(default)]
        allowances: Option<StockAllowances>,
    },
}

fn ray_max() -> f64 {
    1e6
}

fn move_min_volume() -> f64 {
    geometry::CONTACT_RESIDUE_MM3
}

/// Solids a selector matches: all for an empty selector; `#n` for solid n; otherwise names equal
/// to it ignoring case, or when none is, names containing it.
pub fn matching<S: AsRef<str>>(names: &[S], selector: &str) -> Vec<usize> {
    if selector.is_empty() {
        return (0..names.len()).collect();
    }
    if let Some(index) = selector
        .strip_prefix('#')
        .and_then(|s| s.parse::<usize>().ok())
    {
        return (index < names.len()).then_some(index).into_iter().collect();
    }
    let needle = selector.to_lowercase();
    let exact: Vec<_> = names
        .iter()
        .enumerate()
        .filter(|(_, n)| n.as_ref().to_lowercase() == needle)
        .map(|(i, _)| i)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    names
        .iter()
        .enumerate()
        .filter(|(_, n)| n.as_ref().to_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect()
}

/// The one solid a selector names among `names`, or an error listing what it matched.
pub fn only<S: AsRef<str>>(names: &[S], selector: &str) -> Result<usize> {
    let ids = matching(names, selector);
    ensure!(
        !ids.is_empty(),
        "no solid matches {selector:?}; use bomcad where to list names"
    );
    ensure!(
        ids.len() == 1,
        "{selector:?} matches {} solids: {}; select a unique name or #index",
        ids.len(),
        ids.iter()
            .take(12)
            .map(|&i| format!("#{i} {}", names[i].as_ref()))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(ids[0])
}

/// Solids of a whole scene a selector matches; see [`matching`].
pub fn matches(scene: &Scene, selector: &str) -> Vec<usize> {
    matching(
        &scene
            .solids
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        selector,
    )
}

/// The one solid of a whole scene a selector names; see [`only`].
pub fn one(scene: &Scene, selector: &str) -> Result<usize> {
    only(
        &scene
            .solids
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        selector,
    )
}

fn named(mesh: &Mesh) -> Value {
    if mesh.triangle_ids.is_some() {
        return json!({"id": mesh.name, "name": mesh.name, "body_id": format!("#{}", mesh.index())});
    }
    json!({"id": format!("#{}", mesh.index()), "name": mesh.name})
}

fn describe(prepared: &Prepared, index: usize) -> Result<Value> {
    let solid = prepared.solid(index)?;
    let bounds = prepared.bounds(index);
    Ok(json!({"id": format!("#{index}"), "name": solid.name,
        "min_mm": bounds.map(|b| b[0]), "max_mm": bounds.map(|b| b[1]),
        "size_mm": bounds.map(|[lo, hi]| [hi[0]-lo[0], hi[1]-lo[1], hi[2]-lo[2]]),
        "color": solid.color, "triangles": solid.triangle_count(), "faces": solid.faces.len()}))
}

/// `scene_triangles` counts the whole scene when every solid is listed, and is `null` otherwise,
/// so the reply is the same whether or not the other solids were read.
fn where_data(prepared: &Prepared, ids: &[usize]) -> Result<Value> {
    let parts = ids
        .iter()
        .map(|&i| describe(prepared, i))
        .collect::<Result<Vec<_>>>()?;
    let selected: usize = ids
        .iter()
        .map(|&i| prepared.solid(i).map(|s| s.triangle_count()))
        .sum::<Result<usize>>()?;
    Ok(
        json!({"parts": parts, "scene_solids": prepared.names.len(), "selected_triangles": selected,
        "scene_triangles": (ids.len() == prepared.names.len()).then(|| prepared.scene.triangle_count())}),
    )
}

fn features_data(prepared: &Prepared, pattern: &str) -> Result<Value> {
    let needle = pattern.to_lowercase();
    let body_pattern = pattern.split_once("::").map(|(body, _)| body);
    let by_text = matching(&prepared.names, body_pattern.unwrap_or(pattern)).is_empty();
    let bodies = features_bodies(&prepared.names, pattern);
    if bodies.is_none() {
        prepared.require_whole("a feature search by text")?;
    }
    let mut features = Vec::new();
    for index in bodies.unwrap_or_else(|| (0..prepared.names.len()).collect()) {
        let solid = prepared.solid(index)?;
        if body_pattern.is_some_and(|body| !solid.name.eq_ignore_ascii_case(body)) {
            continue;
        }
        for record in &solid.features {
            let Some(id) = record["id"].as_str() else {
                return Err(anyhow!("a feature of {:?} has no id", solid.name));
            };
            let key = format!("{}::{id}", solid.name);
            let text = format!(
                "{key} {} {}",
                record["label"].as_str().unwrap_or(""),
                record["related"]
            );
            if by_text && !needle.is_empty() && !text.to_lowercase().contains(&needle) {
                continue;
            }
            if body_pattern.is_some() && !key.eq_ignore_ascii_case(pattern) {
                continue;
            }
            let ranges = geometry::feature_ranges(record, solid.triangle_count())
                .map_err(|e| anyhow!("{key}: {e}"))?;
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for &(a, b) in &ranges {
                for t in a..=b {
                    for p in solid.triangle(t as usize) {
                        for k in 0..3 {
                            lo[k] = lo[k].min(p[k] as f64);
                            hi[k] = hi[k].max(p[k] as f64);
                        }
                    }
                }
            }
            let mut feature = record.clone();
            feature["name"] = json!(key);
            feature["body"] = json!(solid.name);
            feature["body_index"] = json!(index);
            feature["min_mm"] = json!(lo);
            feature["max_mm"] = json!(hi);
            feature["size_mm"] = json!([hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]);
            feature["triangle_count"] =
                json!(ranges.iter().map(|(a, b)| (b - a + 1) as u64).sum::<u64>());
            features.push(feature);
        }
    }
    Ok(json!({"features": features,
        "scope": "Named surfaces of a solid; a feature has no closed volume of its own."}))
}

/// The solids whose features `features <pattern>` lists, or `None` when the pattern names no
/// solid and so searches the feature text of every solid.
pub fn features_bodies<S: AsRef<str>>(names: &[S], pattern: &str) -> Option<Vec<usize>> {
    let body_pattern = pattern.split_once("::").map(|(body, _)| body);
    let bodies: Vec<usize> = matching(names, body_pattern.unwrap_or(pattern))
        .into_iter()
        .filter(|&i| body_pattern.is_none_or(|body| names[i].as_ref().eq_ignore_ascii_case(body)))
        .collect();
    (!bodies.is_empty()).then_some(bodies)
}

fn box_distance(a: [[f64; 3]; 2], b: [[f64; 3]; 2], by: [f64; 3]) -> f64 {
    (0..3)
        .map(|k| {
            (b[0][k] - a[1][k] - by[k])
                .max(a[0][k] + by[k] - b[1][k])
                .max(0.0)
                .powi(2)
        })
        .sum::<f64>()
        .sqrt()
}

/// Nearby solids: box distance first, then a clearance for each solid that passes.
fn around(prepared: &Prepared, part: &str, within: f64) -> Result<Value> {
    ensure!(
        within.is_finite() && within >= 0.0,
        "--within must be a finite nonnegative distance"
    );
    prepared.require_whole("around")?;
    let scene = &prepared.scene;
    let subject_id = prepared.one(part)?;
    let subject_box = prepared
        .bounds(subject_id)
        .ok_or_else(|| anyhow!("{part:?} has no positions"))?;
    let subject = prepared.mesh(subject_id)?;
    let mut neighbors = Vec::new();
    let mut unresolved = Vec::new();
    let mut candidates = 0;
    for id in 0..scene.solids.len() {
        if id == subject_id {
            continue;
        }
        let mut row = describe(prepared, id)?;
        let Some(other_box) = prepared.bounds(id) else {
            row["error"] = json!("solid has no positions");
            unresolved.push(row);
            continue;
        };
        if box_distance(subject_box, other_box, [0.0; 3]) > within {
            continue;
        }
        candidates += 1;
        match prepared
            .mesh(id)
            .and_then(|other| geometry::gap(&subject, &other, [0.0; 3]))
        {
            Ok(gap) => match gap.clearance_mm {
                Some(distance) if distance <= within => {
                    row["distance_mm"] = json!(distance);
                    row["gap"] = json!(gap);
                    neighbors.push(row);
                }
                Some(_) => (),
                None => {
                    row["error"] = json!(
                        gap.volume_error
                            .as_deref()
                            .unwrap_or("solid clearance is unknown")
                    );
                    row["gap"] = json!(gap);
                    unresolved.push(row);
                }
            },
            Err(error) => {
                row["error"] = json!(format!("{error:#}"));
                unresolved.push(row);
            }
        }
    }
    neighbors.sort_by(|a, b| {
        a["distance_mm"]
            .as_f64()
            .unwrap()
            .total_cmp(&b["distance_mm"].as_f64().unwrap())
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    Ok(
        json!({"subject": describe(prepared, subject_id)?, "within_mm": within, "neighbors": neighbors,
        "unresolved": unresolved, "candidate_solids": candidates, "scene_solids": scene.solids.len()}),
    )
}

fn move_part(
    prepared: &Prepared,
    part: &str,
    by: [f64; 3],
    against: Option<&str>,
    min_volume: f64,
) -> Result<Value> {
    ensure!(
        by.iter().all(|n| n.is_finite()),
        "the translation must be finite"
    );
    ensure!(
        min_volume.is_finite() && min_volume >= 0.0,
        "the minimum volume must be finite and nonnegative"
    );
    let a = prepared.select(part)?;
    let moved_box = prepared.bounds(a.index());
    let candidates: Vec<Arc<Mesh>> = match against {
        Some(b) => vec![prepared.select(b)?],
        None => (0..prepared
            .require_whole("a move against every solid")
            .map(|_| prepared.names.len())?)
            .filter(|&i| i != a.index())
            .filter(|&i| match (moved_box, prepared.bounds(i)) {
                (Some(m), Some(o)) => box_distance(m, o, by) == 0.0,
                _ => true,
            })
            .map(|i| prepared.mesh(i))
            .collect::<Result<_>>()?,
    };
    let mut overlaps = Vec::new();
    let mut unknown = Vec::new();
    for b in candidates {
        match geometry::overlap(&a, &b, by) {
            Ok(v) if v > min_volume => overlaps.push(json!({"part": named(&b), "volume_mm3": v})),
            Ok(_) => (),
            Err(e) => unknown.push(json!({"part": named(&b), "error": format!("{e:#}")})),
        }
    }
    Ok(
        json!({"part": named(&a), "translation_mm": by, "bounds_mm": a.bounds(by),
        "overlaps": overlaps, "min_volume_mm3": min_volume, "unknown": unknown, "complete": unknown.is_empty()}),
    )
}

fn ray(
    prepared: &Prepared,
    part: Option<&str>,
    origin: [f64; 3],
    direction: [f64; 3],
    max_distance: f64,
) -> Result<Value> {
    ensure!(
        origin.iter().chain(&direction).all(|v| v.is_finite()) && max_distance.is_finite(),
        "a ray must be finite"
    );
    ensure!(
        max_distance > 0.0,
        "a ray needs a positive maximum distance"
    );
    ensure!(
        direction.iter().any(|&v| v != 0.0),
        "a ray needs a nonzero direction"
    );
    let mut closest = None;
    let mut limit = max_distance;
    let mut test = |mesh: &Mesh, limit: &mut f64| -> Result<bool> {
        if let Some(hit) = geometry::ray(mesh, origin, direction, *limit)? {
            // Strictly closer hits win; a tie keeps scene order.
            if closest.is_none() || hit.distance_mm < *limit {
                *limit = hit.distance_mm;
                closest = Some(json!({"part": named(mesh), "hit": hit}));
                return Ok(*limit == 0.0);
            }
        }
        Ok(false)
    };
    match part {
        Some(part) => {
            test(&*prepared.select(part)?, &mut limit)?;
        }
        None => {
            prepared.require_whole("a ray through every solid")?;
            for i in 0..prepared.names.len() {
                let Some([lo, hi]) = prepared.bounds(i) else {
                    continue;
                };
                let pad = 1e-6 * (1.0 + lo.iter().chain(&hi).fold(0.0f64, |m, v| m.max(v.abs())));
                let (lo, hi) = (lo.map(|v| v - pad), hi.map(|v| v + pad));
                if !geometry::ray_meets_box(origin, direction, limit, lo, hi) {
                    continue;
                }
                if test(&*prepared.mesh(i)?, &mut limit)? {
                    break;
                }
            }
        }
    }
    Ok(json!({"closest": closest}))
}

/// The solids a side of `gap` or `overlap` names: every solid a glob matches, else the one
/// solid a name or `#index` names.
fn side(prepared: &Prepared, selector: &str) -> Result<Vec<usize>> {
    if !words::is_glob(selector) {
        return Ok(vec![prepared.one(selector)?]);
    }
    ensure!(!selector.contains("::"), "a glob selects solids, not features: {selector:?}");
    let found: Vec<usize> = (0..prepared.names.len()).filter(|&i| words::glob(selector, &prepared.names[i])).collect();
    ensure!(!found.is_empty(), "no solid matches {selector:?}; use bomcad where to list names");
    Ok(found)
}

/// Every pair of different solids the two sides name, each once, in file order.
fn pairs(prepared: &Prepared, a: &str, b: &str) -> Result<Vec<(usize, usize)>> {
    prepared.require_whole("a glob")?;
    let (left, right) = (side(prepared, a)?, side(prepared, b)?);
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for &x in &left {
        for &y in &right {
            if x != y && seen.insert((x.min(y), x.max(y))) {
                out.push((x, y));
            }
        }
    }
    ensure!(!out.is_empty(), "{a:?} and {b:?} name only one solid, so there is no pair to measure");
    Ok(out)
}

/// How far apart two solids' boxes are; 0 when they touch, `None` when a solid has no positions.
fn boxes_apart(prepared: &Prepared, x: usize, y: usize) -> Option<f64> {
    Some(box_distance(prepared.bounds(x)?, prepared.bounds(y)?, [0.0; 3]))
}

/// `overlap` with a glob on a side: every pair of the solids named that cuts in, worst first.
/// Only pairs whose boxes touch are measured; the rest share nothing.
fn overlaps(prepared: &Prepared, a: &str, b: &str) -> Result<Value> {
    let named_pairs = pairs(prepared, a, b)?;
    let mut found = Vec::new();
    let mut unknown = Vec::new();
    let mut measured = 0;
    for &(x, y) in &named_pairs {
        if boxes_apart(prepared, x, y).is_some_and(|d| d > 0.0) {
            continue;
        }
        measured += 1;
        let pair = |m: &Mesh, n: &Mesh| json!({"a": named(m), "b": named(n)});
        let (m, n) = (prepared.mesh(x)?, prepared.mesh(y)?);
        match geometry::overlap(&m, &n, [0.0; 3]) {
            Ok(v) if v > geometry::CONTACT_RESIDUE_MM3 => {
                let mut row = pair(&m, &n);
                row["volume_mm3"] = json!(v);
                found.push(row);
            }
            Ok(_) => (),
            Err(e) => {
                let mut row = pair(&m, &n);
                row["error"] = json!(format!("{e:#}"));
                unknown.push(row);
            }
        }
    }
    found.sort_by(|p, q| q["volume_mm3"].as_f64().unwrap_or(0.0).total_cmp(&p["volume_mm3"].as_f64().unwrap_or(0.0)));
    Ok(json!({"patterns": [a, b], "pairs_named": named_pairs.len(), "pairs_measured": measured,
        "overlaps": found, "unknown": unknown, "complete": unknown.is_empty()}))
}

/// `gap` with a glob on a side: the least solid clearance among the pairs named, and which pair.
/// Pairs are measured nearest box first; a pair whose boxes lie farther apart than the least
/// clearance found cannot be nearer.
fn least_gap(prepared: &Prepared, a: &str, b: &str) -> Result<Value> {
    let mut named_pairs: Vec<(f64, usize, usize)> = pairs(prepared, a, b)?
        .into_iter()
        .map(|(x, y)| (boxes_apart(prepared, x, y).unwrap_or(0.0), x, y))
        .collect();
    let count = named_pairs.len();
    named_pairs.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut least: Option<(f64, Value)> = None;
    let mut at_least = 0;
    let mut unknown = Vec::new();
    let mut measured = 0;
    for (apart, x, y) in named_pairs {
        if least.as_ref().is_some_and(|(l, _)| apart > *l + 1e-9) {
            break;
        }
        measured += 1;
        let (m, n) = (prepared.mesh(x)?, prepared.mesh(y)?);
        let gap = match geometry::gap(&m, &n, [0.0; 3]) {
            Ok(gap) => gap,
            Err(e) => {
                unknown.push(json!({"a": named(&m), "b": named(&n), "error": format!("{e:#}")}));
                continue;
            }
        };
        let Some(clearance) = gap.clearance_mm else {
            unknown.push(json!({"a": named(&m), "b": named(&n), "error": gap.volume_error.clone().unwrap_or_else(|| "clearance is unknown".into())}));
            continue;
        };
        let row = json!({"a": named(&m), "b": named(&n), "gap": gap});
        match &least {
            Some((l, _)) if (clearance - l).abs() <= 1e-9 => at_least += 1,
            Some((l, _)) if clearance > *l => (),
            _ => {
                least = Some((clearance, row));
                at_least = 1;
            }
        }
    }
    let (a_named, b_named, gap) = match &least {
        Some((_, row)) => (row["a"].clone(), row["b"].clone(), row["gap"].clone()),
        None => (Value::Null, Value::Null, Value::Null),
    };
    Ok(json!({"patterns": [a, b], "pairs_named": count, "pairs_measured": measured, "pairs_at_least": at_least,
        "a": a_named, "b": b_named, "gap": gap, "unknown": unknown, "complete": unknown.is_empty()}))
}

/// Answer one question about a prepared scene.
pub fn answer(prepared: &Prepared, query: &Query) -> Result<Value> {
    let data = match query {
        Query::Where { pattern } => {
            if pattern.contains("::") {
                features_data(prepared, pattern)?
            } else {
                where_data(prepared, &prepared.matches(pattern))?
            }
        }
        Query::Features { pattern } => features_data(prepared, pattern)?,
        Query::Around { part, within } => around(prepared, part, *within)?,
        Query::Gap { a, b } if words::is_glob(a) || words::is_glob(b) => least_gap(prepared, a, b)?,
        Query::Gap { a, b } => {
            let (a, b) = (prepared.select(a)?, prepared.select(b)?);
            json!({"a": named(&a), "b": named(&b), "gap": geometry::gap(&a, &b, [0.0; 3])?})
        }
        Query::Overlap { a, b } if words::is_glob(a) || words::is_glob(b) => overlaps(prepared, a, b)?,
        Query::Overlap { a, b } => {
            let (a, b) = (prepared.select(a)?, prepared.select(b)?);
            match geometry::overlap(&a, &b, [0.0; 3]) {
                Ok(v) => json!({"a": named(&a), "b": named(&b), "volume_mm3": v, "unknown": []}),
                Err(e) => json!({"a": named(&a), "b": named(&b), "volume_mm3": null,
                    "volume_error": format!("{e:#}"), "unknown": ["volume_mm3"]}),
            }
        }
        Query::Move {
            part,
            by,
            against,
            min_volume,
        } => move_part(prepared, part, *by, against.as_deref(), *min_volume)?,
        Query::Section {
            part,
            normal,
            offset,
        } => {
            ensure!(
                normal.iter().all(|v| v.is_finite()) && offset.is_finite(),
                "the plane must be finite"
            );
            let a = prepared.select(part)?;
            json!({"part": named(&a), "section": geometry::section(&a, *normal, *offset)?})
        }
        Query::Ray {
            part,
            origin,
            direction,
            max_distance,
        } => ray(
            prepared,
            part.as_deref(),
            *origin,
            *direction,
            *max_distance,
        )?,
        Query::CncAnalysis {
            pattern,
            units,
            allowances,
        } => {
            let allowances = allowances.unwrap_or_default();
            let ids = prepared.matches(pattern);
            let mut solids = Vec::with_capacity(ids.len());
            for id in ids {
                let solid = prepared.solid(id)?;
                solids.push(cnc_analysis::analyze_solid(solid, *units, &allowances));
            }
            let total_volume_mm3: f64 = solids.iter().map(|s| s.volume_mm3).sum();
            let total_surface_area_mm2: f64 = solids.iter().map(|s| s.surface_area_mm2).sum();
            let total_material_removal_mm3: f64 =
                solids.iter().map(|s| s.material_removal_mm3).sum();
            let total_holes: usize = solids.iter().map(|s| s.detected_holes.len()).sum();
            let total_pockets: usize = solids.iter().map(|s| s.detected_pockets.len()).sum();
            json!({
                "display_units": units,
                "solid_count": solids.len(),
                "total_volume_mm3": total_volume_mm3,
                "total_volume_in3": total_volume_mm3 / cnc_analysis::MM3_PER_IN3,
                "total_surface_area_mm2": total_surface_area_mm2,
                "total_surface_area_in2": total_surface_area_mm2 / cnc_analysis::MM2_PER_IN2,
                "total_material_removal_mm3": total_material_removal_mm3,
                "total_holes": total_holes,
                "total_pockets": total_pockets,
                "solids": solids,
            })
        }
    };
    Ok(
        json!({"digest": prepared.scene.digest, "format": prepared.scene.format.name(), "units": "mm",
        "frame": "world millimetres, +Z up", "data": data}),
    )
}

/// Answer a query with explicit [`DisplayUnits`] (`Mm | In | Dual`), enriching `Where` replies
/// with inch/dual CNC dimensional & volumetric metrics (`size_in`, `volume_in3`, `obb_mm`,
/// `obb_in`, `recommended_bar_stock_in`, `mrr_pct`, `estimated_setups`, `detected_holes`,
/// `alloy_mass_lb`) while keeping [`answer`] 100% backwards-compatible.
pub fn answer_with_units(
    prepared: &Prepared,
    query: &Query,
    units: DisplayUnits,
) -> Result<Value> {
    let mut reply = answer(prepared, query)?;
    reply["display_units"] = json!(units);
    if matches!(units, DisplayUnits::In | DisplayUnits::Dual)
        && let Query::Where { pattern } = query
        && !pattern.contains("::")
    {
        let ids = prepared.matches(pattern);
        let allowances = StockAllowances::default();
        if let Some(parts) = reply["data"]["parts"].as_array_mut() {
            for (row, &id) in parts.iter_mut().zip(&ids) {
                if let Ok(solid) = prepared.solid(id) {
                    let cnc = cnc_analysis::analyze_solid(solid, units, &allowances);
                    row["size_in"] = json!(cnc.size_in);
                    row["volume_mm3"] = json!(cnc.volume_mm3);
                    row["volume_in3"] = json!(cnc.volume_in3);
                    row["obb_mm"] = json!(cnc.obb_mm);
                    row["obb_in"] = json!(cnc.obb_in);
                    row["recommended_bar_stock_in"] = json!(cnc.recommended_bar_stock_in);
                    row["mrr_pct"] = json!(cnc.mrr_pct);
                    row["estimated_setups"] = json!(cnc.estimated_setups);
                    row["detected_holes"] = json!(cnc.detected_holes);
                    row["alloy_mass_lb"] = json!(cnc.alloy_mass_lb);
                    row["formatted_size"] = json!(cnc.formatted_size);
                    row["formatted_obb"] = json!(cnc.formatted_obb);
                    row["formatted_volume"] = json!(cnc.formatted_volume);
                }
            }
        }
    }
    Ok(reply)
}

#[cfg(test)]
mod tests;
