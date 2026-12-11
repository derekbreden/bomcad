use bomcad_mesh::types::Aabb;
use glam::{DVec3, Vec3};

/// Right-handed CAD orbit camera (+Z up, -Y front, +X right).
///
/// View space uses:
/// - `+X` right
/// - `+Y` up
/// - `+Z` forward (into the screen, so `vz > 0` is in front of the camera)
#[derive(Debug, Clone)]
pub struct Camera {
    pub width: u32,
    pub height: u32,
    pub eye: DVec3,
    pub right: DVec3,
    pub up: DVec3,
    /// Unit vector pointing from camera toward scene (`-eye_dir`).
    pub forward: DVec3,
    /// Unit vector pointing from scene toward camera (`-forward`).
    pub eye_dir: Vec3,
    pub orthographic: bool,
    pub near: f32,
    pub far: f32,
    /// Perspective: `1.0 / tan(fov_x / 2)`. Ortho: `1.0 / half_w`.
    pub scale_x: f32,
    /// Perspective: `1.0 / tan(fov_y / 2)`. Ortho: `1.0 / half_h`.
    pub scale_y: f32,
    pub half_w_px: f32,
    pub half_h_px: f32,
    /// Approximate scene diameter for orthographic depth bias scaling.
    pub scene_span: f32,
}

/// Vertex attributes in view/world-relative coordinates prior to projection.
#[derive(Debug, Clone, Copy)]
pub struct ViewVert {
    /// Camera-relative view-space coordinates `(vx, vy, vz)` with `+Z` forward.
    pub view_pos: Vec3,
    /// World-space offset from camera eye (`world_pos - eye`), for high-precision view vectors.
    pub rel_world: Vec3,
    /// World-space vertex normal (unit length).
    pub normal: Vec3,
    /// Signed distance to section plane (`> 0` is clipped away).
    pub section_dist: f32,
}

/// Screen-space projected vertex ready for rasterization.
#[derive(Debug, Clone, Copy)]
pub struct ScreenVert {
    pub sx: f32,
    pub sy: f32,
    /// Linearly-interpolated depth key (smaller is closer to camera):
    /// - Perspective: `-1.0 / vz`
    /// - Orthographic: `vz`
    pub depth: f32,
    /// Pre-multiplied by `inv_w` for perspective-correct interpolation.
    pub rel_world_over_w: Vec3,
    /// Pre-multiplied by `inv_w` for perspective-correct interpolation.
    pub normal_over_w: Vec3,
    /// Pre-multiplied by `inv_w` (`> 0` iff world point is on clipped side of section plane).
    pub section_over_w: f32,
}

impl Camera {
    /// Build an auto-framed camera fitting `fit_corners` with a 12% viewport margin,
    /// while computing safe depth bounds covering `all_bounds`.
    pub fn from_fit(
        width: u32,
        height: u32,
        azimuth_deg: f32,
        elevation_deg: f32,
        orthographic: bool,
        zoom: f32,
        fit_corners: &[DVec3],
        all_bounds: &Aabb,
    ) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let aspect = w as f64 / h as f64;

        let az_deg = if azimuth_deg.is_finite() {
            azimuth_deg as f64
        } else {
            -45.0
        };
        let el_deg = if elevation_deg.is_finite() {
            (elevation_deg as f64).clamp(-90.0, 90.0)
        } else {
            35.264
        };
        let zoom_f = if zoom.is_finite() {
            (zoom as f64).clamp(0.05, 100.0)
        } else {
            1.0
        };

        let az = az_deg.to_radians();
        let el = el_deg.to_radians();
        let (sin_az, cos_az) = az.sin_cos();
        let (sin_el, cos_el) = el.sin_cos();

        // Right-handed +Z up, -Y front:
        // az = 0, el = 0 -> eye at (0, -1, 0) looking along +Y, right = +X, up = +Z.
        // az = -45, el = 35.264 -> eye along (+X, -Y, +Z) front-right-above.
        let eye_dir_d = DVec3::new(-sin_az * cos_el, -cos_az * cos_el, sin_el).normalize();
        let forward = -eye_dir_d;
        // Always unit length and continuous even at el = +/-90 deg.
        let right = DVec3::new(cos_az, -sin_az, 0.0).normalize();
        let up = right.cross(forward).normalize();

        // Determine framing target and projected extents from framing corners.
        let fallback_corners: [DVec3; 8];
        let corners: &[DVec3] = if !fit_corners.is_empty() {
            fit_corners
        } else if all_bounds.is_valid() {
            fallback_corners = aabb_corners(all_bounds);
            &fallback_corners
        } else {
            fallback_corners = aabb_corners(&Aabb {
                min: [-10.0, -10.0, -10.0],
                max: [10.0, 10.0, 10.0],
            });
            &fallback_corners
        };

        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut min_z = f64::INFINITY;
        let mut max_z = f64::NEG_INFINITY;

        // First compute centroid as stable reference origin.
        let mut centroid = DVec3::ZERO;
        for &c in corners {
            centroid += c;
        }
        centroid /= corners.len() as f64;

        for &c in corners {
            let d = c - centroid;
            let cx = d.dot(right);
            let cy = d.dot(up);
            let cz = d.dot(eye_dir_d);
            min_x = min_x.min(cx);
            max_x = max_x.max(cx);
            min_y = min_y.min(cy);
            max_y = max_y.max(cy);
            min_z = min_z.min(cz);
            max_z = max_z.max(cz);
        }

        // Recenter target in the camera image plane so silhouette is centered.
        let mid_x = 0.5 * (min_x + max_x);
        let mid_y = 0.5 * (min_y + max_y);
        let mid_z = 0.5 * (min_z + max_z);
        let target = centroid + right * mid_x + up * mid_y + eye_dir_d * mid_z;

        let hx = (0.5 * (max_x - min_x)).max(1e-3);
        let hy = (0.5 * (max_y - min_y)).max(1e-3);
        let hz = (0.5 * (max_z - min_z)).max(1e-3);
        let fit_span = (2.0 * (hx * hx + hy * hy + hz * hz).sqrt()).max(1e-2);

        const MARGIN: f64 = 1.12;
        const FOV_Y_DEG: f64 = 45.0;

        let (eye, scale_x, scale_y, near, far, scene_span) = if orthographic {
            let half_h = (hy.max(hx / aspect) * MARGIN) / zoom_f;
            let half_w = half_h * aspect;

            // Cover full scene depth (including ghosted context outside fit_pair).
            let (scene_min_z, scene_max_z) = projected_depth_range(all_bounds, target, eye_dir_d, hz);
            let span = (scene_max_z - scene_min_z).max(fit_span);
            let dist = scene_max_z + span * 0.5 + 1.0;
            let eye = target + eye_dir_d * dist;
            let near = (dist - scene_max_z - span * 0.25).max(1e-3) as f32;
            let far = (dist - scene_min_z + span * 0.5).max(near as f64 + 1.0) as f32;

            (
                eye,
                (1.0 / half_w.max(1e-6)) as f32,
                (1.0 / half_h.max(1e-6)) as f32,
                near,
                far,
                span as f32,
            )
        } else {
            let tan_half_y = (0.5 * FOV_Y_DEG).to_radians().tan();
            let tan_half_x = tan_half_y * aspect;

            // Exact perspective fit over every corner so no corner clips the 12% margin.
            let mut req_dist = fit_span * 0.5;
            for &c in corners {
                let d = c - target;
                let dx = d.dot(right).abs();
                let dy = d.dot(up).abs();
                let dz = d.dot(eye_dir_d);
                let dist_x = dz + (dx * MARGIN) / tan_half_x;
                let dist_y = dz + (dy * MARGIN) / tan_half_y;
                req_dist = req_dist.max(dist_x).max(dist_y);
            }

            let dist = (req_dist / zoom_f).max(fit_span * 0.02).max(1e-3);
            let eye = target + eye_dir_d * dist;

            let (scene_min_z, scene_max_z) = projected_depth_range(all_bounds, target, eye_dir_d, hz);
            let span = (scene_max_z - scene_min_z).max(fit_span);
            let closest_depth = dist - scene_max_z;
            let farthest_depth = dist - scene_min_z;

            let near = if closest_depth > dist * 0.02 {
                (closest_depth * 0.4).max(dist * 1e-3).max(1e-3)
            } else {
                (dist * 2e-3).max(1e-3).min(0.25)
            } as f32;
            let far = (farthest_depth + span * 0.5).max(near as f64 + 1.0) as f32;

            (
                eye,
                (1.0 / tan_half_x) as f32,
                (1.0 / tan_half_y) as f32,
                near,
                far,
                span as f32,
            )
        };

        Self {
            width: w,
            height: h,
            eye,
            right,
            up,
            forward,
            eye_dir: Vec3::new(eye_dir_d.x as f32, eye_dir_d.y as f32, eye_dir_d.z as f32),
            orthographic,
            near,
            far,
            scale_x,
            scale_y,
            half_w_px: 0.5 * w as f32,
            half_h_px: 0.5 * h as f32,
            scene_span,
        }
    }

    /// Transform a world-space point into view space `(vx, vy, vz)` and eye-relative world vector.
    #[inline]
    pub fn world_to_view(&self, world: DVec3) -> (Vec3, Vec3) {
        let rel = world - self.eye;
        let vx = rel.dot(self.right) as f32;
        let vy = rel.dot(self.up) as f32;
        let vz = rel.dot(self.forward) as f32;
        (
            Vec3::new(vx, vy, vz),
            Vec3::new(rel.x as f32, rel.y as f32, rel.z as f32),
        )
    }

    /// Project a view-space vertex (assumed `vz >= near` in perspective mode) into screen space.
    #[inline]
    pub fn project_view_vert(&self, v: &ViewVert) -> ScreenVert {
        if self.orthographic {
            let ndc_x = v.view_pos.x * self.scale_x;
            let ndc_y = v.view_pos.y * self.scale_y;
            ScreenVert {
                sx: (ndc_x + 1.0) * self.half_w_px,
                sy: (1.0 - ndc_y) * self.half_h_px,
                depth: v.view_pos.z,
                rel_world_over_w: v.rel_world,
                normal_over_w: v.normal,
                section_over_w: v.section_dist,
            }
        } else {
            let inv_w = 1.0 / v.view_pos.z.max(1e-6);
            let ndc_x = v.view_pos.x * inv_w * self.scale_x;
            let ndc_y = v.view_pos.y * inv_w * self.scale_y;
            ScreenVert {
                sx: (ndc_x + 1.0) * self.half_w_px,
                sy: (1.0 - ndc_y) * self.half_h_px,
                depth: -inv_w,
                rel_world_over_w: v.rel_world * inv_w,
                normal_over_w: v.normal * inv_w,
                section_over_w: v.section_dist * inv_w,
            }
        }
    }

    /// Project a view-space point to `(sx, sy, depth)` with optional camera-toward bias for overlays/edges.
    #[inline]
    pub fn project_view_point(&self, vp: Vec3, edge_bias: bool) -> (f32, f32, f32) {
        if self.orthographic {
            let ndc_x = vp.x * self.scale_x;
            let ndc_y = vp.y * self.scale_y;
            let bias = if edge_bias {
                self.scene_span * 0.0022
            } else {
                0.0
            };
            (
                (ndc_x + 1.0) * self.half_w_px,
                (1.0 - ndc_y) * self.half_h_px,
                vp.z - bias,
            )
        } else {
            let vz = vp.z.max(1e-6);
            let inv_w = 1.0 / vz;
            let ndc_x = vp.x * inv_w * self.scale_x;
            let ndc_y = vp.y * inv_w * self.scale_y;
            let depth = if edge_bias {
                -inv_w * 1.0035
            } else {
                -inv_w
            };
            (
                (ndc_x + 1.0) * self.half_w_px,
                (1.0 - ndc_y) * self.half_h_px,
                depth,
            )
        }
    }

    /// Clip a triangle against `vz >= near` in perspective mode.
    /// Returns the number of output vertices (`0`, `3`, or `4` -> 0, 1, or 2 triangles).
    #[inline]
    pub fn clip_tri_near(&self, tri: [ViewVert; 3], out: &mut [ViewVert; 4]) -> usize {
        if self.orthographic {
            out[0] = tri[0];
            out[1] = tri[1];
            out[2] = tri[2];
            return 3;
        }

        let near = self.near;
        let d0 = tri[0].view_pos.z - near;
        let d1 = tri[1].view_pos.z - near;
        let d2 = tri[2].view_pos.z - near;

        if d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0 {
            out[0] = tri[0];
            out[1] = tri[1];
            out[2] = tri[2];
            return 3;
        }
        if d0 < 0.0 && d1 < 0.0 && d2 < 0.0 {
            return 0;
        }

        let ds = [d0, d1, d2];
        let mut count = 0usize;
        for i in 0..3 {
            let j = (i + 1) % 3;
            let a = tri[i];
            let b = tri[j];
            let da = ds[i];
            let db = ds[j];

            if da >= 0.0 {
                if count < 4 {
                    out[count] = a;
                    count += 1;
                }
            }
            if (da >= 0.0) != (db >= 0.0) {
                let denom = da - db;
                let t = if denom.abs() > 1e-12 {
                    (da / denom).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                if count < 4 {
                    out[count] = lerp_view_vert(&a, &b, t);
                    count += 1;
                }
            }
        }
        count
    }

    /// Clip a 3D view-space segment against `vz >= near` (perspective only).
    #[inline]
    pub fn clip_segment_near(&self, mut a: Vec3, mut b: Vec3) -> Option<(Vec3, Vec3)> {
        if self.orthographic {
            return Some((a, b));
        }
        let near = self.near;
        let da = a.z - near;
        let db = b.z - near;
        if da < 0.0 && db < 0.0 {
            return None;
        }
        if da < 0.0 {
            let t = (near - a.z) / (b.z - a.z).max(1e-12);
            a = a.lerp(b, t.clamp(0.0, 1.0));
        } else if db < 0.0 {
            let t = (near - b.z) / (a.z - b.z).max(1e-12);
            b = b.lerp(a, t.clamp(0.0, 1.0));
        }
        Some((a, b))
    }

    /// Fast frustum and sub-pixel cull test for a world-space AABB.
    /// Returns `Some((min_x, min_y, max_x, max_y))` in pixel coords if potentially visible.
    pub fn project_aabb_screen_bounds(&self, aabb: &Aabb) -> Option<(f32, f32, f32, f32)> {
        if !aabb.is_valid() {
            return None;
        }
        let corners = aabb_corners(aabb);
        let mut any_in_front = false;
        let mut any_behind = false;

        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for c in corners {
            let (vp, _) = self.world_to_view(c);
            if !self.orthographic {
                if vp.z < self.near {
                    any_behind = true;
                    continue;
                }
                any_in_front = true;
            } else {
                any_in_front = true;
            }
            let (sx, sy, _) = self.project_view_point(vp, false);
            min_x = min_x.min(sx);
            max_x = max_x.max(sx);
            min_y = min_y.min(sy);
            max_y = max_y.max(sy);
        }

        if !any_in_front {
            return None;
        }

        // If the AABB straddles the camera near plane, conservatively treat as full viewport.
        if any_behind {
            return Some((0.0, 0.0, self.width as f32, self.height as f32));
        }

        let wf = self.width as f32;
        let hf = self.height as f32;
        if max_x < 0.0 || min_x >= wf || max_y < 0.0 || min_y >= hf {
            return None;
        }

        // Sub-pixel cull: skip tiny distant parts smaller than 0.25px in both dimensions.
        if (max_x - min_x) < 0.25 && (max_y - min_y) < 0.25 {
            return None;
        }

        Some((
            min_x.max(0.0),
            min_y.max(0.0),
            max_x.min(wf),
            max_y.min(hf),
        ))
    }
}

#[inline]
fn lerp_view_vert(a: &ViewVert, b: &ViewVert, t: f32) -> ViewVert {
    ViewVert {
        view_pos: a.view_pos.lerp(b.view_pos, t),
        rel_world: a.rel_world.lerp(b.rel_world, t),
        normal: a.normal.lerp(b.normal, t),
        section_dist: a.section_dist + (b.section_dist - a.section_dist) * t,
    }
}

pub fn aabb_corners(aabb: &Aabb) -> [DVec3; 8] {
    let [x0, y0, z0] = aabb.min;
    let [x1, y1, z1] = aabb.max;
    [
        DVec3::new(x0, y0, z0),
        DVec3::new(x1, y0, z0),
        DVec3::new(x0, y1, z0),
        DVec3::new(x1, y1, z0),
        DVec3::new(x0, y0, z1),
        DVec3::new(x1, y0, z1),
        DVec3::new(x0, y1, z1),
        DVec3::new(x1, y1, z1),
    ]
}

fn projected_depth_range(bounds: &Aabb, target: DVec3, eye_dir: DVec3, fallback_hz: f64) -> (f64, f64) {
    if !bounds.is_valid() {
        return (-fallback_hz, fallback_hz);
    }
    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;
    for c in aabb_corners(bounds) {
        let cz = (c - target).dot(eye_dir);
        min_z = min_z.min(cz);
        max_z = max_z.max(cz);
    }
    if min_z.is_finite() && max_z.is_finite() {
        (min_z, max_z)
    } else {
        (-fallback_hz, fallback_hz)
    }
}
