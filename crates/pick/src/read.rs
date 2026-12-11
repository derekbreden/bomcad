//! Locates each pick on a scene and measures what the mesh says there.
//!
//! A reading names the solid and CAD face a pick lies on, how far off that surface it is, what
//! made the face, and the values the triangles give for the pick's kind. It locates geometry;
//! what the geometry means is the reader's question, not this module's answer.
use crate::format::{Pick, Source};
use crate::math::*;
use crate::parse::{Line, parse_lines};
use anyhow::{Result, bail, ensure};
use bomcad_scene::{Scene, Solid, body_name};
use parry3d_f64::math::{Isometry, Point, Vector};
use parry3d_f64::query::{PointQuery, intersection_test};
use parry3d_f64::shape::{Cuboid, Triangle};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// How far from a surface a point may lie and still be read as on it, in millimetres.
pub const DEFAULT_RADIUS: f64 = 1.0;
/// How far a mesh vertex may lie from a picked edge, circle or cylinder and still be read as
/// part of it, in millimetres.
pub const TOLERANCE: f64 = 0.05;
/// Neighbouring triangles of a solid without stated faces belong to one flat region when
/// their normals differ by less than this, in degrees.
const FLAT_DEGREES: f64 = 1.0;
/// Without stated faces, an edge is a feature edge when its triangles' normals differ by more
/// than this, in degrees.
const SHARP_DEGREES: f64 = 30.0;
/// A flat region of fewer triangles is a facet of a curved surface, whose region is the smooth
/// one around it.
const FLAT_MIN_TRIANGLES: usize = 3;

#[derive(Clone, Debug)]
pub struct Options {
    pub radius: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self { radius: DEFAULT_RADIUS }
    }
}

/// One surface a pick may lie on.
#[derive(Clone, Debug, Serialize)]
pub struct OnFace {
    pub solid: String,
    pub body: String,
    /// The CAD face index, when the file states faces.
    pub face: Option<usize>,
    pub distance: f64,
    /// Every record of what made the face, when the file carries them.
    pub sources: Option<Vec<Value>>,
}

/// Where one point of a pick lies.
#[derive(Clone, Debug, Serialize)]
pub struct Probe {
    /// What the point is in its pick: `a`, `b`, `thru`, `near` or `point`.
    pub role: &'static str,
    pub point: V3,
    /// The nearest surface within the radius, or `None` when nothing lies that close.
    pub on: Option<OnFace>,
    /// The closest point of that surface.
    pub at: Option<V3>,
    pub triangle: Option<usize>,
    /// Named features covering the triangle the point lies on.
    pub features: Vec<Value>,
    /// Other faces also within the radius, nearest first.
    pub also: Vec<OnFace>,
    /// When nothing lies within the radius: the nearest surface anywhere, for orientation only.
    pub nearest: Option<OnFace>,
    #[serde(skip)]
    view: Option<usize>,
}

/// A face or flat region and its extent.
#[derive(Clone, Debug, Serialize)]
pub struct Region {
    /// `cad face` when the file states faces, else `flat region` (neighbouring triangles within
    /// one degree of the first), or `smooth region` (a curved surface up to its 30° creases).
    pub kind: &'static str,
    pub triangles: usize,
    pub area: f64,
    pub lo: V3,
    pub hi: V3,
}

/// A face that holds part of a measured edge or surface.
#[derive(Clone, Debug, Serialize)]
pub struct Holder {
    pub solid: String,
    pub face: Option<usize>,
    /// Mesh edges or triangles of the measurement that lie on this face.
    pub count: usize,
    pub sources: Option<Vec<Value>>,
}

/// Values measured from the mesh for one pick.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Measured {
    /// The face's least-squares plane.
    Plane {
        region: Region,
        normal: V3,
        thru: V3,
        /// Spread of the face's vertices across the fitted plane.
        flatness: f64,
        /// Angle between the pick's normal and the fitted normal, degrees.
        angle: f64,
        /// Distance of the pick's `thru` point from the fitted plane.
        offset: f64,
    },
    /// The run of mesh edges along the picked line.
    Straight { a: V3, b: V3, length: f64, dir: V3, deviation: f64, edges: usize, faces: Vec<Holder> },
    /// The best-fit circle through the mesh edges along the picked arc.
    Arc {
        a: V3,
        b: V3,
        center: V3,
        axis: V3,
        r: f64,
        length: f64,
        roundness: f64,
        edges: usize,
        faces: Vec<Holder>,
    },
    /// The best-fit circle through the boundary loop the pick names.
    Circle {
        center: V3,
        axis: V3,
        d: f64,
        /// Largest radial distance of a loop vertex from the fitted circle.
        roundness: f64,
        /// Spread of the loop's vertices across its fitted plane.
        flatness: f64,
        perimeter: f64,
        edges: usize,
        /// Every loop vertex joins exactly two loop edges.
        closed: bool,
        faces: Vec<Holder>,
    },
    /// The best-fit cylinder about the picked direction.
    Cylinder {
        axis: V3,
        dir: V3,
        r: f64,
        deviation: f64,
        /// Lowest and highest vertex along `dir`, measured from the pick's axis point.
        extent: [f64; 2],
        triangles: usize,
        faces: Vec<Holder>,
    },
    /// The face the pick's point lies on.
    Face { region: Region },
    /// Every face with triangles inside the box.
    Box { faces: Vec<Holder> },
    /// No measurement could be made, and why.
    Nothing { reason: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Reading {
    pub probes: Vec<Probe>,
    pub measured: Measured,
}

#[derive(Clone, Debug, Serialize)]
pub struct PickReport {
    pub line: usize,
    pub text: String,
    pub kind: &'static str,
    /// The `sources:` line that followed this pick, as the viewer showed it.
    pub stated_sources: Option<Vec<Option<Source>>>,
    pub drawn: Reading,
    pub printed: Option<Reading>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Surface {
    /// `drawn` (the scene) or `printed` (the STL given with `--printed`).
    pub surface: &'static str,
    pub file: Option<String>,
    pub digest: String,
    pub format: &'static str,
    pub solids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub radius: f64,
    pub tolerance: f64,
    /// The `file:` line of the text, when it has one.
    pub file: Option<String>,
    /// The `solid:` lines of the text; empty reads every solid.
    pub solid_lines: Vec<String>,
    pub view: Option<[f64; 2]>,
    pub surfaces: Vec<Surface>,
    pub picks: Vec<PickReport>,
}

/// Reads `text` against `drawn` and, when given, a second `printed` scene.
pub fn read(
    drawn: &Scene,
    printed: Option<(&str, &Scene)>,
    text: &str,
    options: &Options,
) -> Result<Report> {
    ensure!(options.radius.is_finite() && options.radius > 0., "the radius must be a positive number of millimetres");
    let parsed = parse_lines(text)?;
    let names: Vec<String> = parsed
        .lines
        .iter()
        .filter_map(|l| match &l.pick {
            Pick::Solid { name } => Some(name.clone()),
            _ => None,
        })
        .collect();
    for name in &names {
        if !drawn.solids.iter().any(|s| selected(s, std::slice::from_ref(name))) {
            let all: Vec<&str> = drawn.solids.iter().map(|s| s.name.as_str()).collect();
            bail!("solid: {name} names no solid in the scene (it holds {})", all.join(", "));
        }
    }
    let drawn_views = views(drawn, &names);
    ensure!(!drawn_views.is_empty(), "the scene holds no triangles to read");
    let printed_views = printed.map(|(_, scene)| views(scene, &[]));
    if let Some(v) = &printed_views {
        ensure!(!v.is_empty(), "the printed file holds no triangles to read");
    }

    let mut picks = Vec::new();
    let mut view = None;
    let mut last: Option<usize> = None;
    for line in &parsed.lines {
        match &line.pick {
            Pick::View { az, el } => view = Some([*az, *el]),
            Pick::Solid { .. } => {}
            Pick::Sources { records } => {
                if let Some(i) = last {
                    let report: &mut PickReport = &mut picks[i];
                    report.stated_sources = Some(records.clone());
                }
            }
            pick => {
                picks.push(PickReport {
                    line: line.number,
                    text: line.text.clone(),
                    kind: pick.kind(),
                    stated_sources: None,
                    drawn: reading(&drawn_views, line, options),
                    printed: printed_views.as_ref().map(|v| reading(v, line, options)),
                });
                last = Some(picks.len() - 1);
                continue;
            }
        }
        if !matches!(line.pick, Pick::Sources { .. }) {
            last = None;
        }
    }

    let surface = |name: &'static str, file: Option<String>, scene: &Scene, views: &[View]| Surface {
        surface: name,
        file,
        digest: scene.digest.clone(),
        format: scene.format.name(),
        solids: views.iter().map(|v| v.solid.name.clone()).collect(),
    };
    let mut surfaces = vec![surface("drawn", None, drawn, &drawn_views)];
    if let (Some((file, scene)), Some(views)) = (printed, &printed_views) {
        surfaces.push(surface("printed", Some(file.to_owned()), scene, views));
    }
    Ok(Report {
        radius: options.radius,
        tolerance: TOLERANCE,
        file: parsed.file,
        solid_lines: names,
        view,
        surfaces,
        picks,
    })
}

fn selected(solid: &Solid, names: &[String]) -> bool {
    names.is_empty() || names.iter().any(|n| solid.name == *n || body_name(&solid.name) == n)
}

/// One solid's triangles in f64, with welded vertices and edge adjacency.
struct View<'a> {
    solid: &'a Solid,
    pos: Vec<V3>,
    tris: Vec<[usize; 3]>,
    normals: Vec<V3>,
    areas: Vec<f64>,
    /// Welded vertex of each position.
    weld: Vec<usize>,
    welded: Vec<V3>,
    /// Welded vertex pair (low, high) to the triangles that hold that edge.
    edges: HashMap<(usize, usize), Vec<usize>>,
}

fn views<'a>(scene: &'a Scene, names: &[String]) -> Vec<View<'a>> {
    scene.solids.iter().filter(|s| selected(s, names) && s.triangle_count() > 0).map(view).collect()
}

fn view(solid: &Solid) -> View<'_> {
    let pos: Vec<V3> = solid.positions.iter().map(|p| p.map(f64::from)).collect();
    let mut keys = HashMap::new();
    let mut welded = Vec::new();
    let weld: Vec<usize> = pos
        .iter()
        .map(|p| {
            let key = p.map(|v| (v * 1e4).round() as i64);
            *keys.entry(key).or_insert_with(|| {
                welded.push(*p);
                welded.len() - 1
            })
        })
        .collect();
    let tris: Vec<[usize; 3]> = solid.indices.chunks_exact(3).map(|t| [t[0] as usize, t[1] as usize, t[2] as usize]).collect();
    let mut normals = Vec::with_capacity(tris.len());
    let mut areas = Vec::with_capacity(tris.len());
    let mut edges: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for (i, t) in tris.iter().enumerate() {
        let c = cross(sub(pos[t[1]], pos[t[0]]), sub(pos[t[2]], pos[t[0]]));
        normals.push(unit(c));
        areas.push(length(c) / 2.);
        for k in 0..3 {
            let (p, q) = (weld[t[k]], weld[t[(k + 1) % 3]]);
            if p != q {
                edges.entry((p.min(q), p.max(q))).or_default().push(i);
            }
        }
    }
    View { solid, pos, tris, normals, areas, weld, welded, edges }
}

impl View<'_> {
    fn corners(&self, t: usize) -> [V3; 3] {
        self.tris[t].map(|i| self.pos[i])
    }

    fn face(&self, t: usize) -> Option<usize> {
        self.solid.face_of(t as u32)
    }

    fn faced(&self) -> bool {
        !self.solid.faces.is_empty()
    }

    fn sources(&self, face: Option<usize>) -> Option<Vec<Value>> {
        self.solid.sources(face).map(<[Value]>::to_vec)
    }

    fn on_face(&self, t: usize, distance: f64) -> OnFace {
        let face = self.face(t);
        OnFace {
            solid: self.solid.name.clone(),
            body: body_name(&self.solid.name).to_owned(),
            face,
            distance,
            sources: self.sources(face),
        }
    }

    fn features(&self, t: usize) -> Vec<Value> {
        self.solid
            .features
            .iter()
            .filter(|f| {
                f["triangles"].as_array().is_some_and(|ranges| {
                    ranges.iter().any(|r| {
                        r[0].as_u64().zip(r[1].as_u64()).is_some_and(|(a, b)| a <= t as u64 && t as u64 <= b)
                    })
                })
            })
            .map(|f| {
                let mut f = f.clone();
                if let Some(map) = f.as_object_mut() {
                    map.remove("triangles");
                }
                f
            })
            .collect()
    }

    /// An edge marks a boundary: it borders other than two triangles, two stated faces, or
    /// (without stated faces) a fold sharper than [`SHARP_DEGREES`].
    fn feature_edge(&self, tris: &[usize]) -> bool {
        if tris.len() != 2 {
            return true;
        }
        if self.faced() {
            return self.face(tris[0]) != self.face(tris[1]);
        }
        dot(self.normals[tris[0]], self.normals[tris[1]]) < SHARP_DEGREES.to_radians().cos()
    }

    /// The triangles of `t`'s stated face, or of the flat region around it; when that holds
    /// fewer than three triangles and the smooth region around `t`, bounded by the solid's
    /// creases, holds more, `t` is a facet of a curved surface and the region is that smooth one.
    /// The 3D view lights the same region.
    fn region(&self, t: usize) -> (Vec<usize>, &'static str) {
        if let Some(face) = self.face(t) {
            let [lo, hi] = self.solid.faces[face];
            return ((lo as usize..=hi as usize).collect(), "cad face");
        }
        let mut by_vertex: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, tri) in self.tris.iter().enumerate() {
            for v in tri {
                by_vertex.entry(self.weld[*v]).or_default().push(i);
            }
        }
        let n = self.normals[t];
        let origin = self.pos[self.tris[t][0]];
        let cos = FLAT_DEGREES.to_radians().cos();
        let mut seen = vec![false; self.tris.len()];
        let mut stack = vec![t];
        seen[t] = true;
        let mut out = Vec::new();
        while let Some(i) = stack.pop() {
            out.push(i);
            for v in self.tris[i] {
                for &j in &by_vertex[&self.weld[v]] {
                    if !seen[j]
                        && dot(self.normals[j], n) >= cos
                        && self.corners(j).iter().all(|p| dot(sub(*p, origin), n).abs() <= TOLERANCE)
                    {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        out.sort_unstable();
        if out.len() >= FLAT_MIN_TRIANGLES {
            return (out, "flat region");
        }
        let flat = out;
        let sharp = SHARP_DEGREES.to_radians().cos();
        let mut seen = vec![false; self.tris.len()];
        let mut stack = vec![t];
        seen[t] = true;
        let mut out = Vec::new();
        while let Some(i) = stack.pop() {
            out.push(i);
            for v in self.tris[i] {
                for &j in &by_vertex[&self.weld[v]] {
                    if !seen[j] && dot(self.normals[j], self.normals[i]) >= sharp {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        out.sort_unstable();
        if out.len() <= flat.len() {
            return (flat, "flat region");
        }
        (out, "smooth region")
    }

    fn region_summary(&self, tris: &[usize], kind: &'static str) -> Region {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for &t in tris {
            for p in self.corners(t) {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        Region { kind, triangles: tris.len(), area: tris.iter().map(|&t| self.areas[t]).sum(), lo, hi }
    }

    fn vertices(&self, tris: &[usize]) -> Vec<V3> {
        let mut ids: Vec<usize> = tris.iter().flat_map(|&t| self.tris[t].map(|v| self.weld[v])).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().map(|i| self.welded[i]).collect()
    }
}

fn triangle(c: [V3; 3]) -> Triangle {
    Triangle::new(Point::from(c[0]), Point::from(c[1]), Point::from(c[2]))
}

struct Hit {
    view: usize,
    triangle: usize,
    at: V3,
    distance: f64,
}

/// Every face's nearest point to `p`, nearest first, one per (solid, face).
fn hits(views: &[View], p: V3) -> Vec<Hit> {
    let query = Point::from(p);
    let mut best: BTreeMap<(usize, Option<usize>), Hit> = BTreeMap::new();
    for (vi, view) in views.iter().enumerate() {
        for t in 0..view.tris.len() {
            let projected = triangle(view.corners(t)).project_local_point(&query, true).point;
            let at = [projected.x, projected.y, projected.z];
            let distance = length(sub(p, at));
            let key = (vi, view.face(t));
            if best.get(&key).is_none_or(|h| distance < h.distance) {
                best.insert(key, Hit { view: vi, triangle: t, at, distance });
            }
        }
    }
    let mut all: Vec<Hit> = best.into_values().collect();
    all.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    all
}

fn probe(views: &[View], role: &'static str, point: V3, options: &Options) -> Probe {
    let all = hits(views, point);
    let mut probe =
        Probe { role, point, on: None, at: None, triangle: None, features: vec![], also: vec![], nearest: None, view: None };
    let Some(first) = all.first() else { return probe };
    let v = &views[first.view];
    if first.distance <= options.radius {
        probe.on = Some(v.on_face(first.triangle, first.distance));
        probe.at = Some(first.at);
        probe.triangle = Some(first.triangle);
        probe.view = Some(first.view);
        probe.features = v.features(first.triangle);
        probe.also = all[1..]
            .iter()
            .take_while(|h| h.distance <= options.radius)
            .map(|h| views[h.view].on_face(h.triangle, h.distance))
            .collect();
    } else {
        probe.nearest = Some(v.on_face(first.triangle, first.distance));
    }
    probe
}

fn nothing(reason: impl Into<String>) -> Measured {
    Measured::Nothing { reason: reason.into() }
}

fn reading(views: &[View], line: &Line, options: &Options) -> Reading {
    let mut probes = Vec::new();
    let measured = match &line.pick {
        Pick::Straight { a, b, .. } => {
            probes.push(probe(views, "a", *a, options));
            probes.push(probe(views, "b", *b, options));
            straight(views, *a, *b)
        }
        Pick::Arc { a, b, center, axis, r, length, .. } => {
            probes.push(probe(views, "a", *a, options));
            probes.push(probe(views, "b", *b, options));
            round(views, *center, *axis, *r, Some((*a, *b, *length)))
        }
        Pick::Circle { center, d, axis, .. } => round(views, *center, *axis, d / 2., None),
        Pick::Plane { n, thru, .. } => {
            let p = probe(views, "thru", *thru, options);
            let m = plane(views, &p, *n, *thru);
            probes.push(p);
            m
        }
        Pick::Cylinder { r, axis, dir, .. } => cylinder(views, *axis, *dir, *r),
        Pick::Curved { near, .. } => {
            let p = probe(views, "near", *near, options);
            let m = face(views, &p);
            probes.push(p);
            m
        }
        Pick::Click { point, .. } | Pick::Face { point, .. } => {
            let p = probe(views, "point", *point, options);
            let m = face(views, &p);
            probes.push(p);
            m
        }
        Pick::Box { lo, hi, .. } => boxed(views, *lo, *hi),
        Pick::View { .. } | Pick::Solid { .. } | Pick::Sources { .. } => nothing("this line locates nothing"),
    };
    Reading { probes, measured }
}

fn located<'a>(views: &'a [View<'a>], p: &Probe) -> Option<(&'a View<'a>, usize)> {
    p.on.as_ref()?;
    Some((views.get(p.view?)?, p.triangle?))
}

fn face(views: &[View], p: &Probe) -> Measured {
    let Some((view, t)) = located(views, p) else {
        return nothing("the point is not on a surface within the radius");
    };
    let (tris, kind) = view.region(t);
    Measured::Face { region: view.region_summary(&tris, kind) }
}

fn plane(views: &[View], p: &Probe, n: V3, thru: V3) -> Measured {
    let Some((view, t)) = located(views, p) else {
        return nothing("the thru point is not on a surface within the radius");
    };
    let (tris, kind) = view.region(t);
    let points = view.vertices(&tris);
    if points.len() < 3 {
        return nothing("the face has fewer than three vertices");
    }
    let (c, axes) = principal(&points);
    let mut normal = axes[0];
    let facing = tris.iter().fold([0.; 3], |s, &i| add(s, scale(view.normals[i], view.areas[i])));
    if dot(normal, facing) < 0. {
        normal = scale(normal, -1.);
    }
    let spread: Vec<f64> = points.iter().map(|q| dot(sub(*q, c), normal)).collect();
    let flatness = spread.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - spread.iter().cloned().fold(f64::INFINITY, f64::min);
    Measured::Plane {
        region: view.region_summary(&tris, kind),
        normal,
        thru: c,
        flatness,
        angle: dot(unit(n), normal).clamp(-1., 1.).acos().to_degrees(),
        offset: dot(sub(thru, c), normal),
    }
}

/// Counts, per face, the triangles bordering `edges` of one view.
fn holders_of_edges(view: &View, edges: &[(usize, usize)]) -> Vec<Holder> {
    let mut counts: BTreeMap<Option<usize>, usize> = BTreeMap::new();
    for e in edges {
        let mut faces: Vec<Option<usize>> = view.edges[e].iter().map(|&t| view.face(t)).collect();
        faces.dedup();
        for f in faces {
            *counts.entry(f).or_default() += 1;
        }
    }
    holders(view, counts)
}

fn holders(view: &View, counts: BTreeMap<Option<usize>, usize>) -> Vec<Holder> {
    let mut out: Vec<Holder> = counts
        .into_iter()
        .map(|(face, count)| Holder { solid: view.solid.name.clone(), face, count, sources: view.sources(face) })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count));
    out
}

fn straight(views: &[View], a: V3, b: V3) -> Measured {
    let span = length(sub(b, a));
    if span < TOLERANCE {
        return nothing("the edge's ends coincide");
    }
    let u = unit(sub(b, a));
    let mut best: Option<(f64, &View, Vec<(usize, usize)>)> = None;
    for view in views {
        let mut runs: Vec<(f64, f64, (usize, usize))> = Vec::new();
        for (e, tris) in &view.edges {
            let (p, q) = (view.welded[e.0], view.welded[e.1]);
            if line_distance(p, a, u) > TOLERANCE || line_distance(q, a, u) > TOLERANCE || !view.feature_edge(tris) {
                continue;
            }
            let (tp, tq) = (dot(sub(p, a), u), dot(sub(q, a), u));
            runs.push((tp.min(tq), tp.max(tq), *e));
        }
        runs.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut i = 0;
        while i < runs.len() {
            let (lo, mut hi) = (runs[i].0, runs[i].1);
            let mut chain = vec![runs[i].2];
            let mut j = i + 1;
            while j < runs.len() && runs[j].0 <= hi + TOLERANCE {
                hi = hi.max(runs[j].1);
                chain.push(runs[j].2);
                j += 1;
            }
            let overlap = hi.min(span) - lo.max(0.);
            if overlap > TOLERANCE && best.as_ref().is_none_or(|b| overlap > b.0) {
                best = Some((overlap, view, chain));
            }
            i = j;
        }
    }
    let Some((_, view, chain)) = best else {
        return nothing(format!("no mesh edge runs along this line within {TOLERANCE} mm"));
    };
    let mut ids: Vec<usize> = chain.iter().flat_map(|e| [e.0, e.1]).collect();
    ids.sort_unstable();
    ids.dedup();
    let points: Vec<V3> = ids.iter().map(|&i| view.welded[i]).collect();
    let (c, axes) = principal(&points);
    let dir = if dot(axes[2], u) < 0. { scale(axes[2], -1.) } else { axes[2] };
    let ts: Vec<f64> = points.iter().map(|p| dot(sub(*p, c), dir)).collect();
    let (t0, t1) = (ts.iter().cloned().fold(f64::INFINITY, f64::min), ts.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    Measured::Straight {
        a: add(c, scale(dir, t0)),
        b: add(c, scale(dir, t1)),
        length: t1 - t0,
        dir,
        deviation: points.iter().map(|p| line_distance(*p, c, dir)).fold(0., f64::max),
        edges: chain.len(),
        faces: holders_of_edges(view, &chain),
    }
}

/// Circles and arcs: the mesh edges within [`TOLERANCE`] of the picked circle, fitted.
fn round(views: &[View], center: V3, axis: V3, r: f64, arc: Option<(V3, V3, f64)>) -> Measured {
    let n = unit(axis);
    if n == [0.; 3] || !(r > TOLERANCE) {
        return nothing("the circle has no axis or no radius");
    }
    let on_circle = |p: V3| {
        let d = sub(p, center);
        (line_distance(p, center, n) - r).abs() <= TOLERANCE && dot(d, n).abs() <= TOLERANCE
    };
    // For an arc: angles measured from `a` about the axis, turning the way that reaches `b`
    // after `length / r` radians.
    let sweep = arc.map(|(a, b, len)| {
        let e1 = unit(sub(sub(a, center), scale(n, dot(sub(a, center), n))));
        let e2 = cross(n, e1);
        let angle = |p: V3| {
            let d = sub(p, center);
            dot(d, e2).atan2(dot(d, e1)).rem_euclid(std::f64::consts::TAU)
        };
        let phi = len / r;
        let tb = angle(b);
        let sign = if (tb - phi).abs() <= (std::f64::consts::TAU - tb - phi).abs() { 1. } else { -1. };
        (e1, e2, phi, sign)
    });
    let within = |p: V3| match sweep {
        None => true,
        Some((e1, e2, phi, sign)) => {
            let d = sub(p, center);
            let t = (sign * dot(d, e2).atan2(dot(d, e1))).rem_euclid(std::f64::consts::TAU);
            let margin = TOLERANCE / r;
            t <= phi + margin || t >= std::f64::consts::TAU - margin
        }
    };
    let mut best: Option<(&View, Vec<(usize, usize)>)> = None;
    for view in views {
        let chain: Vec<(usize, usize)> = view
            .edges
            .iter()
            .filter(|(e, tris)| {
                let (p, q) = (view.welded[e.0], view.welded[e.1]);
                on_circle(p) && on_circle(q) && within(p) && within(q) && view.feature_edge(tris)
            })
            .map(|(e, _)| *e)
            .collect();
        if chain.len() > best.as_ref().map_or(0, |b| b.1.len()) {
            best = Some((view, chain));
        }
    }
    let what = if arc.is_some() { "arc" } else { "circle" };
    let Some((view, mut chain)) = best else {
        return nothing(format!("no mesh edge lies on this {what} within {TOLERANCE} mm"));
    };
    chain.sort_unstable();
    let mut degree: HashMap<usize, usize> = HashMap::new();
    for e in &chain {
        *degree.entry(e.0).or_default() += 1;
        *degree.entry(e.1).or_default() += 1;
    }
    let mut ids: Vec<usize> = degree.keys().copied().collect();
    ids.sort_unstable();
    let points: Vec<V3> = ids.iter().map(|&i| view.welded[i]).collect();
    let (c0, axes) = principal(&points);
    let mut normal = if points.len() >= 3 { axes[0] } else { n };
    if dot(normal, n) < 0. {
        normal = scale(normal, -1.);
    }
    let Some((fit_center, fit_r)) = fit_circle(&points, c0, normal) else {
        return nothing(format!("the mesh edges on this {what} do not determine a circle"));
    };
    let roundness = points
        .iter()
        .map(|p| (line_distance(*p, fit_center, normal) - fit_r).abs())
        .fold(0., f64::max);
    let length: f64 = chain.iter().map(|e| self::length(sub(view.welded[e.1], view.welded[e.0]))).sum();
    let faces = holders_of_edges(view, &chain);
    match sweep {
        None => {
            let spread: Vec<f64> = points.iter().map(|p| dot(sub(*p, fit_center), normal)).collect();
            Measured::Circle {
                center: fit_center,
                axis: normal,
                d: 2. * fit_r,
                roundness,
                flatness: spread.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
                    - spread.iter().cloned().fold(f64::INFINITY, f64::min),
                perimeter: length,
                edges: chain.len(),
                closed: degree.values().all(|d| *d == 2),
                faces,
            }
        }
        Some((e1, e2, phi, sign)) => {
            let angle = |p: &V3| {
                let d = sub(*p, center);
                let t = (sign * dot(d, e2).atan2(dot(d, e1))).rem_euclid(std::f64::consts::TAU);
                if t > (phi + std::f64::consts::TAU) / 2. { t - std::f64::consts::TAU } else { t }
            };
            let first = points.iter().min_by(|x, y| angle(x).total_cmp(&angle(y))).copied().unwrap_or(center);
            let last = points.iter().max_by(|x, y| angle(x).total_cmp(&angle(y))).copied().unwrap_or(center);
            Measured::Arc {
                a: first,
                b: last,
                center: fit_center,
                axis: normal,
                r: fit_r,
                length,
                roundness,
                edges: chain.len(),
                faces,
            }
        }
    }
}

fn cylinder(views: &[View], origin: V3, dir: V3, r: f64) -> Measured {
    let u = unit(dir);
    if u == [0.; 3] || !(r > TOLERANCE) {
        return nothing("the cylinder has no direction or no radius");
    }
    let mut best: Option<(&View, Vec<usize>)> = None;
    for view in views {
        let tris: Vec<usize> = (0..view.tris.len())
            .filter(|&t| {
                dot(view.normals[t], u).abs() < 0.5
                    && view.corners(t).iter().all(|p| (line_distance(*p, origin, u) - r).abs() <= TOLERANCE)
            })
            .collect();
        if tris.len() > best.as_ref().map_or(0, |b| b.1.len()) {
            best = Some((view, tris));
        }
    }
    let Some((view, tris)) = best else {
        return nothing(format!("no triangle lies on this cylinder within {TOLERANCE} mm"));
    };
    let points = view.vertices(&tris);
    let Some((center, fit_r)) = fit_circle(&points, origin, u) else {
        return nothing("the triangles on this cylinder do not determine a circle");
    };
    let ts: Vec<f64> = points.iter().map(|p| dot(sub(*p, origin), u)).collect();
    let mut counts: BTreeMap<Option<usize>, usize> = BTreeMap::new();
    for &t in &tris {
        *counts.entry(view.face(t)).or_default() += 1;
    }
    Measured::Cylinder {
        axis: center,
        dir: u,
        r: fit_r,
        deviation: points.iter().map(|p| (line_distance(*p, center, u) - fit_r).abs()).fold(0., f64::max),
        extent: [ts.iter().cloned().fold(f64::INFINITY, f64::min), ts.iter().cloned().fold(f64::NEG_INFINITY, f64::max)],
        triangles: tris.len(),
        faces: holders(view, counts),
    }
}

fn boxed(views: &[View], a: V3, b: V3) -> Measured {
    let lo: V3 = std::array::from_fn(|k| a[k].min(b[k]));
    let hi: V3 = std::array::from_fn(|k| a[k].max(b[k]));
    let half = scale(sub(hi, lo), 0.5);
    let cuboid = Cuboid::new(Vector::from(half));
    let at = Isometry::translation(lo[0] + half[0], lo[1] + half[1], lo[2] + half[2]);
    let identity = Isometry::identity();
    let mut faces = Vec::new();
    for view in views {
        let mut counts: BTreeMap<Option<usize>, usize> = BTreeMap::new();
        for t in 0..view.tris.len() {
            let c = view.corners(t);
            let outside = (0..3).any(|k| c.iter().all(|p| p[k] < lo[k]) || c.iter().all(|p| p[k] > hi[k]));
            if outside {
                continue;
            }
            if intersection_test(&at, &cuboid, &identity, &triangle(c)).unwrap_or(true) {
                *counts.entry(view.face(t)).or_default() += 1;
            }
        }
        faces.extend(holders(view, counts));
    }
    if faces.is_empty() {
        return nothing("no surface lies inside the box");
    }
    Measured::Box { faces }
}

/// The report as plain lines for a person or an agent to read.
pub fn print(report: &Report) -> String {
    use crate::format::{fnum, fpt};
    let mut out = Vec::new();
    for s in &report.surfaces {
        out.push(format!(
            "{} · {} {} · {} solid(s){}",
            s.surface,
            s.format,
            &s.digest[..s.digest.len().min(12)],
            s.solids.len(),
            s.file.as_deref().map(|f| format!(" · {f}")).unwrap_or_default()
        ));
    }
    out.push(format!("radius {} mm · edge tolerance {} mm", fnum(report.radius), fnum(report.tolerance)));
    if let Some(file) = &report.file {
        out.push(format!("the text names file: {file}"));
    }
    if let Some([az, el]) = report.view {
        out.push(format!("view az={} el={}", crate::format::fdeg(az), crate::format::fdeg(el)));
    }
    let src = |s: &Option<Vec<Value>>| match s {
        None => "no source records".to_owned(),
        Some(v) => v.iter().map(|r| serde_json::to_string(r).unwrap_or_default()).collect::<Vec<_>>().join("; "),
    };
    let face = |f: &OnFace| match f.face {
        Some(i) => format!("{} face {}", f.solid, i),
        None => format!("{} (no stated faces)", f.solid),
    };
    for pick in &report.picks {
        out.push(String::new());
        out.push(format!("line {} · {}", pick.line, pick.text));
        let mut readings = vec![("drawn", &pick.drawn)];
        if let Some(p) = &pick.printed {
            readings.push(("printed", p));
        }
        for (name, reading) in readings {
            for p in &reading.probes {
                match (&p.on, &p.nearest) {
                    (Some(on), _) => {
                        out.push(format!(
                            "  {name:<7} {} {} → on {} · {} mm off · {}",
                            p.role,
                            fpt(p.point),
                            face(on),
                            fnum(on.distance),
                            src(&on.sources)
                        ));
                        for f in &p.features {
                            out.push(format!("          feature {}", serde_json::to_string(f).unwrap_or_default()));
                        }
                        for a in &p.also {
                            out.push(format!("          also {} · {} mm", face(a), fnum(a.distance)));
                        }
                    }
                    (None, Some(n)) => out.push(format!(
                        "  {name:<7} {} {} → not on a surface within {} mm (nearest: {}, {} mm away)",
                        p.role,
                        fpt(p.point),
                        fnum(report.radius),
                        face(n),
                        fnum(n.distance)
                    )),
                    (None, None) => out.push(format!("  {name:<7} {} {} → no surface", p.role, fpt(p.point))),
                }
            }
            let held = |faces: &[Holder]| {
                faces
                    .iter()
                    .map(|h| {
                        let f = h.face.map_or("no stated faces".into(), |i| format!("face {i}"));
                        format!("{} {} ({}) {}", h.solid, f, h.count, src(&h.sources))
                    })
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            let line = match &reading.measured {
                Measured::Plane { region, normal, thru, flatness, angle, offset } => format!(
                    "plane n {} · thru {} · flatness {} · {}° from the pick · pick {} mm off it · {} of {} triangles",
                    fpt(*normal),
                    fpt(*thru),
                    fnum(*flatness),
                    fnum(*angle),
                    fnum(*offset),
                    region.kind,
                    region.triangles
                ),
                Measured::Straight { a, b, length, dir, deviation, edges, faces } => format!(
                    "straight {} → {} · len {} · dir {} · deviation {} · {} edges · {}",
                    fpt(*a),
                    fpt(*b),
                    fnum(*length),
                    fpt(*dir),
                    fnum(*deviation),
                    edges,
                    held(faces)
                ),
                Measured::Arc { a, b, center, axis, r, length, roundness, edges, faces } => format!(
                    "arc {} → {} · r={} · center {} · axis {} · len {} · roundness {} · {} edges · {}",
                    fpt(*a),
                    fpt(*b),
                    fnum(*r),
                    fpt(*center),
                    fpt(*axis),
                    fnum(*length),
                    fnum(*roundness),
                    edges,
                    held(faces)
                ),
                Measured::Circle { center, axis, d, roundness, flatness, perimeter, edges, closed, faces } => format!(
                    "circle ⌀{} · center {} · axis {} · roundness {} · flatness {} · perimeter {} · {} edges{} · {}",
                    fnum(*d),
                    fpt(*center),
                    fpt(*axis),
                    fnum(*roundness),
                    fnum(*flatness),
                    fnum(*perimeter),
                    edges,
                    if *closed { ", closed" } else { ", open" },
                    held(faces)
                ),
                Measured::Cylinder { axis, dir, r, deviation, extent, triangles, faces } => format!(
                    "cylinder r={} · axis {} · dir {} · deviation {} · from {} to {} along dir · {} triangles · {}",
                    fnum(*r),
                    fpt(*axis),
                    fpt(*dir),
                    fnum(*deviation),
                    fnum(extent[0]),
                    fnum(extent[1]),
                    triangles,
                    held(faces)
                ),
                Measured::Face { region } => format!(
                    "{} · {} triangles · area {} mm² · {} to {}",
                    region.kind,
                    region.triangles,
                    fnum(region.area),
                    fpt(region.lo),
                    fpt(region.hi)
                ),
                Measured::Box { faces } => format!("inside the box: {}", held(faces)),
                Measured::Nothing { reason } => format!("not measured: {reason}"),
            };
            out.push(format!("  {name:<7} {line}"));
        }
        if let Some(stated) = &pick.stated_sources {
            if let Ok(line) = crate::format::format(&Pick::Sources { records: stated.clone() }) {
                out.push(format!("  stated  {line}"));
            }
        }
    }
    out.join("\n")
}
