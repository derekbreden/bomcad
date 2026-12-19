//! One side of a fit: its solids' own triangles, its outer surface where it meets the other
//! side, and its closed volume.
use anyhow::{Result, ensure};
use bomcad_manifold::Manifold;
use bomcad_query::{Prepared, geometry::Mesh};
use parry3d_f64::{
    math::{Isometry, Point, Vector},
    partitioning::BvhNode,
    query::{self, ClosestPoints, PointQueryWithLocation},
    shape::{TriMesh, TriMeshFlags, Triangle},
};
use std::{
    cell::Cell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// A box, lowest and highest corner.
pub(crate) type Bounds = [[f64; 3]; 2];

/// The solids of one side.
pub(crate) struct Side {
    /// File index of each solid.
    pub solids: Vec<usize>,
    /// Each solid's own triangles, in the scene's numbering, wound outward.
    pub meshes: Vec<Arc<Mesh>>,
    /// The outer surface within the box where the sides meet: the union of the closed solids
    /// when every solid is closed (merged vertices, outward pseudo-normals), otherwise the
    /// solids' own triangles. `None` when no triangle lies in that box.
    pub surface: Option<TriMesh>,
    /// The closed volume, or why there is none.
    pub volume: std::result::Result<Manifold, String>,
}

impl Side {
    /// The side made of `solids`, its surface kept within `near`.
    pub fn new(prepared: &Prepared, solids: &[usize], near: Bounds) -> Result<Side> {
        ensure!(!solids.is_empty(), "a side of a fit needs at least one solid");
        let meshes = solids.iter().map(|&i| prepared.mesh(i)).collect::<Result<Vec<_>>>()?;
        let volume = meshes
            .iter()
            .map(|m| m.solid().map(|s| s.clone()).map_err(|e| format!("{e:#}")))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map(|parts| if parts.len() == 1 { parts[0].clone() } else { Manifold::batch_union(&parts) });
        let surface = match &volume {
            Ok(solid) => {
                let (v, stride, idx) = solid.to_mesh_f64();
                let points: Vec<Point<f64>> = v.chunks_exact(stride).map(|p| Point::new(p[0], p[1], p[2])).collect();
                let triangles: Vec<[u32; 3]> = idx.chunks_exact(3).map(|t| [t[0] as u32, t[1] as u32, t[2] as u32]).collect();
                crop(&points, &triangles, near, TriMeshFlags::ORIENTED)?
            }
            Err(_) => {
                let mut points = Vec::new();
                let mut triangles = Vec::new();
                for mesh in &meshes {
                    let base = points.len() as u32;
                    points.extend_from_slice(mesh.shape.vertices());
                    triangles.extend(mesh.shape.indices().iter().map(|t| t.map(|i| i + base)));
                }
                crop(&points, &triangles, near, TriMeshFlags::empty())?
            }
        };
        Ok(Side { solids: solids.to_vec(), meshes, surface, volume })
    }

    /// A solid `a` may run into: its own triangles only. Every crossing of it counts.
    pub fn surroundings(prepared: &Prepared, solid: usize) -> Result<Side> {
        Ok(Side {
            solids: vec![solid],
            meshes: vec![prepared.mesh(solid)?],
            surface: None,
            volume: Err("surroundings are not built as solids".into()),
        })
    }

    pub fn closed(&self) -> bool {
        self.volume.is_ok()
    }

    /// Lowest and highest corner of the solids' own triangles.
    pub fn bounds(&self) -> Bounds {
        let mut out = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
        for m in &self.meshes {
            let b = m.shape.local_aabb();
            for k in 0..3 {
                out[0][k] = out[0][k].min(b.mins[k]);
                out[1][k] = out[1][k].max(b.maxs[k]);
            }
        }
        out
    }

    /// Signed distance from `p` to this side's surface near the other side, and the nearest
    /// surface point. Negative inside, when the side is closed; never negative otherwise.
    pub fn signed(&self, p: &Point<f64>) -> (f64, Point<f64>) {
        let Some(surface) = &self.surface else {
            return (f64::INFINITY, *p);
        };
        let (projection, _) = surface.project_local_point_and_get_location(p, false);
        let d = (p - projection.point).norm();
        let inside = self.closed() && projection.is_inside && d > 0.0;
        (if inside { -d } else { d }, projection.point)
    }

    /// Whether `p` lies inside one of the solids: an odd number of crossings along a ray.
    pub fn inside(&self, p: &Point<f64>) -> bool {
        let d = Vector::new(0.5773, 0.5774, 0.5775).normalize();
        self.meshes.iter().any(|m| crate::sweep::crossings(&m.shape, p, &d) % 2 == 1)
    }

    /// Every vertex of this side's own triangles.
    pub fn vertices(&self) -> impl Iterator<Item = &Point<f64>> {
        self.meshes.iter().flat_map(|m| m.shape.vertices().iter())
    }
}

/// The triangles whose boxes meet `near`, with their vertices compacted; `None` when there are none.
fn crop(points: &[Point<f64>], triangles: &[[u32; 3]], near: Bounds, flags: TriMeshFlags) -> Result<Option<TriMesh>> {
    let mut remap = vec![u32::MAX; points.len()];
    let mut kept_points = Vec::new();
    let mut kept = Vec::new();
    for t in triangles {
        let corners = t.map(|i| points[i as usize]);
        let outside = (0..3).any(|k| {
            let tri_lo = corners[0][k].min(corners[1][k]).min(corners[2][k]);
            let tri_hi = corners[0][k].max(corners[1][k]).max(corners[2][k]);
            crate::clearance::intervals_disjoint(
                tri_lo.total_cmp(&near[1][k]),
                near[0][k].total_cmp(&tri_hi),
            )
        });
        if outside {
            continue;
        }
        kept.push(t.map(|i| {
            if remap[i as usize] == u32::MAX {
                remap[i as usize] = kept_points.len() as u32;
                kept_points.push(points[i as usize]);
            }
            remap[i as usize]
        }));
    }
    if kept.is_empty() {
        return Ok(None);
    }
    Ok(Some(TriMesh::with_flags(kept_points, kept, flags)?))
}

pub(crate) fn unit_normal(t: &Triangle) -> Vector<f64> {
    let n = (t.b - t.a).cross(&(t.c - t.a));
    let length = n.norm();
    if length > 0.0 { n / length } else { Vector::zeros() }
}

fn box_gap(n1: &BvhNode, n2: &BvhNode) -> f64 {
    let (lo1, hi1, lo2, hi2) = (n1.mins(), n1.maxs(), n2.mins(), n2.maxs());
    (0..3).map(|k| (lo2[k] - hi1[k]).max(lo1[k] - hi2[k]).max(0.0).powi(2)).sum::<f64>().sqrt()
}

/// The least distance between two triangle surfaces, and the closest point on each, given an
/// upper bound `seed` on it (a distance measured from a point of one surface to the other).
/// Each triangle of `a` is searched against `b`'s tree in parallel; boxes farther apart than the
/// best pair so far are never opened.
pub(crate) fn closest_within(a: &TriMesh, b: &TriMesh, seed: f64) -> Option<(f64, Point<f64>, Point<f64>)> {
    let best = AtomicU64::new(seed.max(0.0).to_bits());
    let found = Mutex::new(None::<(f64, u32, u32)>);
    let ids: Vec<u32> = (0..a.num_triangles() as u32).collect();
    let chunks: Vec<&[u32]> = ids.chunks(1024).collect();
    crate::parallel(&chunks, |chunk| {
        for &i in *chunk {
            let ta = a.triangle(i);
            let bx = ta.local_aabb();
            let gap = |n: &BvhNode| {
                let (lo, hi) = (n.mins(), n.maxs());
                (0..3).map(|k| (lo[k] - bx.maxs[k]).max(bx.mins[k] - hi[k]).max(0.0).powi(2)).sum::<f64>().sqrt()
            };
            let limit = || f64::from_bits(best.load(Ordering::Relaxed));
            for j in b.bvh().leaves(|n: &BvhNode| gap(n) <= limit()) {
                let Ok(d) = query::distance(&Isometry::identity(), &ta, &Isometry::identity(), &b.triangle(j)) else {
                    continue;
                };
                if d <= limit() {
                    best.fetch_min(d.to_bits(), Ordering::Relaxed);
                    let mut held = found.lock().unwrap_or_else(|e| e.into_inner());
                    if held.is_none_or(|(f, _, _)| d < f) {
                        *held = Some((d, i, j));
                    }
                }
            }
        }
    });
    let (d, i, j) = found.into_inner().unwrap_or_else(|e| e.into_inner())?;
    Some(points(a, b, d, i, j))
}

fn points(a: &TriMesh, b: &TriMesh, d: f64, i: u32, j: u32) -> (f64, Point<f64>, Point<f64>) {
    let (ta, tb) = (a.triangle(i), b.triangle(j));
    match query::closest_points(&Isometry::identity(), &ta, &Isometry::identity(), &tb, f64::MAX) {
        Ok(ClosestPoints::WithinMargin(pa, pb)) => ((pa - pb).norm(), pa, pb),
        _ => {
            let at = crossing(&ta, &tb).unwrap_or(ta.a);
            (d, at, at)
        }
    }
}

/// The least distance between two triangle surfaces, and the closest point on each. Both trees
/// descend together; two boxes farther apart than the best pair so far are never opened.
pub(crate) fn closest(a: &TriMesh, b: &TriMesh) -> Option<(f64, Point<f64>, Point<f64>)> {
    let (ba, bb) = (a.local_aabb(), b.local_aabb());
    let lower = (0..3)
        .map(|k| (bb.mins[k] - ba.maxs[k]).max(ba.mins[k] - bb.maxs[k]).max(0.0).powi(2))
        .sum::<f64>()
        .sqrt();
    let mut reach: f64 = 0.1;
    while reach.is_finite() {
        let best = Cell::new(lower + reach);
        let mut found = None;
        for (i, j) in a.bvh().leaf_pairs(b.bvh(), |n1, n2| box_gap(n1, n2) <= best.get()) {
            let (ta, tb) = (a.triangle(i), b.triangle(j));
            let Ok(d) = query::distance(&Isometry::identity(), &ta, &Isometry::identity(), &tb) else {
                continue;
            };
            if d <= best.get() && found.is_none_or(|(f, _, _)| d < f) {
                best.set(d);
                found = Some((d, i, j));
                if d == 0.0 {
                    break;
                }
            }
        }
        if let Some((d, i, j)) = found {
            return Some(points(a, b, d, i, j));
        }
        reach *= 4.0;
    }
    None
}

/// The least distance between the solids' own triangles of two sides.
pub(crate) fn closest_sides(a: &Side, b: &Side) -> Option<(f64, Point<f64>, Point<f64>)> {
    a.meshes
        .iter()
        .flat_map(|ma| b.meshes.iter().filter_map(|mb| closest(&ma.shape, &mb.shape)))
        .min_by(|x, y| x.0.total_cmp(&y.0))
}

/// A point where an edge of one triangle passes through the other.
fn crossing(a: &Triangle, b: &Triangle) -> Option<Point<f64>> {
    let edges = |t: &Triangle| [(t.a, t.b), (t.b, t.c), (t.c, t.a)];
    for (s, t) in [(a, b), (b, a)] {
        for (p, q) in edges(s) {
            let d = q - p;
            let length = d.norm();
            if length == 0.0 {
                continue;
            }
            if let Some(h) = crate::sweep::hit(&p, &(d / length), t)
                && (-1e-9..=length + 1e-9).contains(&h)
            {
                return Some(p + d / length * h);
            }
        }
    }
    None
}
