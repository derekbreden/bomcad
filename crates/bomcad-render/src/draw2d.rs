use glam::{DVec3, Vec3};

use crate::camera::Camera;
use crate::shading::blend_over_premul;

/// How 2D anti-aliased lines interact with the scene's opaque depth buffer.
#[derive(Debug, Clone, Copy)]
pub enum EdgeDepthMode {
    /// Draw only where `edge_depth <= depth_buf[idx]`.
    OpaqueTest,
    /// Draw with `alpha` in front of opaque surfaces and `hidden_alpha` behind them (X-ray).
    XrayDual { hidden_alpha: f32 },
    /// Draw unconditionally on top of everything.
    Always,
}

/// Draw a thin Xiaolin Wu anti-aliased line segment with interpolated depth testing.
#[allow(clippy::too_many_arguments)]
pub fn draw_wu_line_depth(
    color_buf: &mut [[f32; 4]],
    depth_buf: &[f32],
    width: u32,
    height: u32,
    mut x0: f32,
    mut y0: f32,
    mut z0: f32,
    mut x1: f32,
    mut y1: f32,
    mut z1: f32,
    rgb: Vec3,
    alpha: f32,
    mode: EdgeDepthMode,
) {
    if width == 0 || height == 0 || alpha <= 0.0 {
        return;
    }
    if !(x0.is_finite()
        && y0.is_finite()
        && z0.is_finite()
        && x1.is_finite()
        && y1.is_finite()
        && z1.is_finite())
    {
        return;
    }

    // Clip 2D segment to viewport bounds with Liang-Barsky (also interpolates depth).
    let wf = width as f32;
    let hf = height as f32;
    let Some((cx0, cy0, cz0, cx1, cy1, cz1)) = clip_line_2d(
        x0,
        y0,
        z0,
        x1,
        y1,
        z1,
        -1.0,
        -1.0,
        wf + 1.0,
        hf + 1.0,
    ) else {
        return;
    };
    x0 = cx0;
    y0 = cy0;
    z0 = cz0;
    x1 = cx1;
    y1 = cy1;
    z1 = cz1;

    let steep = (y1 - y0).abs() > (x1 - x0).abs();
    if steep {
        std::mem::swap(&mut x0, &mut y0);
        std::mem::swap(&mut x1, &mut y1);
    }
    if x0 > x1 {
        std::mem::swap(&mut x0, &mut x1);
        std::mem::swap(&mut y0, &mut y1);
        std::mem::swap(&mut z0, &mut z1);
    }

    let dx = x1 - x0;
    let dy = y1 - y0;
    let dz = z1 - z0;

    if dx < 1e-4 {
        let px = x0.floor() as i32;
        let py = y0.floor() as i32;
        let (ix, iy) = if steep { (py, px) } else { (px, py) };
        plot_depth_pixel(color_buf, depth_buf, width, height, ix, iy, z0, rgb, alpha, mode);
        return;
    }

    let gradient = dy / dx;
    let z_grad = dz / dx;

    // Shift into pixel-center coordinates (pixel i centered at i + 0.5).
    let x0c = x0 - 0.5;
    let y0c = y0 - 0.5;
    let x1c = x1 - 0.5;
    let y1c = y1 - 0.5;

    let xend0 = x0c.round();
    let xend1 = x1c.round();
    let xpxl1 = xend0 as i32;
    let xpxl2 = xend1 as i32;

    // Single-column sub-pixel segment: plot once with exact fractional length coverage.
    if xpxl1 == xpxl2 {
        let ym = 0.5 * (y0c + y1c);
        let zm = 0.5 * (z0 + z1);
        let yi = ym.floor() as i32;
        let f = fpart(ym);
        let cov = dx.clamp(0.0, 1.0);
        if steep {
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                yi,
                xpxl1,
                zm,
                rgb,
                alpha * (1.0 - f) * cov,
                mode,
            );
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                yi + 1,
                xpxl1,
                zm,
                rgb,
                alpha * f * cov,
                mode,
            );
        } else {
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                xpxl1,
                yi,
                zm,
                rgb,
                alpha * (1.0 - f) * cov,
                mode,
            );
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                xpxl1,
                yi + 1,
                zm,
                rgb,
                alpha * f * cov,
                mode,
            );
        }
        return;
    }

    // First endpoint.
    let yend0 = y0c + gradient * (xend0 - x0c);
    let zend0 = z0 + z_grad * (xend0 - x0c);
    let xgap0 = rfpart(x0c + 0.5);
    let ypxl1 = yend0.floor() as i32;
    let frac0 = fpart(yend0);
    if steep {
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            ypxl1,
            xpxl1,
            zend0,
            rgb,
            alpha * (1.0 - frac0) * xgap0,
            mode,
        );
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            ypxl1 + 1,
            xpxl1,
            zend0,
            rgb,
            alpha * frac0 * xgap0,
            mode,
        );
    } else {
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            xpxl1,
            ypxl1,
            zend0,
            rgb,
            alpha * (1.0 - frac0) * xgap0,
            mode,
        );
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            xpxl1,
            ypxl1 + 1,
            zend0,
            rgb,
            alpha * frac0 * xgap0,
            mode,
        );
    }

    let mut intery = yend0 + gradient;
    let mut interz = zend0 + z_grad;

    // Second endpoint.
    let yend1 = y1c + gradient * (xend1 - x1c);
    let zend1 = z1 + z_grad * (xend1 - x1c);
    let xgap1 = fpart(x1c + 0.5);
    let ypxl2 = yend1.floor() as i32;
    let frac1 = fpart(yend1);
    if steep {
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            ypxl2,
            xpxl2,
            zend1,
            rgb,
            alpha * (1.0 - frac1) * xgap1,
            mode,
        );
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            ypxl2 + 1,
            xpxl2,
            zend1,
            rgb,
            alpha * frac1 * xgap1,
            mode,
        );
    } else {
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            xpxl2,
            ypxl2,
            zend1,
            rgb,
            alpha * (1.0 - frac1) * xgap1,
            mode,
        );
        plot_depth_pixel(
            color_buf,
            depth_buf,
            width,
            height,
            xpxl2,
            ypxl2 + 1,
            zend1,
            rgb,
            alpha * frac1 * xgap1,
            mode,
        );
    }

    // Main loop between endpoints.
    if steep {
        for x in (xpxl1 + 1)..xpxl2 {
            let yi = intery.floor() as i32;
            let f = fpart(intery);
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                yi,
                x,
                interz,
                rgb,
                alpha * (1.0 - f),
                mode,
            );
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                yi + 1,
                x,
                interz,
                rgb,
                alpha * f,
                mode,
            );
            intery += gradient;
            interz += z_grad;
        }
    } else {
        for x in (xpxl1 + 1)..xpxl2 {
            let yi = intery.floor() as i32;
            let f = fpart(intery);
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                x,
                yi,
                interz,
                rgb,
                alpha * (1.0 - f),
                mode,
            );
            plot_depth_pixel(
                color_buf,
                depth_buf,
                width,
                height,
                x,
                yi + 1,
                interz,
                rgb,
                alpha * f,
                mode,
            );
            intery += gradient;
            interz += z_grad;
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn plot_depth_pixel(
    color_buf: &mut [[f32; 4]],
    depth_buf: &[f32],
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    z: f32,
    rgb: Vec3,
    alpha: f32,
    mode: EdgeDepthMode,
) {
    if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 || alpha <= 1e-4 {
        return;
    }
    let idx = y as usize * width as usize + x as usize;
    let eff_alpha = match mode {
        EdgeDepthMode::OpaqueTest => {
            if z <= depth_buf[idx] {
                alpha
            } else {
                return;
            }
        }
        EdgeDepthMode::XrayDual { hidden_alpha } => {
            if z <= depth_buf[idx] {
                alpha
            } else {
                alpha * hidden_alpha
            }
        }
        EdgeDepthMode::Always => alpha,
    };
    if eff_alpha > 1e-4 {
        blend_over_premul(&mut color_buf[idx], rgb, eff_alpha);
    }
}

/// Draw an anti-aliased capsule (thick line with round caps) on top of the framebuffer.
#[allow(clippy::too_many_arguments)]
pub fn draw_aa_capsule(
    color_buf: &mut [[f32; 4]],
    width: u32,
    height: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    rgb: Vec3,
    alpha: f32,
) {
    if width == 0 || height == 0 || alpha <= 0.0 || radius <= 0.0 {
        return;
    }
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
        return;
    }

    let pad = radius + 1.5;
    let min_x = (x0.min(x1) - pad).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + pad).ceil().min((width - 1) as f32) as i32;
    let min_y = (y0.min(y1) - pad).floor().max(0.0) as i32;
    let max_y = (y0.max(y1) + pad).ceil().min((height - 1) as f32) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }

    let vx = x1 - x0;
    let vy = y1 - y0;
    let seg_len_sq = vx * vx + vy * vy;
    let w = width as usize;

    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        let row = y as usize * w;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let dist = if seg_len_sq > 1e-6 {
                let t = (((px - x0) * vx + (py - y0) * vy) / seg_len_sq).clamp(0.0, 1.0);
                let cx = x0 + vx * t;
                let cy = y0 + vy * t;
                ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt()
            } else {
                ((px - x0) * (px - x0) + (py - y0) * (py - y0)).sqrt()
            };

            let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over_premul(&mut color_buf[row + x as usize], rgb, alpha * cov);
            }
        }
    }
}

/// Draw an anti-aliased filled circle on top of the framebuffer.
#[allow(clippy::too_many_arguments)]
pub fn draw_aa_circle(
    color_buf: &mut [[f32; 4]],
    width: u32,
    height: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    rgb: Vec3,
    alpha: f32,
) {
    if width == 0 || height == 0 || alpha <= 0.0 || radius <= 0.0 {
        return;
    }
    if !(cx.is_finite() && cy.is_finite()) {
        return;
    }

    let pad = radius + 1.5;
    let min_x = (cx - pad).floor().max(0.0) as i32;
    let max_x = (cx + pad).ceil().min((width - 1) as f32) as i32;
    let min_y = (cy - pad).floor().max(0.0) as i32;
    let max_y = (cy + pad).ceil().min((height - 1) as f32) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }

    let w = width as usize;
    for y in min_y..=max_y {
        let dy = (y as f32 + 0.5) - cy;
        let dy2 = dy * dy;
        let row = y as usize * w;
        for x in min_x..=max_x {
            let dx = (x as f32 + 0.5) - cx;
            let dist = (dx * dx + dy2).sqrt();
            let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over_premul(&mut color_buf[row + x as usize], rgb, alpha * cov);
            }
        }
    }
}

/// Draw a high-contrast bright orange `#ff7a3c` dimension caliper line with crisp endpoint dots.
pub fn draw_caliper_overlay(
    color_buf: &mut [[f32; 4]],
    width: u32,
    height: u32,
    camera: &Camera,
    p0: [f32; 3],
    p1: [f32; 3],
) {
    if !(p0.iter().all(|v| v.is_finite()) && p1.iter().all(|v| v.is_finite())) {
        return;
    }
    let w0 = DVec3::new(p0[0] as f64, p0[1] as f64, p0[2] as f64);
    let w1 = DVec3::new(p1[0] as f64, p1[1] as f64, p1[2] as f64);

    let (vp0, _) = camera.world_to_view(w0);
    let (vp1, _) = camera.world_to_view(w1);

    let p0_visible = camera.orthographic || vp0.z >= camera.near;
    let p1_visible = camera.orthographic || vp1.z >= camera.near;

    let Some((cv0, cv1)) = camera.clip_segment_near(vp0, vp1) else {
        return;
    };

    let (sx0, sy0, _) = camera.project_view_point(cv0, false);
    let (sx1, sy1, _) = camera.project_view_point(cv1, false);

    // Clip to a padded screen box so zoomed-in caliper lines remain fast.
    let wf = width as f32;
    let hf = height as f32;
    let Some((lx0, ly0, _, lx1, ly1, _)) = clip_line_2d(
        sx0,
        sy0,
        0.0,
        sx1,
        sy1,
        0.0,
        -16.0,
        -16.0,
        wf + 16.0,
        hf + 16.0,
    ) else {
        return;
    };

    // Scale stroke gently with viewport size so thumbnails and 4K renders both look crisp.
    let scale = (width.min(height) as f32 / 720.0).clamp(0.65, 2.0);
    let orange = Vec3::new(1.0, 122.0 / 255.0, 60.0 / 255.0); // #ff7a3c
    let dark_outline = Vec3::new(0.08, 0.10, 0.12);
    let white = Vec3::ONE;

    // Dark outline behind shaft for contrast against bright or orange geometry.
    draw_aa_capsule(
        color_buf,
        width,
        height,
        lx0,
        ly0,
        lx1,
        ly1,
        2.5 * scale,
        dark_outline,
        0.72,
    );
    // Bright orange shaft.
    draw_aa_capsule(
        color_buf,
        width,
        height,
        lx0,
        ly0,
        lx1,
        ly1,
        1.4 * scale,
        orange,
        1.0,
    );

    // Endpoint markers (dark ring -> orange dot -> white center pinpoint).
    let endpoints = [
        (p0_visible, sx0, sy0),
        (p1_visible, sx1, sy1),
    ];
    for (vis, ex, ey) in endpoints {
        if !vis {
            continue;
        }
        draw_aa_circle(color_buf, width, height, ex, ey, 5.4 * scale, dark_outline, 0.80);
        draw_aa_circle(color_buf, width, height, ex, ey, 4.0 * scale, orange, 1.0);
        draw_aa_circle(color_buf, width, height, ex, ey, 1.5 * scale, white, 0.95);
    }
}

#[inline]
fn fpart(x: f32) -> f32 {
    x - x.floor()
}

#[inline]
fn rfpart(x: f32) -> f32 {
    1.0 - fpart(x)
}

/// Liang-Barsky 2D line clip preserving interpolated depth `z`.
#[allow(clippy::too_many_arguments)]
fn clip_line_2d(
    x0: f32,
    y0: f32,
    z0: f32,
    x1: f32,
    y1: f32,
    z1: f32,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
) -> Option<(f32, f32, f32, f32, f32, f32)> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;

    let checks = [
        (-dx, x0 - min_x),
        (dx, max_x - x0),
        (-dy, y0 - min_y),
        (dy, max_y - y0),
    ];

    for (p, q) in checks {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }

    let nx0 = x0 + t0 * dx;
    let ny0 = y0 + t0 * dy;
    let nz0 = z0 + t0 * (z1 - z0);
    let nx1 = x0 + t1 * dx;
    let ny1 = y0 + t1 * dy;
    let nz1 = z0 + t1 * (z1 - z0);
    Some((nx0, ny0, nz0, nx1, ny1, nz1))
}
