//! FFF 3D-print filament/time/cost estimator and live BOM/stock/remnant overlay.

use std::collections::BTreeMap;
use std::io::Write as _;

use bomcad_ledger::inventory_service::{enforce_read, list_all_master, resolve_company_code};
use bomcad_ledger::{RemnantLedger, RemnantStatus, StockBucket, StockLedger};
use bomcad_master::{BomRecord, ItemRecord};
use bomcad_platform_db::TenantDb;
use bomcad_print::PrintFile;
use bomcad_query::{DisplayUnits, StockAllowances, analyze_scene};
use bomcad_scene::Scene;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    CadCaller, CadOutcome, CadServiceError, CadServiceResult, SceneOrPath, load_scene_from_bytes,
    read_tenant_file_bytes, resolve_scene_with_file_id,
};

const DEFAULT_FFF_MACHINE_RATE_PER_HR: f64 = 2.50;

#[derive(Debug, Deserialize)]
pub struct CadPrintRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    pub cad_path: Option<String>,
    #[serde(default)]
    pub gcode: Option<String>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub nozzle_mm: Option<f64>,
    #[serde(default)]
    pub layer_height_mm: Option<f64>,
    #[serde(default)]
    pub infill_pct: Option<f64>,
    #[serde(default, alias = "filament_usd_per_kg", alias = "cost_per_kg")]
    pub filament_cost_per_kg: Option<f64>,
    #[serde(default, alias = "machine_cost_per_hr", alias = "machine_rate_hr")]
    pub machine_rate_per_hr: Option<f64>,
    #[serde(default, alias = "batch_size", alias = "bed_qty")]
    pub parts_per_bed: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MaterialsOverlayQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
}

pub struct PrintCostBreakdown {
    pub filament_grams: f64,
    pub print_time_minutes: f64,
    pub print_time_hours: f64,
    pub parts_per_bed: u32,
    pub bed_total_minutes: f64,
    pub filament_cost_per_kg: f64,
    pub machine_rate_per_hr: f64,
    pub material_cost_cents: i64,
    pub machine_cost_cents: i64,
    pub estimated_unit_cost_cents: i64,
}

pub fn format_usd_cents(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

pub fn compute_print_cost_breakdown(
    raw_filament_grams: f64,
    raw_print_time_secs: f64,
    raw_cost_per_kg: f64,
    raw_machine_rate_hr: f64,
    raw_parts_per_bed: u32,
) -> PrintCostBreakdown {
    let safe_grams = if raw_filament_grams.is_finite() {
        raw_filament_grams.max(0.0)
    } else {
        0.0
    };
    let safe_secs = if raw_print_time_secs.is_finite() {
        raw_print_time_secs.max(0.0)
    } else {
        0.0
    };
    let filament_grams = (safe_grams * 100.0).round() / 100.0;
    let print_time_minutes = ((safe_secs / 60.0) * 10.0).round() / 10.0;
    let print_time_hours = ((print_time_minutes / 60.0) * 100.0).round() / 100.0;
    let parts_per_bed = raw_parts_per_bed.clamp(1, 500);
    let bed_total_minutes = if parts_per_bed <= 1 {
        print_time_minutes
    } else {
        ((print_time_minutes * (parts_per_bed as f64) * 0.94) * 10.0).round() / 10.0
    };

    let filament_cost_per_kg = (raw_cost_per_kg.max(0.0) * 100.0).round() / 100.0;
    let machine_rate_per_hr = (raw_machine_rate_hr.max(0.0) * 100.0).round() / 100.0;

    let material_cost_cents =
        ((filament_grams / 1000.0) * filament_cost_per_kg * 100.0).round() as i64;
    let machine_cost_cents =
        ((print_time_minutes / 60.0) * machine_rate_per_hr * 100.0).round() as i64;
    let estimated_unit_cost_cents = material_cost_cents + machine_cost_cents;

    PrintCostBreakdown {
        filament_grams,
        print_time_minutes,
        print_time_hours,
        parts_per_bed,
        bed_total_minutes,
        filament_cost_per_kg,
        machine_rate_per_hr,
        material_cost_cents,
        machine_cost_cents,
        estimated_unit_cost_cents,
    }
}

struct FilamentSpec {
    material: &'static str,
    density_g_cm3: f64,
    default_cost_per_kg: f64,
    default_print_speed_mm_s: f64,
    bed_temp_c: u16,
    nozzle_temp_c: u16,
}

fn filament_spec_for(raw: Option<&str>) -> FilamentSpec {
    match raw
        .map(str::trim)
        .unwrap_or("PETG")
        .to_ascii_uppercase()
        .as_str()
    {
        "ASA" => FilamentSpec {
            material: "ASA",
            density_g_cm3: 1.07,
            default_cost_per_kg: 34.0,
            default_print_speed_mm_s: 120.0,
            bed_temp_c: 100,
            nozzle_temp_c: 260,
        },
        "PLA" | "PLA+" => FilamentSpec {
            material: "PLA",
            density_g_cm3: 1.24,
            default_cost_per_kg: 24.0,
            default_print_speed_mm_s: 160.0,
            bed_temp_c: 60,
            nozzle_temp_c: 215,
        },
        "PA12-CF" | "PA12CF" | "PA-CF" | "NYLON-CF" => FilamentSpec {
            material: "PA12-CF",
            density_g_cm3: 1.18,
            default_cost_per_kg: 95.0,
            default_print_speed_mm_s: 80.0,
            bed_temp_c: 100,
            nozzle_temp_c: 290,
        },
        "ABS" => FilamentSpec {
            material: "ABS",
            density_g_cm3: 1.04,
            default_cost_per_kg: 28.0,
            default_print_speed_mm_s: 130.0,
            bed_temp_c: 100,
            nozzle_temp_c: 255,
        },
        "TPU" => FilamentSpec {
            material: "TPU",
            density_g_cm3: 1.21,
            default_cost_per_kg: 42.0,
            default_print_speed_mm_s: 45.0,
            bed_temp_c: 50,
            nozzle_temp_c: 230,
        },
        _ => FilamentSpec {
            material: "PETG",
            density_g_cm3: 1.27,
            default_cost_per_kg: 28.0,
            default_print_speed_mm_s: 125.0,
            bed_temp_c: 80,
            nozzle_temp_c: 245,
        },
    }
}

fn scene_aabb_mm(scene: &Scene) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for s in &scene.solids {
        for p in &s.positions {
            for i in 0..3 {
                let v = p[i] as f64;
                if v < lo[i] {
                    lo[i] = v;
                }
                if v > hi[i] {
                    hi[i] = v;
                }
            }
        }
    }
    if !lo[0].is_finite() {
        return ([0.0; 3], [0.0; 3]);
    }
    (lo, hi)
}

/// Estimates FFF 3D-printing filament usage, build time, and cent-exact unit cost
/// from sliced `.gcode`/`.gcode.3mf` toolpaths or 3D mesh scenes.
pub fn estimate_print(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: CadPrintRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_read(lc, &company)?;

    let spec = filament_spec_for(req.material.as_deref());
    let nozzle_mm = req
        .nozzle_mm
        .filter(|v| v.is_finite())
        .unwrap_or(0.4)
        .clamp(0.15, 1.2);
    let layer_height_mm = req
        .layer_height_mm
        .filter(|v| v.is_finite())
        .unwrap_or(0.2)
        .clamp(0.05, nozzle_mm * 0.85);
    let infill_pct = req
        .infill_pct
        .filter(|v| v.is_finite())
        .unwrap_or(25.0)
        .clamp(5.0, 100.0);
    let cost_per_kg = req
        .filament_cost_per_kg
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(spec.default_cost_per_kg);
    let machine_rate_hr = req
        .machine_rate_per_hr
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_FFF_MACHINE_RATE_PER_HR);
    let parts_per_bed = req.parts_per_bed.unwrap_or(1).clamp(1, 500);

    if let Some(raw_gcode) = req.gcode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mut tmp = tempfile::Builder::new()
            .prefix("bomcad-print-")
            .suffix(".gcode")
            .tempfile()
            .map_err(|e| CadServiceError::Internal(format!("temp gcode error: {e}")))?;
        tmp.write_all(raw_gcode.as_bytes())
            .map_err(|e| CadServiceError::Internal(format!("writing temp gcode: {e}")))?;
        let pf = PrintFile::open(tmp.path())
            .map_err(|e| CadServiceError::Validation(format!("invalid gcode print file: {e}")))?;
        let tp = pf.read(1).map_err(|e| {
            CadServiceError::Validation(format!("parsing gcode toolpath failed: {e}"))
        })?;
        let total_grams: f64 = tp.summary.filament.iter().map(|f| f.grams).sum();
        let total_meters: f64 = tp.summary.filament.iter().map(|f| f.metres).sum();
        let cost = compute_print_cost_breakdown(
            total_grams,
            tp.summary.seconds,
            cost_per_kg,
            machine_rate_hr,
            parts_per_bed,
        );
        return Ok(CadOutcome::ok(json!({
            "company": company.as_str(),
            "source": "gcode",
            "material": spec.material,
            "nozzle_mm": nozzle_mm,
            "layer_height_mm": layer_height_mm,
            "layer_count": tp.layers.len(),
            "parts_per_bed": cost.parts_per_bed,
            "filament_grams": cost.filament_grams,
            "filament_meters": (total_meters * 100.0).round() / 100.0,
            "print_time_minutes": cost.print_time_minutes,
            "print_time_hours": cost.print_time_hours,
            "bed_total_minutes": cost.bed_total_minutes,
            "filament_cost_per_kg": cost.filament_cost_per_kg,
            "machine_rate_per_hr": cost.machine_rate_per_hr,
            "material_cost": format_usd_cents(cost.material_cost_cents),
            "machine_cost": format_usd_cents(cost.machine_cost_cents),
            "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
            "bed_temp_c": spec.bed_temp_c,
            "nozzle_temp_c": spec.nozzle_temp_c,
        })));
    }

    if let Some(fid) = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (meta, bytes) = read_tenant_file_bytes(caller.host_roots, db, &company, fid)?;
        let lower = meta.filename.to_ascii_lowercase();
        if lower.ends_with(".gcode") || lower.ends_with(".gcode.3mf") {
            let suffix = if lower.ends_with(".gcode.3mf") {
                ".gcode.3mf"
            } else {
                ".gcode"
            };
            let mut tmp = tempfile::Builder::new()
                .prefix("bomcad-print-")
                .suffix(suffix)
                .tempfile()
                .map_err(|e| CadServiceError::Internal(format!("temp print file error: {e}")))?;
            tmp.write_all(&bytes)
                .map_err(|e| CadServiceError::Internal(format!("writing temp print file: {e}")))?;
            let pf = PrintFile::open(tmp.path())
                .map_err(|e| CadServiceError::Validation(format!("invalid print file: {e}")))?;
            let tp = pf.read(1).map_err(|e| {
                CadServiceError::Validation(format!("parsing print toolpath failed: {e}"))
            })?;
            let total_grams: f64 = tp.summary.filament.iter().map(|f| f.grams).sum();
            let total_meters: f64 = tp.summary.filament.iter().map(|f| f.metres).sum();
            let cost = compute_print_cost_breakdown(
                total_grams,
                tp.summary.seconds,
                cost_per_kg,
                machine_rate_hr,
                parts_per_bed,
            );
            return Ok(CadOutcome::ok(json!({
                "company": company.as_str(),
                "file_id": fid,
                "source": "sliced_file",
                "material": spec.material,
                "nozzle_mm": nozzle_mm,
                "layer_height_mm": layer_height_mm,
                "layer_count": tp.layers.len(),
                "parts_per_bed": cost.parts_per_bed,
                "filament_grams": cost.filament_grams,
                "filament_meters": (total_meters * 100.0).round() / 100.0,
                "print_time_minutes": cost.print_time_minutes,
                "print_time_hours": cost.print_time_hours,
                "bed_total_minutes": cost.bed_total_minutes,
                "filament_cost_per_kg": cost.filament_cost_per_kg,
                "machine_rate_per_hr": cost.machine_rate_per_hr,
                "material_cost": format_usd_cents(cost.material_cost_cents),
                "machine_cost": format_usd_cents(cost.machine_cost_cents),
                "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
                "bed_temp_c": spec.bed_temp_c,
                "nozzle_temp_c": spec.nozzle_temp_c,
            })));
        }
    }

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        caller.host_roots,
        db,
        &company,
        req.file_id.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;
    let cnc = analyze_scene(&scene, DisplayUnits::Mm, &StockAllowances::default());
    let (lo, hi) = scene_aabb_mm(&scene);
    let size_x_mm = (hi[0] - lo[0]).max(0.0);
    let size_y_mm = (hi[1] - lo[1]).max(0.0);
    let size_z_mm = (hi[2] - lo[2]).max(0.0);

    let solid_vol_mm3 = cnc.total_volume_mm3.max(0.0);
    let surf_area_mm2 = cnc.total_surface_area_mm2.max(0.0);
    let shell_thickness_mm = nozzle_mm * 3.0;
    let shell_vol_mm3 = (surf_area_mm2 * shell_thickness_mm).min(solid_vol_mm3);
    let core_vol_mm3 = (solid_vol_mm3 - shell_vol_mm3).max(0.0);
    let extruded_vol_mm3 = (shell_vol_mm3 + core_vol_mm3 * (infill_pct / 100.0)) * 1.06;
    let extruded_vol_cm3 = extruded_vol_mm3 / 1000.0;
    let filament_grams = extruded_vol_cm3 * spec.density_g_cm3;
    let filament_meters =
        (extruded_vol_mm3 / (std::f64::consts::PI * 0.875_f64 * 0.875_f64)) / 1000.0;

    let layer_count = if size_z_mm > 0.0 {
        (size_z_mm / layer_height_mm).ceil() as u32
    } else {
        1
    };
    let max_flow_mm3_s = 15.0 * (nozzle_mm / 0.4).powi(2);
    let line_width_mm = nozzle_mm * 1.12;
    let nominal_flow_mm3_s = (line_width_mm * layer_height_mm * spec.default_print_speed_mm_s)
        .min(max_flow_mm3_s)
        .max(1.0);
    let extrusion_secs = extruded_vol_mm3 / nominal_flow_mm3_s;
    let print_time_secs = extrusion_secs * 1.45 + (layer_count as f64) * 1.2 + 360.0;
    let cost = compute_print_cost_breakdown(
        filament_grams,
        print_time_secs,
        cost_per_kg,
        machine_rate_hr,
        parts_per_bed,
    );

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "file_id": req.file_id,
        "source": "mesh_estimate",
        "solid_count": cnc.solid_count,
        "material": spec.material,
        "density_g_cm3": spec.density_g_cm3,
        "nozzle_mm": nozzle_mm,
        "layer_height_mm": layer_height_mm,
        "infill_pct": infill_pct,
        "parts_per_bed": cost.parts_per_bed,
        "bounding_box_mm": {
            "x": (size_x_mm * 100.0).round() / 100.0,
            "y": (size_y_mm * 100.0).round() / 100.0,
            "z": (size_z_mm * 100.0).round() / 100.0,
        },
        "solid_volume_cm3": (solid_vol_mm3 / 1000.0 * 100.0).round() / 100.0,
        "extruded_volume_cm3": (extruded_vol_cm3 * 100.0).round() / 100.0,
        "layer_count": layer_count,
        "filament_grams": cost.filament_grams,
        "filament_meters": (filament_meters * 100.0).round() / 100.0,
        "print_time_minutes": cost.print_time_minutes,
        "print_time_hours": cost.print_time_hours,
        "bed_total_minutes": cost.bed_total_minutes,
        "filament_cost_per_kg": cost.filament_cost_per_kg,
        "machine_rate_per_hr": cost.machine_rate_per_hr,
        "material_cost": format_usd_cents(cost.material_cost_cents),
        "machine_cost": format_usd_cents(cost.machine_cost_cents),
        "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
        "bed_temp_c": spec.bed_temp_c,
        "nozzle_temp_c": spec.nozzle_temp_c,
    })))
}

/// Overlays live unrestricted `StockLedger` balances and available bar-stock remnants
/// onto `MasterStore` items, BOM components, and optional 3D model solid names.
pub fn get_materials_stock_overlay(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    query: &MaterialsOverlayQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let items = list_all_master::<ItemRecord>(db, &company)?;
    let boms = list_all_master::<BomRecord>(db, &company)?;
    let stock_ledger = StockLedger::project(db, &company)?;
    let remnant_ledger = RemnantLedger::project_from_store(db, &company)?;

    let mut unrestricted_qty: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut unrestricted_val: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut excluded_quarantine_qty: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut excluded_project_q_qty: BTreeMap<String, Decimal> = BTreeMap::new();

    for pos in stock_ledger.positions() {
        if !caller
            .actor
            .can_access_scope(&pos.key.company, Some(&pos.key.plant))
        {
            continue;
        }
        let pid = pos.key.part_id.as_str().to_string();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                *unrestricted_qty.entry(pid.clone()).or_insert(Decimal::ZERO) += pos.available();
                *unrestricted_val.entry(pid).or_insert(Decimal::ZERO) += pos.total_value();
            }
            StockBucket::Quarantine | StockBucket::Blocked => {
                *excluded_quarantine_qty.entry(pid).or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::ProjectQStock(_) => {
                *excluded_project_q_qty.entry(pid).or_insert(Decimal::ZERO) += pos.on_hand;
            }
            _ => {}
        }
    }

    let mut remnants_by_part: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut active_remnants = Vec::new();
    for rem in remnant_ledger.all() {
        if !caller
            .actor
            .can_access_scope(&rem.company, Some(&rem.plant))
        {
            continue;
        }
        if rem.status != RemnantStatus::Available {
            continue;
        }
        let rj = json!({
            "remnant_id": rem.remnant_id,
            "part_id": rem.part_id.as_str(),
            "alloy": rem.alloy,
            "remaining_length_in": rem.remaining_length_in.to_string(),
            "remaining_value": rem.remaining_value.to_string(),
            "heat_number": rem.heat_number,
            "rack_location": rem.rack_location,
        });
        remnants_by_part
            .entry(rem.part_id.as_str().to_string())
            .or_default()
            .push(rj.clone());
        active_remnants.push(rj);
    }

    let scene_solid_names: Vec<String> = if let Some(fid) = query
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (meta, bytes) = read_tenant_file_bytes(caller.host_roots, db, &company, fid)?;
        load_scene_from_bytes(&bytes, &meta.filename)?
            .solids
            .into_iter()
            .map(|s| s.name)
            .collect()
    } else {
        Vec::new()
    };

    let bom_by_parent: BTreeMap<String, &BomRecord> = boms
        .iter()
        .map(|b| (b.parent_item_id.as_str().to_string(), b))
        .collect();

    let mut parts_out = Vec::new();
    let mut stock_map = serde_json::Map::new();

    for item in &items {
        let pid = item.id.as_str().to_string();
        let avail = unrestricted_qty.get(&pid).copied().unwrap_or(Decimal::ZERO);
        let val = unrestricted_val.get(&pid).copied().unwrap_or(Decimal::ZERO);
        let q_excl = excluded_quarantine_qty
            .get(&pid)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let proj_excl = excluded_project_q_qty
            .get(&pid)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let part_remnants = remnants_by_part.get(&pid).cloned().unwrap_or_default();
        let in_scene = scene_solid_names.is_empty()
            || scene_solid_names.iter().any(|n| {
                n.eq_ignore_ascii_case(&pid)
                    || n.eq_ignore_ascii_case(&item.sku)
                    || item
                        .cad_part_id
                        .as_deref()
                        .is_some_and(|cp| n.eq_ignore_ascii_case(cp))
            });
        let bom_components: Vec<Value> = bom_by_parent
            .get(&pid)
            .map(|b| {
                b.lines
                    .iter()
                    .map(|l| {
                        let cid = l.component_item_id.as_str();
                        json!({
                            "component_item_id": cid,
                            "qty_per": l.qty_per.to_string(),
                            "unit": l.unit,
                            "available_unrestricted": unrestricted_qty.get(cid).copied().unwrap_or(Decimal::ZERO).to_string(),
                            "remnant_count": remnants_by_part.get(cid).map(Vec::len).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        stock_map.insert(
            pid.clone(),
            json!({
                "available_unrestricted": avail.to_string(),
                "unrestricted_value": val.to_string(),
                "excluded_quarantine_qty": q_excl.to_string(),
                "excluded_project_q_qty": proj_excl.to_string(),
                "remnant_count": part_remnants.len(),
            }),
        );

        parts_out.push(json!({
            "part_id": pid,
            "sku": item.sku,
            "name": item.name,
            "kind": item.kind,
            "base_unit": item.base_unit,
            "cad_part_id": item.cad_part_id,
            "cad_digest": item.cad_digest,
            "in_active_model": in_scene,
            "available_unrestricted": avail.to_string(),
            "unrestricted_value": val.to_string(),
            "excluded_quarantine_qty": q_excl.to_string(),
            "excluded_project_q_qty": proj_excl.to_string(),
            "remnants": part_remnants,
            "bom_components": bom_components,
        }));
    }

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "file_id": query.file_id,
        "scene_solids": scene_solid_names,
        "parts": parts_out,
        "stock": Value::Object(stock_map),
        "remnants": active_remnants,
    })))
}
