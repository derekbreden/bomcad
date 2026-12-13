//! Horizon 4 & v2 Unified ERP Agent Operator MCP tools (`erp_overview`, `erp_configure`,
//! `erp_what_if`, `erp_atp`, `erp_pick_spare`, `erp_reconcile_hsm`, `erp_copilot_shortage`,
//! `erp_copilot_invoice_match`, `erp_copilot_sap_repair`, `erp_approval_queue`).
//!
//! - When given a **v2 Tenant directory** (`tenant_dir` or `workspace` containing `workspace.sqlite`
//!   without legacy `state/erp_state.json`), every tool queries LIVE v2 `TenantDb` + `MasterStore`
//!   + `StockLedger` + `RemnantLedger` + `BooksWorkspace::open_on_tenant_db` + `ProposalBus` +
//!   `bomcad-mrp` v2 directly.
//! - When given a **legacy v1 Workspace directory** (`state/erp_state.json` / `server.sqlite`),
//!   every tool falls back cleanly to legacy v1 `AppState` so existing v1 workflows stay 100% green.
//! - Every tool is strictly read-only / non-mutating: simulations and copilots fork in-memory event
//!   snapshots without mutating `workspace.sqlite` or `server.sqlite`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use bomcad_books::owner_dashboard;
use bomcad_copilots::shortage::{
    DeterministicShortageV2Request, RealVendorSourcing, VerifiedCrossPlantExcess,
    analyze_shortages_deterministic_v2,
};
use bomcad_copilots::{
    ApprovalQueue, IncomingInvoicePayload, InvoiceMatchRequest, ProposalBus, ProposalKind,
    run_invoice_match_copilot,
};
use bomcad_erp_core::contracts::{ProposalStatus, WorkspaceArea};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventFilter, EventStore, InMemoryEventStore, PartId, PlantId,
    Role, StorageLocation, Unit, VendorId,
};
use bomcad_field::preview_spare_from_3d_pick;
use bomcad_ledger::{RemnantLedger, StockBucket, StockLedger};
use bomcad_master::{
    BomRecord, CustomerRecord, ItemRecord, ListQuery, MasterEntity, MasterStore,
    PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord, SpecialProcurement, VendorRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mcp::ToolResult;
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, MakeOrBuy, MakeOrBuyV2, MrpPart, WhatIfDelta,
    build_md07_cockpit, run_what_if_v2_diff_with_aps,
};
use bomcad_ops::WorkCenterId;
use bomcad_platform_db::{TENANT_DB_FILENAME, TenantDb};
use bomcad_procure::{MatchTolerance, PoLine, PoStatus, PurchaseOrder};
use bomcad_quality::QualityEngine;
use bomcad_sales::{
    AtpQuery, GlobalAtpNetwork, PlantInventorySnapshot, TransferLane, evaluate_atp_ctp,
};
use bomcad_sap_bridge::hana::HanaSandboxStore;
use bomcad_server::{
    AppState, AtpRequest, RunInvoiceMatchInput, RunShortageCopilotInput, ServerConfig,
    WhatIfRequest, compute_overview, inspect_approval_queue, run_cpq_configure,
    run_hsm_reconciliation, run_invoice_match_copilot_live, run_multi_plant_atp,
    run_sap_repair_copilot_live, run_shortage_copilot_live, run_what_if,
};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::books_tools::{is_missing_master_table, opt_str, require_live_tenant_db_read};
use crate::cnc_mrp_hana_tools::{hydrate_live_mrp_v2, run_live_mrp_v2};
use crate::{Out, Tools};

/// Resolves an ERP directory from either `tenant_dir` or `workspace`, classifying whether it is
/// a live v2 single-DB tenant (`workspace.sqlite`) or a legacy v1 workspace (`state/erp_state.json`).
fn resolve_erp_dir(tools: &Tools, arguments: &Map<String, Value>) -> Out<(PathBuf, bool)> {
    let (key, raw) = if let Some(s) = opt_str(arguments, "tenant_dir") {
        ("tenant_dir", s)
    } else if let Some(s) = opt_str(arguments, "workspace") {
        ("workspace", s)
    } else {
        return Err(ToolResult::error(
            "missing required `tenant_dir` (or legacy `workspace`) path",
            "Pass an absolute folder path to a v2 tenant directory (workspace.sqlite) or legacy ERP workspace.",
        ));
    };

    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(ToolResult::error(
            format!("{key} must be an absolute path, not {raw:?}"),
            "Pass the full absolute path to the tenant or workspace folder.",
        ));
    }
    tools
        .folders
        .check(&path)
        .map_err(|next| ToolResult::error(format!("bomcad cannot read {raw}."), next))?;
    if !path.is_dir() {
        return Err(ToolResult::error(
            format!("{raw} is not a folder"),
            "Pass an existing Tenant or Enterprise Workspace directory.",
        ));
    }

    let has_tenant_db = path.join(TENANT_DB_FILENAME).is_file();
    let has_legacy_state =
        path.join("state").join("erp_state.json").is_file() || path.join("server.sqlite").is_file();
    let is_v2 = has_tenant_db && (key == "tenant_dir" || !has_legacy_state);
    Ok((path, is_v2))
}

/// Normalizes `arguments` so `resolve_tenant_db_read` always sees `tenant_dir` even when a caller
/// passed a v2 tenant path via the legacy `workspace` key.
fn normalized_tenant_args(arguments: &Map<String, Value>, dir: &Path) -> Map<String, Value> {
    let mut cloned = arguments.clone();
    cloned.insert(
        "tenant_dir".to_string(),
        Value::String(dir.display().to_string()),
    );
    cloned
}

fn open_workspace(path: &Path) -> Out<AppState> {
    AppState::open(ServerConfig::new(path)).map_err(|e| {
        ToolResult::error(
            format!("could not open ERP workspace {}: {e:#}", path.display()),
            "Ensure the directory is a valid BOMCAD workspace (with workspace.sqlite, server.sqlite, ledger/events/, or state/erp_state.json).",
        )
    })
}

fn count_master_safe<T: MasterEntity>(db: &TenantDb, company: &CompanyCode) -> usize {
    db.with_reader(|conn| {
        match MasterStore::list::<T>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                include_archived: false,
                limit: Some(1),
                offset: 0,
                ..Default::default()
            },
        ) {
            Ok(page) => Ok(page.total as usize),
            Err(err) if is_missing_master_table(&err) => Ok(0),
            Err(err) => Err(err),
        }
    })
    .unwrap_or(0)
}

fn parse_opt_date(arguments: &Map<String, Value>, key: &str) -> Out<Option<NaiveDate>> {
    let Some(raw) = arguments.get(key).and_then(Value::as_str) else {
        return Ok(None);
    };
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
        .map(Some)
        .map_err(|_| {
            ToolResult::error(
                format!("invalid date for `{key}`: {raw:?}"),
                "Use ISO YYYY-MM-DD format (e.g. \"2026-06-15\").",
            )
        })
}

fn parse_req_date(arguments: &Map<String, Value>, key: &str) -> Out<NaiveDate> {
    parse_opt_date(arguments, key)?.ok_or_else(|| {
        ToolResult::error(
            format!("missing required date `{key}`"),
            "Pass an ISO YYYY-MM-DD date string.",
        )
    })
}

fn parse_opt_decimal(arguments: &Map<String, Value>, key: &str) -> Out<Option<Decimal>> {
    let Some(val) = arguments.get(key) else {
        return Ok(None);
    };
    let parsed = match val {
        Value::Number(n) => Decimal::from_str(&n.to_string()),
        Value::String(s) => Decimal::from_str(s.trim()),
        _ => {
            return Err(ToolResult::error(
                format!("`{key}` must be a number or numeric string"),
                "Pass a positive number such as 5 or \"5\".",
            ));
        }
    };
    parsed.map(Some).map_err(|e| {
        ToolResult::error(
            format!("invalid decimal for `{key}`: {e}"),
            "Pass a finite decimal number.",
        )
    })
}

fn to_json_result<T: serde::Serialize>(value: &T) -> Out<ToolResult> {
    let val = serde_json::to_value(value).map_err(|e| {
        ToolResult::error(
            format!("failed serializing ERP tool result: {e}"),
            "Retry or inspect workspace state.",
        )
    })?;
    Ok(ToolResult::Json(val))
}

fn mcp_agent_actor() -> Actor {
    Actor {
        id: "mcp-erp-copilot".to_string(),
        display_name: "BOMCAD MCP ERP Copilot".to_string(),
        roles: vec![Role::Agent],
        allowed_companies: Vec::new(),
        allowed_plants: Vec::new(),
    }
}

fn fork_workspace_store(state: &AppState) -> Out<InMemoryEventStore> {
    let live = state.store();
    InMemoryEventStore::fork_from(&*live).map_err(|e| {
        ToolResult::error(
            format!("failed forking workspace EventStore: {e}"),
            "Ensure the workspace store is readable.",
        )
    })
}

// ============================================================================
// 1. erp_overview
// ============================================================================

/// `erp_overview`: Executive KPIs replayed LIVE from v2 `TenantDb` (or legacy v1 `EventStore` +
/// `state/erp_state.json`).
pub(crate) fn overview(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        return overview_v2(tools, &normalized_tenant_args(arguments, &dir));
    }

    let state = open_workspace(&dir)?;
    let payload = compute_overview(&state).map_err(|e| {
        ToolResult::error(
            format!("failed computing ERP overview: {e}"),
            "Check the workspace's EventStore and state/erp_state.json.",
        )
    })?;
    to_json_result(&payload)
}

fn overview_v2(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let today = Utc::now().date_naive();

    let books_kpis = resolved
        .books_ws
        .as_ref()
        .and_then(|ws| owner_dashboard(ws, today).ok())
        .map(|d| serde_json::to_value(d).unwrap_or(Value::Null));

    let ledger = StockLedger::project(resolved.db.as_ref(), &resolved.company).ok();
    let remnants = RemnantLedger::project_from_store(resolved.db.as_ref(), &resolved.company).ok();

    let (unrestricted_positions, q_stock_positions, inventory_value) = ledger
        .as_ref()
        .map(|l| {
            let mut unr = 0usize;
            let mut q = 0usize;
            let mut val = Decimal::ZERO;
            for pos in l.non_zero_positions() {
                match pos.key.bucket {
                    StockBucket::Unrestricted => unr += 1,
                    StockBucket::ProjectQStock(_) => q += 1,
                    _ => {}
                }
                val += pos.total_value();
            }
            (unr, q, val)
        })
        .unwrap_or((0, 0, Decimal::ZERO));
    let remnant_count = remnants.as_ref().map(|r| r.all().count()).unwrap_or(0);
    let remnant_raw_value = ledger
        .as_ref()
        .map(StockLedger::remnant_raw_value)
        .unwrap_or(Decimal::ZERO);

    let agent = mcp_agent_actor();
    let proposal_summary = ProposalBus::replay(resolved.db.as_ref())
        .map(|bus| bus.summary_for_actor(&agent, Some(&resolved.company)))
        .unwrap_or_default();

    let mut qm = QualityEngine::new("mcp-overview");
    let _ = qm.replay_from_store(resolved.db.as_ref(), Some(&resolved.company));

    let hydrated = hydrate_live_mrp_v2(&resolved.db, &resolved.company, None, today, None)?;
    let mrp_out = run_live_mrp_v2(&hydrated, None)?;
    let md07 = build_md07_cockpit(&mrp_out, None, None);

    let hana_meta = HanaSandboxStore::latest_run_meta(&resolved.db)
        .ok()
        .flatten();

    let open_pos = hydrated
        .master_pos
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
            )
        })
        .count();
    let open_wos = resolved
        .db
        .with_reader(|conn| {
            match MasterStore::list::<WorkOrderRecord>(
                conn,
                &ListQuery {
                    company: Some(resolved.company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(500),
                    ..Default::default()
                },
            ) {
                Ok(page) => Ok(page
                    .items
                    .into_iter()
                    .filter(|w| {
                        matches!(
                            w.data.status,
                            MasterWorkOrderStatus::Planned
                                | MasterWorkOrderStatus::Released
                                | MasterWorkOrderStatus::InProgress
                        )
                    })
                    .count()),
                Err(err) if is_missing_master_table(&err) => Ok(0),
                Err(err) => Err(err),
            }
        })
        .unwrap_or(0);

    Ok(ToolResult::Json(json!({
        "source_mode": "tenant_db_v2",
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "as_of": today.to_string(),
        "currency": hydrated.currency.as_str(),
        "master_counts": {
            "items": count_master_safe::<ItemRecord>(&resolved.db, &resolved.company),
            "customers": count_master_safe::<CustomerRecord>(&resolved.db, &resolved.company),
            "vendors": count_master_safe::<VendorRecord>(&resolved.db, &resolved.company),
            "boms": count_master_safe::<BomRecord>(&resolved.db, &resolved.company),
            "plants": hydrated.plants.len(),
            "open_purchase_orders": open_pos,
            "open_work_orders": open_wos,
            "sales_orders": count_master_safe::<SalesOrderRecord>(&resolved.db, &resolved.company),
        },
        "inventory": {
            "unrestricted_positions": unrestricted_positions,
            "project_q_stock_positions": q_stock_positions,
            "inventory_value": format!("{:.2}", inventory_value),
            "remnant_count": remnant_count,
            "remnant_raw_value": format!("{:.2}", remnant_raw_value),
        },
        "books_dashboard": books_kpis,
        "mrp": {
            "planned_orders": mrp_out.planned_orders.len(),
            "exceptions_total": mrp_out.exceptions.len(),
            "md07_material_rows": md07.rows.len(),
            "excluded_q_stock_count": hydrated.excluded_q_stock_count,
        },
        "quality": {
            "inspections": qm.inspections().len(),
            "ncrs": qm.ncrs().len(),
            "capas": qm.capas().len(),
            "registered_gauges": qm.gauge_registry().len(),
        },
        "proposals": proposal_summary,
        "hana_sandbox": {
            "has_run": hana_meta.is_some(),
            "run_id": hana_meta.as_ref().map(|r| r.report.run_id.as_str()),
            "mandt": hana_meta.as_ref().map(|r| r.report.mandt.as_str()),
        },
    })))
}

// ============================================================================
// 2. erp_configure
// ============================================================================

/// `erp_configure`: Live 3D geometry-coupled CPQ solver + real `bomcad-fit` clearance verification.
pub(crate) fn configure(_tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let family_id = arguments
        .get("family_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolResult::error(
                "missing required `family_id`",
                "Pass \"VT-MCR\" (VoltTrack Motorized Cable Reel) or \"HSM-CFG\" (Kitchen Soda Dispenser).",
            )
        })?;

    let mut selections: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(obj) = arguments.get("selections").and_then(Value::as_object) {
        for (k, v) in obj {
            selections.insert(k.clone(), v.clone());
        }
    }

    let resp = run_cpq_configure(family_id, &selections, None, None).map_err(|e| {
        ToolResult::error(
            format!("CPQ configuration failed: {e}"),
            "Use family_id \"VT-MCR\" or \"HSM-CFG\" with valid characteristic selections.",
        )
    })?;
    to_json_result(&resp)
}

// ============================================================================
// 3. erp_what_if
// ============================================================================

/// `erp_what_if`: Live branchable MRP + Finite-Capacity APS What-If simulation.
pub(crate) fn what_if(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        return what_if_v2(tools, &normalized_tenant_args(arguments, &dir));
    }

    let state = open_workspace(&dir)?;
    let store = state.store();

    let scenario_name = arguments
        .get("scenario_name")
        .and_then(Value::as_str)
        .unwrap_or("MCP What-If Simulation")
        .to_string();

    let req = WhatIfRequest {
        scenario_name,
        rush_part_id: arguments
            .get("rush_part_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        rush_qty: parse_opt_decimal(arguments, "rush_qty")?,
        rush_due_date: parse_opt_date(arguments, "rush_due_date")?,
        rush_plant: arguments
            .get("rush_plant")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        lead_time_part_id: arguments
            .get("lead_time_part_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        lead_time_delta_days: arguments
            .get("lead_time_delta_days")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        outage_work_center: arguments
            .get("outage_work_center")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        outage_start_date: parse_opt_date(arguments, "outage_start_date")?,
        outage_end_date: parse_opt_date(arguments, "outage_end_date")?,
        outage_capacity_minutes: arguments
            .get("outage_capacity_minutes")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
    };

    let res = run_what_if(&state.inner.snapshot, &*store, &req).map_err(|e| {
        ToolResult::error(
            format!("MRP what-if failed: {e}"),
            "Ensure the workspace contains a populated state/erp_state.json with mrp_input.",
        )
    })?;
    to_json_result(&res)
}

fn what_if_v2(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let planning_date =
        parse_opt_date(arguments, "planning_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let rush_plant = opt_str(arguments, "rush_plant");
    let hydrated =
        hydrate_live_mrp_v2(&resolved.db, &resolved.company, rush_plant, planning_date, None)?;

    let scenario_name = opt_str(arguments, "scenario_name")
        .unwrap_or("MCP Live v2 What-If Simulation")
        .to_string();

    let mut deltas = Vec::new();
    if let (Some(pid), Some(qty)) = (
        opt_str(arguments, "rush_part_id"),
        parse_opt_decimal(arguments, "rush_qty")?,
    ) {
        let due = parse_opt_date(arguments, "rush_due_date")?
            .unwrap_or_else(|| planning_date + chrono::Duration::days(14));
        let pl = rush_plant
            .map(PlantId::new)
            .unwrap_or_else(|| hydrated.default_plant.clone());
        deltas.push(WhatIfDelta::AddRushOrder(IndependentDemand {
            id: format!("WHATIF-RUSH-{pid}"),
            part_id: PartId::new(pid),
            plant: pl,
            source: DemandSource::SalesOrder,
            due_date: due,
            qty,
        }));
    }
    if let (Some(pid), Some(extra)) = (
        opt_str(arguments, "lead_time_part_id"),
        arguments
            .get("lead_time_delta_days")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
    ) {
        deltas.push(WhatIfDelta::SupplierLeadTimeSpike {
            part_id: PartId::new(pid),
            extra_lead_days: extra,
        });
    }
    if let (Some(wc), Some(start), Some(end)) = (
        opt_str(arguments, "outage_work_center"),
        parse_opt_date(arguments, "outage_start_date")?,
        parse_opt_date(arguments, "outage_end_date")?,
    ) {
        let cap = arguments
            .get("outage_capacity_minutes")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or(0);
        deltas.push(WhatIfDelta::WorkCenterOutage {
            work_center_id: WorkCenterId::new(wc),
            start_date: start,
            end_date: end,
            reduced_capacity_minutes: cap,
        });
    }

    let result = run_what_if_v2_diff_with_aps(
        scenario_name,
        &hydrated.mrp_v2,
        hydrated.aps_config.as_ref(),
        &deltas,
    )
    .map_err(|e| {
        ToolResult::error(
            format!("live v2 MRP what-if failed: {e}"),
            "Verify parts, BOMs, and dates in workspace.sqlite.",
        )
    })?;

    Ok(ToolResult::Json(json!({
        "source_mode": "tenant_db_v2",
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "planning_date": planning_date.to_string(),
        "deltas_applied": deltas.len(),
        "scenario_name": result.scenario_name,
        "diff": result.diff,
        "baseline_planned_orders": result.baseline_mrp.planned_orders.len(),
        "scenario_planned_orders": result.scenario_mrp.planned_orders.len(),
        "baseline_exceptions": result.baseline_mrp.exceptions.len(),
        "scenario_exceptions": result.scenario_mrp.exceptions.len(),
        "scenario_mrp": result.scenario_mrp,
        "baseline_aps": result.baseline_aps,
        "scenario_aps": result.scenario_aps,
    })))
}

// ============================================================================
// 4. erp_atp
// ============================================================================

/// `erp_atp`: Live Multi-Plant Available-to-Promise / Finite-Capacity Capable-to-Promise.
pub(crate) fn atp(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        return atp_v2(tools, &normalized_tenant_args(arguments, &dir));
    }

    let state = open_workspace(&dir)?;
    let store = state.store();

    let requesting_plant = arguments
        .get("requesting_plant")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolResult::error(
                "missing required `requesting_plant`",
                "Pass a plant code such as \"MX-01\", \"US-01\", or \"DE-01\".",
            )
        })?
        .to_string();
    let part_id = arguments
        .get("part_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolResult::error("missing required `part_id`", "Pass the part ID to promise.")
        })?
        .to_string();
    let quantity = parse_opt_decimal(arguments, "quantity")?.ok_or_else(|| {
        ToolResult::error("missing required `quantity`", "Pass a positive numeric quantity.")
    })?;
    let requested_date = parse_req_date(arguments, "requested_date")?;

    let req = AtpRequest {
        requesting_plant,
        requesting_company: arguments
            .get("requesting_company")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        part_id,
        quantity,
        requested_date,
        request_date: parse_opt_date(arguments, "request_date")?,
        allow_split: arguments
            .get("allow_split")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        allow_ctp: arguments
            .get("allow_ctp")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    };

    let promise = run_multi_plant_atp(&state.inner.snapshot, &*store, &req).map_err(|e| {
        ToolResult::error(
            format!("multi-plant ATP/CTP failed: {e}"),
            "Check requesting_plant and part_id against the workspace's plants and stock ledger.",
        )
    })?;
    to_json_result(&promise)
}

fn atp_v2(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let requesting_plant_str = opt_str(arguments, "requesting_plant").ok_or_else(|| {
        ToolResult::error(
            "missing required `requesting_plant`",
            "Pass a plant code such as \"US-01\" or \"MAIN\".",
        )
    })?;
    let part_id_str = opt_str(arguments, "part_id").ok_or_else(|| {
        ToolResult::error("missing required `part_id`", "Pass the part ID to promise.")
    })?;
    let quantity = parse_opt_decimal(arguments, "quantity")?.ok_or_else(|| {
        ToolResult::error("missing required `quantity`", "Pass a positive numeric quantity.")
    })?;
    let requested_date = parse_req_date(arguments, "requested_date")?;
    let request_date =
        parse_opt_date(arguments, "request_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let allow_split = arguments
        .get("allow_split")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let allow_ctp = arguments
        .get("allow_ctp")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let requesting_company = opt_str(arguments, "requesting_company")
        .map(CompanyCode::new)
        .unwrap_or_else(|| resolved.company.clone());
    let requesting_plant = PlantId::new(requesting_plant_str);

    let hydrated = hydrate_live_mrp_v2(
        &resolved.db,
        &requesting_company,
        Some(requesting_plant_str),
        request_date,
        None,
    )?;
    let ledger = StockLedger::project(resolved.db.as_ref(), &requesting_company).map_err(|e| {
        ToolResult::error(
            format!("failed projecting StockLedger for ATP: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;

    // Collect every known plant across MasterStore, StockLedger, and the requesting plant.
    let mut plant_ids: BTreeSet<PlantId> = BTreeSet::new();
    plant_ids.insert(requesting_plant.clone());
    for pl in &hydrated.plants {
        plant_ids.insert(pl.plant_id.clone());
    }
    for pos in ledger.positions() {
        plant_ids.insert(pos.key.plant.clone());
    }

    let mut network = GlobalAtpNetwork::new();
    for pl_id in &plant_ids {
        let cal = hydrated
            .mrp_v2
            .plant_calendars
            .get(pl_id)
            .cloned()
            .unwrap_or_else(|| hydrated.mrp_v2.calendar.clone());
        let mut snap = PlantInventorySnapshot::from_ledger(&ledger, pl_id.clone(), cal);
        snap.scheduled_receipts = hydrated
            .mrp_v2
            .scheduled_receipts
            .iter()
            .filter(|r| &r.plant == pl_id)
            .cloned()
            .collect();
        snap.mrp_parts = hydrated
            .mrp_v2
            .parts
            .iter()
            .filter(|p| &p.plant == pl_id)
            .map(|p| MrpPart {
                part_id: p.part_id.clone(),
                plant: p.plant.clone(),
                lead_days: p.lead_days,
                safety_stock: p.safety_stock,
                lot_sizing: p.lot_sizing.clone(),
                make_or_buy: match p.make_or_buy {
                    MakeOrBuyV2::Make => MakeOrBuy::Make,
                    MakeOrBuyV2::Buy | MakeOrBuyV2::Transfer { .. } => MakeOrBuy::Buy,
                },
                unit_cost: p.unit_cost,
            })
            .collect();
        snap.bom_edges = hydrated
            .mrp_v2
            .plant_bom_edges
            .iter()
            .filter(|e| &e.plant == pl_id)
            .map(|e| BomEdge {
                parent: e.parent.clone(),
                child: e.child.clone(),
                qty_per: e.qty_per,
                scrap_rate: e.scrap_rate,
            })
            .collect();
        snap.aps_config = hydrated.aps_config.clone();
        network.add_plant(snap);
    }

    // Wire cross-plant transfer lanes from SOBSL=40 settings and between registered peer plants.
    let mut seen_lanes: BTreeSet<(PlantId, PlantId)> = BTreeSet::new();
    for item in hydrated.items_by_id.values() {
        for (to_pl_str, settings) in &item.plant_mrp {
            if matches!(settings.special_procurement, SpecialProcurement::StoTransfer40)
                && let Some(ref src_pl) = settings.source_plant
            {
                let to_pl = PlantId::new(to_pl_str);
                if src_pl != &to_pl && seen_lanes.insert((src_pl.clone(), to_pl.clone())) {
                    network.add_lane(TransferLane {
                        from_plant: src_pl.clone(),
                        from_company: requesting_company.clone(),
                        to_plant: to_pl,
                        to_company: requesting_company.clone(),
                        transit_working_days: settings.lead_time_days.max(1),
                        customs_days: 0,
                        transfer_cost_per_unit: Decimal::ZERO,
                        currency: hydrated.currency,
                        priority: 1,
                    });
                }
            }
        }
    }
    for src_pl in &plant_ids {
        if src_pl != &requesting_plant
            && seen_lanes.insert((src_pl.clone(), requesting_plant.clone()))
        {
            network.add_lane(TransferLane {
                from_plant: src_pl.clone(),
                from_company: requesting_company.clone(),
                to_plant: requesting_plant.clone(),
                to_company: requesting_company.clone(),
                transit_working_days: 2,
                customs_days: 0,
                transfer_cost_per_unit: Decimal::ZERO,
                currency: hydrated.currency,
                priority: 10,
            });
        }
    }

    let query = AtpQuery {
        request_id: format!("MCP-ATP-{part_id_str}"),
        part_id: PartId::new(part_id_str),
        requesting_company: requesting_company.clone(),
        requesting_plant,
        qty: quantity,
        request_date,
        requested_delivery_date: requested_date,
        allow_split,
        allow_ctp,
    };

    let promise = evaluate_atp_ctp(&network, &query).map_err(|e| {
        ToolResult::error(
            format!("live v2 ATP/CTP failed: {e}"),
            "Check requesting_plant and part_id against workspace.sqlite.",
        )
    })?;
    let mut val = serde_json::to_value(&promise).unwrap_or(Value::Null);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("source_mode".to_string(), json!("tenant_db_v2"));
    }
    Ok(ToolResult::Json(val))
}

// ============================================================================
// 5. erp_pick_spare
// ============================================================================

/// `erp_pick_spare`: Live read-only ECO-aware 3D-solid-pick spare-parts & adapter-kit resolver.
pub(crate) fn pick_spare(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        return Err(ToolResult::error(
            "installed-base field asset snapshots (`field_assets`) are not seeded in this v2 TenantDb",
            "Pass a workspace containing field installed-base state (`state/erp_state.json`) or inspect ECO revisions via `eco_blast_radius`.",
        ));
    }

    let state = open_workspace(&dir)?;
    let serial_no = arguments
        .get("serial_no")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolResult::error(
                "missing required `serial_no`",
                "Pass the shipped asset serial number (e.g. \"SN-VT-2016-0042\").",
            )
        })?;
    let picked_solid = arguments
        .get("picked_solid")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolResult::error(
                "missing required `picked_solid`",
                "Pass a 3D solid name or pick selector from <bomcad-viewer> (e.g. \"slip_ring_brush_01@face:3\").",
            )
        })?;
    let as_of = parse_opt_date(arguments, "as_of")?.unwrap_or_else(|| Utc::now().date_naive());

    let assets = state.inner.field_assets.read().map_err(|e| {
        ToolResult::error(format!("internal lock error: {e}"), "Retry the call.")
    })?;
    let asset = assets
        .iter()
        .find(|a| a.serial_no.as_str() == serial_no)
        .ok_or_else(|| {
            ToolResult::error(
                format!("installed asset with serial '{serial_no}' not found"),
                "Check field_assets in the workspace state.",
            )
        })?;

    let catalog = state.inner.snapshot.build_spare_catalog();
    let fx_table = state.inner.snapshot.fx_table();
    let resolution = preview_spare_from_3d_pick(
        asset,
        picked_solid,
        &state.inner.snapshot.supersessions,
        &catalog,
        as_of,
        Some(&fx_table),
    )
    .map_err(|e| {
        ToolResult::error(
            format!("spare-part pick resolution failed: {e}"),
            "Pass a solid name present in the asset's as-built BOM.",
        )
    })?;
    to_json_result(&resolution)
}

// ============================================================================
// 6. erp_reconcile_hsm
// ============================================================================

/// `erp_reconcile_hsm`: Live read-only `homesodamachine` hardware ledger reconciliation.
pub(crate) fn reconcile_hsm(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let raw = arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("BOMCAD_HSM_ROOT")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            ToolResult::error(
                "missing required `path` for homesodamachine ledger reconciliation",
                "Pass an absolute `path` argument to the ledger checkout or set the `BOMCAD_HSM_ROOT` environment variable.",
            )
        })?;
    let path = PathBuf::from(&raw);
    if !path.is_absolute() {
        return Err(ToolResult::error(
            format!("path must be an absolute path, not {raw:?}"),
            "Pass the full absolute path to the homesodamachine checkout.",
        ));
    }
    tools
        .folders
        .check(&path)
        .map_err(|next| ToolResult::error(format!("bomcad cannot read {raw}."), next))?;
    if !path.join("hardware/ledger/materials.json").is_file() {
        return Err(ToolResult::error(
            format!("no homesodamachine hardware/ledger/materials.json found under {raw}"),
            "Pass the root path of the homesodamachine repository.",
        ));
    }

    let report = run_hsm_reconciliation(&path).map_err(|e| {
        ToolResult::error(
            format!("homesodamachine reconciliation failed: {e}"),
            "Verify the hardware/ledger files are readable.",
        )
    })?;
    let mut val = serde_json::to_value(&report).map_err(|e| {
        ToolResult::error(
            format!("failed serializing reconciliation report: {e}"),
            "Retry the call.",
        )
    })?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert("is_clean".into(), json!(report.is_clean()));
    }
    Ok(ToolResult::Json(val))
}

// ============================================================================
// 7. erp_copilot_shortage
// ============================================================================

/// `erp_copilot_shortage`: Runs live Shortage / Reschedule + 3D Substitute Fit Copilot read-only.
pub(crate) fn copilot_shortage(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        return copilot_shortage_v2(tools, &normalized_tenant_args(arguments, &dir));
    }

    let state = open_workspace(&dir)?;
    let forked = fork_workspace_store(&state)?;
    let agent = mcp_agent_actor();

    let input = RunShortageCopilotInput {
        company: arguments
            .get("company")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        plant: arguments
            .get("plant")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        rush_part_id: arguments
            .get("rush_part_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        rush_qty: parse_opt_decimal(arguments, "rush_qty")?,
        rush_due_date: parse_opt_date(arguments, "rush_due_date")?,
        lead_time_delta_days: arguments
            .get("lead_time_delta_days")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        include_3d_substitutes: arguments
            .get("include_3d_substitutes")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    };

    let report = run_shortage_copilot_live(&state, &forked, &agent, &input).map_err(|e| {
        ToolResult::error(
            format!("shortage copilot failed: {e}"),
            "Ensure the workspace contains state/erp_state.json with mrp_input.",
        )
    })?;
    to_json_result(&report)
}

fn copilot_shortage_v2(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let plant_arg = opt_str(arguments, "plant");
    let planning_date =
        parse_opt_date(arguments, "planning_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let mut hydrated =
        hydrate_live_mrp_v2(&resolved.db, &resolved.company, plant_arg, planning_date, None)?;
    let baseline_mrp = run_live_mrp_v2(&hydrated, None)?;

    // Optional rush demand or lead-time delta applied strictly in memory.
    if let (Some(pid), Some(qty)) = (
        opt_str(arguments, "rush_part_id"),
        parse_opt_decimal(arguments, "rush_qty")?,
    ) {
        let due = parse_opt_date(arguments, "rush_due_date")?
            .unwrap_or_else(|| planning_date + chrono::Duration::days(14));
        hydrated.mrp_v2.independent_demands.push(IndependentDemand {
            id: format!("SHORTAGE-RUSH-{pid}"),
            part_id: PartId::new(pid),
            plant: hydrated.default_plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty,
        });
    }
    if let Some(extra_days) = arguments
        .get("lead_time_delta_days")
        .and_then(Value::as_u64)
        .map(|n| n as u32)
        && extra_days > 0
    {
        for p in &mut hydrated.mrp_v2.parts {
            p.lead_days = p.lead_days.saturating_add(extra_days);
        }
    }

    // Populate real per-part vendor sourcing from live MasterStore ItemRecord + PurchaseOrderRecord.
    let mut part_vendors: BTreeMap<PartId, RealVendorSourcing> = BTreeMap::new();
    for po in &hydrated.master_pos {
        for line in &po.lines {
            part_vendors
                .entry(line.item_id.clone())
                .or_insert_with(|| RealVendorSourcing {
                    vendor_id: po.vendor_id.clone(),
                    unit: line.unit,
                    unit_cost: line.unit_cost,
                    currency: po.currency,
                    fx_rate_to_functional: Decimal::ONE,
                    lead_days: hydrated
                        .items_by_id
                        .get(&line.item_id)
                        .and_then(|it| it.plant_mrp.get(po.plant_id.as_str()))
                        .map(|s| s.lead_time_days)
                        .unwrap_or(10),
                    description: Some(line.description.clone()),
                    pir_breaks: Vec::new(),
                });
        }
    }
    for item in hydrated.items_by_id.values() {
        if let Some(settings) = item.plant_mrp.get(hydrated.default_plant.as_str())
            && let Some(ref vid) = settings.preferred_vendor_id
        {
            part_vendors
                .entry(item.id.clone())
                .or_insert_with(|| RealVendorSourcing {
                    vendor_id: vid.clone(),
                    unit: item.base_unit,
                    unit_cost: item.standard_unit_cost_6dp.max(Decimal::ONE),
                    currency: hydrated.currency,
                    fx_rate_to_functional: Decimal::ONE,
                    lead_days: settings.lead_time_days.max(1),
                    description: Some(item.description.clone()),
                    pir_breaks: Vec::new(),
                });
        }
    }

    // Verified cross-plant excess unrestricted stock (STRICTLY excluding ProjectQStock!).
    let ledger = StockLedger::project(resolved.db.as_ref(), &resolved.company).map_err(|e| {
        ToolResult::error(
            format!("failed projecting StockLedger for shortage copilot: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    let mut excess_by_key: BTreeMap<(PlantId, PartId), (Decimal, Decimal, Decimal, StorageLocation, Unit)> =
        BTreeMap::new();
    for pos in ledger.positions() {
        let entry = excess_by_key
            .entry((pos.key.plant.clone(), pos.key.part_id.clone()))
            .or_insert_with(|| {
                (
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    pos.key.storage_location.clone(),
                    pos.base_unit,
                )
            });
        match pos.key.bucket {
            StockBucket::Unrestricted => {
                entry.0 += pos.on_hand;
                entry.1 += pos.reserved;
            }
            StockBucket::ProjectQStock(_) => {
                entry.2 += pos.on_hand;
            }
            _ => {}
        }
    }
    let cross_plant_excess: Vec<VerifiedCrossPlantExcess> = excess_by_key
        .into_iter()
        .filter_map(|((pl, pid), (unr, res, q, sloc, unit))| {
            let excess = (unr - res).max(Decimal::ZERO);
            if excess > Decimal::ZERO {
                Some(VerifiedCrossPlantExcess {
                    from_company: resolved.company.clone(),
                    from_plant: pl,
                    from_storage_location: sloc.clone(),
                    to_storage_location: sloc,
                    part_id: pid,
                    source_unrestricted_qty: unr,
                    source_reserved_qty: res,
                    excess_available_qty: excess,
                    excluded_project_q_qty: q,
                    unit,
                    transit_working_days: 2,
                    transfer_cost_per_unit: Decimal::ZERO,
                    currency: hydrated.currency,
                })
            } else {
                None
            }
        })
        .collect();

    let agent = mcp_agent_actor();
    let req = DeterministicShortageV2Request {
        company: resolved.company.clone(),
        plant: hydrated.default_plant.clone(),
        scope_all_plants: plant_arg.is_none(),
        functional_currency: hydrated.currency,
        mrp_v2: hydrated.mrp_v2,
        baseline_mrp: Some(baseline_mrp),
        aps_config: hydrated.aps_config,
        part_vendors,
        cross_plant_excess,
        explicit_expedite_quotes: Vec::new(),
        substitute_candidates: Vec::new(),
        fit_options: None,
        tenant_slug: Some(resolved.tenant_slug.clone()),
    };

    let report = analyze_shortages_deterministic_v2(&req, &agent).map_err(|e| {
        ToolResult::error(
            format!("live v2 deterministic shortage analysis failed: {e}"),
            "Check items, BOMs, and stock ledger in workspace.sqlite.",
        )
    })?;
    let mut val = serde_json::to_value(&report).unwrap_or(Value::Null);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("source_mode".to_string(), json!("tenant_db_v2"));
    }
    Ok(ToolResult::Json(val))
}

// ============================================================================
// 8. erp_copilot_invoice_match
// ============================================================================

/// `erp_copilot_invoice_match`: Validates & 3-way-matches a raw XML / EDI X12 `810` / SAP IDoc
/// `INVOIC02` supplier invoice against Purchase Orders in an isolated fork.
pub(crate) fn copilot_invoice_match(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        return copilot_invoice_match_v2(tools, &normalized_tenant_args(arguments, &dir));
    }

    let state = open_workspace(&dir)?;
    let forked = fork_workspace_store(&state)?;
    let agent = mcp_agent_actor();

    let input = RunInvoiceMatchInput {
        format: arguments
            .get("format")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        payload: arguments
            .get("payload")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        sample_filename: arguments
            .get("sample_filename")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        company: arguments
            .get("company")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        plant: arguments
            .get("plant")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        po_id_hint: arguments
            .get("po_id_hint")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        vendor_id: arguments
            .get("vendor_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        posting_date: parse_opt_date(arguments, "posting_date")?,
        price_tolerance_pct: parse_opt_decimal(arguments, "price_tolerance_pct")?,
        qty_tolerance_pct: parse_opt_decimal(arguments, "qty_tolerance_pct")?,
    };

    let report = run_invoice_match_copilot_live(&state, &forked, &agent, &input).map_err(|e| {
        ToolResult::error(
            format!("invoice 3-way match copilot failed: {e}"),
            "Pass a raw XRechnung XML, CFDI 4.0 XML, EDI X12 810, or SAP IDoc INVOIC02 payload (or sample_filename).",
        )
    })?;
    to_json_result(&report)
}

fn copilot_invoice_match_v2(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let raw_payload = opt_str(arguments, "payload").ok_or_else(|| {
        ToolResult::error(
            "missing `payload` for v2 invoice 3-way match",
            "Pass raw XML (XRechnung / CFDI 4.0), EDI X12 810, or SAP IDoc INVOIC02 content in `payload`.",
        )
    })?;
    let format = opt_str(arguments, "format")
        .unwrap_or_else(|| {
            if raw_payload.contains("cfdi:") || raw_payload.contains("Comprobante") {
                "cfdi"
            } else if raw_payload.contains("ISA*") {
                "x12_810"
            } else if raw_payload.contains("EDI_DC40") || raw_payload.contains("E1EDK01") {
                "idoc_invoic02"
            } else {
                "xrechnung"
            }
        })
        .trim()
        .to_ascii_lowercase();

    let incoming = match format.as_str() {
        "xrechnung" | "ubl" | "xrechnung_ubl" => {
            IncomingInvoicePayload::XRechnungUblXml(raw_payload.as_bytes().to_vec())
        }
        "cfdi" | "cfdi40" | "mx_cfdi" => {
            IncomingInvoicePayload::Cfdi40Xml(raw_payload.as_bytes().to_vec())
        }
        "x12" | "x12_810" | "edi_x12_810" => {
            IncomingInvoicePayload::EdiX12_810(raw_payload.to_string())
        }
        "idoc" | "idoc_invoic02" | "invoic02" => {
            IncomingInvoicePayload::SapIdocInvoic02(raw_payload.to_string())
        }
        other => {
            return Err(ToolResult::error(
                format!("unsupported invoice format '{other}'"),
                "Use format: \"xrechnung\", \"cfdi\", \"x12_810\", or \"idoc_invoic02\".",
            ));
        }
    };

    let forked = InMemoryEventStore::fork_from(resolved.db.as_ref()).map_err(|e| {
        ToolResult::error(
            format!("failed forking TenantDb EventStore: {e}"),
            "Ensure workspace.sqlite is readable.",
        )
    })?;

    // Hydrate live PurchaseOrders from EventStore + MasterStore.
    let mut purchase_orders = Vec::new();
    let mut seen_pos = BTreeSet::new();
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
            seen_pos.insert(po.id.clone());
            purchase_orders.push(po);
        }
    }
    if let Ok(master_pos) = resolved.db.with_reader(|conn| {
        match MasterStore::list::<PurchaseOrderRecord>(
            conn,
            &ListQuery {
                company: Some(resolved.company.as_str().to_string()),
                include_archived: false,
                limit: Some(500),
                ..Default::default()
            },
        ) {
            Ok(p) => Ok(p.items.into_iter().map(|s| s.data).collect::<Vec<_>>()),
            Err(err) if is_missing_master_table(&err) => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }) {
        for mpo in master_pos {
            if seen_pos.contains(&mpo.id) {
                continue;
            }
            let lines = mpo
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
            purchase_orders.push(PurchaseOrder {
                id: mpo.id,
                company: mpo.company,
                plant: mpo.plant_id,
                vendor_id: mpo.vendor_id,
                currency: mpo.currency,
                functional_currency: mpo.currency,
                fx_rate_to_functional: Decimal::ONE,
                status: match mpo.status {
                    PurchaseOrderStatus::Issued => PoStatus::Approved,
                    PurchaseOrderStatus::PartiallyReceived => PoStatus::PartiallyReceived,
                    PurchaseOrderStatus::Received | PurchaseOrderStatus::Closed => PoStatus::Closed,
                    PurchaseOrderStatus::Cancelled => PoStatus::Cancelled,
                    PurchaseOrderStatus::Draft => PoStatus::Draft,
                },
                rfq_id: None,
                created_by: "master_store".to_string(),
                approved_by: None,
                created_at: Utc::now(),
                approved_at: None,
                lines,
                receipts: Vec::new(),
                cancel_reason: None,
            });
        }
    }

    let price_pct = parse_opt_decimal(arguments, "price_tolerance_pct")?
        .unwrap_or_else(|| Decimal::new(5, 2));
    let qty_pct = parse_opt_decimal(arguments, "qty_tolerance_pct")?
        .unwrap_or_else(|| Decimal::new(2, 2));
    let tolerance = MatchTolerance::new(qty_pct, price_pct, Decimal::from(5)).map_err(|e| {
        ToolResult::error(
            format!("invalid 3-way match tolerance: {e}"),
            "Use non-negative fractional tolerances (e.g. 0.05 for 5%).",
        )
    })?;

    let req = InvoiceMatchRequest {
        company: resolved.company.clone(),
        plant: opt_str(arguments, "plant").map(PlantId::new),
        functional_currency: Currency::USD,
        posting_date: parse_opt_date(arguments, "posting_date")?
            .unwrap_or_else(|| Utc::now().date_naive()),
        tolerance,
        payload: incoming,
        purchase_orders,
        po_id_hint: opt_str(arguments, "po_id_hint").map(ToOwned::to_owned),
        vendor_id_override: opt_str(arguments, "vendor_id").map(VendorId::new),
        vendor_tax_id_map: BTreeMap::new(),
        fx_rate_override: None,
    };

    let agent = mcp_agent_actor();
    let mut queue = ApprovalQueue::new();
    let report = run_invoice_match_copilot(&req, &mut queue, &forked, &agent).map_err(|e| {
        ToolResult::error(
            format!("live v2 invoice 3-way match failed: {e}"),
            "Check XML/EDI payload syntax and PO references.",
        )
    })?;
    let mut val = serde_json::to_value(&report).unwrap_or(Value::Null);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("source_mode".to_string(), json!("tenant_db_v2"));
    }
    Ok(ToolResult::Json(val))
}

// ============================================================================
// 9. erp_copilot_sap_repair
// ============================================================================

/// `erp_copilot_sap_repair`: Synthesizes SAP S/4HANA + Business One dirty-data repair proposals
/// (or live HANA Sandbox reconciliation status on v2 tenants) in an isolated non-mutating view.
pub(crate) fn copilot_sap_repair(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        let resolved = require_live_tenant_db_read(tools, &normalized_tenant_args(arguments, &dir))?;
        let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db)
            .ok()
            .flatten();
        let coverage = HanaSandboxStore::latest_coverage(&resolved.db)
            .ok()
            .flatten();
        let compare = HanaSandboxStore::compare_vs_source(&resolved.db).ok();
        return Ok(ToolResult::Json(json!({
            "source_mode": "tenant_db_v2",
            "company": resolved.company.as_str(),
            "tenant_slug": resolved.tenant_slug,
            "has_hana_run": run_meta.is_some(),
            "run": run_meta,
            "coverage": coverage,
            "source_compare": compare,
            "proposals": [],
            "next_step": "Use `hana_coverage`, `hana_lineage`, `hana_search_extensions`, and `hana_compare_source` for deep SAP HANA sandbox inspection.",
        })));
    }

    let state = open_workspace(&dir)?;
    let forked = fork_workspace_store(&state)?;
    let agent = mcp_agent_actor();

    let report = run_sap_repair_copilot_live(&state, &forked, &agent).map_err(|e| {
        ToolResult::error(
            format!("SAP dirty-data repair copilot failed: {e}"),
            "Ensure the workspace contains sap/s4/*.csv, sap/b1/*.csv, or state/erp_state.json sap_audit.",
        )
    })?;
    to_json_result(&report)
}

// ============================================================================
// 10. erp_approval_queue
// ============================================================================

/// `erp_approval_queue`: Inspects pending, approved, executed, and rejected proposals replayed
/// live from v2 `TenantDb`'s `ProposalBus` (or legacy v1 `ApprovalQueue`).
pub(crate) fn approval_queue(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (dir, is_v2) = resolve_erp_dir(tools, arguments)?;
    if is_v2 {
        return approval_queue_v2(tools, &normalized_tenant_args(arguments, &dir));
    }

    let state = open_workspace(&dir)?;
    let store = state.store();

    let view = inspect_approval_queue(
        &*store,
        arguments.get("status").and_then(Value::as_str),
        arguments.get("copilot").and_then(Value::as_str),
        arguments.get("company").and_then(Value::as_str),
    )
    .map_err(|e| {
        ToolResult::error(
            format!("failed inspecting ERP approval queue: {e}"),
            "Check status/copilot/company filters and workspace EventStore.",
        )
    })?;
    to_json_result(&view)
}

fn approval_queue_v2(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let bus = ProposalBus::replay(resolved.db.as_ref()).map_err(|e| {
        ToolResult::error(
            format!("failed replaying live v2 ProposalBus: {e}"),
            "Ensure workspace.sqlite is readable.",
        )
    })?;

    let status_filter = opt_str(arguments, "status").and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
        "draft" => Some(ProposalStatus::Draft),
        "verified" => Some(ProposalStatus::Verified),
        "pending" | "pending_approval" => Some(ProposalStatus::PendingApproval),
        "approved" => Some(ProposalStatus::Approved),
        "rejected" => Some(ProposalStatus::Rejected),
        "executed" => Some(ProposalStatus::Executed),
        _ => None,
    });
    let area_filter = opt_str(arguments, "area").and_then(|a| match a.trim().to_ascii_lowercase().as_str() {
        "books" => Some(WorkspaceArea::Books),
        "operations" | "ops" => Some(WorkspaceArea::Operations),
        "engineering" | "eng" => Some(WorkspaceArea::Engineering),
        _ => None,
    });
    let kind_filter = opt_str(arguments, "copilot")
        .or_else(|| opt_str(arguments, "kind"))
        .map(|s| s.trim().to_ascii_lowercase());
    let company_filter = opt_str(arguments, "company").map(CompanyCode::new);

    let agent = mcp_agent_actor();
    let summary = bus.summary_for_actor(&agent, company_filter.as_ref());
    let proposals: Vec<_> = bus
        .list_filtered(&agent, area_filter, status_filter, company_filter.as_ref())
        .into_iter()
        .filter(|p| {
            kind_filter.as_deref().is_none_or(|kf| {
                p.kind.eq_ignore_ascii_case(kf)
                    || ProposalKind::parse(&p.kind)
                        .is_some_and(|pk| pk.as_str().eq_ignore_ascii_case(kf))
            })
        })
        .collect();

    Ok(ToolResult::Json(json!({
        "source_mode": "tenant_db_v2",
        "company": company_filter
            .as_ref()
            .map(CompanyCode::as_str)
            .unwrap_or(resolved.company.as_str()),
        "tenant_slug": resolved.tenant_slug,
        "summary": summary,
        "total": proposals.len(),
        "proposals": proposals,
    })))
}
