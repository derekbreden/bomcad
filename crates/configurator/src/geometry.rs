use std::collections::BTreeSet;
use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;

use bomcad_fit::{CONTACT_RESIDUE_MM3, Kind, Meant, Options as FitOptions, State};
use bomcad_query::Prepared;
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{ConfiguratorError, ConfiguratorResult};
use crate::model::{ExplodedManufacturing, ProductModel};
use crate::solver::{ConfigurationInput, ConfigurationSolver, SolvedConfiguration};

/// World coordinate axis for parametric solid primitives (+Z up, right-handed mm).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    fn frame(self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        match self {
            Axis::Z => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            Axis::X => ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            Axis::Y => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        }
    }
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit3(v: [f64; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 0.0 && len.is_finite() {
        [(v[0] / len) as f32, (v[1] / len) as f32, (v[2] / len) as f32]
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn to_f32(p: [f64; 3]) -> [f32; 3] {
    [p[0] as f32, p[1] as f32, p[2] as f32]
}

fn is_valid_coord(v: f64) -> bool {
    v.is_finite() && (v as f32).is_finite()
}

fn check_finite_slice(label: &str, vals: &[f64]) -> ConfiguratorResult<()> {
    if vals.iter().any(|&v| !is_valid_coord(v)) {
        return Err(ConfiguratorError::GeometryError(format!(
            "{label} must contain only finite coordinates/dimensions representable in f32"
        )));
    }
    Ok(())
}

fn check_finite_color(color: Option<[f64; 3]>) -> ConfiguratorResult<()> {
    if let Some(rgb) = color
        && rgb.iter().any(|&c| !c.is_finite())
    {
        return Err(ConfiguratorError::GeometryError(
            "solid color components must be finite".into(),
        ));
    }
    Ok(())
}

fn ensure_finite_solid_geometry(solid: &Solid) -> ConfiguratorResult<()> {
    if solid.positions.is_empty() || solid.indices.is_empty() {
        return Err(ConfiguratorError::GeometryError(format!(
            "solid '{}' produced empty mesh geometry",
            solid.name
        )));
    }
    if solid
        .positions
        .iter()
        .any(|p| !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite())
        || solid
            .normals
            .iter()
            .any(|n| !n[0].is_finite() || !n[1].is_finite() || !n[2].is_finite())
    {
        return Err(ConfiguratorError::GeometryError(format!(
            "solid '{}' contains non-finite vertex positions or normals",
            solid.name
        )));
    }
    Ok(())
}

/// Builds a watertight, outward-wound closed axis-aligned box solid in world millimetres.
pub fn box_solid(
    name: impl Into<String>,
    min: [f64; 3],
    max: [f64; 3],
    color: Option<[f64; 3]>,
) -> ConfiguratorResult<Solid> {
    check_finite_slice(
        "box solid bounds",
        &[min[0], min[1], min[2], max[0], max[1], max[2]],
    )?;
    check_finite_color(color)?;
    if !(min[0] < max[0] && min[1] < max[1] && min[2] < max[2]) {
        return Err(ConfiguratorError::GeometryError(format!(
            "box solid bounds must satisfy min < max, got min={min:?}, max={max:?}"
        )));
    }
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;

    let face_quads: [([[f64; 3]; 4], [f32; 3]); 6] = [
        // -Z
        (
            [[x0, y1, z0], [x1, y1, z0], [x1, y0, z0], [x0, y0, z0]],
            [0.0, 0.0, -1.0],
        ),
        // +Z
        (
            [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
            [0.0, 0.0, 1.0],
        ),
        // -Y
        (
            [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]],
            [0.0, -1.0, 0.0],
        ),
        // +Y
        (
            [[x1, y1, z0], [x0, y1, z0], [x0, y1, z1], [x1, y1, z1]],
            [0.0, 1.0, 0.0],
        ),
        // -X
        (
            [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
            [-1.0, 0.0, 0.0],
        ),
        // +X
        (
            [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
            [1.0, 0.0, 0.0],
        ),
    ];

    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    let mut faces = Vec::with_capacity(6);

    for (corners, nrm) in face_quads {
        let base = positions.len() as u32;
        let tri_start = (indices.len() / 3) as u32;
        for c in corners {
            positions.push(to_f32(c));
            normals.push(nrm);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        faces.push([tri_start, tri_start + 1]);
    }

    let solid = Solid {
        name: name.into(),
        color,
        positions,
        normals,
        indices,
        faces,
        ..Solid::default()
    };
    ensure_finite_solid_geometry(&solid)?;
    Ok(solid)
}

/// Builds a watertight, outward-wound closed cylinder along `axis` centered at `center`.
pub fn cylinder_solid(
    name: impl Into<String>,
    center: [f64; 3],
    axis: Axis,
    radius: f64,
    length: f64,
    segments: usize,
    color: Option<[f64; 3]>,
) -> ConfiguratorResult<Solid> {
    check_finite_slice(
        "cylinder solid parameters",
        &[center[0], center[1], center[2], radius, length],
    )?;
    check_finite_color(color)?;
    if !(radius > 0.0 && length > 0.0 && segments >= 8) {
        return Err(ConfiguratorError::GeometryError(format!(
            "cylinder solid requires radius > 0, length > 0, segments >= 8 (got r={radius}, l={length}, seg={segments})"
        )));
    }

    let (u, v, w) = axis.frame();
    let half = length / 2.0;
    let c_bot = add3(center, scale3(w, -half));
    let c_top = add3(center, scale3(w, half));

    let ring = |c: [f64; 3]| -> Vec<([f64; 3], [f32; 3])> {
        (0..segments)
            .map(|i| {
                let a = 2.0 * PI * (i as f64) / (segments as f64);
                let radial = add3(scale3(u, a.cos()), scale3(v, a.sin()));
                let pos = add3(c, scale3(radial, radius));
                (pos, unit3(radial))
            })
            .collect()
    };

    let bot_ring = ring(c_bot);
    let top_ring = ring(c_top);

    let mut positions = Vec::with_capacity(segments * 4 + 2);
    let mut normals = Vec::with_capacity(segments * 4 + 2);
    let mut indices = Vec::with_capacity(segments * 12);
    let mut faces = Vec::with_capacity(3);

    // Face 0: cylindrical barrel
    let barrel_start = 0u32;
    let base_b = positions.len() as u32;
    for &(p, n) in &bot_ring {
        positions.push(to_f32(p));
        normals.push(n);
    }
    let base_t = positions.len() as u32;
    for &(p, n) in &top_ring {
        positions.push(to_f32(p));
        normals.push(n);
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        let i32 = i as u32;
        let j32 = j as u32;
        indices.extend_from_slice(&[
            base_b + i32,
            base_b + j32,
            base_t + j32,
            base_b + i32,
            base_t + j32,
            base_t + i32,
        ]);
    }
    let barrel_end = (indices.len() / 3 - 1) as u32;
    faces.push([barrel_start, barrel_end]);

    // Face 1: bottom cap (-w)
    let bot_cap_start = (indices.len() / 3) as u32;
    let n_bot = unit3(scale3(w, -1.0));
    let center_b_idx = positions.len() as u32;
    positions.push(to_f32(c_bot));
    normals.push(n_bot);
    let cap_b_ring = positions.len() as u32;
    for &(p, _) in &bot_ring {
        positions.push(to_f32(p));
        normals.push(n_bot);
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        indices.extend_from_slice(&[center_b_idx, cap_b_ring + j as u32, cap_b_ring + i as u32]);
    }
    let bot_cap_end = (indices.len() / 3 - 1) as u32;
    faces.push([bot_cap_start, bot_cap_end]);

    // Face 2: top cap (+w)
    let top_cap_start = (indices.len() / 3) as u32;
    let n_top = unit3(w);
    let center_t_idx = positions.len() as u32;
    positions.push(to_f32(c_top));
    normals.push(n_top);
    let cap_t_ring = positions.len() as u32;
    for &(p, _) in &top_ring {
        positions.push(to_f32(p));
        normals.push(n_top);
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        indices.extend_from_slice(&[center_t_idx, cap_t_ring + i as u32, cap_t_ring + j as u32]);
    }
    let top_cap_end = (indices.len() / 3 - 1) as u32;
    faces.push([top_cap_start, top_cap_end]);

    let solid = Solid {
        name: name.into(),
        color,
        positions,
        normals,
        indices,
        faces,
        ..Solid::default()
    };
    ensure_finite_solid_geometry(&solid)?;
    Ok(solid)
}

/// Builds a watertight, outward-wound hollow annular cylinder (tube/coil) along `axis`.
#[allow(clippy::too_many_arguments)]
pub fn hollow_cylinder_solid(
    name: impl Into<String>,
    center: [f64; 3],
    axis: Axis,
    inner_radius: f64,
    outer_radius: f64,
    length: f64,
    segments: usize,
    color: Option<[f64; 3]>,
) -> ConfiguratorResult<Solid> {
    check_finite_slice(
        "hollow cylinder parameters",
        &[
            center[0],
            center[1],
            center[2],
            inner_radius,
            outer_radius,
            length,
        ],
    )?;
    check_finite_color(color)?;
    if !(inner_radius > 0.0 && outer_radius > inner_radius && length > 0.0 && segments >= 8) {
        return Err(ConfiguratorError::GeometryError(format!(
            "hollow cylinder requires 0 < inner_radius < outer_radius, length > 0, segments >= 8 (got ri={inner_radius}, ro={outer_radius}, l={length})"
        )));
    }

    let (u, v, w) = axis.frame();
    let half = length / 2.0;
    let c_bot = add3(center, scale3(w, -half));
    let c_top = add3(center, scale3(w, half));

    let sample = |c: [f64; 3], r: f64| -> Vec<([f64; 3], [f64; 3])> {
        (0..segments)
            .map(|i| {
                let a = 2.0 * PI * (i as f64) / (segments as f64);
                let radial = add3(scale3(u, a.cos()), scale3(v, a.sin()));
                (add3(c, scale3(radial, r)), radial)
            })
            .collect()
    };

    let ob = sample(c_bot, outer_radius);
    let ot = sample(c_top, outer_radius);
    let ib = sample(c_bot, inner_radius);
    let it = sample(c_top, inner_radius);

    let mut positions = Vec::with_capacity(segments * 8);
    let mut normals = Vec::with_capacity(segments * 8);
    let mut indices = Vec::with_capacity(segments * 24);
    let mut faces = Vec::with_capacity(4);

    // Face 0: outer wall (+radial)
    let f0 = 0u32;
    let b0 = positions.len() as u32;
    for &(p, rad) in &ob {
        positions.push(to_f32(p));
        normals.push(unit3(rad));
    }
    let t0 = positions.len() as u32;
    for &(p, rad) in &ot {
        positions.push(to_f32(p));
        normals.push(unit3(rad));
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        let (i32, j32) = (i as u32, j as u32);
        indices.extend_from_slice(&[b0 + i32, b0 + j32, t0 + j32, b0 + i32, t0 + j32, t0 + i32]);
    }
    faces.push([f0, (indices.len() / 3 - 1) as u32]);

    // Face 1: inner bore (-radial)
    let f1 = (indices.len() / 3) as u32;
    let b1 = positions.len() as u32;
    for &(p, rad) in &ib {
        positions.push(to_f32(p));
        normals.push(unit3(scale3(rad, -1.0)));
    }
    let t1 = positions.len() as u32;
    for &(p, rad) in &it {
        positions.push(to_f32(p));
        normals.push(unit3(scale3(rad, -1.0)));
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        let (i32, j32) = (i as u32, j as u32);
        indices.extend_from_slice(&[b1 + j32, b1 + i32, t1 + i32, b1 + j32, t1 + i32, t1 + j32]);
    }
    faces.push([f1, (indices.len() / 3 - 1) as u32]);

    // Face 2: bottom annular cap (-w)
    let f2 = (indices.len() / 3) as u32;
    let n_bot = unit3(scale3(w, -1.0));
    let cap_ob = positions.len() as u32;
    for &(p, _) in &ob {
        positions.push(to_f32(p));
        normals.push(n_bot);
    }
    let cap_ib = positions.len() as u32;
    for &(p, _) in &ib {
        positions.push(to_f32(p));
        normals.push(n_bot);
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        let (i32, j32) = (i as u32, j as u32);
        indices.extend_from_slice(&[
            cap_ob + j32,
            cap_ob + i32,
            cap_ib + i32,
            cap_ob + j32,
            cap_ib + i32,
            cap_ib + j32,
        ]);
    }
    faces.push([f2, (indices.len() / 3 - 1) as u32]);

    // Face 3: top annular cap (+w)
    let f3 = (indices.len() / 3) as u32;
    let n_top = unit3(w);
    let cap_ot = positions.len() as u32;
    for &(p, _) in &ot {
        positions.push(to_f32(p));
        normals.push(n_top);
    }
    let cap_it = positions.len() as u32;
    for &(p, _) in &it {
        positions.push(to_f32(p));
        normals.push(n_top);
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        let (i32, j32) = (i as u32, j as u32);
        indices.extend_from_slice(&[
            cap_ot + i32,
            cap_ot + j32,
            cap_it + j32,
            cap_ot + i32,
            cap_it + j32,
            cap_it + i32,
        ]);
    }
    faces.push([f3, (indices.len() / 3 - 1) as u32]);

    let solid = Solid {
        name: name.into(),
        color,
        positions,
        normals,
        indices,
        faces,
        ..Solid::default()
    };
    ensure_finite_solid_geometry(&solid)?;
    Ok(solid)
}

/// Builds a watertight closed solid of revolution around an X-parallel axis through `(cy, cz)`.
///
/// `profile_xr` lists `(x, radius)` stations moving from the `-X` end to the `+X` end.
/// Zero-radius end stations are added automatically if omitted.
pub fn revolved_x_solid(
    name: impl Into<String>,
    yz_center: [f64; 2],
    profile_xr: &[(f64, f64)],
    segments: usize,
    color: Option<[f64; 3]>,
) -> ConfiguratorResult<Solid> {
    if profile_xr.len() < 2 || segments < 8 {
        return Err(ConfiguratorError::GeometryError(
            "revolved solid requires at least 2 profile stations and segments >= 8".into(),
        ));
    }
    check_finite_slice("revolved solid center", &yz_center)?;
    check_finite_color(color)?;

    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut has_positive_radius = false;
    for &(x, r) in profile_xr {
        if !is_valid_coord(x) || !is_valid_coord(r) {
            return Err(ConfiguratorError::GeometryError(format!(
                "revolved solid profile station ({x}, {r}) must contain finite values representable in f32"
            )));
        }
        if r < 0.0 {
            return Err(ConfiguratorError::GeometryError(format!(
                "revolved solid profile radius must be >= 0, got r={r} at x={x}"
            )));
        }
        if r > 0.0 {
            has_positive_radius = true;
        }
        x_min = x_min.min(x);
        x_max = x_max.max(x);
    }
    if !has_positive_radius || (x_max - x_min) <= 1e-9 {
        return Err(ConfiguratorError::GeometryError(
            "revolved solid profile must have positive radius and positive axial span".into(),
        ));
    }

    let mut stations = Vec::with_capacity(profile_xr.len() + 2);
    if profile_xr[0].1 > 0.0 {
        stations.push((profile_xr[0].0, 0.0));
    }
    stations.extend_from_slice(profile_xr);
    if let Some(&(last_x, last_r)) = profile_xr.last()
        && last_r > 0.0
    {
        stations.push((last_x, 0.0));
    }

    let [cy, cz] = yz_center;
    let ring_point = |x: f64, r: f64, i: usize| -> [f64; 3] {
        let a = 2.0 * PI * (i as f64) / (segments as f64);
        [x, cy + r * a.cos(), cz + r * a.sin()]
    };

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    let mut faces = Vec::new();

    for pair in stations.windows(2) {
        let (x0, r0) = pair[0];
        let (x1, r1) = pair[1];
        if ((x1 - x0).abs() <= 1e-9 && (r1 - r0).abs() <= 1e-9) || (r0 == 0.0 && r1 == 0.0) {
            continue;
        }
        let face_start = (indices.len() / 3) as u32;

        if r0 == 0.0 && r1 > 0.0 {
            let n = [-1.0f32, 0.0, 0.0];
            let c_idx = positions.len() as u32;
            positions.push(to_f32([x0, cy, cz]));
            normals.push(n);
            let ring_base = positions.len() as u32;
            for i in 0..segments {
                positions.push(to_f32(ring_point(x1, r1, i)));
                normals.push(n);
            }
            for i in 0..segments {
                let j = (i + 1) % segments;
                indices.extend_from_slice(&[c_idx, ring_base + j as u32, ring_base + i as u32]);
            }
        } else if r0 > 0.0 && r1 == 0.0 {
            let n = [1.0f32, 0.0, 0.0];
            let c_idx = positions.len() as u32;
            positions.push(to_f32([x1, cy, cz]));
            normals.push(n);
            let ring_base = positions.len() as u32;
            for i in 0..segments {
                positions.push(to_f32(ring_point(x0, r0, i)));
                normals.push(n);
            }
            for i in 0..segments {
                let j = (i + 1) % segments;
                indices.extend_from_slice(&[c_idx, ring_base + i as u32, ring_base + j as u32]);
            }
        } else {
            let dx = x1 - x0;
            let dr = r1 - r0;
            let base0 = positions.len() as u32;
            for i in 0..segments {
                let a = 2.0 * PI * (i as f64) / (segments as f64);
                let n = unit3([-dr, dx * a.cos(), dx * a.sin()]);
                positions.push(to_f32(ring_point(x0, r0, i)));
                normals.push(n);
            }
            let base1 = positions.len() as u32;
            for i in 0..segments {
                let a = 2.0 * PI * (i as f64) / (segments as f64);
                let n = unit3([-dr, dx * a.cos(), dx * a.sin()]);
                positions.push(to_f32(ring_point(x1, r1, i)));
                normals.push(n);
            }
            for i in 0..segments {
                let j = (i + 1) % segments;
                let (i32, j32) = (i as u32, j as u32);
                indices.extend_from_slice(&[
                    base0 + i32,
                    base0 + j32,
                    base1 + j32,
                    base0 + i32,
                    base1 + j32,
                    base1 + i32,
                ]);
            }
        }

        let face_end = (indices.len() / 3 - 1) as u32;
        faces.push([face_start, face_end]);
    }

    let solid = Solid {
        name: name.into(),
        color,
        positions,
        normals,
        indices,
        faces,
        ..Solid::default()
    };
    ensure_finite_solid_geometry(&solid)?;
    Ok(solid)
}

/// Builds a watertight U-shaped enclosure wall in XY extruded along Z from `z0` to `z1`.
///
/// Outer footprint: `x in [-width_x/2, +width_x/2]`, `y in [0, depth_y]`, open at front (`y = 0`).
pub fn u_channel_z_solid(
    name: impl Into<String>,
    width_x: f64,
    depth_y: f64,
    wall_t: f64,
    z0: f64,
    z1: f64,
    color: Option<[f64; 3]>,
) -> ConfiguratorResult<Solid> {
    check_finite_slice("U-channel dimensions", &[width_x, depth_y, wall_t, z0, z1])?;
    check_finite_color(color)?;
    if !(wall_t > 0.0 && width_x > 2.0 * wall_t && depth_y > wall_t && z1 > z0) {
        return Err(ConfiguratorError::GeometryError(format!(
            "invalid U-channel dimensions: width_x={width_x}, depth_y={depth_y}, wall_t={wall_t}, z0={z0}, z1={z1}"
        )));
    }
    let hw = width_x / 2.0;
    let poly: [[f64; 2]; 8] = [
        [-hw, 0.0],
        [-hw + wall_t, 0.0],
        [-hw + wall_t, depth_y - wall_t],
        [hw - wall_t, depth_y - wall_t],
        [hw - wall_t, 0.0],
        [hw, 0.0],
        [hw, depth_y],
        [-hw, depth_y],
    ];
    let cap_tris: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 7],
        [7, 2, 3],
        [7, 3, 6],
        [4, 5, 6],
        [4, 6, 3],
    ];

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    let mut faces = Vec::new();

    // Bottom cap (-Z)
    let bot_face_start = 0u32;
    let bot_base = positions.len() as u32;
    for &[x, y] in &poly {
        positions.push(to_f32([x, y, z0]));
        normals.push([0.0, 0.0, -1.0]);
    }
    for [a, b, c] in cap_tris {
        indices.extend_from_slice(&[bot_base + a as u32, bot_base + c as u32, bot_base + b as u32]);
    }
    faces.push([bot_face_start, (indices.len() / 3 - 1) as u32]);

    // Top cap (+Z)
    let top_face_start = (indices.len() / 3) as u32;
    let top_base = positions.len() as u32;
    for &[x, y] in &poly {
        positions.push(to_f32([x, y, z1]));
        normals.push([0.0, 0.0, 1.0]);
    }
    for [a, b, c] in cap_tris {
        indices.extend_from_slice(&[top_base + a as u32, top_base + b as u32, top_base + c as u32]);
    }
    faces.push([top_face_start, (indices.len() / 3 - 1) as u32]);

    // 8 perimeter vertical walls
    for i in 0..poly.len() {
        let j = (i + 1) % poly.len();
        let p0 = [poly[i][0], poly[i][1], z0];
        let p1 = [poly[j][0], poly[j][1], z0];
        let p2 = [poly[j][0], poly[j][1], z1];
        let p3 = [poly[i][0], poly[i][1], z1];
        let n = unit3(cross3(sub3(p1, p0), sub3(p3, p0)));
        let base = positions.len() as u32;
        let tri_start = (indices.len() / 3) as u32;
        for p in [p0, p1, p2, p3] {
            positions.push(to_f32(p));
            normals.push(n);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        faces.push([tri_start, tri_start + 1]);
    }

    let solid = Solid {
        name: name.into(),
        color,
        positions,
        normals,
        indices,
        faces,
        ..Solid::default()
    };
    ensure_finite_solid_geometry(&solid)?;
    Ok(solid)
}

/// Builds a watertight L-shaped structural mounting bracket in XZ extruded along Y (`y0..y1`).
#[allow(clippy::too_many_arguments)]
pub fn l_bracket_y_solid(
    name: impl Into<String>,
    y0: f64,
    y1: f64,
    x_foot_min: f64,
    x_pillar_min: f64,
    x_max: f64,
    z0: f64,
    z_foot_top: f64,
    z_top: f64,
    color: Option<[f64; 3]>,
) -> ConfiguratorResult<Solid> {
    check_finite_slice(
        "L-bracket dimensions",
        &[
            y0,
            y1,
            x_foot_min,
            x_pillar_min,
            x_max,
            z0,
            z_foot_top,
            z_top,
        ],
    )?;
    check_finite_color(color)?;
    if !(y0 < y1
        && x_foot_min < x_pillar_min
        && x_pillar_min < x_max
        && z0 < z_foot_top
        && z_foot_top < z_top)
    {
        return Err(ConfiguratorError::GeometryError(
            "invalid L-bracket dimensions".into(),
        ));
    }

    let poly: [[f64; 2]; 6] = [
        [x_foot_min, z0],
        [x_max, z0],
        [x_max, z_top],
        [x_pillar_min, z_top],
        [x_pillar_min, z_foot_top],
        [x_foot_min, z_foot_top],
    ];
    let cap_tris: [[usize; 3]; 4] = [[0, 1, 4], [0, 4, 5], [4, 1, 2], [4, 2, 3]];

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    let mut faces = Vec::new();

    // -Y face
    let f0 = 0u32;
    let b0 = positions.len() as u32;
    for &[x, z] in &poly {
        positions.push(to_f32([x, y0, z]));
        normals.push([0.0, -1.0, 0.0]);
    }
    for [a, b, c] in cap_tris {
        indices.extend_from_slice(&[b0 + a as u32, b0 + b as u32, b0 + c as u32]);
    }
    faces.push([f0, (indices.len() / 3 - 1) as u32]);

    // +Y face
    let f1 = (indices.len() / 3) as u32;
    let b1 = positions.len() as u32;
    for &[x, z] in &poly {
        positions.push(to_f32([x, y1, z]));
        normals.push([0.0, 1.0, 0.0]);
    }
    for [a, b, c] in cap_tris {
        indices.extend_from_slice(&[b1 + a as u32, b1 + c as u32, b1 + b as u32]);
    }
    faces.push([f1, (indices.len() / 3 - 1) as u32]);

    // 6 perimeter faces
    for i in 0..poly.len() {
        let j = (i + 1) % poly.len();
        let p0 = [poly[j][0], y0, poly[j][1]];
        let p1 = [poly[i][0], y0, poly[i][1]];
        let p2 = [poly[i][0], y1, poly[i][1]];
        let p3 = [poly[j][0], y1, poly[j][1]];
        let n = unit3(cross3(sub3(p1, p0), sub3(p3, p0)));
        let base = positions.len() as u32;
        let tri_start = (indices.len() / 3) as u32;
        for p in [p0, p1, p2, p3] {
            positions.push(to_f32(p));
            normals.push(n);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        faces.push([tri_start, tri_start + 1]);
    }

    let solid = Solid {
        name: name.into(),
        color,
        positions,
        normals,
        indices,
        faces,
        ..Solid::default()
    };
    ensure_finite_solid_geometry(&solid)?;
    Ok(solid)
}

/// Packs parametric solids into a canonical [`bomcad_scene::Scene`] with SHA-256 `.mesh` digest.
pub fn finalize_scene(solids: Vec<Solid>, meta: serde_json::Value) -> ConfiguratorResult<Scene> {
    let mut scene = Scene {
        digest: String::new(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta,
    };
    let payload_bytes = scene_to_mesh_bytes(&scene)?;
    scene.digest = format!("{:x}", Sha256::digest(&payload_bytes));
    Ok(scene)
}

/// Serializes any [`bomcad_scene::Scene`] into the canonical BOMCAD v3 `.mesh` binary format.
pub fn scene_to_mesh_bytes(scene: &Scene) -> ConfiguratorResult<Vec<u8>> {
    bomcad_io::write_payload(scene)
        .map_err(|e| ConfiguratorError::GeometryError(format!("failed to encode .mesh payload: {e:#}")))
}

/// Writes a [`bomcad_scene::Scene`] to a `.mesh` file on disk.
pub fn write_scene_mesh(scene: &Scene, path: &Path) -> ConfiguratorResult<()> {
    let bytes = scene_to_mesh_bytes(scene)?;
    std::fs::write(path, bytes).map_err(|e| {
        ConfiguratorError::GeometryError(format!(
            "failed to write .mesh file '{}': {e}",
            path.display()
        ))
    })
}

/// Specification of one 3D clearance/interference check executed via real `bomcad-fit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FitCheckSpec {
    pub id: String,
    pub name: String,
    pub side_a: Vec<String>,
    pub side_b: Vec<String>,
    pub min_gap_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gap_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_dir: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation_hint: Option<String>,
}

impl FitCheckSpec {
    pub fn pair(
        id: impl Into<String>,
        name: impl Into<String>,
        side_a: impl Into<String>,
        side_b: impl Into<String>,
        min_gap_mm: f64,
        max_gap_mm: Option<f64>,
        pull_dir: Option<[f64; 3]>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            side_a: vec![side_a.into()],
            side_b: vec![side_b.into()],
            min_gap_mm,
            max_gap_mm,
            pull_dir,
            recommendation_hint: None,
        }
    }

    pub fn with_recommendation(mut self, hint: impl Into<String>) -> Self {
        self.recommendation_hint = Some(hint.into());
        self
    }
}

/// Output of a [`ParametricGeometryBuilder`]: the real triangulated 3D scene and fit checks to prove.
#[derive(Debug, Clone)]
pub struct ParametricBuild {
    pub scene: Scene,
    pub fit_checks: Vec<FitCheckSpec>,
}

/// Turns a solved configuration into a real closed-solid 3D [`Scene`] and fit check list.
pub trait ParametricGeometryBuilder: Send + Sync {
    fn build_geometry(&self, config: &SolvedConfiguration) -> ConfiguratorResult<ParametricBuild>;
}

/// Measured result of running real `bomcad-fit` on one [`FitCheckSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FitCheckResult {
    pub spec_id: String,
    pub name: String,
    pub side_a: Vec<String>,
    pub side_b: Vec<String>,
    pub passed: bool,
    pub fit_state: String,
    pub gap_mm: f64,
    pub interference_mm3: f64,
    pub target_min_gap_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_max_gap_mm: Option<f64>,
    pub summary: String,
    pub reasons: Vec<String>,
}

/// Actionable 3D geometric failure returned when a quote is blocked by `bomcad-fit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeometryViolation {
    pub spec_id: String,
    pub name: String,
    pub side_a: Vec<String>,
    pub side_b: Vec<String>,
    pub gap_mm: f64,
    pub interference_mm3: f64,
    pub fit_state: String,
    pub summary: String,
    pub recommendation: String,
}

/// Final geometric verification status of a configured quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteStatus {
    /// Every declarative constraint AND every real 3D `bomcad-fit` check passed.
    Verified,
    /// Declarative rules passed, but live 3D geometry failed `bomcad-fit` clearance/interference verification.
    BlockedByGeometry,
}

/// Complete quote artifact coupling solved configuration, BOM, routing, price/margin, lead time,
/// live 3D `Scene`, and real `bomcad-fit` clearance proofs.
#[derive(Debug, Clone)]
pub struct ConfiguredQuote {
    pub quote_id: Uuid,
    pub family_code: String,
    pub status: QuoteStatus,
    pub configuration: SolvedConfiguration,
    pub manufacturing: ExplodedManufacturing,
    pub fit_results: Vec<FitCheckResult>,
    pub violations: Vec<GeometryViolation>,
    pub scene: Scene,
}

impl ConfiguredQuote {
    pub fn is_verified(&self) -> bool {
        self.status == QuoteStatus::Verified
    }

    /// Serializes the verified (or failing diagnostic) 3D scene to BOMCAD `.mesh` binary format.
    pub fn to_mesh_bytes(&self) -> ConfiguratorResult<Vec<u8>> {
        scene_to_mesh_bytes(&self.scene)
    }

    /// Writes the 3D scene to a `.mesh` file on disk for inspection in BOMCAD 3D viewer.
    pub fn write_mesh_file(&self, path: &Path) -> ConfiguratorResult<()> {
        write_scene_mesh(&self.scene, path)
    }
}

/// End-to-end 3D Geometry-Coupled Quote Engine.
#[derive(Debug, Clone)]
pub struct ConfiguredQuoteEngine {
    fit_options: FitOptions,
}

impl Default for ConfiguredQuoteEngine {
    fn default() -> Self {
        Self {
            fit_options: FitOptions {
                band_mm: None,
                max_edge_mm: 5.0,
                budget: 24_000,
                travel_limit_mm: None,
            },
        }
    }
}

impl ConfiguredQuoteEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_fit_options(fit_options: FitOptions) -> Self {
        Self { fit_options }
    }

    /// Solves constraints, explodes BOM/routing/pricing/lead time, builds the parametric 3D `Scene`,
    /// and proves every [`FitCheckSpec`] via real `bomcad_fit::measure`.
    pub fn configure_and_verify(
        &self,
        model: &ProductModel,
        builder: &dyn ParametricGeometryBuilder,
        input: &ConfigurationInput,
    ) -> ConfiguratorResult<ConfiguredQuote> {
        let solved = ConfigurationSolver::solve_and_validate(model, input)?;
        let manufacturing = ConfigurationSolver::explode(model, &solved)?;
        let build = builder.build_geometry(&solved)?;

        if build.scene.solids.is_empty() {
            return Err(ConfiguratorError::GeometryError(format!(
                "parametric geometry builder for '{}' returned an empty 3D scene with no solids",
                model.family_code
            )));
        }
        for solid in &build.scene.solids {
            ensure_finite_solid_geometry(solid)?;
        }
        let scene_solid_names: BTreeSet<&str> = build
            .scene
            .solids
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        for line in &manufacturing.bom.lines {
            if let Some(ref solid_name) = line.solid_name
                && (solid_name.trim().is_empty() || !scene_solid_names.contains(solid_name.as_str()))
            {
                return Err(ConfiguratorError::GeometryError(format!(
                    "exploded BOM line {} ('{}') requires solid '{}' which is missing from generated 3D scene for '{}'",
                    line.item_no, line.part_id, solid_name, model.family_code
                )));
            }
        }

        let scene_arc = Arc::new(build.scene);
        let prepared = Prepared::new(scene_arc.clone());
        let all_indices: Vec<usize> = (0..prepared.names().len()).collect();

        let mut fit_results = Vec::with_capacity(build.fit_checks.len());
        let mut violations = Vec::new();
        let mut covered_pairs: BTreeSet<(usize, usize)> = BTreeSet::new();

        for spec in &build.fit_checks {
            let side_a_ids = resolve_solids(&prepared, &spec.side_a)?;
            let side_b_ids = resolve_solids(&prepared, &spec.side_b)?;
            for &a in &side_a_ids {
                for &b in &side_b_ids {
                    if a != b {
                        covered_pairs.insert((a.min(b), a.max(b)));
                    }
                }
            }
            let around: Vec<usize> = all_indices
                .iter()
                .copied()
                .filter(|id| !side_a_ids.contains(id) && !side_b_ids.contains(id))
                .collect();

            let kind = if spec.min_gap_mm < 0.0 {
                Kind::Press
            } else if spec.max_gap_mm.is_some() {
                Kind::Fixed
            } else {
                Kind::Clear
            };
            let meant = Meant {
                kind,
                gap: Some([spec.min_gap_mm, spec.max_gap_mm.unwrap_or(f64::INFINITY)]),
                pull: spec.pull_dir,
                travel: None,
            };

            let report = bomcad_fit::measure(
                &prepared,
                &side_a_ids,
                &side_b_ids,
                &around,
                &meant,
                &self.fit_options,
            )
            .map_err(|e| {
                ConfiguratorError::GeometryError(format!(
                    "bomcad-fit failed on check '{}' ({:?} vs {:?}): {e:#}",
                    spec.id, spec.side_a, spec.side_b
                ))
            })?;

            let a_label = spec.side_a.join("+");
            let b_label = spec.side_b.join("+");
            let interference_mm3 = report.interference_mm3.unwrap_or(0.0);
            let measured_mm = match &report.least {
                Some(least) => {
                    if report.state == State::Cuts && least.mm >= 0.0 {
                        -least.mm
                    } else {
                        least.mm
                    }
                }
                None => f64::NAN,
            };

            let (passed, fit_state) = classify_fit_report(spec, &report, measured_mm, interference_mm3);
            let summary = report.summary_of(&a_label, &b_label);
            let reasons = report.reasons_of(&a_label, &b_label);

            if !passed {
                let recommendation = build_recommendation(
                    spec,
                    &a_label,
                    &b_label,
                    measured_mm,
                    interference_mm3,
                    &fit_state,
                );
                violations.push(GeometryViolation {
                    spec_id: spec.id.clone(),
                    name: spec.name.clone(),
                    side_a: spec.side_a.clone(),
                    side_b: spec.side_b.clone(),
                    gap_mm: measured_mm,
                    interference_mm3,
                    fit_state: fit_state.clone(),
                    summary: summary.clone(),
                    recommendation,
                });
            }

            fit_results.push(FitCheckResult {
                spec_id: spec.id.clone(),
                name: spec.name.clone(),
                side_a: spec.side_a.clone(),
                side_b: spec.side_b.clone(),
                passed,
                fit_state,
                gap_mm: measured_mm,
                interference_mm3,
                target_min_gap_mm: spec.min_gap_mm,
                target_max_gap_mm: spec.max_gap_mm,
                summary,
                reasons,
            });
        }

        // Automatic all-pairs interference sweep across any solid pair not explicitly covered by
        // `build.fit_checks`, so no builder can mark physically colliding solids as Verified
        // (even when `fit_checks` is empty or omits a colliding pair).
        let solid_names = prepared.names();
        let n_solids = solid_names.len();
        for i in 0..n_solids {
            let Some([lo_a, hi_a]) = prepared.bounds(i) else {
                continue;
            };
            for j in (i + 1)..n_solids {
                if covered_pairs.contains(&(i, j)) {
                    continue;
                }
                let Some([lo_b, hi_b]) = prepared.bounds(j) else {
                    continue;
                };
                const AABB_EPS_MM: f64 = 1e-6;
                let aabb_strictly_overlaps = (0..3).all(|k| {
                    lo_a[k] < hi_b[k] - AABB_EPS_MM && lo_b[k] < hi_a[k] - AABB_EPS_MM
                });
                if !aabb_strictly_overlaps {
                    continue;
                }

                let around: Vec<usize> = all_indices
                    .iter()
                    .copied()
                    .filter(|&id| id != i && id != j)
                    .collect();
                let meant = Meant {
                    kind: Kind::Clear,
                    gap: Some([0.0, f64::INFINITY]),
                    pull: None,
                    travel: None,
                };
                let report = bomcad_fit::measure(
                    &prepared,
                    &[i],
                    &[j],
                    &around,
                    &meant,
                    &self.fit_options,
                )
                .map_err(|e| {
                    ConfiguratorError::GeometryError(format!(
                        "bomcad-fit failed on auto interference check ('{}' vs '{}'): {e:#}",
                        solid_names[i], solid_names[j]
                    ))
                })?;

                let interference_mm3 = report.interference_mm3.unwrap_or(0.0);
                // Note: for 100% coincident solids, `bomcad_fit::measure` reports
                // `interference_mm3 > 0` while `least.mm == 0.0` (yielding `State::Fits` for
                // `[0, inf)`), so check `interference_mm3 > CONTACT_RESIDUE_MM3` independently of
                // `report.state`.
                let collides = interference_mm3 > CONTACT_RESIDUE_MM3
                    || report.state == State::Cuts
                    || report.volume_error.is_some();
                if collides {
                    let name_i = solid_names[i].clone();
                    let name_j = solid_names[j].clone();
                    let measured_mm = match &report.least {
                        Some(least) => {
                            if report.state == State::Cuts && least.mm >= 0.0 {
                                -least.mm
                            } else {
                                least.mm
                            }
                        }
                        None => f64::NAN,
                    };
                    let fit_state = if report.volume_error.is_some() {
                        "unmeasured".to_string()
                    } else {
                        "cuts".to_string()
                    };
                    let spec_id = format!("auto_interference_{name_i}_vs_{name_j}");
                    let check_name = format!("Auto interference sweep: {name_i} vs {name_j}");
                    let summary = report.summary_of(&name_i, &name_j);
                    let reasons = report.reasons_of(&name_i, &name_j);
                    let recommendation = format!(
                        "Resolve solid interpenetration between '{name_i}' and '{name_j}' ({interference_mm3:.2} mm³ overlap) or add an explicit FitCheckSpec if press-fit is intended."
                    );
                    violations.push(GeometryViolation {
                        spec_id: spec_id.clone(),
                        name: check_name.clone(),
                        side_a: vec![name_i.clone()],
                        side_b: vec![name_j.clone()],
                        gap_mm: measured_mm,
                        interference_mm3,
                        fit_state: fit_state.clone(),
                        summary: summary.clone(),
                        recommendation,
                    });
                    fit_results.push(FitCheckResult {
                        spec_id,
                        name: check_name,
                        side_a: vec![name_i],
                        side_b: vec![name_j],
                        passed: false,
                        fit_state,
                        gap_mm: measured_mm,
                        interference_mm3,
                        target_min_gap_mm: 0.0,
                        target_max_gap_mm: None,
                        summary,
                        reasons,
                    });
                }
            }
        }

        let status = if violations.is_empty() {
            QuoteStatus::Verified
        } else {
            QuoteStatus::BlockedByGeometry
        };

        let scene = (*scene_arc).clone();

        Ok(ConfiguredQuote {
            quote_id: Uuid::now_v7(),
            family_code: model.family_code.clone(),
            status,
            configuration: solved,
            manufacturing,
            fit_results,
            violations,
            scene,
        })
    }
}

fn resolve_solids(prepared: &Prepared, names: &[String]) -> ConfiguratorResult<Vec<usize>> {
    if names.is_empty() {
        return Err(ConfiguratorError::GeometryError(
            "FitCheckSpec side must name at least one solid".into(),
        ));
    }
    names
        .iter()
        .map(|name| {
            prepared.one(name).map_err(|e| {
                ConfiguratorError::GeometryError(format!(
                    "solid '{name}' not found in generated scene: {e:#}"
                ))
            })
        })
        .collect()
}

fn classify_fit_report(
    spec: &FitCheckSpec,
    report: &bomcad_fit::FitReport,
    measured_mm: f64,
    interference_mm3: f64,
) -> (bool, String) {
    if report.volume_error.is_some() || !measured_mm.is_finite() {
        return (false, "unmeasured".to_string());
    }
    if report.state == State::Cuts || (spec.min_gap_mm >= 0.0 && interference_mm3 > CONTACT_RESIDUE_MM3) {
        return (false, "cuts".to_string());
    }
    match report.state {
        State::Fits => (true, "fits".to_string()),
        State::Tight => (false, "tight".to_string()),
        State::Loose => (false, "loose".to_string()),
        State::Cuts => (false, "cuts".to_string()),
        State::Unmeasured => {
            // `bomcad_fit::measure` returns `State::Unmeasured` with exact surface distance and
            // `interference_mm3 == Some(0.0)` when two closed solids stand farther apart than the
            // local contact band (`band_mm`). For a clearance check (`max_gap_mm == None`), being
            // separated beyond the band with zero interference satisfies the clearance target.
            if report.interference_mm3 == Some(0.0) {
                if measured_mm >= spec.min_gap_mm
                    && spec.max_gap_mm.is_none_or(|hi| measured_mm <= hi)
                {
                    (true, "clear".to_string())
                } else if spec.max_gap_mm.is_some_and(|hi| measured_mm > hi) {
                    (false, "loose".to_string())
                } else {
                    (false, "tight".to_string())
                }
            } else {
                (false, "unmeasured".to_string())
            }
        }
    }
}

fn build_recommendation(
    spec: &FitCheckSpec,
    a_label: &str,
    b_label: &str,
    gap_mm: f64,
    interference_mm3: f64,
    fit_state: &str,
) -> String {
    let base = if fit_state == "cuts" || interference_mm3 > CONTACT_RESIDUE_MM3 {
        format!(
            "Physical collision detected between '{a_label}' and '{b_label}' (gap {gap_mm:.2} mm, interference {interference_mm3:.1} mm³)."
        )
    } else if fit_state == "tight" {
        format!(
            "Insufficient clearance between '{a_label}' and '{b_label}' (measured {gap_mm:.2} mm < minimum {:.2} mm).",
            spec.min_gap_mm
        )
    } else if fit_state == "loose" {
        format!(
            "Excessive gap between '{a_label}' and '{b_label}' (measured {gap_mm:.2} mm > maximum {:.2} mm).",
            spec.max_gap_mm.unwrap_or(f64::INFINITY)
        )
    } else {
        format!("Geometry fit check '{}' between '{a_label}' and '{b_label}' failed ({fit_state}).", spec.name)
    };

    match &spec.recommendation_hint {
        Some(hint) => format!("{base} Recommended action: {hint}"),
        None => base,
    }
}
