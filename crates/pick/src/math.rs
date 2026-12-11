//! Small vector operations and least-squares fits over mesh vertices.
use parry3d_f64::na::{Matrix3, SymmetricEigen, Vector3};

pub type V3 = [f64; 3];

pub fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
pub fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
pub fn scale(a: V3, n: f64) -> V3 {
    a.map(|v| v * n)
}
pub fn dot(a: V3, b: V3) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}
pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}
pub fn unit(a: V3) -> V3 {
    let n = length(a);
    if n > 0. { scale(a, 1. / n) } else { [0.; 3] }
}

pub fn centroid(points: &[V3]) -> V3 {
    let sum = points.iter().fold([0.; 3], |s, p| add(s, *p));
    scale(sum, 1. / points.len().max(1) as f64)
}

/// Eigenvectors of the points' scatter about their centroid, smallest spread first.
pub fn principal(points: &[V3]) -> (V3, [V3; 3]) {
    let c = centroid(points);
    let mut m = Matrix3::<f64>::zeros();
    for p in points {
        let d = Vector3::from(sub(*p, c));
        m += d * d.transpose();
    }
    let eigen = SymmetricEigen::new(m);
    let mut order = [0usize, 1, 2];
    order.sort_by(|a, b| eigen.eigenvalues[*a].total_cmp(&eigen.eigenvalues[*b]));
    let axes = order.map(|i| {
        let v = eigen.eigenvectors.column(i);
        unit([v[0], v[1], v[2]])
    });
    (c, axes)
}

/// Two unit vectors perpendicular to `n` and to each other.
pub fn basis(n: V3) -> (V3, V3) {
    let n = unit(n);
    let seed = if n[0].abs() < 0.9 { [1., 0., 0.] } else { [0., 1., 0.] };
    let u = unit(cross(n, seed));
    (u, cross(n, u))
}

/// The least-squares circle through points in the plane through `origin` with normal `n`:
/// its centre in 3D and its radius. `None` when the points do not determine a circle.
pub fn fit_circle(points: &[V3], origin: V3, n: V3) -> Option<(V3, f64)> {
    if points.len() < 3 {
        return None;
    }
    let (u, v) = basis(n);
    let mut a = Matrix3::<f64>::zeros();
    let mut b = Vector3::<f64>::zeros();
    for p in points {
        let d = sub(*p, origin);
        let (x, y) = (dot(d, u), dot(d, v));
        let row = Vector3::new(x, y, 1.);
        a += row * row.transpose();
        b += row * (x * x + y * y);
    }
    let s = a.lu().solve(&b)?;
    let (cx, cy) = (s[0] / 2., s[1] / 2.);
    let r2 = s[2] + cx * cx + cy * cy;
    if !(r2 > 0.) || !r2.is_finite() {
        return None;
    }
    Some((add(origin, add(scale(u, cx), scale(v, cy))), r2.sqrt()))
}

/// Distance from `p` to the line through `origin` along unit `dir`.
pub fn line_distance(p: V3, origin: V3, dir: V3) -> f64 {
    let d = sub(p, origin);
    length(sub(d, scale(dir, dot(d, dir))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_circle_fits_its_points() {
        let points: Vec<V3> = (0..12)
            .map(|i| {
                let t = i as f64 * std::f64::consts::TAU / 12.;
                [1. + 3. * t.cos(), 2., -1. + 3. * t.sin()]
            })
            .collect();
        let (c, r) = fit_circle(&points, [0., 2., 0.], [0., 1., 0.]).unwrap();
        assert!(length(sub(c, [1., 2., -1.])) < 1e-9);
        assert!((r - 3.).abs() < 1e-9);
        let (_, axes) = principal(&points);
        assert!(dot(axes[0], [0., 1., 0.]).abs() > 1. - 1e-9);
    }
}
