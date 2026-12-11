//! The meeting region: the patch of each side's surface within a band of the other side, refined
//! and measured at every vertex.
use crate::side::{Side, unit_normal};
use parry3d_f64::{
    math::{Point, Vector},
    partitioning::BvhNode,
    shape::Triangle,
};
use serde::Serialize;
use std::collections::HashMap;

/// The patch of one side's surface that lies within the band of the other side.
///
/// Layout for drawing: `positions` and `clearance` are per vertex; `indices` holds three vertex
/// numbers per triangle, wound as the solid's own triangle (outward); `source` is per triangle.
/// Vertices are shared between triangles cut from the same source triangle and along source
/// edges both neighbours split alike; elsewhere neighbouring source triangles may meet at
/// T-junctions.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Patch {
    /// World millimetres.
    #[serde(skip)]
    pub positions: Vec<[f32; 3]>,
    /// Signed clearance at each vertex, mm: the distance to the other side's surface, negative
    /// where the vertex lies inside the other side. Never negative when the other side is not a
    /// closed solid.
    #[serde(skip)]
    pub clearance: Vec<f32>,
    #[serde(skip)]
    pub indices: Vec<u32>,
    /// For each triangle: the file index of the solid it was cut from, and that solid's triangle.
    #[serde(skip)]
    pub source: Vec<[u32; 2]>,
    /// Outward unit normal of each triangle.
    #[serde(skip)]
    pub(crate) normals: Vec<Vector<f64>>,
    pub triangles: usize,
    pub vertices: usize,
    pub area_mm2: f64,
    /// Area of the patch per clearance bin.
    pub histogram: Histogram,
}

/// Area in mm² per clearance bin. Bin `i` holds triangles whose mean vertex clearance lies in
/// `[start_mm + i * bin_mm, start_mm + (i + 1) * bin_mm)`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Histogram {
    pub start_mm: f64,
    pub bin_mm: f64,
    pub area_mm2: Vec<f64>,
}

impl Patch {
    /// The area of each triangle, mm².
    pub fn triangle_areas(&self) -> Vec<f64> {
        self.indices
            .chunks_exact(3)
            .map(|t| {
                let v: Vec<Vector<f64>> = t.iter().map(|&i| Vector::from(self.positions[i as usize].map(f64::from))).collect();
                (v[1] - v[0]).cross(&(v[2] - v[0])).norm() / 2.0
            })
            .collect()
    }
}

impl Histogram {
    /// The bin holding the most area: its clearance range and its area.
    pub fn mode(&self) -> Option<([f64; 2], f64)> {
        let (i, area) = self.area_mm2.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
        let lo = self.start_mm + i as f64 * self.bin_mm;
        Some(([lo, lo + self.bin_mm], area))
    }

    /// The lowest bin holding any area: its clearance range and its area.
    pub fn lowest(&self) -> Option<([f64; 2], f64)> {
        let i = self.area_mm2.iter().position(|&a| a > 0.0)?;
        let lo = self.start_mm + i as f64 * self.bin_mm;
        Some(([lo, lo + self.bin_mm], self.area_mm2[i]))
    }
}

/// The triangles of `side`'s own solids whose boxes come within `band` of a triangle box of
/// `other`'s surface, as (mesh, triangle).
fn near(side: &Side, other: &Side, band: f64) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    let Some(surface) = &other.surface else {
        return out;
    };
    for (k, mesh) in side.meshes.iter().enumerate() {
        let ids: Vec<u32> = (0..mesh.shape.num_triangles() as u32).collect();
        let marked = crate::parallel_map(&ids, |&t| {
            let b = mesh.shape.triangle(t).local_aabb();
            let gap = |n: &BvhNode| {
                let (lo, hi) = (n.mins(), n.maxs());
                (0..3).map(|k| (lo[k] - b.maxs[k]).max(b.mins[k] - hi[k]).max(0.0).powi(2)).sum::<f64>().sqrt()
            };
            surface.bvh().leaves(|n: &BvhNode| gap(n) <= band).next().is_some()
        });
        out.extend(ids.iter().zip(marked).filter(|(_, m)| *m).map(|(&t, _)| (k, t)));
    }
    out
}

/// Splits a triangle across its longest edge until no edge is longer than `edge`, and hands each
/// piece to `emit` as three vertex numbers. `points` grows with the midpoints; `midpoints`
/// remembers them so a neighbour splitting the same edge reuses the vertex.
fn bisect(
    corners: [u32; 3],
    edge: f64,
    points: &mut Vec<Point<f64>>,
    midpoints: &mut HashMap<(u32, u32), u32>,
    emit: &mut impl FnMut([u32; 3]),
) {
    let mut stack = vec![corners];
    while let Some(t) = stack.pop() {
        let length = |i: usize| (points[t[(i + 1) % 3] as usize] - points[t[i] as usize]).norm();
        let (longest, size) = (0..3).map(|i| (i, length(i))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0));
        if size <= edge {
            emit(t);
            continue;
        }
        let (p, q, r) = (t[longest], t[(longest + 1) % 3], t[(longest + 2) % 3]);
        let key = (p.min(q), p.max(q));
        let m = *midpoints.entry(key).or_insert_with(|| {
            points.push(Point::from((points[p as usize].coords + points[q as usize].coords) / 2.0));
            points.len() as u32 - 1
        });
        stack.push([p, m, r]);
        stack.push([m, q, r]);
    }
}

/// How many triangles refining `triangles` to `edge` makes.
fn count(triangles: &[Triangle], edge: f64) -> usize {
    let mut total = 0;
    for t in triangles {
        let mut points = vec![t.a, t.b, t.c];
        let mut midpoints = HashMap::new();
        bisect([0, 1, 2], edge, &mut points, &mut midpoints, &mut |_| total += 1);
    }
    total
}

/// The edge length the refinement uses: `edge`, or longer when `edge` would make more than
/// `budget` triangles over all `sets`. `None` when even the source triangles exceed the budget.
pub(crate) fn edge_for(sets: &[&[Triangle]], edge: f64, budget: usize) -> Option<f64> {
    let source: usize = sets.iter().map(|s| s.len()).sum();
    if source > budget {
        return None;
    }
    let mut edge = edge;
    for _ in 0..64 {
        let n: usize = sets.iter().map(|s| count(s, edge)).sum();
        if n <= budget {
            return Some(edge);
        }
        edge *= (n as f64 / budget as f64).sqrt().max(1.05);
    }
    Some(f64::INFINITY)
}

/// The source triangles of `side` near `other`, and their outward normals.
pub(crate) struct Near {
    pub at: Vec<(usize, u32)>,
    pub triangles: Vec<Triangle>,
}

pub(crate) fn gather(side: &Side, other: &Side, band: f64) -> Near {
    let at = near(side, other, band);
    let triangles = at.iter().map(|&(k, t)| side.meshes[k].shape.triangle(t)).collect();
    Near { at, triangles }
}

/// Keeps the `budget` source triangles nearest `other`.
pub(crate) fn nearest(near: Near, other: &Side, budget: usize) -> Near {
    let mut order: Vec<(f64, usize)> = near
        .triangles
        .iter()
        .enumerate()
        .map(|(i, t)| (other.signed(&t.center()).0.abs(), i))
        .collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    order.truncate(budget);
    order.sort_by_key(|o| o.1);
    Near {
        at: order.iter().map(|o| near.at[o.1]).collect(),
        triangles: order.iter().map(|o| near.triangles[o.1]).collect(),
    }
}

/// Refines `near` (triangles of `side`) to `edge`, measures every vertex against `other`, and
/// keeps the triangles with a vertex within `band`.
pub(crate) fn patch(side: &Side, near: &Near, other: &Side, band: f64, edge: f64) -> Patch {
    let mut points: Vec<Point<f64>> = Vec::new();
    let mut corner_ids: HashMap<(usize, u32), u32> = HashMap::new();
    let mut midpoints = HashMap::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    let mut source: Vec<[u32; 2]> = Vec::new();
    let mut normals = Vec::new();
    for (&(k, t), tri) in near.at.iter().zip(&near.triangles) {
        let mesh = &side.meshes[k];
        let corners = mesh.shape.indices()[t as usize].map(|v| {
            *corner_ids.entry((k, v)).or_insert_with(|| {
                points.push(mesh.shape.vertices()[v as usize]);
                points.len() as u32 - 1
            })
        });
        let n = unit_normal(tri);
        let solid = side.solids[k] as u32;
        bisect(corners, edge, &mut points, &mut midpoints, &mut |piece| {
            triangles.push(piece);
            source.push([solid, mesh.solid_triangle(t)]);
            normals.push(n);
        });
    }
    let measured: Vec<f64> = crate::parallel_map(&points, |p| other.signed(p).0);
    let mut keep_vertex = vec![u32::MAX; points.len()];
    let mut out = Patch::default();
    let mut tri_clearance = Vec::new();
    let mut tri_area = Vec::new();
    for (i, t) in triangles.iter().enumerate() {
        let c = t.map(|v| measured[v as usize]);
        if c.iter().all(|&c| c > band) {
            continue;
        }
        for &v in t {
            if keep_vertex[v as usize] == u32::MAX {
                keep_vertex[v as usize] = out.positions.len() as u32;
                let p = points[v as usize];
                out.positions.push([p.x as f32, p.y as f32, p.z as f32]);
                out.clearance.push(measured[v as usize] as f32);
            }
            out.indices.push(keep_vertex[v as usize]);
        }
        let [a, b, c3] = t.map(|v| points[v as usize]);
        let area = (b - a).cross(&(c3 - a)).norm() / 2.0;
        out.source.push(source[i]);
        out.normals.push(normals[i]);
        out.area_mm2 += area;
        tri_clearance.push((c[0] + c[1] + c[2]) / 3.0);
        tri_area.push(area);
    }
    out.triangles = out.source.len();
    out.vertices = out.positions.len();
    out.histogram = histogram(&tri_clearance, &tri_area, band);
    out
}

const STEPS: [f64; 14] = [0.001, 0.002, 0.005, 0.01, 0.02, 0.025, 0.05, 0.1, 0.2, 0.25, 0.5, 1.0, 2.0, 5.0];

/// At most 40 bins of a round width, from the lowest clearance to `band`.
fn histogram(clearance: &[f64], area: &[f64], band: f64) -> Histogram {
    let Some(lo) = clearance.iter().copied().reduce(f64::min) else {
        return Histogram::default();
    };
    let span = (band - lo).max(1e-3);
    let bin = STEPS.iter().copied().find(|s| span / s <= 40.0).unwrap_or(span / 40.0);
    let start = (lo / bin).floor() * bin;
    let bins = (((band - start) / bin).ceil() as usize).max(1);
    let mut out = vec![0.0; bins];
    for (c, a) in clearance.iter().zip(area) {
        let i = (((c - start) / bin).floor().max(0.0) as usize).min(bins - 1);
        out[i] += a;
    }
    Histogram { start_mm: start, bin_mm: bin, area_mm2: out }
}
