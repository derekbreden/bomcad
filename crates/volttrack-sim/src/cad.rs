use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use bomcad_configurator::{
    Axis, ConfigurationInput, ConfiguredQuote, ConfiguredQuoteEngine, QuoteStatus, box_solid,
    cylinder_solid, finalize_scene, hollow_cylinder_solid, l_bracket_y_solid,
    soda_dispenser_family, u_channel_z_solid, volttrack_family,
};
use bomcad_scene::Scene;

/// Output of the 3D CAD & CPQ generation phase.
#[derive(Debug, Clone)]
pub struct CadWorkspaceArtifacts {
    pub mesh_files: Vec<String>,
    pub vt_valid_quote: ConfiguredQuote,
    pub vt_heavy_quote: ConfiguredQuote,
    pub vt_clash_quote: ConfiguredQuote,
    pub hsm_valid_quote: ConfiguredQuote,
    pub hsm_clash_quote: ConfiguredQuote,
    pub conductor_rail_scene: Scene,
    pub festoon_trolley_scene: Scene,
    pub eco_bracket_before: Scene,
    pub eco_bracket_after: Scene,
    pub cpq_verified_quotes: usize,
    pub cpq_blocked_clashes: usize,
}

/// Generates all 7 real watertight `.mesh` files in `<out_dir>/cad/`, runs live CPQ verification
/// on both `VT-MCR` and `HSM-CFG` product families (valid + intentionally clashing configs), and
/// writes a native `bomcad.toml` and `parts.json` readable by both `bomcad serve` and `Bomcad.app`.
pub fn generate_cad_and_project_files(out_dir: &Path) -> Result<CadWorkspaceArtifacts> {
    let cad_dir = out_dir.join("cad");
    fs::create_dir_all(&cad_dir).with_context(|| format!("create {}", cad_dir.display()))?;

    let engine = ConfiguredQuoteEngine::new();
    let (vt_model, vt_builder) = volttrack_family();
    let (hsm_model, hsm_builder) = soda_dispenser_family();

    // 1. Verified ATEX Zone 1 Motorized Cable Reel (VT-MCR)
    let vt_valid_input = ConfigurationInput::new()
        .with("drum_diameter_mm", 600)
        .with("motor_frame", "IEC100")
        .with("bracket_profile", "Standard")
        .with("travel_length_m", 60)
        .with("voltage", "400V")
        .with("slip_ring_poles", 8)
        .with("atex_zone", "Zone1");
    let vt_valid_quote = engine
        .configure_and_verify(&vt_model, &vt_builder, &vt_valid_input)
        .context("configure verified ATEX VT-MCR")?;
    ensure!(
        vt_valid_quote.status == QuoteStatus::Verified,
        "expected VT-MCR ATEX valid config to verify, got {:?}: {:?}",
        vt_valid_quote.status,
        vt_valid_quote.violations
    );

    // 2. Second verified Heavy Port-Crane ATEX Motorized Cable Reel (used for SO #2)
    let vt_heavy_input = ConfigurationInput::new()
        .with("drum_diameter_mm", 800)
        .with("motor_frame", "IEC132")
        .with("bracket_profile", "Heavy")
        .with("travel_length_m", 130)
        .with("voltage", "480V")
        .with("slip_ring_poles", 12)
        .with("atex_zone", "Zone1");
    let vt_heavy_quote = engine
        .configure_and_verify(&vt_model, &vt_builder, &vt_heavy_input)
        .context("configure heavy verified ATEX VT-MCR")?;
    ensure!(
        vt_heavy_quote.status == QuoteStatus::Verified,
        "expected VT-MCR heavy ATEX config to verify, got {:?}: {:?}",
        vt_heavy_quote.status,
        vt_heavy_quote.violations
    );

    // 3. Intentionally clashing VT-MCR: IEC132 + Compact bracket + 400 mm drum -> blocked by real bomcad-fit!
    let vt_clash_input = ConfigurationInput::new()
        .with("drum_diameter_mm", 400)
        .with("motor_frame", "IEC132")
        .with("bracket_profile", "Compact")
        .with("travel_length_m", 40)
        .with("voltage", "400V")
        .with("slip_ring_poles", 4)
        .with("atex_zone", "None");
    let vt_clash_quote = engine
        .configure_and_verify(&vt_model, &vt_builder, &vt_clash_input)
        .context("configure clashing VT-MCR")?;
    ensure!(
        vt_clash_quote.status == QuoteStatus::BlockedByGeometry,
        "expected IEC132+Compact+400mm VT-MCR to be blocked by bomcad-fit, got {:?}",
        vt_clash_quote.status
    );
    ensure!(
        !vt_clash_quote.violations.is_empty(),
        "expected non-empty bomcad-fit violations on clashing VT-MCR"
    );

    // 4. Verified Kitchen Soda Dispenser (HSM-CFG 360 mm integrated)
    let hsm_valid_input = ConfigurationInput::new()
        .with("flavors", 4)
        .with("carbonator", "Integrated")
        .with("chassis_depth_mm", 360)
        .with("voltage", "230V")
        .with("finish", "BrushedSteel");
    let hsm_valid_quote = engine
        .configure_and_verify(&hsm_model, &hsm_builder, &hsm_valid_input)
        .context("configure verified HSM-CFG")?;
    ensure!(
        hsm_valid_quote.status == QuoteStatus::Verified,
        "expected HSM-CFG 360mm integrated config to verify, got {:?}",
        hsm_valid_quote.status
    );

    // 5. Intentionally clashing Kitchen Soda Dispenser (HSM-CFG 280 mm shallow chassis + integrated carbonator)
    let hsm_clash_input = ConfigurationInput::new()
        .with("flavors", 4)
        .with("carbonator", "Integrated")
        .with("chassis_depth_mm", 280)
        .with("voltage", "120V")
        .with("finish", "MatteBlack");
    let hsm_clash_quote = engine
        .configure_and_verify(&hsm_model, &hsm_builder, &hsm_clash_input)
        .context("configure clashing HSM-CFG")?;
    ensure!(
        hsm_clash_quote.status == QuoteStatus::BlockedByGeometry,
        "expected HSM-CFG 280mm integrated config to be blocked by bomcad-fit, got {:?}",
        hsm_clash_quote.status
    );

    // 6. Custom watertight VoltTrack assemblies
    let conductor_rail_scene = build_conductor_rail_scene()?;
    let festoon_trolley_scene = build_festoon_trolley_scene()?;
    let eco_bracket_before = build_eco_bracket_before_scene()?;
    let eco_bracket_after = build_eco_bracket_after_scene()?;

    // Write all 7 required .mesh scenes using real bomcad_io::write_payload
    let scenes: [(&str, &Scene); 7] = [
        ("vt-mcr-valid.mesh", &vt_valid_quote.scene),
        ("vt-mcr-clash.mesh", &vt_clash_quote.scene),
        ("vt-conductor-rail.mesh", &conductor_rail_scene),
        ("vt-festoon-trolley.mesh", &festoon_trolley_scene),
        ("vt-eco-bracket-before.mesh", &eco_bracket_before),
        ("vt-eco-bracket-after.mesh", &eco_bracket_after),
        ("hsm-dispenser-valid.mesh", &hsm_valid_quote.scene),
    ];

    let mut mesh_files = Vec::with_capacity(scenes.len());
    for (filename, scene) in scenes {
        let bytes = bomcad_io::write_payload(scene)
            .with_context(|| format!("encode .mesh payload for {filename}"))?;
        let target = cad_dir.join(filename);
        fs::write(&target, &bytes).with_context(|| format!("write {}", target.display()))?;
        mesh_files.push(format!("cad/{filename}"));
    }

    // Write valid bomcad.toml and parts.json so `bomcad serve` and `Bomcad.app` open natively
    write_bomcad_toml(out_dir, &vt_valid_quote)?;
    write_parts_json(
        out_dir,
        &vt_valid_quote.scene,
        &conductor_rail_scene,
        &festoon_trolley_scene,
        &eco_bracket_after,
        &hsm_valid_quote.scene,
    )?;

    Ok(CadWorkspaceArtifacts {
        mesh_files,
        vt_valid_quote,
        vt_heavy_quote,
        vt_clash_quote,
        hsm_valid_quote,
        hsm_clash_quote,
        conductor_rail_scene,
        festoon_trolley_scene,
        eco_bracket_before,
        eco_bracket_after,
        cpq_verified_quotes: 3, // vt_valid + vt_heavy + hsm_valid
        cpq_blocked_clashes: 2, // vt_clash + hsm_clash
    })
}

/// Multi-pole enclosed copper conductor rail assembly (4 poles, PVC insulated shroud, collector shoes, hangers).
fn build_conductor_rail_scene() -> Result<Scene> {
    let copper = Some([0.78, 0.45, 0.20]);
    let shroud = Some([0.92, 0.52, 0.08]); // safety orange insulated housing
    let steel = Some([0.45, 0.48, 0.52]);
    let carbon = Some([0.18, 0.19, 0.21]);

    let rail_len = 1000.0;
    let mut solids = Vec::new();

    // Extruded safety-orange U-channel insulated shroud along Z (length 1000 mm)
    solids.push(u_channel_z_solid(
        "conductor_shroud_housing",
        110.0,
        75.0,
        8.0,
        0.0,
        rail_len,
        shroud,
    )?);

    // 4 parallel copper conductor busbars inside the shroud cavity (zero overlap with shroud walls)
    let x_positions = [-32.0, -11.0, 11.0, 32.0];
    for (idx, &x) in x_positions.iter().enumerate() {
        solids.push(box_solid(
            format!("copper_busbar_pole_{}", idx + 1),
            [x - 5.0, 14.0, 0.0],
            [x + 5.0, 44.0, rail_len],
            copper,
        )?);
    }

    // Two sliding carbon collector shoes mounted below the bars at Z = 420..560 mm
    solids.push(box_solid(
        "collector_shoe_carrier",
        [-38.0, 50.0, 420.0],
        [38.0, 68.0, 560.0],
        carbon,
    )?);
    solids.push(box_solid(
        "collector_tow_arm",
        [-14.0, 72.0, 465.0],
        [14.0, 130.0, 515.0],
        steel,
    )?);

    // Three galvanized steel hanger clamps spaced along the 1 m rail span
    for (idx, z0) in [120.0_f64, 480.0, 840.0].into_iter().enumerate() {
        solids.push(box_solid(
            format!("hanger_clamp_{}", idx + 1),
            [-64.0, -24.0, z0],
            [64.0, -2.0, z0 + 36.0],
            steel,
        )?);
    }

    finalize_scene(
        solids,
        serde_json::json!({
            "generator": "bomcad-volttrack-sim",
            "family": "VT-CR-4P-400A",
            "description": "4-Pole 400A Enclosed Copper Conductor Rail Assembly"
        }),
    )
    .context("finalize conductor rail scene")
}

/// Heavy-duty I-beam festoon cable trolley & mounting bracket assembly.
fn build_festoon_trolley_scene() -> Result<Scene> {
    let steel = Some([0.32, 0.37, 0.43]);
    let yellow = Some([0.90, 0.72, 0.12]);
    let rubber = Some([0.16, 0.16, 0.18]);
    let wheel_steel = Some([0.62, 0.65, 0.68]);

    let mut solids = Vec::new();

    // Trolley main steel side plates (left & right)
    solids.push(box_solid(
        "trolley_side_plate_left",
        [-110.0, -58.0, 0.0],
        [110.0, -46.0, 95.0],
        yellow,
    )?);
    solids.push(box_solid(
        "trolley_side_plate_right",
        [-110.0, 46.0, 0.0],
        [110.0, 58.0, 95.0],
        yellow,
    )?);

    // Central crossbeam spacer tying left and right side plates together
    solids.push(box_solid(
        "trolley_crossbeam",
        [-75.0, -45.0, 0.0],
        [75.0, 45.0, 22.0],
        steel,
    )?);

    // 4 sealed-bearing steel guide rollers (2 per side along Y axis)
    let roller_coords = [
        ("roller_front_left", [-70.0, -44.0, 62.0]),
        ("roller_rear_left", [70.0, -44.0, 62.0]),
        ("roller_front_right", [-70.0, 20.0, 62.0]),
        ("roller_rear_right", [70.0, 20.0, 62.0]),
    ];
    for (name, origin) in roller_coords {
        solids.push(hollow_cylinder_solid(
            name,
            origin,
            Axis::Y,
            10.0,
            24.0,
            24.0,
            32,
            wheel_steel,
        )?);
    }

    // Neoprene cushioned flat-cable saddle & lower clamp bar
    solids.push(box_solid(
        "cable_saddle_body",
        [-80.0, -42.0, -46.0],
        [80.0, 42.0, -2.0],
        rubber,
    )?);
    solids.push(box_solid(
        "cable_clamp_bar",
        [-84.0, -42.0, -64.0],
        [84.0, 42.0, -48.0],
        steel,
    )?);

    // End elastomeric collision bumpers
    solids.push(cylinder_solid(
        "bumper_front",
        [112.0, 0.0, 42.0],
        Axis::X,
        16.0,
        24.0,
        24,
        rubber,
    )?);
    solids.push(cylinder_solid(
        "bumper_rear",
        [-136.0, 0.0, 42.0],
        Axis::X,
        16.0,
        24.0,
        24,
        rubber,
    )?);

    finalize_scene(
        solids,
        serde_json::json!({
            "generator": "bomcad-volttrack-sim",
            "family": "VT-FESTOON-TROLLEY",
            "description": "Heavy Port-Crane I-Beam Festoon Cable Trolley Assembly"
        }),
    )
    .context("finalize festoon trolley scene")
}

/// ETO Port-Crane Festoon Mounting Bracket — Rev A (BEFORE May ECO).
fn build_eco_bracket_before_scene() -> Result<Scene> {
    let steel_rev_a = Some([0.42, 0.47, 0.54]);
    let hardware = Some([0.70, 0.72, 0.75]);

    let mut solids = Vec::new();
    // Standard 12 mm L-bracket body (Rev A)
    solids.push(l_bracket_y_solid(
        "crane_festoon_bracket_body",
        -75.0,
        75.0,
        0.0,
        14.0,
        160.0,
        0.0,
        12.0,
        180.0,
        steel_rev_a,
    )?);
    // Cable saddle mounting plate
    solids.push(box_solid(
        "cable_saddle_mount",
        [90.0, -60.0, 12.0],
        [152.0, 60.0, 26.0],
        steel_rev_a,
    )?);
    // Two M16 crane-boom anchor bosses
    solids.push(cylinder_solid(
        "anchor_boss_left",
        [14.0, -45.0, 130.0],
        Axis::X,
        14.0,
        16.0,
        24,
        hardware,
    )?);
    solids.push(cylinder_solid(
        "anchor_boss_right",
        [14.0, 45.0, 130.0],
        Axis::X,
        14.0,
        16.0,
        24,
        hardware,
    )?);

    finalize_scene(
        solids,
        serde_json::json!({
            "generator": "bomcad-volttrack-sim",
            "part_id": "VT-CRANE-BRACKET",
            "revision": "A",
            "description": "ETO Port-Crane Festoon Mounting Bracket Rev A (Baseline)"
        }),
    )
    .context("finalize eco bracket before scene")
}

/// ETO Port-Crane Festoon Mounting Bracket — Rev B (AFTER May ECO-2026-001 wind-load reinforcement).
/// Thickens the L-bracket walls from 12/14 mm to 20/22 mm, extends height to 210 mm, and adds two
/// welded wind-load stiffener gusset ribs so `bomcad-compare` detects genuine volumetric & surface deltas.
fn build_eco_bracket_after_scene() -> Result<Scene> {
    let steel_rev_b = Some([0.24, 0.52, 0.74]);
    let gusset_color = Some([0.88, 0.42, 0.14]);
    let hardware = Some([0.70, 0.72, 0.75]);

    let mut solids = Vec::new();
    // Reinforced 20 mm / 22 mm L-bracket body (Rev B — noticeably thicker & taller)
    solids.push(l_bracket_y_solid(
        "crane_festoon_bracket_body",
        -75.0,
        75.0,
        0.0,
        22.0,
        180.0,
        0.0,
        20.0,
        210.0,
        steel_rev_b,
    )?);
    // Widened heavy-duty cable saddle mount (shifted upward onto 20 mm flange)
    solids.push(box_solid(
        "cable_saddle_mount",
        [95.0, -65.0, 20.0],
        [170.0, 65.0, 38.0],
        steel_rev_b,
    )?);
    // Anchor bosses relocated for 22 mm web
    solids.push(cylinder_solid(
        "anchor_boss_left",
        [22.0, -45.0, 145.0],
        Axis::X,
        16.0,
        18.0,
        24,
        hardware,
    )?);
    solids.push(cylinder_solid(
        "anchor_boss_right",
        [22.0, 45.0, 145.0],
        Axis::X,
        16.0,
        18.0,
        24,
        hardware,
    )?);
    // NEW welded wind-load stiffener gussets (added solids detected by bomcad-compare!)
    solids.push(box_solid(
        "wind_load_gusset_left",
        [22.0, -72.0, 20.0],
        [90.0, -58.0, 155.0],
        gusset_color,
    )?);
    solids.push(box_solid(
        "wind_load_gusset_right",
        [22.0, 58.0, 20.0],
        [90.0, 72.0, 155.0],
        gusset_color,
    )?);

    finalize_scene(
        solids,
        serde_json::json!({
            "generator": "bomcad-volttrack-sim",
            "part_id": "VT-CRANE-BRACKET",
            "revision": "B",
            "eco": "ECO-2026-001",
            "description": "ETO Port-Crane Festoon Mounting Bracket Rev B (Wind-Load Reinforced + Gussets)"
        }),
    )
    .context("finalize eco bracket after scene")
}

fn write_bomcad_toml(out_dir: &Path, vt_valid: &ConfiguredQuote) -> Result<()> {
    // Use real solid names from the verified VT-MCR scene for [[fit]] checks.
    let fit_block = vt_valid
        .fit_results
        .first()
        .map(|f| {
            let side_a = f
                .side_a
                .iter()
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let side_b = f
                .side_b
                .iter()
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                r#"
[[fit]]
id = "vt-mcr-motor-clearance"
name = "{}"
scene = "vt-mcr-valid"
a = [{side_a}]
b = [{side_b}]
kind = "clear"
"#,
                f.name
            )
        })
        .unwrap_or_default();

    let toml_text = format!(
        r#"name = "VoltTrack Motion Systems"
id = "volttrack-motion-systems"
scene = "vt-mcr-valid"

[scenes]
vt-mcr-valid = "cad/vt-mcr-valid.mesh"
vt-mcr-clash = "cad/vt-mcr-clash.mesh"
vt-conductor-rail = "cad/vt-conductor-rail.mesh"
vt-festoon-trolley = "cad/vt-festoon-trolley.mesh"
vt-eco-bracket-before = "cad/vt-eco-bracket-before.mesh"
vt-eco-bracket-after = "cad/vt-eco-bracket-after.mesh"
hsm-dispenser-valid = "cad/hsm-dispenser-valid.mesh"

[parts]
file = "parts.json"
{fit_block}"#
    );

    let path = out_dir.join("bomcad.toml");
    fs::write(&path, toml_text).with_context(|| format!("write {}", path.display()))
}

fn write_parts_json(
    out_dir: &Path,
    vt_valid: &Scene,
    conductor_rail: &Scene,
    festoon_trolley: &Scene,
    eco_bracket_after: &Scene,
    hsm_valid: &Scene,
) -> Result<()> {
    let solid_names = |scene: &Scene| -> Vec<String> {
        scene.solids.iter().map(|s| s.name.clone()).collect()
    };

    let catalog = serde_json::json!({
        "schema": 1,
        "roots": [
            "VT-MCR-600-ATEX",
            "VT-CR-4P-400A",
            "VT-FESTOON-TROLLEY",
            "VT-CRANE-BRACKET",
            "HSM-DISPENSER-360"
        ],
        "parts": [
            {
                "id": "VT-MCR-600-ATEX",
                "name": "VoltTrack ATEX Motorized Cable Reel 600mm",
                "kind": "assembly",
                "unit": "ea",
                "models": [
                    {
                        "file": "cad/vt-mcr-valid.mesh",
                        "solids": solid_names(vt_valid)
                    }
                ],
                "bom": [
                    { "part": "VT-MOTOR-IEC100", "quantity": 1, "unit": "ea" },
                    { "part": "VT-SLIPRING-8P", "quantity": 1, "unit": "ea" },
                    { "part": "VT-DRUM-600", "quantity": 1, "unit": "ea" },
                    { "part": "VT-CABLE-400V", "quantity": 60, "unit": "m" }
                ]
            },
            {
                "id": "VT-MOTOR-IEC100",
                "name": "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V",
                "kind": "bought",
                "unit": "ea",
                "buy": [
                    { "from": "NordDrive Industrial GmbH", "number": "ND-IEC100-EX", "price": 1280.0, "lead_days": 14 }
                ]
            },
            {
                "id": "VT-SLIPRING-8P",
                "name": "8-Pole 400A ATEX Rotary Slip Ring Assembly",
                "kind": "made",
                "unit": "ea",
                "bom": [
                    { "part": "VT-CU-BUSBAR", "quantity": 4, "unit": "m" },
                    { "part": "VT-BRUSH-V4", "quantity": 8, "unit": "ea" }
                ]
            },
            {
                "id": "VT-DRUM-600",
                "name": "600mm Welded Steel Cable Spool Drum",
                "kind": "made",
                "unit": "ea"
            },
            {
                "id": "VT-CABLE-400V",
                "name": "400V Heavy-Duty Reeling Cable 4G16",
                "kind": "bought",
                "unit": "m",
                "buy": [
                    { "from": "RheinKabel Werk GmbH", "number": "RK-4G16-REEL", "price": 18.5, "lead_days": 10 }
                ]
            },
            {
                "id": "VT-CU-BUSBAR",
                "name": "C11000 Electrolytic Copper Busbar Profile",
                "kind": "bought",
                "unit": "m",
                "buy": [
                    { "from": "Midwest Copper Metals LLC", "number": "MCM-CU-40X10", "price": 42.0, "lead_days": 12 }
                ]
            },
            {
                "id": "VT-BRUSH-V4",
                "name": "Silver-Graphite Slip Ring Brush Block Rev D",
                "kind": "bought",
                "unit": "ea",
                "buy": [
                    { "from": "Schwarzwald Carbon AG", "number": "SC-AG-V4", "price": 24.5, "lead_days": 7 }
                ]
            },
            {
                "id": "VT-CR-4P-400A",
                "name": "4-Pole 400A Enclosed Conductor Rail Assembly",
                "kind": "assembly",
                "unit": "ea",
                "models": [
                    {
                        "file": "cad/vt-conductor-rail.mesh",
                        "solids": solid_names(conductor_rail)
                    }
                ],
                "bom": [
                    { "part": "VT-CU-BUSBAR", "quantity": 4, "unit": "m" },
                    { "part": "VT-BRUSH-V4", "quantity": 4, "unit": "ea" }
                ]
            },
            {
                "id": "VT-FESTOON-TROLLEY",
                "name": "Heavy I-Beam Festoon Cable Trolley Assembly",
                "kind": "assembly",
                "unit": "ea",
                "models": [
                    {
                        "file": "cad/vt-festoon-trolley.mesh",
                        "solids": solid_names(festoon_trolley)
                    }
                ],
                "bom": [
                    { "part": "VT-CABLE-400V", "quantity": 12, "unit": "m" }
                ]
            },
            {
                "id": "VT-CRANE-BRACKET",
                "name": "ETO Port-Crane Festoon Mounting Bracket (Rev B)",
                "kind": "made",
                "unit": "ea",
                "models": [
                    {
                        "file": "cad/vt-eco-bracket-after.mesh",
                        "solids": solid_names(eco_bracket_after)
                    }
                ]
            },
            {
                "id": "HSM-DISPENSER-360",
                "name": "Kitchen Soda Dispenser 360mm Integrated Carbonator",
                "kind": "assembly",
                "unit": "ea",
                "models": [
                    {
                        "file": "cad/hsm-dispenser-valid.mesh",
                        "solids": solid_names(hsm_valid)
                    }
                ]
            }
        ]
    });

    let path = out_dir.join("parts.json");
    let json = serde_json::to_string_pretty(&catalog).context("serialize parts.json")?;
    fs::write(&path, json).with_context(|| format!("write {}", path.display()))
}
