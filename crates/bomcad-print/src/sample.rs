use crate::replay::compute_bounds;
use crate::types::{
    PlatePartRef, PlateSummary, PrintPlayback, PrintRoad, RelatedPrintRef, RoadKind, TrackSample,
};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::f32::consts::{FRAC_PI_2, TAU};

pub const BRACKET_PLATE_ID: &str = "bvm-bracket-plate";
pub const BRACKET_MATERIAL_ID: &str = "BVM-0005";
pub const GASKET_PLATE_ID: &str = "bvm-gasket-plate";
pub const GASKET_MATERIAL_ID: &str = "BVM-0009";

/// Return the 2 built-in Sample Product plates for **"Bench Valve Module (BVM-0001)"**.
pub fn sample_plates() -> Vec<PlateSummary> {
    vec![bracket_plate_summary(), gasket_plate_summary()]
}

/// Generate the full multi-layer [`PrintPlayback`] for a built-in sample plate ID or material ID.
pub fn sample_playback(id: &str) -> Option<PrintPlayback> {
    let key = id.trim();
    if key.eq_ignore_ascii_case(BRACKET_PLATE_ID) || key.eq_ignore_ascii_case(BRACKET_MATERIAL_ID) {
        Some(build_bracket_playback())
    } else if key.eq_ignore_ascii_case(GASKET_PLATE_ID)
        || key.eq_ignore_ascii_case(GASKET_MATERIAL_ID)
    {
        Some(build_gasket_playback())
    } else {
        None
    }
}

fn bracket_process() -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "Material".to_string(),
            "Polymaker Fiberon PET-GF15, black (~46.2 g)".to_string(),
        ),
        ("Printer".to_string(), "Bambu Lab X1C / H2C (256 × 256)".to_string()),
        ("Nozzle".to_string(), "0.4 mm Hardened Steel".to_string()),
        ("Build plate".to_string(), "Textured PEI Plate".to_string()),
        (
            "Layer heights".to_string(),
            "0.24 mm nominal (48 layers)".to_string(),
        ),
        ("Walls".to_string(), "3 Classic (120 mm/s)".to_string()),
        ("Infill".to_string(), "18% gyroid".to_string()),
        (
            "Supports".to_string(),
            "Grid / tree pillar under sensor ear + 2-layer interface".to_string(),
        ),
        ("Bridge speed".to_string(), "25 mm/s (connector pocket)".to_string()),
    ])
}

fn gasket_process() -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "Material".to_string(),
            "TPU 90A, Shore 90A black (~11.8 g)".to_string(),
        ),
        ("Printer".to_string(), "Bambu Lab X1C / H2C (256 × 256)".to_string()),
        ("Nozzle".to_string(), "0.4 mm Standard".to_string()),
        ("Build plate".to_string(), "Smooth PEI / Engineering Plate".to_string()),
        (
            "Layer heights".to_string(),
            "0.20 mm nominal (16 layers)".to_string(),
        ),
        ("Walls".to_string(), "Concentric flexible perimeters (35 mm/s)".to_string()),
        ("Infill".to_string(), "100% concentric rings".to_string()),
        ("Supports".to_string(), "Off".to_string()),
    ])
}

fn bracket_plate_summary() -> PlateSummary {
    PlateSummary {
        id: BRACKET_PLATE_ID.to_string(),
        label: "Mounting Bracket · PET-GF15".to_string(),
        scope: "sample".to_string(),
        material: BRACKET_MATERIAL_ID.to_string(),
        filament: "PET-GF15".to_string(),
        detail: "Bench Valve Module (BVM-0001) · PET-GF15 · L-bracket with gyroid infill, connector pocket bridge & supported sensor ear".to_string(),
        plate_index: 1,
        layers: 48,
        estimated_seconds: 8_280.0, // 2h 18m
        filament_grams: Some(46.2),
        thumbnail_path: None,
        replay_path: None,
        resolved_open_path: None,
        resolved_open_kind: None,
        parts: vec![PlatePartRef {
            label: "Mounting Bracket".to_string(),
            material: BRACKET_MATERIAL_ID.to_string(),
            quantity: 1,
        }],
        related_prints: vec![RelatedPrintRef {
            label: "Base Vibration Gasket · TPU 90A".to_string(),
            material: Some(GASKET_MATERIAL_ID.to_string()),
            href: None,
        }],
        process: bracket_process(),
    }
}

fn gasket_plate_summary() -> PlateSummary {
    PlateSummary {
        id: GASKET_PLATE_ID.to_string(),
        label: "Base Vibration Gasket · TPU 90A".to_string(),
        scope: "sample".to_string(),
        material: GASKET_MATERIAL_ID.to_string(),
        filament: "TPU 90A".to_string(),
        detail: "Bench Valve Module (BVM-0001) · TPU 90A · concentric flexible perimeter seal with four bolt-hole bosses".to_string(),
        plate_index: 1,
        layers: 16,
        estimated_seconds: 2_040.0, // 34m
        filament_grams: Some(11.8),
        thumbnail_path: None,
        replay_path: None,
        resolved_open_path: None,
        resolved_open_kind: None,
        parts: vec![PlatePartRef {
            label: "Base Vibration Gasket".to_string(),
            material: GASKET_MATERIAL_ID.to_string(),
            quantity: 1,
        }],
        related_prints: vec![RelatedPrintRef {
            label: "Mounting Bracket · PET-GF15".to_string(),
            material: Some(BRACKET_MATERIAL_ID.to_string()),
            href: None,
        }],
        process: gasket_process(),
    }
}

struct RoadBuilder {
    roads: Vec<PrintRoad>,
    feature_ids: Vec<u32>,
    speeds: Vec<f32>,
}

impl RoadBuilder {
    fn with_capacity(cap: usize) -> Self {
        Self {
            roads: Vec::with_capacity(cap),
            feature_ids: Vec::with_capacity(cap),
            speeds: Vec::with_capacity(cap),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_seg(
        &mut self,
        ax: f32,
        ay: f32,
        bx: f32,
        by: f32,
        z: f32,
        width: f32,
        height: f32,
        kind: RoadKind,
        layer: u32,
        feature_id: u32,
        speed: f32,
    ) {
        if (bx - ax).hypot(by - ay) < 1e-3 {
            return;
        }
        self.roads.push(PrintRoad {
            ax,
            ay,
            az: z,
            bx,
            by,
            bz: z,
            width,
            height,
            kind,
            layer,
        });
        self.feature_ids.push(feature_id);
        self.speeds.push(speed);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_closed_poly(
        &mut self,
        pts: &[(f32, f32)],
        z: f32,
        width: f32,
        height: f32,
        kind: RoadKind,
        layer: u32,
        feature_id: u32,
        speed: f32,
    ) {
        if pts.len() < 2 {
            return;
        }
        for i in 0..pts.len() {
            let (ax, ay) = pts[i];
            let (bx, by) = pts[(i + 1) % pts.len()];
            self.push_seg(ax, ay, bx, by, z, width, height, kind, layer, feature_id, speed);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_open_poly(
        &mut self,
        pts: &[(f32, f32)],
        z: f32,
        width: f32,
        height: f32,
        kind: RoadKind,
        layer: u32,
        feature_id: u32,
        speed: f32,
    ) {
        for pair in pts.windows(2) {
            self.push_seg(
                pair[0].0,
                pair[0].1,
                pair[1].0,
                pair[1].1,
                z,
                width,
                height,
                kind,
                layer,
                feature_id,
                speed,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_circle(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        segments: usize,
        z: f32,
        width: f32,
        height: f32,
        kind: RoadKind,
        layer: u32,
        feature_id: u32,
        speed: f32,
    ) {
        let mut pts = Vec::with_capacity(segments);
        for i in 0..segments {
            let ang = TAU * (i as f32) / (segments as f32);
            pts.push((cx + radius * ang.cos(), cy + radius * ang.sin()));
        }
        self.push_closed_poly(&pts, z, width, height, kind, layer, feature_id, speed);
    }
}

fn chamfered_rect(x0: f32, y0: f32, x1: f32, y1: f32, ch: f32) -> Vec<(f32, f32)> {
    let c = ch.min((x1 - x0) * 0.25).min((y1 - y0) * 0.25).max(0.0);
    if c <= 0.05 {
        return vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    }
    vec![
        (x0 + c, y0),
        (x1 - c, y0),
        (x1, y0 + c),
        (x1, y1 - c),
        (x1 - c, y1),
        (x0 + c, y1),
        (x0, y1 - c),
        (x0, y0 + c),
    ]
}

fn rounded_rect(cx: f32, cy: f32, hw: f32, hh: f32, radius: f32, corner_segs: usize) -> Vec<(f32, f32)> {
    let r = radius.min(hw - 0.2).min(hh - 0.2).max(0.5);
    let centers = [
        (cx + hw - r, cy + hh - r, 0.0),
        (cx - hw + r, cy + hh - r, FRAC_PI_2),
        (cx - hw + r, cy - hh + r, FRAC_PI_2 * 2.0),
        (cx + hw - r, cy - hh + r, FRAC_PI_2 * 3.0),
    ];
    let mut pts = Vec::with_capacity(4 * (corner_segs + 1));
    for (kx, ky, start_ang) in centers {
        for s in 0..=corner_segs {
            let ang = start_ang + FRAC_PI_2 * (s as f32 / corner_segs as f32);
            pts.push((kx + r * ang.cos(), ky + r * ang.sin()));
        }
    }
    pts
}

#[allow(clippy::too_many_arguments)]
fn add_gyroid_infill(
    b: &mut RoadBuilder,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    z: f32,
    pitch: f32,
    amp: f32,
    freq: f32,
    phase: f32,
    steps: usize,
    holes: &[(f32, f32, f32)],
    layer: u32,
    feature_id: u32,
) {
    let mut y_base = y0 + pitch * 0.5;
    let mut row = 0usize;
    while y_base <= y1 - pitch * 0.35 {
        let mut cur_run: Vec<(f32, f32)> = Vec::new();
        for s in 0..=steps {
            let t = s as f32 / steps as f32;
            let x = if row % 2 == 0 {
                x0 + (x1 - x0) * t
            } else {
                x1 - (x1 - x0) * t
            };
            let wave = amp * (x * freq + phase + (row as f32) * 0.9).sin();
            let y = (y_base + wave).clamp(y0 + 0.3, y1 - 0.3);
            let inside_hole = holes
                .iter()
                .any(|&(hx, hy, hr)| (x - hx).hypot(y - hy) < hr);
            if inside_hole {
                if cur_run.len() >= 2 {
                    b.push_open_poly(&cur_run, z, 0.45, 0.24, RoadKind::Model, layer, feature_id, 175.0);
                }
                cur_run.clear();
            } else {
                cur_run.push((x, y));
            }
        }
        if cur_run.len() >= 2 {
            b.push_open_poly(&cur_run, z, 0.45, 0.24, RoadKind::Model, layer, feature_id, 175.0);
        }
        y_base += pitch;
        row += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn add_diagonal_skin(
    b: &mut RoadBuilder,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    z: f32,
    spacing: f32,
    flip: bool,
    holes: &[(f32, f32, f32)],
    layer: u32,
    feature_id: u32,
) {
    let w = x1 - x0;
    let h = y1 - y0;
    let diag = w + h;
    let mut d = spacing;
    let mut idx = 0usize;
    while d < diag - spacing * 0.25 {
        let lx0 = (d - h).max(0.0);
        let ly0 = (d - lx0).clamp(0.0, h);
        let lx1 = d.min(w);
        let ly1 = (d - lx1).clamp(0.0, h);

        let (sx, sy, ex, ey) = if !flip {
            (x0 + lx0, y0 + ly0, x0 + lx1, y0 + ly1)
        } else {
            (x1 - lx0, y0 + ly0, x1 - lx1, y0 + ly1)
        };
        let (ax, ay, bx, by) = if idx % 2 == 0 {
            (sx, sy, ex, ey)
        } else {
            (ex, ey, sx, sy)
        };

        if holes.is_empty() {
            b.push_seg(ax, ay, bx, by, z, 0.44, 0.24, RoadKind::Model, layer, feature_id, 140.0);
        } else {
            push_hole_clipped_seg(
                b,
                ax,
                ay,
                bx,
                by,
                z,
                0.44,
                0.24,
                RoadKind::Model,
                holes,
                layer,
                feature_id,
                140.0,
            );
        }
        d += spacing;
        idx += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_hole_clipped_seg(
    b: &mut RoadBuilder,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    z: f32,
    width: f32,
    height: f32,
    kind: RoadKind,
    holes: &[(f32, f32, f32)],
    layer: u32,
    feature_id: u32,
    speed: f32,
) {
    let len = (bx - ax).hypot(by - ay);
    if len < 1e-3 {
        return;
    }
    let dx = bx - ax;
    let dy = by - ay;
    // Collect parametric intervals [t0, t1] inside any circular hole.
    let mut blocked: Vec<(f32, f32)> = Vec::new();
    let a_coef = dx * dx + dy * dy;
    for &(hx, hy, hr) in holes {
        let fx = ax - hx;
        let fy = ay - hy;
        let b_coef = 2.0 * (fx * dx + fy * dy);
        let c_coef = fx * fx + fy * fy - hr * hr;
        let disc = b_coef * b_coef - 4.0 * a_coef * c_coef;
        if disc > 0.0 {
            let root = disc.sqrt();
            let t0 = ((-b_coef - root) / (2.0 * a_coef)).clamp(0.0, 1.0);
            let t1 = ((-b_coef + root) / (2.0 * a_coef)).clamp(0.0, 1.0);
            if t1 > t0 + 1e-4 {
                blocked.push((t0, t1));
            }
        }
    }
    if blocked.is_empty() {
        b.push_seg(ax, ay, bx, by, z, width, height, kind, layer, feature_id, speed);
        return;
    }
    blocked.sort_by(|u, v| u.0.total_cmp(&v.0));
    let mut cur = 0.0f32;
    for (t0, t1) in blocked {
        if t0 > cur + 1e-3 {
            b.push_seg(
                ax + dx * cur,
                ay + dy * cur,
                ax + dx * t0,
                ay + dy * t0,
                z,
                width,
                height,
                kind,
                layer,
                feature_id,
                speed,
            );
        }
        cur = cur.max(t1);
    }
    if cur < 1.0 - 1e-3 {
        b.push_seg(
            ax + dx * cur,
            ay + dy * cur,
            bx,
            by,
            z,
            width,
            height,
            kind,
            layer,
            feature_id,
            speed,
        );
    }
}

/// Plate 1: `bvm-bracket-plate` (`BVM-0005` — Mounting Bracket · PET-GF15)
fn build_bracket_playback() -> PrintPlayback {
    let features = vec![
        "Travel".to_string(),
        "Outer wall".to_string(),
        "Inner wall".to_string(),
        "Bottom surface".to_string(),
        "Top surface".to_string(),
        "Sparse infill".to_string(),
        "Support".to_string(),
        "Support interface".to_string(),
        "Bridge".to_string(),
    ];
    const F_OUTER: u32 = 1;
    const F_INNER: u32 = 2;
    const F_BOTTOM: u32 = 3;
    const F_TOP: u32 = 4;
    const F_INFILL: u32 = 5;
    const F_SUPPORT: u32 = 6;
    const F_INTERFACE: u32 = 7;
    const F_BRIDGE: u32 = 8;

    let lh = 0.24f32;
    let total_layers = 48u32;
    let total_seconds = 8_280.0f32; // 2h 18m
    let mut b = RoadBuilder::with_capacity(5_000);

    let base_holes = [(-26.0f32, -6.0f32, 4.6f32), (10.0f32, -6.0f32, 4.6f32)];

    for layer in 1..=total_layers {
        let z = layer as f32 * lh;
        let phase = layer as f32 * 0.42;

        // 1. Base flange (layers 1..=14): X in [-42, +28], Y in [-26, +26]
        if layer <= 14 {
            for wall in 0..3u32 {
                let off = wall as f32 * 0.46;
                let fid = if wall == 0 { F_OUTER } else { F_INNER };
                let spd = if wall == 0 { 100.0 } else { 145.0 };
                let poly = chamfered_rect(
                    -42.0 + off,
                    -26.0 + off,
                    28.0 - off,
                    26.0 - off,
                    4.0 - off * 0.4,
                );
                b.push_closed_poly(&poly, z, 0.45, lh, RoadKind::Model, layer, fid, spd);
            }

            // Two M5 mounting bolt bores in the base plate
            for &(hx, hy, _) in &base_holes {
                b.push_circle(hx, hy, 3.2, 10, z, 0.45, lh, RoadKind::Model, layer, F_OUTER, 95.0);
                b.push_circle(hx, hy, 3.68, 10, z, 0.45, lh, RoadKind::Model, layer, F_INNER, 130.0);
            }

            if layer <= 3 {
                add_diagonal_skin(
                    &mut b,
                    -40.2,
                    -24.2,
                    26.2,
                    24.2,
                    z,
                    2.6,
                    layer % 2 == 0,
                    &base_holes,
                    layer,
                    F_BOTTOM,
                );
            } else if layer <= 11 {
                add_gyroid_infill(
                    &mut b,
                    -40.2,
                    -24.2,
                    26.2,
                    24.2,
                    z,
                    7.4,
                    2.2,
                    0.24,
                    phase,
                    10,
                    &base_holes,
                    layer,
                    F_INFILL,
                );
            } else {
                // Solid top skin on exposed front shelf (Y in [-24.2, +8.0])
                add_diagonal_skin(
                    &mut b,
                    -40.2,
                    -24.2,
                    26.2,
                    8.0,
                    z,
                    2.4,
                    layer % 2 == 0,
                    &base_holes,
                    layer,
                    F_TOP,
                );
                // Gyroid continues beneath the rising rear spine
                add_gyroid_infill(
                    &mut b,
                    -40.2,
                    8.4,
                    26.2,
                    24.2,
                    z,
                    6.8,
                    1.8,
                    0.24,
                    phase,
                    8,
                    &[],
                    layer,
                    F_INFILL,
                );
            }
        }

        // 2. Support pillars under cantilevered sensor ear (layers 1..=26): X in [+31, +49], Y in [-11, +11]
        if layer <= 26 {
            // Subtle tree-like organic trunk taper widening near the top support canopy
            let frac = (layer as f32 - 1.0) / 25.0;
            let taper = (1.0 - frac) * 2.2;
            let sx0 = 31.2 + taper * 0.6;
            let sx1 = 49.4 - taper * 0.6;
            let sy0 = -11.4 + taper;
            let sy1 = 11.4 - taper;
            let sup_poly = chamfered_rect(sx0, sy0, sx1, sy1, 2.0);
            b.push_closed_poly(&sup_poly, z, 0.42, lh, RoadKind::Support, layer, F_SUPPORT, 85.0);

            // Internal cross-grid support ribs (zig-zag)
            let mx = 0.5 * (sx0 + sx1);
            let my = 0.5 * (sy0 + sy1);
            b.push_seg(sx0 + 0.5, my, sx1 - 0.5, my, z, 0.42, lh, RoadKind::Support, layer, F_SUPPORT, 90.0);
            b.push_seg(mx, sy0 + 0.5, mx, sy1 - 0.5, z, 0.42, lh, RoadKind::Support, layer, F_SUPPORT, 90.0);
            let qx1 = sx0 + (sx1 - sx0) * 0.25;
            let qx2 = sx0 + (sx1 - sx0) * 0.75;
            b.push_seg(qx1, sy0 + 0.8, qx1, sy1 - 0.8, z, 0.42, lh, RoadKind::Support, layer, F_SUPPORT, 90.0);
            b.push_seg(qx2, sy0 + 0.8, qx2, sy1 - 0.8, z, 0.42, lh, RoadKind::Support, layer, F_SUPPORT, 90.0);
        }

        // 3. Support interface canopy (layers 27..=28): dense hatch directly beneath sensor ear
        if layer == 27 || layer == 28 {
            let ix0 = 30.0f32;
            let ix1 = 50.6f32;
            let iy0 = -12.4f32;
            let iy1 = 12.4f32;
            let ipoly = chamfered_rect(ix0, iy0, ix1, iy1, 2.0);
            b.push_closed_poly(
                &ipoly,
                z,
                0.40,
                lh,
                RoadKind::SupportInterface,
                layer,
                F_INTERFACE,
                55.0,
            );
            if layer == 27 {
                let mut y = iy0 + 1.0;
                let mut k = 0usize;
                while y <= iy1 - 0.8 {
                    if k % 2 == 0 {
                        b.push_seg(ix0 + 0.5, y, ix1 - 0.5, y, z, 0.40, lh, RoadKind::SupportInterface, layer, F_INTERFACE, 55.0);
                    } else {
                        b.push_seg(ix1 - 0.5, y, ix0 + 0.5, y, z, 0.40, lh, RoadKind::SupportInterface, layer, F_INTERFACE, 55.0);
                    }
                    y += 1.05;
                    k += 1;
                }
            } else {
                let mut x = ix0 + 1.0;
                let mut k = 0usize;
                while x <= ix1 - 0.8 {
                    if k % 2 == 0 {
                        b.push_seg(x, iy0 + 0.5, x, iy1 - 0.5, z, 0.40, lh, RoadKind::SupportInterface, layer, F_INTERFACE, 55.0);
                    } else {
                        b.push_seg(x, iy1 - 0.5, x, iy0 + 0.5, z, 0.40, lh, RoadKind::SupportInterface, layer, F_INTERFACE, 55.0);
                    }
                    x += 1.05;
                    k += 1;
                }
            }
        }

        // 4. Vertical spine with open connector pocket (layers 15..=34)
        if (15..=34).contains(&layer) {
            // Left spine pillar: X in [-42, -13], Y in [+8, +26]
            for wall in 0..3u32 {
                let off = wall as f32 * 0.46;
                let fid = if wall == 0 { F_OUTER } else { F_INNER };
                let spd = if wall == 0 { 100.0 } else { 145.0 };
                let poly = chamfered_rect(-42.0 + off, 8.0 + off, -13.0 - off, 26.0 - off, 2.0);
                b.push_closed_poly(&poly, z, 0.45, lh, RoadKind::Model, layer, fid, spd);
            }
            add_gyroid_infill(
                &mut b,
                -40.3,
                9.7,
                -14.7,
                24.3,
                z,
                5.4,
                1.5,
                0.28,
                phase,
                5,
                &[],
                layer,
                F_INFILL,
            );

            // Right spine pillar: X in [+13, +28], Y in [+8, +26]
            for wall in 0..3u32 {
                let off = wall as f32 * 0.46;
                let fid = if wall == 0 { F_OUTER } else { F_INNER };
                let spd = if wall == 0 { 100.0 } else { 145.0 };
                let poly = chamfered_rect(13.0 + off, 8.0 + off, 28.0 - off, 26.0 - off, 2.0);
                b.push_closed_poly(&poly, z, 0.45, lh, RoadKind::Model, layer, fid, spd);
            }
            add_gyroid_infill(
                &mut b,
                14.7,
                9.7,
                26.3,
                24.3,
                z,
                5.4,
                1.4,
                0.30,
                phase + 1.0,
                3,
                &[],
                layer,
                F_INFILL,
            );
        }

        // 5. Cantilevered overhang sensor ear (layers 29..=42): X in [+28, +52], Y in [-14, +14]
        if (29..=42).contains(&layer) {
            let ear_hole = [(40.5f32, 0.0f32, 4.4f32)];
            for wall in 0..3u32 {
                let off = wall as f32 * 0.46;
                let fid = if wall == 0 { F_OUTER } else { F_INNER };
                let spd = if wall == 0 { 95.0 } else { 135.0 };
                let poly = chamfered_rect(28.0 + off, -14.0 + off, 52.0 - off, 14.0 - off, 3.0);
                b.push_closed_poly(&poly, z, 0.45, lh, RoadKind::Model, layer, fid, spd);
            }
            b.push_circle(40.5, 0.0, 3.4, 10, z, 0.45, lh, RoadKind::Model, layer, F_OUTER, 90.0);
            b.push_circle(40.5, 0.0, 3.88, 10, z, 0.45, lh, RoadKind::Model, layer, F_INNER, 120.0);

            if layer == 29 {
                // Underside overhang bridge spans resting over the support interface
                let mut y = -12.0f32;
                let mut k = 0usize;
                while y <= 12.01 {
                    let (ax, bx) = if k % 2 == 0 {
                        (29.6, 50.4)
                    } else {
                        (50.4, 29.6)
                    };
                    push_hole_clipped_seg(
                        &mut b,
                        ax,
                        y,
                        bx,
                        y,
                        z,
                        0.44,
                        lh,
                        RoadKind::Bridge,
                        &ear_hole,
                        layer,
                        F_BRIDGE,
                        25.0,
                    );
                    y += 1.0;
                    k += 1;
                }
            } else if layer <= 39 {
                add_gyroid_infill(
                    &mut b,
                    29.7,
                    -12.3,
                    50.3,
                    12.3,
                    z,
                    6.0,
                    1.6,
                    0.28,
                    phase,
                    5,
                    &ear_hole,
                    layer,
                    F_INFILL,
                );
            } else {
                add_diagonal_skin(
                    &mut b,
                    29.7,
                    -12.3,
                    50.3,
                    12.3,
                    z,
                    2.2,
                    layer % 2 == 0,
                    &ear_hole,
                    layer,
                    F_TOP,
                );
            }
        }

        // 6. Connector pocket bridge roof (layers 35..=36)
        if layer == 35 || layer == 36 {
            for wall in 0..3u32 {
                let off = wall as f32 * 0.46;
                let fid = if wall == 0 { F_OUTER } else { F_INNER };
                let poly = chamfered_rect(-42.0 + off, 8.0 + off, 28.0 - off, 26.0 - off, 2.5);
                b.push_closed_poly(&poly, z, 0.45, lh, RoadKind::Model, layer, fid, 100.0);
            }
            // Tight external bridge strands spanning directly across the connector pocket [-14, +14]
            let mut y = 9.5f32;
            let mut k = 0usize;
            while y <= 24.51 {
                if k % 2 == 0 {
                    b.push_seg(-14.2, y, 14.2, y, z, 0.44, lh, RoadKind::Bridge, layer, F_BRIDGE, 25.0);
                } else {
                    b.push_seg(14.2, y, -14.2, y, z, 0.44, lh, RoadKind::Bridge, layer, F_BRIDGE, 25.0);
                }
                y += 0.72;
                k += 1;
            }
            // Gyroid on the left & right flanking zones of the spine
            add_gyroid_infill(&mut b, -40.3, 9.7, -14.8, 24.3, z, 5.4, 1.5, 0.28, phase, 4, &[], layer, F_INFILL);
            add_gyroid_infill(&mut b, 14.8, 9.7, 26.3, 24.3, z, 5.4, 1.4, 0.28, phase, 3, &[], layer, F_INFILL);
        }

        // 7. Continuous upper spine above connector pocket (layers 37..=48)
        if layer >= 37 {
            for wall in 0..3u32 {
                let off = wall as f32 * 0.46;
                let fid = if wall == 0 { F_OUTER } else { F_INNER };
                let spd = if wall == 0 { 100.0 } else { 145.0 };
                let poly = chamfered_rect(-42.0 + off, 8.0 + off, 28.0 - off, 26.0 - off, 2.5);
                b.push_closed_poly(&poly, z, 0.45, lh, RoadKind::Model, layer, fid, spd);
            }
            if layer <= 44 {
                add_gyroid_infill(
                    &mut b,
                    -40.3,
                    9.7,
                    26.3,
                    24.3,
                    z,
                    5.2,
                    1.6,
                    0.26,
                    phase,
                    10,
                    &[],
                    layer,
                    F_INFILL,
                );
            } else {
                add_diagonal_skin(
                    &mut b,
                    -40.3,
                    9.7,
                    26.3,
                    24.3,
                    z,
                    2.2,
                    layer % 2 == 0,
                    &[],
                    layer,
                    F_TOP,
                );
            }
        }
    }

    let (track, sample_interval) =
        synthesize_track(&b.roads, &b.feature_ids, &b.speeds, total_seconds, 2_400);
    let (bounds_min, bounds_max) = compute_bounds(&b.roads, &track);

    PrintPlayback {
        id: BRACKET_PLATE_ID.to_string(),
        title: "Mounting Bracket · PET-GF15".to_string(),
        source_name: "bvm-0005-mounting-bracket.gcode.3mf".to_string(),
        gcode_sha256: synthetic_sha256("bomcad:sample:bvm-bracket-plate:v1"),
        bed_width: 256.0,
        bed_depth: 256.0,
        origin: [128.0, 128.0, 0.0],
        default_speed: 30.0,
        total_seconds,
        sample_interval,
        first_layer: 1,
        last_layer: total_layers,
        features,
        roads: b.roads,
        track,
        bounds_min,
        bounds_max,
        filament_grams: Some(46.2),
        process: bracket_process(),
        resolved_project_path: None,
        resolved_slice_path: None,
        resolved_stl_paths: Vec::new(),
        archive_download_url: None,
    }
}

/// Plate 2: `bvm-gasket-plate` (`BVM-0009` — Base Vibration Gasket · TPU 90A)
fn build_gasket_playback() -> PrintPlayback {
    let features = vec![
        "Travel".to_string(),
        "Outer wall".to_string(),
        "Inner wall".to_string(),
        "Concentric fill".to_string(),
    ];
    const F_OUTER: u32 = 1;
    const F_INNER: u32 = 2;
    const F_FILL: u32 = 3;

    let lh = 0.20f32;
    let total_layers = 16u32;
    let total_seconds = 2_040.0f32; // 34m
    let mut b = RoadBuilder::with_capacity(1_600);

    // Four bolt-hole sealing bosses concentric with the 10 mm rounded corners
    let bolt_holes = [
        (-34.0f32, -20.0f32),
        (34.0f32, -20.0f32),
        (34.0f32, 20.0f32),
        (-34.0f32, 20.0f32),
    ];

    for layer in 1..=total_layers {
        let z = layer as f32 * lh;

        // Concentric outer perimeter rings (outer + inner wall + mid-wall flexible seal loop)
        let outer_loops: [(f32, u32, f32); 2] = [(0.0, F_OUTER, 32.0), (0.48, F_INNER, 40.0)];
        for (off, fid, spd) in outer_loops {
            let poly = rounded_rect(0.0, 0.0, 44.0 - off, 30.0 - off, 10.0 - off, 3);
            b.push_closed_poly(&poly, z, 0.45, lh, RoadKind::Model, layer, fid, spd);
        }

        // Mid-frame flexible concentric seal loop
        let mid_poly = rounded_rect(0.0, 0.0, 39.2, 25.2, 7.6, 2);
        b.push_closed_poly(&mid_poly, z, 0.45, lh, RoadKind::Model, layer, F_FILL, 44.0);

        // Inner hollow cutout perimeter
        let inner_poly = rounded_rect(0.0, 0.0, 27.0, 13.0, 4.5, 3);
        b.push_closed_poly(&inner_poly, z, 0.45, lh, RoadKind::Model, layer, F_OUTER, 32.0);

        // Four bolt-hole concentric sealing bosses (inner bore + outer seal lip)
        for &(hx, hy) in &bolt_holes {
            b.push_circle(hx, hy, 2.8, 8, z, 0.44, lh, RoadKind::Model, layer, F_OUTER, 30.0);
            b.push_circle(hx, hy, 3.35, 8, z, 0.44, lh, RoadKind::Model, layer, F_INNER, 36.0);
        }
    }

    let (track, sample_interval) =
        synthesize_track(&b.roads, &b.feature_ids, &b.speeds, total_seconds, 800);
    let (bounds_min, bounds_max) = compute_bounds(&b.roads, &track);

    PrintPlayback {
        id: GASKET_PLATE_ID.to_string(),
        title: "Base Vibration Gasket · TPU 90A".to_string(),
        source_name: "bvm-0009-base-vibration-gasket.gcode.3mf".to_string(),
        gcode_sha256: synthetic_sha256("bomcad:sample:bvm-gasket-plate:v1"),
        bed_width: 256.0,
        bed_depth: 256.0,
        origin: [128.0, 128.0, 0.0],
        default_speed: 30.0,
        total_seconds,
        sample_interval,
        first_layer: 1,
        last_layer: total_layers,
        features,
        roads: b.roads,
        track,
        bounds_min,
        bounds_max,
        filament_grams: Some(11.8),
        process: gasket_process(),
        resolved_project_path: None,
        resolved_slice_path: None,
        resolved_stl_paths: Vec::new(),
        archive_download_url: None,
    }
}

fn synthesize_track(
    roads: &[PrintRoad],
    feature_ids: &[u32],
    speeds: &[f32],
    total_seconds: f32,
    sample_count: usize,
) -> (Vec<TrackSample>, f32) {
    if roads.is_empty() {
        return (Vec::new(), 0.0);
    }

    // Build timeline entries: travel hops + extrusion segments.
    struct Step {
        a: [f32; 3],
        b: [f32; 3],
        end_t: f64,
        speed: f32,
        layer: u32,
        feature_id: u32,
        deposited_after: u32,
    }

    let mut steps: Vec<Step> = Vec::with_capacity(roads.len() * 2);
    let mut prev = [roads[0].ax, roads[0].ay, roads[0].az];
    let mut acc = 0.0f64;

    for (idx, r) in roads.iter().enumerate() {
        let a = [r.ax, r.ay, r.az];
        let b_pt = [r.bx, r.by, r.bz];
        let hop = ((a[0] - prev[0]).powi(2) + (a[1] - prev[1]).powi(2) + (a[2] - prev[2]).powi(2))
            .sqrt();
        if hop > 0.05 {
            let dt = (hop as f64 / 220.0).max(0.002);
            acc += dt;
            steps.push(Step {
                a: prev,
                b: a,
                end_t: acc,
                speed: 220.0,
                layer: r.layer,
                feature_id: 0,
                deposited_after: idx as u32,
            });
        }

        let len = ((b_pt[0] - a[0]).powi(2) + (b_pt[1] - a[1]).powi(2) + (b_pt[2] - a[2]).powi(2))
            .sqrt();
        let spd = speeds.get(idx).copied().unwrap_or(100.0).max(5.0);
        let dt = (len as f64 / spd as f64).max(0.002);
        acc += dt;
        steps.push(Step {
            a,
            b: b_pt,
            end_t: acc,
            speed: spd,
            layer: r.layer,
            feature_id: feature_ids.get(idx).copied().unwrap_or(1),
            deposited_after: (idx + 1) as u32,
        });
        prev = b_pt;
    }

    let intervals = sample_count.max(2) - 1;
    let interval = total_seconds / intervals as f32;
    let mut track = Vec::with_capacity(intervals + 1);
    let mut s_idx = 0usize;

    for k in 0..=intervals {
        let target_raw = if k == intervals {
            acc
        } else {
            acc * (k as f64 / intervals as f64)
        };
        while s_idx + 1 < steps.len() && steps[s_idx].end_t < target_raw {
            s_idx += 1;
        }
        let st = &steps[s_idx];
        let prev_t = if s_idx == 0 { 0.0 } else { steps[s_idx - 1].end_t };
        let dt = (st.end_t - prev_t).max(1e-9);
        let frac = ((target_raw - prev_t) / dt).clamp(0.0, 1.0) as f32;

        let deposited = if k == intervals {
            roads.len() as u32
        } else if frac >= 1.0 {
            st.deposited_after
        } else if s_idx == 0 {
            0
        } else {
            steps[s_idx - 1].deposited_after
        };

        track.push(TrackSample {
            x: st.a[0] + (st.b[0] - st.a[0]) * frac,
            y: st.a[1] + (st.b[1] - st.a[1]) * frac,
            z: st.a[2] + (st.b[2] - st.a[2]) * frac,
            speed: st.speed,
            layer: st.layer,
            feature_id: st.feature_id,
            deposited,
        });
    }

    (track, interval)
}

fn synthetic_sha256(tag: &str) -> String {
    let digest = Sha256::digest(tag.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &b in digest.as_slice() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_plates_and_playbacks_match_specs() {
        let plates = sample_plates();
        assert_eq!(plates.len(), 2);
        assert_eq!(plates[0].id, BRACKET_PLATE_ID);
        assert_eq!(plates[0].material, BRACKET_MATERIAL_ID);
        assert_eq!(plates[0].layers, 48);
        assert_eq!(plates[0].filament_grams, Some(46.2));
        assert!((plates[0].estimated_seconds - 8_280.0).abs() < 1e-2);

        assert_eq!(plates[1].id, GASKET_PLATE_ID);
        assert_eq!(plates[1].material, GASKET_MATERIAL_ID);
        assert_eq!(plates[1].layers, 16);
        assert_eq!(plates[1].filament_grams, Some(11.8));
        assert!((plates[1].estimated_seconds - 2_040.0).abs() < 1e-2);

        let bracket = sample_playback(BRACKET_PLATE_ID).unwrap();
        assert!(sample_playback(BRACKET_MATERIAL_ID).is_some());
        assert_eq!(bracket.first_layer, 1);
        assert_eq!(bracket.last_layer, 48);
        assert_eq!(bracket.bed_width, 256.0);
        assert_eq!(bracket.bed_depth, 256.0);
        assert!(
            (3_000..=6_500).contains(&bracket.roads.len()),
            "unexpected bracket road count: {}",
            bracket.roads.len()
        );
        // Must contain all 4 semantic road kinds!
        assert!(bracket.roads.iter().any(|r| r.kind == RoadKind::Model));
        assert!(bracket.roads.iter().any(|r| r.kind == RoadKind::Support));
        assert!(
            bracket
                .roads
                .iter()
                .any(|r| r.kind == RoadKind::SupportInterface)
        );
        assert!(bracket.roads.iter().any(|r| r.kind == RoadKind::Bridge));
        assert_eq!(
            bracket.track.last().unwrap().deposited as usize,
            bracket.roads.len()
        );
        // Verify track deposited count is monotonically non-decreasing
        for pair in bracket.track.windows(2) {
            assert!(pair[1].deposited >= pair[0].deposited);
        }

        let gasket = sample_playback(GASKET_PLATE_ID).unwrap();
        assert!(sample_playback(GASKET_MATERIAL_ID).is_some());
        assert_eq!(gasket.first_layer, 1);
        assert_eq!(gasket.last_layer, 16);
        assert!(
            (1_000..=2_200).contains(&gasket.roads.len()),
            "unexpected gasket road count: {}",
            gasket.roads.len()
        );
        assert_eq!(
            gasket.track.last().unwrap().deposited as usize,
            gasket.roads.len()
        );
        assert!(gasket.bounds_min[0] < -40.0 && gasket.bounds_max[0] > 40.0);
        assert!(sample_playback("unknown-plate").is_none());
    }
}
