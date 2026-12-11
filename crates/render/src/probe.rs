//! What lies under a click on one solid, read off its own triangles: where a ray meets it, the
//! CAD face that point is on and what kind of face that is (plane, cylinder or curved), and the
//! feature-edge chains near it and what kind of edge each is (straight, arc, circle or curve).
//! The kinds and regions are read as the web viewer reads them (`web/viewer/fit.js` and
//! `web/viewer/regions.js`, pinned by `fixtures/regions.json`), so both write the
//! same pick text for the same click.

use bomcad_pick::Pick;
use bomcad_scene::Solid;
use glam::DVec3;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Triangles are tested in runs of this many, each run with its box.
const CHUNK: usize = 64;
/// A round fit is kept only under this residual (and 2 % of its radius, at least 0.05 mm).
const ROUND_RESIDUAL_MAX: f64 = 0.5;
const ROUND_MIN_SWEEP_DEG: f64 = 2.0;
const ARC_LENGTH_REL: f64 = 0.02;
const ARC_LENGTH_MIN: f64 = 0.05;
const STRAIGHT_TOL: f64 = 1e-3;
const CREASE_COS: f64 = 0.866_025_403_784_438_6;
/// cos 1°: neighbouring triangles whose normals differ by less lie on one flat region.
const FLAT_COS: f64 = 0.999_847_695_156_391_3;
/// How far a flat region's corners may lie off its plane, mm.
const FLAT_OFF: f64 = 0.05;
/// A flat region of fewer triangles is a facet of a curved surface.
const FLAT_MIN_TRIANGLES: usize = 3;

/// One solid's triangles, ready to be cast against, and its edge chains once asked for.
pub struct Probe {
    pub solid: Arc<Solid>,
    boxes: Vec<[f64; 6]>,
    chains: OnceLock<Vec<Chain>>,
    regions: OnceLock<Regions>,
}

/// What finding a face's region on a solid without stated faces needs: each triangle's welded
/// corners and normal, and the triangles at each welded vertex.
struct Regions {
    corners: Vec<[u32; 3]>,
    normals: Vec<DVec3>,
    at_vertex: Vec<Vec<u32>>,
}

/// A ray's first meeting with the solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub distance: f64,
    pub triangle: usize,
    pub point: DVec3,
}

/// One run of feature-edge segments between two CAD faces (or along a crease), end to end.
#[derive(Clone, Debug)]
pub struct Chain {
    pub points: Vec<DVec3>,
    /// The faces it divides; `None` where the solid states no faces or the edge is a rim.
    pub faces: [Option<usize>; 2],
}

/// What a CAD face is.
#[derive(Clone, Debug, PartialEq)]
pub enum FaceKind {
    Plane { n: DVec3, thru: DVec3 },
    Cylinder { r: f64, axis: DVec3, dir: DVec3 },
    Curved { near: DVec3 },
}

/// What an edge chain is.
#[derive(Clone, Debug, PartialEq)]
pub enum EdgeKind {
    Straight { a: DVec3, b: DVec3 },
    Arc { a: DVec3, b: DVec3, center: DVec3, axis: DVec3, r: f64, length: f64 },
    Circle { center: DVec3, d: f64, axis: DVec3, circumference: f64 },
    Curve { a: DVec3, b: DVec3, length: f64 },
}

fn v(p: [f32; 3]) -> DVec3 {
    DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)
}

fn arr(p: DVec3) -> [f64; 3] {
    [p.x, p.y, p.z]
}

impl Probe {
    pub fn new(solid: Arc<Solid>) -> Probe {
        let boxes = solid
            .indices
            .chunks(CHUNK * 3)
            .map(|run| {
                let mut b = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
                for &i in run {
                    let p = solid.positions[i as usize];
                    for k in 0..3 {
                        b[k] = b[k].min(p[k] as f64);
                        b[k + 3] = b[k + 3].max(p[k] as f64);
                    }
                }
                b
            })
            .collect();
        Probe { solid, boxes, chains: OnceLock::new(), regions: OnceLock::new() }
    }

    fn corners(&self, t: usize) -> [DVec3; 3] {
        let s = &self.solid;
        [0, 1, 2].map(|k| v(s.positions[s.indices[t * 3 + k] as usize]))
    }

    /// The nearest triangle the ray from `from` along unit `dir` meets, either side.
    pub fn cast(&self, from: DVec3, dir: DVec3) -> Option<RayHit> {
        self.cast_kept(from, dir, |_| true)
    }

    /// `cast`, taking only meetings at points `keep` lets through (those a cut leaves).
    pub fn cast_kept(&self, from: DVec3, dir: DVec3, keep: impl Fn(DVec3) -> bool) -> Option<RayHit> {
        let inv = DVec3::ONE / dir;
        let mut best: Option<RayHit> = None;
        let triangles = self.solid.indices.len() / 3;
        for (c, b) in self.boxes.iter().enumerate() {
            let far = best.map_or(f64::INFINITY, |h| h.distance);
            let (mut t0, mut t1) = (0.0f64, far);
            for a in 0..3 {
                let (mut n, mut f) = ((b[a] - from[a]) * inv[a], (b[a + 3] - from[a]) * inv[a]);
                if n > f {
                    std::mem::swap(&mut n, &mut f);
                }
                if n.is_nan() {
                    n = f64::NEG_INFINITY;
                }
                if f.is_nan() {
                    f = f64::INFINITY;
                }
                t0 = t0.max(n);
                t1 = t1.min(f);
            }
            if t0 > t1 {
                continue;
            }
            for t in c * CHUNK..((c + 1) * CHUNK).min(triangles) {
                let [a, b, cc] = self.corners(t);
                let (e1, e2) = (b - a, cc - a);
                let p = dir.cross(e2);
                let det = e1.dot(p);
                if det.abs() < 1e-12 {
                    continue;
                }
                let s = from - a;
                let u = s.dot(p) / det;
                if !(0.0..=1.0).contains(&u) {
                    continue;
                }
                let q = s.cross(e1);
                let w = dir.dot(q) / det;
                if w < 0.0 || u + w > 1.0 {
                    continue;
                }
                let d = e2.dot(q) / det;
                if d > 1e-9 && best.is_none_or(|h| d < h.distance) && keep(from + dir * d) {
                    best = Some(RayHit { distance: d, triangle: t, point: from + dir * d });
                }
            }
        }
        best
    }

    /// The triangle nearest `p`, and how far it is.
    pub fn nearest(&self, p: DVec3) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64)> = None;
        let triangles = self.solid.indices.len() / 3;
        for (c, b) in self.boxes.iter().enumerate() {
            let reach = best.map_or(f64::INFINITY, |(_, d)| d);
            let outside = (0..3).map(|k| (b[k] - p[k]).max(p[k] - b[k + 3]).max(0.0)).map(|d| d * d).sum::<f64>().sqrt();
            if outside > reach {
                continue;
            }
            for t in c * CHUNK..((c + 1) * CHUNK).min(triangles) {
                let d = closest_on_triangle(p, self.corners(t)).distance(p);
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((t, d));
                }
            }
        }
        best
    }

    /// The CAD face holding triangle `t`, as its index and inclusive triangle range.
    pub fn face(&self, t: usize) -> Option<(usize, [u32; 2])> {
        let f = self.solid.face_of(t as u32)?;
        Some((f, self.solid.faces[f]))
    }

    /// The face-like region of triangle `t` on a solid that states no faces, as `bomcad pick
    /// read` finds it: the flat region around it (neighbours within 1° of its normal and within
    /// 0.05 mm of its plane); when that holds fewer than three triangles and the smooth region
    /// around `t`, bounded by 30° creases, holds more, `t` is a facet of a curved surface and the
    /// region is that smooth one.
    /// Sorted triangle indices.
    pub fn region(&self, t: usize) -> Vec<u32> {
        let r = self.regions.get_or_init(|| regions(&self.solid));
        let grow = |joins: &dyn Fn(usize, usize) -> bool| {
            let mut seen = vec![false; r.normals.len()];
            let (mut stack, mut out) = (vec![t], Vec::new());
            seen[t] = true;
            while let Some(i) = stack.pop() {
                out.push(i as u32);
                for w in r.corners[i] {
                    for &j in &r.at_vertex[w as usize] {
                        let j = j as usize;
                        if !seen[j] && joins(i, j) {
                            seen[j] = true;
                            stack.push(j);
                        }
                    }
                }
            }
            out.sort_unstable();
            out
        };
        let (n, origin) = (r.normals[t], self.corners(t)[0]);
        let flat = grow(&|_, j| r.normals[j].dot(n) >= FLAT_COS && self.corners(j).iter().all(|p| (*p - origin).dot(n).abs() <= FLAT_OFF));
        if flat.len() >= FLAT_MIN_TRIANGLES {
            return flat;
        }
        let smooth = grow(&|i, j| r.normals[i].dot(r.normals[j]) >= CREASE_COS);
        if smooth.len() > flat.len() { smooth } else { flat }
    }

    /// What the CAD face over triangles `first..=last` is: a plane when its normals agree and its
    /// points are coplanar, a cylinder when an axis square to every normal exists and its points
    /// ring that axis at one radius, else curved.
    pub fn face_kind(&self, [first, last]: [u32; 2]) -> FaceKind {
        let last = (last as usize).min(self.solid.indices.len() / 3 - 1);
        let stride = (last + 1 - first as usize).div_ceil(300).max(1);
        self.kind_of(&(first as usize..=last).step_by(stride).collect::<Vec<_>>(), true)
    }

    /// [`Self::face_kind`] of a region's triangles, such as [`Self::region`] gives, read from the
    /// triangles' own normals: a file without faces often smooths its vertex normals across
    /// edges.
    pub fn region_kind(&self, triangles: &[u32]) -> FaceKind {
        let stride = triangles.len().div_ceil(300).max(1);
        self.kind_of(&triangles.iter().step_by(stride).map(|&t| t as usize).collect::<Vec<_>>(), false)
    }

    /// The kind of the face over `sample`'s triangles, from the vertex normals when
    /// `vertex_normals`, else from the triangles' own.
    fn kind_of(&self, sample: &[usize], vertex_normals: bool) -> FaceKind {
        let s = &self.solid;
        let mut seen = std::collections::HashSet::new();
        let (mut pts, mut nrms) = (Vec::new(), Vec::new());
        for &t in sample {
            for k in 0..3 {
                let i = s.indices[t * 3 + k] as usize;
                if !seen.insert(i) {
                    continue;
                }
                pts.push(v(s.positions[i]));
                let n = v(s.normals[i]);
                if vertex_normals && n.length_squared() > 1e-12 {
                    nrms.push(n.normalize());
                }
            }
        }
        let centroid = pts.iter().fold(DVec3::ZERO, |a, p| a + *p) / pts.len().max(1) as f64;
        if pts.len() < 3 {
            return FaceKind::Curved { near: centroid };
        }
        if nrms.is_empty() {
            for &t in sample {
                let [a, b, c] = self.corners(t);
                let n = (b - a).cross(c - a);
                if n.length_squared() > 1e-12 {
                    nrms.push(n.normalize());
                }
            }
            if nrms.is_empty() {
                return FaceKind::Curved { near: centroid };
            }
        }
        let navg = nrms.iter().fold(DVec3::ZERO, |a, n| a + *n);
        if navg.length_squared() > 1e-9 {
            let navg = navg.normalize();
            if nrms.iter().all(|n| n.dot(navg).abs() >= 0.999) {
                let off = pts.iter().map(|p| (*p - centroid).dot(navg).abs()).fold(0.0, f64::max);
                if off < 0.02 {
                    return FaceKind::Plane { n: navg, thru: centroid };
                }
            }
        }
        let mut axis = DVec3::ZERO;
        for n in &nrms[1..] {
            let mut c = nrms[0].cross(*n);
            if c.length_squared() < 1e-6 {
                continue;
            }
            if axis.length_squared() > 0.0 && c.dot(axis) < 0.0 {
                c = -c;
            }
            axis += c;
        }
        if axis.length_squared() > 1e-9 {
            let axis = axis.normalize();
            if nrms.iter().all(|n| n.dot(axis).abs() <= 0.02) {
                let u = axis.cross(if axis.x.abs() > 0.9 { DVec3::Y } else { DVec3::X }).normalize();
                let w = axis.cross(u);
                let xy: Vec<(f64, f64)> = pts.iter().map(|p| ((*p - centroid).dot(u), (*p - centroid).dot(w))).collect();
                if let Some((cx, cy, r)) = kasa(&xy) {
                    let (mut res, mut lo, mut hi) = (0.0f64, (f64::INFINITY, f64::INFINITY), (f64::NEG_INFINITY, f64::NEG_INFINITY));
                    for &(x, y) in &xy {
                        res = res.max((((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r).abs());
                        lo = (lo.0.min(x), lo.1.min(y));
                        hi = (hi.0.max(x), hi.1.max(y));
                    }
                    // The chord is taken across the axis: the axial run of a cylinder is not arc.
                    if round_fit(r, ((hi.0 - lo.0).powi(2) + (hi.1 - lo.1).powi(2)).sqrt(), res) {
                        return FaceKind::Cylinder { r, axis: centroid + u * cx + w * cy, dir: axis };
                    }
                }
            }
        }
        FaceKind::Curved { near: centroid }
    }

    /// The solid's edge chains: where two different CAD faces meet, or, for a solid that states
    /// no faces, its 30° creases and open rims. Vertices are welded on a 1e-4 mm lattice.
    pub fn chains(&self) -> &[Chain] {
        self.chains.get_or_init(|| chains(&self.solid))
    }
}

/// The closest point of a triangle to `p` (Ericson).
fn closest_on_triangle(p: DVec3, [a, b, c]: [DVec3; 3]) -> DVec3 {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

/// Least-squares circle `x² + y² = A·x + B·y + C`: centre and radius.
fn kasa(xy: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    let (mut sxx, mut sxy, mut syy, mut sx, mut sy, mut sxz, mut syz, mut sz) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for &(x, y) in xy {
        let z = x * x + y * y;
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
        sx += x;
        sy += y;
        sxz += x * z;
        syz += y * z;
        sz += z;
    }
    let n = xy.len() as f64;
    let det3 = |m: [f64; 9]| m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6]) + m[2] * (m[3] * m[7] - m[4] * m[6]);
    let d = det3([sxx, sxy, sx, sxy, syy, sy, sx, sy, n]);
    if d.abs() <= 1e-9 {
        return None;
    }
    let a = det3([sxz, sxy, sx, syz, syy, sy, sz, sy, n]) / d;
    let b = det3([sxx, sxz, sx, sxy, syz, sy, sx, sz, n]) / d;
    let c = det3([sxx, sxy, sxz, sxy, syy, syz, sx, sy, sz]) / d;
    let (cx, cy) = (a / 2.0, b / 2.0);
    Some((cx, cy, (c + cx * cx + cy * cy).max(0.0).sqrt()))
}

/// A round fit counts only when its residual is small and the patch subtends enough of the
/// circle for its curvature to have been measured at all.
fn round_fit(radius: f64, span: f64, residual: f64) -> bool {
    if ![radius, span, residual].iter().all(|v| v.is_finite()) || radius <= 1e-3 || span <= 0.0 || residual < 0.0 {
        return false;
    }
    if residual > ROUND_RESIDUAL_MAX.min((0.02 * radius).max(0.05)) {
        return false;
    }
    (2.0 * (span / (2.0 * radius)).min(1.0).asin()).to_degrees() >= ROUND_MIN_SWEEP_DEG
}

/// An arc of radius `r` on chord `c` runs `r·θ` or `r·(2π − θ)`; a path of neither length is no arc.
fn arc_fit(r: f64, chord: f64, path: f64) -> bool {
    if ![r, chord, path].iter().all(|v| v.is_finite()) || r <= 1e-3 || path <= 0.0 || chord < 0.0 || chord > 2.0 * r + ROUND_RESIDUAL_MAX {
        return false;
    }
    let theta = 2.0 * (chord / (2.0 * r)).min(1.0).asin();
    let tol = ARC_LENGTH_MIN.max(ARC_LENGTH_REL * path);
    (path - r * theta).abs() <= tol || (path - r * (std::f64::consts::TAU - theta)).abs() <= tol
}

fn circle_through(p1: DVec3, p2: DVec3, p3: DVec3) -> Option<(DVec3, f64, DVec3)> {
    let (ab, ac) = (p2 - p1, p3 - p1);
    let n = ab.cross(ac);
    let n2 = n.length_squared();
    if n2 < 1e-12 {
        return None;
    }
    let center = p1 + (n.cross(ab) * ac.length_squared() + ac.cross(n) * ab.length_squared()) / (2.0 * n2);
    Some((center, center.distance(p1), n.normalize()))
}

/// What a chain of points is: a circle when it closes, straight when every point lies on its
/// chord, an arc when a circle through its ends and middle holds every point, else a curve.
pub fn edge_kind(points: &[DVec3]) -> EdgeKind {
    let (a, b) = (points[0], points[points.len() - 1]);
    let length: f64 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
    let segments = points.len() - 1;
    if points.len() > 2 && a.distance(b) < 1e-3 {
        let center = points[..segments].iter().fold(DVec3::ZERO, |s, p| s + *p) / segments as f64;
        let r = points[..segments].iter().map(|p| p.distance(center)).sum::<f64>() / segments as f64;
        let k = (segments / 4).max(1);
        let axis = (points[0] - center).cross(points[k] - center).normalize_or_zero();
        return EdgeKind::Circle { center, d: r * 2.0, axis, circumference: length };
    }
    let ab = b - a;
    let l2 = ab.length_squared();
    if l2 > 0.0 && points.iter().all(|p| p.distance(a + ab * ((*p - a).dot(ab) / l2)) < STRAIGHT_TOL) {
        return EdgeKind::Straight { a, b };
    }
    if let Some((center, r, axis)) = circle_through(a, points[points.len() / 2], b) {
        let (mut residual, mut lo, mut hi) = (0.0f64, a, a);
        for p in points {
            residual = residual.max((p.distance(center) - r).abs());
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        if round_fit(r, hi.distance(lo), residual) && arc_fit(r, a.distance(b), length) {
            return EdgeKind::Arc { a, b, center, axis, r, length };
        }
    }
    EdgeKind::Curve { a, b, length }
}

fn regions(solid: &Solid) -> Regions {
    let mut weld: HashMap<[i64; 3], u32> = HashMap::with_capacity(solid.positions.len());
    let id: Vec<u32> = solid
        .positions
        .iter()
        .map(|p| {
            let next = weld.len() as u32;
            *weld.entry(p.map(|c| (c as f64 * 1e4).round() as i64)).or_insert(next)
        })
        .collect();
    let mut at_vertex = vec![Vec::new(); weld.len()];
    let (mut corners, mut normals) = (Vec::new(), Vec::new());
    for (t, tri) in solid.indices.chunks_exact(3).enumerate() {
        let w = [0, 1, 2].map(|k| id[tri[k] as usize]);
        for k in w {
            at_vertex[k as usize].push(t as u32);
        }
        let [a, b, c] = [0, 1, 2].map(|k| v(solid.positions[tri[k] as usize]));
        corners.push(w);
        normals.push((b - a).cross(c - a).normalize_or_zero());
    }
    for list in &mut at_vertex {
        list.dedup();
    }
    Regions { corners, normals, at_vertex }
}

fn chains(solid: &Solid) -> Vec<Chain> {
    let mut weld: HashMap<[i64; 3], u32> = HashMap::with_capacity(solid.positions.len());
    let mut welded: Vec<DVec3> = Vec::new();
    let id: Vec<u32> = solid
        .positions
        .iter()
        .map(|p| {
            let key = p.map(|c| (c as f64 * 1e4).round() as i64);
            *weld.entry(key).or_insert_with(|| {
                welded.push(v(*p));
                welded.len() as u32 - 1
            })
        })
        .collect();
    let triangles = solid.indices.len() / 3;
    // Each undirected welded segment once, with the triangles on either side.
    let mut segs: HashMap<(u32, u32), (usize, Option<usize>)> = HashMap::with_capacity(solid.indices.len());
    for t in 0..triangles {
        let w = [0, 1, 2].map(|k| id[solid.indices[t * 3 + k] as usize]);
        if w[0] == w[1] || w[1] == w[2] || w[0] == w[2] {
            continue;
        }
        for k in 0..3 {
            let key = (w[k].min(w[(k + 1) % 3]), w[k].max(w[(k + 1) % 3]));
            segs.entry(key).and_modify(|e| if e.1.is_none() { e.1 = Some(t) }).or_insert((t, None));
        }
    }
    let normal = |t: usize| {
        let [a, b, c] = [0, 1, 2].map(|k| v(solid.positions[solid.indices[t * 3 + k] as usize]));
        (b - a).cross(c - a).normalize_or_zero()
    };
    let mut groups: HashMap<(Option<usize>, Option<usize>), Vec<(u32, u32)>> = HashMap::new();
    let faced = !solid.faces.is_empty();
    let mut keys: Vec<(&(u32, u32), &(usize, Option<usize>))> = segs.iter().collect();
    keys.sort_unstable_by_key(|(k, _)| **k);
    for (&(a, b), &(t0, t1)) in keys {
        if faced {
            let f0 = solid.face_of(t0 as u32);
            let f1 = t1.and_then(|t| solid.face_of(t as u32));
            if t1.is_some() && f0 == f1 {
                continue;
            }
            let pair = if f0 <= f1 { (f0, f1) } else { (f1, f0) };
            groups.entry(pair).or_default().push((a, b));
        } else {
            if let Some(t1) = t1
                && normal(t0).dot(normal(t1)) > CREASE_COS
            {
                continue;
            }
            groups.entry((None, None)).or_default().push((a, b));
        }
    }
    let mut out = Vec::new();
    let mut pairs: Vec<_> = groups.into_iter().collect();
    pairs.sort_unstable_by_key(|(k, _)| *k);
    for ((f0, f1), list) in pairs {
        for path in chain_segments(&list) {
            out.push(Chain { points: path.iter().map(|&i| welded[i as usize]).collect(), faces: [f0, f1] });
        }
    }
    out
}

/// Segments chained into paths: a path walks through vertices joined to exactly two segments
/// and stops anywhere else; a closed loop returns to its start.
fn chain_segments(segs: &[(u32, u32)]) -> Vec<Vec<u32>> {
    let mut adj: HashMap<u32, Vec<(u32, usize)>> = HashMap::new();
    for (i, &(a, b)) in segs.iter().enumerate() {
        adj.entry(a).or_default().push((b, i));
        adj.entry(b).or_default().push((a, i));
    }
    let mut used = vec![false; segs.len()];
    let mut nodes: Vec<u32> = adj.keys().copied().collect();
    nodes.sort_unstable();
    let starts: Vec<u32> = nodes.iter().copied().filter(|n| adj[n].len() != 2).chain(nodes.iter().copied()).collect();
    let mut out = Vec::new();
    for start in starts {
        while let Some(&(mut to, mut i)) = adj[&start].iter().find(|(_, i)| !used[*i]) {
            let mut path = vec![start];
            loop {
                used[i] = true;
                path.push(to);
                let around = &adj[&to];
                if around.len() != 2 {
                    break;
                }
                match around.iter().find(|(_, j)| !used[*j]) {
                    Some(&(next, j)) => (to, i) = (next, j),
                    None => break,
                }
            }
            if path.len() >= 2 {
                out.push(path);
            }
        }
    }
    out
}

/// The pick a face kind is written as.
pub fn face_pick(kind: &FaceKind) -> Pick {
    match kind {
        FaceKind::Plane { n, thru } => Pick::Plane { n: arr(*n), thru: arr(*thru), label: None, text: None },
        FaceKind::Cylinder { r, axis, dir } => Pick::Cylinder { r: *r, axis: arr(*axis), dir: arr(*dir), label: None, text: None },
        FaceKind::Curved { near } => Pick::Curved { near: arr(*near), label: None, text: None },
    }
}

/// The pick an edge kind is written as; a free curve, which the grammar has no line for, is the
/// point clicked with its length in words.
pub fn edge_pick(kind: &EdgeKind, point: DVec3) -> Pick {
    match kind {
        EdgeKind::Straight { a, b } => Pick::Straight { a: arr(*a), b: arr(*b), label: None, text: None },
        EdgeKind::Arc { a, b, center, axis, r, length } => {
            Pick::Arc { a: arr(*a), b: arr(*b), center: arr(*center), axis: arr(*axis), r: *r, length: *length, label: None, text: None }
        }
        EdgeKind::Circle { center, d, axis, circumference } => {
            Pick::Circle { center: arr(*center), d: *d, axis: arr(*axis), circumference: *circumference, label: None, text: None }
        }
        EdgeKind::Curve { length, .. } => {
            Pick::Click { point: arr(point), text: Some(format!("curved edge · {} mm", bomcad_pick::format::fnum(*length))) }
        }
    }
}

/// A few words for a face or edge: what the app shows beside the solid's name.
pub fn face_words(kind: &FaceKind) -> String {
    match kind {
        FaceKind::Plane { .. } => "plane".into(),
        FaceKind::Cylinder { r, .. } => format!("cylinder ⌀{}", bomcad_pick::format::fnum(r * 2.0)),
        FaceKind::Curved { .. } => "curved face".into(),
    }
}

pub fn edge_words(kind: &EdgeKind) -> String {
    use bomcad_pick::format::fnum;
    match kind {
        EdgeKind::Straight { a, b } => format!("straight edge {} mm", fnum(a.distance(*b))),
        EdgeKind::Arc { r, .. } => format!("arc r={}", fnum(*r)),
        EdgeKind::Circle { d, .. } => format!("circle ⌀{}", fnum(*d)),
        EdgeKind::Curve { length, .. } => format!("curved edge {} mm", fnum(*length)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quarter_circle_is_an_arc_and_a_closed_ring_a_circle() {
        let ring: Vec<DVec3> = (0..=32).map(|i| {
            let t = i as f64 / 32.0 * std::f64::consts::TAU;
            DVec3::new(5.0 * t.cos(), 5.0 * t.sin(), 2.0)
        }).collect();
        match edge_kind(&ring) {
            EdgeKind::Circle { center, d, .. } => {
                assert!(center.distance(DVec3::new(0.0, 0.0, 2.0)) < 1e-9);
                assert!((d - 10.0).abs() < 0.05, "a 32-gon's mean radius is near 5: {d}");
            }
            other => panic!("{other:?}"),
        }
        let quarter = &ring[..9];
        match edge_kind(quarter) {
            EdgeKind::Arc { r, center, .. } => {
                assert!((r - 5.0).abs() < 1e-9);
                assert!(center.distance(DVec3::new(0.0, 0.0, 2.0)) < 1e-9);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(edge_kind(&[DVec3::ZERO, DVec3::new(1.0, 1.0, 0.0), DVec3::new(2.0, 2.0, 0.0)]), EdgeKind::Straight { .. }));
    }

    #[test]
    fn a_ray_meets_the_near_face_of_a_box() {
        let mut s = Solid { name: "cube".into(), ..Solid::default() };
        for (p, n) in [([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]), ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0]), ([0.0, 1.0, 0.0], [0.0, 0.0, -1.0])] {
            s.positions.push(p);
            s.normals.push(n);
        }
        s.indices = vec![0, 2, 1];
        let probe = Probe::new(Arc::new(s));
        let hit = probe.cast(DVec3::new(0.25, 0.25, 5.0), DVec3::new(0.0, 0.0, -1.0)).unwrap();
        assert!((hit.distance - 5.0).abs() < 1e-12 && hit.triangle == 0);
        assert!(probe.cast(DVec3::new(0.75, 0.75, 5.0), DVec3::new(0.0, 0.0, -1.0)).is_none());
        let (t, d) = probe.nearest(DVec3::new(0.25, 0.25, 3.0)).unwrap();
        assert_eq!(t, 0);
        assert!((d - 3.0).abs() < 1e-12);
        assert_eq!(probe.face_kind([0, 0]), FaceKind::Plane { n: DVec3::new(0.0, 0.0, -1.0), thru: DVec3::new(1.0 / 3.0, 1.0 / 3.0, 0.0) });
    }
}
