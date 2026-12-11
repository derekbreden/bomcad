//! Moving one side along a straight line: where it first cuts into something, where it stops
//! cutting, and where it is clear.
use crate::{
    TOUCH_MM,
    side::{Side, unit_normal},
};
use parry3d_f64::{
    math::{Point, Vector},
    partitioning::BvhNode,
    shape::{TriMesh, Triangle},
};
use std::{
    cell::Cell,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// A ray grazing a face closer than this (cosine) neither enters nor leaves it.
const GRAZE: f64 = 1e-9;

/// Distance along the unit ray `o + t d` to the plane of `t`, when the ray meets the triangle.
pub(crate) fn hit(o: &Point<f64>, d: &Vector<f64>, tri: &Triangle) -> Option<f64> {
    let (e1, e2) = (tri.b - tri.a, tri.c - tri.a);
    let p = d.cross(&e2);
    let det = e1.dot(&p);
    let scale = e1.norm() * e2.norm();
    if det.abs() <= 1e-12 * scale {
        return None;
    }
    let s = o - tri.a;
    let u = s.dot(&p) / det;
    let q = s.cross(&e1);
    let v = d.dot(&q) / det;
    let slack = 1e-9;
    if u < -slack || v < -slack || u + v > 1.0 + slack {
        return None;
    }
    Some(e2.dot(&q) / det)
}

fn ray_meets(o: &Point<f64>, d: &Vector<f64>, node: &BvhNode, max: f64) -> bool {
    let (lo, hi) = (node.mins(), node.maxs());
    let pad = 1e-7;
    let (mut near, mut far) = (-pad, max + pad);
    for k in 0..3 {
        if d[k] == 0.0 {
            if o[k] < lo[k] - pad || o[k] > hi[k] + pad {
                return false;
            }
            continue;
        }
        let (t1, t2) = ((lo[k] - pad - o[k]) / d[k], (hi[k] + pad - o[k]) / d[k]);
        near = near.max(t1.min(t2));
        far = far.min(t1.max(t2));
        if near > far {
            return false;
        }
    }
    true
}

/// Which crossings of a surface a ray looks for.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Crossing {
    /// The ray passes from outside to inside: moving this way cuts in.
    Enter,
    /// The ray passes from inside to outside.
    Leave,
}

/// The nearest crossing of `mesh` of the given kind along `o + t d`, `0 <= t <= max`, for a
/// unit `d`. The mesh is wound outward.
pub(crate) fn first(mesh: &TriMesh, o: &Point<f64>, d: &Vector<f64>, max: f64, kind: Crossing) -> Option<f64> {
    let best = Cell::new(max);
    let mut found = None;
    let leaves = mesh.bvh().leaves(|node: &BvhNode| ray_meets(o, d, node, best.get()));
    for t in leaves {
        let triangle = mesh.triangle(t);
        let facing = d.dot(&unit_normal(&triangle));
        let wanted = match kind {
            Crossing::Enter => facing < -GRAZE,
            Crossing::Leave => facing > GRAZE,
        };
        if !wanted {
            continue;
        }
        if let Some(h) = hit(o, d, &triangle) {
            let h = if h < 0.0 && h > -1e-7 { 0.0 } else { h };
            if h >= 0.0 && h <= best.get() {
                best.set(h);
                found = Some(h);
            }
        }
    }
    found
}

/// How many triangles of `mesh` the ray `o + t d`, `t > 0`, passes through.
pub(crate) fn crossings(mesh: &TriMesh, o: &Point<f64>, d: &Vector<f64>) -> usize {
    mesh.bvh()
        .leaves(|node: &BvhNode| ray_meets(o, d, node, f64::INFINITY))
        .filter(|&t| hit(o, d, &mesh.triangle(t)).is_some_and(|h| h > 0.0))
        .count()
}

/// The nearest crossing of any of `side`'s own solids.
fn first_of(side: &Side, o: &Point<f64>, d: &Vector<f64>, max: f64, kind: Crossing) -> Option<f64> {
    side.meshes.iter().filter_map(|m| first(&m.shape, o, d, max, kind)).reduce(f64::min)
}

/// How far `p`, inside `side`, travels along unit `d` before it is outside every solid of the
/// side it was inside.
pub(crate) fn exit(side: &Side, p: &Point<f64>, d: &Vector<f64>) -> Option<f64> {
    let skew = Vector::new(0.5773, 0.5774, 0.5775).normalize();
    side.meshes
        .iter()
        .filter(|m| crossings(&m.shape, p, &skew) % 2 == 1)
        .filter_map(|m| first(&m.shape, p, d, f64::INFINITY, Crossing::Leave))
        .reduce(f64::max)
}

/// A side and the points of it that are cast along the move.
pub(crate) struct Moving<'a> {
    pub side: &'a Side,
    pub points: Vec<Point<f64>>,
}

/// Whether material of `side` lies just behind `p` as it moves along `d`: only then does a
/// crossing ahead of `p` carry new material into what it meets. A point on a trailing face, or a
/// face coincident with what it already cuts into, carries none. An open side cannot say, and
/// counts every point.
fn leading(side: &Side, p: &Point<f64>, d: &Vector<f64>) -> bool {
    !side.closed() || side.inside(&(p - d * TOUCH_MM))
}

/// How far `mover` moves along `d` before it first cuts into an obstacle, up to `max`, and which
/// obstacle. A point of the mover is cast forward into each obstacle; a point of each obstacle is
/// cast backward into the mover. With `any`, the search stops at the first contact found within
/// `max`, which is enough to say a path is blocked. The answer is the distance, the obstacle, and
/// the point of the obstacle met, where it stands before the move.
pub(crate) fn contact(mover: &Moving, obstacles: &[Moving], d: &Vector<f64>, max: f64, any: bool) -> Option<(f64, usize, Point<f64>)> {
    let best = AtomicU64::new(max.to_bits());
    let found = Mutex::new(None::<(f64, usize, Point<f64>)>);
    let stop = AtomicBool::new(false);
    let back = -d;
    let mut jobs: Vec<(usize, bool, &[Point<f64>])> = Vec::new();
    for (k, o) in obstacles.iter().enumerate() {
        for chunk in mover.points.chunks(4096) {
            jobs.push((k, true, chunk));
        }
        for chunk in o.points.chunks(4096) {
            jobs.push((k, false, chunk));
        }
    }
    crate::parallel(&jobs, |&(k, forward, points)| {
        let o = &obstacles[k];
        for p in points {
            if any && stop.load(Ordering::Relaxed) {
                return;
            }
            let limit = f64::from_bits(best.load(Ordering::Relaxed));
            let t = if forward {
                first_of(o.side, p, d, limit, Crossing::Enter).filter(|_| leading(mover.side, p, d))
            } else {
                first_of(mover.side, p, &back, limit, Crossing::Enter).filter(|_| leading(o.side, p, &back))
            };
            if let Some(t) = t {
                best.fetch_min(t.to_bits(), Ordering::Relaxed);
                stop.store(true, Ordering::Relaxed);
                let mut held = found.lock().unwrap_or_else(|e| e.into_inner());
                if held.is_none_or(|(h, _, _)| t < h) {
                    *held = Some((t, k, if forward { p + d * t } else { *p }));
                }
            }
        }
    });
    found.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// The distance along unit `d` at which nothing of `other` lies ahead of or beside `mover` any
/// more: the highest point along `d` of any triangle of `other` whose shadow along `d` meets the
/// shadow of `mover`'s box grown by `beside`, less the lowest point of `mover`. Never negative.
pub(crate) fn clear(mover: &Side, other: &Side, d: &Vector<f64>, beside: f64) -> f64 {
    let (u, v) = across(d);
    let mut lo_d = f64::INFINITY;
    let mut foot = [f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY];
    for p in mover.vertices() {
        let p = p.coords;
        lo_d = lo_d.min(p.dot(d));
        foot[0] = foot[0].min(p.dot(&u));
        foot[1] = foot[1].max(p.dot(&u));
        foot[2] = foot[2].min(p.dot(&v));
        foot[3] = foot[3].max(p.dot(&v));
    }
    foot = [foot[0] - beside, foot[1] + beside, foot[2] - beside, foot[3] + beside];
    let mut hi_d = f64::NEG_INFINITY;
    for mesh in &other.meshes {
        let vertices = mesh.shape.vertices();
        for t in mesh.shape.indices() {
            let p = t.map(|i| vertices[i as usize].coords);
            let pu = p.map(|p| p.dot(&u));
            let pv = p.map(|p| p.dot(&v));
            let outside = pu.iter().all(|&x| x < foot[0]) || pu.iter().all(|&x| x > foot[1]) || pv.iter().all(|&x| x < foot[2]) || pv.iter().all(|&x| x > foot[3]);
            if !outside {
                hi_d = hi_d.max(p.iter().map(|p| p.dot(d)).fold(f64::NEG_INFINITY, f64::max));
            }
        }
    }
    (hi_d - lo_d).max(0.0)
}

/// Two unit vectors at right angles to unit `d` and to each other.
pub(crate) fn across(d: &Vector<f64>) -> (Vector<f64>, Vector<f64>) {
    let seed = if d.x.abs() < 0.9 { Vector::x() } else { Vector::y() };
    let u = d.cross(&seed).normalize();
    (u, d.cross(&u))
}
