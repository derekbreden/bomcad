//! CNC, production proposals and HANA sandbox tools.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use bomcad_copilots::{
    BomSubstitutePayload, CancelPoPayload, ProposalKind, ProposalPayload, ReschedulePoPayload,
    RescheduleWoPayload, StockTransferPayload,
};
use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, Eco, EcoId, EcoReason, EcoStatus, Interchangeability,
    ManufacturingProcessKind, RevisionBomLine, SceneRef, WorkOrderOpSplit, compute_blast_radius,
};
use bomcad_erp_core::contracts::{VerificationCheck, WorkspaceArea};
use bomcad_erp_core::{
    CompanyCode, Currency, EventFilter, EventStore, PartId, PlantId, Qty, Revision, Role, Unit,
    VendorId, WbsId,
};
use bomcad_io::LoadOptions;
use bomcad_ledger::{RemnantLedger, StockLedger, UnifiedStockPositionView};
use bomcad_master::{
    ItemRecord, ListQuery, MasterEntity, MasterStore, PlantRecord, PurchaseOrderRecord,
    PurchaseOrderStatus, StoredEntity, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mcp::ToolResult;
use bomcad_ops::{
    OpsEngine, QuotedCostBreakdown, RoutingId, WorkOrder, WorkOrderId, WorkOrderStatus,
    compute_job_costing_sheet_with_breakdown,
};
use bomcad_platform_db::TenantDb;
use bomcad_print::nc_gcode::{NcAnalysisOptions, NcUnits, parse_nc_file, parse_nc_str};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_quality::QualityEngine;
use bomcad_query::cnc_analysis::{AlloyKind, DisplayUnits, StockAllowances, analyze_scene};
use bomcad_sales::{JobQuoteCostModelV2, OutsideProcessStep, evaluate_qty_break_matrix_v2};
use bomcad_sap_bridge::hana::{
    DEFAULT_CUSTOM_TABLE_INLINE_CAP, HanaCsvExportDirSource, HanaSandboxStore,
    SqliteHanaMirrorSource, TableMappingStatus,
};
use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::books_tools::{
    is_missing_master_table, opt_str, parse_decimal_val, parse_opt_date, parse_opt_decimal,
    parse_req_date, req_str, require_live_tenant_db_read, resolve_tenant_db_stage,
};
use crate::place::Place;
use crate::propose_tools::stage_canonical_proposal;
use crate::{Out, Tools};

fn list_all_master_stored_safe<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Out<Vec<StoredEntity<T>>> {
    let company_str = company.as_str().to_string();
    db.with_reader(|conn| {
        let mut all = Vec::new();
        let mut offset = 0usize;
        let page_size = 500usize;
        loop {
            let page = match MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company_str.clone()),
                    include_archived: false,
                    limit: Some(page_size),
                    offset,
                    ..Default::default()
                },
            ) {
                Ok(p) => p,
                Err(err) if is_missing_master_table(&err) => return Ok(Vec::new()),
                Err(err) => return Err(err),
            };
            let count = page.items.len();
            all.extend(page.items);
            if count < page_size || all.len() >= page.total as usize {
                break;
            }
            offset += page_size;
        }
        Ok(all)
    })
    .map_err(|e| {
        ToolResult::error(
            format!("failed reading MasterStore records: {e}"),
            "Verify workspace.sqlite integrity.",
        )
    })
}

fn list_all_master_safe<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Out<Vec<T>> {
    Ok(list_all_master_stored_safe::<T>(db, company)?
        .into_iter()
        .map(|s| s.data)
        .collect())
}

fn check_existing_path(tools: &Tools, path: PathBuf) -> Out<PathBuf> {
    tools
        .folders
        .check(&path)
        .map_err(|next| ToolResult::error(format!("bomcad cannot read {}.", path.display()), next))?;
    Ok(path)
}

fn check_abs_path(tools: &Tools, raw: &str, field: &str) -> Out<PathBuf> {
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(ToolResult::error(
            format!("{field} must be an absolute path, not {raw:?}"),
            "Pass the full absolute path to the file or directory.",
        ));
    }
    check_existing_path(tools, path)
}

pub(crate) fn cnc_analyze_part(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let scene_path: PathBuf = if let Some(raw_scene) = opt_str(arguments, "scene") {
        let checked = check_abs_path(tools, raw_scene, "scene")?;
        checked.canonicalize().unwrap_or(checked)
    } else if let Some(project_dir) = opt_str(arguments, "project") {
        let root = check_abs_path(tools, project_dir, "project")?;
        if let Some(model_name) = opt_str(arguments, "model") {
            let direct = root.join(model_name);
            if direct.is_file() {
                check_existing_path(tools, direct)?
            } else {
                // Scan top-level and `models/` for matching basename.
                let mut found = None;
                for dir in [root.clone(), root.join("models"), root.join("cad")] {
                    if let Ok(entries) = std::fs::read_dir(&dir) {
                        for ent in entries.flatten() {
                            let p = ent.path();
                            if p.is_file() {
                                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                                if fname.eq_ignore_ascii_case(model_name)
                                    || stem.eq_ignore_ascii_case(model_name)
                                {
                                    found = Some(p);
                                    break;
                                }
                            }
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
                let p = found.ok_or_else(|| {
                    ToolResult::error(
                        format!("could not find model '{model_name}' inside '{}'", root.display()),
                        "Pass the full absolute `scene` file path (.step/.stp/.stl/.3mf/.glb/.mesh) or check the model filename.",
                    )
                })?;
                check_existing_path(tools, p)?
            }
        } else {
            return Err(ToolResult::error(
                "missing `scene` file path (or `project` + `model`)",
                "Pass `scene` as an absolute path to a .step, .stp, .stl, .3mf, .glb, or .mesh CAD file.",
            ));
        }
    } else {
        return Err(ToolResult::error(
            "missing `scene` file path (or `project` + `model`)",
            "Pass `scene` as an absolute path to a .step, .stp, .stl, .3mf, .glb, or .mesh CAD file.",
        ));
    };

    let display_units = opt_str(arguments, "display_units")
        .and_then(DisplayUnits::parse)
        .unwrap_or(DisplayUnits::In);

    let mut allowances = StockAllowances::default();
    if let Some(v) = arguments.get("facing_per_side_mm").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        allowances.facing_per_side_mm = v;
    }
    if let Some(v) = arguments.get("saw_kerf_mm").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        allowances.saw_kerf_mm = v;
    }
    if let Some(v) = arguments.get("workholding_grip_mm").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        allowances.workholding_grip_mm = v;
    }
    if let Some(b) = arguments
        .get("round_to_standard_imperial_stock")
        .and_then(Value::as_bool)
    {
        allowances.round_to_standard_imperial_stock = b;
    }

    let selected_alloy = match opt_str(arguments, "alloy") {
        Some(raw) => Some(AlloyKind::parse(raw).ok_or_else(|| {
            ToolResult::error(
                format!("unsupported alloy '{raw}'"),
                "Try one of: 6061-T6, 7075-T6, 2024-T3, 304, 316L, 17-4PH, 1018, 4140, Ti-6Al-4V, C360, Delrin, Inconel 718.",
            )
        })?),
        None => None,
    };

    let scene = bomcad_io::load(&scene_path, &LoadOptions::default()).map_err(|e| {
        ToolResult::error(
            format!("failed loading 3D CAD file '{}': {e}", scene_path.display()),
            "Check that the file exists and is a valid .step, .stp, .stl, .3mf, .glb, .obj, or .mesh file.",
        )
    })?;

    let analysis = analyze_scene(&scene, display_units, &allowances);

    let alloy_summary = selected_alloy.map(|kind| {
        let preset = kind.preset();
        let lathe_cycles: Vec<Value> = analysis
            .solids
            .iter()
            .filter(|s| s.lathe_turning.is_rotational)
            .map(|s| {
                let la = &s.lathe_turning;
                json!({
                    "solid": s.name,
                    "is_rotational": la.is_rotational,
                    "finished_od_mm": la.finished_od_mm,
                    "finished_length_mm": la.finished_length_mm,
                    "recommended_bar_od_in": la.recommended_bar_od_in,
                    "recommended_cut_length_in": la.recommended_cut_length_in,
                    "requires_live_tooling": la.requires_live_tooling,
                    "estimated_lathe_cycle_minutes": la.cycle_minutes_for_alloy(kind),
                })
            })
            .collect();
        json!({
            "alloy": preset,
            "total_part_mass_kg": kind.mass_kg(analysis.total_volume_mm3),
            "total_part_mass_lb": kind.mass_lb(analysis.total_volume_mm3),
            "lathe_cycle_estimates": lathe_cycles,
        })
    });

    Ok(ToolResult::Json(json!({
        "scene_path": scene_path.display().to_string(),
        "allowances": allowances,
        "selected_alloy": alloy_summary,
        "analysis": analysis,
    })))
}

pub(crate) fn cnc_analyze_gcode(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let mut options = NcAnalysisOptions::default();
    if let Some(v) = arguments.get("rapid_rate_mm_per_min").and_then(Value::as_f64)
        && v.is_finite()
        && v > 0.0
    {
        options.rapid_rate_mm_per_min = v;
    }
    if let Some(v) = arguments.get("tool_change_seconds").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        options.tool_change_seconds = v;
    }
    if let Some(v) = arguments
        .get("fallback_feed_mm_per_min")
        .and_then(Value::as_f64)
        && v.is_finite()
        && v > 0.0
    {
        options.fallback_feed_mm_per_min = v;
    }
    if let Some(u) = opt_str(arguments, "default_units") {
        options.default_units = match u.trim().to_ascii_lowercase().as_str() {
            "mm" | "metric" | "millimeter" | "millimetre" => NcUnits::Millimetre,
            _ => NcUnits::Inch,
        };
    }

    let (source_label, analysis) = if let Some(path_str) = opt_str(arguments, "path") {
        let checked = check_abs_path(tools, path_str, "path")?;
        let parsed = parse_nc_file(&checked, &options).map_err(|e| {
            ToolResult::error(
                format!("failed parsing NC G-code file '{}': {e}", checked.display()),
                "Ensure the file is a valid Fanuc/Haas/Mazak/Siemens .nc/.tap/.gcode/.ngc program.",
            )
        })?;
        (checked.display().to_string(), parsed)
    } else if let Some(gcode) = opt_str(arguments, "gcode") {
        let parsed = parse_nc_str(gcode, &options).map_err(|e| {
            ToolResult::error(
                format!("failed parsing inline NC G-code: {e}"),
                "Provide valid G-code program text.",
            )
        })?;
        ("<inline>".to_string(), parsed)
    } else {
        return Err(ToolResult::error(
            "missing `path` or `gcode`",
            "Pass either `path` (absolute path to a .nc/.tap/.gcode file) or inline `gcode` text.",
        ));
    };

    let cad_staleness = if let Some(cad_path_str) = opt_str(arguments, "cad_path") {
        let checked_cad = check_abs_path(tools, cad_path_str, "cad_path")?;
        let check = analysis
            .check_cad_file_staleness(&checked_cad)
            .map_err(|e| {
                ToolResult::error(
                    format!("failed hashing CAD file '{}': {e}", checked_cad.display()),
                    "Verify the CAD file path is readable.",
                )
            })?;
        Some(serde_json::to_value(check).unwrap_or(Value::Null))
    } else {
        opt_str(arguments, "expected_cad_sha256")
            .map(|sha| serde_json::to_value(analysis.check_cad_staleness(sha)).unwrap_or(Value::Null))
    };

    Ok(ToolResult::Json(json!({
        "source": source_label,
        "options": options,
        "cad_staleness": cad_staleness,
        "analysis": analysis,
    })))
}

pub(crate) fn remnants_list(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let part_filter = opt_str(arguments, "part_id");
    let alloy_filter = opt_str(arguments, "alloy");
    let status_filter = opt_str(arguments, "status");
    let min_length_in = parse_opt_decimal(arguments, "min_length_in")?;
    let dfars_only = arguments
        .get("dfars_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 500))
        .unwrap_or(100);

    let ledger_store: &dyn EventStore = resolved.db.as_ref();

    let remnant_ledger =
        RemnantLedger::project_from_store(ledger_store, &resolved.company).map_err(|e| {
            ToolResult::error(
                format!("failed projecting RemnantLedger: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;
    let stock_ledger =
        StockLedger::project(ledger_store, &resolved.company).map_err(|e| {
            ToolResult::error(
                format!("failed projecting StockLedger: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let mut remnants = Vec::new();
    let mut total_remaining_value = Decimal::ZERO;
    let mut dfars_compliant_count = 0usize;

    for r in remnant_ledger.all() {
        if let Some(pf) = part_filter
            && !r.part_id.as_str().eq_ignore_ascii_case(pf)
        {
            continue;
        }
        if let Some(af) = alloy_filter
            && !r.alloy.to_ascii_lowercase().contains(&af.to_ascii_lowercase())
        {
            continue;
        }
        let status_str = serde_json::to_value(r.status)
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| format!("{:?}", r.status).to_ascii_lowercase());
        if let Some(sf) = status_filter
            && !status_str.eq_ignore_ascii_case(sf)
        {
            continue;
        }
        if let Some(min_len) = min_length_in
            && r.remaining_length_in < min_len
        {
            continue;
        }
        let is_dfars = r.is_dfars_compliant();
        if dfars_only && !is_dfars {
            continue;
        }
        if is_dfars {
            dfars_compliant_count += 1;
        }
        total_remaining_value += r.remaining_value;
        remnants.push(json!({
            "remnant_id": r.remnant_id,
            "part_id": r.part_id.as_str(),
            "plant": r.plant.as_str(),
            "alloy": r.alloy,
            "cross_section": r.cross_section,
            "original_length_in": r.original_length_in.normalize().to_string(),
            "remaining_length_in": r.remaining_length_in.normalize().to_string(),
            "min_usable_length_in": r.min_usable_length_in.normalize().to_string(),
            "saw_kerf_in": r.saw_kerf_in.normalize().to_string(),
            "unit_cost_per_in": r.unit_cost_per_in.normalize().to_string(),
            "remaining_value": format!("{:.2}", r.remaining_value),
            "currency": r.currency.as_str(),
            "heat_number": r.heat_number,
            "dfars_melt_country": r.dfars_melt_country,
            "dfars_compliant": is_dfars,
            "mtr_attachment_id": r.mtr_attachment_id,
            "lot_id": r.lot_id.as_ref().map(|l| l.0.as_str()),
            "rack_location": r.rack_location,
            "status": status_str,
        }));
    }
    let total_matched = remnants.len();
    remnants.truncate(limit);

    let unified_remnant_count = stock_ledger
        .unified_stock_positions()
        .into_iter()
        .filter(|u| matches!(u, UnifiedStockPositionView::BarRemnant { .. }))
        .count();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "total_matched": total_matched,
        "returned": remnants.len(),
        "dfars_compliant_count": dfars_compliant_count,
        "total_remaining_value": format!("{:.2}", total_remaining_value),
        "unified_bar_remnant_positions": unified_remnant_count,
        "remnants": remnants,
    })))
}

pub(crate) fn quote_matrix_evaluate(
    _tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let part_id = req_str(arguments, "part_id")?;
    let revision = opt_str(arguments, "revision").unwrap_or("A");
    let currency = Currency::new(opt_str(arguments, "currency").unwrap_or("USD")).map_err(|e| {
        ToolResult::error(
            format!("invalid currency: {e}"),
            "Use a 3-letter ISO currency code such as \"USD\".",
        )
    })?;

    let req_dec = |key: &str| -> Out<Decimal> {
        let v = arguments.get(key).ok_or_else(|| {
            ToolResult::error(
                format!("missing required numeric field `{key}`"),
                format!("Pass `{key}` as a number or decimal string."),
            )
        })?;
        parse_decimal_val(v, key)
    };
    let opt_dec_zero = |key: &str| -> Out<Decimal> {
        Ok(parse_opt_decimal(arguments, key)?.unwrap_or(Decimal::ZERO))
    };

    let qtys_arr = arguments
        .get("qtys")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `qtys` array",
                "Pass quantity break tiers such as `[5, 25, 100, 500]`.",
            )
        })?;
    let mut qtys: Vec<u32> = Vec::with_capacity(qtys_arr.len());
    for (idx, qv) in qtys_arr.iter().enumerate() {
        let n = qv
            .as_u64()
            .and_then(|u| u32::try_from(u).ok())
            .filter(|&u| u > 0)
            .ok_or_else(|| {
                ToolResult::error(
                    format!("qtys[{idx}] must be a positive integer"),
                    "Pass positive integer quantities such as `[10, 50, 250]`.",
                )
            })?;
        qtys.push(n);
    }

    let mut extra_outside_processes = Vec::new();
    if let Some(arr) = arguments
        .get("extra_outside_processes")
        .and_then(Value::as_array)
    {
        for (idx, raw) in arr.iter().enumerate() {
            let Some(obj) = raw.as_object() else {
                return Err(ToolResult::error(
                    format!("extra_outside_processes[{idx}] must be an object"),
                    "Provide `{ name, min_lot_charge, per_pc_rate, lead_days? }`.",
                ));
            };
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ToolResult::error(
                        format!("extra_outside_processes[{idx}] missing `name`"),
                        "Provide the outside process name (e.g. \"Heat Treat H900\").",
                    )
                })?;
            let min_lot = obj
                .get("min_lot_charge")
                .map(|v| parse_decimal_val(v, &format!("extra_outside_processes[{idx}].min_lot_charge")))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let per_pc = obj
                .get("per_pc_rate")
                .map(|v| parse_decimal_val(v, &format!("extra_outside_processes[{idx}].per_pc_rate")))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let lead_days = obj
                .get("lead_days")
                .and_then(Value::as_u64)
                .map(|d| d as u32)
                .unwrap_or(0);
            extra_outside_processes.push(OutsideProcessStep {
                name: name.to_string(),
                min_lot_charge: min_lot,
                per_pc_rate: per_pc,
                lead_days,
            });
        }
    }

    let raw_scrap = opt_dec_zero("material_scrap_factor")?;
    let material_scrap_factor = if raw_scrap > Decimal::ONE {
        raw_scrap / Decimal::from(100)
    } else {
        raw_scrap
    };

    let model = JobQuoteCostModelV2 {
        part_id: PartId::new(part_id),
        revision: Revision::new(revision),
        currency,
        material_per_pc_with_kerf: req_dec("material_per_pc_with_kerf")?,
        setup_hours: opt_dec_zero("setup_hours")?,
        setup_rate_per_hr: opt_dec_zero("setup_rate_per_hr")?,
        cam_nre_flat: opt_dec_zero("cam_nre_flat")?,
        fai_nre_flat: opt_dec_zero("fai_nre_flat")?,
        cycle_minutes_per_pc: opt_dec_zero("cycle_minutes_per_pc")?,
        machine_rate_per_hr: opt_dec_zero("machine_rate_per_hr")?,
        unattended_spindle_minutes_per_pc: opt_dec_zero("unattended_spindle_minutes_per_pc")?,
        unattended_spindle_rate_per_hr: opt_dec_zero("unattended_spindle_rate_per_hr")?,
        tooling_cost_per_part: opt_dec_zero("tooling_cost_per_part")?,
        outside_process_min_lot_charge: opt_dec_zero("outside_process_min_lot_charge")?,
        outside_process_per_pc: opt_dec_zero("outside_process_per_pc")?,
        extra_outside_processes,
        material_scrap_factor,
        target_margin_pct: req_dec("target_margin_pct")?,
        lead_days_base: arguments
            .get("lead_days_base")
            .and_then(Value::as_u64)
            .map(|d| d as u32)
            .unwrap_or(10),
    };

    let matrix = evaluate_qty_break_matrix_v2(&model, &qtys).map_err(|e| {
        ToolResult::error(
            format!("quote matrix evaluation failed: {e}"),
            "Verify target_margin_pct is in [0, 100), scrap factor in [0, 1), and all rates are non-negative.",
        )
    })?;

    Ok(ToolResult::Json(
        serde_json::to_value(matrix).unwrap_or(Value::Null),
    ))
}

pub(crate) fn work_order_costing(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let work_order_id = req_str(arguments, "work_order_id")?;
    let quoted_revenue = parse_opt_decimal(arguments, "quoted_revenue")?;
    let quoted_cost_total = parse_opt_decimal(arguments, "quoted_cost_total")?;

    let quoted_breakdown = if let Some(b_obj) = arguments
        .get("quoted_breakdown")
        .and_then(Value::as_object)
    {
        let get_b = |k: &str| -> Out<Decimal> {
            match b_obj.get(k) {
                None | Some(Value::Null) => Ok(Decimal::ZERO),
                Some(v) => parse_decimal_val(v, &format!("quoted_breakdown.{k}")),
            }
        };
        Some(QuotedCostBreakdown {
            material: get_b("material")?,
            labor: get_b("labor")?,
            machine_overhead: get_b("machine_overhead")?,
            outside_process: get_b("outside_process")?,
            scrap: get_b("scrap")?,
            tooling: get_b("tooling")?,
        })
    } else {
        None
    };

    let mut ops = OpsEngine::new("mcp-wo-costing");
    ops.replay_orders_from_store(resolved.db.as_ref(), Some(&resolved.company))
        .map_err(|e| {
            ToolResult::error(
                format!("failed replaying OpsEngine work orders: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let wo_key = WorkOrderId::new(work_order_id);
    let wo: WorkOrder = if let Some(live_wo) = ops.work_orders().get(&wo_key) {
        live_wo.clone()
    } else {
        // Fallback: synthesize WorkOrder from MasterStore `WorkOrderRecord` if created without ops events yet.
        let master_wo = resolved
            .db
            .with_reader(|conn| match MasterStore::get::<WorkOrderRecord>(conn, work_order_id) {
                Ok(v) => Ok(v.map(|s| s.data)),
                Err(err) if is_missing_master_table(&err) => Ok(None),
                Err(err) => Err(err),
            })
            .unwrap_or(None)
            .ok_or_else(|| {
                ToolResult::error(
                    format!(
                        "work order '{work_order_id}' not found in company '{}'",
                        resolved.company
                    ),
                    "Check `work_order_id` against live work orders in TenantDb.",
                )
            })?;
        WorkOrder {
            id: WorkOrderId::new(&master_wo.id),
            company: master_wo.company.clone(),
            plant: master_wo.plant_id.clone(),
            part_id: master_wo.item_id.clone(),
            revision: master_wo.revision.clone(),
            planned_qty: Qty::new(master_wo.qty_ordered + master_wo.qty_remake, Unit::Ea),
            completed_qty: master_wo.qty_completed,
            scrapped_qty: master_wo.qty_scrapped,
            status: match master_wo.status {
                MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
                MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
                MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
                    WorkOrderStatus::InProgress
                }
                MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
                MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => {
                    WorkOrderStatus::Closed
                }
            },
            routing_id: RoutingId::new(
                master_wo
                    .routing_id
                    .unwrap_or_else(|| format!("RT-{}", master_wo.item_id.as_str())),
            ),
            wbs_id: master_wo.wbs_id,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Decimal::ZERO,
            planned_start: master_wo.start_date,
            planned_due: master_wo.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: master_wo.cad_commit,
            reservations: Vec::new(),
            confirmations: Vec::new(),
            transfers: Vec::new(),
            ownership: master_wo.ownership,
            wip_material_cost: master_wo.actual_material_cost,
            wip_labor_cost: master_wo.actual_labor_cost,
            wip_machine_cost: master_wo.actual_overhead_cost,
            wip_scrapped_cost: master_wo.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        }
    };

    let sheet = compute_job_costing_sheet_with_breakdown(
        &wo,
        resolved.db.as_ref(),
        quoted_revenue,
        quoted_cost_total,
        quoted_breakdown.as_ref(),
    )
    .map_err(|e| {
        ToolResult::error(
            format!("failed computing job costing sheet for '{work_order_id}': {e}"),
            "Verify work order events in TenantDb.",
        )
    })?;

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "work_order_status": wo.status,
        "plant": wo.plant.as_str(),
        "revision": wo.revision.as_str(),
        "costing_sheet": sheet,
    })))
}

pub(crate) fn quality_coc_status(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let work_order_id = req_str(arguments, "work_order_id")?;

    let mut qm = QualityEngine::new("mcp-quality");
    qm.replay_from_store(resolved.db.as_ref(), Some(&resolved.company))
        .map_err(|e| {
            ToolResult::error(
                format!("failed replaying QualityEngine from TenantDb: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let wo = list_all_master_safe::<WorkOrderRecord>(&resolved.db, &resolved.company)?
        .into_iter()
        .find(|wo| wo.id == work_order_id)
        .ok_or_else(|| ToolResult::error(
            format!("Work order {work_order_id} was not found."),
            "Choose a work order in this company.",
        ))?;
    let sheet = bomcad_quality::service::certification::InspectionSheet::read(
        &resolved.db, &qm, (&wo).into(),
    ).map_err(|e| ToolResult::error(e.to_string(), "Check the work order and its drawing."))?;

    let matching_inspections: Vec<Value> = qm
        .inspections()
        .values()
        .filter(|insp| insp.work_order_id.as_deref() == Some(work_order_id))
        .map(|insp| {
            json!({
                "inspection_id": insp.id,
                "part_id": insp.part_id.as_str(),
                "plan_id": insp.plan_id.0,
                "verdict": insp.verdict,
                "inspector_id": insp.inspector_id,
                "measurement_count": insp.measurements.len(),
                "serial_no": insp.serial_no.as_ref().map(|s| s.0.as_str()),
                "lot_id": insp.lot_id.as_ref().map(|l| l.0.as_str()),
            })
        })
        .collect();

    let open_ncrs: Vec<Value> = qm
        .ncrs()
        .values()
        .filter(|n| {
            n.status == bomcad_quality::NcrStatus::Open && (
                n.work_order_id.as_deref() == Some(work_order_id)
                || n.inspection_record_id.as_deref().and_then(|id| qm.inspection(id))
                    .is_some_and(|record| record.work_order_id.as_deref() == Some(work_order_id))
            )
        })
        .map(|n| {
            json!({
                "ncr_id": n.id.0,
                "part_id": n.part_id.as_str(),
                "status": n.status,
                "description": n.description,
            })
        })
        .collect();

    let ready = sheet.blocked.is_none();
    let report = if ready {
        Some(bomcad_quality::validate_coc_readiness(&sheet.inspections, work_order_id)
            .map_err(|e| ToolResult::error(e.to_string(), "Check the recorded measurements."))?)
    } else {
        None
    };
    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "work_order_id": work_order_id,
        "ready": ready,
        "status": if ready { "ready" } else { "blocked" },
        "error_code": sheet.blocked.as_ref().map(|b| b.0),
        "reason": sheet.blocked.as_ref().map(|b| &b.1),
        "report": report,
        "inspections": matching_inspections,
        "ncrs": open_ncrs,
        "registered_gauges": qm.gauge_registry().len(),
    })))
}

fn parse_revision_bom_lines(raw: Option<&Value>, field: &str) -> Out<Vec<RevisionBomLine>> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(ToolResult::error(
                format!("{field}[{idx}] must be an object"),
                "Provide `{ component_part_id, qty, unit?, unit_cost?, line_no?, component_rev?, reference_designator? }`.",
            ));
        };
        let comp = obj
            .get("component_part_id")
            .or_else(|| obj.get("part_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ToolResult::error(
                    format!("{field}[{idx}] missing `component_part_id`"),
                    "Specify the component part ID.",
                )
            })?;
        let qty_dec = obj
            .get("qty")
            .or_else(|| obj.get("quantity"))
            .map(|v| parse_decimal_val(v, &format!("{field}[{idx}].qty")))
            .transpose()?
            .unwrap_or(Decimal::ONE);
        let unit = obj
            .get("unit")
            .and_then(Value::as_str)
            .and_then(|u| Unit::parse(u).ok())
            .unwrap_or(Unit::Ea);
        let unit_cost = obj
            .get("unit_cost")
            .map(|v| parse_decimal_val(v, &format!("{field}[{idx}].unit_cost")))
            .transpose()?
            .unwrap_or(Decimal::ZERO);
        let line_no = obj
            .get("line_no")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or(((idx + 1) * 10) as u32);
        out.push(RevisionBomLine {
            line_no,
            component_part_id: PartId::new(comp),
            component_rev: obj
                .get("component_rev")
                .and_then(Value::as_str)
                .map(Revision::new),
            qty: Qty::new(qty_dec, unit),
            unit_cost,
            reference_designator: obj
                .get("reference_designator")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            notes: obj
                .get("notes")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        });
    }
    Ok(out)
}

pub(crate) fn eco_blast_radius(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let eco_id = req_str(arguments, "eco_id")?;
    let part_id = req_str(arguments, "part_id")?;
    let from_rev = req_str(arguments, "from_revision")?;
    let to_rev = req_str(arguments, "to_revision")?;
    let effective_date =
        parse_opt_date(arguments, "effective_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let currency = Currency::new(opt_str(arguments, "currency").unwrap_or("USD")).map_err(|e| {
        ToolResult::error(
            format!("invalid currency: {e}"),
            "Use a 3-letter ISO currency code such as \"USD\".",
        )
    })?;

    let plants = list_all_master_safe::<PlantRecord>(&resolved.db, &resolved.company)?;
    let plant = opt_str(arguments, "plant")
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new(format!("{}-01", resolved.company.as_str())));

    let reason = match opt_str(arguments, "reason")
        .unwrap_or("design_improvement")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "safety" => EcoReason::Safety,
        "quality_defect" | "quality" => EcoReason::QualityDefect,
        "regulatory_compliance" | "regulatory" => EcoReason::RegulatoryCompliance,
        "customer_request" | "customer" => EcoReason::CustomerRequest,
        "cost_reduction" | "cost" => EcoReason::CostReduction,
        "supplier_obsolescence" | "obsolescence" => EcoReason::SupplierObsolescence,
        _ => EcoReason::DesignImprovement,
    };
    let interchangeability = match opt_str(arguments, "interchangeability")
        .unwrap_or("non_interchangeable")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "interchangeable" | "drop_in" | "full" | "backward_compatible" | "backward" => {
            Interchangeability::DropIn
        }
        _ => Interchangeability::NonInterchangeable,
    };
    let process_kind = match opt_str(arguments, "process_kind")
        .unwrap_or("assembly")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "subtractive_cnc" | "cnc" | "subtractive" => ManufacturingProcessKind::SubtractiveCnc,
        "additive_print" | "additive" | "print" => ManufacturingProcessKind::AdditivePrint,
        _ => ManufacturingProcessKind::Assembly,
    };

    let before_bom = parse_revision_bom_lines(arguments.get("before_bom"), "before_bom")?;
    let after_bom = parse_revision_bom_lines(arguments.get("after_bom"), "after_bom")?;

    let item_std_cost = resolved
        .db
        .with_reader(|conn| match MasterStore::get::<ItemRecord>(conn, part_id) {
            Ok(v) => Ok(v.map(|s| s.data.standard_unit_cost_6dp)),
            Err(err) if is_missing_master_table(&err) => Ok(None),
            Err(err) => Err(err),
        })
        .unwrap_or(None)
        .unwrap_or(Decimal::ZERO);

    let before_bom_sum: Decimal = before_bom.iter().map(RevisionBomLine::extended_cost).sum();
    let after_bom_sum: Decimal = after_bom.iter().map(RevisionBomLine::extended_cost).sum();
    let before_unit_cost = parse_opt_decimal(arguments, "before_unit_cost")?.unwrap_or_else(|| {
        if before_bom_sum > Decimal::ZERO {
            before_bom_sum
        } else {
            item_std_cost
        }
    });
    let after_unit_cost = parse_opt_decimal(arguments, "after_unit_cost")?.unwrap_or_else(|| {
        if after_bom_sum > Decimal::ZERO {
            after_bom_sum
        } else {
            before_unit_cost
        }
    });

    // Optional real 3D before/after scenes loaded through `tools.folders.check`.
    let before_scene = if let Some(p) = opt_str(arguments, "before_scene_path") {
        let checked = check_abs_path(tools, p, "before_scene_path")?;
        let s = bomcad_io::load(&checked, &LoadOptions::default()).map_err(|e| {
            ToolResult::error(
                format!("failed loading before_scene_path '{}': {e}", checked.display()),
                "Pass a valid 3D CAD file path.",
            )
        })?;
        Some((checked.display().to_string(), s))
    } else {
        None
    };
    let after_scene = if let Some(p) = opt_str(arguments, "after_scene_path") {
        let checked = check_abs_path(tools, p, "after_scene_path")?;
        let s = bomcad_io::load(&checked, &LoadOptions::default()).map_err(|e| {
            ToolResult::error(
                format!("failed loading after_scene_path '{}': {e}", checked.display()),
                "Pass a valid 3D CAD file path.",
            )
        })?;
        Some((checked.display().to_string(), s))
    } else {
        None
    };

    // Hydrate LIVE ERP StockLedger, open PurchaseOrders, and open WorkOrders from TenantDb.
    let stock_ledger =
        StockLedger::project(resolved.db.as_ref(), &resolved.company).map_err(|e| {
            ToolResult::error(
                format!("failed projecting StockLedger: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let mut live_pos: Vec<PurchaseOrder> = Vec::new();
    let mut seen_po_ids = BTreeSet::new();
    let po_events = resolved
        .db
        .query(&EventFilter {
            company: Some(resolved.company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .unwrap_or_default();
    let po_ids: BTreeSet<String> = po_events.into_iter().map(|e| e.aggregate_id).collect();
    for pid in po_ids {
        if let Ok(po) =
            PurchaseOrder::replay_from_store_for_company(resolved.db.as_ref(), &resolved.company, &pid)
        {
            seen_po_ids.insert(po.id.clone());
            live_pos.push(po);
        }
    }
    for mpo in list_all_master_safe::<PurchaseOrderRecord>(&resolved.db, &resolved.company)? {
        if seen_po_ids.contains(&mpo.id) {
            continue;
        }
        let status = match mpo.status {
            PurchaseOrderStatus::Draft => PoStatus::Draft,
            PurchaseOrderStatus::Issued => PoStatus::Approved,
            PurchaseOrderStatus::PartiallyReceived => PoStatus::PartiallyReceived,
            PurchaseOrderStatus::Received | PurchaseOrderStatus::Closed => PoStatus::Closed,
            PurchaseOrderStatus::Cancelled => PoStatus::Cancelled,
        };
        let po_lines: Vec<PoLine> = mpo
            .lines
            .iter()
            .map(|l| PoLine {
                line_no: l.line_no,
                part_id: l.item_id.clone(),
                description: l.description.clone(),
                ordered_qty: l.qty_ordered,
                received_qty: l.qty_received,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_cost,
                weight_kg_per_unit: None,
                expected_delivery: mpo.expected_date,
                wbs_id: None,
            })
            .collect();
        live_pos.push(PurchaseOrder {
            id: mpo.id,
            company: mpo.company,
            plant: mpo.plant_id,
            vendor_id: VendorId::new(mpo.vendor_id.as_str()),
            currency: mpo.currency,
            functional_currency: mpo.currency,
            fx_rate_to_functional: Decimal::ONE,
            status,
            rfq_id: None,
            created_by: "master_store".to_string(),
            approved_by: None,
            created_at: Utc::now(),
            approved_at: None,
            lines: po_lines,
            receipts: Vec::new(),
            cancel_reason: None,
        });
    }

    let mut ops = OpsEngine::new("mcp-eco-blast");
    let _ = ops.replay_orders_from_store(resolved.db.as_ref(), Some(&resolved.company));
    let mut live_wos: Vec<WorkOrder> = ops.work_orders().values().cloned().collect();
    let seen_wo_ids: BTreeSet<String> = live_wos.iter().map(|w| w.id.0.clone()).collect();
    for mwo in list_all_master_safe::<WorkOrderRecord>(&resolved.db, &resolved.company)? {
        if seen_wo_ids.contains(&mwo.id) {
            continue;
        }
        live_wos.push(WorkOrder {
            id: WorkOrderId::new(&mwo.id),
            company: mwo.company,
            plant: mwo.plant_id,
            part_id: mwo.item_id.clone(),
            revision: mwo.revision,
            planned_qty: Qty::new(mwo.qty_ordered + mwo.qty_remake, Unit::Ea),
            completed_qty: mwo.qty_completed,
            scrapped_qty: mwo.qty_scrapped,
            status: match mwo.status {
                MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
                MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
                MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
                    WorkOrderStatus::InProgress
                }
                MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
                MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => {
                    WorkOrderStatus::Closed
                }
            },
            routing_id: RoutingId::new(
                mwo.routing_id
                    .unwrap_or_else(|| format!("RT-{}", mwo.item_id.as_str())),
            ),
            wbs_id: mwo.wbs_id,
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: before_unit_cost,
            planned_start: mwo.start_date,
            planned_due: mwo.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: mwo.cad_commit,
            reservations: Vec::new(),
            confirmations: Vec::new(),
            transfers: Vec::new(),
            ownership: mwo.ownership,
            wip_material_cost: mwo.actual_material_cost,
            wip_labor_cost: mwo.actual_labor_cost,
            wip_machine_cost: mwo.actual_overhead_cost,
            wip_scrapped_cost: mwo.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        });
    }

    let mut wip_op_splits: BTreeMap<WorkOrderId, WorkOrderOpSplit> = BTreeMap::new();
    if let Some(splits_obj) = arguments.get("wip_op_splits").and_then(Value::as_object) {
        for (wo_id, split_v) in splits_obj {
            let Some(so) = split_v.as_object() else {
                continue;
            };
            let past = so
                .get("qty_past_affected_op")
                .map(|v| parse_decimal_val(v, "wip_op_splits.qty_past_affected_op"))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let raw = so
                .get("qty_raw_unstarted")
                .map(|v| parse_decimal_val(v, "wip_op_splits.qty_raw_unstarted"))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let affected_op_seq = so
                .get("affected_op_seq")
                .and_then(Value::as_u64)
                .map(|n| n as u32);
            wip_op_splits.insert(
                WorkOrderId::new(wo_id),
                WorkOrderOpSplit {
                    affected_op_seq,
                    qty_past_affected_op: past,
                    qty_raw_unstarted: raw,
                },
            );
        }
    }

    let eco = Eco {
        id: EcoId::new(eco_id),
        company: resolved.company.clone(),
        plant,
        part_id: PartId::new(part_id),
        from_rev: Revision::new(from_rev),
        to_rev: Revision::new(to_rev),
        title: opt_str(arguments, "title")
            .unwrap_or("Engineering change")
            .to_string(),
        description: opt_str(arguments, "description").unwrap_or("").to_string(),
        reason,
        interchangeability,
        status: EcoStatus::Draft,
        wbs_id: opt_str(arguments, "wbs_id").map(WbsId::new),
        effective_date,
        serial_from: None,
        git_commit: None,
        currency,
        before_bom,
        after_bom,
        before_unit_cost,
        after_unit_cost,
        before_scene: before_scene
            .as_ref()
            .map(|(p, s)| SceneRef::from_scene(p.clone(), s, None)),
        after_scene: after_scene
            .as_ref()
            .map(|(p, s)| SceneRef::from_scene(p.clone(), s, None)),
        rework_cost_per_unit: parse_opt_decimal(arguments, "rework_cost_per_unit")?,
        blast_radius: None,
        drafted_by: "mcp-eco-blast-radius".to_string(),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: None,
        approved_at: None,
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let options = BlastRadiusOptions {
        process_kind,
        include_all_company_plants: arguments
            .get("include_all_company_plants")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        cancel_open_pos_for_resourcing: arguments
            .get("cancel_open_pos_for_resourcing")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        affected_op_seq: arguments
            .get("affected_op_seq")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        wip_op_splits,
        replacement_bar_stock_unit_cost: parse_opt_decimal(
            arguments,
            "replacement_bar_stock_unit_cost",
        )?,
        change_order_setup_reprogram_fee: parse_opt_decimal(
            arguments,
            "change_order_setup_reprogram_fee",
        )?,
        change_order_markup_pct: parse_opt_decimal(arguments, "change_order_markup_pct")?,
        ..Default::default()
    };

    let input = BlastRadiusInput {
        before_scene: before_scene.as_ref().map(|(_, s)| s),
        after_scene: after_scene.as_ref().map(|(_, s)| s),
        stock_ledger: &stock_ledger,
        purchase_orders: &live_pos,
        work_orders: &live_wos,
        options,
    };

    let report = compute_blast_radius(&eco, &input).map_err(|e| {
        ToolResult::error(
            format!("The change-impact analysis failed: {e}"),
            "Check the model paths and the part's bill of materials.",
        )
    })?;
    let actions = report.build_disposition_actions(
        &eco.to_rev,
        eco.after_unit_cost,
        &eco.interchangeability,
    );

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "eco_id": eco_id,
        "report": report,
        "recommended_disposition_actions": actions,
    })))
}

pub(crate) fn propose_mrp_reschedule(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let action = req_str(arguments, "action")?.trim().to_ascii_lowercase();
    let plant = opt_str(arguments, "plant").map(PlantId::new);
    let reason = opt_str(arguments, "reason").map(ToOwned::to_owned);

    match action.as_str() {
        "reschedule_po" | "po_reschedule" => {
            let po_id = req_str(arguments, "po_id")?;
            let new_delivery = parse_req_date(arguments, "new_expected_delivery")?;
            let prev_delivery = parse_opt_date(arguments, "previous_expected_delivery")?;
            let line_no = arguments
                .get("line_no")
                .and_then(Value::as_u64)
                .map(|n| n as u32);

            let canonical = ProposalPayload::ReschedulePo(ReschedulePoPayload {
                po_id: po_id.to_string(),
                line_no,
                new_expected_delivery: new_delivery.to_string(),
                previous_expected_delivery: prev_delivery.map(|d| d.to_string()),
                reason: reason.clone(),
            });
            let checks = vec![
                VerificationCheck::pass(
                    "omdu_reschedule_po_valid",
                    format!("OMDU reschedule PO '{po_id}' to {new_delivery}"),
                )
                .with_code("MRP-OMDU-200"),
            ];
            let evidence = BTreeMap::from([
                ("omdu_action".to_string(), json!("reschedule_po")),
                ("po_id".to_string(), json!(po_id)),
                ("new_expected_delivery".to_string(), json!(new_delivery.to_string())),
            ]);
            stage_canonical_proposal(
                &resolved,
                arguments,
                WorkspaceArea::Operations,
                ProposalKind::ReschedulePo,
                "MRPO",
                plant,
                vec![Role::Buyer, Role::Planner, Role::Admin],
                format!("Reschedule PO {po_id} delivery to {new_delivery}"),
                reason.unwrap_or_else(|| {
                    format!("MRP OMDU reschedule of PO {po_id} to {new_delivery}.")
                }),
                canonical,
                Map::new(),
                checks,
                evidence,
                None,
            )
        }
        "cancel_po" | "po_cancel" => {
            let po_id = req_str(arguments, "po_id")?;
            let canonical = ProposalPayload::CancelPo(CancelPoPayload {
                po_id: po_id.to_string(),
                reason: reason.clone(),
            });
            let checks = vec![
                VerificationCheck::pass(
                    "omdu_cancel_po_valid",
                    format!("OMDU cancel excess PO '{po_id}'"),
                )
                .with_code("MRP-OMDU-200"),
            ];
            let evidence = BTreeMap::from([
                ("omdu_action".to_string(), json!("cancel_po")),
                ("po_id".to_string(), json!(po_id)),
            ]);
            stage_canonical_proposal(
                &resolved,
                arguments,
                WorkspaceArea::Operations,
                ProposalKind::CancelPo,
                "MRPC",
                plant,
                vec![Role::Buyer, Role::Planner, Role::Admin],
                format!("Cancel excess PO {po_id}"),
                reason.unwrap_or_else(|| format!("MRP OMDU cancellation of excess PO {po_id}.")),
                canonical,
                Map::new(),
                checks,
                evidence,
                None,
            )
        }
        "reschedule_wo" | "wo_reschedule" => {
            let wo_id = req_str(arguments, "work_order_id")?;
            let new_start = parse_req_date(arguments, "new_planned_start")?;
            let new_due = parse_req_date(arguments, "new_planned_due")?;
            let prev_due = parse_opt_date(arguments, "previous_planned_due")?;

            let mut checks = Vec::new();
            if new_due < new_start {
                checks.push(
                    VerificationCheck::fail(
                        "wo_reschedule_window",
                        format!("new_planned_due ({new_due}) precedes new_planned_start ({new_start})"),
                    )
                    .with_code("WO-RESCH-422"),
                );
            } else {
                checks.push(
                    VerificationCheck::pass(
                        "omdu_reschedule_wo_valid",
                        format!("OMDU reschedule WO '{wo_id}' to {new_start}..{new_due}"),
                    )
                    .with_code("MRP-OMDU-200"),
                );
            }
            let canonical = ProposalPayload::RescheduleWo(RescheduleWoPayload {
                work_order_id: wo_id.to_string(),
                new_planned_start: new_start.to_string(),
                new_planned_due: new_due.to_string(),
                previous_planned_due: prev_due.map(|d| d.to_string()),
                reason: reason.clone(),
            });
            let evidence = BTreeMap::from([
                ("omdu_action".to_string(), json!("reschedule_wo")),
                ("work_order_id".to_string(), json!(wo_id)),
                ("new_planned_start".to_string(), json!(new_start.to_string())),
                ("new_planned_due".to_string(), json!(new_due.to_string())),
            ]);
            stage_canonical_proposal(
                &resolved,
                arguments,
                WorkspaceArea::Operations,
                ProposalKind::RescheduleWo,
                "MRWO",
                plant,
                vec![Role::Planner, Role::ShopFloorOperator, Role::Admin],
                format!("Reschedule WO {wo_id} to {new_start} -> {new_due}"),
                reason.unwrap_or_else(|| {
                    format!("MRP OMDU reschedule of WO {wo_id} ({new_start} -> {new_due}).")
                }),
                canonical,
                Map::new(),
                checks,
                evidence,
                None,
            )
        }
        other => Err(ToolResult::error(
            format!("unsupported MRP reschedule action '{other}'"),
            "Use `action`: \"reschedule_po\", \"cancel_po\", or \"reschedule_wo\".",
        )),
    }
}

pub(crate) fn propose_stock_transfer(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let from_plant = req_str(arguments, "from_plant")?;
    let to_plant = req_str(arguments, "to_plant")?;
    let part_id = req_str(arguments, "part_id")?;
    let quantity = parse_opt_decimal(arguments, "quantity")?.ok_or_else(|| {
        ToolResult::error(
            "missing required `quantity`",
            "Pass a positive transfer quantity.",
        )
    })?;
    let due_date = parse_opt_date(arguments, "due_date")?;
    let from_company = opt_str(arguments, "from_company").map(ToOwned::to_owned);
    let to_company = opt_str(arguments, "to_company").map(ToOwned::to_owned);

    let source = from_company
        .as_deref()
        .map(CompanyCode::new)
        .unwrap_or_else(|| resolved.company.clone());
    let destination = to_company.as_deref().unwrap_or(resolved.company.as_str());
    let stock = bomcad_ops::service::transfers::plant_stock_report(
        &resolved.db,
        &crate::erp::mcp_agent_actor(),
        &source,
        Some(part_id.to_owned()),
    )
    .map_err(|err| ToolResult::error(err.to_string(), "Check the supplying plant."))?;
    if source.as_str() == destination {
        let today = bomcad_erp_core::calendar::business_date(Utc::now(), None);
        stock
            .check_request(
                part_id,
                (from_plant, to_plant),
                quantity,
                today,
                due_date,
                None,
            )
            .map(|_| ())
    } else {
        stock.stock(part_id, from_plant).check_transfer(
            from_plant,
            part_id,
            quantity,
            Decimal::ZERO,
        )
    }
    .map_err(|err| {
        ToolResult::error(
            format!("STO-STK-001: {err}"),
            "Check the stock balance and arrival date.",
        )
    })?;

    let canonical = ProposalPayload::StockTransfer(StockTransferPayload {
        sto_id: opt_str(arguments, "sto_id").map(ToOwned::to_owned),
        from_company: from_company.clone(),
        from_plant: from_plant.to_string(),
        from_storage_location: opt_str(arguments, "from_storage_location").map(ToOwned::to_owned),
        to_company: to_company.clone(),
        to_plant: Some(to_plant.to_string()),
        to_storage_location: opt_str(arguments, "to_storage_location").map(ToOwned::to_owned),
        part_id: part_id.to_string(),
        quantity,
        due_date: due_date.map(|d| d.to_string()),
        segment: opt_str(arguments, "segment").map(ToOwned::to_owned),
    });

    let evidence = BTreeMap::from([
        ("sobsl".to_string(), json!("40")),
        ("from_plant".to_string(), json!(from_plant)),
        ("to_plant".to_string(), json!(to_plant)),
        ("part_id".to_string(), json!(part_id)),
        (
            "quantity".to_string(),
            json!(quantity.normalize().to_string()),
        ),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        ProposalKind::StockTransfer,
        "STO",
        Some(PlantId::new(to_plant)),
        vec![
            Role::Planner,
            Role::WarehouseOperator,
            Role::Buyer,
            Role::Admin,
        ],
        format!(
            "Transfer {} x {part_id}: {from_plant} -> {to_plant}",
            quantity.normalize()
        ),
        format!(
            "Staged SOBSL=40 Stock Transfer Order for {} x {part_id} from {from_plant} to {to_plant}.",
            quantity.normalize()
        ),
        canonical,
        Map::new(),
        Vec::new(),
        evidence,
        None,
    )
}

pub(crate) fn propose_bom_substitute(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let parent_part_id = req_str(arguments, "parent_part_id")?;
    let original_part_id = req_str(arguments, "original_part_id")?;
    let substitute_part_id = req_str(arguments, "substitute_part_id")?;
    let plant = opt_str(arguments, "plant").map(PlantId::new);
    let qty_per = parse_opt_decimal(arguments, "qty_per")?;

    let mut measured_min_gap_mm = arguments
        .get("measured_min_gap_mm")
        .and_then(Value::as_f64);
    let mut measured_interference_mm3 = arguments
        .get("measured_interference_mm3")
        .and_then(Value::as_f64);
    let mut checks = Vec::new();
    let mut cad_fit_evidence = Value::Null;
    let mut cad_3d_link: Option<String> = None;

    let fit_id = opt_str(arguments, "fit_id");
    let fit_a = opt_str(arguments, "fit_a");
    let fit_b = opt_str(arguments, "fit_b");
    let cad_model = opt_str(arguments, "cad_model");

    if let Some(cad_project) = opt_str(arguments, "cad_project") {
        let opened = tools.open(cad_project)?;
        let handle = opened.handle.clone();
        let place = Place::Project(opened);
        if fit_id.is_some() || (fit_a.is_some() && fit_b.is_some()) {
            let mut req = json!({ "op": "fit.measure", "project": handle });
            if let Some(fid) = fit_id {
                req["fit"] = json!(fid);
            } else if let (Some(a), Some(b)) = (fit_a, fit_b) {
                req["a"] = json!(a);
                req["b"] = json!(b);
                if let Some(m) = cad_model {
                    req["model"] = json!(m);
                }
            }
            match tools.ask(req) {
                Ok(mut reply) => {
                    let view = reply["view"].take();
                    if let Some(obj) = reply.as_object_mut() {
                        obj.remove("view");
                        obj.remove("report");
                    }
                    let link = place.link(&view).ok();
                    cad_3d_link = link.clone();
                    let state = reply["state"].as_str().unwrap_or("unknown");
                    let least_mm = reply["least"]["mm"].as_f64();
                    let overlap_mm3 = reply["overlap"]["mm3"].as_f64().unwrap_or(0.0);
                    if let Some(g) = least_mm {
                        measured_min_gap_mm = Some(g);
                    }
                    measured_interference_mm3 = Some(overlap_mm3);

                    let clash = matches!(state, "cuts" | "interferes" | "fails" | "clash")
                        || overlap_mm3 > 1e-6
                        || least_mm.is_some_and(|m| m < -1e-6);
                    if clash {
                        checks.push(
                            VerificationCheck::fail(
                                "cad_3d_fit_check",
                                format!(
                                    "3D bomcad-fit rejected substitute '{substitute_part_id}' (state={state}, least_mm={least_mm:?}, overlap_mm3={overlap_mm3:.4})"
                                ),
                            )
                            .with_code("SUB-FIT-409"),
                        );
                    } else {
                        checks.push(
                            VerificationCheck::pass(
                                "cad_3d_fit_check",
                                format!(
                                    "3D bomcad-fit verified substitute '{substitute_part_id}' (state={state}, least_mm={})",
                                    least_mm
                                        .map(|m| format!("{m:.3}"))
                                        .unwrap_or_else(|| "n/a".to_string())
                                ),
                            )
                            .with_code("SUB-FIT-200"),
                        );
                    }
                    cad_fit_evidence = json!({
                        "state": state,
                        "least": reply.get("least").cloned().unwrap_or(Value::Null),
                        "overlap": reply.get("overlap").cloned().unwrap_or(Value::Null),
                        "link": link,
                    });
                }
                Err(err) => {
                    checks.push(
                        VerificationCheck::fail(
                            "cad_3d_fit_check",
                            format!("3D bomcad-fit invocation failed: {err:?}"),
                        )
                        .with_code("SUB-FIT-500"),
                    );
                }
            }
        }
    }

    let canonical = ProposalPayload::BomSubstitute(BomSubstitutePayload {
        parent_part_id: parent_part_id.to_string(),
        original_part_id: original_part_id.to_string(),
        substitute_part_id: substitute_part_id.to_string(),
        qty_per,
        measured_min_gap_mm,
        measured_interference_mm3,
    });

    let mut extra_fields = Map::new();
    if let Some(ref l) = cad_3d_link {
        extra_fields.insert("cad_3d_link".to_string(), json!(l));
    }

    let evidence = BTreeMap::from([
        ("parent_part_id".to_string(), json!(parent_part_id)),
        ("original_part_id".to_string(), json!(original_part_id)),
        ("substitute_part_id".to_string(), json!(substitute_part_id)),
        ("cad_fit".to_string(), cad_fit_evidence),
        ("cad_3d_link".to_string(), json!(cad_3d_link)),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        ProposalKind::BomSubstitute,
        "SUB",
        plant,
        vec![Role::Engineer, Role::Admin],
        format!("Substitute {original_part_id} -> {substitute_part_id} on {parent_part_id}"),
        format!(
            "Staged BOM substitute swap on {parent_part_id}: replace {original_part_id} with {substitute_part_id}."
        ),
        canonical,
        extra_fields,
        checks,
        evidence,
        None,
    )
}

pub(crate) fn hana_coverage(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let custom_table = opt_str(arguments, "custom_table");
    let max_preview_rows = arguments
        .get("max_preview_rows")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, DEFAULT_CUSTOM_TABLE_INLINE_CAP))
        .unwrap_or(25);

    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA sandbox run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    let coverage = HanaSandboxStore::latest_coverage(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA coverage scorecard: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;

    let mut custom_table_previews = Vec::new();
    if let Some(tbl) = custom_table {
        let page = HanaSandboxStore::list_custom_table_preview(&resolved.db, tbl, max_preview_rows)
            .map_err(|e| {
                ToolResult::error(
                    format!("failed reading custom table preview '{tbl}': {e}"),
                    "Check table name in coverage.table_entries.",
                )
            })?;
        custom_table_previews.push(page);
    } else if let Some(ref cov) = coverage {
        for entry in cov
            .table_entries
            .iter()
            .filter(|e| {
                matches!(
                    e.mapping_status,
                    TableMappingStatus::PreservedCustomZ | TableMappingStatus::PreservedRaw
                )
            })
            .take(5)
        {
            if let Ok(page) = HanaSandboxStore::list_custom_table_preview(
                &resolved.db,
                &entry.sap_table,
                max_preview_rows,
            ) {
                custom_table_previews.push(page);
            }
        }
    }

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": run_meta.is_some(),
        "run": run_meta,
        "coverage": coverage,
        "custom_table_previews": custom_table_previews,
    })))
}

pub(crate) fn hana_lineage(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(50);

    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;

    let mut records = if let Some(sap_table) = opt_str(arguments, "sap_table") {
        HanaSandboxStore::list_lineage_for_table(&resolved.db, sap_table).map_err(|e| {
            ToolResult::error(
                format!("failed querying HANA lineage for table '{sap_table}': {e}"),
                "Check sap_table name.",
            )
        })?
    } else if let Some(entity_id) = opt_str(arguments, "entity_id") {
        let entity_kind = opt_str(arguments, "entity_kind").unwrap_or("*");
        HanaSandboxStore::get_lineage(&resolved.db, entity_kind, entity_id).map_err(|e| {
            ToolResult::error(
                format!("failed querying HANA lineage for '{entity_kind}/{entity_id}': {e}"),
                "Check entity_kind and entity_id.",
            )
        })?
    } else {
        return Err(ToolResult::error(
            "missing `entity_id` or `sap_table`",
            "Pass either `sap_table` (e.g. \"MARA\", \"VBAP\") or `entity_id` (+ optional `entity_kind`).",
        ));
    };

    let total = records.len();
    records.truncate(limit);

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": run_meta.is_some(),
        "run_id": run_meta.as_ref().map(|r| r.report.run_id.as_str()),
        "mandt": run_meta.as_ref().map(|r| r.report.mandt.as_str()),
        "total": total,
        "returned": records.len(),
        "records": records,
    })))
}

pub(crate) fn hana_search_extensions(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let query = req_str(arguments, "query")?;
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(50);

    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    let hits = HanaSandboxStore::search_extensions(&resolved.db, query, limit).map_err(|e| {
        ToolResult::error(
            format!("failed searching HANA ZZ_* extensions & Z* tables: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": run_meta.is_some(),
        "run_id": run_meta.as_ref().map(|r| r.report.run_id.as_str()),
        "query": query,
        "count": hits.len(),
        "hits": hits,
    })))
}

pub(crate) fn hana_compare_source(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    if run_meta.is_none() {
        return Ok(ToolResult::Json(json!({
            "company": resolved.company.as_str(),
            "tenant_slug": resolved.tenant_slug,
            "has_hana_run": false,
            "live_source_checked": false,
            "report": Value::Null,
        })));
    }

    let (live_source_checked, report) = if let Some(sqlite_path) =
        opt_str(arguments, "source_sqlite_path")
    {
        let checked = check_abs_path(tools, sqlite_path, "source_sqlite_path")?;
        let src = SqliteHanaMirrorSource::open_read_only(&checked).map_err(|e| {
            ToolResult::error(
                format!("failed opening SQLite HANA mirror '{}': {e}", checked.display()),
                "Ensure source_sqlite_path points to a valid read-only SQLite HANA mirror.",
            )
        })?;
        let rep = HanaSandboxStore::compare_vs_source_live(&resolved.db, &src).map_err(|e| {
            ToolResult::error(
                format!("live HANA source comparison failed: {e}"),
                "Verify source_sqlite_path matches the imported MANDT.",
            )
        })?;
        (true, rep)
    } else if let Some(csv_dir) = opt_str(arguments, "source_csv_dir") {
        let checked = check_abs_path(tools, csv_dir, "source_csv_dir")?;
        let src = HanaCsvExportDirSource::open(&checked).map_err(|e| {
            ToolResult::error(
                format!("failed opening HANA CSV export dir '{}': {e}", checked.display()),
                "Ensure source_csv_dir points to a valid HANA CSV export folder.",
            )
        })?;
        let rep = HanaSandboxStore::compare_vs_source_live(&resolved.db, &src).map_err(|e| {
            ToolResult::error(
                format!("live HANA CSV source comparison failed: {e}"),
                "Verify source_csv_dir matches the imported MANDT.",
            )
        })?;
        (true, rep)
    } else {
        let rep = HanaSandboxStore::compare_vs_source(&resolved.db).map_err(|e| {
            ToolResult::error(
                format!("HANA sandbox comparison failed: {e}"),
                "Ensure a HANA sandbox run exists in workspace.sqlite.",
            )
        })?;
        (false, rep)
    };

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": true,
        "run_id": run_meta.as_ref().map(|r| r.report.run_id.as_str()),
        "live_source_checked": live_source_checked,
        "report": report,
    })))
}
