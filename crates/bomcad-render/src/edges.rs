use std::collections::HashMap;

use bomcad_mesh::types::SolidMesh;
use glam::{DVec3, Vec3};
use rayon::prelude::*;

use crate::camera::Camera;
use crate::draw2d::{EdgeDepthMode, draw_wu_line_depth};
use crate::raster::{Framebuffer, SectionPlane};
use crate::shading::blend_over_premul;

/// Crease angle threshold (degrees) above which adjacent faces emit a feature edge.
const CREASE_ANGLE_DEG: f32 = 24.0;

#[derive(Debug, Clone, Copy)]
pub struct EdgeStyle {
    pub rgb: Vec3,
    pub alpha: f32,
    pub depth_mode: EdgeDepthMode,
}

#[derive(Clone, Copy)]
struct EdgeEntry {
    n0: Vec3,
    front0: bool,
    count: u8,
    is_feature: bool,
}

/// Extract spatially-welded crease, boundary, and view-dependent silhouette edges for a solid
/// and draw them anti-aliased onto `fb`.
#[allow(clippy::too_many_arguments)]
pub fn draw_solid_feature_edges(
    fb: &mut Framebuffer,
    solid: &SolidMesh,
    world_offset: DVec3,
    det_sign: f32,
    camera: &Camera,
    section: Option<SectionPlane>,
    style: EdgeStyle,
) {
    let total_tris = solid.indices.len() / 3;
    if total_tris == 0 || solid.positions.is_empty() || style.alpha <= 0.0 {
        return;
    }

    // Compute local AABB for scale-adaptive spatial vertex welding (eliminates flat quad diagonals).
    let mut lmin = [f64::INFINITY; 3];
    let mut lmax = [f64::NEG_INFINITY; 3];
    for p in &solid.positions {
        if !(p[0].is_finite() && p[1].is_finite() && p[2].is_finite()) {
            continue;
        }
        for k in 0..3 {
            let v = p[k] as f64;
            if v < lmin[k] {
                lmin[k] = v;
            }
            if v > lmax[k] {
                lmax[k] = v;
            }
        }
    }
    if !(lmin[0].is_finite() && lmax[0].is_finite()) {
        return;
    }

    let dx = (lmax[0] - lmin[0]).max(0.0);
    let dy = (lmax[1] - lmin[1]).max(0.0);
    let dz = (lmax[2] - lmin[2]).max(0.0);
    let diag = (dx * dx + dy * dy + dz * dz).sqrt();
    // Quantize to ~1e-5 of diagonal (clamped to >= 1e-5 mm) so split-normal corners weld cleanly.
    let grid_step = (diag * 1e-5).max(1e-5);
    let inv_step = 1.0 / grid_step;

    let mut pos_map: HashMap<[i32; 3], u32> = HashMap::with_capacity(solid.positions.len());
    let mut vert_to_welded = vec![u32::MAX; solid.positions.len()];
    let mut welded_world: Vec<DVec3> = Vec::with_capacity(solid.positions.len());

    for (vi, p) in solid.positions.iter().enumerate() {
        if !(p[0].is_finite() && p[1].is_finite() && p[2].is_finite()) {
            continue;
        }
        let qx = ((p[0] as f64 - lmin[0]) * inv_step).round().clamp(-2.0e9, 2.0e9) as i32;
        let qy = ((p[1] as f64 - lmin[1]) * inv_step).round().clamp(-2.0e9, 2.0e9) as i32;
        let qz = ((p[2] as f64 - lmin[2]) * inv_step).round().clamp(-2.0e9, 2.0e9) as i32;
        let key = [qx, qy, qz];

        let wid = *pos_map.entry(key).or_insert_with(|| {
            let id = welded_world.len() as u32;
            let wp = solid
                .transform
                .transform_point3(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64))
                + world_offset;
            welded_world.push(wp);
            id
        });
        vert_to_welded[vi] = wid;
    }

    let cos_crease = CREASE_ANGLE_DEG.to_radians().cos();
    let eye_d = camera.eye;
    let eye_dir_d = DVec3::new(
        camera.eye_dir.x as f64,
        camera.eye_dir.y as f64,
        camera.eye_dir.z as f64,
    );
    let ortho = camera.orthographic;
    let pos_len = solid.positions.len();

    let mut edges: HashMap<u64, EdgeEntry> = HashMap::with_capacity(total_tris + total_tris / 2);

    for t in 0..total_tris {
        let base = t * 3;
        let i0 = solid.indices[base] as usize;
        let i1 = solid.indices[base + 1] as usize;
        let i2 = solid.indices[base + 2] as usize;
        if i0 >= pos_len || i1 >= pos_len || i2 >= pos_len {
            continue;
        }
        let p0 = vert_to_welded[i0];
        let p1 = vert_to_welded[i1];
        let p2 = vert_to_welded[i2];
        if p0 == u32::MAX || p1 == u32::MAX || p2 == u32::MAX || p0 == p1 || p1 == p2 || p2 == p0 {
            continue;
        }

        let w0 = welded_world[p0 as usize];
        let w1 = welded_world[p1 as usize];
        let w2 = welded_world[p2 as usize];

        let fn_d = (w1 - w0).cross(w2 - w0);
        let len = fn_d.length();
        if len < 1e-12 {
            continue;
        }
        let fn_unit_d = (fn_d / len) * (det_sign as f64);
        let fn_unit = Vec3::new(fn_unit_d.x as f32, fn_unit_d.y as f32, fn_unit_d.z as f32);

        let front = if ortho {
            fn_unit_d.dot(eye_dir_d) >= 0.0
        } else {
            let tri_center = (w0 + w1 + w2) * (1.0 / 3.0);
            fn_unit_d.dot(eye_d - tri_center) >= 0.0
        };

        let pairs = [(p0, p1), (p1, p2), (p2, p0)];
        for (a, b) in pairs {
            let (lo, hi) = if a < b { (a, b) } else { (b, a) };
            let key = ((lo as u64) << 32) | (hi as u64);

            edges
                .entry(key)
                .and_modify(|e| {
                    e.count = e.count.saturating_add(1);
                    if e.count >= 3 || e.front0 != front || e.n0.dot(fn_unit) < cos_crease {
                        e.is_feature = true;
                    }
                })
                .or_insert(EdgeEntry {
                    n0: fn_unit,
                    front0: front,
                    count: 1,
                    is_feature: false,
                });
        }
    }

    // Draw every boundary, non-manifold, sharp crease, or view-dependent silhouette edge.
    for (key, entry) in edges {
        if entry.count != 1 && !entry.is_feature {
            continue;
        }
        let lo = (key >> 32) as usize;
        let hi = (key & 0xFFFF_FFFF) as usize;
        let mut wa = welded_world[lo];
        let mut wb = welded_world[hi];

        if let Some(plane) = section {
            let Some((ca, cb)) = plane.clip_segment(wa, wb) else {
                continue;
            };
            wa = ca;
            wb = cb;
        }

        let (va, _) = camera.world_to_view(wa);
        let (vb, _) = camera.world_to_view(wb);
        let Some((cva, cvb)) = camera.clip_segment_near(va, vb) else {
            continue;
        };

        let (x0, y0, z0) = camera.project_view_point(cva, true);
        let (x1, y1, z1) = camera.project_view_point(cvb, true);

        draw_wu_line_depth(
            &mut fb.color,
            &fb.depth,
            fb.width,
            fb.height,
            x0,
            y0,
            z0,
            x1,
            y1,
            z1,
            style.rgb,
            style.alpha,
            style.depth_mode,
        );
    }
}

/// Draw crisp section-plane intersection contour segments collected during rasterization.
pub fn draw_section_cut_contours(
    fb: &mut Framebuffer,
    segments: &[(DVec3, DVec3)],
    camera: &Camera,
    xray: bool,
) {
    if segments.is_empty() {
        return;
    }
    let rgb = if xray {
        Vec3::new(0.06, 0.14, 0.22)
    } else {
        Vec3::new(0.08, 0.10, 0.13)
    };
    let alpha = if xray { 0.82 } else { 0.78 };
    let mode = if xray {
        EdgeDepthMode::Always
    } else {
        EdgeDepthMode::OpaqueTest
    };

    for &(wa, wb) in segments {
        let (va, _) = camera.world_to_view(wa);
        let (vb, _) = camera.world_to_view(wb);
        let Some((cva, cvb)) = camera.clip_segment_near(va, vb) else {
            continue;
        };
        let (x0, y0, z0) = camera.project_view_point(cva, true);
        let (x1, y1, z1) = camera.project_view_point(cvb, true);
        draw_wu_line_depth(
            &mut fb.color,
            &fb.depth,
            fb.width,
            fb.height,
            x0,
            y0,
            z0,
            x1,
            y1,
            z1,
            rgb,
            alpha,
            mode,
        );
    }
}

/// Fast screen-space silhouette and normal-discontinuity edge pass for massive (>300K tri) solids
/// where building full topological edge hash maps would exceed memory/time budgets.
pub fn apply_screen_space_edges(
    fb: &mut Framebuffer,
    solid_mask: &[bool],
    camera: &Camera,
    edge_rgb: Vec3,
    edge_alpha: f32,
) {
    let w = fb.width as usize;
    let h = fb.height as usize;
    if w < 3 || h < 3 || edge_alpha <= 0.0 {
        return;
    }

    let solid_id = &fb.solid_id;
    let depth = &fb.depth;
    let normal = &fb.normal;
    let ortho = camera.orthographic;
    let ortho_depth_thresh = (camera.scene_span * 0.008).max(1e-3);

    // Compute per-pixel edge coverage in parallel, then blend into color buffer.
    let mut coverage = vec![0.0f32; w * h];
    coverage
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, cov_row)| {
            if y == 0 || y + 1 >= h {
                return;
            }
            let row = y * w;
            for x in 1..(w - 1) {
                let idx = row + x;
                let sid = solid_id[idx];
                if sid == 0 {
                    continue;
                }
                let si = (sid - 1) as usize;
                if si >= solid_mask.len() || !solid_mask[si] {
                    continue;
                }

                let d_c = depth[idx];
                let n_c = unpack_normal(normal[idx]);

                let neighbors = [idx - 1, idx + 1, idx - w, idx + w];
                let mut strength = 0.0f32;

                for n_idx in neighbors {
                    let n_sid = solid_id[n_idx];
                    if n_sid != sid {
                        // Outer silhouette or inter-part seam (draw on closer side).
                        if n_sid == 0 || d_c < depth[n_idx] {
                            strength = strength.max(0.85);
                        }
                        continue;
                    }

                    // Depth discontinuity (internal silhouette edge of same solid).
                    let d_n = depth[n_idx];
                    let depth_jump = if ortho {
                        (d_n - d_c) > ortho_depth_thresh
                    } else {
                        // d = -1/z; closer has more negative d, so d_n > d_c means neighbor is farther.
                        let z_c = (-d_c).max(1e-6).recip();
                        let z_n = (-d_n).max(1e-6).recip();
                        (z_n - z_c) > z_c * 0.025
                    };
                    if depth_jump {
                        strength = strength.max(0.80);
                    }

                    // Normal crease discontinuity.
                    let n_n = unpack_normal(normal[n_idx]);
                    let dot = n_c.dot(n_n);
                    if dot < 0.86 {
                        let crease = ((0.86 - dot) / 0.35).clamp(0.0, 1.0) * 0.70;
                        strength = strength.max(crease);
                    }
                }

                cov_row[x] = strength;
            }
        });

    fb.color
        .par_iter_mut()
        .zip(coverage.par_iter())
        .for_each(|(px, &cov)| {
            if cov > 1e-3 {
                blend_over_premul(px, edge_rgb, edge_alpha * cov);
            }
        });
}

/// Draw crisp colored silhouette outlines around highlighted / Fit A / Fit B solids using `solid_id`.
pub fn apply_highlight_outlines(fb: &mut Framebuffer, outline_colors: &[Option<Vec3>]) {
    let w = fb.width as usize;
    let h = fb.height as usize;
    if w < 3 || h < 3 || outline_colors.iter().all(|c| c.is_none()) {
        return;
    }

    let solid_id = &fb.solid_id;
    let mut overlay: Vec<Option<(Vec3, f32)>> = vec![None; w * h];

    overlay
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, out_row)| {
            if y == 0 || y + 1 >= h {
                return;
            }
            let row = y * w;
            for x in 1..(w - 1) {
                let idx = row + x;
                let sid = solid_id[idx];

                // Check if this pixel belongs to an outlined solid and borders a different ID.
                if sid > 0 {
                    if let Some(col) = outline_colors.get((sid - 1) as usize).copied().flatten() {
                        let card_edge = solid_id[idx - 1] != sid
                            || solid_id[idx + 1] != sid
                            || solid_id[idx - w] != sid
                            || solid_id[idx + w] != sid;
                        if card_edge {
                            out_row[x] = Some((col, 0.88));
                            continue;
                        }
                        let diag_edge = solid_id[idx - w - 1] != sid
                            || solid_id[idx - w + 1] != sid
                            || solid_id[idx + w - 1] != sid
                            || solid_id[idx + w + 1] != sid;
                        if diag_edge {
                            out_row[x] = Some((col, 0.45));
                            continue;
                        }
                    }
                }

                // Soft 1px outer halo on backdrop / adjacent non-outlined pixels.
                let mut found: Option<Vec3> = None;
                for n_idx in [idx - 1, idx + 1, idx - w, idx + w] {
                    let n_sid = solid_id[n_idx];
                    if n_sid > 0 && n_sid != sid {
                        if let Some(col) = outline_colors.get((n_sid - 1) as usize).copied().flatten() {
                            found = Some(col);
                            break;
                        }
                    }
                }
                if let Some(col) = found {
                    out_row[x] = Some((col, 0.40));
                }
            }
        });

    fb.color
        .par_iter_mut()
        .zip(overlay.par_iter())
        .for_each(|(px, ov)| {
            if let Some((col, a)) = *ov {
                blend_over_premul(px, col, a);
            }
        });
}

#[inline]
fn unpack_normal(n: [i8; 3]) -> Vec3 {
    Vec3::new(n[0] as f32 / 127.0, n[1] as f32 / 127.0, n[2] as f32 / 127.0)
}
