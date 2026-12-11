use crate::sample_pdf::{generate_assembly_guide_pdf, generate_manifold_drawing_pdf};
use anyhow::{Context, Result};
use bomcad_mesh::sample::{build_sample_change_pair, build_sample_part_scene, build_sample_scene};
use bomcad_print::sample::{BRACKET_MATERIAL_ID, GASKET_MATERIAL_ID, sample_plates};
use bomcad_print::types::PlateSummary;
use bomcad_render::{RenderOptions, render_scene_png};
use std::fs;
use std::path::{Path, PathBuf};

const SAMPLE_CACHE_DIR_NAME: &str = "bomcad-sample-bvm-v1";
const SAMPLE_READY_STAMP: &str = ".bomcad-sample-v1.ready";

/// Default persistent cache directory for the built-in Sample Product ("Bench Valve Module").
pub fn default_sample_dir() -> PathBuf {
    std::env::temp_dir().join(SAMPLE_CACHE_DIR_NAME)
}

/// Ensures the built-in Sample Product is materialized on disk and returns its root path.
pub fn ensure_sample_project() -> Result<PathBuf> {
    let dir = default_sample_dir();
    materialize_sample_project_at(&dir)?;
    Ok(dir)
}

/// Materializes the complete built-in Sample Product ("Bench Valve Module (BVM-0001)")
/// into `root`, including real PDFs, rendered PNG change pairs, part thumbnails, BOM, labor,
/// stock, forecast, and clearance fits. Idempotent via version stamp file.
pub fn materialize_sample_project_at(root: &Path) -> Result<()> {
    let stamp = root.join(SAMPLE_READY_STAMP);
    if stamp.is_file() {
        return Ok(());
    }

    let hw = root.join("hardware");
    let ledger = hw.join("ledger");
    let guides_dir = hw.join("guides");
    let drawings_dir = hw.join("drawings");
    let thumbs_dir = root.join("thumbnails");
    let changes_dir = root.join("changes");

    for d in [&ledger, &guides_dir, &drawings_dir, &thumbs_dir, &changes_dir] {
        fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }

    // 1. bomcad.toml
    fs::write(
        root.join("bomcad.toml"),
        r#"[project]
name = "Bench Valve Module (BVM-0001)"
default_model = "bench-valve-module"
sale_price_usd = 549.0
investment_scenario_usd = 6500.0
labor_rate_per_hour = 100.0
"#,
    )?;

    // 2. materials.json (14 numbered materials BVM-0001..BVM-0014)
    fs::write(ledger.join("materials.json"), sample_materials_json())?;

    // 3. bom.md ($184.40 parts across 12 lines)
    fs::write(ledger.join("bom.md"), sample_bom_md())?;

    // 4. labor.md (48 min / $80.00 at $100/h)
    fs::write(ledger.join("labor.md"), sample_labor_md())?;

    // 5. machine-time.md
    fs::write(ledger.join("machine-time.md"), sample_machine_time_md())?;

    // 6. purchases.md ($4,850.00 recorded investment)
    fs::write(ledger.join("purchases.md"), sample_purchases_md())?;

    // 7. stock.json (Unit 1 covered; Unit 2 short on O-rings BVM-0004 & PCBA BVM-0007)
    fs::write(ledger.join("stock.json"), sample_stock_json())?;

    // 8. batch-forecast.json (vendor lot options for Unit 2..10 replenishment)
    fs::write(ledger.join("batch-forecast.json"), sample_batch_forecast_json())?;

    // 9. fitted-clearances.json (3 fit pairs matching the 3D solids)
    fs::write(
        ledger.join("fitted-clearances.json"),
        sample_fitted_clearances_json(),
    )?;

    // 10. Real multi-page PDF Assembly Guide + rendered cover PNG
    let guide_pdf = generate_assembly_guide_pdf();
    fs::write(guides_dir.join("bvm-assembly-guide.pdf"), &guide_pdf)?;
    fs::write(
        guides_dir.join("bvm-assembly-guide.pdf.json"),
        r#"{
  "title": "Bench Valve Module — Assembly & Bench Guide",
  "subtitle": "Kit checklist, spool installation, PCBA pinout & 120 PSI proof test",
  "pages": 4,
  "cover": "bvm-assembly-guide.cover.png",
  "kind": "guide"
}
"#,
    )?;

    let full_scene = build_sample_scene();
    let cover_opts = RenderOptions {
        width: 560,
        height: 420,
        azimuth_deg: -42.0,
        elevation_deg: 28.0,
        show_edges: true,
        ..Default::default()
    };
    let cover_png = render_scene_png(&full_scene, &cover_opts)?;
    fs::write(guides_dir.join("bvm-assembly-guide.cover.png"), &cover_png)?;
    fs::write(thumbs_dir.join("BVM-0001.png"), &cover_png)?;

    // 11. Real Engineering Drawing PDF for BVM-0002 Manifold Block
    let drawing_pdf = generate_manifold_drawing_pdf();
    fs::write(drawings_dir.join("bvm-manifold-drawing.pdf"), &drawing_pdf)?;
    fs::write(
        drawings_dir.join("bvm-manifold-drawing.pdf.json"),
        r#"{
  "title": "Manifold Block BVM-0002 — Engineering Drawing",
  "subtitle": "6061-T6 anodized manifold, D18.22 H7 spool bore & ASME Y14.5 callouts",
  "pages": 1,
  "kind": "drawing"
}
"#,
    )?;

    // 12. Rendered PNG thumbnails for modeled parts BVM-0002..BVM-0010
    let thumb_opts = RenderOptions {
        width: 280,
        height: 210,
        azimuth_deg: -38.0,
        elevation_deg: 30.0,
        show_edges: true,
        ..Default::default()
    };
    for id in [
        "BVM-0002", "BVM-0003", "BVM-0004", "BVM-0005", "BVM-0006", "BVM-0007", "BVM-0008",
        "BVM-0009", "BVM-0010",
    ] {
        if let Some(part_scene) = build_sample_part_scene(id)
            && let Ok(png_bytes) = render_scene_png(&part_scene, &thumb_opts)
        {
            let _ = fs::write(thumbs_dir.join(format!("{id}.png")), png_bytes);
        }
    }

    // 13. Four Before/After Engineering Changes rendered from live geometry revision pairs
    materialize_sample_changes(&changes_dir)?;

    fs::write(&stamp, "v1\n")?;
    Ok(())
}

/// Returns the sample print plates with materialized local PNG thumbnails attached.
pub fn sample_plates_with_thumbs(sample_root: &Path) -> Vec<PlateSummary> {
    let thumbs_dir = sample_root.join("thumbnails");
    let mut plates = sample_plates();
    for p in &mut plates {
        let thumb_file = if p.material == BRACKET_MATERIAL_ID {
            thumbs_dir.join("BVM-0005.png")
        } else if p.material == GASKET_MATERIAL_ID {
            thumbs_dir.join("BVM-0009.png")
        } else {
            thumbs_dir.join(format!("{}.png", p.material))
        };
        if thumb_file.is_file() {
            p.thumbnail_path = Some(thumb_file.to_string_lossy().to_string());
        }
    }
    plates
}

fn materialize_sample_changes(changes_dir: &Path) -> Result<()> {
    struct ChangeSpec<'a> {
        dir_name: &'a str,
        change_key: &'a str,
        title: &'a str,
        lede: &'a str,
        date: &'a str,
        commit: &'a str,
        body: &'a str,
        caption: &'a str,
        highlight: &'a str,
        az: f32,
        el: f32,
        mark_x: f64,
        mark_y: f64,
        mark_label: &'a str,
    }

    let specs = [
        ChangeSpec {
            dir_name: "2026-12-03-1130-thicker-base-gasket",
            change_key: "thicker-base-gasket",
            title: "Thicken TPU 90A base vibration gasket to 5.5 mm",
            lede: "Raises bench isolation pad height from 3.0 mm to 5.5 mm with a 3 mm perimeter flange to damp 24 V solenoid hammer.",
            date: "2026-12-03T11:30:00Z",
            commit: "a4f92c1e",
            body: "Bench vibration measurements showed frame resonance at 48 Hz during rapid dual-channel cycling.\n\n- Increased **BVM-0009** gasket thickness from `3.0 mm` to `5.5 mm`.\n- Extended perimeter lip by `+3.0 mm` to capture manifold drip edge.\n- Verified M4×16 bolt engagement retains 6.2 mm full thread in manifold bosses.",
            caption: "Base vibration gasket BVM-0009 thickened from 3.0 mm to 5.5 mm with wider sealing flange.",
            highlight: "gasket-base",
            az: -48.0,
            el: 18.0,
            mark_x: 240.0,
            mark_y: 255.0,
            mark_label: "+2.5 mm pad",
        },
        ChangeSpec {
            dir_name: "2026-11-27-1610-taller-spool-chamfer",
            change_key: "taller-spool-chamfer",
            title: "Extend valve spool lead-in tip by 6.0 mm",
            lede: "Adds an extended chamfered nose to BVM-0003 so Dash-012 FKM O-rings enter the manifold bore without pinching.",
            date: "2026-11-27T16:10:00Z",
            commit: "7e13b08a",
            body: "During assembly trials, the leading O-ring occasionally caught on the manifold entry chamfer.\n\n- Extended **BVM-0003** spool nose by `+6.0 mm` with a gradual 15° pilot taper.\n- Preserved `0.22 mm` radial sliding clearance inside **BVM-0002** honed bore.",
            caption: "Valve spool BVM-0003 extended nose (+6.0 mm) for smooth O-ring lead-in.",
            highlight: "valve-spool",
            az: -25.0,
            el: 24.0,
            mark_x: 345.0,
            mark_y: 175.0,
            mark_label: "+6 mm nose",
        },
        ChangeSpec {
            dir_name: "2026-11-22-0945-reinforced-bracket-gussets",
            change_key: "reinforced-bracket-gussets",
            title: "Double PET-GF15 mounting bracket gusset ribs",
            lede: "Thickens side gussets on BVM-0005 from 4 mm to 8 mm and raises rib height by 12 mm to cut panel flex in half.",
            date: "2026-11-22T09:45:00Z",
            commit: "3c8d45f2",
            body: "Side-load pull testing on the connector block deflected the original 4 mm PET-GF15 ears by 0.6 mm.\n\n- Widened **BVM-0005** bracket gussets from `4.0 mm` to `8.0 mm`.\n- Raised gusset crown from `34.05 mm` to `46.05 mm` while clearing PCBA keepout.\n- Print plate weight rises by +4.8 g (still under 50 g per plate).",
            caption: "Mounting bracket BVM-0005 reinforced 8 mm gusset ribs.",
            highlight: "mounting-bracket",
            az: -55.0,
            el: 32.0,
            mark_x: 215.0,
            mark_y: 150.0,
            mark_label: "8 mm gusset",
        },
        ChangeSpec {
            dir_name: "2026-11-18-1420-wider-connector-pocket",
            change_key: "wider-connector-pocket",
            title: "Open connector pocket clearance by +0.30 mm",
            lede: "Relieves the printed PET-GF15 pocket walls on BVM-0005 so BVM-0006 seats cleanly without sanding after print cooling.",
            date: "2026-11-18T14:20:00Z",
            commit: "91ab04d7",
            body: "First-article PET-GF15 brackets shrank ~0.12 mm across the bridged connector pocket, causing a tight hand fit.\n\n- Added `+0.30 mm` clearance to **BVM-0005** pocket aperture.\n- Verified `0.18 mm` nominal static clearance against **BVM-0006** connector block.",
            caption: "Bracket connector pocket opened +0.30 mm for drop-in seating of BVM-0006.",
            highlight: "connector-block",
            az: 35.0,
            el: 28.0,
            mark_x: 265.0,
            mark_y: 168.0,
            mark_label: "+0.30 mm relief",
        },
    ];

    for spec in specs {
        let dir = changes_dir.join(spec.dir_name);
        fs::create_dir_all(&dir)?;

        let entry_md = format!(
            "---\ntitle: {}\nlede: {}\ndate: {}\ncommit: {}\nmodel: bench-valve-module\n---\n\n{}\n",
            spec.title, spec.lede, spec.date, spec.commit, spec.body
        );
        fs::write(dir.join("entry.md"), entry_md)?;

        let (before_scene, after_scene) = build_sample_change_pair(spec.change_key);
        let opts = RenderOptions {
            width: 480,
            height: 360,
            azimuth_deg: spec.az,
            elevation_deg: spec.el,
            show_edges: true,
            highlight_solids: vec![spec.highlight.to_string()],
            ..Default::default()
        };
        let before_png = render_scene_png(&before_scene, &opts)?;
        let after_png = render_scene_png(&after_scene, &opts)?;
        fs::write(dir.join("before.png"), before_png)?;
        fs::write(dir.join("after.png"), after_png)?;

        let views_json = serde_json::json!({
            "views": [
                {
                    "name": "primary",
                    "caption": spec.caption,
                    "before": "before.png",
                    "after": "after.png",
                    "width": 480,
                    "height": 360,
                    "marks": [
                        {
                            "x": spec.mark_x,
                            "y": spec.mark_y,
                            "r": 26,
                            "label": spec.mark_label
                        }
                    ]
                }
            ]
        });
        fs::write(
            dir.join("views.json"),
            serde_json::to_string_pretty(&views_json)?,
        )?;
    }

    Ok(())
}

fn sample_materials_json() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "schema": 1,
        "roots": ["BVM-0001", "BVM-0014"],
        "cost_root": "BVM-0001",
        "materials": [
            {
                "id": "BVM-0001",
                "description": "Bench Valve Module",
                "shortName": "Valve Module",
                "kind": "assembly",
                "aliases": ["valve assembly", "bvm", "bench module"],
                "models": [{ "file": "bench-valve-module" }],
                "documents": [
                    { "title": "Assembly & Bench Guide", "path": "guides/bvm-assembly-guide.pdf", "kind": "guide" }
                ],
                "bom": {
                    "scope": "Complete 2-channel pneumatic & fluid bench valve controller with CNC manifold, printed bracket/gasket, controller PCBA, and proof-tested seals.",
                    "items": [
                        { "material": "BVM-0002", "quantity": 1, "unit": "ea", "bodies": ["manifold-block"] },
                        { "material": "BVM-0003", "quantity": 1, "unit": "ea", "bodies": ["valve-spool"] },
                        { "material": "BVM-0004", "quantity": 4, "unit": "ea", "bodies": ["oring-primary"], "placements": [{ "label": "Primary spool seal groove", "bodies": ["oring-primary"] }] },
                        { "material": "BVM-0005", "quantity": 1, "unit": "ea", "bodies": ["mounting-bracket"] },
                        { "material": "BVM-0006", "quantity": 1, "unit": "ea", "bodies": ["connector-block"], "placements": [{ "label": "Bracket rear connector pocket", "bodies": ["connector-block"] }] },
                        { "material": "BVM-0007", "quantity": 1, "unit": "ea", "bodies": ["controller-pcba"] },
                        { "material": "BVM-0008", "quantity": 1, "unit": "ea", "bodies": ["sensor-cap"] },
                        { "material": "BVM-0009", "quantity": 1, "unit": "ea", "bodies": ["gasket-base"] },
                        { "material": "BVM-0010", "quantity": 4, "unit": "ea", "bodies": ["fastener-m4-1", "fastener-m4-2", "fastener-m4-3", "fastener-m4-4"] },
                        { "material": "BVM-0011", "quantity": 2, "unit": "ea" },
                        { "material": "BVM-0012", "quantity": 1, "unit": "ea" },
                        { "material": "BVM-0013", "quantity": 1, "unit": "ea" }
                    ]
                }
            },
            {
                "id": "BVM-0002",
                "description": "Manifold Block, 6061-T6 Anodized",
                "shortName": "Manifold Block",
                "kind": "manufactured",
                "manufacturer_number": "CNC-BVM-0002-RA",
                "aliases": ["aluminum manifold", "valve body", "6061 block"],
                "models": [{ "file": "manifold-block" }],
                "documents": [
                    { "title": "Manifold Block Engineering Drawing", "path": "drawings/bvm-manifold-drawing.pdf", "kind": "engineering-drawing" }
                ]
            },
            {
                "id": "BVM-0003",
                "description": "Sliding Valve Spool, 316L Stainless",
                "shortName": "Valve Spool",
                "kind": "manufactured",
                "manufacturer_number": "SWL-BVM-0003-RA",
                "aliases": ["stainless spool", "plunger", "316l spool"],
                "models": [{ "file": "valve-spool" }]
            },
            {
                "id": "BVM-0004",
                "description": "Primary FKM O-Ring Dash-012 (75A)",
                "shortName": "FKM O-Ring",
                "kind": "purchased",
                "manufacturer_number": "9464K16",
                "aliases": ["viton o-ring", "dash-012", "spool seal", "oring"],
                "models": [{ "file": "oring-primary" }]
            },
            {
                "id": "BVM-0005",
                "description": "Mounting Bracket, PET-GF15",
                "shortName": "Mounting Bracket",
                "kind": "manufactured",
                "aliases": ["printed bracket", "pet-gf bracket", "l-bracket"],
                "models": [{ "file": "mounting-bracket" }]
            },
            {
                "id": "BVM-0006",
                "description": "4-Pole Lever Connector Block",
                "shortName": "Connector Block",
                "kind": "purchased",
                "manufacturer_number": "WAGO-221-414",
                "aliases": ["lever terminal", "orange connector", "wire block"],
                "models": [{ "file": "connector-block" }]
            },
            {
                "id": "BVM-0007",
                "description": "Valve Controller PCBA Rev B",
                "shortName": "Controller PCBA",
                "kind": "purchased",
                "manufacturer_number": "JLC-BVM-CTRL-B",
                "aliases": ["control board", "main pcb", "esp32 driver"],
                "models": [{ "file": "controller-pcba" }]
            },
            {
                "id": "BVM-0008",
                "description": "Sensor Cap, PET-GF15 Matte White",
                "shortName": "Sensor Cap",
                "kind": "manufactured",
                "aliases": ["top cap", "pcba cover", "white cover"],
                "models": [{ "file": "sensor-cap" }]
            },
            {
                "id": "BVM-0009",
                "description": "Base Vibration Gasket, TPU 90A",
                "shortName": "Base Gasket",
                "kind": "manufactured",
                "aliases": ["tpu pad", "vibration isolator", "rubber base"],
                "models": [{ "file": "gasket-base" }]
            },
            {
                "id": "BVM-0010",
                "description": "M4x16 Socket Head Cap Screw, 304 SS",
                "shortName": "M4x16 SHCS",
                "kind": "purchased",
                "manufacturer_number": "91292A118",
                "aliases": ["m4 bolt", "cap screw", "manifold fastener"],
                "models": [{ "file": "fastener-m4" }]
            },
            {
                "id": "BVM-0011",
                "description": "1/4\" Push-to-Connect Bulkhead Fitting",
                "shortName": "1/4\" Bulkhead",
                "kind": "purchased",
                "manufacturer_number": "PP1208E",
                "aliases": ["ptc bulkhead", "john guest bulkhead", "air fitting"]
            },
            {
                "id": "BVM-0012",
                "description": "Pressure Transducer 0-150 PSI, 1/8\" NPT",
                "shortName": "Pressure Sensor",
                "kind": "purchased",
                "manufacturer_number": "PT-150-NPT8",
                "aliases": ["pressure gauge", "analog transducer", "150 psi sensor"]
            },
            {
                "id": "BVM-0013",
                "description": "24 V DC Power & Signal Harness",
                "shortName": "Main Harness",
                "kind": "purchased",
                "manufacturer_number": "HARN-BVM-24V",
                "aliases": ["wiring loom", "power cable", "solenoid harness"]
            },
            {
                "id": "BVM-0014",
                "description": "Spool Bore Alignment Jig",
                "shortName": "Alignment Jig",
                "kind": "tooling",
                "aliases": ["assembly sleeve", "o-ring guide", "bench fixture"],
                "relations": [
                    { "material": "BVM-0002", "kind": "tool-for", "note": "Protects Dash-012 O-rings during spool insertion into BVM-0002." }
                ]
            }
        ]
    }))
    .unwrap()
}

fn sample_bom_md() -> &'static str {
    r#"# Bill of Materials — Bench Valve Module (BVM-0001)

## 1. Machined Metal Parts

| Part | Notes | Qty | Unit $ | Line $ |
|---|---|---:|---:|---:|
| CNC Shop 6061-T6 Anodized Manifold Block | 3-axis milled + honed D18.22 H7 bore | 1 | $54.00 | $54.00 <!--@cut-parts--><!--parts BVM-0002--> |
| Swiss Lathe 316L Sliding Valve Spool | Precision turned, 4x O-ring grooves | 1 | $24.50 | $24.50 <!--@cut-parts--><!--parts BVM-0003--> |

## 2. Electronics & Sensors

| Part | Notes | Qty | Unit $ | Line $ |
|---|---|---:|---:|---:|
| JLCPCB Valve Controller PCBA Rev B | 4-layer ENIG SMT assembled controller | 1 | $34.50 | $34.50 <!--@electronics--><!--parts BVM-0007--> |
| Pressure Transducer 0-150 PSI, 1/8" NPT | 0.5-4.5 V ratiometric stainless sensor | 1 | $22.00 | $22.00 <!--@sensors--><!--parts BVM-0012--> |
| 4-Pole Lever Connector Block (WAGO-221-414) | Tool-free 24 V power & solenoid junction | 1 | $6.80 | $6.80 <!--@wiring--><!--parts BVM-0006--> |
| 24 V DC Power & Signal Harness | Pre-crimped silicone loom with ferrules | 1 | $14.50 | $14.50 <!--@wiring--><!--parts BVM-0013--> |

## 3. Plumbing, Seals & Fasteners

| Part | Notes | Qty | Unit $ | Line $ |
|---|---|---:|---:|---:|
| Primary FKM O-Ring Dash-012 (75A) (25-pk) | McMaster 9464K16 Viton seals | 4 | $0.80 | $3.20 <!--@plumbing--><!--parts BVM-0004--> |
| 1/4" Push-to-Connect Bulkhead Fitting (10-pk) | John Guest PP1208E black PP | 2 | $6.20 | $12.40 <!--@plumbing--><!--parts BVM-0011--> |
| M4x16 Socket Head Cap Screw, 304 SS (50-pk) | DIN 912 stainless mounting screws | 4 | $0.40 | $1.60 <!--@fasteners--><!--parts BVM-0010--> |

## 7. FDM Printed Parts

| Part | Qty | Material | Mass (kg) | $ |
|---|---:|---|---:|---:|
| Mounting Bracket (PET-GF15) | 1 | PET-GF | 0.0462 | $4.60 <!--@printed--><!--parts BVM-0005--> |
| Sensor Cap (PET-GF15 Matte White) | 1 | PET-GF | 0.0320 | $3.90 <!--@printed--><!--parts BVM-0008--> |
| Base Vibration Gasket (TPU 90A) | 1 | Bambu TPU 90A | 0.0118 | $2.40 <!--@printed--><!--parts BVM-0009--> |
| **Printed parts total** | | | **0.0900** | **$10.90** |
"#
}

fn sample_labor_md() -> &'static str {
    r#"# Labor — Bench Valve Module (BVM-0001)

Costed at [$100](LABOR_RATE) per hour across a standard batch of [10](BATCH_SIZE) units.

## 1. Machining & Bore Prep

| Operation | Procedure | Notes | Run | Minutes |
|---|---|---|---|---:|
| Flush manifold galleries & verify bore finish | BVM-001 §3.1 | IPA flush + optical bore check | | 4 <!--parts BVM-0002--> |
| Lubricate O-rings & seat spool with alignment jig | BVM-001 §3.2 | 4x Dash-012 FKM seals | | 6 <!--parts BVM-0003 BVM-0004--> |
| **Machining & Bore Prep** | | | | **10** |

## 2. Mechanical Assembly

| Operation | Procedure | Notes | Run | Minutes |
|---|---|---|---|---:|
| Mount PET-GF bracket & TPU base gasket | BVM-001 §3.4 | Torque 4x M4x16 to 2.2 N-m | | 6 <!--parts BVM-0005 BVM-0009 BVM-0010--> |
| Install 1/4" bulkheads & pressure transducer | BVM-001 §3.5 | 2.5 wraps PTFE tape | | 6 <!--parts BVM-0011 BVM-0012--> |
| Fit white sensor cap over PCBA standoffs | BVM-001 §4.4 | Verify 3.2 mm cap clearance | | 6 <!--parts BVM-0008--> |
| **Mechanical Assembly** | | | | **18** |

## 3. Electronics & Wiring

| Operation | Procedure | Notes | Run | Minutes |
|---|---|---|---|---:|
| Mount Controller PCBA & check USB alignment | BVM-001 §4.1 | 4x brass standoffs | | 5 <!--parts BVM-0007--> |
| Seat lever connector & terminate 24 V harness | BVM-001 §4.2 | Tug-test all 4 poles | | 7 <!--parts BVM-0006 BVM-0013--> |
| **Electronics & Wiring** | | | | **12** |

## 4. Pressure Proof & Acceptance

| Operation | Procedure | Notes | Run | Minutes |
|---|---|---|---|---:|
| 120 PSI pressure hold & 20-cycle actuation test | BVM-001 §5 | Max drop 0.5 PSI over 10 min | | 8 <!--parts BVM-0001--> |
| **Pressure Proof & Acceptance** | | | | **8** |
"#
}

fn sample_machine_time_md() -> &'static str {
    r#"# Machine Time — Bench Valve Module (BVM-0001)

## 1. Printing

[1](MT_PRINTERS) × Bambu Lab X1C/H2C printer.

| Group | Parts | Rate | Mass | Hours |
|---|---|---|---:|---:|
| Mounting Bracket & Sensor Cap (PET-GF15) | Plate 1 (48 layers, 0.24 mm) | 30.0 h/kg | 0.0782 kg | 2.3 |
| Base Vibration Gasket (TPU 90A) | Plate 2 (16 layers, 0.20 mm) | 48.0 h/kg | 0.0118 kg | 0.6 |
| **Subtotal** | | | **0.090 kg** | **[2.9](MT_H_PRINT)** |

Wall clock: [2.9](MT_H_PRINT_WALL) hours (~[1960](MT_UNITS_YEAR) units/year at 65% duty; [0.5](MT_DAYS_TURN) days turnaround).

## 3. Soaking and holding

| Process | Machine | Notes | Hours |
|---|---|---|---:|
| 120 PSI proof pressure hold | Bench test rig | 10-minute decay watch | 0.2 |
"#
}

fn sample_purchases_md() -> &'static str {
    r#"# Purchases — Bench Valve Module (BVM-0001)

| Category | Total |
|---|---:|
| Parts, tools, equipment, supplies & infrastructure | [$3,210.00](LEDGER_ACQUIRED_HW) |
| Engineering services | [$1,450.00](LEDGER_LABOR) |
| Open procurement | [$190.00](LEDGER_ON_ORDER) |
| Items not received | [$0.00](LEDGER_MISSING) |
| **Grand Total** | **[$4,850.00](LEDGER_GRAND_TOTAL)** |
"#
}

fn sample_stock_json() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "schema": 3,
        "opening": {
            "asOf": "2026-12-01",
            "note": "Bench Valve Module sample inventory: Unit 1 is 100% covered; Unit 2 is short on Dash-012 FKM O-rings (5 on hand, 8 needed) and Valve Controller PCBAs (1 on hand, 2 needed)."
        },
        "printing": {
            "faucet": [],
            "colors": { "BVM-0008": "white" },
            "mixes": {}
        },
        "kits": {},
        "resources": [
            { "id": "bvm-manifold", "name": "CNC Shop 6061-T6 Anodized Manifold Block", "materials": ["BVM-0002"], "unit": "ea", "onHand": 3, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01", "note": "3 anodized blocks from first CNC lot." },
            { "id": "bvm-spool", "name": "Swiss Lathe 316L Sliding Valve Spool", "materials": ["BVM-0003"], "unit": "ea", "onHand": 4, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01", "note": "4 precision-turned spools inspected." },
            { "id": "bvm-oring-012", "name": "Primary FKM O-Ring Dash-012 (75A)", "materials": ["BVM-0004"], "unit": "ea", "onHand": 5, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01", "note": "5 left in tray — covers Unit 1 (4 ea), short 3 for Unit 2." },
            { "id": "bvm-connector", "name": "4-Pole Lever Connector Block (WAGO-221-414)", "materials": ["BVM-0006"], "unit": "ea", "onHand": 4, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01" },
            { "id": "bvm-pcba", "name": "JLCPCB Valve Controller PCBA Rev B", "materials": ["BVM-0007"], "unit": "ea", "onHand": 1, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01", "note": "1 tested Rev B board on hand — order 5-pc JLCPCB lot for Unit 2+." },
            { "id": "bvm-screw-m4", "name": "M4x16 Socket Head Cap Screw, 304 SS", "materials": ["BVM-0010"], "unit": "ea", "onHand": 32, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01" },
            { "id": "bvm-bulkhead", "name": "1/4\" Push-to-Connect Bulkhead Fitting", "materials": ["BVM-0011"], "unit": "ea", "onHand": 6, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01" },
            { "id": "bvm-transducer", "name": "Pressure Transducer 0-150 PSI, 1/8\" NPT", "materials": ["BVM-0012"], "unit": "ea", "onHand": 3, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01" },
            { "id": "bvm-harness", "name": "24 V DC Power & Signal Harness", "materials": ["BVM-0013"], "unit": "ea", "onHand": 3, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01" },
            { "id": "petgf-black", "name": "Polymaker Fiberon PET-GF15, Black (1 kg)", "unit": "kg", "onHand": 0.65, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01", "planning": { "materialAllowance": 0.15 } },
            { "id": "petgf-white", "name": "Polymaker Fiberon PET-GF15, Matte White (1 kg)", "unit": "kg", "onHand": 0.45, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01", "planning": { "materialAllowance": 0.15 } },
            { "id": "tpu90a-black", "name": "Bambu Lab TPU 90A, Black (1 kg)", "unit": "kg", "onHand": 0.25, "incoming": 0, "reserved": 0, "estimated": false, "asOf": "2026-12-01", "planning": { "materialAllowance": 0.15 } }
        ],
        "events": []
    }))
    .unwrap()
}

fn sample_batch_forecast_json() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "schemaVersion": 2,
        "checkedAt": "2026-12-01",
        "taxRate": 0.0725,
        "suppliers": [
            { "id": "mcmaster", "name": "McMaster-Carr", "shippingCents": { "5": 1100, "10": 1400, "20": 1800 } },
            { "id": "jlcpcb", "name": "JLCPCB", "shippingCents": { "5": 2400, "10": 2400, "20": 3200 } },
            { "id": "cnc", "name": "Local CNC Shop", "shippingCents": { "5": 0, "10": 0, "20": 0 } },
            { "id": "bambu", "name": "Bambu Lab", "shippingCents": { "5": 1000, "10": 0, "20": 0 } }
        ],
        "items": [
            {
                "id": "bvm-oring-012",
                "stock": "bvm-oring-012",
                "name": "Primary FKM O-Ring Dash-012 (75A)",
                "supplier": "mcmaster",
                "category": "plumbing",
                "options": [
                    { "label": "25-pack", "quantity": 25, "priceCents": 1850 },
                    { "label": "100-pack", "quantity": 100, "priceCents": 5900 }
                ]
            },
            {
                "id": "bvm-pcba",
                "stock": "bvm-pcba",
                "name": "Valve Controller PCBA Rev B",
                "supplier": "jlcpcb",
                "category": "electronics",
                "options": [
                    { "label": "5-board SMT lot", "quantity": 5, "priceCents": 18500 },
                    { "label": "10-board SMT lot", "quantity": 10, "priceCents": 34500 }
                ]
            },
            {
                "id": "bvm-manifold",
                "stock": "bvm-manifold",
                "name": "Manifold Block, 6061-T6 Anodized",
                "supplier": "cnc",
                "category": "cut-parts",
                "options": [
                    { "label": "Single CNC", "quantity": 1, "priceCents": 6200, "tiers": [{ "minimum": 5, "priceCents": 5400 }, { "minimum": 10, "priceCents": 4800 }] }
                ]
            },
            {
                "id": "bvm-spool",
                "stock": "bvm-spool",
                "name": "Sliding Valve Spool, 316L Stainless",
                "supplier": "cnc",
                "category": "cut-parts",
                "options": [
                    { "label": "5-piece Swiss lot", "quantity": 5, "priceCents": 12250 }
                ]
            },
            {
                "id": "bvm-connector",
                "stock": "bvm-connector",
                "name": "4-Pole Lever Connector Block",
                "supplier": "mcmaster",
                "category": "wiring",
                "options": [
                    { "label": "10-pack", "quantity": 10, "priceCents": 6800 }
                ]
            },
            {
                "id": "bvm-bulkhead",
                "stock": "bvm-bulkhead",
                "name": "1/4\" Push-to-Connect Bulkhead Fitting",
                "supplier": "mcmaster",
                "category": "plumbing",
                "options": [
                    { "label": "10-pack", "quantity": 10, "priceCents": 6200 }
                ]
            },
            {
                "id": "bvm-transducer",
                "stock": "bvm-transducer",
                "name": "Pressure Transducer 0-150 PSI",
                "supplier": "mcmaster",
                "category": "sensors",
                "options": [
                    { "label": "Single unit", "quantity": 1, "priceCents": 2200 }
                ]
            },
            {
                "id": "bvm-harness",
                "stock": "bvm-harness",
                "name": "24 V DC Power & Signal Harness",
                "supplier": "mcmaster",
                "category": "wiring",
                "options": [
                    { "label": "5-harness bundle", "quantity": 5, "priceCents": 7250 }
                ]
            },
            {
                "id": "bvm-screw-m4",
                "stock": "bvm-screw-m4",
                "name": "M4x16 Socket Head Cap Screw, 304 SS",
                "supplier": "mcmaster",
                "category": "fasteners",
                "options": [
                    { "label": "50-pack", "quantity": 50, "priceCents": 1850 }
                ]
            },
            {
                "id": "petgf-black",
                "stock": "petgf-black",
                "name": "Polymaker Fiberon PET-GF15, Black",
                "supplier": "bambu",
                "category": "printed",
                "options": [
                    { "label": "1 kg spool", "quantity": 1.0, "priceCents": 3499 }
                ]
            }
        ]
    }))
    .unwrap()
}

fn sample_fitted_clearances_json() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "fits": [
            {
                "id": "bvm-fit-spool-manifold",
                "title": "Spool-to-Manifold sliding bore",
                "host_material": "BVM-0002",
                "mate_material": "BVM-0003",
                "host_name": "Manifold Block, 6061-T6 Anodized",
                "mate_name": "Sliding Valve Spool, 316L Stainless",
                "motion": "sliding",
                "recommended_allowance_mm": 0.25,
                "measured_gap_mm": 0.22,
                "status": "pass",
                "model_key": "bench-valve-module",
                "host_solid": "manifold-block",
                "mate_solid": "valve-spool",
                "dimensions": [
                    {
                        "label": "Radial spool clearance",
                        "reference": "D18.22 H7 bore vs D17.78 spool",
                        "nominal_mm": 18.0,
                        "chosen_mm": 18.22,
                        "clearance_mm": 0.22,
                        "recommended_mm": 0.25,
                        "supported": false,
                        "faces": 2
                    }
                ],
                "note": "Honed Ra 0.8 um bore with 0.22 mm radial slip; Dash-012 FKM O-rings provide 14% radial squeeze.",
                "source_kind": "clearance"
            },
            {
                "id": "bvm-fit-connector-bracket",
                "title": "Connector-to-Bracket pocket seat",
                "host_material": "BVM-0005",
                "mate_material": "BVM-0006",
                "host_name": "Mounting Bracket, PET-GF15",
                "mate_name": "4-Pole Lever Connector Block",
                "motion": "static",
                "recommended_allowance_mm": 0.15,
                "measured_gap_mm": 0.18,
                "status": "pass",
                "model_key": "bench-valve-module",
                "host_solid": "mounting-bracket",
                "mate_solid": "connector-block",
                "dimensions": [
                    {
                        "label": "Pocket cheek clearance",
                        "reference": "PET-GF15 printed pocket vs housing",
                        "nominal_mm": 18.6,
                        "chosen_mm": 18.96,
                        "clearance_mm": 0.18,
                        "recommended_mm": 0.15,
                        "supported": false,
                        "faces": 2
                    }
                ],
                "note": "Drop-in hand seat verified after +0.30 mm pocket relief change.",
                "source_kind": "clearance"
            },
            {
                "id": "bvm-fit-cap-pcba",
                "title": "Sensor Cap to Controller PCBA clearance",
                "host_material": "BVM-0008",
                "mate_material": "BVM-0007",
                "host_name": "Sensor Cap, PET-GF15 Matte White",
                "mate_name": "Valve Controller PCBA Rev B",
                "motion": "static",
                "recommended_allowance_mm": 0.15,
                "measured_gap_mm": 0.35,
                "status": "pass",
                "model_key": "bench-valve-module",
                "host_solid": "sensor-cap",
                "mate_solid": "controller-pcba",
                "dimensions": [
                    {
                        "label": "Component keepout clearance",
                        "reference": "Cap inner lip vs PCBA perimeter",
                        "nominal_mm": 0.0,
                        "chosen_mm": 0.35,
                        "clearance_mm": 0.35,
                        "recommended_mm": 0.15,
                        "supported": true,
                        "faces": 1
                    }
                ],
                "note": "Clears electrolytic capacitors and USB-C receptacle with 0.35 mm perimeter margin.",
                "source_kind": "clearance"
            }
        ]
    }))
    .unwrap()
}
