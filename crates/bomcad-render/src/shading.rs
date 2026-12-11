use bomcad_mesh::types::MaterialFinish;
use glam::Vec3;

/// Studio lighting rig (+Z up) and PBR shading parameters.
pub struct StudioRig {
    key_dir: Vec3,
    key_color: Vec3,
    fill_dir: Vec3,
    fill_color: Vec3,
    rim_dir: Vec3,
    rim_color: Vec3,
}

impl Default for StudioRig {
    fn default() -> Self {
        Self::new()
    }
}

impl StudioRig {
    pub fn new() -> Self {
        // Multi-light studio rig (+Z up):
        // key directional (1.0, -1.2, 2.0) intensity 1.15
        // fill (-1.2, 0.8, 0.4) intensity 0.35
        // rear-top rim (-0.4, 1.0, 0.8) intensity 0.45
        Self {
            key_dir: Vec3::new(1.0, -1.2, 2.0).normalize(),
            key_color: Vec3::new(1.00, 0.99, 0.97) * 1.15,
            fill_dir: Vec3::new(-1.2, 0.8, 0.4).normalize(),
            fill_color: Vec3::new(0.92, 0.96, 1.00) * 0.35,
            rim_dir: Vec3::new(-0.4, 1.0, 0.8).normalize(),
            rim_color: Vec3::new(0.95, 0.98, 1.00) * 0.45,
        }
    }

    /// Evaluate double-sided studio PBR shading and return gamma-encoded sRGB in `[0, 1]`.
    ///
    /// - `albedo_linear`: linear RGB surface albedo in `[0, 1]`
    /// - `finish`: material roughness & metalness
    /// - `normal`: interpolated world-space normal (will be normalized; fallback if zero)
    /// - `view_dir`: unit vector pointing from fragment toward camera
    #[inline]
    pub fn shade_srgb(
        &self,
        albedo_linear: Vec3,
        finish: MaterialFinish,
        normal: Vec3,
        view_dir: Vec3,
    ) -> Vec3 {
        let mut n = normal;
        let len_sq = n.length_squared();
        if len_sq > 1e-12 {
            n *= len_sq.sqrt().recip();
        } else {
            n = view_dir;
        }

        // Double-sided shading: flip back-facing normals and darken diffuse by 0.75.
        let mut ndotv = n.dot(view_dir);
        let backface_mul = if ndotv < 0.0 {
            n = -n;
            ndotv = -ndotv;
            0.75
        } else {
            1.0
        };
        let ndotv = ndotv.max(1e-4);

        let roughness = finish.roughness.clamp(0.06, 1.0);
        let metalness = finish.metalness.clamp(0.0, 1.0);
        let albedo = albedo_linear.clamp(Vec3::ZERO, Vec3::ONE);

        let alpha = roughness * roughness;
        let a2 = (alpha * alpha).max(1e-5);
        let k_geom = {
            let r1 = roughness + 1.0;
            (r1 * r1) * 0.125
        };

        let diffuse_base = albedo * (1.0 - metalness) * backface_mul;
        let f0 = Vec3::splat(0.04).lerp(albedo, metalness);

        // Ambient (0.14) + Hemisphere sky/ground (0.35), +Z up.
        let hemi_t = (n.z * 0.5 + 0.5).clamp(0.0, 1.0);
        let sky_col = Vec3::new(0.95, 0.98, 1.02);
        let ground_col = Vec3::new(0.28, 0.31, 0.34);
        let hemi = ground_col.lerp(sky_col, hemi_t) * 0.35;
        let ambient = Vec3::splat(0.14);

        let mut radiance = diffuse_base * (hemi + ambient);

        // Analytic studio environment reflection (essential for metallic aluminum/steel/brass).
        let refl = (n * (2.0 * ndotv) - view_dir).normalize_or_zero();
        let env_t = (refl.z * 0.5 + 0.5).clamp(0.0, 1.0);
        let env_sky = Vec3::new(0.92, 0.96, 1.02);
        let env_ground = Vec3::new(0.22, 0.25, 0.28);
        let env_softbox = (refl.dot(self.key_dir).max(0.0)).powf(5.0) * 0.55;
        let env_rim = (refl.dot(self.rim_dir).max(0.0)).powf(4.0) * 0.25;
        let env_radiance =
            env_ground.lerp(env_sky, env_t.powf(0.8)) + Vec3::splat(env_softbox + env_rim);
        let fresnel_view = schlick_fresnel(f0, ndotv);
        let env_weight = (1.0 - 0.65 * roughness) * (0.28 + 0.55 * metalness) * backface_mul;
        radiance += env_radiance * fresnel_view * env_weight;

        // Direct studio lights: key, fill, rear-top rim.
        radiance += eval_dir_light(
            self.key_dir,
            self.key_color,
            n,
            view_dir,
            ndotv,
            diffuse_base,
            f0,
            a2,
            k_geom,
        );
        radiance += eval_dir_light(
            self.fill_dir,
            self.fill_color,
            n,
            view_dir,
            ndotv,
            diffuse_base,
            f0,
            a2,
            k_geom,
        );
        radiance += eval_dir_light(
            self.rim_dir,
            self.rim_color,
            n,
            view_dir,
            ndotv,
            diffuse_base,
            f0,
            a2,
            k_geom,
        );

        // ACES Filmic tone mapping (exposure = 0.72) + sRGB gamma encode (pow(1/2.2)).
        let mapped = aces_filmic(radiance * 0.72);
        linear_to_srgb_gamma(mapped)
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn eval_dir_light(
    light_dir: Vec3,
    light_color: Vec3,
    n: Vec3,
    v: Vec3,
    ndotv: f32,
    diffuse_base: Vec3,
    f0: Vec3,
    a2: f32,
    k_geom: f32,
) -> Vec3 {
    let ndotl = n.dot(light_dir);
    if ndotl <= 0.0 {
        return Vec3::ZERO;
    }

    let h = (light_dir + v).normalize_or_zero();
    let ndoth = n.dot(h).max(0.0);
    let vdoth = v.dot(h).max(0.0);

    // GGX microfacet specular (energy-matched to studio non-PI-divided Lambertian intensities).
    let denom = ndoth * ndoth * (a2 - 1.0) + 1.0;
    let d_term = a2 / (denom * denom).max(1e-6);

    let g_v = ndotv / (ndotv * (1.0 - k_geom) + k_geom);
    let g_l = ndotl / (ndotl * (1.0 - k_geom) + k_geom);
    let g_term = g_v * g_l;

    let f_term = schlick_fresnel(f0, vdoth);
    let spec_scalar = ((d_term * g_term) / (4.0 * ndotv).max(1e-4)).min(8.0);
    let spec = f_term * spec_scalar;

    let k_d = Vec3::ONE - f_term;
    let diff = k_d * diffuse_base * ndotl;

    (diff + spec) * light_color
}

#[inline]
fn schlick_fresnel(f0: Vec3, cos_theta: f32) -> Vec3 {
    let m = (1.0 - cos_theta).clamp(0.0, 1.0);
    let m2 = m * m;
    let m5 = m2 * m2 * m;
    f0 + (Vec3::ONE - f0) * m5
}

/// Narkowicz ACES Filmic tone mapping curve.
#[inline]
pub fn aces_filmic(x: Vec3) -> Vec3 {
    const A: f32 = 2.51;
    const B: f32 = 0.03;
    const C: f32 = 2.43;
    const D: f32 = 0.59;
    const E: f32 = 0.14;
    let x = x.max(Vec3::ZERO);
    let num = x * (A * x + Vec3::splat(B));
    let den = x * (C * x + Vec3::splat(D)) + Vec3::splat(E);
    (num / den).clamp(Vec3::ZERO, Vec3::ONE)
}

#[inline]
pub fn linear_to_srgb_gamma(c: Vec3) -> Vec3 {
    const INV_GAMMA: f32 = 1.0 / 2.2;
    Vec3::new(
        c.x.clamp(0.0, 1.0).powf(INV_GAMMA),
        c.y.clamp(0.0, 1.0).powf(INV_GAMMA),
        c.z.clamp(0.0, 1.0).powf(INV_GAMMA),
    )
}

#[inline]
pub fn srgb_hex_to_linear(r: u8, g: u8, b: u8) -> Vec3 {
    Vec3::new(
        (r as f32 / 255.0).powf(2.2),
        (g as f32 / 255.0).powf(2.2),
        (b as f32 / 255.0).powf(2.2),
    )
}

/// Radial neutral slate backdrop matching BOMCAD's UI:
/// `#75838b` at `(0.50, 0.40)` -> `#66737a` mid -> `#4f5b62` edges.
pub fn fill_studio_backdrop(color_buf: &mut [[f32; 4]], width: u32, height: u32, transparent: bool) {
    if transparent {
        color_buf.fill([0.0, 0.0, 0.0, 0.0]);
        return;
    }

    const C_CENTER: [f32; 3] = [117.0 / 255.0, 131.0 / 255.0, 139.0 / 255.0]; // #75838b
    const C_MID: [f32; 3] = [102.0 / 255.0, 115.0 / 255.0, 122.0 / 255.0]; // #66737a
    const C_EDGE: [f32; 3] = [79.0 / 255.0, 91.0 / 255.0, 98.0 / 255.0]; // #4f5b62

    // 4x4 ordered Bayer matrix (centered around 0) for subtle anti-banding dither.
    const BAYER4: [[f32; 4]; 4] = [
        [-0.46875, 0.03125, -0.34375, 0.15625],
        [0.28125, -0.21875, 0.40625, -0.09375],
        [-0.28125, 0.21875, -0.40625, 0.09375],
        [0.46875, -0.03125, 0.34375, -0.15625],
    ];

    let w = width as usize;
    let h = height as usize;
    let inv_w = 1.0 / (width.max(1) as f32);
    let inv_h = 1.0 / (height.max(1) as f32);
    let inv_radius = 1.0 / 0.78;
    const DITHER_AMP: f32 = 0.75 / 255.0;

    for y in 0..h {
        let v = (y as f32 + 0.5) * inv_h;
        let dv = v - 0.40;
        let dv2 = dv * dv;
        let row_off = y * w;
        let bayer_row = &BAYER4[y & 3];

        for x in 0..w {
            let u = (x as f32 + 0.5) * inv_w;
            let du = u - 0.50;
            let t = ((du * du + dv2).sqrt() * inv_radius).clamp(0.0, 1.0);

            let (c0, c1, s) = if t < 0.5 {
                (C_CENTER, C_MID, t * 2.0)
            } else {
                (C_MID, C_EDGE, (t - 0.5) * 2.0)
            };

            let dither = bayer_row[x & 3] * DITHER_AMP;
            let r = (c0[0] + (c1[0] - c0[0]) * s + dither).clamp(0.0, 1.0);
            let g = (c0[1] + (c1[1] - c0[1]) * s + dither).clamp(0.0, 1.0);
            let b = (c0[2] + (c1[2] - c0[2]) * s + dither).clamp(0.0, 1.0);

            color_buf[row_off + x] = [r, g, b, 1.0];
        }
    }
}

/// Composite straight-alpha sRGB color over a premultiplied-alpha framebuffer pixel.
#[inline]
pub fn blend_over_premul(dst: &mut [f32; 4], src_rgb: Vec3, src_a: f32) {
    let a = src_a.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv_a = 1.0 - a;
    dst[0] = src_rgb.x * a + dst[0] * inv_a;
    dst[1] = src_rgb.y * a + dst[1] * inv_a;
    dst[2] = src_rgb.z * a + dst[2] * inv_a;
    dst[3] = a + dst[3] * inv_a;
}

/// Convert premultiplied-alpha sRGB `[f32; 4]` framebuffer to straight-alpha RGBA8 bytes.
pub fn framebuffer_to_rgba8(color_buf: &[[f32; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(color_buf.len() * 4);
    for px in color_buf {
        let a = px[3].clamp(0.0, 1.0);
        if a <= 1e-5 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else if a >= 0.9999 {
            out.push(float_to_u8(px[0]));
            out.push(float_to_u8(px[1]));
            out.push(float_to_u8(px[2]));
            out.push(255);
        } else {
            let inv_a = 1.0 / a;
            out.push(float_to_u8(px[0] * inv_a));
            out.push(float_to_u8(px[1] * inv_a));
            out.push(float_to_u8(px[2] * inv_a));
            out.push(float_to_u8(a));
        }
    }
    out
}

#[inline]
fn float_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}
