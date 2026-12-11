//! Pure-Rust studio PBR software rasterizer for BOMCAD.
//!
//! Renders 3D CAD assemblies (`bomcad_mesh::Scene`) to RGBA8 buffers and PNG images with zero
//! GPU or windowing dependencies — suitable for MCP tool responses, before/after change diffs,
//! CLI rendering, and macOS Finder Quick Look thumbnails.

mod camera;
mod draw2d;
mod edges;
mod raster;
mod shading;

use std::path::Path;

use anyhow::{Context, Result, bail};
use bomcad_mesh::types::{Aabb, MaterialFinish, Scene, SolidMesh, body_name_of};
use glam::{DMat3, DVec3, Vec3};
use serde::{Deserialize, Serialize};

use crate::camera::{Camera, aabb_corners};
use crate::draw2d::{EdgeDepthMode, draw_caliper_overlay};
use crate::edges::{
    EdgeStyle, apply_highlight_outlines, apply_screen_space_edges, draw_section_cut_contours,
    draw_solid_feature_edges,
};
use crate::raster::{
    Framebuffer, SectionPlane, SolidRasterSpec, TranslucentBuffer, rasterize_solid_opaque,
    rasterize_solid_translucent,
};
use crate::shading::{
    StudioRig, fill_studio_backdrop, framebuffer_to_rgba8, srgb_hex_to_linear,
};

/// Single-solid triangle ceiling for topological hash edge extraction (above this, use screen-space edges).
const GEOM_EDGE_SOLID_MAX_TRIS: usize = 300_000;
/// Total visible triangle ceiling for full-scene geometric edge extraction in non-X-ray mode.
const GEOM_EDGE_SCENE_MAX_TRIS: usize = 2_500_000;
/// Scene triangle count threshold above which small thumbnails (< 400px) use clean stride decimation.
const MASSIVE_SCENE_TRIS: usize = 2_000_000;
/// Maximum viewport dimension considered a small thumbnail for massive-scene decimation.
const THUMBNAIL_DECIMATE_MAX_DIM: u32 = 400;

/// Configuration options controlling studio software rendering of a [`Scene`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderOptions {
    pub width: u32,
    pub height: u32,
    /// Horizontal orbit angle in degrees (default `-45.0`: `+X, -Y, +Z` front-right-above).
    pub azimuth_deg: f32,
    /// Vertical orbit elevation angle in degrees (default `35.264`: true isometric).
    pub elevation_deg: f32,
    pub orthographic: bool,
    /// Blueprint X-ray mode: translucent ghost pass (`alpha = 0.20`) + crisp crease/silhouette edges.
    pub xray: bool,
    pub show_edges: bool,
    /// When non-empty, only solids matching one of these names/ids/body names are rendered.
    pub only_solids: Vec<String>,
    /// Solids matching any of these names/ids/body names are hidden.
    pub hide_solids: Vec<String>,
    /// Solids tinted warm orange `#ff7a3c` with a crisp highlight border.
    pub highlight_solids: Vec<String>,
    /// Optional section clipping plane normal; fragments with `dot(p - center, n) > section_offset_mm` are clipped.
    pub section_normal: Option<[f32; 3]>,
    pub section_offset_mm: f32,
    /// Optional fit inspection pair `(solid_a, solid_b)`: highlights A in magenta, B in teal, ghosts rest.
    pub fit_pair: Option<(String, String)>,
    /// Optional world-space translation applied to solid B when `fit_pair` is active.
    pub fit_apart_offset: Option<[f32; 3]>,
    /// Optional 3D caliper dimension line `(p0, p1)` drawn in bright orange `#ff7a3c` with endpoint dots.
    pub caliper_line: Option<([f32; 3], [f32; 3])>,
    /// When `false` (default), renders radial neutral slate `#75838b -> #4f5b62` backdrop.
    pub transparent_bg: bool,
    pub zoom: f32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            width: 960,
            height: 720,
            azimuth_deg: -45.0,
            elevation_deg: 35.264,
            orthographic: false,
            xray: false,
            show_edges: true,
            only_solids: Vec::new(),
            hide_solids: Vec::new(),
            highlight_solids: Vec::new(),
            section_normal: None,
            section_offset_mm: 0.0,
            fit_pair: None,
            fit_apart_offset: None,
            caliper_line: None,
            transparent_bg: false,
            zoom: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SolidRole {
    Normal,
    Xray,
    Highlight,
    FitA,
    FitB,
    Ghost,
}

impl SolidRole {
    #[inline]
    fn is_accent(self) -> bool {
        matches!(self, SolidRole::Highlight | SolidRole::FitA | SolidRole::FitB)
    }
}

struct ResolvedSolid<'a> {
    solid_slot: usize,
    solid_id: u32,
    solid: &'a SolidMesh,
    role: SolidRole,
    albedo_linear: Vec3,
    finish: MaterialFinish,
    alpha: f32,
    is_xray: bool,
    world_offset: DVec3,
    world_bounds: Aabb,
    normal_matrix: DMat3,
    det_sign: f32,
    edge_style: EdgeStyle,
    outline_color: Option<Vec3>,
}

/// Render a 3D [`Scene`] to a straight-alpha RGBA8 byte buffer (`width * height * 4` bytes).
pub fn render_scene_rgba(scene: &Scene, opts: &RenderOptions) -> Vec<u8> {
    if opts.width == 0 || opts.height == 0 {
        return Vec::new();
    }
    let Some(pixel_count) = (opts.width as usize).checked_mul(opts.height as usize) else {
        return Vec::new();
    };
    if pixel_count.checked_mul(4).is_none() {
        return Vec::new();
    }

    let mut fb = Framebuffer::new(opts.width, opts.height);
    fill_studio_backdrop(&mut fb.color, opts.width, opts.height, opts.transparent_bg);

    // Resolve visible solids, styling roles, offsets, and effective world bounds.
    let mut resolved = Vec::with_capacity(scene.solids.len());
    let mut has_fit_match = false;
    let mut all_visible_bounds = Aabb::empty();

    for (idx, solid) in scene.solids.iter().enumerate() {
        if !opts.only_solids.is_empty() && !matches_any(solid, &opts.only_solids) {
            continue;
        }
        if matches_any(solid, &opts.hide_solids) {
            continue;
        }

        let role = resolve_role(solid, opts);
        if matches!(role, SolidRole::FitA | SolidRole::FitB) {
            has_fit_match = true;
        }

        let world_offset = if role == SolidRole::FitB {
            sanitize_offset(opts.fit_apart_offset)
        } else {
            DVec3::ZERO
        };

        let world_bounds = effective_world_bounds(solid, world_offset);
        all_visible_bounds.merge(&world_bounds);

        let (normal_matrix, det_sign) = compute_normal_matrix(solid);
        let (albedo_linear, finish, alpha, is_xray, edge_style, outline_color) =
            resolve_material(solid, role, opts.xray);

        resolved.push(ResolvedSolid {
            solid_slot: idx,
            solid_id: (idx as u32).saturating_add(1),
            solid,
            role,
            albedo_linear,
            finish,
            alpha,
            is_xray,
            world_offset,
            world_bounds,
            normal_matrix,
            det_sign,
            edge_style,
            outline_color,
        });
    }

    // Collect framing corners: focus tightly on fit_pair when matched, otherwise all visible solids.
    let mut fit_corners = Vec::with_capacity(resolved.len() * 8 + 2);
    for rs in &resolved {
        let include_in_fit = if has_fit_match {
            matches!(rs.role, SolidRole::FitA | SolidRole::FitB)
        } else {
            true
        };
        if include_in_fit && rs.world_bounds.is_valid() {
            fit_corners.extend_from_slice(&aabb_corners(&rs.world_bounds));
        }
    }

    if let Some((p0, p1)) = opts.caliper_line {
        if p0.iter().all(|v| v.is_finite()) && p1.iter().all(|v| v.is_finite()) {
            let d0 = DVec3::new(p0[0] as f64, p0[1] as f64, p0[2] as f64);
            let d1 = DVec3::new(p1[0] as f64, p1[1] as f64, p1[2] as f64);
            fit_corners.push(d0);
            fit_corners.push(d1);
            all_visible_bounds.expand_point([d0.x, d0.y, d0.z]);
            all_visible_bounds.expand_point([d1.x, d1.y, d1.z]);
        }
    }

    // Section plane is anchored at the scene center (matching bomcad-mesh SectionResult).
    let scene_center = if scene.bounds.is_valid() {
        scene.bounds.center()
    } else if all_visible_bounds.is_valid() {
        all_visible_bounds.center()
    } else {
        [0.0, 0.0, 0.0]
    };
    let section = opts
        .section_normal
        .and_then(|n| SectionPlane::new(n, opts.section_offset_mm, scene_center));

    let camera = Camera::from_fit(
        opts.width,
        opts.height,
        opts.azimuth_deg,
        opts.elevation_deg,
        opts.orthographic,
        opts.zoom,
        &fit_corners,
        &all_visible_bounds,
    );

    // Frustum, sub-pixel, and section-plane AABB cull solids before rasterization.
    let mut active_indices = Vec::with_capacity(resolved.len());
    let mut visible_tris = 0usize;
    let mut has_translucent = false;

    for (ri, rs) in resolved.iter().enumerate() {
        if rs.solid.triangle_count() == 0 || rs.solid.positions.is_empty() {
            continue;
        }
        if camera.project_aabb_screen_bounds(&rs.world_bounds).is_none() {
            continue;
        }
        if let Some(plane) = section {
            if aabb_fully_clipped(&rs.world_bounds, plane) {
                continue;
            }
        }
        visible_tris = visible_tris.saturating_add(rs.solid.triangle_count());
        if rs.alpha < 0.99 {
            has_translucent = true;
        }
        active_indices.push(ri);
    }

    // For massive >2M-tri scenes rendered at small thumbnail sizes (< 400px), use clean stride decimation.
    let small_thumb = opts.width.max(opts.height) < THUMBNAIL_DECIMATE_MAX_DIM;
    let global_stride = if visible_tris > MASSIVE_SCENE_TRIS && small_thumb {
        (visible_tris / 1_200_000).max(2)
    } else {
        1
    };

    let rig = StudioRig::new();
    let mut section_segments: Vec<(DVec3, DVec3)> = Vec::new();

    // Pass 1: Opaque solids (full PBR + depth write).
    for &ri in &active_indices {
        let rs = &resolved[ri];
        if rs.alpha < 0.99 {
            continue;
        }
        let tri_stride = if global_stride > 1 && rs.solid.triangle_count() >= 512 {
            global_stride
        } else {
            1
        };
        let spec = SolidRasterSpec {
            solid_id: rs.solid_id,
            solid: rs.solid,
            albedo_linear: rs.albedo_linear,
            finish: rs.finish,
            alpha: 1.0,
            world_offset: rs.world_offset,
            normal_matrix: rs.normal_matrix,
            det_sign: rs.det_sign,
            tri_stride,
            is_xray: false,
        };
        let cut_sink = if section.is_some() {
            Some(&mut section_segments)
        } else {
            None
        };
        rasterize_solid_opaque(&mut fb, &spec, &camera, &rig, section, cut_sink);
    }

    // Pass 2: Translucent / Blueprint X-ray / Fit ghost solids (WBOIT depth-tested against opaque depth).
    if has_translucent {
        let mut tbuf = TranslucentBuffer::new(opts.width, opts.height);
        for &ri in &active_indices {
            let rs = &resolved[ri];
            if rs.alpha >= 0.99 {
                continue;
            }
            let tri_stride = if global_stride > 1 && rs.solid.triangle_count() >= 512 {
                global_stride
            } else {
                1
            };
            let spec = SolidRasterSpec {
                solid_id: rs.solid_id,
                solid: rs.solid,
                albedo_linear: rs.albedo_linear,
                finish: rs.finish,
                alpha: rs.alpha,
                world_offset: rs.world_offset,
                normal_matrix: rs.normal_matrix,
                det_sign: rs.det_sign,
                tri_stride,
                is_xray: rs.is_xray,
            };
            let cut_sink = if section.is_some() && opts.xray {
                Some(&mut section_segments)
            } else {
                None
            };
            rasterize_solid_translucent(&mut tbuf, &fb.depth, &spec, &camera, &rig, section, cut_sink);
        }
        let max_ghost_opacity = if opts.xray { 0.62 } else { 0.70 };
        tbuf.composite_onto(&mut fb, max_ghost_opacity);
    }

    // Pass 3: Crisp feature & silhouette edges + section contours + highlight outlines.
    let mut screen_edge_mask = vec![false; scene.solids.len()];
    let mut any_screen_edges = false;
    let mut outline_colors: Vec<Option<Vec3>> = vec![None; scene.solids.len()];

    for &ri in &active_indices {
        let rs = &resolved[ri];
        if let Some(col) = rs.outline_color {
            if rs.solid_slot < outline_colors.len() {
                outline_colors[rs.solid_slot] = Some(col);
            }
        }

        let want_edges = opts.show_edges || opts.xray || rs.role.is_accent();
        if !want_edges {
            continue;
        }

        let tris = rs.solid.triangle_count();
        let allow_geom = tris <= GEOM_EDGE_SOLID_MAX_TRIS
            && (visible_tris <= GEOM_EDGE_SCENE_MAX_TRIS || opts.xray || rs.role.is_accent());

        if allow_geom {
            draw_solid_feature_edges(
                &mut fb,
                rs.solid,
                rs.world_offset,
                rs.det_sign,
                &camera,
                section,
                rs.edge_style,
            );
        } else if rs.alpha >= 0.99 && rs.solid_slot < screen_edge_mask.len() {
            screen_edge_mask[rs.solid_slot] = true;
            any_screen_edges = true;
        }
    }

    if any_screen_edges {
        apply_screen_space_edges(
            &mut fb,
            &screen_edge_mask,
            &camera,
            Vec3::new(0.10, 0.13, 0.16),
            0.46,
        );
    }

    if section.is_some() && !section_segments.is_empty() {
        draw_section_cut_contours(&mut fb, &section_segments, &camera, opts.xray);
    }

    apply_highlight_outlines(&mut fb, &outline_colors);

    // Pass 4: Caliper measurement line & endpoint markers on top of everything.
    if let Some((p0, p1)) = opts.caliper_line {
        draw_caliper_overlay(&mut fb.color, opts.width, opts.height, &camera, p0, p1);
    }

    // Pass 5: Unpremultiply & pack to RGBA8.
    framebuffer_to_rgba8(&fb.color)
}

/// Render a 3D [`Scene`] directly into an encoded sRGB RGBA PNG byte vector.
pub fn render_scene_png(scene: &Scene, opts: &RenderOptions) -> Result<Vec<u8>> {
    if opts.width == 0 || opts.height == 0 {
        bail!(
            "render dimensions must be non-zero (got {}x{})",
            opts.width,
            opts.height
        );
    }
    let rgba = render_scene_rgba(scene, opts);
    encode_rgba_png(&rgba, opts.width, opts.height)
}

/// Load a 3D CAD file via `bomcad_mesh::load_scene` and render a studio Quick Look thumbnail PNG.
///
/// Rejects G-code files (`.gcode`, `.gcode.3mf`) and unsupported/empty files gracefully with an error.
pub fn render_quicklook_png(path: &Path, width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        bail!(
            "Quick Look thumbnail dimensions must be non-zero (got {}x{})",
            width,
            height
        );
    }

    let lower_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower_name.ends_with(".gcode") || lower_name.ends_with(".gcode.3mf") {
        bail!(
            "G-code files are not supported for 3D mesh Quick Look thumbnails: {}",
            path.display()
        );
    }

    let scene = bomcad_mesh::load_scene(path, None)
        .with_context(|| format!("failed to load 3D scene for Quick Look: {}", path.display()))?;
    if scene.solids.is_empty() || scene.total_triangles() == 0 {
        bail!(
            "scene contains no renderable triangles: {}",
            path.display()
        );
    }

    let opts = RenderOptions {
        width,
        height,
        ..Default::default()
    };
    render_scene_png(&scene, &opts)
}

fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| anyhow::anyhow!("render dimensions overflow: {}x{}", width, height))?;
    if rgba.len() != expected {
        bail!(
            "RGBA buffer length mismatch: got {}, expected {} ({}x{})",
            rgba.len(),
            expected,
            width,
            height
        );
    }

    let mut out = Vec::with_capacity(rgba.len() / 4 + 1024);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let mut writer = encoder
            .write_header()
            .context("failed to write PNG header")?;
        writer
            .write_image_data(rgba)
            .context("failed to write PNG image data")?;
    }
    Ok(out)
}

fn matches_solid(solid: &SolidMesh, query: &str) -> bool {
    solid.name == query
        || solid.id == query
        || solid.body_name == query
        || body_name_of(&solid.name) == query
}

fn matches_any(solid: &SolidMesh, list: &[String]) -> bool {
    list.iter().any(|q| matches_solid(solid, q))
}

fn resolve_role(solid: &SolidMesh, opts: &RenderOptions) -> SolidRole {
    if let Some((ref a, ref b)) = opts.fit_pair {
        if matches_solid(solid, a) {
            return SolidRole::FitA;
        }
        if matches_solid(solid, b) {
            return SolidRole::FitB;
        }
        if matches_any(solid, &opts.highlight_solids) {
            return SolidRole::Highlight;
        }
        return SolidRole::Ghost;
    }

    if matches_any(solid, &opts.highlight_solids) {
        return SolidRole::Highlight;
    }
    if opts.xray {
        return SolidRole::Xray;
    }
    SolidRole::Normal
}

fn resolve_material(
    solid: &SolidMesh,
    role: SolidRole,
    xray_mode: bool,
) -> (Vec3, MaterialFinish, f32, bool, EdgeStyle, Option<Vec3>) {
    let base_r = if solid.color[0].is_finite() {
        solid.color[0].clamp(0.0, 1.0)
    } else {
        0.55
    };
    let base_g = if solid.color[1].is_finite() {
        solid.color[1].clamp(0.0, 1.0)
    } else {
        0.58
    };
    let base_b = if solid.color[2].is_finite() {
        solid.color[2].clamp(0.0, 1.0)
    } else {
        0.62
    };
    let base_a = if solid.color[3].is_finite() {
        solid.color[3].clamp(0.0, 1.0)
    } else {
        1.0
    };
    let base_linear = Vec3::new(base_r, base_g, base_b);

    let finish = MaterialFinish {
        roughness: if solid.finish.roughness.is_finite() {
            solid.finish.roughness.clamp(0.06, 1.0)
        } else {
            0.6
        },
        metalness: if solid.finish.metalness.is_finite() {
            solid.finish.metalness.clamp(0.0, 1.0)
        } else {
            0.1
        },
    };

    match role {
        SolidRole::Normal => (
            base_linear,
            finish,
            base_a,
            false,
            EdgeStyle {
                rgb: Vec3::new(0.10, 0.13, 0.16),
                alpha: 0.42,
                depth_mode: EdgeDepthMode::OpaqueTest,
            },
            None,
        ),
        SolidRole::Xray => {
            let blueprint_tint = srgb_hex_to_linear(142, 188, 218);
            (
                base_linear.lerp(blueprint_tint, 0.45),
                MaterialFinish {
                    roughness: 0.42,
                    metalness: 0.08,
                },
                0.20,
                true,
                EdgeStyle {
                    rgb: Vec3::new(0.07, 0.16, 0.26),
                    alpha: 0.78,
                    depth_mode: EdgeDepthMode::XrayDual { hidden_alpha: 0.55 },
                },
                None,
            )
        }
        SolidRole::Highlight => {
            let orange_lin = srgb_hex_to_linear(255, 122, 60); // #ff7a3c
            let depth_mode = if xray_mode {
                EdgeDepthMode::XrayDual { hidden_alpha: 0.45 }
            } else {
                EdgeDepthMode::OpaqueTest
            };
            (
                base_linear.lerp(orange_lin, 0.78),
                MaterialFinish {
                    roughness: finish.roughness.min(0.45),
                    metalness: finish.metalness.min(0.25),
                },
                if xray_mode { 0.58 } else { 1.0 },
                false,
                EdgeStyle {
                    rgb: Vec3::new(0.42, 0.14, 0.04),
                    alpha: 0.72,
                    depth_mode,
                },
                Some(Vec3::new(1.0, 122.0 / 255.0, 60.0 / 255.0)),
            )
        }
        SolidRole::FitA => {
            // Vivid magenta #e6399b
            let mag_lin = srgb_hex_to_linear(230, 57, 155);
            (
                mag_lin,
                MaterialFinish {
                    roughness: 0.40,
                    metalness: 0.12,
                },
                1.0,
                false,
                EdgeStyle {
                    rgb: Vec3::new(0.38, 0.06, 0.22),
                    alpha: 0.68,
                    depth_mode: EdgeDepthMode::OpaqueTest,
                },
                Some(Vec3::new(230.0 / 255.0, 57.0 / 255.0, 155.0 / 255.0)),
            )
        }
        SolidRole::FitB => {
            // Vivid teal #1ec8c8
            let teal_lin = srgb_hex_to_linear(30, 200, 200);
            (
                teal_lin,
                MaterialFinish {
                    roughness: 0.40,
                    metalness: 0.12,
                },
                1.0,
                false,
                EdgeStyle {
                    rgb: Vec3::new(0.04, 0.30, 0.32),
                    alpha: 0.68,
                    depth_mode: EdgeDepthMode::OpaqueTest,
                },
                Some(Vec3::new(30.0 / 255.0, 200.0 / 255.0, 200.0 / 255.0)),
            )
        }
        SolidRole::Ghost => {
            let ghost_tint = srgb_hex_to_linear(175, 188, 198);
            (
                base_linear.lerp(ghost_tint, 0.70),
                MaterialFinish {
                    roughness: 0.65,
                    metalness: 0.05,
                },
                0.16,
                true,
                EdgeStyle {
                    rgb: Vec3::new(0.20, 0.25, 0.30),
                    alpha: 0.24,
                    depth_mode: EdgeDepthMode::OpaqueTest,
                },
                None,
            )
        }
    }
}

fn sanitize_offset(offset: Option<[f32; 3]>) -> DVec3 {
    match offset {
        Some([x, y, z]) if x.is_finite() && y.is_finite() && z.is_finite() => {
            DVec3::new(x as f64, y as f64, z as f64)
        }
        _ => DVec3::ZERO,
    }
}

fn effective_world_bounds(solid: &SolidMesh, world_offset: DVec3) -> Aabb {
    if solid.bounds.is_valid() {
        return Aabb {
            min: [
                solid.bounds.min[0] + world_offset.x,
                solid.bounds.min[1] + world_offset.y,
                solid.bounds.min[2] + world_offset.z,
            ],
            max: [
                solid.bounds.max[0] + world_offset.x,
                solid.bounds.max[1] + world_offset.y,
                solid.bounds.max[2] + world_offset.z,
            ],
        };
    }
    let mut b = Aabb::empty();
    for p in &solid.positions {
        if !(p[0].is_finite() && p[1].is_finite() && p[2].is_finite()) {
            continue;
        }
        let wp = solid.world_point(*p) + world_offset;
        b.expand_point([wp.x, wp.y, wp.z]);
    }
    b
}

fn compute_normal_matrix(solid: &SolidMesh) -> (DMat3, f32) {
    let m3 = DMat3::from_mat4(solid.transform);
    let det = m3.determinant();
    let nmat = if det.is_finite() && det.abs() > 1e-12 {
        m3.inverse().transpose()
    } else {
        m3
    };
    let det_sign = if det < 0.0 { -1.0 } else { 1.0 };
    (nmat, det_sign)
}

fn aabb_fully_clipped(aabb: &Aabb, plane: SectionPlane) -> bool {
    if !aabb.is_valid() {
        return true;
    }
    aabb_corners(aabb)
        .iter()
        .all(|&c| plane.signed_dist(c) > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DMat4;

    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

    fn decode_png_rgba(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        assert!(png_bytes.len() > 32, "PNG too small: {} bytes", png_bytes.len());
        assert_eq!(&png_bytes[..8], PNG_MAGIC, "invalid PNG magic header");

        let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
        let mut reader = decoder.read_info().expect("failed to decode PNG header");
        let mut buf = vec![0u8; reader.output_buffer_size().expect("PNG output buffer size")];
        let info = reader.next_frame(&mut buf).expect("failed to decode PNG frame");
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        buf.truncate(info.buffer_size());
        (info.width, info.height, buf)
    }

    fn count_unique_rgb(rgba: &[u8]) -> usize {
        let mut set = std::collections::HashSet::new();
        for px in rgba.chunks_exact(4) {
            set.insert((px[0], px[1], px[2]));
        }
        set.len()
    }

    fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
        assert_eq!(a.len(), b.len());
        let sum: u64 = a
            .iter()
            .zip(b.iter())
            .map(|(&x, &y)| x.abs_diff(y) as u64)
            .sum();
        sum as f64 / a.len().max(1) as f64
    }

    fn make_unit_cube_solid(name: &str, offset: [f64; 3], color: [f32; 4]) -> SolidMesh {
        // 24 flat-shaded vertices (6 faces * 4 corners) so normals and edge welding are exercised.
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            ([0.0, 0.0, 1.0], [[-5.0, -5.0, 5.0], [5.0, -5.0, 5.0], [5.0, 5.0, 5.0], [-5.0, 5.0, 5.0]]),
            ([0.0, 0.0, -1.0], [[-5.0, 5.0, -5.0], [5.0, 5.0, -5.0], [5.0, -5.0, -5.0], [-5.0, -5.0, -5.0]]),
            ([1.0, 0.0, 0.0], [[5.0, -5.0, -5.0], [5.0, 5.0, -5.0], [5.0, 5.0, 5.0], [5.0, -5.0, 5.0]]),
            ([-1.0, 0.0, 0.0], [[-5.0, 5.0, -5.0], [-5.0, -5.0, -5.0], [-5.0, -5.0, 5.0], [-5.0, 5.0, 5.0]]),
            ([0.0, 1.0, 0.0], [[5.0, 5.0, -5.0], [-5.0, 5.0, -5.0], [-5.0, 5.0, 5.0], [5.0, 5.0, 5.0]]),
            ([0.0, -1.0, 0.0], [[-5.0, -5.0, -5.0], [5.0, -5.0, -5.0], [5.0, -5.0, 5.0], [-5.0, -5.0, 5.0]]),
        ];
        let mut positions = Vec::with_capacity(24);
        let mut normals = Vec::with_capacity(24);
        let mut indices = Vec::with_capacity(36);
        for (n, quad) in faces {
            let base = positions.len() as u32;
            for p in quad {
                positions.push(p);
                normals.push(n);
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        let mut solid = SolidMesh {
            id: name.to_string(),
            name: name.to_string(),
            body_name: body_name_of(name).to_string(),
            material_id: None,
            color,
            finish: MaterialFinish {
                roughness: 0.35,
                metalness: 0.4,
            },
            transform: DMat4::from_translation(DVec3::new(offset[0], offset[1], offset[2])),
            positions,
            normals,
            indices,
            faces: Vec::new(),
            face_sources: None,
            features: Vec::new(),
            bounds: Aabb::empty(),
            source_file: None,
        };
        solid.compute_world_bounds();
        solid
    }

    #[test]
    fn test_render_options_defaults() {
        let opts = RenderOptions::default();
        assert_eq!(opts.width, 960);
        assert_eq!(opts.height, 720);
        assert!((opts.azimuth_deg - (-45.0)).abs() < 1e-4);
        assert!((opts.elevation_deg - 35.264).abs() < 1e-3);
        assert!(!opts.orthographic);
        assert!(!opts.xray);
        assert!(opts.show_edges);
        assert!(!opts.transparent_bg);
        assert!((opts.zoom - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_sample_scene_studio_render_png() {
        let scene = bomcad_mesh::sample::build_sample_scene();
        let opts = RenderOptions {
            width: 320,
            height: 240,
            ..Default::default()
        };
        let png = render_scene_png(&scene, &opts).expect("studio render failed");
        let (w, h, rgba) = decode_png_rgba(&png);
        assert_eq!((w, h), (320, 240));
        assert!(
            count_unique_rgb(&rgba) > 100,
            "expected rich non-uniform studio shading on sample scene"
        );
    }

    #[test]
    fn test_sample_scene_xray_section_and_fit_modes() {
        let scene = bomcad_mesh::sample::build_sample_scene();
        let base_opts = RenderOptions {
            width: 240,
            height: 180,
            ..Default::default()
        };
        let base_png = render_scene_png(&scene, &base_opts).expect("base render failed");
        let (_, _, base_rgba) = decode_png_rgba(&base_png);

        // X-ray blueprint mode.
        let xray_opts = RenderOptions {
            xray: true,
            ..base_opts.clone()
        };
        let xray_png = render_scene_png(&scene, &xray_opts).expect("xray render failed");
        let (_, _, xray_rgba) = decode_png_rgba(&xray_png);
        assert!(count_unique_rgb(&xray_rgba) > 40);
        assert!(
            mean_abs_diff(&base_rgba, &xray_rgba) > 2.0,
            "X-ray mode should visibly differ from opaque studio render"
        );

        // Section plane mode cutting right through the scene center.
        let section_opts = RenderOptions {
            section_normal: Some([0.0, -1.0, 0.0]),
            section_offset_mm: 0.0,
            ..base_opts.clone()
        };
        let section_png = render_scene_png(&scene, &section_opts).expect("section render failed");
        let (_, _, section_rgba) = decode_png_rgba(&section_png);
        assert!(count_unique_rgb(&section_rgba) > 50);
        assert!(
            mean_abs_diff(&base_rgba, &section_rgba) > 1.0,
            "Section plane should visibly clip sample geometry"
        );

        // Fit mode with magenta/teal pair, exploded offset on B, and orange caliper line.
        assert!(
            scene.solids.len() >= 2,
            "sample scene expected to contain at least 2 solids for fit mode"
        );
        let name_a = scene.solids[0].name.clone();
        let name_b = scene.solids[1].name.clone();
        let c0 = scene.solids[0].bounds.center();
        let c1 = scene.solids[1].bounds.center();
        let fit_opts = RenderOptions {
            fit_pair: Some((name_a, name_b)),
            fit_apart_offset: Some([0.0, 0.0, 10.0]),
            caliper_line: Some((
                [c0[0] as f32, c0[1] as f32, c0[2] as f32],
                [c1[0] as f32, c1[1] as f32, (c1[2] + 10.0) as f32],
            )),
            ..base_opts
        };
        let fit_png = render_scene_png(&scene, &fit_opts).expect("fit render failed");
        let (_, _, fit_rgba) = decode_png_rgba(&fit_png);
        assert!(count_unique_rgb(&fit_rgba) > 60);
        assert!(
            mean_abs_diff(&base_rgba, &fit_rgba) > 2.0,
            "Fit mode should visibly differ from default render"
        );

        // Verify bright orange #ff7a3c caliper pixels are present.
        let has_orange_caliper = fit_rgba
            .chunks_exact(4)
            .any(|p| p[0] > 235 && p[1] > 100 && p[1] < 155 && p[2] < 90);
        assert!(
            has_orange_caliper,
            "expected bright orange #ff7a3c caliper overlay pixels in fit render"
        );
    }

    #[test]
    fn test_ortho_top_pole_and_transparent_bg() {
        let mut scene = Scene {
            model_key: "cubes".into(),
            sha256: "0".into(),
            solids: vec![
                make_unit_cube_solid("block_a", [0.0, 0.0, 0.0], [0.6, 0.65, 0.72, 1.0]),
                make_unit_cube_solid("block_b", [14.0, 0.0, 0.0], [0.8, 0.25, 0.15, 1.0]),
            ],
            bounds: Aabb::empty(),
        };
        scene.recompute_bounds();

        let opts = RenderOptions {
            width: 160,
            height: 120,
            elevation_deg: 90.0, // Exact +Z top view pole must never panic.
            orthographic: true,
            transparent_bg: true,
            highlight_solids: vec!["block_b".into()],
            ..Default::default()
        };
        let png = render_scene_png(&scene, &opts).expect("ortho transparent render failed");
        let (_, _, rgba) = decode_png_rgba(&png);

        let transparent_px = rgba.chunks_exact(4).filter(|p| p[3] == 0).count();
        let opaque_px = rgba.chunks_exact(4).filter(|p| p[3] == 255).count();
        assert!(transparent_px > 500, "expected transparent backdrop pixels");
        assert!(opaque_px > 500, "expected opaque rendered solid pixels");
    }

    #[test]
    fn test_malformed_and_degenerate_inputs_never_panic() {
        let bad_solid = SolidMesh {
            id: "bad".into(),
            name: "bad".into(),
            body_name: "bad".into(),
            material_id: None,
            color: [f32::NAN, f32::INFINITY, -1.0, f32::NAN],
            finish: MaterialFinish {
                roughness: f32::NAN,
                metalness: f32::NEG_INFINITY,
            },
            transform: DMat4::ZERO,
            positions: vec![[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![], // Mismatched normals len.
            indices: vec![0, 1, 2, 99, 100, 101, 2], // Out-of-bounds + trailing index.
            faces: vec![],
            face_sources: None,
            features: vec![],
            bounds: Aabb::empty(),
            source_file: None,
        };
        let scene = Scene {
            model_key: "malformed".into(),
            sha256: String::new(),
            solids: vec![bad_solid],
            bounds: Aabb::empty(),
        };

        let opts = RenderOptions {
            width: 64,
            height: 64,
            azimuth_deg: f32::NAN,
            elevation_deg: f32::INFINITY,
            zoom: -5.0,
            section_normal: Some([0.0, 0.0, 0.0]),
            section_offset_mm: f32::NAN,
            caliper_line: Some(([f32::NAN, 0.0, 0.0], [1.0, 1.0, 1.0])),
            ..Default::default()
        };
        let png = render_scene_png(&scene, &opts).expect("malformed scene should render cleanly");
        let (w, h, _) = decode_png_rgba(&png);
        assert_eq!((w, h), (64, 64));

        let zero_opts = RenderOptions {
            width: 0,
            height: 64,
            ..Default::default()
        };
        assert!(render_scene_rgba(&scene, &zero_opts).is_empty());
        assert!(render_scene_png(&scene, &zero_opts).is_err());
    }

    #[test]
    fn test_quicklook_rejects_gcode_and_invalid_paths() {
        assert!(render_quicklook_png(Path::new("/tmp/plate_1.gcode.3mf"), 256, 256).is_err());
        assert!(render_quicklook_png(Path::new("/tmp/print.gcode"), 256, 256).is_err());
        assert!(render_quicklook_png(Path::new("/tmp/does_not_exist_bomcad.stl"), 256, 256).is_err());
        assert!(render_quicklook_png(Path::new("/tmp/model.stl"), 0, 256).is_err());
    }
}
