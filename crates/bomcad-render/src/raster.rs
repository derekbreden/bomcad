use bomcad_mesh::types::{MaterialFinish, SolidMesh};
use glam::{DMat3, DVec3, Vec3};
use rayon::prelude::*;

use crate::camera::{Camera, ScreenVert, ViewVert};
use crate::shading::{StudioRig, blend_over_premul};

/// Horizontal band height in pixels for lock-free parallel rasterization.
const BAND_HEIGHT: usize = 32;
/// Maximum triangles transformed/binned per streaming chunk to cap peak RAM (~6 MB).
const CHUNK_TRIS: usize = 65_536;
/// Maximum section cut contour segments collected to bound memory on huge meshes.
const MAX_SECTION_SEGMENTS: usize = 200_000;

/// Active section clipping plane: fragments where `dot(world - origin, normal) > offset_mm` are discarded.
#[derive(Debug, Clone, Copy)]
pub struct SectionPlane {
    pub normal: DVec3,
    pub origin: DVec3,
    pub offset_mm: f64,
}

impl SectionPlane {
    pub fn new(normal: [f32; 3], offset_mm: f32, scene_center: [f64; 3]) -> Option<Self> {
        if !normal.iter().all(|v| v.is_finite()) || !offset_mm.is_finite() {
            return None;
        }
        let n = DVec3::new(normal[0] as f64, normal[1] as f64, normal[2] as f64);
        let len = n.length();
        if len < 1e-6 {
            return None;
        }
        Some(Self {
            normal: n / len,
            origin: DVec3::new(scene_center[0], scene_center[1], scene_center[2]),
            offset_mm: offset_mm as f64,
        })
    }

    #[inline]
    pub fn signed_dist(&self, world: DVec3) -> f64 {
        (world - self.origin).dot(self.normal) - self.offset_mm
    }

    /// Clip a 3D segment to the kept half-space `signed_dist <= 0`.
    #[inline]
    pub fn clip_segment(&self, mut a: DVec3, mut b: DVec3) -> Option<(DVec3, DVec3)> {
        let da = self.signed_dist(a);
        let db = self.signed_dist(b);
        if da > 0.0 && db > 0.0 {
            return None;
        }
        if da > 0.0 {
            let t = (da / (da - db).max(1e-12)).clamp(0.0, 1.0);
            a = a.lerp(b, t);
        } else if db > 0.0 {
            let t = (db / (db - da).max(1e-12)).clamp(0.0, 1.0);
            b = b.lerp(a, t);
        }
        Some((a, b))
    }
}

/// Primary studio framebuffer storing premultiplied sRGB color, depth, solid ID, and packed normals.
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    /// Premultiplied sRGB `[r*a, g*a, b*a, a]` in `[0, 1]`.
    pub color: Vec<[f32; 4]>,
    /// Linearly-interpolated depth key (smaller is closer to camera).
    pub depth: Vec<f32>,
    /// 1-based solid index (`0` = backdrop).
    pub solid_id: Vec<u32>,
    /// Quantized world-space shaded normal `[-127, 127]` for fast screen-space crease edges.
    pub normal: Vec<[i8; 3]>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let n = width as usize * height as usize;
        Self {
            width,
            height,
            color: vec![[0.0, 0.0, 0.0, 0.0]; n],
            depth: vec![f32::INFINITY; n],
            solid_id: vec![0; n],
            normal: vec![[0, 0, 0]; n],
        }
    }
}

/// Weighted Blended Order-Independent Transparency (WBOIT) buffer for X-ray and Fit ghost passes.
pub struct TranslucentBuffer {
    pub width: u32,
    pub height: u32,
    /// `[sum(r*w), sum(g*w), sum(b*w), sum(w)]`
    pub accum: Vec<[f32; 4]>,
    /// Product of `(1 - alpha_i)`.
    pub reveal: Vec<f32>,
}

impl TranslucentBuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let n = width as usize * height as usize;
        Self {
            width,
            height,
            accum: vec![[0.0, 0.0, 0.0, 0.0]; n],
            reveal: vec![1.0; n],
        }
    }

    /// Composite accumulated translucent layers onto the primary framebuffer.
    pub fn composite_onto(&self, fb: &mut Framebuffer, max_opacity: f32) {
        let max_a = max_opacity.clamp(0.05, 0.95);
        fb.color
            .par_iter_mut()
            .zip(self.accum.par_iter())
            .zip(self.reveal.par_iter())
            .for_each(|((dst, acc), &rev)| {
                let w_sum = acc[3];
                if w_sum > 1e-6 {
                    let inv_w = 1.0 / w_sum;
                    let avg_rgb = Vec3::new(
                        (acc[0] * inv_w).clamp(0.0, 1.0),
                        (acc[1] * inv_w).clamp(0.0, 1.0),
                        (acc[2] * inv_w).clamp(0.0, 1.0),
                    );
                    let out_a = (1.0 - rev).clamp(0.0, max_a);
                    blend_over_premul(dst, avg_rgb, out_a);
                }
            });
    }
}

/// Prepared per-solid shading and transform parameters for rasterization.
pub struct SolidRasterSpec<'a> {
    pub solid_id: u32,
    pub solid: &'a SolidMesh,
    pub albedo_linear: Vec3,
    pub finish: MaterialFinish,
    pub alpha: f32,
    pub world_offset: DVec3,
    pub normal_matrix: DMat3,
    pub det_sign: f32,
    pub tri_stride: usize,
    pub is_xray: bool,
}

#[derive(Clone, Copy)]
struct PreparedTri {
    v0: ScreenVert,
    v1: ScreenVert,
    v2: ScreenVert,
    inv_area: f32,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    tl0: bool,
    tl1: bool,
    tl2: bool,
    straddles_section: bool,
}

/// Rasterize an opaque solid into `fb` using chunked parallel band rasterization.
/// Optionally collects 3D section cut contour segments if `section_segments` is provided.
pub fn rasterize_solid_opaque(
    fb: &mut Framebuffer,
    spec: &SolidRasterSpec<'_>,
    camera: &Camera,
    rig: &StudioRig,
    section: Option<SectionPlane>,
    mut section_segments: Option<&mut Vec<(DVec3, DVec3)>>,
) {
    let total_tris = spec.solid.indices.len() / 3;
    if total_tris == 0 || fb.width == 0 || fb.height == 0 {
        return;
    }

    let stride = spec.tri_stride.max(1);
    let step_indices = CHUNK_TRIS * stride;
    let w = fb.width as usize;
    let h = fb.height as usize;
    let num_bands = h.div_ceil(BAND_HEIGHT);

    let mut band_bins: Vec<Vec<u32>> = vec![Vec::new(); num_bands];

    let mut tri_start = 0usize;
    while tri_start < total_tris {
        let tri_end = (tri_start + step_indices).min(total_tris);
        let collect_cuts = section.is_some()
            && section_segments
                .as_ref()
                .is_some_and(|v| v.len() < MAX_SECTION_SEGMENTS);

        let (tris, cuts) = prepare_chunk(spec, camera, section, tri_start, tri_end, stride, collect_cuts);

        if let Some(ref mut out_cuts) = section_segments {
            if !cuts.is_empty() && out_cuts.len() < MAX_SECTION_SEGMENTS {
                let remaining = MAX_SECTION_SEGMENTS - out_cuts.len();
                out_cuts.extend(cuts.into_iter().take(remaining));
            }
        }

        if !tris.is_empty() {
            for b in &mut band_bins {
                b.clear();
            }
            for (idx, tri) in tris.iter().enumerate() {
                let b0 = (tri.min_y as usize) / BAND_HEIGHT;
                let b1 = ((tri.max_y as usize) / BAND_HEIGHT).min(num_bands - 1);
                for bin in &mut band_bins[b0..=b1] {
                    bin.push(idx as u32);
                }
            }

            let band_pixels = BAND_HEIGHT * w;
            fb.color
                .par_chunks_mut(band_pixels)
                .zip(fb.depth.par_chunks_mut(band_pixels))
                .zip(fb.solid_id.par_chunks_mut(band_pixels))
                .zip(fb.normal.par_chunks_mut(band_pixels))
                .zip(band_bins.par_iter())
                .enumerate()
                .for_each(|(band_idx, ((((c_band, d_band), id_band), n_band), bin))| {
                    if bin.is_empty() {
                        return;
                    }
                    let band_y0 = (band_idx * BAND_HEIGHT) as i32;
                    let band_rows = (c_band.len() / w) as i32;
                    let band_y1 = band_y0 + band_rows - 1;

                    for &tri_i in bin {
                        let tri = &tris[tri_i as usize];
                        raster_tri_opaque_band(
                            tri,
                            band_y0,
                            band_y1,
                            w,
                            c_band,
                            d_band,
                            id_band,
                            n_band,
                            spec,
                            camera,
                            rig,
                        );
                    }
                });
        }

        tri_start = tri_end;
    }
}

/// Rasterize a translucent/ghost/X-ray solid into `tbuf`, depth-tested against `opaque_depth`.
pub fn rasterize_solid_translucent(
    tbuf: &mut TranslucentBuffer,
    opaque_depth: &[f32],
    spec: &SolidRasterSpec<'_>,
    camera: &Camera,
    rig: &StudioRig,
    section: Option<SectionPlane>,
    mut section_segments: Option<&mut Vec<(DVec3, DVec3)>>,
) {
    let total_tris = spec.solid.indices.len() / 3;
    if total_tris == 0 || tbuf.width == 0 || tbuf.height == 0 {
        return;
    }

    let stride = spec.tri_stride.max(1);
    let step_indices = CHUNK_TRIS * stride;
    let w = tbuf.width as usize;
    let h = tbuf.height as usize;
    let num_bands = h.div_ceil(BAND_HEIGHT);

    let mut band_bins: Vec<Vec<u32>> = vec![Vec::new(); num_bands];

    let mut tri_start = 0usize;
    while tri_start < total_tris {
        let tri_end = (tri_start + step_indices).min(total_tris);
        let collect_cuts = section.is_some()
            && section_segments
                .as_ref()
                .is_some_and(|v| v.len() < MAX_SECTION_SEGMENTS);

        let (tris, cuts) = prepare_chunk(spec, camera, section, tri_start, tri_end, stride, collect_cuts);

        if let Some(ref mut out_cuts) = section_segments {
            if !cuts.is_empty() && out_cuts.len() < MAX_SECTION_SEGMENTS {
                let remaining = MAX_SECTION_SEGMENTS - out_cuts.len();
                out_cuts.extend(cuts.into_iter().take(remaining));
            }
        }

        if !tris.is_empty() {
            for b in &mut band_bins {
                b.clear();
            }
            for (idx, tri) in tris.iter().enumerate() {
                let b0 = (tri.min_y as usize) / BAND_HEIGHT;
                let b1 = ((tri.max_y as usize) / BAND_HEIGHT).min(num_bands - 1);
                for bin in &mut band_bins[b0..=b1] {
                    bin.push(idx as u32);
                }
            }

            let band_pixels = BAND_HEIGHT * w;
            tbuf.accum
                .par_chunks_mut(band_pixels)
                .zip(tbuf.reveal.par_chunks_mut(band_pixels))
                .zip(opaque_depth.par_chunks(band_pixels))
                .zip(band_bins.par_iter())
                .enumerate()
                .for_each(|(band_idx, (((acc_band, rev_band), d_band), bin))| {
                    if bin.is_empty() {
                        return;
                    }
                    let band_y0 = (band_idx * BAND_HEIGHT) as i32;
                    let band_rows = (acc_band.len() / w) as i32;
                    let band_y1 = band_y0 + band_rows - 1;

                    for &tri_i in bin {
                        let tri = &tris[tri_i as usize];
                        raster_tri_translucent_band(
                            tri,
                            band_y0,
                            band_y1,
                            w,
                            acc_band,
                            rev_band,
                            d_band,
                            spec,
                            camera,
                            rig,
                        );
                    }
                });
        }

        tri_start = tri_end;
    }
}

/// Transform, section-cull, near-clip, project, and screen-cull a chunk of triangles in parallel.
fn prepare_chunk(
    spec: &SolidRasterSpec<'_>,
    camera: &Camera,
    section: Option<SectionPlane>,
    tri_start: usize,
    tri_end: usize,
    stride: usize,
    collect_cuts: bool,
) -> (Vec<PreparedTri>, Vec<(DVec3, DVec3)>) {
    let solid = spec.solid;
    let positions = &solid.positions;
    let normals = &solid.normals;
    let has_normals = normals.len() == positions.len();
    let indices = &solid.indices;
    let pos_len = positions.len();
    let transform = solid.transform;
    let offset = spec.world_offset;
    let nmat = spec.normal_matrix;
    let det_sign = spec.det_sign;

    let wf = camera.width as f32;
    let hf = camera.height as f32;
    let max_x_i = camera.width as i32 - 1;
    let max_y_i = camera.height as i32 - 1;

    // Partition into sub-ranges for parallel preparation with deterministic order.
    let count = (tri_end - tri_start).div_ceil(stride);
    const SUB_BATCH: usize = 2048;
    let num_batches = count.div_ceil(SUB_BATCH);

    let batch_results: Vec<(Vec<PreparedTri>, Vec<(DVec3, DVec3)>)> = (0..num_batches)
        .into_par_iter()
        .map(|batch_idx| {
            let b_start = batch_idx * SUB_BATCH;
            let b_end = (b_start + SUB_BATCH).min(count);
            let mut local_tris = Vec::with_capacity((b_end - b_start) / 2 + 16);
            let mut local_cuts = Vec::new();
            let mut clipped = [ViewVert {
                view_pos: Vec3::ZERO,
                rel_world: Vec3::ZERO,
                normal: Vec3::Z,
                section_dist: 0.0,
            }; 4];

            for k in b_start..b_end {
                let tri_idx = tri_start + k * stride;
                let base = tri_idx * 3;
                let i0 = indices[base] as usize;
                let i1 = indices[base + 1] as usize;
                let i2 = indices[base + 2] as usize;
                if i0 >= pos_len || i1 >= pos_len || i2 >= pos_len {
                    continue;
                }

                let p0_l = positions[i0];
                let p1_l = positions[i1];
                let p2_l = positions[i2];
                if !(is_finite3(p0_l) && is_finite3(p1_l) && is_finite3(p2_l)) {
                    continue;
                }

                let w0 = transform.transform_point3(DVec3::new(p0_l[0] as f64, p0_l[1] as f64, p0_l[2] as f64)) + offset;
                let w1 = transform.transform_point3(DVec3::new(p1_l[0] as f64, p1_l[1] as f64, p1_l[2] as f64)) + offset;
                let w2 = transform.transform_point3(DVec3::new(p2_l[0] as f64, p2_l[1] as f64, p2_l[2] as f64)) + offset;

                let (sd0, sd1, sd2, straddles_section) = if let Some(plane) = section {
                    let d0 = plane.signed_dist(w0);
                    let d1 = plane.signed_dist(w1);
                    let d2 = plane.signed_dist(w2);
                    if d0 > 0.0 && d1 > 0.0 && d2 > 0.0 {
                        continue;
                    }
                    let straddles = d0 > 0.0 || d1 > 0.0 || d2 > 0.0;
                    if straddles && collect_cuts {
                        if let Some(seg) = intersect_tri_plane(w0, w1, w2, d0, d1, d2) {
                            local_cuts.push(seg);
                        }
                    }
                    (d0 as f32, d1 as f32, d2 as f32, straddles)
                } else {
                    (0.0, 0.0, 0.0, false)
                };

                // Geometric fallback normal in world space.
                let face_n_d = (w1 - w0).cross(w2 - w0);
                let face_len = face_n_d.length();
                if face_len < 1e-12 {
                    continue;
                }
                let face_n = Vec3::new(
                    (face_n_d.x / face_len) as f32 * det_sign,
                    (face_n_d.y / face_len) as f32 * det_sign,
                    (face_n_d.z / face_len) as f32 * det_sign,
                );

                let n0 = if has_normals {
                    transform_normal(normals[i0], nmat, face_n)
                } else {
                    face_n
                };
                let n1 = if has_normals {
                    transform_normal(normals[i1], nmat, face_n)
                } else {
                    face_n
                };
                let n2 = if has_normals {
                    transform_normal(normals[i2], nmat, face_n)
                } else {
                    face_n
                };

                let (vp0, rw0) = camera.world_to_view(w0);
                let (vp1, rw1) = camera.world_to_view(w1);
                let (vp2, rw2) = camera.world_to_view(w2);

                let v_in = [
                    ViewVert {
                        view_pos: vp0,
                        rel_world: rw0,
                        normal: n0,
                        section_dist: sd0,
                    },
                    ViewVert {
                        view_pos: vp1,
                        rel_world: rw1,
                        normal: n1,
                        section_dist: sd1,
                    },
                    ViewVert {
                        view_pos: vp2,
                        rel_world: rw2,
                        normal: n2,
                        section_dist: sd2,
                    },
                ];

                let n_out = camera.clip_tri_near(v_in, &mut clipped);
                if n_out < 3 {
                    continue;
                }

                let sv0 = camera.project_view_vert(&clipped[0]);
                let sv1 = camera.project_view_vert(&clipped[1]);
                let sv2 = camera.project_view_vert(&clipped[2]);
                if let Some(pt) = setup_screen_tri(sv0, sv1, sv2, wf, hf, max_x_i, max_y_i, straddles_section) {
                    local_tris.push(pt);
                }

                if n_out == 4 {
                    let sv3 = camera.project_view_vert(&clipped[3]);
                    if let Some(pt) = setup_screen_tri(sv0, sv2, sv3, wf, hf, max_x_i, max_y_i, straddles_section) {
                        local_tris.push(pt);
                    }
                }
            }

            (local_tris, local_cuts)
        })
        .collect();

    let total_t: usize = batch_results.iter().map(|(t, _)| t.len()).sum();
    let total_c: usize = batch_results.iter().map(|(_, c)| c.len()).sum();
    let mut tris = Vec::with_capacity(total_t);
    let mut cuts = Vec::with_capacity(total_c.min(MAX_SECTION_SEGMENTS));
    for (t, c) in batch_results {
        tris.extend(t);
        if cuts.len() < MAX_SECTION_SEGMENTS {
            let rem = MAX_SECTION_SEGMENTS - cuts.len();
            cuts.extend(c.into_iter().take(rem));
        }
    }
    (tris, cuts)
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn setup_screen_tri(
    v0: ScreenVert,
    mut v1: ScreenVert,
    mut v2: ScreenVert,
    wf: f32,
    hf: f32,
    max_x_i: i32,
    max_y_i: i32,
    straddles_section: bool,
) -> Option<PreparedTri> {
    let min_xf = v0.sx.min(v1.sx).min(v2.sx);
    let max_xf = v0.sx.max(v1.sx).max(v2.sx);
    if max_xf < 0.0 || min_xf >= wf {
        return None;
    }
    let min_yf = v0.sy.min(v1.sy).min(v2.sy);
    let max_yf = v0.sy.max(v1.sy).max(v2.sy);
    if max_yf < 0.0 || min_yf >= hf {
        return None;
    }

    // Signed 2x area in Y-down screen space.
    let mut area2 = edge_fn(v0.sx, v0.sy, v1.sx, v1.sy, v2.sx, v2.sy);
    if area2.abs() < 1e-6 {
        return None;
    }
    // Double-sided rasterization: enforce positive area so interior is always e >= 0.
    if area2 < 0.0 {
        std::mem::swap(&mut v1, &mut v2);
        area2 = -area2;
    }

    // Pixel centers live at (x + 0.5, y + 0.5).
    let min_x = ((min_xf - 0.5).ceil() as i32).max(0);
    let max_x = ((max_xf - 0.5).floor() as i32).min(max_x_i);
    if min_x > max_x {
        return None;
    }
    let min_y = ((min_yf - 0.5).ceil() as i32).max(0);
    let max_y = ((max_yf - 0.5).floor() as i32).min(max_y_i);
    if min_y > max_y {
        return None;
    }

    let tl0 = is_top_left(v1.sx, v1.sy, v2.sx, v2.sy);
    let tl1 = is_top_left(v2.sx, v2.sy, v0.sx, v0.sy);
    let tl2 = is_top_left(v0.sx, v0.sy, v1.sx, v1.sy);

    Some(PreparedTri {
        v0,
        v1,
        v2,
        inv_area: 1.0 / area2,
        min_x,
        max_x,
        min_y,
        max_y,
        tl0,
        tl1,
        tl2,
        straddles_section,
    })
}

#[allow(clippy::too_many_arguments)]
fn raster_tri_opaque_band(
    tri: &PreparedTri,
    band_y0: i32,
    band_y1: i32,
    width: usize,
    c_band: &mut [[f32; 4]],
    d_band: &mut [f32],
    id_band: &mut [u32],
    n_band: &mut [[i8; 3]],
    spec: &SolidRasterSpec<'_>,
    camera: &Camera,
    rig: &StudioRig,
) {
    let y0 = tri.min_y.max(band_y0);
    let y1 = tri.max_y.min(band_y1);
    if y0 > y1 {
        return;
    }
    let x0 = tri.min_x;
    let x1 = tri.max_x;

    let v0 = &tri.v0;
    let v1 = &tri.v1;
    let v2 = &tri.v2;

    // Edge steps for incremental evaluation.
    let s0x = v2.sy - v1.sy;
    let s0y = v1.sx - v2.sx;
    let s1x = v0.sy - v2.sy;
    let s1y = v2.sx - v0.sx;
    let s2x = v1.sy - v0.sy;
    let s2y = v0.sx - v1.sx;

    let start_px = x0 as f32 + 0.5;
    let start_py = y0 as f32 + 0.5;

    let mut e0_row = edge_fn(v1.sx, v1.sy, v2.sx, v2.sy, start_px, start_py);
    let mut e1_row = edge_fn(v2.sx, v2.sy, v0.sx, v0.sy, start_px, start_py);
    let mut e2_row = edge_fn(v0.sx, v0.sy, v1.sx, v1.sy, start_px, start_py);

    let inv_area = tri.inv_area;
    let ortho = camera.orthographic;
    let eye_dir = camera.eye_dir;
    let solid_id = spec.solid_id;
    let albedo = spec.albedo_linear;
    let finish = spec.finish;
    let straddles = tri.straddles_section;
    let tl0 = tri.tl0;
    let tl1 = tri.tl1;
    let tl2 = tri.tl2;

    for y in y0..=y1 {
        let mut e0 = e0_row;
        let mut e1 = e1_row;
        let mut e2 = e2_row;
        let row_off = (y - band_y0) as usize * width;

        for x in x0..=x1 {
            let in0 = e0 > 0.0 || (e0 == 0.0 && tl0);
            let in1 = e1 > 0.0 || (e1 == 0.0 && tl1);
            let in2 = e2 > 0.0 || (e2 == 0.0 && tl2);

            if in0 && in1 && in2 {
                let w0 = e0 * inv_area;
                let w1 = e1 * inv_area;
                let w2 = 1.0 - w0 - w1;

                let depth = w0 * v0.depth + w1 * v1.depth + w2 * v2.depth;
                let idx = row_off + x as usize;

                if depth < d_band[idx] {
                    let clipped = if straddles {
                        let s = w0 * v0.section_over_w
                            + w1 * v1.section_over_w
                            + w2 * v2.section_over_w;
                        s > 0.0
                    } else {
                        false
                    };

                    if !clipped {
                        let view_dir = if ortho {
                            eye_dir
                        } else {
                            let rel = v0.rel_world_over_w * w0
                                + v1.rel_world_over_w * w1
                                + v2.rel_world_over_w * w2;
                            (-rel).normalize_or_zero()
                        };

                        let n_interp = (v0.normal_over_w * w0
                            + v1.normal_over_w * w1
                            + v2.normal_over_w * w2)
                            .normalize_or_zero();

                        let srgb = rig.shade_srgb(albedo, finish, n_interp, view_dir);
                        d_band[idx] = depth;
                        c_band[idx] = [srgb.x, srgb.y, srgb.z, 1.0];
                        id_band[idx] = solid_id;

                        // Store oriented normal for screen-space edge detection.
                        let oriented_n = if n_interp.dot(view_dir) < 0.0 {
                            -n_interp
                        } else {
                            n_interp
                        };
                        n_band[idx] = [
                            (oriented_n.x.clamp(-1.0, 1.0) * 127.0) as i8,
                            (oriented_n.y.clamp(-1.0, 1.0) * 127.0) as i8,
                            (oriented_n.z.clamp(-1.0, 1.0) * 127.0) as i8,
                        ];
                    }
                }
            }

            e0 += s0x;
            e1 += s1x;
            e2 += s2x;
        }

        e0_row += s0y;
        e1_row += s1y;
        e2_row += s2y;
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_tri_translucent_band(
    tri: &PreparedTri,
    band_y0: i32,
    band_y1: i32,
    width: usize,
    acc_band: &mut [[f32; 4]],
    rev_band: &mut [f32],
    d_band: &[f32],
    spec: &SolidRasterSpec<'_>,
    camera: &Camera,
    rig: &StudioRig,
) {
    let y0 = tri.min_y.max(band_y0);
    let y1 = tri.max_y.min(band_y1);
    if y0 > y1 {
        return;
    }
    let x0 = tri.min_x;
    let x1 = tri.max_x;

    let v0 = &tri.v0;
    let v1 = &tri.v1;
    let v2 = &tri.v2;

    let s0x = v2.sy - v1.sy;
    let s0y = v1.sx - v2.sx;
    let s1x = v0.sy - v2.sy;
    let s1y = v2.sx - v0.sx;
    let s2x = v1.sy - v0.sy;
    let s2y = v0.sx - v1.sx;

    let start_px = x0 as f32 + 0.5;
    let start_py = y0 as f32 + 0.5;

    let mut e0_row = edge_fn(v1.sx, v1.sy, v2.sx, v2.sy, start_px, start_py);
    let mut e1_row = edge_fn(v2.sx, v2.sy, v0.sx, v0.sy, start_px, start_py);
    let mut e2_row = edge_fn(v0.sx, v0.sy, v1.sx, v1.sy, start_px, start_py);

    let inv_area = tri.inv_area;
    let ortho = camera.orthographic;
    let eye_dir = camera.eye_dir;
    let near = camera.near;
    let inv_range = 1.0 / (camera.far - camera.near).max(1e-3);
    let albedo = spec.albedo_linear;
    let finish = spec.finish;
    let base_alpha = spec.alpha.clamp(0.02, 0.95);
    let is_xray = spec.is_xray;
    let straddles = tri.straddles_section;
    let tl0 = tri.tl0;
    let tl1 = tri.tl1;
    let tl2 = tri.tl2;

    for y in y0..=y1 {
        let mut e0 = e0_row;
        let mut e1 = e1_row;
        let mut e2 = e2_row;
        let row_off = (y - band_y0) as usize * width;

        for x in x0..=x1 {
            let in0 = e0 > 0.0 || (e0 == 0.0 && tl0);
            let in1 = e1 > 0.0 || (e1 == 0.0 && tl1);
            let in2 = e2 > 0.0 || (e2 == 0.0 && tl2);

            if in0 && in1 && in2 {
                let w0 = e0 * inv_area;
                let w1 = e1 * inv_area;
                let w2 = 1.0 - w0 - w1;

                let depth = w0 * v0.depth + w1 * v1.depth + w2 * v2.depth;
                let idx = row_off + x as usize;

                // Test against opaque geometry so ghosts behind opaque Fit A/B stay occluded.
                if depth < d_band[idx] {
                    let clipped = if straddles {
                        let s = w0 * v0.section_over_w
                            + w1 * v1.section_over_w
                            + w2 * v2.section_over_w;
                        s > 0.0
                    } else {
                        false
                    };

                    if !clipped {
                        let view_dir = if ortho {
                            eye_dir
                        } else {
                            let rel = v0.rel_world_over_w * w0
                                + v1.rel_world_over_w * w1
                                + v2.rel_world_over_w * w2;
                            (-rel).normalize_or_zero()
                        };

                        let n_interp = (v0.normal_over_w * w0
                            + v1.normal_over_w * w1
                            + v2.normal_over_w * w2)
                            .normalize_or_zero();

                        let srgb = rig.shade_srgb(albedo, finish, n_interp, view_dir);

                        // Subtle Fresnel rim emphasis for Blueprint X-ray legibility.
                        let eff_alpha = if is_xray {
                            let rim = (1.0 - n_interp.dot(view_dir).abs()).clamp(0.0, 1.0);
                            (base_alpha * (0.85 + 0.45 * rim * rim)).clamp(0.04, 0.45)
                        } else {
                            base_alpha
                        };

                        let vz = if ortho {
                            depth
                        } else {
                            (-depth).max(1e-6).recip()
                        };
                        let z_norm = ((vz - near) * inv_range).clamp(0.0, 1.0);
                        let near_w = 1.0 - z_norm;
                        let weight = eff_alpha * (0.15 + 2.5 * near_w * near_w);

                        let acc = &mut acc_band[idx];
                        acc[0] += srgb.x * weight;
                        acc[1] += srgb.y * weight;
                        acc[2] += srgb.z * weight;
                        acc[3] += weight;
                        rev_band[idx] *= 1.0 - eff_alpha;
                    }
                }
            }

            e0 += s0x;
            e1 += s1x;
            e2 += s2x;
        }

        e0_row += s0y;
        e1_row += s1y;
        e2_row += s2y;
    }
}

#[inline]
fn edge_fn(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
    (px - ax) * (by - ay) - (py - ay) * (bx - ax)
}

#[inline]
fn is_top_left(ax: f32, ay: f32, bx: f32, by: f32) -> bool {
    (by > ay) || (ay == by && bx < ax)
}

#[inline]
fn is_finite3(p: [f32; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

#[inline]
fn transform_normal(local: [f32; 3], nmat: DMat3, fallback: Vec3) -> Vec3 {
    if !is_finite3(local) {
        return fallback;
    }
    let n = nmat * DVec3::new(local[0] as f64, local[1] as f64, local[2] as f64);
    let len_sq = n.length_squared();
    if len_sq > 1e-12 {
        let inv = len_sq.sqrt().recip();
        Vec3::new((n.x * inv) as f32, (n.y * inv) as f32, (n.z * inv) as f32)
    } else {
        fallback
    }
}

/// Compute the line segment where a straddling triangle intersects the section plane (`d == 0`).
#[inline]
fn intersect_tri_plane(
    w0: DVec3,
    w1: DVec3,
    w2: DVec3,
    d0: f64,
    d1: f64,
    d2: f64,
) -> Option<(DVec3, DVec3)> {
    let pts = [w0, w1, w2];
    let ds = [d0, d1, d2];
    let mut hits = [DVec3::ZERO; 3];
    let mut count = 0usize;

    for i in 0..3 {
        let j = (i + 1) % 3;
        let da = ds[i];
        let db = ds[j];
        if (da <= 0.0 && db > 0.0) || (da > 0.0 && db <= 0.0) {
            let denom = da - db;
            if denom.abs() > 1e-12 {
                let t = (da / denom).clamp(0.0, 1.0);
                hits[count] = pts[i].lerp(pts[j], t);
                count += 1;
            }
        }
    }

    if count >= 2 {
        Some((hits[0], hits[1]))
    } else {
        None
    }
}
