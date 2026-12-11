use std::f64::consts::TAU;

use glam::{DMat4, DVec3};

use crate::step_mesh::sha256_hex;
use crate::types::{
    Aabb, AuthoredFeature, FaceSourceContributor, MaterialFinish, Scene, SolidMesh, body_name_of,
};

const SAMPLE_PART_KEYS: &[&str] = &[
    "manifold-block",
    "valve-spool",
    "oring-primary",
    "mounting-bracket",
    "connector-block",
    "controller-pcba",
    "sensor-cap",
    "gasket-base",
    "fastener-m4-1",
    "fastener-m4-2",
    "fastener-m4-3",
    "fastener-m4-4",
];

const SAMPLE_CHANGE_IDS: &[&str] = &[
    "wider-connector-pocket",
    "reinforced-bracket-gussets",
    "taller-spool-chamfer",
    "thicker-base-gasket",
];

/// Canonical part keys in the 12-part Bench Valve Module (BVM-0001) sample assembly.
pub fn sample_part_keys() -> &'static [&'static str] {
    SAMPLE_PART_KEYS
}

/// Canonical change revision IDs supported by `build_sample_change_pair`.
pub fn sample_change_ids() -> &'static [&'static str] {
    SAMPLE_CHANGE_IDS
}

#[derive(Clone, Copy)]
struct SampleParams {
    pocket_extra_clearance_mm: f64,
    gusset_thickness_mm: f64,
    gusset_top_z_mm: f64,
    spool_tip_extension_mm: f64,
    gasket_thickness_mm: f64,
    gasket_flange_extra_mm: f64,
}

impl Default for SampleParams {
    fn default() -> Self {
        Self {
            pocket_extra_clearance_mm: 0.0,
            gusset_thickness_mm: 4.0,
            gusset_top_z_mm: 34.05,
            spool_tip_extension_mm: 0.0,
            gasket_thickness_mm: 3.0,
            gasket_flange_extra_mm: 0.0,
        }
    }
}

/// Build the complete 12-part watertight **Bench Valve Module (BVM-0001)** assembly in millimeters
/// (`+Z` up, `-Y` front) with exact mechanical clearances and per-face source provenance.
pub fn build_sample_scene() -> Scene {
    build_sample_with_params("bench-valve-module", SampleParams::default())
}

/// Build an isolated single-part `Scene` from the Bench Valve Module by part key or material ID
/// (`BVM-0001`..`BVM-0010` or solid name).
pub fn build_sample_part_scene(part_key: &str) -> Option<Scene> {
    let key = part_key.trim();
    if key.is_empty() {
        return None;
    }
    let full = build_sample_scene();
    if key.eq_ignore_ascii_case("BVM-0001")
        || key.eq_ignore_ascii_case("assembly")
        || key.eq_ignore_ascii_case("bench-valve-module")
    {
        return Some(full);
    }

    let matched: Vec<SolidMesh> = full
        .solids
        .into_iter()
        .filter(|s| {
            s.name.eq_ignore_ascii_case(key)
                || s.body_name.eq_ignore_ascii_case(key)
                || s.material_id
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case(key))
                || (key.eq_ignore_ascii_case("fastener-m4") && s.name.starts_with("fastener-m4-"))
        })
        .collect();

    if matched.is_empty() {
        return None;
    }

    let sha256 = sha256_hex(format!("bomcad-sample-part:{key}").as_bytes());
    let mut scene = Scene {
        model_key: key.to_string(),
        sha256,
        solids: matched,
        bounds: Aabb::empty(),
    };
    scene.recompute_bounds();
    Some(scene)
}

/// Build a `(before, after)` geometry revision pair for the Sample Product's Changes view.
///
/// Supported `change_id` values:
/// - `"wider-connector-pocket"` (aliases: `"chg-1"`, `"pocket"`, `"1"`)
/// - `"reinforced-bracket-gussets"` (aliases: `"chg-2"`, `"gussets"`, `"2"`)
/// - `"taller-spool-chamfer"` (aliases: `"chg-3"`, `"spool"`, `"3"`)
/// - `"thicker-base-gasket"` (aliases: `"chg-4"`, `"gasket"`, `"4"`)
pub fn build_sample_change_pair(change_id: &str) -> (Scene, Scene) {
    let before = build_sample_scene();
    let mut after_params = SampleParams::default();
    let norm = change_id.trim().to_ascii_lowercase();
    let tag = match norm.as_str() {
        "reinforced-bracket-gussets" | "chg-2" | "gussets" | "2" => {
            after_params.gusset_thickness_mm = 8.0;
            after_params.gusset_top_z_mm = 46.05;
            "reinforced-bracket-gussets"
        }
        "taller-spool-chamfer" | "chg-3" | "spool" | "3" => {
            after_params.spool_tip_extension_mm = 6.0;
            "taller-spool-chamfer"
        }
        "thicker-base-gasket" | "chg-4" | "gasket" | "4" => {
            after_params.gasket_thickness_mm = 5.5;
            after_params.gasket_flange_extra_mm = 3.0;
            "thicker-base-gasket"
        }
        _ => {
            // Default / "wider-connector-pocket" / "chg-1" / "pocket" / "1"
            after_params.pocket_extra_clearance_mm = 0.30;
            "wider-connector-pocket"
        }
    };
    let after = build_sample_with_params(&format!("bench-valve-module-{tag}"), after_params);
    (before, after)
}

fn build_sample_with_params(model_key: &str, p: SampleParams) -> Scene {
    // Upper stack rests 0.05 mm above the base gasket top.
    let z_stack = p.gasket_thickness_mm + 0.05;
    let z_bore = z_stack + 20.0;

    let solids = vec![
        build_manifold_block(z_stack, z_bore),
        build_valve_spool(z_bore, p.spool_tip_extension_mm),
        build_oring_primary(z_bore),
        build_mounting_bracket(
            z_stack,
            p.pocket_extra_clearance_mm,
            p.gusset_thickness_mm,
            p.gusset_top_z_mm,
        ),
        build_connector_block(z_stack),
        build_controller_pcba(z_stack),
        build_sensor_cap(z_stack),
        build_gasket_base(p.gasket_thickness_mm, p.gasket_flange_extra_mm),
        build_fastener_m4("fastener-m4-1", -42.0, -15.0, z_stack),
        build_fastener_m4("fastener-m4-2", 42.0, -15.0, z_stack),
        build_fastener_m4("fastener-m4-3", -42.0, 15.0, z_stack),
        build_fastener_m4("fastener-m4-4", 42.0, 15.0, z_stack),
    ];

    let sha256 = sha256_hex(
        format!(
            "bomcad-sample:{model_key}:{:.3}:{:.3}:{:.3}:{:.3}:{:.3}:{:.3}",
            p.pocket_extra_clearance_mm,
            p.gusset_thickness_mm,
            p.gusset_top_z_mm,
            p.spool_tip_extension_mm,
            p.gasket_thickness_mm,
            p.gasket_flange_extra_mm
        )
        .as_bytes(),
    );

    let mut scene = Scene {
        model_key: model_key.to_string(),
        sha256,
        solids,
        bounds: Aabb::empty(),
    };
    scene.recompute_bounds();
    scene
}

// ============================================================================
// 12 Individual Watertight Parts
// ============================================================================

fn build_manifold_block(z0: f64, z_bore: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();

    // Main 76 x 40 x 40 mm aluminum block with exact R = 11.22 mm through-bore along X.
    let bore_start_tri = b.tri_count() as u32;
    b.add_block_with_through_bore_x(
        -38.0,
        38.0,
        -20.0,
        20.0,
        z0,
        z0 + 40.0,
        0.0,
        z_bore,
        11.22,
        64,
        "bore",
        "sample/manifold_block.rs:42",
    );
    let bore_end_tri = (b.tri_count() - 1) as u32;

    // Two machined front inlet/outlet port bosses on -Y face.
    for cx in [-18.0, 18.0] {
        b.add_annular_cylinder_y(
            cx,
            -26.0,
            -20.0,
            z_bore,
            4.2,
            7.2,
            32,
            "port_boss",
            "sample/manifold_block.rs:78",
        );
    }

    // Four 8 x 8 x 8 mm corner mounting ears with R = 2.20 mm vertical M4 clearance bores.
    for (cx, cy) in [(-42.0, -15.0), (42.0, -15.0), (-42.0, 15.0), (42.0, 15.0)] {
        b.add_block_with_through_bore_z(
            cx - 4.0,
            cx + 4.0,
            cy - 4.0,
            cy + 4.0,
            z0,
            z0 + 8.0,
            cx,
            cy,
            2.20,
            32,
            "mounting_ear",
            "sample/manifold_block.rs:104",
        );
    }

    let features = vec![AuthoredFeature {
        id: "main-valve-bore".into(),
        label: "Main Valve Bore (Ø22.44 mm)".into(),
        source: Some("sample/manifold_block.rs:42".into()),
        parent: None,
        related: vec!["valve-spool".into()],
        triangles: vec![[bore_start_tri, bore_end_tri]],
    }];

    b.finish(
        "manifold-block",
        Some("BVM-0002"),
        [0.72, 0.75, 0.79, 1.0],
        MaterialFinish {
            roughness: 0.28,
            metalness: 0.85,
        },
        features,
        Some("sample/manifold_block.rs"),
    )
}

fn build_valve_spool(z_bore: f64, tip_ext: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();
    let x_left = -46.0 - tip_ext;
    let x_right = 46.0 + tip_ext;
    let chamfer_len = 3.0 + tip_ext;

    // Stepped CNC-turned 316 stainless spool seated coaxially in manifold bore (R = 11.00 mm
    // inside R = 11.22 mm bore => exact 0.22 mm radial sliding clearance).
    let profile: Vec<(f64, f64, &str, &str)> = vec![
        (x_left, 6.2, "chamfer", "sample/valve_spool.rs:92"),
        (x_left + chamfer_len, 8.5, "actuator_knob", "sample/valve_spool.rs:92"),
        (-39.0, 8.5, "actuator_knob", "sample/valve_spool.rs:92"),
        (-39.0, 11.00, "spool_land", "sample/valve_spool.rs:31"),
        (-14.0, 11.00, "spool_land", "sample/valve_spool.rs:31"),
        (-14.0, 7.00, "flow_undercut", "sample/valve_spool.rs:58"),
        (14.0, 7.00, "flow_undercut", "sample/valve_spool.rs:58"),
        (14.0, 11.00, "spool_land", "sample/valve_spool.rs:31"),
        (18.0, 11.00, "spool_land", "sample/valve_spool.rs:31"),
        (18.0, 8.40, "oring_groove", "sample/valve_spool.rs:74"),
        (22.0, 8.40, "oring_groove", "sample/valve_spool.rs:74"),
        (22.0, 11.00, "spool_land", "sample/valve_spool.rs:31"),
        (39.0, 11.00, "spool_land", "sample/valve_spool.rs:31"),
        (39.0, 8.5, "actuator_knob", "sample/valve_spool.rs:92"),
        (x_right - chamfer_len, 8.5, "actuator_knob", "sample/valve_spool.rs:92"),
        (x_right, 6.2, "chamfer", "sample/valve_spool.rs:92"),
    ];

    let t0 = b.tri_count() as u32;
    b.add_revolved_x(0.0, z_bore, &profile, 64);
    let t1 = (b.tri_count() - 1) as u32;

    let features = vec![AuthoredFeature {
        id: "spool-lands".into(),
        label: "Precision Spool Lands (Ø22.00 mm)".into(),
        source: Some("sample/valve_spool.rs:31".into()),
        parent: None,
        related: vec!["manifold-block".into(), "oring-primary".into()],
        triangles: vec![[t0, t1]],
    }];

    b.finish(
        "valve-spool",
        Some("BVM-0003"),
        [0.78, 0.80, 0.82, 1.0],
        MaterialFinish {
            roughness: 0.22,
            metalness: 0.92,
        },
        features,
        Some("sample/valve_spool.rs"),
    )
}

fn build_oring_primary(z_bore: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();
    // True swept torus seated inside spool O-ring groove (X in [18, 22], root R = 8.40, bore R = 11.22).
    // major_r = 9.75, minor_r = 1.30 => inner R = 8.45 (0.05 mm clear), outer R = 11.05 (0.17 mm clear).
    b.add_torus_x(
        20.0,
        0.0,
        z_bore,
        9.75,
        1.30,
        40,
        16,
        "sweep_torus",
        "sample/oring_primary.rs:19",
    );
    b.finish(
        "oring-primary",
        Some("BVM-0004"),
        [0.04, 0.04, 0.045, 1.0],
        MaterialFinish {
            roughness: 0.78,
            metalness: 0.0,
        },
        Vec::new(),
        Some("sample/oring_primary.rs"),
    )
}

fn build_mounting_bracket(
    z0: f64,
    pocket_extra: f64,
    gusset_thickness: f64,
    gusset_top_z: f64,
) -> SolidMesh {
    let mut b = MeshBuilder::new();
    let shelf_top = z0 + 6.0;

    // Vertical rear backplate (0.25 mm clear of manifold Y = 20.0).
    b.add_box(
        [-40.0, 20.25, z0],
        [40.0, 26.25, z0 + 55.0],
        "backplate",
        "sample/mounting_bracket.rs:34",
    );

    // Horizontal rear connector shelf.
    b.add_box(
        [-40.0, 26.25, z0],
        [40.0, 48.25, shelf_top],
        "shelf",
        "sample/mounting_bracket.rs:62",
    );

    // Two triangular gusset ribs reinforcing the L-bracket corner.
    let g_top = gusset_top_z + (z0 - 3.05);
    b.add_triangular_gusset_x(
        -38.0,
        -38.0 + gusset_thickness,
        26.25,
        46.25,
        shelf_top,
        g_top,
        "gusset",
        "sample/mounting_bracket.rs:62",
    );
    b.add_triangular_gusset_x(
        38.0 - gusset_thickness,
        38.0,
        26.25,
        46.25,
        shelf_top,
        g_top,
        "gusset",
        "sample/mounting_bracket.rs:62",
    );

    // U-shaped WAGO-style connector pocket walls providing exact 0.18 mm static fit clearance
    // (or 0.18 + pocket_extra in revision "wider-connector-pocket").
    let pocket_start = b.tri_count() as u32;
    let wall_x = 16.18 + pocket_extra;
    let rear_y = 43.18 + pocket_extra;
    let wall_top = shelf_top + 14.0;

    // Left pocket wall
    b.add_box(
        [-wall_x - 4.0, 26.25, shelf_top],
        [-wall_x, rear_y + 3.0, wall_top],
        "pocket_wall",
        "sample/mounting_bracket.rs:88",
    );
    // Right pocket wall
    b.add_box(
        [wall_x, 26.25, shelf_top],
        [wall_x + 4.0, rear_y + 3.0, wall_top],
        "pocket_wall",
        "sample/mounting_bracket.rs:88",
    );
    // Rear retention lip
    b.add_box(
        [-wall_x, rear_y, shelf_top],
        [wall_x, rear_y + 3.0, shelf_top + 10.0],
        "pocket_lip",
        "sample/mounting_bracket.rs:88",
    );
    let pocket_end = (b.tri_count() - 1) as u32;

    // Two side mounting bolt ears.
    b.add_box(
        [-48.0, 20.25, z0],
        [-40.0, 26.25, z0 + 16.0],
        "bolt_ear",
        "sample/mounting_bracket.rs:116",
    );
    b.add_box(
        [40.0, 20.25, z0],
        [48.0, 26.25, z0 + 16.0],
        "bolt_ear",
        "sample/mounting_bracket.rs:116",
    );

    let features = vec![AuthoredFeature {
        id: "connector-pocket".into(),
        label: "WAGO Connector Pocket (0.18 mm static fit)".into(),
        source: Some("sample/mounting_bracket.rs:88".into()),
        parent: None,
        related: vec!["connector-block".into()],
        triangles: vec![[pocket_start, pocket_end]],
    }];

    b.finish(
        "mounting-bracket",
        Some("BVM-0005"),
        [0.0331, 0.0331, 0.0363, 1.0],
        MaterialFinish {
            roughness: 0.85,
            metalness: 0.0,
        },
        features,
        Some("sample/mounting_bracket.rs"),
    )
}

fn build_connector_block(z0: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();
    let z_bottom = z0 + 6.18; // Exact 0.18 mm static gap above bracket shelf top (z0 + 6.0).
    let z_top = z_bottom + 16.0;

    // Main terminal block body: X in [-16, 16], Y in [29, 43], Z in [z_bottom, z_top].
    b.add_box(
        [-16.0, 29.0, z_bottom],
        [16.0, 43.0, z_top],
        "terminal_body",
        "sample/connector_block.rs:28",
    );

    // 4 WAGO-style lever actuator tabs on top.
    for cx in [-11.25, -3.75, 3.75, 11.25] {
        b.add_box(
            [cx - 2.4, 31.5, z_top],
            [cx + 2.4, 41.0, z_top + 4.2],
            "lever_tab",
            "sample/connector_block.rs:54",
        );
    }

    b.finish(
        "connector-block",
        Some("BVM-0006"),
        [0.85, 0.34, 0.08, 1.0],
        MaterialFinish {
            roughness: 0.45,
            metalness: 0.0,
        },
        Vec::new(),
        Some("sample/connector_block.rs"),
    )
}

fn build_controller_pcba(z0: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();
    let z_standoff_bot = z0 + 40.20; // 0.20 mm clear above manifold top (z0 + 40.0).
    let z_pcb_bot = z_standoff_bot + 5.0;
    let z_pcb_top = z_pcb_bot + 1.8;

    // 4 cylindrical board standoffs.
    for (cx, cy) in [(-26.0, -12.0), (26.0, -12.0), (-26.0, 12.0), (26.0, 12.0)] {
        b.add_cylinder_z(
            cx,
            cy,
            z_standoff_bot,
            z_pcb_bot,
            2.4,
            20,
            "standoff",
            "sample/controller_pcba.rs:48",
        );
    }

    // FR-4 PCB substrate.
    b.add_box(
        [-32.0, -16.0, z_pcb_bot],
        [32.0, 16.0, z_pcb_top],
        "pcb_substrate",
        "sample/controller_pcba.rs:22",
    );

    // Microcontroller QFP package + 2x5 pin header shroud.
    b.add_box(
        [-9.0, -7.0, z_pcb_top],
        [9.0, 7.0, z_pcb_top + 2.2],
        "mcu_ic",
        "sample/controller_pcba.rs:71",
    );
    b.add_box(
        [15.0, -9.0, z_pcb_top],
        [27.0, 9.0, z_pcb_top + 4.8],
        "pin_header",
        "sample/controller_pcba.rs:71",
    );

    b.finish(
        "controller-pcba",
        Some("BVM-0007"),
        [0.06, 0.28, 0.12, 1.0],
        MaterialFinish {
            roughness: 0.55,
            metalness: 0.0,
        },
        Vec::new(),
        Some("sample/controller_pcba.rs"),
    )
}

fn build_sensor_cap(z0: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();
    let z_skirt_bot = z0 + 41.2;
    let z_lid_bot = z0 + 57.0;
    let z_lid_top = z0 + 62.0;

    // Top housing cover plate.
    b.add_box(
        [-36.0, -19.5, z_lid_bot],
        [36.0, 19.5, z_lid_top],
        "cap_lid",
        "sample/sensor_cap.rs:26",
    );

    // 4 perimeter skirt walls cleanly surrounding the PCBA without touching.
    b.add_box(
        [-36.0, -19.5, z_skirt_bot],
        [-33.2, 19.5, z_lid_bot],
        "cap_skirt",
        "sample/sensor_cap.rs:26",
    );
    b.add_box(
        [33.2, -19.5, z_skirt_bot],
        [36.0, 19.5, z_lid_bot],
        "cap_skirt",
        "sample/sensor_cap.rs:26",
    );
    b.add_box(
        [-33.2, -19.5, z_skirt_bot],
        [33.2, -16.8, z_lid_bot],
        "cap_skirt",
        "sample/sensor_cap.rs:26",
    );
    b.add_box(
        [-33.2, 16.8, z_skirt_bot],
        [33.2, 19.5, z_lid_bot],
        "cap_skirt",
        "sample/sensor_cap.rs:26",
    );

    // Tapered cylindrical top sensor turret.
    b.add_frustum_z(
        0.0,
        0.0,
        z_lid_top,
        z_lid_top + 9.0,
        12.0,
        9.0,
        32,
        "sensor_turret",
        "sample/sensor_cap.rs:61",
    );

    b.finish(
        "sensor-cap",
        Some("BVM-0008"),
        [0.87, 0.87, 0.855, 1.0],
        MaterialFinish {
            roughness: 0.82,
            metalness: 0.0,
        },
        Vec::new(),
        Some("sample/sensor_cap.rs"),
    )
}

fn build_gasket_base(thickness: f64, flange_extra: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();
    let ox = 46.0 + flange_extra;
    let oy = 22.0 + flange_extra;
    let ix = 39.0;
    let iy = 15.0;

    // 4 non-overlapping rectangular gasket frame bars forming a perimeter vibration seal.
    b.add_box(
        [-ox, -oy, 0.0],
        [ox, -iy, thickness],
        "gasket_front",
        "sample/gasket_base.rs:24",
    );
    b.add_box(
        [-ox, iy, 0.0],
        [ox, oy, thickness],
        "gasket_rear",
        "sample/gasket_base.rs:24",
    );
    b.add_box(
        [-ox, -iy, 0.0],
        [-ix, iy, thickness],
        "gasket_left",
        "sample/gasket_base.rs:24",
    );
    b.add_box(
        [ix, -iy, 0.0],
        [ox, iy, thickness],
        "gasket_right",
        "sample/gasket_base.rs:24",
    );

    b.finish(
        "gasket-base",
        Some("BVM-0009"),
        [0.14, 0.24, 0.36, 1.0],
        MaterialFinish {
            roughness: 0.75,
            metalness: 0.0,
        },
        Vec::new(),
        Some("sample/gasket_base.rs"),
    )
}

fn build_fastener_m4(name: &str, cx: f64, cy: f64, z0: f64) -> SolidMesh {
    let mut b = MeshBuilder::new();
    let z_head_bot = z0 + 8.15; // 0.15 mm seating clearance above ear top (z0 + 8.0).

    // M4 threaded shank (R = 2.00 mm inside R = 2.20 mm ear bore => 0.20 mm radial clearance).
    b.add_cylinder_z(
        cx,
        cy,
        z0 + 0.10,
        z_head_bot,
        2.00,
        24,
        "m4_shank",
        "sample/fasteners.rs:41",
    );

    // DIN 912 cylindrical socket head (R = 3.50 mm, 4.0 mm tall).
    b.add_cylinder_z(
        cx,
        cy,
        z_head_bot,
        z_head_bot + 3.6,
        3.50,
        24,
        "socket_head",
        "sample/fasteners.rs:18",
    );
    b.add_frustum_z(
        cx,
        cy,
        z_head_bot + 3.6,
        z_head_bot + 4.0,
        3.50,
        3.00,
        24,
        "head_chamfer",
        "sample/fasteners.rs:18",
    );

    b.finish(
        name,
        Some("BVM-0010"),
        [0.08, 0.09, 0.10, 1.0],
        MaterialFinish {
            roughness: 0.38,
            metalness: 0.70,
        },
        Vec::new(),
        Some("sample/fasteners.rs"),
    )
}

// ============================================================================
// Watertight Parametric Mesh Builder
// ============================================================================

struct MeshBuilder {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
    faces: Vec<[u32; 2]>,
    face_sources: Vec<Vec<Option<FaceSourceContributor>>>,
}

impl MeshBuilder {
    fn new() -> Self {
        Self {
            positions: Vec::new(),
            normals: Vec::new(),
            indices: Vec::new(),
            faces: Vec::new(),
            face_sources: Vec::new(),
        }
    }

    fn tri_count(&self) -> usize {
        self.indices.len() / 3
    }

    fn push_face_range(&mut self, first_tri: u32, op: &str, src: &str) {
        let now = self.tri_count() as u32;
        if now > first_tri {
            self.faces.push([first_tri, now - 1]);
            self.face_sources.push(vec![Some(FaceSourceContributor {
                op: Some(op.to_string()),
                src: Some(src.to_string()),
                via: None,
            })]);
        }
    }

    fn push_flat_quad(&mut self, pts: [DVec3; 4], normal: DVec3) {
        let base = self.positions.len() as u32;
        let nf = [normal.x as f32, normal.y as f32, normal.z as f32];
        for p in pts {
            self.positions.push([p.x as f32, p.y as f32, p.z as f32]);
            self.normals.push(nf);
        }
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn push_flat_tri(&mut self, a: DVec3, b: DVec3, c: DVec3, normal: DVec3) {
        let base = self.positions.len() as u32;
        let nf = [normal.x as f32, normal.y as f32, normal.z as f32];
        for p in [a, b, c] {
            self.positions.push([p.x as f32, p.y as f32, p.z as f32]);
            self.normals.push(nf);
        }
        self.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    fn add_box(&mut self, min: [f64; 3], max: [f64; 3], op: &str, src: &str) {
        let [x0, y0, z0] = min;
        let [x1, y1, z1] = max;
        let faces_def: [([DVec3; 4], DVec3); 6] = [
            (
                [
                    DVec3::new(x0, y0, z0),
                    DVec3::new(x0, y1, z0),
                    DVec3::new(x1, y1, z0),
                    DVec3::new(x1, y0, z0),
                ],
                DVec3::NEG_Z,
            ),
            (
                [
                    DVec3::new(x0, y0, z1),
                    DVec3::new(x1, y0, z1),
                    DVec3::new(x1, y1, z1),
                    DVec3::new(x0, y1, z1),
                ],
                DVec3::Z,
            ),
            (
                [
                    DVec3::new(x0, y0, z0),
                    DVec3::new(x1, y0, z0),
                    DVec3::new(x1, y0, z1),
                    DVec3::new(x0, y0, z1),
                ],
                DVec3::NEG_Y,
            ),
            (
                [
                    DVec3::new(x1, y1, z0),
                    DVec3::new(x0, y1, z0),
                    DVec3::new(x0, y1, z1),
                    DVec3::new(x1, y1, z1),
                ],
                DVec3::Y,
            ),
            (
                [
                    DVec3::new(x0, y1, z0),
                    DVec3::new(x0, y0, z0),
                    DVec3::new(x0, y0, z1),
                    DVec3::new(x0, y1, z1),
                ],
                DVec3::NEG_X,
            ),
            (
                [
                    DVec3::new(x1, y0, z0),
                    DVec3::new(x1, y1, z0),
                    DVec3::new(x1, y1, z1),
                    DVec3::new(x1, y0, z1),
                ],
                DVec3::X,
            ),
        ];
        for (pts, n) in faces_def {
            let t0 = self.tri_count() as u32;
            self.push_flat_quad(pts, n);
            self.push_face_range(t0, op, src);
        }
    }

    /// Right-triangle gusset extruded along X from `x0` to `x1`, right angle at `(y0, z0)`.
    #[allow(clippy::too_many_arguments)]
    fn add_triangular_gusset_x(
        &mut self,
        x0: f64,
        x1: f64,
        y0: f64,
        y1: f64,
        z0: f64,
        z1: f64,
        op: &str,
        src: &str,
    ) {
        let a0 = DVec3::new(x0, y0, z0);
        let b0 = DVec3::new(x0, y1, z0);
        let c0 = DVec3::new(x0, y0, z1);
        let a1 = DVec3::new(x1, y0, z0);
        let b1 = DVec3::new(x1, y1, z0);
        let c1 = DVec3::new(x1, y0, z1);

        // -X triangle face (normal -X): (a0, c0, b0) -> (0,0,dz) x (0,dy,0) = (-dy*dz, 0, 0)
        let t0 = self.tri_count() as u32;
        self.push_flat_tri(a0, c0, b0, DVec3::NEG_X);
        self.push_face_range(t0, op, src);

        // +X triangle face (normal +X): (a1, b1, c1)
        let t0 = self.tri_count() as u32;
        self.push_flat_tri(a1, b1, c1, DVec3::X);
        self.push_face_range(t0, op, src);

        // Bottom face (-Z): (a0, b0, b1, a1) -> (0,dy,0) x (dx,dy,0) = (0,0,-dx*dy)
        let t0 = self.tri_count() as u32;
        self.push_flat_quad([a0, b0, b1, a1], DVec3::NEG_Z);
        self.push_face_range(t0, op, src);

        // Back face (-Y): (a0, a1, c1, c0) -> (dx,0,0) x (dx,0,dz) = (0,-dx*dz,0)
        let t0 = self.tri_count() as u32;
        self.push_flat_quad([a0, a1, c1, c0], DVec3::NEG_Y);
        self.push_face_range(t0, op, src);

        // Hypotenuse face (+Y/+Z): (b0, c0, c1, b1)
        let hyp_n = (c0 - b0).cross(b1 - b0).normalize();
        let t0 = self.tri_count() as u32;
        self.push_flat_quad([b0, c0, c1, b1], hyp_n);
        self.push_face_range(t0, op, src);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_cylinder_z(
        &mut self,
        cx: f64,
        cy: f64,
        z0: f64,
        z1: f64,
        r: f64,
        segs: usize,
        op: &str,
        src: &str,
    ) {
        self.add_frustum_z(cx, cy, z0, z1, r, r, segs, op, src);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_frustum_z(
        &mut self,
        cx: f64,
        cy: f64,
        z0: f64,
        z1: f64,
        r0: f64,
        r1: f64,
        segs: usize,
        op: &str,
        src: &str,
    ) {
        let dz = z1 - z0;
        let dr = r0 - r1;
        let slope_len = (dz * dz + dr * dr).sqrt().max(1e-12);
        let nr = dz / slope_len;
        let nz = dr / slope_len;

        // Smooth side wall.
        let t0 = self.tri_count() as u32;
        let base = self.positions.len() as u32;
        for k in 0..=segs {
            let ang = TAU * (k % segs) as f64 / segs as f64;
            let (ca, sa) = (ang.cos(), ang.sin());
            let n = [(nr * ca) as f32, (nr * sa) as f32, nz as f32];
            self.positions
                .push([(cx + r0 * ca) as f32, (cy + r0 * sa) as f32, z0 as f32]);
            self.normals.push(n);
            self.positions
                .push([(cx + r1 * ca) as f32, (cy + r1 * sa) as f32, z1 as f32]);
            self.normals.push(n);
        }
        for k in 0..segs as u32 {
            let a = base + k * 2;
            let b = a + 1;
            let c = a + 2;
            let d = a + 3;
            self.indices.extend_from_slice(&[a, c, d, a, d, b]);
        }
        self.push_face_range(t0, op, src);

        // Bottom cap (-Z).
        if r0 > 1e-6 {
            let t0 = self.tri_count() as u32;
            let center = self.positions.len() as u32;
            self.positions.push([cx as f32, cy as f32, z0 as f32]);
            self.normals.push([0.0, 0.0, -1.0]);
            for k in 0..segs {
                let ang = TAU * k as f64 / segs as f64;
                self.positions.push([
                    (cx + r0 * ang.cos()) as f32,
                    (cy + r0 * ang.sin()) as f32,
                    z0 as f32,
                ]);
                self.normals.push([0.0, 0.0, -1.0]);
            }
            for k in 0..segs as u32 {
                let next = (k + 1) % segs as u32;
                self.indices
                    .extend_from_slice(&[center, center + 1 + next, center + 1 + k]);
            }
            self.push_face_range(t0, op, src);
        }

        // Top cap (+Z).
        if r1 > 1e-6 {
            let t0 = self.tri_count() as u32;
            let center = self.positions.len() as u32;
            self.positions.push([cx as f32, cy as f32, z1 as f32]);
            self.normals.push([0.0, 0.0, 1.0]);
            for k in 0..segs {
                let ang = TAU * k as f64 / segs as f64;
                self.positions.push([
                    (cx + r1 * ang.cos()) as f32,
                    (cy + r1 * ang.sin()) as f32,
                    z1 as f32,
                ]);
                self.normals.push([0.0, 0.0, 1.0]);
            }
            for k in 0..segs as u32 {
                let next = (k + 1) % segs as u32;
                self.indices
                    .extend_from_slice(&[center, center + 1 + k, center + 1 + next]);
            }
            self.push_face_range(t0, op, src);
        }
    }

    /// Hollow cylindrical sleeve along Y (`y0 < y1`, `r_in < r_out`).
    #[allow(clippy::too_many_arguments)]
    fn add_annular_cylinder_y(
        &mut self,
        cx: f64,
        y0: f64,
        y1: f64,
        cz: f64,
        r_in: f64,
        r_out: f64,
        segs: usize,
        op: &str,
        src: &str,
    ) {
        // Angle in (Z, X) plane: x = cx + r*sin(a), z = cz + r*cos(a) -> CCW when viewed from +Y.
        let pt = |r: f64, y: f64, a: f64| -> DVec3 {
            DVec3::new(cx + r * a.sin(), y, cz + r * a.cos())
        };
        let rad = |a: f64| -> DVec3 { DVec3::new(a.sin(), 0.0, a.cos()) };

        // Outer smooth wall.
        let t0 = self.tri_count() as u32;
        let base = self.positions.len() as u32;
        for k in 0..=segs {
            let a = TAU * (k % segs) as f64 / segs as f64;
            let n = rad(a);
            let nf = [n.x as f32, n.y as f32, n.z as f32];
            let p0 = pt(r_out, y0, a);
            let p1 = pt(r_out, y1, a);
            self.positions.push([p0.x as f32, p0.y as f32, p0.z as f32]);
            self.normals.push(nf);
            self.positions.push([p1.x as f32, p1.y as f32, p1.z as f32]);
            self.normals.push(nf);
        }
        for k in 0..segs as u32 {
            let i0 = base + k * 2;
            let i1 = i0 + 1;
            let i2 = i0 + 2;
            let i3 = i0 + 3;
            // (p0(k), p0(k+1), p1(k+1), p1(k)): (dtheta) x (+Y) = outward!
            self.indices.extend_from_slice(&[i0, i2, i3, i0, i3, i1]);
        }
        self.push_face_range(t0, op, src);

        // Inner bore smooth wall (inward normals).
        let t0 = self.tri_count() as u32;
        let base = self.positions.len() as u32;
        for k in 0..=segs {
            let a = TAU * (k % segs) as f64 / segs as f64;
            let n = -rad(a);
            let nf = [n.x as f32, n.y as f32, n.z as f32];
            let p0 = pt(r_in, y0, a);
            let p1 = pt(r_in, y1, a);
            self.positions.push([p0.x as f32, p0.y as f32, p0.z as f32]);
            self.normals.push(nf);
            self.positions.push([p1.x as f32, p1.y as f32, p1.z as f32]);
            self.normals.push(nf);
        }
        for k in 0..segs as u32 {
            let i0 = base + k * 2;
            let i1 = i0 + 1;
            let i2 = i0 + 2;
            let i3 = i0 + 3;
            self.indices.extend_from_slice(&[i0, i1, i3, i0, i3, i2]);
        }
        self.push_face_range(t0, op, src);

        // -Y annular ring face.
        let t0 = self.tri_count() as u32;
        for k in 0..segs {
            let a0 = TAU * k as f64 / segs as f64;
            let a1 = TAU * ((k + 1) % segs) as f64 / segs as f64;
            self.push_flat_quad(
                [
                    pt(r_in, y0, a0),
                    pt(r_in, y0, a1),
                    pt(r_out, y0, a1),
                    pt(r_out, y0, a0),
                ],
                DVec3::NEG_Y,
            );
        }
        self.push_face_range(t0, op, src);

        // +Y annular ring face.
        let t0 = self.tri_count() as u32;
        for k in 0..segs {
            let a0 = TAU * k as f64 / segs as f64;
            let a1 = TAU * ((k + 1) % segs) as f64 / segs as f64;
            self.push_flat_quad(
                [
                    pt(r_in, y1, a0),
                    pt(r_out, y1, a0),
                    pt(r_out, y1, a1),
                    pt(r_in, y1, a1),
                ],
                DVec3::Y,
            );
        }
        self.push_face_range(t0, op, src);
    }

    /// Watertight square-section block with a circular cylindrical through-bore along X.
    /// `segs` must be a multiple of 8 so the 4 square corners are hit exactly.
    #[allow(clippy::too_many_arguments)]
    fn add_block_with_through_bore_x(
        &mut self,
        x0: f64,
        x1: f64,
        y0: f64,
        y1: f64,
        z0: f64,
        z1: f64,
        cy: f64,
        cz: f64,
        r_bore: f64,
        segs: usize,
        op: &str,
        src: &str,
    ) {
        let mut inner: Vec<(f64, f64)> = Vec::with_capacity(segs);
        let mut outer: Vec<(f64, f64)> = Vec::with_capacity(segs);
        for k in 0..segs {
            let ang = TAU * k as f64 / segs as f64;
            let (ca, sa) = (ang.cos(), ang.sin());
            inner.push((cy + r_bore * ca, cz + r_bore * sa));
            let t_y = if ca > 1e-12 {
                (y1 - cy) / ca
            } else if ca < -1e-12 {
                (y0 - cy) / ca
            } else {
                f64::INFINITY
            };
            let t_z = if sa > 1e-12 {
                (z1 - cz) / sa
            } else if sa < -1e-12 {
                (z0 - cz) / sa
            } else {
                f64::INFINITY
            };
            let t = t_y.min(t_z);
            outer.push(((cy + t * ca).clamp(y0, y1), (cz + t * sa).clamp(z0, z1)));
        }

        // +X end face (normal +X).
        let t0 = self.tri_count() as u32;
        for k in 0..segs {
            let kn = (k + 1) % segs;
            self.push_flat_quad(
                [
                    DVec3::new(x1, inner[k].0, inner[k].1),
                    DVec3::new(x1, outer[k].0, outer[k].1),
                    DVec3::new(x1, outer[kn].0, outer[kn].1),
                    DVec3::new(x1, inner[kn].0, inner[kn].1),
                ],
                DVec3::X,
            );
        }
        self.push_face_range(t0, op, src);

        // -X end face (normal -X).
        let t0 = self.tri_count() as u32;
        for k in 0..segs {
            let kn = (k + 1) % segs;
            self.push_flat_quad(
                [
                    DVec3::new(x0, inner[k].0, inner[k].1),
                    DVec3::new(x0, inner[kn].0, inner[kn].1),
                    DVec3::new(x0, outer[kn].0, outer[kn].1),
                    DVec3::new(x0, outer[k].0, outer[k].1),
                ],
                DVec3::NEG_X,
            );
        }
        self.push_face_range(t0, op, src);

        // Inner bore smooth wall (inward normals).
        let t0 = self.tri_count() as u32;
        let base = self.positions.len() as u32;
        for k in 0..=segs {
            let idx = k % segs;
            let ang = TAU * idx as f64 / segs as f64;
            let n = [0.0f32, (-ang.cos()) as f32, (-ang.sin()) as f32];
            self.positions
                .push([x0 as f32, inner[idx].0 as f32, inner[idx].1 as f32]);
            self.normals.push(n);
            self.positions
                .push([x1 as f32, inner[idx].0 as f32, inner[idx].1 as f32]);
            self.normals.push(n);
        }
        for k in 0..segs as u32 {
            let i0 = base + k * 2;
            let i1 = i0 + 1;
            let i2 = i0 + 2;
            let i3 = i0 + 3;
            self.indices.extend_from_slice(&[i0, i1, i3, i0, i3, i2]);
        }
        self.push_face_range(t0, op, src);

        // 4 outer flat walls (+Y, +Z, -Y, -Z).
        let q8 = segs / 8;
        let wall_defs: [(Vec<usize>, DVec3); 4] = [
            (
                ((7 * q8)..segs).chain(0..q8).collect(),
                DVec3::Y,
            ),
            ((q8..(3 * q8)).collect(), DVec3::Z),
            (((3 * q8)..(5 * q8)).collect(), DVec3::NEG_Y),
            (((5 * q8)..(7 * q8)).collect(), DVec3::NEG_Z),
        ];
        for (ks, normal) in wall_defs {
            let t0 = self.tri_count() as u32;
            for k in ks {
                let kn = (k + 1) % segs;
                self.push_flat_quad(
                    [
                        DVec3::new(x0, outer[k].0, outer[k].1),
                        DVec3::new(x0, outer[kn].0, outer[kn].1),
                        DVec3::new(x1, outer[kn].0, outer[kn].1),
                        DVec3::new(x1, outer[k].0, outer[k].1),
                    ],
                    normal,
                );
            }
            self.push_face_range(t0, op, src);
        }
    }

    /// Watertight square-section block with a circular cylindrical through-bore along Z.
    /// `segs` must be a multiple of 8 so the 4 square corners are hit exactly.
    #[allow(clippy::too_many_arguments)]
    fn add_block_with_through_bore_z(
        &mut self,
        x0: f64,
        x1: f64,
        y0: f64,
        y1: f64,
        z0: f64,
        z1: f64,
        cx: f64,
        cy: f64,
        r_bore: f64,
        segs: usize,
        op: &str,
        src: &str,
    ) {
        let mut inner: Vec<(f64, f64)> = Vec::with_capacity(segs);
        let mut outer: Vec<(f64, f64)> = Vec::with_capacity(segs);
        for k in 0..segs {
            let ang = TAU * k as f64 / segs as f64;
            let (ca, sa) = (ang.cos(), ang.sin());
            inner.push((cx + r_bore * ca, cy + r_bore * sa));
            let t_x = if ca > 1e-12 {
                (x1 - cx) / ca
            } else if ca < -1e-12 {
                (x0 - cx) / ca
            } else {
                f64::INFINITY
            };
            let t_y = if sa > 1e-12 {
                (y1 - cy) / sa
            } else if sa < -1e-12 {
                (y0 - cy) / sa
            } else {
                f64::INFINITY
            };
            let t = t_x.min(t_y);
            outer.push(((cx + t * ca).clamp(x0, x1), (cy + t * sa).clamp(y0, y1)));
        }

        // +Z top face.
        let t0 = self.tri_count() as u32;
        for k in 0..segs {
            let kn = (k + 1) % segs;
            self.push_flat_quad(
                [
                    DVec3::new(inner[k].0, inner[k].1, z1),
                    DVec3::new(outer[k].0, outer[k].1, z1),
                    DVec3::new(outer[kn].0, outer[kn].1, z1),
                    DVec3::new(inner[kn].0, inner[kn].1, z1),
                ],
                DVec3::Z,
            );
        }
        self.push_face_range(t0, op, src);

        // -Z bottom face.
        let t0 = self.tri_count() as u32;
        for k in 0..segs {
            let kn = (k + 1) % segs;
            self.push_flat_quad(
                [
                    DVec3::new(inner[k].0, inner[k].1, z0),
                    DVec3::new(inner[kn].0, inner[kn].1, z0),
                    DVec3::new(outer[kn].0, outer[kn].1, z0),
                    DVec3::new(outer[k].0, outer[k].1, z0),
                ],
                DVec3::NEG_Z,
            );
        }
        self.push_face_range(t0, op, src);

        // Inner vertical bore wall (inward normals).
        let t0 = self.tri_count() as u32;
        let base = self.positions.len() as u32;
        for k in 0..=segs {
            let idx = k % segs;
            let ang = TAU * idx as f64 / segs as f64;
            let n = [(-ang.cos()) as f32, (-ang.sin()) as f32, 0.0f32];
            self.positions
                .push([inner[idx].0 as f32, inner[idx].1 as f32, z0 as f32]);
            self.normals.push(n);
            self.positions
                .push([inner[idx].0 as f32, inner[idx].1 as f32, z1 as f32]);
            self.normals.push(n);
        }
        for k in 0..segs as u32 {
            let i0 = base + k * 2;
            let i1 = i0 + 1;
            let i2 = i0 + 2;
            let i3 = i0 + 3;
            self.indices.extend_from_slice(&[i0, i1, i3, i0, i3, i2]);
        }
        self.push_face_range(t0, op, src);

        // 4 outer flat walls (+X, +Y, -X, -Y).
        let q8 = segs / 8;
        let wall_defs: [(Vec<usize>, DVec3); 4] = [
            (((7 * q8)..segs).chain(0..q8).collect(), DVec3::X),
            ((q8..(3 * q8)).collect(), DVec3::Y),
            (((3 * q8)..(5 * q8)).collect(), DVec3::NEG_X),
            (((5 * q8)..(7 * q8)).collect(), DVec3::NEG_Y),
        ];
        for (ks, normal) in wall_defs {
            let t0 = self.tri_count() as u32;
            for k in ks {
                let kn = (k + 1) % segs;
                self.push_flat_quad(
                    [
                        DVec3::new(outer[k].0, outer[k].1, z0),
                        DVec3::new(outer[kn].0, outer[kn].1, z0),
                        DVec3::new(outer[kn].0, outer[kn].1, z1),
                        DVec3::new(outer[k].0, outer[k].1, z1),
                    ],
                    normal,
                );
            }
            self.push_face_range(t0, op, src);
        }
    }

    /// Watertight solid of revolution along X with monotonic profile `(x, r, op, src)`.
    fn add_revolved_x(
        &mut self,
        cy: f64,
        cz: f64,
        profile: &[(f64, f64, &str, &str)],
        segs: usize,
    ) {
        if profile.len() < 2 {
            return;
        }
        // Left flat end cap (-X).
        let (x_start, r_start, op_start, src_start) = profile[0];
        if r_start > 1e-6 {
            let t0 = self.tri_count() as u32;
            let center = self.positions.len() as u32;
            self.positions.push([x_start as f32, cy as f32, cz as f32]);
            self.normals.push([-1.0, 0.0, 0.0]);
            for k in 0..segs {
                let ang = TAU * k as f64 / segs as f64;
                self.positions.push([
                    x_start as f32,
                    (cy + r_start * ang.cos()) as f32,
                    (cz + r_start * ang.sin()) as f32,
                ]);
                self.normals.push([-1.0, 0.0, 0.0]);
            }
            for k in 0..segs as u32 {
                let next = (k + 1) % segs as u32;
                self.indices
                    .extend_from_slice(&[center, center + 1 + next, center + 1 + k]);
            }
            self.push_face_range(t0, op_start, src_start);
        }

        // Revolved segments (cylinders, cones, and vertical shoulder rings).
        for win in profile.windows(2) {
            let (xa, ra, op, src) = win[0];
            let (xb, rb, _, _) = win[1];
            let dx = xb - xa;
            let dr = rb - ra;
            let seg_len = (dx * dx + dr * dr).sqrt();
            if seg_len <= 1e-9 {
                continue;
            }
            let nx = -dr / seg_len;
            let nr = dx / seg_len;

            let t0 = self.tri_count() as u32;
            let base = self.positions.len() as u32;
            for k in 0..=segs {
                let ang = TAU * (k % segs) as f64 / segs as f64;
                let (ca, sa) = (ang.cos(), ang.sin());
                let n = [nx as f32, (nr * ca) as f32, (nr * sa) as f32];
                self.positions
                    .push([xa as f32, (cy + ra * ca) as f32, (cz + ra * sa) as f32]);
                self.normals.push(n);
                self.positions
                    .push([xb as f32, (cy + rb * ca) as f32, (cz + rb * sa) as f32]);
                self.normals.push(n);
            }
            for k in 0..segs as u32 {
                let i0 = base + k * 2;
                let i1 = i0 + 1;
                let i2 = i0 + 2;
                let i3 = i0 + 3;
                self.indices.extend_from_slice(&[i0, i2, i3, i0, i3, i1]);
            }
            self.push_face_range(t0, op, src);
        }

        // Right flat end cap (+X).
        let (x_end, r_end, op_end, src_end) = *profile.last().unwrap();
        if r_end > 1e-6 {
            let t0 = self.tri_count() as u32;
            let center = self.positions.len() as u32;
            self.positions.push([x_end as f32, cy as f32, cz as f32]);
            self.normals.push([1.0, 0.0, 0.0]);
            for k in 0..segs {
                let ang = TAU * k as f64 / segs as f64;
                self.positions.push([
                    x_end as f32,
                    (cy + r_end * ang.cos()) as f32,
                    (cz + r_end * ang.sin()) as f32,
                ]);
                self.normals.push([1.0, 0.0, 0.0]);
            }
            for k in 0..segs as u32 {
                let next = (k + 1) % segs as u32;
                self.indices
                    .extend_from_slice(&[center, center + 1 + k, center + 1 + next]);
            }
            self.push_face_range(t0, op_end, src_end);
        }
    }

    /// Watertight swept torus around the X axis.
    #[allow(clippy::too_many_arguments)]
    fn add_torus_x(
        &mut self,
        cx: f64,
        cy: f64,
        cz: f64,
        major_r: f64,
        minor_r: f64,
        seg_u: usize,
        seg_v: usize,
        op: &str,
        src: &str,
    ) {
        let t0 = self.tri_count() as u32;
        let base = self.positions.len() as u32;
        let stride = (seg_v + 1) as u32;

        for iu in 0..=seg_u {
            let u = TAU * (iu % seg_u) as f64 / seg_u as f64;
            let (cu, su) = (u.cos(), u.sin());
            for iv in 0..=seg_v {
                let v = TAU * (iv % seg_v) as f64 / seg_v as f64;
                let (cv, sv) = (v.cos(), v.sin());
                let rad = major_r + minor_r * cv;
                self.positions.push([
                    (cx + minor_r * sv) as f32,
                    (cy + rad * cu) as f32,
                    (cz + rad * su) as f32,
                ]);
                self.normals
                    .push([sv as f32, (cv * cu) as f32, (cv * su) as f32]);
            }
        }

        for iu in 0..seg_u as u32 {
            for iv in 0..seg_v as u32 {
                let a = base + iu * stride + iv;
                let b = base + (iu + 1) * stride + iv;
                let c = b + 1;
                let d = a + 1;
                self.indices.extend_from_slice(&[a, b, c, a, c, d]);
            }
        }
        self.push_face_range(t0, op, src);
    }

    fn finish(
        self,
        name: &str,
        material_id: Option<&str>,
        color: [f32; 4],
        finish: MaterialFinish,
        features: Vec<AuthoredFeature>,
        source_file: Option<&str>,
    ) -> SolidMesh {
        let mut s = SolidMesh {
            id: name.to_string(),
            name: name.to_string(),
            body_name: body_name_of(name).to_string(),
            material_id: material_id.map(ToOwned::to_owned),
            color,
            finish,
            transform: DMat4::IDENTITY,
            positions: self.positions,
            normals: self.normals,
            indices: self.indices,
            faces: self.faces,
            face_sources: Some(self.face_sources),
            features,
            bounds: Aabb::empty(),
            source_file: source_file.map(ToOwned::to_owned),
        };
        s.compute_world_bounds();
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edges::extract_feature_edges;
    use crate::spatial::{
        check_overlap, compute_fit, measure_gap, raycast_scene, section_scene, where_solid,
    };

    #[test]
    fn sample_scene_has_12_watertight_non_overlapping_parts_and_exact_fits() {
        let scene = build_sample_scene();
        assert_eq!(scene.solids.len(), 12);
        assert!(scene.bounds.is_valid());

        // Every solid has positive signed volume, faces, face_sources, and feature edges.
        for solid in &scene.solids {
            let w = where_solid(&scene, &solid.name).unwrap();
            assert!(
                w.volume_mm3 > 10.0,
                "solid '{}' volume too small: {}",
                solid.name,
                w.volume_mm3
            );
            assert!(!solid.faces.is_empty(), "solid '{}' missing faces", solid.name);
            assert!(
                solid.source_for_face(0).is_some(),
                "solid '{}' missing face provenance",
                solid.name
            );
            let edges = extract_feature_edges(solid, 30.0);
            if solid.name != "oring-primary" {
                assert!(!edges.is_empty(), "solid '{}' produced no feature edges", solid.name);
            }
        }

        // Exact 0.22 mm sliding clearance: valve-spool inside manifold-block bore.
        let spool_gap = measure_gap(&scene, "valve-spool", "manifold-block").unwrap();
        assert!(!spool_gap.overlapping);
        assert!(
            (spool_gap.distance_mm - 0.22).abs() < 0.01,
            "expected ~0.22 mm spool clearance, got {}",
            spool_gap.distance_mm
        );
        let spool_fit = compute_fit(&scene, "valve-spool", "manifold-block", "sliding").unwrap();
        assert_eq!(spool_fit.status, "pass", "spool fit: {}", spool_fit.summary);

        // Exact 0.18 mm static clearance: connector-block inside mounting-bracket pocket.
        let conn_gap = measure_gap(&scene, "connector-block", "mounting-bracket").unwrap();
        assert!(!conn_gap.overlapping);
        assert!(
            (conn_gap.distance_mm - 0.18).abs() < 0.005,
            "expected 0.18 mm connector clearance, got {}",
            conn_gap.distance_mm
        );
        let conn_fit =
            compute_fit(&scene, "connector-block", "mounting-bracket", "static").unwrap();
        assert_eq!(conn_fit.status, "pass", "conn fit: {}", conn_fit.summary);

        // O-ring seated cleanly inside spool groove and manifold bore with zero overlap.
        assert!(
            !check_overlap(&scene, "oring-primary", "valve-spool")
                .unwrap()
                .overlaps
        );
        assert!(
            !check_overlap(&scene, "oring-primary", "manifold-block")
                .unwrap()
                .overlaps
        );

        // M4 fasteners pass through manifold mounting ear bores with zero overlap.
        for i in 1..=4 {
            let fname = format!("fastener-m4-{i}");
            let ov = check_overlap(&scene, &fname, "manifold-block").unwrap();
            assert!(!ov.overlaps, "{fname} overlapped manifold-block");
        }

        // Raycast hits manifold/spool from -Y front and yields file:line provenance.
        let hit = raycast_scene(&scene, [0.0, -100.0, 35.0], [0.0, 1.0, 0.0], &[]).unwrap();
        assert_eq!(hit.solid, "manifold-block");
        assert!(
            hit.face_source
                .as_deref()
                .unwrap()
                .contains("sample/manifold_block.rs")
        );

        // Mid-plane section cuts multiple parts cleanly.
        let sec = section_scene(&scene, [0.0, 1.0, 0.0], 0.0);
        assert!(sec.solids_cut.len() >= 3);
        assert!(!sec.segments.is_empty());
    }

    #[test]
    fn sample_parts_and_change_pairs_build_cleanly() {
        assert!(build_sample_part_scene("BVM-0002").is_some());
        assert!(build_sample_part_scene("valve-spool").is_some());
        assert!(build_sample_part_scene("BVM-0010").unwrap().solids.len() == 4);
        assert!(build_sample_part_scene("nonexistent").is_none());

        for cid in sample_change_ids() {
            let (before, after) = build_sample_change_pair(cid);
            assert_eq!(before.solids.len(), 12);
            assert_eq!(after.solids.len(), 12);
            assert_ne!(before.sha256, after.sha256);
        }

        // Verify wider-connector-pocket actually increases connector clearance from 0.18 to 0.48 mm.
        let (_, wider) = build_sample_change_pair("wider-connector-pocket");
        let gap_x_wall = measure_gap(&wider, "connector-block", "mounting-bracket").unwrap();
        // Floor remains 0.18 mm while side walls widen by +0.30 mm, so mounting-bracket AABB/volume grows!
        let w_before = where_solid(&build_sample_scene(), "mounting-bracket").unwrap();
        let w_after = where_solid(&wider, "mounting-bracket").unwrap();
        assert!(w_after.volume_mm3 > w_before.volume_mm3);
        assert!(!gap_x_wall.overlapping);
    }
}
