//! Directions `a` might leave `b` by, read from the meeting region.
use crate::region::Patch;
use parry3d_f64::{
    math::Vector,
    na::{Matrix3, SymmetricEigen},
};

/// Where a candidate direction came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The project or the caller stated it.
    Given,
    /// The axis of the curved part of the meeting region (a pin, a bore, a tube).
    CylinderAxis,
    /// The normal of a flat part of the meeting region, pointing the way `a` leaves.
    MeetingPlane,
    /// A world axis, tried when nothing in the region suggests a better one.
    WorldAxis,
}

/// Normals within this angle are one plane.
const PLANE_DEGREES: f64 = 3.0;
/// A plane must hold this share of the meeting area to be a candidate.
const PLANE_SHARE: f64 = 0.02;
/// Candidates closer than this angle are one.
const SAME_DEGREES: f64 = 2.0;

/// The ways `a` could leave `b`, from `a`'s patch (its normals point away from the way out) and
/// `b`'s patch (its normals point the way out).
pub(crate) fn candidates(a: &Patch, b: &Patch) -> Vec<(Vector<f64>, Source)> {
    let mut items: Vec<(Vector<f64>, f64)> = Vec::new();
    for (n, w) in b.normals.iter().zip(b.triangle_areas()) {
        items.push((*n, w));
    }
    for (n, w) in a.normals.iter().zip(a.triangle_areas()) {
        items.push((-n, w));
    }
    items.retain(|(n, w)| n.norm() > 0.5 && *w > 0.0);
    items.sort_by(|x, y| y.1.total_cmp(&x.1));
    let total: f64 = items.iter().map(|i| i.1).sum();
    let cos_plane = PLANE_DEGREES.to_radians().cos();
    let mut clusters: Vec<(Vector<f64>, Vector<f64>, f64)> = Vec::new();
    let mut member = vec![usize::MAX; items.len()];
    for (i, (n, w)) in items.iter().enumerate() {
        if let Some(k) = clusters.iter().position(|c| c.0.dot(n) >= cos_plane) {
            clusters[k].1 += n * *w;
            clusters[k].2 += w;
            member[i] = k;
        } else if clusters.len() < 256 {
            clusters.push((*n, n * *w, *w));
            member[i] = clusters.len() - 1;
        }
    }
    let flat: Vec<bool> = clusters.iter().map(|c| c.2 >= PLANE_SHARE * total).collect();
    let mut out: Vec<(Vector<f64>, Source)> = Vec::new();
    let mut m = Matrix3::zeros();
    for (i, (n, w)) in items.iter().enumerate() {
        if member[i] == usize::MAX || !flat[member[i]] {
            m += n * n.transpose() * *w;
        }
    }
    let trace = m.trace();
    if trace > PLANE_SHARE * total {
        let eigen = SymmetricEigen::new(m);
        let mut order = [0, 1, 2];
        order.sort_by(|&i, &j| eigen.eigenvalues[i].total_cmp(&eigen.eigenvalues[j]));
        let (least, middle) = (eigen.eigenvalues[order[0]], eigen.eigenvalues[order[1]]);
        if least <= 0.05 * trace && middle >= 0.15 * trace {
            let axis: Vector<f64> = eigen.eigenvectors.column(order[0]).into_owned().normalize();
            out.push((axis, Source::CylinderAxis));
            out.push((-axis, Source::CylinderAxis));
        }
    }
    let mut planes: Vec<_> = clusters.iter().zip(&flat).filter(|(_, f)| **f).map(|(c, _)| (c.1.normalize(), c.2)).collect();
    planes.sort_by(|x, y| y.1.total_cmp(&x.1));
    out.extend(planes.into_iter().map(|(n, _)| (n, Source::MeetingPlane)));
    for k in 0..3 {
        let mut e = Vector::zeros();
        e[k] = 1.0;
        out.push((e, Source::WorldAxis));
        out.push((-e, Source::WorldAxis));
    }
    let cos_same = SAME_DEGREES.to_radians().cos();
    let mut kept: Vec<(Vector<f64>, Source)> = Vec::new();
    for c in out {
        if !kept.iter().any(|k| k.0.dot(&c.0) >= cos_same) {
            kept.push(c);
        }
    }
    kept
}
