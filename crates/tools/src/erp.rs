//! Horizon 4 ERP Agent Operator MCP tools (`erp_overview`, `erp_configure`, `erp_what_if`,
//! `erp_atp`, `erp_pick_spare`, `erp_reconcile_hsm`, `erp_copilot_shortage`,
//! `erp_copilot_invoice_match`, `erp_copilot_sap_repair`, `erp_approval_queue`).
//!
//! Every tool is strictly read-only / non-mutating: simulations and copilots fork in-memory event
//! snapshots, 3D spare picks preview without mutating history, and `homesodamachine` reconciliation
//! ingests into an isolated temporary store.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use bomcad_erp_core::{Actor, InMemoryEventStore, Role};
use bomcad_field::preview_spare_from_3d_pick;
use bomcad_mcp::ToolResult;
use bomcad_server::{
    AppState, AtpRequest, RunInvoiceMatchInput, RunShortageCopilotInput, ServerConfig,
    WhatIfRequest, compute_overview, inspect_approval_queue, run_cpq_configure,
    run_hsm_reconciliation, run_invoice_match_copilot_live, run_multi_plant_atp,
    run_sap_repair_copilot_live, run_shortage_copilot_live, run_what_if,
};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::{Out, Tools};

fn require_abs_dir(tools: &Tools, arguments: &Map<String, Value>, key: &str) -> Out<PathBuf> {
    let raw = arguments
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolResult::error(format!("missing required `{key}` path"), "Pass an absolute folder path."))?;
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(ToolResult::error(
            format!("{key} must be an absolute path, not {raw:?}"),
            "Pass the full absolute path to the workspace folder.",
        ));
    }
    tools
        .folders
        .check(&path)
        .map_err(|next| ToolResult::error(format!("bomcad cannot read {raw}."), next))?;
    if !path.is_dir() {
        return Err(ToolResult::error(
            format!("{raw} is not a folder"),
            "Pass an existing Enterprise Workspace or project directory.",
        ));
    }
    Ok(path)
}

fn open_workspace(path: &Path) -> Out<AppState> {
    AppState::open(ServerConfig::new(path)).map_err(|e| {
        ToolResult::error(
            format!("could not open ERP workspace {}: {e:#}", path.display()),
            "Ensure the directory is a valid BOMCAD workspace (with server.sqlite, ledger/events/, or state/erp_state.json).",
        )
    })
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

/// `erp_overview`: Executive KPIs replayed LIVE from `EventStore` and `state/erp_state.json`.
pub(crate) fn overview(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;
    let payload = compute_overview(&state).map_err(|e| {
        ToolResult::error(
            format!("failed computing ERP overview: {e}"),
            "Check the workspace's EventStore and state/erp_state.json.",
        )
    })?;
    to_json_result(&payload)
}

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

/// `erp_what_if`: Live branchable MRP + Finite-Capacity APS What-If simulation (`InMemoryEventStore::fork_from`).
pub(crate) fn what_if(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;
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

/// `erp_atp`: Live Multi-Plant Available-to-Promise / Finite-Capacity Capable-to-Promise across plants.
pub(crate) fn atp(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;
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

/// `erp_pick_spare`: Live read-only ECO-aware 3D-solid-pick spare-parts & adapter-kit resolver.
pub(crate) fn pick_spare(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;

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
        ToolResult::error(
            format!("internal lock error: {e}"),
            "Retry the call.",
        )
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

/// `erp_copilot_shortage`: Runs live Shortage / Reschedule + Real 3D Substitute Fit Copilot in an
/// isolated in-memory fork, returning synthesized proposals and real `bomcad-fit` 3D evidence.
pub(crate) fn copilot_shortage(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;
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

/// `erp_copilot_invoice_match`: Validates & 3-way-matches a raw XML / EDI X12 `810` / SAP IDoc
/// `INVOIC02` supplier invoice against workspace Purchase Orders in an isolated fork.
pub(crate) fn copilot_invoice_match(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;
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

/// `erp_copilot_sap_repair`: Synthesizes SAP S/4HANA + Business One dirty-data repair proposals
/// from workspace SAP extracts or shadow audit anomalies in an isolated fork.
pub(crate) fn copilot_sap_repair(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;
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

/// `erp_approval_queue`: Inspects pending, approved, executed, and rejected copilot proposals
/// replayed live from a workspace's EventStore.
pub(crate) fn approval_queue(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let workspace = require_abs_dir(tools, arguments, "workspace")?;
    let state = open_workspace(&workspace)?;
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
