//! Wave 10 Deep SAP Interactive Transactions & Material Master 360° HTTP endpoints.
//!
//! All 9 endpoints execute 100% live Rust domain engines (`bomcad-ledger`, `bomcad-finance`,
//! `bomcad-procure`, `bomcad-mrp`, `bomcad-ops`, `bomcad-sales`, `bomcad-sap-bridge`) over the
//! workspace `EventStore`, enforcing strict RBAC (`Authorizer` + company/plant scope), `OB52`
//! fiscal period locks, exact `Decimal` arithmetic, and zero-variance MATDOC == ACDOCA parity.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use bomcad_erp_core::{
    AccountCode, Actor, CompanyCode, CostCenter, Currency, ErpError, EventFilter, EventId,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, LotId, PartId, PeriodStatus, Permission,
    PlantId, Qty, Role, StorageLocation, Unit, VendorId, WbsId, accounts,
};
use bomcad_finance::{
    BomComponent, CostingCatalog, FinanceEngine, PartCostInput, RoutingStep,
    period_average_fx_rate, rollup_standard_cost_with_fx,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, MovementType,
    PartValuationConfig, StockBucket, StockEventPayload, StockKey, StockLedger, StockPosition,
    ValuationMethod,
};
use bomcad_mrp::run_mrp;
use bomcad_procure::{
    GoodsReceipt, GoodsReceiptLineInput, GoodsReceiptRequest, PoLine, PoStatus, PurchaseOrder,
};
use bomcad_sales::SalesOrderStatus;
use chrono::{Datelike, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ops_api::{
    decimal_from_json, deserialize_decimal_flex, deserialize_opt_decimal_flex,
    filter_sap_audit_value_for_actor, safe_join_under, scope_mrp_input_for_actor,
};
use crate::rbac::{
    authorize, authorize_any_company, extract_actor_for_state, is_agent_or_auditor_only,
};
use crate::state::{AppState, CpqCacheDirStatus, verify_confined_real_dir};

type ApiResult = Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)>;

const WRITER_ID: &str = "bomcad-server";

fn ok_json<T: Serialize>(data: T) -> ApiResult {
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "data": data,
        })),
    ))
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({
            "ok": false,
            "error": msg.into(),
        })),
    )
}

fn map_rbac_err((status, msg): (StatusCode, String)) -> (StatusCode, Json<Value>) {
    err_json(status, msg)
}

fn closed_period_msg(period: &str, open_hint: &str) -> String {
    format!("Fiscal period {period} is closed (OB52); post in an open period (e.g. {open_hint})")
}

fn default_open_posting_date(state: &AppState) -> NaiveDate {
    let next_yr = state.inner.snapshot.fiscal_year + 1;
    NaiveDate::from_ymd_opt(next_yr, 1, 5)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2027, 1, 5).expect("valid fallback date"))
}

fn default_open_period_hint(state: &AppState) -> String {
    FiscalPeriod::from_date(default_open_posting_date(state)).key()
}

fn map_phase3_erp_err(err: ErpError, open_hint: &str) -> (StatusCode, Json<Value>) {
    match err {
        ErpError::Unauthorized { .. } => err_json(StatusCode::FORBIDDEN, err.to_string()),
        ErpError::NotFound(_) => err_json(StatusCode::NOT_FOUND, err.to_string()),
        ErpError::ConcurrencyConflict { .. } => err_json(StatusCode::CONFLICT, err.to_string()),
        ErpError::ClosedPeriod { period, .. } => err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            closed_period_msg(&period, open_hint),
        ),
        ErpError::UnbalancedJournal { .. } => {
            err_json(StatusCode::UNPROCESSABLE_ENTITY, err.to_string())
        }
        ErpError::Validation(msg) if msg.to_ascii_lowercase().contains("already been reversed") => {
            err_json(StatusCode::CONFLICT, msg)
        }
        ErpError::Validation(_)
        | ErpError::InvalidCurrency(_)
        | ErpError::CurrencyMismatch { .. }
        | ErpError::DimensionMismatch { .. }
        | ErpError::UnknownUnit(_)
        | ErpError::MissingFxRate { .. } => {
            err_json(StatusCode::UNPROCESSABLE_ENTITY, err.to_string())
        }
        ErpError::Io(_)
        | ErpError::Serialization(_)
        | ErpError::Storage(_)
        | ErpError::Sqlite(_) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

/// Registers all Wave 10 Phase 3 SAP Interactive Transaction & Material Master 360° routes.
pub fn attach_phase3_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // 1 & 2. MM03 Material Master Directory + 360° Cockpit (CS03/CS15/CK11N/MD04/3D)
        .route("/api/parts", get(api_parts_directory))
        .route("/api/parts/{part_id}/360", get(api_part_360))
        // 3, 4, 5 & 6. ACDOCA/FB03 Explorer, FB01/FB50 Live Journal, FB08 Reversal, OB52 + FAGL_FCV
        .route(
            "/api/finance/journal",
            get(api_finance_journal_list).post(api_finance_journal_post),
        )
        .route(
            "/api/finance/journal/{id}/reverse",
            post(api_finance_journal_reverse),
        )
        .route("/api/finance/periods", get(api_finance_periods))
        // 7 & 8. ME21N Create/Approve PO + MIGO 101 Live Goods Receipt
        .route("/api/procure/orders", post(api_procure_create_order))
        .route("/api/procure/receive", post(api_procure_receive))
        // 9. Cross-Plant S/4 -> B1 Intercompany Stock Transfer Rescue (641 + 101-STO)
        .route("/api/sales/sto-rescue", post(api_sales_sto_rescue))
}

// ============================================================================
// Shared Domain Helpers (Live PO Replay, Parts.json, Mesh Resolution, Policy)
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsJsonCatalog {
    #[serde(default)]
    parts: Vec<PartsJsonEntry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsJsonEntry {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    models: Vec<PartsJsonModel>,
    #[serde(default)]
    bom: Vec<PartsJsonBomLine>,
    #[serde(default)]
    buy: Vec<PartsJsonBuyOption>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsJsonModel {
    #[serde(default)]
    file: String,
}

#[derive(Debug, Clone, Deserialize)]
struct PartsJsonBomLine {
    part: String,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    quantity: Decimal,
    #[serde(default)]
    unit: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsJsonBuyOption {
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    price: Option<Decimal>,
}

fn load_parts_json_map(workspace: &Path) -> BTreeMap<String, PartsJsonEntry> {
    let mut map = BTreeMap::new();
    let path = workspace.join("parts.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return map;
    };
    let Ok(catalog) = serde_json::from_str::<PartsJsonCatalog>(&raw) else {
        return map;
    };
    for entry in catalog.parts {
        let id = entry.id.trim().to_string();
        if !id.is_empty() {
            map.insert(id, entry);
        }
    }
    map
}

fn fmt_money_dp(amount: Decimal, currency: Currency) -> String {
    let dp = currency.minor_units();
    let rounded = amount.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    format!("{rounded:.prec$}", prec = dp as usize)
}

fn list_cad_mesh_files(state: &AppState) -> Vec<String> {
    let mut names = BTreeSet::new();
    let canon_ws = fs::canonicalize(&state.inner.workspace)
        .unwrap_or_else(|_| state.inner.workspace.clone());
    let cad_dir = canon_ws.join("cad");

    let mut verified_dirs = Vec::with_capacity(2);
    if let Some(canon_cad) = verify_confined_real_dir(&cad_dir, &canon_ws) {
        verified_dirs.push(canon_cad);
    }
    if let CpqCacheDirStatus::Valid(cpq_dir) = state.verify_cpq_cache_dir() {
        verified_dirs.push(cpq_dir);
    }

    for dir in &verified_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                let lower = fname.to_ascii_lowercase();
                if (lower.ends_with(".mesh") || lower.ends_with(".glb") || lower.ends_with(".gltf"))
                    && let Some(resolved) = safe_join_under(dir, fname)
                    && resolved.is_file()
                {
                    names.insert(fname.to_string());
                }
            }
        }
    }
    names.into_iter().collect()
}

fn cad_url_for_path(raw: &str) -> String {
    if raw.starts_with("/cad/") {
        return raw.to_string();
    }
    let basename = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw);
    format!("/cad/{basename}")
}

fn resolve_mesh_url_for_part(
    state: &AppState,
    actor: &Actor,
    part_id: &str,
    parts_json: &BTreeMap<String, PartsJsonEntry>,
    cad_files: &[String],
) -> Option<String> {
    let available: BTreeSet<&str> = cad_files.iter().map(String::as_str).collect();
    let verify_file = |raw: &str| -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.contains("..")
            || trimmed.contains('\0')
            || trimmed.contains('\\')
        {
            return None;
        }
        let base = Path::new(trimmed).file_name()?.to_str()?;
        if base.is_empty()
            || base.contains('/')
            || base.contains('\\')
            || base.contains("..")
            || base.contains('\0')
        {
            return None;
        }
        let lower = base.to_ascii_lowercase();
        if !(lower.ends_with(".mesh") || lower.ends_with(".glb") || lower.ends_with(".gltf")) {
            return None;
        }
        if available.contains(base) {
            Some(cad_url_for_path(base))
        } else {
            None
        }
    };

    if let Some(entry) = parts_json.get(part_id) {
        for m in &entry.models {
            if let Some(url) = verify_file(&m.file) {
                return Some(url);
            }
        }
    }

    let snap = &state.inner.snapshot;
    for eco in &snap.ecos {
        if eco.part_id.as_str() == part_id && actor.can_access_scope(&eco.company, Some(&eco.plant))
        {
            if let Some(pair) = snap.eco_meshes.get(eco.id.as_str()) {
                if let Some(url) = verify_file(&pair.after_mesh)
                    .or_else(|| verify_file(&pair.before_mesh))
                {
                    return Some(url);
                }
            }
            if let Some(ref scene) = eco.after_scene
                && let Some(url) = verify_file(&scene.path)
            {
                return Some(url);
            }
        }
    }

    if let Ok(assets) = state.inner.field_assets.read() {
        for asset in assets.iter() {
            if asset.part_id.as_str() == part_id
                && actor.can_access_scope(&asset.company, Some(&asset.plant))
                && let Some(url) = verify_file(&asset.assembly_3d_path)
            {
                return Some(url);
            }
        }
    }

    let slug = part_id.to_ascii_lowercase().replace('_', "-");
    for fname in cad_files {
        let stem = Path::new(fname)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if stem == slug {
            return Some(format!("/cad/{fname}"));
        }
    }
    None
}

#[derive(Debug, Deserialize)]
struct SnapshotPoReceivedOverlay {
    receipt: GoodsReceipt,
}

#[derive(Debug, Deserialize)]
struct SnapshotPoApprovedOverlay {
    approved_by: String,
    approved_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
struct SnapshotPoInvoiceMatchedOverlay {
    invoice_id: String,
    #[serde(default)]
    line_invoiced_qtys: Vec<(u32, Decimal)>,
}

#[derive(Debug, Deserialize)]
struct SnapshotPoCancelledOverlay {
    reason: String,
}

/// Replays all live `po.*` events from `EventStore` overlaid onto `snapshot.purchase_orders`,
/// scoped strictly to `actor`'s authorized companies and plants.
pub fn live_purchase_orders_for_actor(state: &AppState, actor: &Actor) -> Vec<PurchaseOrder> {
    let store = state.store();
    let mut by_key: BTreeMap<(CompanyCode, String), PurchaseOrder> = BTreeMap::new();
    for po in &state.inner.snapshot.purchase_orders {
        by_key.insert((po.company.clone(), po.id.clone()), po.clone());
    }

    if let Ok(po_events) = store.query(&EventFilter {
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    }) {
        let mut keys: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
        let mut events_by_key: BTreeMap<(CompanyCode, String), Vec<bomcad_erp_core::EventEnvelope>> =
            BTreeMap::new();
        for ev in po_events {
            let key = (ev.company.clone(), ev.aggregate_id.clone());
            keys.insert(key.clone());
            events_by_key.entry(key).or_default().push(ev);
        }
        for (co, po_id) in keys {
            if let Ok(replayed) = PurchaseOrder::replay_from_store_for_company(&*store, &co, &po_id)
            {
                by_key.insert((co, po_id), replayed);
            } else if let Some(snap_po) = by_key.get_mut(&(co.clone(), po_id.clone()))
                && let Some(evs) = events_by_key.get_mut(&(co, po_id))
            {
                // Causally sort snapshot PO lifecycle events so out-of-order `occurred_at`
                // timestamps (e.g. backdated receipts or late crash-recovery) never scramble state.
                evs.sort_by(|a, b| {
                    a.recorded_at
                        .cmp(&b.recorded_at)
                        .then(a.seq.unwrap_or(u64::MAX).cmp(&b.seq.unwrap_or(u64::MAX)))
                        .then(a.id.cmp(&b.id))
                });
                let mut seen_invoices: BTreeSet<String> = BTreeSet::new();
                for ev in evs.iter() {
                    if ev.company != snap_po.company || ev.plant.as_ref() != Some(&snap_po.plant) {
                        continue;
                    }
                    match ev.event_type.as_str() {
                        "po.approved" => {
                            if let Ok(p) =
                                serde_json::from_value::<SnapshotPoApprovedOverlay>(ev.payload.clone())
                            {
                                if snap_po.status == PoStatus::Draft {
                                    snap_po.status = PoStatus::Approved;
                                }
                                snap_po.approved_by = Some(p.approved_by);
                                snap_po.approved_at = Some(p.approved_at);
                            }
                        }
                        "po.received" => {
                            if let Ok(p) =
                                serde_json::from_value::<SnapshotPoReceivedOverlay>(ev.payload.clone())
                            {
                                if snap_po.receipts.iter().any(|r| r.gr_id == p.receipt.gr_id) {
                                    continue;
                                }
                                for gl in &p.receipt.lines {
                                    if let Some(l) =
                                        snap_po.lines.iter_mut().find(|l| l.line_no == gl.po_line_no)
                                    {
                                        l.received_qty =
                                            l.received_qty.saturating_add(gl.quantity_received);
                                    }
                                }
                                snap_po.receipts.push(p.receipt);
                                if !matches!(
                                    snap_po.status,
                                    PoStatus::Invoiced | PoStatus::Closed | PoStatus::Cancelled
                                ) {
                                    let all_received = !snap_po.lines.is_empty()
                                        && snap_po.lines.iter().all(|l| l.open_qty().is_zero());
                                    let any_received = snap_po
                                        .lines
                                        .iter()
                                        .any(|l| l.received_qty > Decimal::ZERO);
                                    let all_invoiced = all_received
                                        && (!seen_invoices.is_empty()
                                            || snap_po
                                                .lines
                                                .iter()
                                                .any(|l| l.invoiced_qty > Decimal::ZERO))
                                        && snap_po
                                            .lines
                                            .iter()
                                            .all(|l| l.invoiced_qty >= l.received_qty);
                                    if all_invoiced {
                                        snap_po.status = PoStatus::Invoiced;
                                    } else if all_received {
                                        snap_po.status = PoStatus::Received;
                                    } else if any_received {
                                        snap_po.status = PoStatus::PartiallyReceived;
                                    }
                                }
                            }
                        }
                        "po.invoice_matched" => {
                            if let Ok(p) = serde_json::from_value::<SnapshotPoInvoiceMatchedOverlay>(
                                ev.payload.clone(),
                            ) {
                                if !seen_invoices.insert(p.invoice_id) {
                                    continue;
                                }
                                for (line_no, qty) in p.line_invoiced_qtys {
                                    if let Some(l) =
                                        snap_po.lines.iter_mut().find(|l| l.line_no == line_no)
                                    {
                                        l.invoiced_qty = l.invoiced_qty.saturating_add(qty);
                                    }
                                }
                                if !matches!(snap_po.status, PoStatus::Closed | PoStatus::Cancelled)
                                {
                                    let all_received = !snap_po.lines.is_empty()
                                        && snap_po.lines.iter().all(|l| l.open_qty().is_zero());
                                    let all_invoiced = !snap_po.lines.is_empty()
                                        && snap_po
                                            .lines
                                            .iter()
                                            .all(|l| l.invoiced_qty >= l.received_qty);
                                    if all_received && all_invoiced {
                                        snap_po.status = PoStatus::Invoiced;
                                    }
                                }
                            }
                        }
                        "po.closed" => {
                            if snap_po.status != PoStatus::Cancelled {
                                snap_po.status = PoStatus::Closed;
                            }
                        }
                        "po.cancelled" => {
                            if snap_po.status != PoStatus::Closed {
                                snap_po.status = PoStatus::Cancelled;
                            }
                            if let Ok(p) =
                                serde_json::from_value::<SnapshotPoCancelledOverlay>(ev.payload.clone())
                            {
                                snap_po.cancel_reason = Some(p.reason);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    let mut out: Vec<PurchaseOrder> = by_key
        .into_values()
        .filter(|po| actor.can_access_scope(&po.company, Some(&po.plant)))
        .collect();
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
    out
}

fn company_functional_currency(state: &AppState, store: &dyn EventStore, co: &CompanyCode) -> Currency {
    if let Some(prof) = state
        .inner
        .snapshot
        .companies
        .iter()
        .find(|c| &c.code == co)
    {
        return prof.functional_currency;
    }
    let fin = FinanceEngine::new(WRITER_ID);
    if let Ok(entries) = fin.load_journal_entries(store, co)
        && let Some(ccy) = entries
            .iter()
            .flat_map(|e| e.lines.iter())
            .next()
            .map(|l| l.functional_currency)
    {
        return ccy;
    }
    Currency::USD
}

fn parse_unit_flex(
    raw: Option<&str>,
    fallback: Unit,
) -> Result<Unit, (StatusCode, Json<Value>)> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(fallback),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "mm" => Ok(Unit::Mm),
            "cm" => Ok(Unit::Cm),
            "m" => Ok(Unit::M),
            "km" => Ok(Unit::Km),
            "in" => Ok(Unit::In),
            "ft" => Ok(Unit::Ft),
            "mg" => Ok(Unit::Mg),
            "g" => Ok(Unit::G),
            "kg" => Ok(Unit::Kg),
            "lb" => Ok(Unit::Lb),
            "oz" => Ok(Unit::Oz),
            "ml" => Ok(Unit::Ml),
            "l" => Ok(Unit::L),
            "m3" => Ok(Unit::M3),
            "v" | "volt" | "volts" => Ok(Unit::Volt),
            "a" | "amp" | "amps" => Ok(Unit::Amp),
            "w" | "watt" | "watts" => Ok(Unit::Watt),
            "kw" => Ok(Unit::Kw),
            "sec" | "s" => Ok(Unit::Sec),
            "min" => Ok(Unit::Min),
            "hr" | "h" => Ok(Unit::Hr),
            "pair" => Ok(Unit::Pair),
            "set" => Ok(Unit::Set),
            "pack" => Ok(Unit::Pack),
            "roll" => Ok(Unit::Roll),
            "ea" | "each" | "pcs" | "pc" => Ok(Unit::Ea),
            other => Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unknown unit of measure '{other}'"),
            )),
        },
    }
}

fn format_unit_short(u: Unit) -> String {
    format!("{u}").to_ascii_lowercase()
}

fn mentions_part(text: &str, part_id: &str) -> bool {
    if part_id.is_empty() || text.len() < part_id.len() {
        return false;
    }
    let hay = text.to_ascii_uppercase();
    let needle = part_id.to_ascii_uppercase();
    let bytes = hay.as_bytes();
    let nlen = needle.len();
    let is_id_char = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';

    let mut offset = 0usize;
    while let Some(pos) = hay[offset..].find(&needle) {
        let start = offset + pos;
        let end = start + nlen;
        let left_ok = start == 0 || !is_id_char(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_id_char(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn anomaly_references_part(anomaly: &Value, part_id: &str) -> bool {
    for field in ["record_id", "description", "remediation"] {
        if anomaly
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|s| mentions_part(s, part_id))
        {
            return true;
        }
    }
    if let Some(rp) = anomaly.get("rescue_plan") {
        for f in ["canonical_part_id", "b1_item_code"] {
            if rp
                .get(f)
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case(part_id))
            {
                return true;
            }
        }
        if let Some(legs) = rp.get("legs").and_then(Value::as_array) {
            for leg in legs {
                for f in ["canonical_part_id", "b1_item_code"] {
                    if leg
                        .get(f)
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case(part_id))
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn scoped_sap_anomalies(state: &AppState, actor: &Actor) -> Vec<Value> {
    let Some(raw) = &state.inner.snapshot.sap_audit else {
        return Vec::new();
    };
    let (filtered, _, _) = filter_sap_audit_value_for_actor(raw, actor);
    filtered
        .get("anomalies")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Builds a live `LedgerPolicy` for `companies` from `snapshot.valuation_policies`,
/// `snapshot.companies`, `snapshot.fx_table()`, and live on-hand `StockLedger` positions
/// so valuation methods and inventory classes always match existing stock layers.
fn parse_ledger_policy_value(
    v: &Value,
    workspace_fx: &bomcad_erp_core::FxTable,
) -> Option<LedgerPolicy> {
    if let Ok(p) = serde_json::from_value::<LedgerPolicy>(v.clone()) {
        return Some(p);
    }
    let obj = v.as_object()?;
    let default_currency: Currency = obj
        .get("default_currency")
        .and_then(|x| serde_json::from_value(x.clone()).ok())
        .unwrap_or(Currency::USD);
    let mut policy = LedgerPolicy::new(default_currency);
    if let Some(u) = obj
        .get("default_base_unit")
        .and_then(|x| serde_json::from_value::<Unit>(x.clone()).ok())
    {
        policy.default_base_unit = u;
    }
    if let Some(vm) = obj
        .get("default_valuation")
        .and_then(|x| serde_json::from_value::<ValuationMethod>(x.clone()).ok())
    {
        policy.default_valuation = vm;
    }
    if let Some(ic) = obj
        .get("default_inventory_class")
        .and_then(|x| serde_json::from_value::<InventoryClass>(x.clone()).ok())
    {
        policy.default_inventory_class = ic;
    }
    if let Some(parts) = obj
        .get("parts")
        .and_then(|x| serde_json::from_value::<BTreeMap<PartId, PartValuationConfig>>(x.clone()).ok())
    {
        policy.parts = parts;
    }
    if let Some(co_parts) = obj.get("company_parts").and_then(|x| {
        serde_json::from_value::<BTreeMap<CompanyCode, BTreeMap<PartId, PartValuationConfig>>>(
            x.clone(),
        )
        .ok()
    }) {
        for (co, by_part) in co_parts {
            for (_, cfg) in by_part {
                policy.register_company_part(co.clone(), cfg);
            }
        }
    }
    if let Some(ccys) = obj
        .get("company_currencies")
        .and_then(|x| serde_json::from_value::<BTreeMap<CompanyCode, Currency>>(x.clone()).ok())
    {
        policy.company_currencies = ccys;
    }
    policy.fx_table = workspace_fx.clone();
    if let Some(fx_val) = obj.get("fx_table")
        && let Ok(list) = serde_json::from_value::<crate::workspace::FxRateList>(fx_val.clone())
    {
        for r in list.0 {
            let _ = policy.fx_table.insert(r);
        }
    }
    Some(policy)
}

fn build_live_ledger_policy(
    state: &AppState,
    store: &dyn EventStore,
    companies: &[CompanyCode],
    extra_part_hint: Option<(&PartId, Unit, InventoryClass)>,
) -> LedgerPolicy {
    let snap = &state.inner.snapshot;
    let fx = snap.fx_table();
    // Never seed company-specific StandardCost entries into cross-company `policy.parts`;
    // initialize a clean LedgerPolicy and register each entity's parts strictly under
    // `policy.company_parts` so distinct currencies/standards never bleed across entities.
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.writer_id = WRITER_ID.to_string();

    // Merge workspace FX rates into policy.fx_table
    if !snap.fx_table.0.is_empty() {
        for r in &snap.fx_table.0 {
            let _ = policy.fx_table.insert(r.clone());
        }
    } else {
        policy.fx_table = fx.clone();
    }

    for prof in &snap.companies {
        policy.register_company_currency(prof.code.clone(), prof.functional_currency);
    }
    for co in companies {
        if !policy.company_currencies.contains_key(co) {
            policy.register_company_currency(co.clone(), company_functional_currency(state, store, co));
        }
    }

    let known_company_codes: BTreeSet<&str> = snap
        .companies
        .iter()
        .map(|c| c.code.as_str())
        .chain(companies.iter().map(CompanyCode::as_str))
        .collect();

    // Carry non-company shared policy metadata (FX, company_currencies, and non-StandardCost
    // part unit/class defaults) without ever copying company-specific StandardCost into `parts`.
    for (pol_key, val) in &snap.valuation_policies {
        let Some(parsed) = parse_ledger_policy_value(val, &fx) else {
            continue;
        };
        for (ccy_co, ccy) in parsed.company_currencies {
            policy.company_currencies.entry(ccy_co).or_insert(ccy);
        }
        for ((cfg_co, _), mut cfg) in parsed.company_parts {
            let co_ccy = policy.functional_currency(&cfg_co);
            if cfg.currency == co_ccy || !matches!(cfg.valuation_method, ValuationMethod::StandardCost { .. }) {
                cfg.currency = co_ccy;
                policy.register_company_part(cfg_co, cfg);
            }
        }
        if !known_company_codes.contains(pol_key.as_str()) {
            for (_, mut cfg) in parsed.parts {
                if matches!(cfg.valuation_method, ValuationMethod::StandardCost { .. }) {
                    cfg.valuation_method = ValuationMethod::Fifo;
                }
                policy.parts.entry(cfg.part_id.clone()).or_insert(cfg);
            }
        }
    }

    // Merge each requested entity's own valuation policy strictly into `company_parts` so distinct
    // legal entities never overwrite each other's inventory class or currency-denominated standards.
    // Preserve `cfg.currency` verbatim so `LedgerPolicy::part_config_for` converts cross-currency
    // StandardCost via FX (or falls back to Fifo when FX is missing).
    for co in companies {
        if let Some(val) = snap.valuation_policies.get(co.as_str())
            && let Some(co_pol) = parse_ledger_policy_value(val, &fx)
        {
            for (_, cfg) in co_pol.parts {
                policy.register_company_part(co.clone(), cfg);
            }
            for ((cfg_co, _), cfg) in co_pol.company_parts {
                if &cfg_co == co {
                    policy.register_company_part(cfg_co, cfg);
                }
            }
        }
    }

    // Align per-company `(company, part_id)` entries with any existing non-zero stock positions
    // in the live EventStore so `ensure_valuation_method_compatible` and GL inventory account
    // classes match each company's live subledger without clobbering sibling companies.
    for co in companies {
        if let Ok(ledger) = StockLedger::project(store, co) {
            for pos in ledger.positions() {
                if pos.on_hand > Decimal::ZERO {
                    let existing_factors = policy
                        .company_parts
                        .get(&(co.clone(), pos.key.part_id.clone()))
                        .or_else(|| policy.parts.get(&pos.key.part_id))
                        .map(|c| c.unit_factors.clone())
                        .unwrap_or_default();
                    let mut cfg = PartValuationConfig::new(
                        pos.key.part_id.clone(),
                        pos.base_unit,
                        pos.valuation_method,
                        pos.inventory_class,
                        pos.currency,
                    );
                    cfg.unit_factors = existing_factors;
                    policy.register_company_part(co.clone(), cfg);
                }
            }
        }
    }

    if let Some((pid, unit, inv_class)) = extra_part_hint
        && !policy.parts.contains_key(pid)
    {
        let default_ccy = companies
            .first()
            .map(|c| policy.functional_currency(c))
            .unwrap_or(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            pid.clone(),
            unit,
            ValuationMethod::Fifo,
            inv_class,
            default_ccy,
        ));
    }

    policy
}

fn has_company_wide_plant_scope(state: &AppState, actor: &Actor, company: &CompanyCode) -> bool {
    state.has_company_wide_plant_scope(actor, company)
}

fn ensure_company_wide_plant_scope(
    state: &AppState,
    actor: &Actor,
    company: &CompanyCode,
    action_label: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    if !has_company_wide_plant_scope(state, actor, company) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            format!(
                "unauthorized: plant-restricted actor '{}' does not hold full company-wide plant scope for '{}' to {action_label}",
                actor.id, company
            ),
        ));
    }
    Ok(())
}

fn ensure_period_open_ob52(
    state: &AppState,
    store: &dyn EventStore,
    actor: &Actor,
    company: &CompanyCode,
    posting_date: NaiveDate,
) -> Result<FiscalPeriod, (StatusCode, Json<Value>)> {
    let fin = FinanceEngine::new(WRITER_ID);
    let period = FiscalPeriod::from_date(posting_date);
    let hint = default_open_period_hint(state);
    let check_one = |p: FiscalPeriod| -> Result<(), (StatusCode, Json<Value>)> {
        let status = fin
            .period_status(store, company, p)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
        match status {
            PeriodStatus::Open => Ok(()),
            PeriodStatus::SoftClosed if actor.has_permission(Permission::ClosePeriod) => Ok(()),
            PeriodStatus::SoftClosed | PeriodStatus::Closed => Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                closed_period_msg(&p.key(), &hint),
            )),
        }
    };
    check_one(period)?;
    if period.period == 12
        && let Ok(p13) = FiscalPeriod::new(period.year, 13)
    {
        check_one(p13)?;
    }
    Ok(period)
}

fn resolve_company_and_plant(
    state: &AppState,
    store: &dyn EventStore,
    supplied_company: Option<&str>,
    supplied_plant: Option<&str>,
) -> Result<(CompanyCode, PlantId), (StatusCode, Json<Value>)> {
    let co_opt = supplied_company
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let pl_opt = supplied_plant
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);

    match (co_opt, pl_opt) {
        (Some(co), Some(pl)) => {
            if let Some(owner) = state.company_for_plant(&pl)
                && owner != co
            {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("plant '{pl}' belongs to company '{owner}', not '{co}'"),
                ));
            }
            Ok((co, pl))
        }
        (None, Some(pl)) => {
            let co = state
                .company_for_plant(&pl)
                .unwrap_or_else(|| state.inner.snapshot.default_company(store));
            Ok((co, pl))
        }
        (Some(co), None) => {
            let pl = state
                .known_plants_for_company(&co)
                .into_iter()
                .next()
                .unwrap_or_else(|| PlantId::new(format!("{}-01", co.as_str())));
            Ok((co, pl))
        }
        (None, None) => {
            let co = state.inner.snapshot.default_company(store);
            let pl = state
                .known_plants_for_company(&co)
                .into_iter()
                .next()
                .unwrap_or_else(|| PlantId::new("US-01"));
            Ok((co, pl))
        }
    }
}

fn part_description_fallback(
    state: &AppState,
    actor: &Actor,
    parts_json: &BTreeMap<String, PartsJsonEntry>,
    live_pos: &[PurchaseOrder],
    part_id: &str,
) -> String {
    if let Some(entry) = parts_json.get(part_id)
        && !entry.name.trim().is_empty()
    {
        return entry.name.clone();
    }
    for po in live_pos {
        if !actor.can_access_scope(&po.company, Some(&po.plant)) {
            continue;
        }
        for l in &po.lines {
            if l.part_id.as_str() == part_id && !l.description.trim().is_empty() {
                return l.description.clone();
            }
        }
    }
    for so in &state.inner.snapshot.sales_orders {
        if !actor.can_access_scope(&so.company, Some(&so.plant)) {
            continue;
        }
        for l in &so.lines {
            if l.part_id.as_str() == part_id && !l.description.trim().is_empty() {
                return l.description.clone();
            }
        }
    }
    if let Some(ref cat) = state.inner.snapshot.spare_catalog
        && let Some(sp) = cat.get(&PartId::new(part_id))
        && !sp.description.trim().is_empty()
    {
        return sp.description.clone();
    }
    format!("Material {part_id}")
}

fn validate_part_id_segment(part_id: &str) -> Result<String, (StatusCode, Json<Value>)> {
    let trimmed = part_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
    {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!("invalid part_id '{part_id}'"),
        ));
    }
    Ok(trimmed.to_string())
}

// ============================================================================
// 1. GET /api/parts (MM03 Directory / ⌘K Autocomplete)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct PartsDirectoryQuery {
    q: Option<String>,
    company: Option<String>,
    plant: Option<String>,
}

struct PartAggregate {
    part_id: String,
    description: String,
    unit: String,
    on_hand_total: Decimal,
    value_by_currency: BTreeMap<Currency, Decimal>,
    currencies: BTreeSet<String>,
    plants: BTreeSet<String>,
    open_po_ids: BTreeSet<String>,
    open_wo_ids: BTreeSet<String>,
    open_so_ids: BTreeSet<String>,
}

impl PartAggregate {
    fn new(part_id: String) -> Self {
        Self {
            part_id,
            description: String::new(),
            unit: "ea".to_string(),
            on_hand_total: Decimal::ZERO,
            value_by_currency: BTreeMap::new(),
            currencies: BTreeSet::new(),
            plants: BTreeSet::new(),
            open_po_ids: BTreeSet::new(),
            open_wo_ids: BTreeSet::new(),
            open_so_ids: BTreeSet::new(),
        }
    }
}

struct ScopedPartUniverse {
    aggregates: BTreeMap<String, PartAggregate>,
    ledgers: BTreeMap<CompanyCode, StockLedger>,
    parts_json: BTreeMap<String, PartsJsonEntry>,
    cad_files: Vec<String>,
    live_pos: Vec<PurchaseOrder>,
    anomalies: Vec<Value>,
}

fn build_scoped_part_universe(
    state: &AppState,
    actor: &Actor,
    allowed_companies: &[CompanyCode],
    company_filter: Option<&CompanyCode>,
    plant_filter: Option<&PlantId>,
) -> Result<ScopedPartUniverse, (StatusCode, Json<Value>)> {
    let store = state.store();
    let snap = &state.inner.snapshot;
    let default_co = snap.default_company(&*store);
    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    let hint = default_open_period_hint(state);

    let parts_json = load_parts_json_map(&state.inner.workspace);
    let cad_files = list_cad_mesh_files(state);
    let live_pos = live_purchase_orders_for_actor(state, actor);
    let anomalies = scoped_sap_anomalies(state, actor);

    let mut ledgers: BTreeMap<CompanyCode, StockLedger> = BTreeMap::new();
    let mut aggregates: BTreeMap<String, PartAggregate> = BTreeMap::new();

    let plant_passes = |co: &CompanyCode, pl: &PlantId| -> bool {
        if company_filter.is_some_and(|cf| cf != co) {
            return false;
        }
        if plant_filter.is_some_and(|pf| pf != pl) {
            return false;
        }
        actor.can_access_scope(co, Some(pl))
    };

    // 1. Live StockLedger across authorized companies
    for co in allowed_companies {
        if company_filter.is_some_and(|cf| cf != co) {
            continue;
        }
        let ledger = StockLedger::project(&*store, co).map_err(|e| map_phase3_erp_err(e, &hint))?;
        for pos in ledger.positions() {
            if !plant_passes(co, &pos.key.plant) {
                continue;
            }
            if pos.on_hand.is_zero() && pos.reserved.is_zero() {
                continue;
            }
            let pid = pos.key.part_id.as_str().to_string();
            let entry = aggregates
                .entry(pid.clone())
                .or_insert_with(|| PartAggregate::new(pid));
            entry.unit = format_unit_short(pos.base_unit);
            entry.on_hand_total += pos.on_hand;
            *entry
                .value_by_currency
                .entry(pos.currency)
                .or_insert(Decimal::ZERO) += pos.total_value();
            entry.currencies.insert(pos.currency.to_string());
            entry.plants.insert(pos.key.plant.to_string());
        }
        ledgers.insert(co.clone(), ledger);
    }

    // 2. Scoped mrp_input parts & BOM edges
    if let Some(mrp) = &snap.mrp_input {
        let mut mrp_part_plants: BTreeMap<String, PlantId> = BTreeMap::new();
        for p in &mrp.parts {
            let co = state
                .company_for_plant(&p.plant)
                .unwrap_or_else(|| default_co.clone());
            if !plant_passes(&co, &p.plant) {
                continue;
            }
            let pid = p.part_id.as_str().to_string();
            mrp_part_plants.insert(pid.clone(), p.plant.clone());
            let entry = aggregates
                .entry(pid.clone())
                .or_insert_with(|| PartAggregate::new(pid));
            entry.plants.insert(p.plant.to_string());
            entry
                .currencies
                .insert(company_functional_currency(state, &*store, &co).to_string());
        }
        for edge in &mrp.bom_edges {
            let p_str = edge.parent.as_str();
            let c_str = edge.child.as_str();
            if mrp_part_plants.contains_key(p_str) || mrp_part_plants.contains_key(c_str) {
                for pid in [p_str, c_str] {
                    if !is_scoped || mrp_part_plants.contains_key(pid) || aggregates.contains_key(pid)
                    {
                        aggregates
                            .entry(pid.to_string())
                            .or_insert_with(|| PartAggregate::new(pid.to_string()));
                    }
                }
            }
        }
    }

    // 3. Live POs (snapshot + EventStore overlay)
    for po in &live_pos {
        if !plant_passes(&po.company, &po.plant) {
            continue;
        }
        let is_open = !matches!(po.status, PoStatus::Closed | PoStatus::Cancelled);
        for line in &po.lines {
            let pid = line.part_id.as_str().to_string();
            let entry = aggregates
                .entry(pid.clone())
                .or_insert_with(|| PartAggregate::new(pid));
            if entry.description.is_empty() && !line.description.trim().is_empty() {
                entry.description = line.description.clone();
            }
            entry.unit = format_unit_short(line.unit);
            entry.plants.insert(po.plant.to_string());
            entry.currencies.insert(po.currency.to_string());
            if is_open {
                entry.open_po_ids.insert(po.id.clone());
            }
        }
    }

    // 4. Work Orders (produced + consumed reservations)
    for wo in &snap.work_orders {
        if !plant_passes(&wo.company, &wo.plant) {
            continue;
        }
        let pid = wo.part_id.as_str().to_string();
        let entry = aggregates
            .entry(pid.clone())
            .or_insert_with(|| PartAggregate::new(pid));
        entry.plants.insert(wo.plant.to_string());
        entry.currencies.insert(wo.currency.to_string());
        entry.open_wo_ids.insert(wo.id.to_string());

        for res in &wo.reservations {
            let rpid = res.part_id.as_str().to_string();
            let rentry = aggregates
                .entry(rpid.clone())
                .or_insert_with(|| PartAggregate::new(rpid));
            rentry.unit = format_unit_short(res.required_qty.unit);
            rentry.plants.insert(wo.plant.to_string());
            rentry.currencies.insert(wo.currency.to_string());
            rentry.open_wo_ids.insert(wo.id.to_string());
        }
    }

    // 5. Sales Orders
    for so in &snap.sales_orders {
        if !plant_passes(&so.company, &so.plant) {
            continue;
        }
        let is_open = !matches!(so.status, SalesOrderStatus::Closed | SalesOrderStatus::Cancelled);
        for line in &so.lines {
            let pid = line.part_id.as_str().to_string();
            let entry = aggregates
                .entry(pid.clone())
                .or_insert_with(|| PartAggregate::new(pid));
            if entry.description.is_empty() && !line.description.trim().is_empty() {
                entry.description = line.description.clone();
            }
            entry.unit = format_unit_short(line.unit);
            entry.plants.insert(so.plant.to_string());
            entry.currencies.insert(so.currency.to_string());
            if is_open {
                entry.open_so_ids.insert(so.id.clone());
            }
        }
    }

    // 6. ECOs & Field Assets (scoped)
    for eco in &snap.ecos {
        if plant_passes(&eco.company, &eco.plant) {
            let pid = eco.part_id.as_str().to_string();
            let entry = aggregates
                .entry(pid.clone())
                .or_insert_with(|| PartAggregate::new(pid));
            entry.plants.insert(eco.plant.to_string());
        }
    }
    if let Ok(assets) = state.inner.field_assets.read() {
        for asset in assets.iter() {
            if plant_passes(&asset.company, &asset.plant) {
                let pid = asset.part_id.as_str().to_string();
                let entry = aggregates
                    .entry(pid.clone())
                    .or_insert_with(|| PartAggregate::new(pid));
                entry.plants.insert(asset.plant.to_string());
            }
        }
    }

    // 7. parts.json catalog: for unscoped requests (without explicit company/plant filter), include
    //    all catalog parts; for scoped actors, only enrich already-authorized parts.
    let include_unowned_catalog = !is_scoped && company_filter.is_none() && plant_filter.is_none();
    for (pid, pj) in &parts_json {
        if include_unowned_catalog {
            let entry = aggregates
                .entry(pid.clone())
                .or_insert_with(|| PartAggregate::new(pid.clone()));
            if !pj.name.trim().is_empty() {
                entry.description = pj.name.clone();
            }
            if !pj.unit.trim().is_empty() {
                entry.unit = pj.unit.trim().to_ascii_lowercase();
            }
        } else if let Some(entry) = aggregates.get_mut(pid) {
            if !pj.name.trim().is_empty() {
                entry.description = pj.name.clone();
            }
            if !pj.unit.trim().is_empty() && entry.unit == "ea" {
                entry.unit = pj.unit.trim().to_ascii_lowercase();
            }
        }
    }

    // Fill remaining descriptions cleanly (strictly scoped to actor)
    for (pid, entry) in &mut aggregates {
        if entry.description.trim().is_empty() {
            entry.description = part_description_fallback(state, actor, &parts_json, &live_pos, pid);
        }
    }

    Ok(ScopedPartUniverse {
        aggregates,
        ledgers,
        parts_json,
        cad_files,
        live_pos,
        anomalies,
    })
}

async fn api_parts_directory(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PartsDirectoryQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);

    let company_filter = q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let plant_filter = q
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);

    let allowed_companies = match (&company_filter, &plant_filter) {
        (Some(co), Some(pl)) => {
            authorize(&actor, Permission::ReadAll, co, Some(pl)).map_err(map_rbac_err)?;
            if let Some(owner) = state.company_for_plant(pl) {
                authorize(&actor, Permission::ReadAll, &owner, Some(pl)).map_err(map_rbac_err)?;
            }
            vec![co.clone()]
        }
        (Some(co), None) => {
            authorize(&actor, Permission::ReadAll, co, None).map_err(map_rbac_err)?;
            vec![co.clone()]
        }
        (None, Some(pl)) => {
            let owner = state
                .company_for_plant(pl)
                .unwrap_or_else(|| default_co.clone());
            authorize(&actor, Permission::ReadAll, &owner, Some(pl)).map_err(map_rbac_err)?;
            vec![owner]
        }
        (None, None) => authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(map_rbac_err)?,
    };

    let universe = build_scoped_part_universe(
        &state,
        &actor,
        &allowed_companies,
        company_filter.as_ref(),
        plant_filter.as_ref(),
    )?;

    let needle = q
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let mut parts = Vec::with_capacity(universe.aggregates.len());
    for agg in universe.aggregates.values() {
        if let Some(ref n) = needle
            && !agg.part_id.to_ascii_lowercase().contains(n)
            && !agg.description.to_ascii_lowercase().contains(n)
        {
            continue;
        }
        let mesh_url = resolve_mesh_url_for_part(
            &state,
            &actor,
            &agg.part_id,
            &universe.parts_json,
            &universe.cad_files,
        );
        let has_sap_anomalies = universe
            .anomalies
            .iter()
            .any(|a| anomaly_references_part(a, &agg.part_id));

        let total_value_by_currency: BTreeMap<String, String> = agg
            .value_by_currency
            .iter()
            .map(|(ccy, val)| (ccy.to_string(), fmt_money_dp(*val, *ccy)))
            .collect();
        let total_value_scalar: Value = match agg.value_by_currency.len() {
            0 => {
                let fallback_ccy = allowed_companies
                    .first()
                    .map(|c| company_functional_currency(&state, &*store, c))
                    .unwrap_or(Currency::USD);
                json!(fmt_money_dp(Decimal::ZERO, fallback_ccy))
            }
            1 => {
                let (ccy, val) = agg.value_by_currency.iter().next().unwrap();
                json!(fmt_money_dp(*val, *ccy))
            }
            _ => Value::Null,
        };

        parts.push(json!({
            "part_id": agg.part_id,
            "description": agg.description,
            "unit": agg.unit,
            "on_hand_total": agg.on_hand_total.normalize().to_string(),
            "total_value": total_value_scalar,
            "total_value_by_currency": total_value_by_currency,
            "currencies": agg.currencies.iter().cloned().collect::<Vec<_>>(),
            "plants": agg.plants.iter().cloned().collect::<Vec<_>>(),
            "open_po_count": agg.open_po_ids.len(),
            "open_wo_count": agg.open_wo_ids.len(),
            "open_so_count": agg.open_so_ids.len(),
            "mesh_url": mesh_url,
            "has_sap_anomalies": has_sap_anomalies,
        }));
    }

    ok_json(json!({
        "count": parts.len(),
        "parts": parts,
    }))
}

// ============================================================================
// 2. GET /api/parts/{part_id}/360 (MM03 + CS03 + CS15 + CK11N + MD04 + 3D)
// ============================================================================

#[derive(Debug, Clone)]
struct BomRelation {
    parent: String,
    child: String,
    qty_per: Decimal,
    scrap_rate: Decimal,
    unit: String,
}

fn collect_scoped_bom_relations(
    state: &AppState,
    actor: &Actor,
    parts_json: &BTreeMap<String, PartsJsonEntry>,
    visible_parts: &BTreeSet<String>,
) -> Vec<BomRelation> {
    let store = state.store();
    let snap = &state.inner.snapshot;
    let default_co = snap.default_company(&*store);
    let mut edges: BTreeMap<(String, String), BomRelation> = BTreeMap::new();

    if let Some(mrp) = &snap.mrp_input {
        let scoped = scope_mrp_input_for_actor(snap, &default_co, actor, mrp, None);
        for e in &scoped.bom_edges {
            let p = e.parent.as_str().to_string();
            let c = e.child.as_str().to_string();
            let unit = parts_json
                .get(&c)
                .map(|pj| pj.unit.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "ea".to_string());
            edges.insert(
                (p.clone(), c.clone()),
                BomRelation {
                    parent: p,
                    child: c,
                    qty_per: e.qty_per,
                    scrap_rate: e.scrap_rate,
                    unit,
                },
            );
        }
    }

    for (parent_id, entry) in parts_json {
        if !visible_parts.contains(parent_id) {
            continue;
        }
        for bl in &entry.bom {
            let child_id = bl.part.trim().to_string();
            if child_id.is_empty() || child_id == *parent_id {
                continue;
            }
            if !visible_parts.contains(&child_id) {
                continue;
            }
            edges.entry((parent_id.clone(), child_id.clone())).or_insert_with(|| BomRelation {
                parent: parent_id.clone(),
                child: child_id,
                qty_per: bl.quantity,
                scrap_rate: Decimal::ZERO,
                unit: if bl.unit.trim().is_empty() {
                    "ea".to_string()
                } else {
                    bl.unit.trim().to_ascii_lowercase()
                },
            });
        }
    }

    edges.into_values().collect()
}

fn compute_ck11n_cost_rollup(
    state: &AppState,
    actor: &Actor,
    allowed_companies: &[CompanyCode],
    part_id: &str,
    bom_relations: &[BomRelation],
    universe: &ScopedPartUniverse,
) -> Value {
    let store = state.store();
    let snap = &state.inner.snapshot;
    let default_co = snap.default_company(&*store);
    let actor_fallback_co = allowed_companies.first().unwrap_or(&default_co);
    let actor_fallback_ccy = company_functional_currency(state, &*store, actor_fallback_co);
    let fx_table = snap.fx_table();
    let (_, fy_end) = snap.fiscal_year_range();

    let mut catalog = CostingCatalog::new();
    let mut children_by_parent: BTreeMap<String, Vec<&BomRelation>> = BTreeMap::new();
    for rel in bom_relations {
        children_by_parent
            .entry(rel.parent.clone())
            .or_default()
            .push(rel);
    }

    // Collect every part reachable in BOM + target part
    let mut part_ids: BTreeSet<String> = universe.aggregates.keys().cloned().collect();
    part_ids.insert(part_id.to_string());
    for rel in bom_relations {
        part_ids.insert(rel.parent.clone());
        part_ids.insert(rel.child.clone());
    }

    let wc_map: BTreeMap<String, &bomcad_ops::WorkCenter> = snap
        .work_centers
        .iter()
        .filter(|wc| {
            let co = state
                .company_for_plant(&wc.plant)
                .unwrap_or_else(|| default_co.clone());
            actor.can_access_scope(&co, Some(&wc.plant))
        })
        .map(|wc| (wc.id.as_str().to_string(), wc))
        .collect();

    let mut routing_by_part: BTreeMap<String, &bomcad_ops::Routing> = BTreeMap::new();
    for r in &snap.routings {
        let co = state
            .company_for_plant(&r.plant)
            .unwrap_or_else(|| default_co.clone());
        if actor.can_access_scope(&co, Some(&r.plant)) {
            routing_by_part
                .entry(r.part_id.as_str().to_string())
                .or_insert(r);
        }
    }

    let mrp_part_map: BTreeMap<String, &bomcad_mrp::MrpPart> = snap
        .mrp_input
        .as_ref()
        .map(|m| {
            m.parts
                .iter()
                .filter(|p| {
                    let co = state
                        .company_for_plant(&p.plant)
                        .unwrap_or_else(|| default_co.clone());
                    actor.can_access_scope(&co, Some(&p.plant))
                })
                .map(|p| (p.part_id.as_str().to_string(), p))
                .collect()
        })
        .unwrap_or_default();

    // Helper: best currency for a part (strictly scoped to actor's authorized entities)
    let resolve_part_ccy = |pid: &str| -> Currency {
        if let Some(mp) = mrp_part_map.get(pid) {
            let co = state
                .company_for_plant(&mp.plant)
                .unwrap_or_else(|| actor_fallback_co.clone());
            return company_functional_currency(state, &*store, &co);
        }
        if let Some(rtg) = routing_by_part.get(pid) {
            let co = state
                .company_for_plant(&rtg.plant)
                .unwrap_or_else(|| actor_fallback_co.clone());
            return company_functional_currency(state, &*store, &co);
        }
        for ledger in universe.ledgers.values() {
            if let Some(pos) = ledger.positions().find(|p| {
                p.key.part_id.as_str() == pid
                    && p.on_hand > Decimal::ZERO
                    && actor.can_access_scope(&ledger.company, Some(&p.key.plant))
            }) {
                return pos.currency;
            }
        }
        actor_fallback_ccy
    };

    let convert_opt = |amt: Decimal, from: Currency, to: Currency| -> Option<Decimal> {
        if from == to {
            Some(amt)
        } else {
            fx_table
                .rate(from, to, fy_end)
                .ok()
                .and_then(|r| amt.checked_mul(r))
        }
    };

    // Helper: best leaf unit cost for a part in `target_ccy` without fabricated 1:1 FX fallbacks
    let resolve_leaf_cost = |pid: &str, target_ccy: Currency| -> Decimal {
        // 1. Live weighted average cost from StockLedger in matching or FX-convertible currency
        let mut qty_sum = Decimal::ZERO;
        let mut val_sum = Decimal::ZERO;
        for ledger in universe.ledgers.values() {
            for pos in ledger.positions() {
                if pos.key.part_id.as_str() == pid
                    && pos.on_hand > Decimal::ZERO
                    && actor.can_access_scope(&ledger.company, Some(&pos.key.plant))
                    && let Some(conv_val) = convert_opt(pos.total_value(), pos.currency, target_ccy)
                {
                    qty_sum += pos.on_hand;
                    val_sum += conv_val;
                }
            }
        }
        if qty_sum > Decimal::ZERO && val_sum > Decimal::ZERO {
            return (val_sum / qty_sum).round_dp(4);
        }
        // 2. Scoped MRP master unit_cost (converted from its plant's functional currency)
        if let Some(mp) = mrp_part_map.get(pid)
            && mp.unit_cost > Decimal::ZERO
        {
            let mp_co = state
                .company_for_plant(&mp.plant)
                .unwrap_or_else(|| actor_fallback_co.clone());
            let mp_ccy = company_functional_currency(state, &*store, &mp_co);
            if let Some(conv) = convert_opt(mp.unit_cost, mp_ccy, target_ccy) {
                return conv.round_dp(4);
            }
        }
        // 3. parts.json buy price (assumed in workspace default currency; converted if needed)
        if let Some(pj) = universe.parts_json.get(pid)
            && let Some(price) = pj
                .buy
                .iter()
                .find_map(|b| b.price)
                .filter(|p| *p > Decimal::ZERO)
        {
            let catalog_ccy = company_functional_currency(state, &*store, &default_co);
            if let Some(conv) = convert_opt(price, catalog_ccy, target_ccy) {
                return conv.round_dp(4);
            }
        }
        // 4. Scoped PO line unit_price
        for po in &universe.live_pos {
            if let Some(line) = po
                .lines
                .iter()
                .find(|l| l.part_id.as_str() == pid && l.unit_price > Decimal::ZERO)
                && let Some(conv) = convert_opt(line.unit_price, po.currency, target_ccy)
            {
                return conv.round_dp(4);
            }
        }
        // 5. Spare catalog price
        if let Some(money) = snap.spare_prices.get(pid)
            && money.amount > Decimal::ZERO
            && let Some(conv) = convert_opt(money.amount, money.currency, target_ccy)
        {
            return conv.round_dp(4);
        }
        Decimal::ZERO
    };

    let mut missing_fx_pairs: BTreeSet<String> = BTreeSet::new();

    for pid in &part_ids {
        let ccy = resolve_part_ccy(pid);
        let bom_children = children_by_parent
            .get(pid)
            .map(|rels| {
                rels.iter()
                    .filter(|r| r.qty_per > Decimal::ZERO && r.scrap_rate >= Decimal::ZERO)
                    .map(|r| BomComponent::new(r.child.clone(), r.qty_per).with_scrap(r.scrap_rate))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let routing_steps: Vec<RoutingStep> = routing_by_part
            .get(pid)
            .map(|rtg| {
                rtg.operations
                    .iter()
                    .filter_map(|op| {
                        let wc = wc_map.get(op.work_center_id.as_str())?;
                        let fx = if wc.currency == ccy {
                            Decimal::ONE
                        } else {
                            match fx_table.rate(wc.currency, ccy, fy_end) {
                                Ok(r) => r,
                                Err(_) => {
                                    missing_fx_pairs.insert(format!("{}->{ccy}", wc.currency));
                                    return None;
                                }
                            }
                        };
                        let sixty = Decimal::from(60);
                        let setup_hrs = (op.setup_minutes / sixty).round_dp(6);
                        let run_hrs = (op.run_minutes_per_unit / sixty).round_dp(6);
                        Some(RoutingStep {
                            operation_no: op.seq,
                            work_center: wc.id.as_str().to_string(),
                            cost_center: wc.cost_center.clone(),
                            setup_hours: setup_hrs,
                            run_hours_per_unit: run_hrs,
                            labor_rate_per_hour: (wc.labor_rate_per_hr * fx).round_dp(4),
                            machine_hours_per_unit: run_hrs,
                            machine_overhead_rate_per_hour: (wc.machine_rate_per_hr * fx).round_dp(4),
                            subcontract_cost_per_unit: Decimal::ZERO,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let input = if bom_children.is_empty() && routing_steps.is_empty() {
            PartCostInput::purchased(pid.clone(), ccy, resolve_leaf_cost(pid, ccy), Decimal::ZERO)
        } else {
            let mut m = PartCostInput::manufactured(
                pid.clone(),
                ccy,
                Decimal::ONE,
                bom_children,
                routing_steps,
            );
            // If part has routing but no BOM children (e.g. machined bracket), include own material cost
            if m.bom.is_empty() {
                m.purchased_unit_cost = resolve_leaf_cost(pid, ccy);
            }
            m
        };
        catalog.insert(input);
    }

    let pid_typed = PartId::new(part_id);
    match rollup_standard_cost_with_fx(&catalog, &pid_typed, fy_end, Some(&fx_table)) {
        Ok(rollup) => {
            let dp = rollup.currency.minor_units();
            let mat = rollup
                .rolled_up
                .material
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            let conv = (rollup.rolled_up.direct_labor
                + rollup.rolled_up.machine_overhead
                + rollup.rolled_up.landed_subcontract)
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            let total = (mat + conv)
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            let method = if !rollup.children.is_empty() || conv > Decimal::ZERO {
                "CK11N_STANDARD_ROLLUP"
            } else {
                "LIVE_VALUATION"
            };
            json!({
                "material_cost": fmt_money_dp(mat, rollup.currency),
                "conversion_cost": fmt_money_dp(conv, rollup.currency),
                "direct_labor_cost": fmt_money_dp(rollup.rolled_up.direct_labor, rollup.currency),
                "machine_overhead_cost": fmt_money_dp(rollup.rolled_up.machine_overhead, rollup.currency),
                "total_unit_cost": fmt_money_dp(total, rollup.currency),
                "currency": rollup.currency.to_string(),
                "method": method,
                "as_of": rollup.as_of,
                "missing_fx_rates": missing_fx_pairs,
            })
        }
        Err(e) => {
            let ccy = resolve_part_ccy(part_id);
            let leaf = resolve_leaf_cost(part_id, ccy);
            let zero_fmt = fmt_money_dp(Decimal::ZERO, ccy);
            json!({
                "material_cost": fmt_money_dp(leaf, ccy),
                "conversion_cost": zero_fmt,
                "direct_labor_cost": zero_fmt,
                "machine_overhead_cost": zero_fmt,
                "total_unit_cost": fmt_money_dp(leaf, ccy),
                "currency": ccy.to_string(),
                "method": "FALLBACK_UNIT_COST",
                "as_of": fy_end,
                "rollup_error": e.to_string(),
                "missing_fx_rates": missing_fx_pairs,
            })
        }
    }
}

async fn api_part_360(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(raw_part_id): AxumPath<String>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    let allowed_companies =
        authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(map_rbac_err)?;

    let part_id = validate_part_id_segment(&raw_part_id)?;
    let universe = build_scoped_part_universe(&state, &actor, &allowed_companies, None, None)?;

    let Some(agg) = universe.aggregates.get(&part_id) else {
        return Err(err_json(
            StatusCode::NOT_FOUND,
            format!("part '{part_id}' not found"),
        ));
    };

    let snap = &state.inner.snapshot;
    let visible_parts: BTreeSet<String> = universe.aggregates.keys().cloned().collect();
    let bom_relations = collect_scoped_bom_relations(&state, &actor, &universe.parts_json, &visible_parts);

    // 1. Live MATDOC stock positions + open FIFO cost layers for this part
    let mut stock_positions: Vec<Value> = Vec::new();
    let mut value_by_ccy: BTreeMap<Currency, Decimal> = BTreeMap::new();
    let mut qty_val_by_ccy: BTreeMap<Currency, (Decimal, Decimal)> = BTreeMap::new();
    let mut primary_ccy: Option<Currency> = None;
    let mut std_cost_from_ledger: Option<(Decimal, Currency)> = None;

    for (co, ledger) in &universe.ledgers {
        for pos in ledger.positions() {
            if pos.key.part_id.as_str() != part_id {
                continue;
            }
            if !actor.can_access_scope(co, Some(&pos.key.plant)) {
                continue;
            }
            if pos.on_hand.is_zero() && pos.reserved.is_zero() && pos.layers.is_empty() {
                continue;
            }
            if primary_ccy.is_none() {
                primary_ccy = Some(pos.currency);
            }
            if let ValuationMethod::StandardCost { standard_unit_cost } = pos.valuation_method {
                std_cost_from_ledger = Some((standard_unit_cost, pos.currency));
            }
            let pos_val = pos.total_value();
            *value_by_ccy.entry(pos.currency).or_insert(Decimal::ZERO) += pos_val;
            let qv = qty_val_by_ccy
                .entry(pos.currency)
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            qv.0 += pos.on_hand;
            qv.1 += pos_val;
            stock_positions.push(json!({
                "company": pos.key.company,
                "plant": pos.key.plant,
                "storage_location": pos.key.storage_location,
                "bucket": pos.key.bucket,
                "lot_id": pos.key.lot_id,
                "serial_no": pos.key.serial_no,
                "base_unit": format_unit_short(pos.base_unit),
                "currency": pos.currency,
                "inventory_class": pos.inventory_class,
                "valuation_method": pos.valuation_method,
                "on_hand": pos.on_hand.normalize().to_string(),
                "reserved": pos.reserved.normalize().to_string(),
                "available": pos.available().normalize().to_string(),
                "total_value": fmt_money_dp(pos_val, pos.currency),
                "average_unit_cost": pos.average_unit_cost().map(|d| d.round_dp(4).to_string()),
                "layers": pos.layers,
            }));
        }
    }

    let total_value_by_currency: BTreeMap<String, String> = value_by_ccy
        .iter()
        .map(|(ccy, val)| (ccy.to_string(), fmt_money_dp(*val, *ccy)))
        .collect();
    let moving_avg_by_currency: BTreeMap<String, String> = qty_val_by_ccy
        .iter()
        .filter(|(_, (q, _))| *q > Decimal::ZERO)
        .map(|(ccy, (q, v))| (ccy.to_string(), (*v / *q).round_dp(4).to_string()))
        .collect();
    let (moving_avg_unit_cost, moving_avg_unit_cost_currency) = match primary_ccy {
        Some(ccy) => match qty_val_by_ccy.get(&ccy) {
            Some((q, v)) if *q > Decimal::ZERO => (
                Some((*v / *q).round_dp(4).to_string()),
                Some(ccy.to_string()),
            ),
            _ => (None, None),
        },
        None => (None, None),
    };

    // 2. Cost Rollup (CK11N)
    let cost_rollup = compute_ck11n_cost_rollup(
        &state,
        &actor,
        &allowed_companies,
        &part_id,
        &bom_relations,
        &universe,
    );
    let rollup_ccy_str = cost_rollup
        .get("currency")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let (standard_unit_cost, standard_unit_cost_currency) = match std_cost_from_ledger {
        Some((d, ccy)) => (Some(d.round_dp(4).to_string()), Some(ccy.to_string())),
        None => (
            cost_rollup
                .get("total_unit_cost")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            rollup_ccy_str.clone(),
        ),
    };

    let mesh_url = resolve_mesh_url_for_part(
        &state,
        &actor,
        &part_id,
        &universe.parts_json,
        &universe.cad_files,
    );

    // 3. Direct BOM Components (CS03) — strictly scoped to actor and FX-converted cleanly
    let fx_table = snap.fx_table();
    let (_, fy_end) = snap.fiscal_year_range();
    let actor_fallback_co = allowed_companies.first().unwrap_or(&default_co);
    let actor_fallback_ccy = company_functional_currency(&state, &*store, actor_fallback_co);
    let parent_ccy = rollup_ccy_str
        .as_deref()
        .and_then(|s| Currency::new(s).ok())
        .or(primary_ccy)
        .unwrap_or(actor_fallback_ccy);

    let bom_components: Vec<Value> = bom_relations
        .iter()
        .filter(|r| r.parent == part_id)
        .map(|r| {
            let eff_qty = r.qty_per * (Decimal::ONE + r.scrap_rate);
            let desc = universe
                .aggregates
                .get(&r.child)
                .map(|a| a.description.clone())
                .unwrap_or_else(|| {
                    part_description_fallback(
                        &state,
                        &actor,
                        &universe.parts_json,
                        &universe.live_pos,
                        &r.child,
                    )
                });
            let scoped_mrp_cost = snap.mrp_input.as_ref().and_then(|m| {
                m.parts.iter().find_map(|p| {
                    if p.part_id.as_str() != r.child || p.unit_cost <= Decimal::ZERO {
                        return None;
                    }
                    let co = state
                        .company_for_plant(&p.plant)
                        .unwrap_or_else(|| default_co.clone());
                    if !actor.can_access_scope(&co, Some(&p.plant)) {
                        return None;
                    }
                    let ccy = company_functional_currency(&state, &*store, &co);
                    Some((p.unit_cost, ccy))
                })
            });
            let (raw_cost, raw_ccy) = scoped_mrp_cost
                .or_else(|| {
                    universe.ledgers.values().find_map(|ledger| {
                        ledger.positions().find_map(|pos| {
                            if pos.key.part_id.as_str() == r.child
                                && pos.on_hand > Decimal::ZERO
                                && actor.can_access_scope(&ledger.company, Some(&pos.key.plant))
                            {
                                pos.average_unit_cost().map(|c| (c, pos.currency))
                            } else {
                                None
                            }
                        })
                    })
                })
                .or_else(|| {
                    universe.parts_json.get(&r.child).and_then(|pj| {
                        pj.buy
                            .iter()
                            .find_map(|b| b.price)
                            .filter(|c| *c > Decimal::ZERO)
                            .map(|c| (c, company_functional_currency(&state, &*store, &default_co)))
                    })
                })
                .unwrap_or((Decimal::ZERO, parent_ccy));

            let (display_uc, display_ccy, fx_missing) = if raw_ccy == parent_ccy || raw_cost.is_zero() {
                (raw_cost, parent_ccy, false)
            } else {
                match fx_table.rate(raw_ccy, parent_ccy, fy_end) {
                    Ok(rate) => (raw_cost * rate, parent_ccy, false),
                    Err(_) => (raw_cost, raw_ccy, true),
                }
            };
            let ext_cost = eff_qty * display_uc;
            json!({
                "part_id": r.child,
                "description": desc,
                "qty_per": r.qty_per.normalize().to_string(),
                "scrap_rate": r.scrap_rate.normalize().to_string(),
                "effective_qty_per": eff_qty.normalize().to_string(),
                "unit": r.unit,
                "unit_cost": fmt_money_dp(display_uc, display_ccy),
                "extended_cost": fmt_money_dp(ext_cost, display_ccy),
                "currency": display_ccy.to_string(),
                "source_unit_cost": fmt_money_dp(raw_cost, raw_ccy),
                "source_currency": raw_ccy.to_string(),
                "fx_conversion_missing": fx_missing,
            })
        })
        .collect();

    // 4. Multi-Level Where-Used (CS15) via BFS up reverse BOM edges
    let mut parents_by_child: BTreeMap<String, Vec<&BomRelation>> = BTreeMap::new();
    for rel in &bom_relations {
        parents_by_child
            .entry(rel.child.clone())
            .or_default()
            .push(rel);
    }
    let mut where_used: Vec<Value> = Vec::new();
    let mut visited: BTreeSet<(String, u32)> = BTreeSet::new();
    let mut queue: VecDeque<(String, u32, Decimal)> = VecDeque::new();
    queue.push_back((part_id.clone(), 0, Decimal::ONE));
    let mut expanded_nodes: BTreeSet<String> = BTreeSet::new();
    expanded_nodes.insert(part_id.clone());

    while let Some((cur, depth, cum_qty)) = queue.pop_front() {
        if depth >= 16 {
            continue;
        }
        if let Some(parent_rels) = parents_by_child.get(&cur) {
            for rel in parent_rels {
                let next_depth = depth + 1;
                let eff_qty = rel.qty_per * (Decimal::ONE + rel.scrap_rate);
                let next_cum = cum_qty * eff_qty;
                if visited.insert((rel.parent.clone(), next_depth)) {
                    let parent_desc = universe
                        .aggregates
                        .get(&rel.parent)
                        .map(|a| a.description.clone())
                        .unwrap_or_else(|| {
                            part_description_fallback(
                                &state,
                                &actor,
                                &universe.parts_json,
                                &universe.live_pos,
                                &rel.parent,
                            )
                        });
                    where_used.push(json!({
                        "parent_part_id": rel.parent,
                        "parent_description": parent_desc,
                        "via_child_part_id": cur,
                        "qty_per": rel.qty_per.normalize().to_string(),
                        "effective_qty_per": eff_qty.normalize().to_string(),
                        "cumulative_qty_per": next_cum.normalize().to_string(),
                        "depth": next_depth,
                    }));
                }
                if expanded_nodes.insert(rel.parent.clone()) {
                    queue.push_back((rel.parent.clone(), next_depth, next_cum));
                }
            }
        }
    }

    // 5. Open Purchase Orders (ME23N)
    let open_purchase_orders: Vec<Value> = universe
        .live_pos
        .iter()
        .filter(|po| !matches!(po.status, PoStatus::Closed | PoStatus::Cancelled))
        .filter_map(|po| {
            let matching_lines: Vec<Value> = po
                .lines
                .iter()
                .filter(|l| l.part_id.as_str() == part_id)
                .map(|l| {
                    json!({
                        "line_no": l.line_no,
                        "part_id": l.part_id,
                        "description": l.description,
                        "ordered_qty": l.ordered_qty.normalize().to_string(),
                        "received_qty": l.received_qty.normalize().to_string(),
                        "open_qty": l.open_qty().normalize().to_string(),
                        "unit": format_unit_short(l.unit),
                        "unit_price": l.unit_price.to_string(),
                        "wbs_id": l.wbs_id,
                        "expected_delivery": l.expected_delivery,
                    })
                })
                .collect();
            if matching_lines.is_empty() {
                return None;
            }
            Some(json!({
                "po_id": po.id,
                "company": po.company,
                "plant": po.plant,
                "vendor_id": po.vendor_id,
                "currency": po.currency,
                "status": po.status,
                "created_at": po.created_at,
                "approved_by": po.approved_by,
                "lines": matching_lines,
            }))
        })
        .collect();

    // 6. Open Work Orders (CO03) making or consuming this part
    let open_work_orders: Vec<Value> = snap
        .work_orders
        .iter()
        .filter(|wo| actor.can_access_scope(&wo.company, Some(&wo.plant)))
        .filter_map(|wo| {
            let produces = wo.part_id.as_str() == part_id;
            let consumes_res: Vec<&bomcad_ops::ComponentReservation> = wo
                .reservations
                .iter()
                .filter(|r| r.part_id.as_str() == part_id)
                .collect();
            if !produces && consumes_res.is_empty() {
                return None;
            }
            let role = match (produces, !consumes_res.is_empty()) {
                (true, true) => "produces_and_consumes",
                (true, false) => "produces",
                (false, true) => "consumes",
                (false, false) => unreachable!(),
            };
            Some(json!({
                "work_order_id": wo.id,
                "company": wo.company,
                "plant": wo.plant,
                "part_id": wo.part_id,
                "revision": wo.revision,
                "role": role,
                "status": wo.status,
                "is_open": wo.status.is_open_for_scheduling(),
                "planned_qty": wo.planned_qty.value.normalize().to_string(),
                "completed_qty": wo.completed_qty.normalize().to_string(),
                "planned_start": wo.planned_start,
                "planned_due": wo.planned_due,
                "wbs_id": wo.wbs_id,
                "component_reservations": consumes_res,
            }))
        })
        .collect();

    // 7. Open Sales Orders (VA03)
    let open_sales_orders: Vec<Value> = snap
        .sales_orders
        .iter()
        .filter(|so| {
            actor.can_access_scope(&so.company, Some(&so.plant))
                && !matches!(so.status, SalesOrderStatus::Closed | SalesOrderStatus::Cancelled)
        })
        .filter_map(|so| {
            let matching_lines: Vec<Value> = so
                .lines
                .iter()
                .filter(|l| l.part_id.as_str() == part_id)
                .map(|l| {
                    json!({
                        "line_no": l.line_no,
                        "part_id": l.part_id,
                        "description": l.description,
                        "ordered_qty": l.ordered_qty.normalize().to_string(),
                        "allocated_qty": l.allocated_qty.normalize().to_string(),
                        "shipped_qty": l.shipped_qty.normalize().to_string(),
                        "open_to_ship": l.open_to_ship().normalize().to_string(),
                        "unit": format_unit_short(l.unit),
                        "net_unit_price": l.net_unit_price.to_string(),
                        "line_total": l.line_total.to_string(),
                        "promised_date": l.promised_date,
                        "wbs_id": l.wbs_id,
                    })
                })
                .collect();
            if matching_lines.is_empty() {
                return None;
            }
            Some(json!({
                "sales_order_id": so.id,
                "company": so.company,
                "plant": so.plant,
                "customer_id": so.customer_id,
                "currency": so.currency,
                "status": so.status,
                "order_date": so.order_date,
                "requested_delivery_date": so.requested_delivery_date,
                "promised_delivery_date": so.promised_delivery_date,
                "lines": matching_lines,
            }))
        })
        .collect();

    // 8. Live MD04 Stock/Requirements & Pegging for this part (with live StockLedger unrestricted overlay)
    let md04_payload = if let Some(mrp_raw) = &snap.mrp_input {
        let mut scoped_mrp = scope_mrp_input_for_actor(snap, &default_co, &actor, mrp_raw, None);
        // Refresh unrestricted stock from live StockLedger so MIGO 101 & STO rescue reflect immediately
        let mut live_unrestricted: BTreeMap<PartId, Decimal> = BTreeMap::new();
        for (co, ledger) in &universe.ledgers {
            for pos in ledger.positions() {
                if matches!(pos.key.bucket, StockBucket::Unrestricted)
                    && pos.on_hand > Decimal::ZERO
                    && actor.can_access_scope(co, Some(&pos.key.plant))
                {
                    *live_unrestricted
                        .entry(pos.key.part_id.clone())
                        .or_insert(Decimal::ZERO) += pos.on_hand;
                }
            }
        }
        if !live_unrestricted.is_empty() {
            let scoped_part_set: BTreeSet<PartId> =
                scoped_mrp.parts.iter().map(|p| p.part_id.clone()).collect();
            for (pid, qty) in live_unrestricted {
                if scoped_part_set.contains(&pid) {
                    scoped_mrp.initial_stock.insert(pid, qty);
                }
            }
        }

        match run_mrp(&scoped_mrp) {
            Ok(out) => {
                let pid_key = PartId::new(part_id.clone());
                let list = out.md04.get(&pid_key).cloned();
                let planned_orders: Vec<_> = out
                    .planned_orders
                    .into_iter()
                    .filter(|po| po.part_id == pid_key)
                    .collect();
                let pegging_links: Vec<_> = out
                    .pegging_links
                    .into_iter()
                    .filter(|l| l.part_id == pid_key || l.root_part_id == pid_key)
                    .collect();
                let exceptions: Vec<_> = out
                    .exceptions
                    .into_iter()
                    .filter(|e| e.part_id == pid_key)
                    .collect();
                json!({
                    "available": list.is_some(),
                    "planning_date": out.planning_date,
                    "list": list,
                    "planned_orders": planned_orders,
                    "pegging_links": pegging_links,
                    "exceptions": exceptions,
                })
            }
            Err(_) => json!({
                "available": false,
                "list": null,
                "planned_orders": [],
                "pegging_links": [],
                "exceptions": [],
            }),
        }
    } else {
        json!({
            "available": false,
            "list": null,
            "planned_orders": [],
            "pegging_links": [],
            "exceptions": [],
        })
    };

    // 9. Scoped SAP Shadow-Diff Anomalies referencing this part
    let sap_anomalies: Vec<Value> = universe
        .anomalies
        .iter()
        .filter(|a| anomaly_references_part(a, &part_id))
        .cloned()
        .collect();

    ok_json(json!({
        "part": {
            "part_id": agg.part_id,
            "description": agg.description,
            "unit": agg.unit,
            "mesh_url": mesh_url,
            "standard_unit_cost": standard_unit_cost,
            "standard_unit_cost_currency": standard_unit_cost_currency,
            "moving_avg_unit_cost": moving_avg_unit_cost,
            "moving_avg_unit_cost_currency": moving_avg_unit_cost_currency,
            "moving_avg_unit_cost_by_currency": moving_avg_by_currency,
            "total_value_by_currency": total_value_by_currency,
        },
        "total_value_by_currency": total_value_by_currency,
        "stock_positions": stock_positions,
        "bom_components": bom_components,
        "where_used": where_used,
        "cost_rollup": cost_rollup,
        "open_purchase_orders": open_purchase_orders,
        "open_work_orders": open_work_orders,
        "open_sales_orders": open_sales_orders,
        "md04": md04_payload,
        "sap_anomalies": sap_anomalies,
    }))
}

// ============================================================================
// 3. GET /api/finance/journal (ACDOCA / FB03 / FAGLL03 Universal Journal Explorer)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct JournalExplorerQuery {
    company: Option<String>,
    account: Option<String>,
    period: Option<String>,
    wbs: Option<String>,
    doc_type: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
}

fn infer_doc_type(event_type: &str, entry: &JournalEntry) -> &'static str {
    if event_type == "journal.reversed" || entry.reverses_entry_id.is_some() {
        return "REV";
    }
    let id_u = entry.id.to_ascii_uppercase();
    let ref_u = entry.reference.to_ascii_uppercase();
    if id_u.starts_with("FX-") || ref_u.starts_with("FX-") {
        return "FX";
    }
    if entry.source_event_id.is_some()
        || id_u.starts_with("JE-GR-")
        || ref_u.starts_with("PO")
        || ref_u.starts_with("GR:")
        || ref_u.starts_with("STO")
    {
        return "WE";
    }
    if id_u.starts_with("AP-") || id_u.contains("VEND") || ref_u.starts_with("AP-") {
        return "KR";
    }
    if id_u.starts_with("AR-") || ref_u.starts_with("INV-") || ref_u.starts_with("SO-") {
        return "DR";
    }
    if id_u.contains("PAYROLL") || id_u.contains("WO-") || ref_u.starts_with("WO-") {
        return "CO";
    }
    "SA"
}

async fn api_finance_journal_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<JournalExplorerQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    let hint = default_open_period_hint(&state);

    let target_companies: Vec<CompanyCode> = match q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => {
            let co = CompanyCode::new(c);
            authorize(&actor, Permission::ReadAll, &co, None).map_err(map_rbac_err)?;
            vec![co]
        }
        None => authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(map_rbac_err)?,
    };

    let engine = FinanceEngine::new(WRITER_ID);
    let limit = q.limit.unwrap_or(150).clamp(1, 500);
    let acct_filter = q
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let period_filter = q
        .period
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let wbs_filter = q.wbs.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let doc_type_filter = q
        .doc_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase());
    let text_filter = q
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    struct RawJournalRow {
        seq: u64,
        event_id: String,
        event_type: String,
        reverses_event_id: Option<String>,
        entry: JournalEntry,
    }

    let allow_company_wide_financials = actor.allowed_plants.is_empty();
    let mut rows: Vec<RawJournalRow> = Vec::new();
    let mut reversed_by_orig_entry: BTreeMap<(CompanyCode, String), String> = BTreeMap::new();
    let mut reversed_by_orig_event: BTreeMap<String, String> = BTreeMap::new();

    for co in &target_companies {
        let events = store
            .query(&EventFilter {
                company: Some(co.clone()),
                aggregate_type: Some("journal".to_string()),
                ..Default::default()
            })
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
        for ev in events {
            if !actor.can_access_scope(&ev.company, ev.plant.as_ref()) {
                continue;
            }
            if !allow_company_wide_financials && ev.plant.is_none() {
                continue;
            }
            if ev.event_type != "journal.posted" && ev.event_type != "journal.reversed" {
                continue;
            }
            let Ok(entry) = serde_json::from_value::<JournalEntry>(ev.payload.clone()) else {
                continue;
            };
            if ev.event_type == "journal.reversed" {
                if let Some(ref orig_id) = entry.reverses_entry_id {
                    reversed_by_orig_entry
                        .insert((entry.company.clone(), orig_id.clone()), entry.id.clone());
                }
                if let Some(orig_ev_id) = ev.reverses {
                    reversed_by_orig_event.insert(orig_ev_id.to_string(), entry.id.clone());
                }
            }
            rows.push(RawJournalRow {
                seq: ev.seq.unwrap_or(0),
                event_id: ev.id.to_string(),
                event_type: ev.event_type,
                reverses_event_id: ev.reverses.map(|u| u.to_string()),
                entry,
            });
        }
    }

    // Sort newest first so live FB01/FB50/FB08/MIGO postings surface immediately
    rows.sort_by(|a, b| {
        b.entry
            .posting_date
            .cmp(&a.entry.posting_date)
            .then(b.seq.cmp(&a.seq))
            .then(b.entry.id.cmp(&a.entry.id))
    });

    let mut matched: Vec<Value> = Vec::new();
    let mut total_matched_count = 0usize;
    let mut totals_by_currency: BTreeMap<Currency, (Decimal, Decimal)> = BTreeMap::new();
    let mut page_totals_by_currency: BTreeMap<Currency, (Decimal, Decimal)> = BTreeMap::new();
    let mut all_entries_balanced = true;
    let mut line_count = 0usize;
    let mut page_line_count = 0usize;
    let mut distinct_accounts: BTreeSet<String> = BTreeSet::new();

    for row in rows {
        let entry = &row.entry;
        let doc_type = infer_doc_type(&row.event_type, entry);

        if let Some(pf) = period_filter
            && entry.period.key() != pf
        {
            continue;
        }
        if let Some(af) = acct_filter
            && !entry.lines.iter().any(|l| l.account.as_str() == af)
        {
            continue;
        }
        if let Some(wf) = wbs_filter
            && !entry
                .lines
                .iter()
                .any(|l| l.wbs.as_ref().is_some_and(|w| w.as_str() == wf))
        {
            continue;
        }
        if let Some(ref dtf) = doc_type_filter
            && doc_type != dtf.as_str()
        {
            continue;
        }
        if let Some(ref needle) = text_filter {
            let hit = entry.id.to_ascii_lowercase().contains(needle)
                || entry.reference.to_ascii_lowercase().contains(needle)
                || entry.posted_by.to_ascii_lowercase().contains(needle)
                || entry.company.as_str().to_ascii_lowercase().contains(needle)
                || entry.lines.iter().any(|l| {
                    l.account.as_str().to_ascii_lowercase().contains(needle)
                        || l.memo.to_ascii_lowercase().contains(needle)
                        || l.wbs
                            .as_ref()
                            .is_some_and(|w| w.as_str().to_ascii_lowercase().contains(needle))
                        || l.cost_center
                            .as_ref()
                            .is_some_and(|c| c.as_str().to_ascii_lowercase().contains(needle))
                        || l.part_id
                            .as_ref()
                            .is_some_and(|p| p.as_str().to_ascii_lowercase().contains(needle))
                });
            if !hit {
                continue;
            }
        }

        total_matched_count += 1;
        let entry_balanced = entry.validate_balanced().is_ok();
        if !entry_balanced {
            all_entries_balanced = false;
        }

        let mut entry_dr = Decimal::ZERO;
        let mut entry_cr = Decimal::ZERO;
        let entry_fn_ccy = entry
            .lines
            .first()
            .map(|l| l.functional_currency)
            .unwrap_or(Currency::USD);
        let include_row = matched.len() < limit;
        let mut enriched_lines = if include_row {
            Vec::with_capacity(entry.lines.len())
        } else {
            Vec::new()
        };

        for l in &entry.lines {
            entry_dr += l.functional_debit;
            entry_cr += l.functional_credit;
            let ccy_slot = totals_by_currency
                .entry(l.functional_currency)
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            ccy_slot.0 += l.functional_debit;
            ccy_slot.1 += l.functional_credit;
            distinct_accounts.insert(l.account.as_str().to_string());
            if include_row {
                let page_slot = page_totals_by_currency
                    .entry(l.functional_currency)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                page_slot.0 += l.functional_debit;
                page_slot.1 += l.functional_credit;
                page_line_count += 1;
                enriched_lines.push(json!({
                    "account": l.account,
                    "account_name": engine.coa().name_or_code(&l.account),
                    "debit": l.debit.to_string(),
                    "credit": l.credit.to_string(),
                    "currency": l.currency,
                    "functional_debit": l.functional_debit.to_string(),
                    "functional_credit": l.functional_credit.to_string(),
                    "functional_currency": l.functional_currency,
                    "cost_center": l.cost_center,
                    "wbs": l.wbs,
                    "partner_company": l.partner_company,
                    "part_id": l.part_id,
                    "lot_id": l.lot_id,
                    "memo": l.memo,
                }));
            }
        }
        line_count += entry.lines.len();

        if include_row {
            let reversed_by = reversed_by_orig_entry
                .get(&(entry.company.clone(), entry.id.clone()))
                .or_else(|| reversed_by_orig_event.get(&row.event_id))
                .cloned();
            let is_reversed = reversed_by.is_some();
            let description = entry
                .lines
                .first()
                .map(|l| l.memo.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(entry.reference.as_str())
                .to_string();

            matched.push(json!({
                "id": entry.id,
                "event_id": row.event_id,
                "event_type": row.event_type,
                "doc_type": doc_type,
                "company": entry.company,
                "functional_currency": entry_fn_ccy,
                "posting_date": entry.posting_date,
                "document_date": entry.document_date,
                "period": entry.period.key(),
                "reference": entry.reference,
                "description": description,
                "posted_by": entry.posted_by,
                "source_event_id": entry.source_event_id,
                "reversal_of": entry.reverses_entry_id,
                "reverses_entry_id": entry.reverses_entry_id,
                "reverses_event_id": row.reverses_event_id,
                "is_reversed": is_reversed,
                "reversed_by": reversed_by,
                "total_debit": fmt_money_dp(entry_dr, entry_fn_ccy),
                "total_credit": fmt_money_dp(entry_cr, entry_fn_ccy),
                "balanced": entry_balanced,
                "lines": enriched_lines,
            }));
        }
    }

    let totals_by_currency_json: BTreeMap<String, Value> = totals_by_currency
        .iter()
        .map(|(ccy, (dr, cr))| {
            (
                ccy.to_string(),
                json!({
                    "total_debit": fmt_money_dp(*dr, *ccy),
                    "total_credit": fmt_money_dp(*cr, *ccy),
                    "balanced": dr == cr,
                }),
            )
        })
        .collect();
    let page_totals_by_currency_json: BTreeMap<String, Value> = page_totals_by_currency
        .iter()
        .map(|(ccy, (dr, cr))| {
            (
                ccy.to_string(),
                json!({
                    "total_debit": fmt_money_dp(*dr, *ccy),
                    "total_credit": fmt_money_dp(*cr, *ccy),
                    "balanced": dr == cr,
                }),
            )
        })
        .collect();
    let (scalar_debit, scalar_credit) = match totals_by_currency.len() {
        0 => (json!("0.00"), json!("0.00")),
        1 => {
            let (ccy, (dr, cr)) = totals_by_currency.iter().next().unwrap();
            (
                json!(fmt_money_dp(*dr, *ccy)),
                json!(fmt_money_dp(*cr, *ccy)),
            )
        }
        _ => (Value::Null, Value::Null),
    };
    let summary_balanced =
        all_entries_balanced && totals_by_currency.values().all(|(dr, cr)| dr == cr);

    ok_json(json!({
        "entries": matched,
        "summary": {
            "entry_count": total_matched_count,
            "returned_count": matched.len(),
            "truncated": total_matched_count > matched.len(),
            "line_count": line_count,
            "page_line_count": page_line_count,
            "total_debit": scalar_debit,
            "total_credit": scalar_credit,
            "totals_by_currency": totals_by_currency_json,
            "page_totals_by_currency": page_totals_by_currency_json,
            "currencies": totals_by_currency.keys().map(ToString::to_string).collect::<Vec<_>>(),
            "distinct_accounts": distinct_accounts.len(),
            "balanced": summary_balanced,
        }
    }))
}

// ============================================================================
// 4. POST /api/finance/journal (FB01 / FB50 Live Manual Journal Entry)
// ============================================================================

#[derive(Debug, Deserialize)]
struct ManualJournalLineInput {
    account: String,
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    amount: Option<Value>,
    #[serde(default)]
    debit: Option<Value>,
    #[serde(default)]
    credit: Option<Value>,
    #[serde(default)]
    cost_center: Option<String>,
    #[serde(default)]
    wbs: Option<String>,
    #[serde(default, alias = "memo")]
    text: Option<String>,
    #[serde(default)]
    partner_company: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PostManualJournalRequest {
    #[serde(default)]
    id: Option<String>,
    company: String,
    posting_date: String,
    #[serde(default)]
    document_date: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    reference: Option<String>,
    lines: Vec<ManualJournalLineInput>,
}

fn parse_line_debit_credit(
    idx: usize,
    line: &ManualJournalLineInput,
) -> Result<(Decimal, Decimal), (StatusCode, Json<Value>)> {
    let parse_opt_amt = |val: Option<&Value>, label: &str| -> Result<Option<Decimal>, (StatusCode, Json<Value>)> {
        match val {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
            Some(v) => decimal_from_json(v)
                .map(Some)
                .map_err(|e| {
                    err_json(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!("line {} invalid {label}: {e}", idx + 1),
                    )
                }),
        }
    };

    if let Some(ref raw_side) = line.side {
        let amt = parse_opt_amt(line.amount.as_ref(), "amount")?.ok_or_else(|| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} with side '{}' requires positive amount", idx + 1, raw_side),
            )
        })?;
        if amt <= Decimal::ZERO {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} amount must be positive (> 0), got {amt}", idx + 1),
            ));
        }
        match raw_side.trim().to_ascii_lowercase().as_str() {
            "debit" | "dr" | "d" | "s" => Ok((amt, Decimal::ZERO)),
            "credit" | "cr" | "c" | "h" => Ok((Decimal::ZERO, amt)),
            other => Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} invalid side '{other}'; expected 'debit' or 'credit'", idx + 1),
            )),
        }
    } else {
        let dr = parse_opt_amt(line.debit.as_ref(), "debit")?.unwrap_or(Decimal::ZERO);
        let cr = parse_opt_amt(line.credit.as_ref(), "credit")?.unwrap_or(Decimal::ZERO);
        if dr < Decimal::ZERO || cr < Decimal::ZERO {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} debit/credit amounts cannot be negative", idx + 1),
            ));
        }
        if (dr > Decimal::ZERO && cr > Decimal::ZERO) || (dr.is_zero() && cr.is_zero()) {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "line {} must specify exactly one positive debit or credit amount (> 0)",
                    idx + 1
                ),
            ));
        }
        Ok((dr, cr))
    }
}

const INVENTORY_CONTROL_ACCOUNTS: &[&str] = &[
    accounts::INVENTORY_RAW,
    accounts::INVENTORY_WIP,
    accounts::INVENTORY_FG,
    accounts::INVENTORY_Q_STOCK,
    accounts::INVENTORY_QUARANTINE,
    accounts::INTERCOMPANY_IN_TRANSIT,
];

async fn api_finance_journal_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PostManualJournalRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);

    // Check RBAC permission & Agent/Auditor block BEFORE field validation (403 before 422).
    if is_agent_or_auditor_only(&actor) || !actor.has_permission(Permission::PostJournal) {
        return Err(map_rbac_err((
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: Permission::PostJournal.to_string(),
                company: if req.company.trim().is_empty() {
                    default_co.to_string()
                } else {
                    req.company.trim().to_string()
                },
            }
            .to_string(),
        )));
    }

    let company_str = req.company.trim();
    if company_str.is_empty() {
        let known = state.inner.snapshot.known_companies(&*store);
        let allowed_cos =
            authorize_any_company(&actor, Permission::PostJournal, &known, &default_co)
                .map_err(map_rbac_err)?;
        if !actor.allowed_plants.is_empty()
            && !allowed_cos
                .iter()
                .any(|co| has_company_wide_plant_scope(&state, &actor, co))
        {
            return Err(err_json(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: plant-restricted actor '{}' does not hold full company-wide plant scope to post manual journal entries",
                    actor.id
                ),
            ));
        }
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "company code must not be empty",
        ));
    }
    let company = CompanyCode::new(company_str);

    // Strict RBAC: Permission::PostJournal + company scope + full company plant scope
    authorize(&actor, Permission::PostJournal, &company, None).map_err(map_rbac_err)?;
    ensure_company_wide_plant_scope(&state, &actor, &company, "post manual journal entries")?;

    let posting_date = NaiveDate::parse_from_str(req.posting_date.trim(), "%Y-%m-%d").map_err(|_| {
        err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("invalid posting_date '{}'; expected YYYY-MM-DD", req.posting_date),
        )
    })?;
    let document_date = match req.document_date.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("invalid document_date '{s}'; expected YYYY-MM-DD"),
            )
        })?,
        None => posting_date,
    };

    if req.lines.len() < 2 {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "manual journal entry requires at least 2 lines",
        ));
    }

    // Serialize validate -> append critical section to prevent duplicate JE ID / OB52 TOCTOU races,
    // and re-read `state.store()` after acquiring `write_lock` in case graduation swapped stores.
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();

    // Enforce OB52 closed-period protection before building/posting
    let period = ensure_period_open_ob52(&state, &*store, &actor, &company, posting_date)?;

    let hint = default_open_period_hint(&state);
    let func_ccy = company_functional_currency(&state, &*store, &company);
    let tx_ccy = match req.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => Currency::new(c).map_err(|e| map_phase3_erp_err(e, &hint))?,
        None => func_ccy,
    };
    let fx_rate = if tx_ccy == func_ccy {
        Decimal::ONE
    } else {
        state
            .inner
            .snapshot
            .fx_table()
            .rate(tx_ccy, func_ccy, posting_date)
            .map_err(|e| map_phase3_erp_err(e, &hint))?
    };

    let engine = FinanceEngine::new(WRITER_ID);
    let mut lines = Vec::with_capacity(req.lines.len());
    let mut sum_dr = Decimal::ZERO;
    let mut sum_cr = Decimal::ZERO;
    let tx_dp = tx_ccy.minor_units();
    let default_memo = if !req.description.trim().is_empty() {
        req.description.trim().to_string()
    } else {
        req.reference
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Manual FB50 journal entry")
            .to_string()
    };

    for (idx, inp) in req.lines.iter().enumerate() {
        let acct_str = inp.account.trim();
        if acct_str.is_empty() {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} account code cannot be empty", idx + 1),
            ));
        }
        let acct = AccountCode::new(acct_str);
        if !engine.coa().contains(&acct) {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} unknown GL account '{}'", idx + 1, acct_str),
            ));
        }
        if INVENTORY_CONTROL_ACCOUNTS.contains(&acct.as_str()) {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "line {} cannot post manually to inventory control account '{}'; use LedgerService stock movements so MATDOC subledger and ACDOCA GL remain reconciled",
                    idx + 1,
                    acct_str
                ),
            ));
        }

        let (mut dr, mut cr) = parse_line_debit_credit(idx, inp)?;
        if dr.normalize().scale() > tx_dp || cr.normalize().scale() > tx_dp {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "line {} amount decimal precision exceeds {tx_ccy} minor units ({tx_dp})",
                    idx + 1
                ),
            ));
        }
        if dr.scale() > tx_dp {
            dr = dr.round_dp(tx_dp);
        }
        if cr.scale() > tx_dp {
            cr = cr.round_dp(tx_dp);
        }

        sum_dr = sum_dr.checked_add(dr).ok_or_else(|| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} debit sum numeric overflow", idx + 1),
            )
        })?;
        sum_cr = sum_cr.checked_add(cr).ok_or_else(|| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("line {} credit sum numeric overflow", idx + 1),
            )
        })?;

        let memo = inp
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| default_memo.clone());

        let mut jl = if dr > Decimal::ZERO {
            JournalLine::debit(acct, dr, tx_ccy, memo)
        } else {
            JournalLine::credit(acct, cr, tx_ccy, memo)
        };
        if tx_ccy != func_ccy {
            jl = jl
                .try_with_functional(func_ccy, fx_rate)
                .map_err(|e| map_phase3_erp_err(e, &hint))?;
        }
        jl.cost_center = inp
            .cost_center
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(CostCenter::new);
        jl.wbs = inp
            .wbs
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new);
        jl.partner_company = inp
            .partner_company
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(CompanyCode::new);
        jl.part_id = inp
            .part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PartId::new);
        lines.push(jl);
    }

    if sum_dr != sum_cr {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "Journal entry is unbalanced: total debit ({sum_dr}) != total credit ({sum_cr}) in {tx_ccy}"
            ),
        ));
    }

    // Deterministically absorb small functional-currency FX rounding residuals on balanced
    // multi-line foreign entries (e.g. 33.34 + 33.33 + 33.33 vs 100.00 in foreign currency).
    if tx_ccy != func_ccy {
        let fn_dp = func_ccy.minor_units();
        let mut sum_fn_dr = Decimal::ZERO;
        let mut sum_fn_cr = Decimal::ZERO;
        for l in &lines {
            sum_fn_dr = sum_fn_dr.checked_add(l.functional_debit).ok_or_else(|| {
                err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "functional debit sum numeric overflow",
                )
            })?;
            sum_fn_cr = sum_fn_cr.checked_add(l.functional_credit).ok_or_else(|| {
                err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "functional credit sum numeric overflow",
                )
            })?;
        }
        let diff = sum_fn_dr.checked_sub(sum_fn_cr).ok_or_else(|| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "functional balance difference numeric overflow",
            )
        })?;
        if !diff.is_zero() {
            let minor_step = Decimal::new(1, fn_dp);
            let max_drift = minor_step * Decimal::from((lines.len() / 2).max(1));
            if diff.abs() <= max_drift {
                if diff > Decimal::ZERO {
                    if let Some(target) = lines
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, l)| l.functional_debit > diff)
                        .max_by(|(i1, l1), (i2, l2)| {
                            l1.functional_debit
                                .cmp(&l2.functional_debit)
                                .then(i1.cmp(i2))
                        })
                        .map(|(_, l)| l)
                    {
                        target.functional_debit -= diff;
                    } else if let Some(target) = lines
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, l)| l.functional_credit > Decimal::ZERO)
                        .max_by(|(i1, l1), (i2, l2)| {
                            l1.functional_credit
                                .cmp(&l2.functional_credit)
                                .then(i1.cmp(i2))
                        })
                        .map(|(_, l)| l)
                    {
                        target.functional_credit += diff;
                    }
                } else {
                    let abs_diff = -diff;
                    if let Some(target) = lines
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, l)| l.functional_credit > abs_diff)
                        .max_by(|(i1, l1), (i2, l2)| {
                            l1.functional_credit
                                .cmp(&l2.functional_credit)
                                .then(i1.cmp(i2))
                        })
                        .map(|(_, l)| l)
                    {
                        target.functional_credit -= abs_diff;
                    } else if let Some(target) = lines
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, l)| l.functional_debit > Decimal::ZERO)
                        .max_by(|(i1, l1), (i2, l2)| {
                            l1.functional_debit
                                .cmp(&l2.functional_debit)
                                .then(i1.cmp(i2))
                        })
                        .map(|(_, l)| l)
                    {
                        target.functional_debit += abs_diff;
                    }
                }
            }
        }
    }

    let entry_id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let short = &Uuid::now_v7().simple().to_string()[20..].to_ascii_uppercase();
            format!("JE-FB50-{}-{short}", company.as_str())
        });
    let reference = req
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| default_memo.clone());

    let entry = JournalEntry {
        id: entry_id,
        company: company.clone(),
        posting_date,
        document_date,
        period,
        reference,
        source_event_id: None,
        reverses_entry_id: None,
        lines,
        posted_by: actor.id.clone(),
    };

    let before_seq = store.latest_seq().unwrap_or(0);
    let posted = engine
        .post_manual_journal(&*store, &actor, entry)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    let (_, fy_end) = state.inner.snapshot.fiscal_year_range();
    let tb_as_of = posting_date.max(fy_end);
    let tb = engine
        .trial_balance(&*store, &company, tb_as_of)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    let tb_variance = tb.total_debits - tb.total_credits;

    ok_json(json!({
        "event_id": posted.event_id,
        "entry": posted.entry,
        "trial_balance": {
            "company": tb.company,
            "as_of": tb.as_of,
            "functional_currency": tb.functional_currency,
            "total_debits": fmt_money_dp(tb.total_debits, tb.functional_currency),
            "total_credits": fmt_money_dp(tb.total_credits, tb.functional_currency),
            "variance": fmt_money_dp(tb_variance, tb.functional_currency),
            "is_balanced": tb.is_balanced && tb_variance.is_zero(),
        },
        "events_emitted": emitted.len(),
    }))
}

// ============================================================================
// 5. POST /api/finance/journal/{id}/reverse (FB08 Live Journal Reversal)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ReverseJournalRequest {
    #[serde(default)]
    reversal_date: Option<String>,
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

async fn api_finance_journal_reverse(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(entry_id): AxumPath<String>,
    body: Option<Json<ReverseJournalRequest>>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let hint = default_open_period_hint(&state);
    let req = body.map(|b| b.0).unwrap_or_default();

    // Enforce RBAC permission & Agent/Auditor block BEFORE probing journal IDs or field checks.
    let default_co = state.inner.snapshot.default_company(&*store);
    let known = state.inner.snapshot.known_companies(&*store);
    if is_agent_or_auditor_only(&actor) || !actor.has_permission(Permission::PostJournal) {
        return Err(map_rbac_err((
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: Permission::PostJournal.to_string(),
                company: req.company.unwrap_or_else(|| default_co.to_string()),
            }
            .to_string(),
        )));
    }

    let req_company = req
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    if let Some(ref co) = req_company {
        authorize(&actor, Permission::PostJournal, co, None).map_err(map_rbac_err)?;
        ensure_company_wide_plant_scope(&state, &actor, co, "reverse journal entries")?;
    } else {
        let allowed_cos =
            authorize_any_company(&actor, Permission::PostJournal, &known, &default_co)
                .map_err(map_rbac_err)?;
        if !actor.allowed_plants.is_empty()
            && !allowed_cos
                .iter()
                .any(|co| has_company_wide_plant_scope(&state, &actor, co))
        {
            return Err(err_json(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: plant-restricted actor '{}' does not hold full company-wide plant scope to reverse journal entries",
                    actor.id
                ),
            ));
        }
    }

    let id = entry_id.trim();
    if id.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "journal entry id must not be empty",
        ));
    }

    // Serialize validate -> reverse critical section so concurrent double-reversal is impossible,
    // and re-read `state.store()` after acquiring `write_lock` in case graduation swapped stores.
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();

    // Scope journal lookup strictly to `(actor, req_company)` so foreign-company IDs return 404
    // (eliminating 403 vs 404 cross-tenant existence oracles).
    let raw_matches = store
        .query(&EventFilter {
            company: req_company.clone(),
            aggregate_type: Some("journal".to_string()),
            aggregate_id: Some(id.to_string()),
            event_type: Some("journal.posted".to_string()),
            ..Default::default()
        })
        .map_err(|e| map_phase3_erp_err(e, &hint))?;

    let mut authorized: Vec<_> = raw_matches
        .into_iter()
        .filter(|ev| {
            actor.can_access_scope(&ev.company, None)
                && has_company_wide_plant_scope(&state, &actor, &ev.company)
        })
        .collect();

    if authorized.is_empty() {
        return Err(err_json(
            StatusCode::NOT_FOUND,
            format!("journal entry '{id}' not found"),
        ));
    }
    if authorized.len() > 1 {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "ambiguous journal entry '{id}' exists in multiple companies; specify 'company'"
            ),
        ));
    }
    let orig_ev = authorized.remove(0);

    authorize(&actor, Permission::PostJournal, &orig_ev.company, None).map_err(map_rbac_err)?;
    ensure_company_wide_plant_scope(&state, &actor, &orig_ev.company, "reverse journal entries")?;

    let orig_entry: JournalEntry = serde_json::from_value(orig_ev.payload.clone())
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // Check double-reversal explicitly -> HTTP 409 CONFLICT
    let prior_revs = store
        .query(&EventFilter {
            company: Some(orig_ev.company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.reversed".to_string()),
            ..Default::default()
        })
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    if prior_revs.iter().any(|r| {
        r.reverses == Some(orig_ev.id)
            || serde_json::from_value::<JournalEntry>(r.payload.clone())
                .ok()
                .and_then(|je| je.reverses_entry_id)
                .as_deref()
                == Some(id)
    }) {
        return Err(err_json(
            StatusCode::CONFLICT,
            format!("Journal entry '{id}' has already been reversed"),
        ));
    }

    let reversal_date = match req
        .reversal_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("invalid reversal_date '{s}'; expected YYYY-MM-DD"),
            )
        })?,
        None => default_open_posting_date(&state).max(orig_entry.posting_date),
    };

    // Delegate OB52 period validation to `FinanceEngine::validate_entry_period_writable`
    // so valid Period-13 December adjustment reversals are preserved when Period 12 is closed.
    let engine = FinanceEngine::new(WRITER_ID);
    let reversal_period = if orig_entry.period.period == 13
        && reversal_date.year() == orig_entry.period.year
        && reversal_date.month() == 12
    {
        orig_entry.period
    } else {
        FiscalPeriod::from_date(reversal_date)
    };
    engine
        .validate_entry_period_writable(
            &*store,
            &actor,
            &orig_ev.company,
            reversal_period,
            reversal_date,
        )
        .map_err(|e| map_phase3_erp_err(e, &hint))?;

    let before_seq = store.latest_seq().unwrap_or(0);
    let posted = engine
        .reverse_journal_for_company_with_reason(
            &*store,
            &actor,
            &orig_ev.company,
            id,
            reversal_date,
            req.reason.as_deref(),
        )
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    let (_, fy_end) = state.inner.snapshot.fiscal_year_range();
    let tb_as_of = reversal_date.max(fy_end);
    let tb = engine
        .trial_balance(&*store, &orig_ev.company, tb_as_of)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    let tb_variance = tb.total_debits - tb.total_credits;

    ok_json(json!({
        "event_id": posted.event_id,
        "reversal_of": id,
        "reason": req.reason,
        "entry": posted.entry,
        "trial_balance": {
            "company": tb.company,
            "as_of": tb.as_of,
            "functional_currency": tb.functional_currency,
            "total_debits": fmt_money_dp(tb.total_debits, tb.functional_currency),
            "total_credits": fmt_money_dp(tb.total_credits, tb.functional_currency),
            "variance": fmt_money_dp(tb_variance, tb.functional_currency),
            "is_balanced": tb.is_balanced && tb_variance.is_zero(),
        },
        "events_emitted": emitted.len(),
    }))
}

// ============================================================================
// 6. GET /api/finance/periods (OB52 12-Period Close Matrix + FAGL_FCV Preview)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct PeriodsQuery {
    company: Option<String>,
    fiscal_year: Option<i32>,
    as_of: Option<String>,
}

async fn api_finance_periods(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PeriodsQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let snap = &state.inner.snapshot;
    let known = snap.known_companies(&*store);
    let default_co = snap.default_company(&*store);
    let hint = default_open_period_hint(&state);

    let target_companies: Vec<CompanyCode> = match q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => {
            let co = CompanyCode::new(c);
            authorize(&actor, Permission::ReadAll, &co, None).map_err(map_rbac_err)?;
            vec![co]
        }
        None => authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(map_rbac_err)?,
    };

    let fy = q.fiscal_year.unwrap_or(snap.fiscal_year);
    let _fy_start = NaiveDate::from_ymd_opt(fy, 1, 1)
        .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, format!("invalid fiscal_year {fy}")))?;
    let fy_end = NaiveDate::from_ymd_opt(fy, 12, 31)
        .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, format!("invalid fiscal_year {fy}")))?;
    let as_of = match q.as_of.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("invalid as_of date '{s}'; expected YYYY-MM-DD"),
            )
        })?,
        None => fy_end,
    };
    let as_of_fy_start = NaiveDate::from_ymd_opt(as_of.year(), 1, 1).ok_or_else(|| {
        err_json(
            StatusCode::BAD_REQUEST,
            format!("invalid as_of fiscal year {}", as_of.year()),
        )
    })?;

    // Include Period 1..=12, year-end adjustment Period 13 (YYYY-13), and next fiscal year's P01.
    let mut periods_list: Vec<FiscalPeriod> = (1u8..=13)
        .filter_map(|m| FiscalPeriod::new(fy, m).ok())
        .collect();
    if let Ok(next_p1) = FiscalPeriod::new(fy + 1, 1) {
        periods_list.push(next_p1);
    }
    let period_columns: Vec<String> = periods_list.iter().map(FiscalPeriod::key).collect();

    let engine = FinanceEngine::new(WRITER_ID);
    let fx_table = snap.fx_table();
    let reporting_ccy = snap.reporting_currency();
    let allow_company_wide_financials = actor.allowed_plants.is_empty();

    // Non-mutating consolidation lookup over `as_of_fy_start..=as_of` matching `?as_of=`
    // to cross-check exact IAS 21 / ASC 830 CTA (3200) per entity.
    // Filter to entities with complete closing+average FX rates so one entity missing FX (e.g. JP01)
    // never blanks exact IAS 21 CTA for healthy foreign subsidiaries (e.g. DE01, MX01).
    let consolidation_cta: BTreeMap<CompanyCode, (Decimal, Decimal, Decimal)> =
        if allow_company_wide_financials && !target_companies.is_empty() {
            let fx_ready_companies: Vec<CompanyCode> = target_companies
                .iter()
                .filter(|co| {
                    let func_ccy = company_functional_currency(&state, &*store, co);
                    func_ccy == reporting_ccy
                        || (fx_table.rate(func_ccy, reporting_ccy, as_of).is_ok()
                            && period_average_fx_rate(
                                &fx_table,
                                func_ccy,
                                reporting_ccy,
                                as_of_fy_start,
                                as_of,
                            )
                            .is_ok())
                })
                .cloned()
                .collect();
            if fx_ready_companies.is_empty() {
                BTreeMap::new()
            } else {
                engine
                    .consolidate_group(
                        &*store,
                        &fx_ready_companies,
                        reporting_ccy,
                        &fx_table,
                        as_of_fy_start,
                        as_of,
                    )
                    .ok()
                    .map(|rep| {
                        rep.entities
                            .into_iter()
                            .map(|e| {
                                (
                                    e.company,
                                    (e.average_fx_rate, e.closing_fx_rate, e.cta_adjustment),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
        } else {
            BTreeMap::new()
        };

    let mut company_rows = Vec::with_capacity(target_companies.len());
    let mut fx_entities = Vec::new();
    let mut open_foreign_items_all = Vec::new();
    let mut total_cta_delta_usd = Decimal::ZERO;
    let mut total_cta_complete = true;
    let mut total_unrealized_fx_6110_reporting = Decimal::ZERO;
    let mut total_unrealized_fx_6110_complete = true;
    let mut total_unrealized_fx_6110_by_currency: BTreeMap<Currency, Decimal> = BTreeMap::new();
    let mut incomplete_fx_6110_currencies: BTreeSet<Currency> = BTreeSet::new();
    let mut missing_fx_rates: BTreeSet<String> = BTreeSet::new();

    for co in &target_companies {
        let legal_name = snap
            .companies
            .iter()
            .find(|c| &c.code == co)
            .map(|c| c.legal_name.clone())
            .unwrap_or_else(|| co.to_string());
        let func_ccy = company_functional_currency(&state, &*store, co);

        // Journal counts & debit/credit totals per period (respecting actor plant scope)
        let mut je_stats: BTreeMap<String, (usize, Decimal, Decimal)> = BTreeMap::new();
        if let Ok(je_evs) = store.query(&EventFilter {
            company: Some(co.clone()),
            aggregate_type: Some("journal".to_string()),
            ..Default::default()
        }) {
            for ev in je_evs {
                if (ev.event_type != "journal.posted" && ev.event_type != "journal.reversed")
                    || !actor.can_access_scope(&ev.company, ev.plant.as_ref())
                {
                    continue;
                }
                if !allow_company_wide_financials && ev.plant.is_none() {
                    continue;
                }
                if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
                    let slot = je_stats
                        .entry(je.period.key())
                        .or_insert((0, Decimal::ZERO, Decimal::ZERO));
                    slot.0 += 1;
                    for l in &je.lines {
                        slot.1 += l.functional_debit;
                        slot.2 += l.functional_credit;
                    }
                }
            }
        }

        // Latest close metadata per period from period.closed events
        let mut close_meta: BTreeMap<String, (String, String)> = BTreeMap::new();
        if let Ok(pevs) = store.query(&EventFilter {
            company: Some(co.clone()),
            aggregate_type: Some("period".to_string()),
            event_type: Some("period.closed".to_string()),
            ..Default::default()
        }) {
            for ev in pevs {
                close_meta.insert(
                    ev.aggregate_id,
                    (ev.actor_id, ev.occurred_at.to_rfc3339()),
                );
            }
        }

        let p13_status = FiscalPeriod::new(fy, 13)
            .ok()
            .map(|p13| engine.period_status(&*store, co, p13))
            .transpose()
            .map_err(|e| map_phase3_erp_err(e, &hint))?
            .unwrap_or(PeriodStatus::Open);

        let mut period_cells = Vec::with_capacity(periods_list.len());
        let mut closed_count = 0usize;
        let mut soft_closed_count = 0usize;
        let mut open_count = 0usize;

        for p in &periods_list {
            let status = engine
                .period_status(&*store, co, *p)
                .map_err(|e| map_phase3_erp_err(e, &hint))?;
            let status_str = match status {
                PeriodStatus::Open => {
                    open_count += 1;
                    "open"
                }
                PeriodStatus::SoftClosed => {
                    soft_closed_count += 1;
                    "soft_closed"
                }
                PeriodStatus::Closed => {
                    closed_count += 1;
                    "closed"
                }
            };
            // Closing or soft-closing YYYY-13 locks regular December (YYYY-12) postings.
            let locked_by_period_13 = p.period == 12 && p13_status != PeriodStatus::Open;
            let posting_allowed = status == PeriodStatus::Open && !locked_by_period_13;

            let key = p.key();
            let (j_cnt, dr, cr) = je_stats
                .get(&key)
                .cloned()
                .unwrap_or((0, Decimal::ZERO, Decimal::ZERO));
            let (closed_by, closed_at) = close_meta
                .get(&key)
                .map(|(a, t)| (Some(a.clone()), Some(t.clone())))
                .unwrap_or((None, None));

            period_cells.push(json!({
                "period": key,
                "year": p.year,
                "month": p.period,
                "is_adjustment_period": p.period == 13,
                "status": status_str,
                "locked_by_period_13": locked_by_period_13,
                "posting_allowed": posting_allowed,
                "journal_count": j_cnt,
                "total_debit": fmt_money_dp(dr, func_ccy),
                "total_credit": fmt_money_dp(cr, func_ccy),
                "closed_by": closed_by,
                "closed_at": closed_at,
            }));
        }

        company_rows.push(json!({
            "company": co,
            "legal_name": legal_name,
            "functional_currency": func_ccy,
            "closed_count": closed_count,
            "soft_closed_count": soft_closed_count,
            "open_count": open_count,
            "periods": period_cells,
        }));

        // Gate company-wide Balance Sheet & open AP/AR FAGL_FCV data for plant-scoped actors.
        if !allow_company_wide_financials {
            continue;
        }

        // Non-mutating FAGL_FCV open foreign-currency AP/AR items (6110) with active_revaluation_deltas parity
        let mut entity_open_fx_6110 = Decimal::ZERO;
        let mut entity_open_fx_count = 0usize;
        let mut entity_open_fx_complete = true;
        let prior_deltas = engine
            .active_revaluation_deltas(&*store, co, as_of)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
        let mut open_items = engine.open_ar_items(&*store, co, as_of).unwrap_or_default();
        open_items.extend(engine.open_ap_items(&*store, co, as_of).unwrap_or_default());
        for item in open_items {
            if item.currency == item.functional_currency || item.open_amount.is_zero() {
                continue;
            }
            let closing_rate = match fx_table.rate(item.currency, item.functional_currency, as_of) {
                Ok(r) => r,
                Err(_) => {
                    entity_open_fx_count += 1;
                    entity_open_fx_complete = false;
                    incomplete_fx_6110_currencies.insert(item.functional_currency);
                    missing_fx_rates
                        .insert(format!("{}->{}", item.currency, item.functional_currency));
                    total_unrealized_fx_6110_complete = false;
                    continue;
                }
            };
            let prior_delta = prior_deltas
                .get(&(item.subledger, item.invoice_id.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let carrying_fn = item
                .open_functional_amount
                .checked_add(prior_delta)
                .ok_or_else(|| {
                    err_json(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!(
                            "FX revaluation carrying balance overflow for '{}'",
                            item.invoice_id
                        ),
                    )
                })?;
            let revalued_fn = (item.open_amount * closing_rate).round_dp_with_strategy(
                item.functional_currency.minor_units(),
                RoundingStrategy::MidpointNearestEven,
            );
            let delta = revalued_fn - carrying_fn;
            if delta.is_zero() {
                continue;
            }
            let unrealized = match item.subledger {
                bomcad_finance::SubledgerKind::Ar => delta,
                bomcad_finance::SubledgerKind::Ap => -delta,
            };
            entity_open_fx_count += 1;
            entity_open_fx_6110 += unrealized;
            *total_unrealized_fx_6110_by_currency
                .entry(item.functional_currency)
                .or_insert(Decimal::ZERO) += unrealized;

            // Convert entity's unrealized delta to reporting currency at `as_of` closing FX rate
            // before accumulating `total_unrealized_fx_6110` (never mix raw MXN + EUR + USD).
            let unrealized_reporting = if item.functional_currency == reporting_ccy {
                Some(unrealized)
            } else {
                match fx_table.rate(item.functional_currency, reporting_ccy, as_of) {
                    Ok(rep_rate) => Some(
                        (unrealized * rep_rate).round_dp_with_strategy(
                            reporting_ccy.minor_units(),
                            RoundingStrategy::MidpointNearestEven,
                        ),
                    ),
                    Err(_) => {
                        missing_fx_rates
                            .insert(format!("{}->{reporting_ccy}", item.functional_currency));
                        total_unrealized_fx_6110_complete = false;
                        None
                    }
                }
            };
            if let Some(ur) = unrealized_reporting {
                total_unrealized_fx_6110_reporting += ur;
            }

            open_foreign_items_all.push(json!({
                "company": co,
                "subledger": item.subledger,
                "invoice_id": item.invoice_id,
                "control_account": item.control_account,
                "foreign_currency": item.currency,
                "functional_currency": item.functional_currency,
                "reporting_currency": reporting_ccy,
                "open_foreign_amount": fmt_money_dp(item.open_amount, item.currency),
                "original_functional_amount": fmt_money_dp(item.open_functional_amount, item.functional_currency),
                "prior_revaluation_delta": fmt_money_dp(prior_delta, item.functional_currency),
                "book_functional_amount": fmt_money_dp(carrying_fn, item.functional_currency),
                "closing_fx_rate": closing_rate.round_dp(6).to_string(),
                "revalued_functional_amount": fmt_money_dp(revalued_fn, item.functional_currency),
                "unrealized_delta": fmt_money_dp(unrealized, item.functional_currency),
                "unrealized_delta_reporting": unrealized_reporting.map(|v| fmt_money_dp(v, reporting_ccy)),
                "target_account": accounts::FX_UNREALIZED_GAIN_LOSS,
            }));
        }

        // Non-mutating FAGL_FCV / IAS 21 entity translation preview for non-reporting-currency entities
        if func_ccy != reporting_ccy {
            let bs = engine
                .balance_sheet(&*store, co, as_of)
                .map_err(|e| map_phase3_erp_err(e, &hint))?;
            let book_balance_local = bs.total_assets - bs.total_liabilities;
            let avg_rate_opt = consolidation_cta.get(co).map(|t| t.0).or_else(|| {
                period_average_fx_rate(&fx_table, func_ccy, reporting_ccy, as_of_fy_start, as_of)
                    .ok()
            });
            let closing_rate_opt = consolidation_cta
                .get(co)
                .map(|t| t.1)
                .or_else(|| fx_table.rate(func_ccy, reporting_ccy, as_of).ok());

            if let (Some(avg_rate), Some(closing_rate)) = (avg_rate_opt, closing_rate_opt) {
                let book_usd = (book_balance_local * avg_rate).round_dp_with_strategy(
                    reporting_ccy.minor_units(),
                    RoundingStrategy::MidpointNearestEven,
                );
                let revalued_usd = (book_balance_local * closing_rate).round_dp_with_strategy(
                    reporting_ccy.minor_units(),
                    RoundingStrategy::MidpointNearestEven,
                );
                let cta_delta = consolidation_cta
                    .get(co)
                    .map(|t| t.2)
                    .unwrap_or(revalued_usd - book_usd);
                let rate_delta_usd = revalued_usd - book_usd;
                total_cta_delta_usd += cta_delta;

                fx_entities.push(json!({
                    "company": co,
                    "legal_name": legal_name,
                    "functional_currency": func_ccy,
                    "reporting_currency": reporting_ccy,
                    "book_balance_local": fmt_money_dp(book_balance_local, func_ccy),
                    "total_assets_local": fmt_money_dp(bs.total_assets, func_ccy),
                    "total_liabilities_local": fmt_money_dp(bs.total_liabilities, func_ccy),
                    "average_fx_rate": avg_rate.round_dp(6).to_string(),
                    "closing_fx_rate": closing_rate.round_dp(6).to_string(),
                    "book_usd": fmt_money_dp(book_usd, reporting_ccy),
                    "revalued_usd": fmt_money_dp(revalued_usd, reporting_ccy),
                    "unrealized_delta_usd": fmt_money_dp(rate_delta_usd, reporting_ccy),
                    "cta_adjustment_3200": fmt_money_dp(cta_delta, reporting_ccy),
                    "cta_account": accounts::CTA_FX_TRANSLATION,
                    "unrealized_fx_account": accounts::FX_UNREALIZED_GAIN_LOSS,
                    "open_foreign_items_count": entity_open_fx_count,
                    "open_foreign_unrealized_6110": if entity_open_fx_complete {
                        json!(fmt_money_dp(entity_open_fx_6110, func_ccy))
                    } else {
                        Value::Null
                    },
                    "open_foreign_fx_missing": !entity_open_fx_complete,
                    "fx_rate_missing": false,
                }));
            } else {
                // Never fabricate Decimal::ONE when FX rates are missing!
                missing_fx_rates.insert(format!("{func_ccy}->{reporting_ccy}"));
                total_cta_complete = false;
                fx_entities.push(json!({
                    "company": co,
                    "legal_name": legal_name,
                    "functional_currency": func_ccy,
                    "reporting_currency": reporting_ccy,
                    "book_balance_local": fmt_money_dp(book_balance_local, func_ccy),
                    "total_assets_local": fmt_money_dp(bs.total_assets, func_ccy),
                    "total_liabilities_local": fmt_money_dp(bs.total_liabilities, func_ccy),
                    "average_fx_rate": Value::Null,
                    "closing_fx_rate": Value::Null,
                    "book_usd": Value::Null,
                    "revalued_usd": Value::Null,
                    "unrealized_delta_usd": Value::Null,
                    "cta_adjustment_3200": Value::Null,
                    "cta_account": accounts::CTA_FX_TRANSLATION,
                    "unrealized_fx_account": accounts::FX_UNREALIZED_GAIN_LOSS,
                    "open_foreign_items_count": entity_open_fx_count,
                    "open_foreign_unrealized_6110": if entity_open_fx_complete {
                        json!(fmt_money_dp(entity_open_fx_6110, func_ccy))
                    } else {
                        Value::Null
                    },
                    "open_foreign_fx_missing": !entity_open_fx_complete,
                    "fx_rate_missing": true,
                }));
            }
        }
    }

    // Compute `next_open_period` from real open periods (first regular period 01..=12 where all
    // target companies are open — including Period-13 unlock for December!).
    let mut next_open_period: Option<String> = None;
    'search_open: for yr in fy..=(fy + 5) {
        for mo in 1u8..=12 {
            let Ok(fp) = FiscalPeriod::new(yr, mo) else {
                continue;
            };
            let p13_opt = if mo == 12 {
                FiscalPeriod::new(yr, 13).ok()
            } else {
                None
            };
            let mut all_open = !target_companies.is_empty();
            for co in &target_companies {
                let st = engine
                    .period_status(&*store, co, fp)
                    .unwrap_or(PeriodStatus::Closed);
                if st != PeriodStatus::Open {
                    all_open = false;
                    break;
                }
                if let Some(p13) = p13_opt {
                    let st13 = engine
                        .period_status(&*store, co, p13)
                        .unwrap_or(PeriodStatus::Closed);
                    if st13 != PeriodStatus::Open {
                        all_open = false;
                        break;
                    }
                }
            }
            if all_open {
                next_open_period = Some(fp.key());
                break 'search_open;
            }
        }
    }
    let next_open_period_str = next_open_period.unwrap_or_else(|| format!("{:04}-01", fy + 1));

    let mut total_unrealized_by_ccy_json: BTreeMap<String, Value> =
        total_unrealized_fx_6110_by_currency
            .iter()
            .map(|(ccy, amt)| {
                if incomplete_fx_6110_currencies.contains(ccy) {
                    (ccy.to_string(), Value::Null)
                } else {
                    (ccy.to_string(), json!(fmt_money_dp(*amt, *ccy)))
                }
            })
            .collect();
    for ccy in &incomplete_fx_6110_currencies {
        total_unrealized_by_ccy_json.insert(ccy.to_string(), Value::Null);
    }
    let incomplete_fx_6110_ccy_list: Vec<String> = incomplete_fx_6110_currencies
        .iter()
        .map(ToString::to_string)
        .collect();

    ok_json(json!({
        "fiscal_year": fy,
        "as_of": as_of,
        "next_open_period": next_open_period_str,
        "period_columns": period_columns,
        "companies": company_rows,
        "fx_revaluation_preview": {
            "non_mutating": true,
            "as_of": as_of,
            "reporting_currency": reporting_ccy,
            "restricted_for_plant_scope": !allow_company_wide_financials,
            "cta_account": accounts::CTA_FX_TRANSLATION,
            "unrealized_fx_account": accounts::FX_UNREALIZED_GAIN_LOSS,
            "entities": fx_entities,
            "open_foreign_items": open_foreign_items_all,
            "total_cta_delta_usd": if total_cta_complete {
                json!(fmt_money_dp(total_cta_delta_usd, reporting_ccy))
            } else {
                Value::Null
            },
            "total_unrealized_fx_6110": if total_unrealized_fx_6110_complete {
                json!(fmt_money_dp(total_unrealized_fx_6110_reporting, reporting_ccy))
            } else {
                Value::Null
            },
            "total_unrealized_fx_6110_by_currency": total_unrealized_by_ccy_json,
            "incomplete_fx_6110_currencies": incomplete_fx_6110_ccy_list,
            "missing_fx_rates": missing_fx_rates,
        }
    }))
}

// ============================================================================
// 7. POST /api/procure/orders (ME21N Live Create & Optional Auto-Approve PO)
// ============================================================================

#[derive(Debug, Deserialize)]
struct CreatePoLineInput {
    #[serde(default)]
    line_no: Option<u32>,
    part_id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(alias = "ordered_qty", alias = "quantity", deserialize_with = "deserialize_decimal_flex")]
    qty: Decimal,
    #[serde(default)]
    unit: Option<String>,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    unit_price: Decimal,
    #[serde(default)]
    wbs_id: Option<String>,
    #[serde(default)]
    expected_delivery: Option<NaiveDate>,
}

#[derive(Debug, Deserialize)]
struct CreatePoRequest {
    #[serde(default, alias = "id")]
    po_id: Option<String>,
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    vendor_id: String,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    fx_rate_to_functional: Option<Decimal>,
    #[serde(default)]
    auto_approve: bool,
    #[serde(default)]
    lines: Vec<CreatePoLineInput>,
    // Optional single-line shorthand fields
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, alias = "ordered_qty", alias = "quantity", deserialize_with = "deserialize_opt_decimal_flex")]
    qty: Option<Decimal>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    unit_price: Option<Decimal>,
    #[serde(default)]
    wbs_id: Option<String>,
    #[serde(default)]
    expected_delivery: Option<NaiveDate>,
}

async fn api_procure_create_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreatePoRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let hint = default_open_period_hint(&state);
    let default_co = state.inner.snapshot.default_company(&*store);

    // Strict RBAC BEFORE field / plant-company mismatch validation (403 before 422):
    // - Never allow Agent or Auditor to directly issue live POs
    // - Approving (`auto_approve: true`) requires Permission::ApprovePo (Buyer or Admin)
    // - Drafting (`auto_approve: false`) requires Permission::ApprovePo OR Role::Planner + WriteDraft
    if is_agent_or_auditor_only(&actor) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            format!(
                "unauthorized: actor '{}' cannot directly create purchase orders (use shortage copilot approval queue)",
                actor.id
            ),
        ));
    }
    let required_perm = if req.auto_approve {
        if !actor.has_permission(Permission::ApprovePo) {
            return Err(map_rbac_err((
                StatusCode::FORBIDDEN,
                ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: Permission::ApprovePo.to_string(),
                    company: req
                        .company
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(default_co.as_str())
                        .to_string(),
                }
                .to_string(),
            )));
        }
        Permission::ApprovePo
    } else if actor.has_permission(Permission::ApprovePo) {
        Permission::ApprovePo
    } else if actor.roles.contains(&Role::Planner) && actor.has_permission(Permission::WriteDraft) {
        Permission::WriteDraft
    } else {
        return Err(map_rbac_err((
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: Permission::ApprovePo.to_string(),
                company: req
                    .company
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_co.as_str())
                    .to_string(),
            }
            .to_string(),
        )));
    };

    // Enforce explicit company/plant scope BEFORE plant-company mismatch validation (403 before 422).
    let req_co_opt = req
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let req_pl_opt = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    if let Some(ref co) = req_co_opt {
        authorize(&actor, required_perm, co, req_pl_opt.as_ref()).map_err(map_rbac_err)?;
    }
    if let Some(ref pl) = req_pl_opt {
        let owner = state
            .company_for_plant(pl)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, required_perm, &owner, Some(pl)).map_err(map_rbac_err)?;
    }

    let (company, plant) = resolve_company_and_plant(
        &state,
        &*store,
        req.company.as_deref(),
        req.plant.as_deref(),
    )?;
    authorize(&actor, required_perm, &company, Some(&plant)).map_err(map_rbac_err)?;

    let vendor_str = req.vendor_id.trim();
    if vendor_str.is_empty() {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "vendor_id must not be empty",
        ));
    }

    let mut raw_lines = req.lines;
    if raw_lines.is_empty()
        && let (Some(pid), Some(qty), Some(price)) = (req.part_id, req.qty, req.unit_price)
    {
        raw_lines.push(CreatePoLineInput {
            line_no: Some(1),
            part_id: pid,
            description: req.description,
            qty,
            unit: req.unit,
            unit_price: price,
            wbs_id: req.wbs_id,
            expected_delivery: req.expected_delivery,
        });
    }
    if raw_lines.is_empty() {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "purchase order must include at least one line (via 'lines' or 'part_id'+'qty'+'unit_price')",
        ));
    }

    let parts_json = load_parts_json_map(&state.inner.workspace);

    // Serialize validate -> append critical section to prevent duplicate PO ID races,
    // and re-read `state.store()` after acquiring `write_lock` in case graduation swapped stores.
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();

    let existing_pos = live_purchase_orders_for_actor(&state, &actor);
    let mut po_lines = Vec::with_capacity(raw_lines.len());
    let mut next_line_no = 1u32;

    for l in raw_lines {
        let pid = l.part_id.trim();
        if pid.is_empty() {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "PO line part_id must not be empty",
            ));
        }
        if l.qty <= Decimal::ZERO {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("PO line for '{pid}' qty must be > 0, got {}", l.qty),
            ));
        }
        if l.unit_price <= Decimal::ZERO {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "PO line for '{pid}' unit_price must be > 0, got {}",
                    l.unit_price
                ),
            ));
        }
        let line_no = l.line_no.unwrap_or(next_line_no);
        next_line_no = line_no.saturating_add(1);
        let default_unit = parts_json
            .get(pid)
            .and_then(|pj| parse_unit_flex(Some(&pj.unit), Unit::Ea).ok())
            .unwrap_or(Unit::Ea);
        let unit = parse_unit_flex(l.unit.as_deref(), default_unit)?;
        let desc = l
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                part_description_fallback(&state, &actor, &parts_json, &existing_pos, pid)
            });
        let wbs_id = l
            .wbs_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new);

        po_lines.push(PoLine {
            line_no,
            part_id: PartId::new(pid),
            description: desc,
            ordered_qty: l.qty,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit,
            unit_price: l.unit_price,
            weight_kg_per_unit: None,
            wbs_id,
            expected_delivery: l.expected_delivery,
        });
    }

    let func_ccy = company_functional_currency(&state, &*store, &company);
    let po_ccy = match req.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => Currency::new(c).map_err(|e| map_phase3_erp_err(e, &hint))?,
        None => func_ccy,
    };
    let fx_rate = if po_ccy == func_ccy {
        Decimal::ONE
    } else if let Some(r) = req.fx_rate_to_functional {
        r
    } else {
        state
            .inner
            .snapshot
            .fx_table()
            .rate(po_ccy, func_ccy, default_open_posting_date(&state))
            .map_err(|e| map_phase3_erp_err(e, &hint))?
    };

    let po_id = req
        .po_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let short = &Uuid::now_v7().simple().to_string()[20..].to_ascii_uppercase();
            format!("PO-{}-{short}", company.as_str())
        });

    let before_seq = store.latest_seq().unwrap_or(0);
    let mut po = PurchaseOrder::draft(
        po_id,
        company,
        plant,
        VendorId::new(vendor_str),
        po_ccy,
        func_ccy,
        fx_rate,
        None,
        po_lines,
        &actor,
        &*store,
        WRITER_ID,
    )
    .map_err(|e| map_phase3_erp_err(e, &hint))?;

    if req.auto_approve {
        po.approve(&actor, &*store, WRITER_ID)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
    }

    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);
    let total_ordered = po
        .total_ordered()
        .map_err(|e| map_phase3_erp_err(e, &hint))?;

    ok_json(json!({
        "purchase_order": po,
        "total_ordered": fmt_money_dp(total_ordered.amount, total_ordered.currency),
        "currency": total_ordered.currency,
        "events_emitted": emitted.len(),
    }))
}

// ============================================================================
// 8. POST /api/procure/receive (MIGO 101 Live Goods Receipt against PO)
// ============================================================================

#[derive(Debug, Deserialize)]
struct ReceiveGoodsRequest {
    po_id: String,
    part_id: String,
    #[serde(alias = "quantity", deserialize_with = "deserialize_decimal_flex")]
    qty: Decimal,
    #[serde(alias = "storage_location")]
    sloc: String,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    unit_cost: Option<Decimal>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default)]
    po_line_no: Option<u32>,
    #[serde(default)]
    delivery_note: Option<String>,
    #[serde(default, alias = "receipt_id", alias = "idempotency_key")]
    gr_id: Option<String>,
}

/// Minimal FIPS-180-4 SHA-256 for deterministic MIGO 101 idempotency UUID derivation.
fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (input.len() as u64) * 8;
    let mut padded = input.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Derives a stable, collision-resistant RFC-4122-shaped `EventId` for an explicit MIGO 101
/// receipt key `(company, po_id, gr_id, stream)` so crash-retries and interrupted-receipt recovery
/// resolve the exact same stock, journal, and PO event identities across process restarts.
pub fn deterministic_receipt_event_id(
    company: &CompanyCode,
    po_id: &str,
    gr_id: &str,
    stream: &str,
) -> EventId {
    let mut msg = Vec::with_capacity(64 + po_id.len() + gr_id.len() + stream.len());
    msg.extend_from_slice(b"bomcad:migo101:v1:");
    msg.extend_from_slice(company.as_str().as_bytes());
    msg.push(0);
    msg.extend_from_slice(po_id.as_bytes());
    msg.push(0);
    msg.extend_from_slice(gr_id.as_bytes());
    msg.push(0);
    msg.extend_from_slice(stream.as_bytes());
    let digest = sha256_bytes(&msg);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50; // version 5 marker
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 4122 variant
    EventId(Uuid::from_bytes(bytes))
}

fn parse_po_line_reason(reason: Option<&str>) -> Option<u32> {
    reason
        .and_then(|s| s.trim().strip_prefix("po_line:"))
        .and_then(|num| num.trim().parse::<u32>().ok())
}

#[allow(clippy::too_many_arguments)]
fn stock_event_matches_receipt(
    stock_ev: &bomcad_erp_core::EventEnvelope,
    company: &CompanyCode,
    plant: &PlantId,
    sloc: &StorageLocation,
    part_id: &PartId,
    po_id: &str,
    expected_base_qty: Decimal,
    expected_bucket: &StockBucket,
    expected_actual_func: Decimal,
    expected_po_line_no: Option<u32>,
    existing_po_ev: Option<&bomcad_erp_core::EventEnvelope>,
    posting_date: NaiveDate,
    lot_id: Option<&LotId>,
) -> Option<StockEventPayload> {
    if &stock_ev.company != company || stock_ev.plant.as_ref() != Some(plant) {
        return None;
    }
    let payload: StockEventPayload = serde_json::from_value(stock_ev.payload.clone()).ok()?;
    if payload.movement_type != MovementType::GoodsReceiptPo
        || payload.reference != po_id
        || &payload.part_id != part_id
        || payload.posting_date != posting_date
        || payload.base_qty != expected_base_qty
    {
        return None;
    }
    if payload.wbs_id.as_ref() != expected_bucket.wbs_id() {
        return None;
    }
    let recorded_actual_func = payload
        .total_value
        .checked_add(payload.variance_amount.unwrap_or(Decimal::ZERO))?;
    if recorded_actual_func != expected_actual_func {
        return None;
    }
    if let Some(exp_line) = expected_po_line_no {
        if let Some(recorded_line) = parse_po_line_reason(payload.reason.as_deref())
            && recorded_line != exp_line
        {
            return None;
        }
        if let Some(po_ev) = existing_po_ev
            && let Some(lines) = po_ev
                .payload
                .get("receipt")
                .and_then(|r| r.get("lines"))
                .and_then(|l| l.as_array())
        {
            let matches_line = lines.iter().any(|l| {
                l.get("po_line_no").and_then(|v| v.as_u64()) == Some(u64::from(exp_line))
            });
            if !matches_line {
                return None;
            }
        }
    }
    let delta_matches = payload.layer_deltas.iter().any(|d| {
        &d.stock_key.company == company
            && &d.stock_key.plant == plant
            && &d.stock_key.storage_location == sloc
            && &d.stock_key.part_id == part_id
            && &d.stock_key.bucket == expected_bucket
            && d.stock_key.lot_id.as_ref() == lot_id
    });
    if !delta_matches {
        return None;
    }
    Some(payload)
}

/// Reconstructs the exact balanced `journal.posted` entry and envelope matching an already-persisted
/// MIGO 101 `stock.received` event when recovering from a split-state interrupted receipt.
/// Preserves the exact inventory GL account (`1300`..`1390`) from `(bucket, inventory_class)`,
/// `stock_payload.total_value`, and any `StandardCost` `5100` PPV variance.
#[allow(clippy::too_many_arguments)]
fn reconstruct_migo_receipt_journal(
    stock_ev: &bomcad_erp_core::EventEnvelope,
    stock_payload: &StockEventPayload,
    company: &CompanyCode,
    plant: &PlantId,
    tx_ccy: Currency,
    actual_tx_total: Decimal,
    actual_func_total: Decimal,
    actor_id: &str,
    journal_event_id: EventId,
    corr_id: &str,
    je_id_override: Option<String>,
) -> Result<(JournalEntry, bomcad_erp_core::EventEnvelope), ErpError> {
    let bucket = stock_payload
        .dest_key
        .as_ref()
        .map(|k| &k.bucket)
        .or_else(|| stock_payload.layer_deltas.first().map(|d| &d.stock_key.bucket))
        .unwrap_or(&StockBucket::Unrestricted);
    let inv_acct = bucket.inventory_account(stock_payload.inventory_class);
    let func_ccy = stock_payload.currency;
    let inv_value_func = stock_payload.total_value;
    let wbs = stock_payload
        .wbs_id
        .clone()
        .or_else(|| bucket.wbs_id().cloned());
    let inv_memo = format!("PO GR 101 {}", stock_payload.reference);
    let offset_memo = "GR/IR clearing";
    let var_memo = "Purchase price variance";
    let var_acct = stock_payload
        .variance_account
        .clone()
        .unwrap_or_else(|| AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE));
    let is_std = matches!(
        stock_payload.valuation_method,
        ValuationMethod::StandardCost { .. }
    );
    let variance_func = if is_std {
        stock_payload
            .variance_amount
            .unwrap_or(actual_func_total - inv_value_func)
    } else {
        stock_payload.variance_amount.unwrap_or(Decimal::ZERO)
    };
    let offset_func = inv_value_func + variance_func;

    let mut lines = Vec::new();
    if tx_ccy != func_ccy && !is_std && variance_func.is_zero() {
        let mut dr = JournalLine::debit(inv_acct.clone(), actual_tx_total, tx_ccy, &inv_memo)
            .with_wbs(wbs.clone())
            .with_part(
                Some(stock_payload.part_id.clone()),
                stock_payload.lot_id.clone(),
            );
        dr.functional_currency = func_ccy;
        dr.functional_debit = inv_value_func;

        let mut cr = JournalLine::credit(
            AccountCode::from(accounts::GR_IR_CLEARING),
            actual_tx_total,
            tx_ccy,
            offset_memo,
        )
        .with_wbs(wbs.clone())
        .with_part(
            Some(stock_payload.part_id.clone()),
            stock_payload.lot_id.clone(),
        );
        cr.functional_currency = func_ccy;
        cr.functional_credit = inv_value_func;

        lines.push(dr);
        lines.push(cr);
    } else {
        if !inv_value_func.is_zero() {
            lines.push(
                JournalLine::debit(inv_acct.clone(), inv_value_func, func_ccy, &inv_memo)
                    .with_wbs(wbs.clone())
                    .with_part(
                        Some(stock_payload.part_id.clone()),
                        stock_payload.lot_id.clone(),
                    ),
            );
        }
        if variance_func > Decimal::ZERO {
            lines.push(
                JournalLine::debit(var_acct, variance_func, func_ccy, var_memo)
                    .with_wbs(wbs.clone())
                    .with_part(
                        Some(stock_payload.part_id.clone()),
                        stock_payload.lot_id.clone(),
                    ),
            );
        } else if variance_func < Decimal::ZERO {
            lines.push(
                JournalLine::credit(var_acct, -variance_func, func_ccy, var_memo)
                    .with_wbs(wbs.clone())
                    .with_part(
                        Some(stock_payload.part_id.clone()),
                        stock_payload.lot_id.clone(),
                    ),
            );
        }
        if !offset_func.is_zero() {
            lines.push(
                JournalLine::credit(
                    AccountCode::from(accounts::GR_IR_CLEARING),
                    offset_func,
                    func_ccy,
                    offset_memo,
                )
                .with_wbs(wbs.clone())
                .with_part(
                    Some(stock_payload.part_id.clone()),
                    stock_payload.lot_id.clone(),
                ),
            );
        }
        if lines.is_empty() {
            lines.push(
                JournalLine::debit(inv_acct, Decimal::ZERO, func_ccy, &inv_memo)
                    .with_wbs(wbs.clone())
                    .with_part(
                        Some(stock_payload.part_id.clone()),
                        stock_payload.lot_id.clone(),
                    ),
            );
            lines.push(
                JournalLine::credit(
                    AccountCode::from(accounts::GR_IR_CLEARING),
                    Decimal::ZERO,
                    func_ccy,
                    offset_memo,
                )
                .with_wbs(wbs)
                .with_part(
                    Some(stock_payload.part_id.clone()),
                    stock_payload.lot_id.clone(),
                ),
            );
        }
    }

    let je_id = je_id_override.unwrap_or_else(|| format!("JE-{}", stock_ev.id));
    let je = JournalEntry {
        id: je_id,
        company: company.clone(),
        posting_date: stock_payload.posting_date,
        document_date: stock_payload.posting_date,
        period: FiscalPeriod::from_date(stock_payload.posting_date),
        reference: stock_payload.reference.clone(),
        source_event_id: Some(stock_ev.id),
        reverses_entry_id: None,
        lines,
        posted_by: actor_id.to_string(),
    };
    je.validate_balanced()?;

    let mut je_env = bomcad_erp_core::EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        actor_id.to_string(),
        WRITER_ID,
        "journal",
        je.id.clone(),
        "journal.posted",
        serde_json::to_value(&je)?,
    )
    .with_occurred_at(offset_within_period_bucket(
        stock_ev.occurred_at,
        chrono::Duration::microseconds(1),
    ));
    je_env.id = journal_event_id;
    je_env.causation_id = Some(stock_ev.id);
    je_env.correlation_id = Some(corr_id.to_string());
    Ok((je, je_env))
}

/// Offsets `base` by `delta` while guaranteeing the result remains inside `base`'s UTC `YYYY-MM`
/// `period_bucket()` (clamping to the last nanosecond of that month if `base` is within `delta`
/// of month-end so multi-stream Tier 1 JSONL commits stay in a single segment).
fn offset_within_period_bucket(
    base: chrono::DateTime<chrono::Utc>,
    delta: chrono::Duration,
) -> chrono::DateTime<chrono::Utc> {
    let candidate = base + delta;
    if candidate.year() == base.year() && candidate.month() == base.month() {
        candidate
    } else {
        let (next_year, next_month) = if base.month() == 12 {
            (base.year() + 1, 1)
        } else {
            (base.year(), base.month() + 1)
        };
        NaiveDate::from_ymd_opt(next_year, next_month, 1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|dt| dt.and_utc() - chrono::Duration::nanoseconds(1))
            .filter(|clamped| *clamped >= base)
            .unwrap_or(base)
    }
}

fn is_stock_event_reversed(
    store: &dyn EventStore,
    company: &CompanyCode,
    stock_event_id: EventId,
) -> bool {
    store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("stock".to_string()),
            ..Default::default()
        })
        .map(|evs| evs.iter().any(|e| e.reverses == Some(stock_event_id)))
        .unwrap_or(false)
}

async fn api_procure_receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ReceiveGoodsRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let hint = default_open_period_hint(&state);
    let default_co = state.inner.snapshot.default_company(&*store);

    // Enforce RBAC permission, Agent/Auditor block, and explicit company/plant scope BEFORE
    // field validation or PO lookups (403 before 422; no existence oracle).
    if is_agent_or_auditor_only(&actor) || !actor.has_permission(Permission::PostStock) {
        return Err(map_rbac_err((
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: Permission::PostStock.to_string(),
                company: req.company.unwrap_or_else(|| default_co.to_string()),
            }
            .to_string(),
        )));
    }
    let req_company = req
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let req_plant = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    if let Some(ref co) = req_company {
        authorize(&actor, Permission::PostStock, co, req_plant.as_ref()).map_err(map_rbac_err)?;
    }
    if let Some(ref pl) = req_plant {
        let owner = state
            .company_for_plant(pl)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, Permission::PostStock, &owner, Some(pl)).map_err(map_rbac_err)?;
    }
    if req_company.is_none() && req_plant.is_none() {
        let known = state.inner.snapshot.known_companies(&*store);
        authorize_any_company(&actor, Permission::PostStock, &known, &default_co)
            .map_err(map_rbac_err)?;
    }

    let po_id = req.po_id.trim();
    let part_id_str = req.part_id.trim();
    let sloc_str = req.sloc.trim();
    if po_id.is_empty() {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "po_id must not be empty",
        ));
    }
    if part_id_str.is_empty() {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "part_id must not be empty",
        ));
    }
    if sloc_str.is_empty() {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sloc (storage_location) must not be empty",
        ));
    }
    if req.qty <= Decimal::ZERO {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("qty must be > 0, got {}", req.qty),
        ));
    }

    let posting_date = match req
        .posting_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("invalid posting_date '{s}'; expected YYYY-MM-DD"),
            )
        })?,
        None => default_open_posting_date(&state),
    };

    // Serialize validate -> append critical section so concurrent MIGO over-receipt is impossible,
    // and re-read `state.store()` after acquiring `write_lock` in case graduation swapped stores.
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();

    // Look up PO strictly scoped to `(actor, req_company)` so unauthorized cross-tenant POs
    // return 404 identically to unknown PO IDs (zero 403 vs 404 existence oracle).
    let scoped_live_pos = live_purchase_orders_for_actor(&state, &actor);
    let mut matched_pos: Vec<PurchaseOrder> = scoped_live_pos
        .into_iter()
        .filter(|p| p.id == po_id && req_company.as_ref().is_none_or(|c| &p.company == c))
        .collect();
    if matched_pos.len() > 1 {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("ambiguous PO '{po_id}' exists in multiple companies; specify 'company'"),
        ));
    }
    let matched_po = matched_pos.pop();

    let explicit_gr_id = req
        .gr_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let lot_id = req
        .lot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(LotId::new);
    let part_id = PartId::new(part_id_str);
    let sloc = StorageLocation::new(sloc_str);

    // Resolve target PO (or scheduled receipt), enforce RBAC + field compatibility FIRST
    // (deferring `PoStatus::Received` / `open_qty` rejection until after checking idempotent
    // replay so a post-commit crash-retry of a full PO receipt succeeds idempotently).
    let (
        company,
        plant,
        receipt_qty,
        unit_cost,
        tx_ccy,
        fx_rate_opt,
        unit,
        wbs_opt,
        mut matched_po_gr,
        sr_remaining,
    ) = if let Some(po) = matched_po {
        // Authorize actor against authoritative PO company/plant BEFORE any status/idempotency check
        authorize(&actor, Permission::PostStock, &po.company, Some(&po.plant))
            .map_err(map_rbac_err)?;
        if let Some(ref sc) = req_company
            && sc != &po.company
        {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "PO '{}' belongs to company '{}', not '{}'",
                    po.id, po.company, sc
                ),
            ));
        }
        if let Some(ref sp) = req_plant
            && sp != &po.plant
        {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("PO '{}' belongs to plant '{}', not '{}'", po.id, po.plant, sp),
            ));
        }

        // For multi-line same-part POs, if `explicit_gr_id` was already recorded on `po.receipts`
        // (or on an interrupted `stock.received` event), bind to that receipt's `po_line_no` first
        // and fail closed with 409 Conflict if the caller passed a conflicting `req.po_line_no`.
        let prior_gr_line_no: Option<u32> = if let Some(ref gid) = explicit_gr_id {
            if let Some(existing_gr) = po.receipts.iter().find(|r| r.gr_id == *gid) {
                if let Some(req_lno) = req.po_line_no {
                    if let Some(rec_line) = existing_gr
                        .lines
                        .iter()
                        .find(|l| l.po_line_no == req_lno && l.part_id.as_str() == part_id_str)
                    {
                        Some(rec_line.po_line_no)
                    } else {
                        return Err(err_json(
                            StatusCode::CONFLICT,
                            format!(
                                "idempotency conflict: gr_id '{gid}' on PO '{}' was recorded on a different line/part than line {req_lno} ('{part_id_str}')",
                                po.id
                            ),
                        ));
                    }
                } else if let Some(rec_line) = existing_gr
                    .lines
                    .iter()
                    .find(|l| l.part_id.as_str() == part_id_str)
                {
                    Some(rec_line.po_line_no)
                } else {
                    return Err(err_json(
                        StatusCode::CONFLICT,
                        format!(
                            "idempotency conflict: gr_id '{gid}' on PO '{}' was recorded for a different part than '{part_id_str}'",
                            po.id
                        ),
                    ));
                }
            } else {
                let probe_stock_id =
                    deterministic_receipt_event_id(&po.company, &po.id, gid, "stock");
                if let Some(stock_ev) = store
                    .get(probe_stock_id)
                    .map_err(|e| map_phase3_erp_err(e, &hint))?
                    && let Ok(sp) = serde_json::from_value::<StockEventPayload>(stock_ev.payload)
                {
                    if sp.part_id.as_str() != part_id_str {
                        return Err(err_json(
                            StatusCode::CONFLICT,
                            format!(
                                "idempotency conflict: interrupted gr_id '{gid}' on PO '{}' was recorded for part '{}', not '{part_id_str}'",
                                po.id, sp.part_id
                            ),
                        ));
                    }
                    if let Some(rec_lno) = parse_po_line_reason(sp.reason.as_deref()) {
                        if let Some(req_lno) = req.po_line_no
                            && req_lno != rec_lno
                        {
                            return Err(err_json(
                                StatusCode::CONFLICT,
                                format!(
                                    "idempotency conflict: interrupted gr_id '{gid}' on PO '{}' belongs to line {rec_lno}, not line {req_lno}",
                                    po.id
                                ),
                            ));
                        }
                        Some(rec_lno)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        } else {
            None
        };

        let target_line_no = prior_gr_line_no.or(req.po_line_no);
        let po_line = po
            .lines
            .iter()
            .find(|l| {
                l.part_id.as_str() == part_id_str
                    && target_line_no.is_none_or(|no| l.line_no == no)
                    && (target_line_no.is_some() || l.open_qty() > Decimal::ZERO)
            })
            .or_else(|| {
                po.lines.iter().find(|l| {
                    l.part_id.as_str() == part_id_str
                        && target_line_no.is_none_or(|no| l.line_no == no)
                })
            })
            .ok_or_else(|| {
                err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("PO '{}' has no line for part '{part_id_str}'", po.id),
                )
            })?;

        // Enforce strict unit parsing and unit compatibility against `po_line.unit`.
        let req_unit = parse_unit_flex(req.unit.as_deref(), po_line.unit)?;
        let po_qty = if req_unit == po_line.unit {
            req.qty
        } else {
            Qty::new(req.qty, req_unit)
                .convert_to(po_line.unit)
                .map_err(|e| {
                    err_json(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!(
                            "receipt unit '{req_unit}' is incompatible with PO '{}' line {} unit '{}': {e}",
                            po.id, po_line.line_no, po_line.unit
                        ),
                    )
                })?
                .value
        };

        // Disallow conflicting `req.unit_cost` overrides on matched POs.
        if let Some(uc) = req.unit_cost {
            if uc <= Decimal::ZERO {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("unit_cost must be > 0, got {uc}"),
                ));
            }
            let cost_conflict = if req_unit == po_line.unit {
                uc != po_line.unit_price
            } else {
                let req_ext = uc.checked_mul(req.qty).map(|v| v.round_dp(po.currency.minor_units()));
                let po_ext = po_line
                    .unit_price
                    .checked_mul(po_qty)
                    .map(|v| v.round_dp(po.currency.minor_units()));
                req_ext.is_none() || req_ext != po_ext
            };
            if cost_conflict {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "unit_cost ({uc}) conflicts with authorized PO '{}' line {} unit_price ({} per {})",
                        po.id, po_line.line_no, po_line.unit_price, po_line.unit
                    ),
                ));
            }
        }
        if po_line.unit_price <= Decimal::ZERO {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("PO '{}' line {} unit_price must be > 0", po.id, po_line.line_no),
            ));
        }

        let line_no = po_line.line_no;
        let line_unit = po_line.unit;
        let line_price = po_line.unit_price;
        let line_wbs = po_line.wbs_id.clone();
        let co = po.company.clone();
        let pl = po.plant.clone();
        let ccy = po.currency;
        let fx = Some(po.fx_rate_to_functional);

        (
            co,
            pl,
            po_qty,
            line_price,
            ccy,
            fx,
            line_unit,
            line_wbs,
            Some((po, line_no)),
            None,
        )
    } else {
        // No matched PO: REQUIRE a matching authorized `scheduled_receipt`, else return 404
        // (blocking fabricated phantom PO IDs!).
        let matched_sr = state.inner.snapshot.mrp_input.as_ref().and_then(|m| {
            m.scheduled_receipts.iter().find(|sr| {
                if sr.id != po_id || sr.part_id.as_str() != part_id_str {
                    return false;
                }
                let sr_co = state
                    .company_for_plant(&sr.plant)
                    .unwrap_or_else(|| default_co.clone());
                actor.can_access_scope(&sr_co, Some(&sr.plant))
                    && req_company.as_ref().is_none_or(|c| c == &sr_co)
            })
        });
        let Some(sr) = matched_sr else {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                format!("purchase order '{po_id}' not found"),
            ));
        };

        let sr_co = state
            .company_for_plant(&sr.plant)
            .unwrap_or_else(|| default_co.clone());
        if let Some(ref sp) = req_plant
            && sp != &sr.plant
        {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "scheduled receipt '{}' belongs to plant '{}', not '{}'",
                    sr.id, sr.plant, sp
                ),
            ));
        }
        authorize(&actor, Permission::PostStock, &sr_co, Some(&sr.plant)).map_err(map_rbac_err)?;

        let Some(uc) = req.unit_cost else {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unit_cost > 0 is required when receiving scheduled receipt '{po_id}'"),
            ));
        };
        if uc <= Decimal::ZERO {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unit_cost must be > 0, got {uc}"),
            ));
        }
        let unit = parse_unit_flex(req.unit.as_deref(), Unit::Ea)?;

        let prior_received_qty = {
            let mut sum = Decimal::ZERO;
            let evs = store
                .query(&EventFilter {
                    company: Some(sr_co.clone()),
                    aggregate_type: Some("stock".to_string()),
                    ..Default::default()
                })
                .map_err(|e| map_phase3_erp_err(e, &hint))?;
            let reversed: BTreeSet<EventId> = evs.iter().filter_map(|e| e.reverses).collect();
            for ev in evs {
                if ev.event_type == "stock.received"
                    && !reversed.contains(&ev.id)
                    && let Ok(p) = serde_json::from_value::<StockEventPayload>(ev.payload)
                    && p.reference == po_id
                    && p.part_id.as_str() == part_id_str
                {
                    sum += p.base_qty;
                }
            }
            sum
        };
        let remaining_sr = (sr.qty - prior_received_qty).max(Decimal::ZERO);
        let ccy = company_functional_currency(&state, &*store, &sr_co);
        (
            sr_co,
            sr.plant.clone(),
            req.qty,
            uc,
            ccy,
            None,
            unit,
            None,
            None,
            Some(remaining_sr),
        )
    };

    let policy = build_live_ledger_policy(
        &state,
        &*store,
        std::slice::from_ref(&company),
        Some((&part_id, unit, InventoryClass::Raw)),
    );
    let expected_base_qty = policy
        .part_config(&company, &part_id)
        .to_base_qty(Qty::new(receipt_qty, unit))
        .map_err(|e| map_phase3_erp_err(e, &hint))?;

    let gr_id = explicit_gr_id.clone().unwrap_or_else(|| {
        format!(
            "GR-{}",
            &Uuid::now_v7().simple().to_string()[20..].to_ascii_uppercase()
        )
    });
    let (stock_event_id, journal_event_id, po_event_id) = if explicit_gr_id.is_some() {
        (
            deterministic_receipt_event_id(&company, po_id, &gr_id, "stock"),
            deterministic_receipt_event_id(&company, po_id, &gr_id, "journal"),
            deterministic_receipt_event_id(&company, po_id, &gr_id, "po"),
        )
    } else {
        (EventId::now(), EventId::now(), EventId::now())
    };
    let corr_id = format!("migo101:{company}:{po_id}:{gr_id}");
    let before_seq = store.latest_seq().unwrap_or(0);

    // Idempotency & crash-recovery inspection when an explicit `gr_id` / `idempotency_key` is supplied.
    let mut idempotent_replay = false;
    let mut recovered_interrupted_receipt = false;
    let mut final_stock_event_id = stock_event_id;
    let mut final_journal_entry: Option<JournalEntry> = None;
    let mut final_base_qty = expected_base_qty;
    let mut final_total_value = bomcad_erp_core::Money::new(
        Decimal::ZERO,
        policy.functional_currency(&company),
    );
    let mut updated_po_status: Option<PoStatus> = None;

    let expected_bucket = match &wbs_opt {
        Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
        None => StockBucket::Unrestricted,
    };
    let func_ccy = policy.functional_currency(&company);
    let expected_actual_tx = (receipt_qty
        .checked_mul(unit_cost)
        .ok_or_else(|| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "receipt extended total numeric overflow",
            )
        })?)
    .round_dp_with_strategy(tx_ccy.minor_units(), RoundingStrategy::MidpointNearestEven);
    let eff_fx_rate = if tx_ccy == func_ccy {
        Decimal::ONE
    } else if let Some(r) = fx_rate_opt {
        r
    } else {
        policy
            .fx_table
            .rate(tx_ccy, func_ccy, posting_date)
            .map_err(|e| map_phase3_erp_err(e, &hint))?
    };
    let expected_actual_func = if tx_ccy == func_ccy {
        expected_actual_tx
    } else {
        (expected_actual_tx
            .checked_mul(eff_fx_rate)
            .ok_or_else(|| {
                err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "receipt functional total numeric overflow",
                )
            })?)
        .round_dp_with_strategy(func_ccy.minor_units(), RoundingStrategy::MidpointNearestEven)
    };
    let expected_po_line_no = matched_po_gr.as_ref().map(|(_, ln)| *ln);

    let mut handled_existing = false;
    if explicit_gr_id.is_some() {
        let existing_stock = store
            .get(stock_event_id)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
        let existing_journal = store
            .get(journal_event_id)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
        let existing_po_ev = store
            .get(po_event_id)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
        let po_has_gr_id = matched_po_gr
            .as_ref()
            .is_some_and(|(po, _)| po.receipts.iter().any(|r| r.gr_id == gr_id));

        if let Some(stock_ev) = existing_stock {
            if is_stock_event_reversed(&*store, &company, stock_event_id) {
                return Err(err_json(
                    StatusCode::CONFLICT,
                    format!(
                        "goods receipt '{gr_id}' on PO '{po_id}' was previously reversed; supply a new gr_id"
                    ),
                ));
            }
            let Some(stock_payload) = stock_event_matches_receipt(
                &stock_ev,
                &company,
                &plant,
                &sloc,
                &part_id,
                po_id,
                expected_base_qty.value,
                &expected_bucket,
                expected_actual_func,
                expected_po_line_no,
                existing_po_ev.as_ref(),
                posting_date,
                lot_id.as_ref(),
            ) else {
                return Err(err_json(
                    StatusCode::CONFLICT,
                    format!(
                        "idempotency conflict: gr_id '{gr_id}' on PO '{po_id}' already exists with different receipt parameters"
                    ),
                ));
            };

            let existing_je: Option<JournalEntry> = existing_journal
                .as_ref()
                .and_then(|je_ev| serde_json::from_value(je_ev.payload.clone()).ok());
            final_stock_event_id = stock_ev.id;
            final_base_qty = Qty::new(stock_payload.base_qty, stock_payload.base_unit);
            final_total_value = bomcad_erp_core::Money::new(
                stock_payload.total_value,
                policy.functional_currency(&company),
            );

            match matched_po_gr {
                Some((ref mut live_po, line_no)) if existing_po_ev.is_none() && !po_has_gr_id => {
                    // Interrupted split-receipt recovery: stock landed before crash without `po.received`
                    // (and possibly without `journal.posted`). Reconstruct any missing journal directly
                    // from `stock_payload` (exact inventory class 1300..1390 + StandardCost 5100 PPV)
                    // and commit ONLY the missing event(s) atomically with `append_expected_all`.
                    match live_po.status {
                        PoStatus::Approved | PoStatus::PartiallyReceived => {}
                        PoStatus::Received | PoStatus::Invoiced | PoStatus::Closed => {
                            return Err(err_json(
                                StatusCode::CONFLICT,
                                format!(
                                    "PO '{}' is already in status {:?} and cannot recover interrupted receipt '{gr_id}'",
                                    live_po.id, live_po.status
                                ),
                            ));
                        }
                        PoStatus::Draft | PoStatus::Cancelled => {
                            return Err(err_json(
                                StatusCode::UNPROCESSABLE_ENTITY,
                                format!(
                                    "PO '{}' is in status {:?} and must be Approved before MIGO 101 receipt",
                                    live_po.id, live_po.status
                                ),
                            ));
                        }
                    }
                    ensure_period_open_ob52(&state, &*store, &actor, &company, posting_date)?;
                    let po_version = store
                        .query(&EventFilter {
                            aggregate_type: Some("po".to_string()),
                            aggregate_id: Some(po_id.to_string()),
                            ..Default::default()
                        })
                        .map_err(|e| map_phase3_erp_err(e, &hint))?
                        .len() as u64;

                    let mut recovery_events = Vec::new();
                    let resolved_je = if let Some(je) = existing_je {
                        je
                    } else {
                        let (je, je_env) = reconstruct_migo_receipt_journal(
                            &stock_ev,
                            &stock_payload,
                            &company,
                            &plant,
                            tx_ccy,
                            expected_actual_tx,
                            expected_actual_func,
                            &actor.id,
                            journal_event_id,
                            &corr_id,
                            None,
                        )
                        .map_err(|e| map_phase3_erp_err(e, &hint))?;
                        recovery_events.push(je_env);
                        je
                    };

                    let po_prepared = live_po
                        .prepare_receive_goods(
                            GoodsReceiptRequest {
                                gr_id: gr_id.clone(),
                                receipt_date: posting_date,
                                delivery_note: req.delivery_note.clone(),
                                fx_rate_to_functional: fx_rate_opt,
                                lines: vec![GoodsReceiptLineInput {
                                    po_line_no: line_no,
                                    quantity_received: receipt_qty,
                                    lot_id: lot_id.clone(),
                                    storage_location: Some(sloc.to_string()),
                                }],
                            },
                            &actor,
                            &*store,
                            WRITER_ID,
                            Some(resolved_je.id.clone()),
                            Some(po_event_id),
                            Some(stock_ev.id),
                            Some(corr_id.clone()),
                        )
                        .map_err(|e| map_phase3_erp_err(e, &hint))?;

                    let mut po_event = po_prepared.event.clone();
                    po_event.occurred_at = offset_within_period_bucket(
                        stock_ev.occurred_at,
                        chrono::Duration::microseconds(2),
                    );
                    recovery_events.push(po_event);

                    store
                        .append_expected_all(&[("po", po_id, po_version)], &recovery_events)
                        .map_err(|e| map_phase3_erp_err(e, &hint))?;
                    live_po
                        .apply_prepared_receipt(&po_prepared)
                        .map_err(|e| map_phase3_erp_err(e, &hint))?;
                    updated_po_status = Some(live_po.status);
                    final_journal_entry = Some(resolved_je);
                    recovered_interrupted_receipt = true;
                    handled_existing = true;
                }
                Some((ref live_po, _)) if existing_je.is_none() => {
                    // Interrupted split-receipt where stock + PO receipt exist, but `journal.posted`
                    // was missing: reconstruct and append the exact missing journal so GL reconciles!
                    ensure_period_open_ob52(&state, &*store, &actor, &company, posting_date)?;
                    let linked_je_id = live_po
                        .receipts
                        .iter()
                        .find(|r| r.gr_id == gr_id)
                        .map(|r| r.journal_entry_id.clone())
                        .filter(|s| !s.trim().is_empty());
                    let (je, je_env) = reconstruct_migo_receipt_journal(
                        &stock_ev,
                        &stock_payload,
                        &company,
                        &plant,
                        tx_ccy,
                        expected_actual_tx,
                        expected_actual_func,
                        &actor.id,
                        journal_event_id,
                        &corr_id,
                        linked_je_id,
                    )
                    .map_err(|e| map_phase3_erp_err(e, &hint))?;
                    store
                        .append_expected_all(&[], &[je_env])
                        .map_err(|e| map_phase3_erp_err(e, &hint))?;
                    updated_po_status = Some(live_po.status);
                    final_journal_entry = Some(je);
                    recovered_interrupted_receipt = true;
                    handled_existing = true;
                }
                None if existing_je.is_none() => {
                    // Scheduled receipt where `stock.received` landed without `journal.posted`:
                    // reconstruct and append the exact missing journal so GL reconciles!
                    ensure_period_open_ob52(&state, &*store, &actor, &company, posting_date)?;
                    let (je, je_env) = reconstruct_migo_receipt_journal(
                        &stock_ev,
                        &stock_payload,
                        &company,
                        &plant,
                        tx_ccy,
                        expected_actual_tx,
                        expected_actual_func,
                        &actor.id,
                        journal_event_id,
                        &corr_id,
                        None,
                    )
                    .map_err(|e| map_phase3_erp_err(e, &hint))?;
                    store
                        .append_expected_all(&[], &[je_env])
                        .map_err(|e| map_phase3_erp_err(e, &hint))?;
                    final_journal_entry = Some(je);
                    recovered_interrupted_receipt = true;
                    handled_existing = true;
                }
                Some((ref live_po, _)) => {
                    updated_po_status = Some(live_po.status);
                    final_journal_entry = existing_je;
                    idempotent_replay = true;
                    handled_existing = true;
                }
                None => {
                    final_journal_entry = existing_je;
                    idempotent_replay = true;
                    handled_existing = true;
                }
            }
        } else if existing_journal.is_some() {
            return Err(err_json(
                StatusCode::CONFLICT,
                format!(
                    "idempotency conflict: journal event for gr_id '{gr_id}' on PO '{po_id}' already exists without matching stock event"
                ),
            ));
        } else if existing_po_ev.is_some() || po_has_gr_id {
            return Err(err_json(
                StatusCode::CONFLICT,
                format!(
                    "idempotency conflict: gr_id '{gr_id}' is already recorded on PO '{po_id}' without matching stock event"
                ),
            ));
        }
    }

    if !handled_existing {
        // Fresh receipt: enforce PO status, open quantity, and OB52 period lock BEFORE preparing events.
        if let Some((ref po, line_no)) = matched_po_gr {
            match po.status {
                PoStatus::Approved | PoStatus::PartiallyReceived => {}
                PoStatus::Received | PoStatus::Invoiced | PoStatus::Closed => {
                    return Err(err_json(
                        StatusCode::CONFLICT,
                        format!(
                            "PO '{}' is already in status {:?} and cannot accept further MIGO 101 receipts",
                            po.id, po.status
                        ),
                    ));
                }
                PoStatus::Draft | PoStatus::Cancelled => {
                    return Err(err_json(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!(
                            "PO '{}' is in status {:?} and must be Approved before MIGO 101 receipt",
                            po.id, po.status
                        ),
                    ));
                }
            }
            let po_line = po
                .lines
                .iter()
                .find(|l| l.line_no == line_no)
                .ok_or_else(|| {
                    err_json(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!("PO '{}' line {line_no} not found", po.id),
                    )
                })?;
            let open_qty = po_line
                .checked_open_qty()
                .map_err(|e| map_phase3_erp_err(e, &hint))?;
            if receipt_qty > open_qty {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "receipt qty ({receipt_qty}) exceeds open quantity ({open_qty}) on PO '{}' line {}",
                        po.id, po_line.line_no
                    ),
                ));
            }
        } else if let Some(remaining_sr) = sr_remaining
            && expected_base_qty.value > remaining_sr
        {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "receipt base qty ({}) exceeds remaining scheduled receipt quantity ({remaining_sr}) on '{po_id}'",
                    expected_base_qty
                ),
            ));
        }

        ensure_period_open_ob52(&state, &*store, &actor, &company, posting_date)?;

        let mut mov = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            sloc.clone(),
            part_id.clone(),
            Qty::new(receipt_qty, unit),
            unit_cost,
            posting_date,
            po_id.to_string(),
        );
        mov.currency = Some(tx_ccy);
        mov.fx_rate = fx_rate_opt;
        mov.lot_id = lot_id.clone();
        mov.correlation_id = Some(corr_id.clone());
        if let Some((_, line_no)) = matched_po_gr {
            mov.reason = Some(format!("po_line:{line_no}"));
        }
        if let Some(ref wbs) = wbs_opt {
            mov.wbs_id = Some(wbs.clone());
            mov.bucket = StockBucket::ProjectQStock(wbs.clone());
        }

        let prepared_mov = LedgerService::prepare_movement_with_ids(
            &*store,
            &actor,
            &policy,
            mov,
            Some(stock_event_id),
            Some(journal_event_id),
        )
        .map_err(|e| map_phase3_erp_err(e, &hint))?;

        if let Some((mut live_po, line_no)) = matched_po_gr {
            let po_version = store
                .query(&EventFilter {
                    aggregate_type: Some("po".to_string()),
                    aggregate_id: Some(po_id.to_string()),
                    ..Default::default()
                })
                .map_err(|e| map_phase3_erp_err(e, &hint))?
                .len() as u64;
            let po_prepared = live_po
                .prepare_receive_goods(
                    GoodsReceiptRequest {
                        gr_id: gr_id.clone(),
                        receipt_date: posting_date,
                        delivery_note: req.delivery_note.clone(),
                        fx_rate_to_functional: fx_rate_opt,
                        lines: vec![GoodsReceiptLineInput {
                            po_line_no: line_no,
                            quantity_received: receipt_qty,
                            lot_id: lot_id.clone(),
                            storage_location: Some(sloc.to_string()),
                        }],
                    },
                    &actor,
                    &*store,
                    WRITER_ID,
                    prepared_mov.journal_entry.as_ref().map(|j| j.id.clone()),
                    Some(po_event_id),
                    Some(prepared_mov.stock_event_id),
                    Some(corr_id.clone()),
                )
                .map_err(|e| map_phase3_erp_err(e, &hint))?;

            let mut po_event = po_prepared.event.clone();
            po_event.occurred_at = offset_within_period_bucket(
                prepared_mov.events[0].occurred_at,
                chrono::Duration::microseconds(2),
            );
            let mut all_events = prepared_mov.events.clone();
            all_events.push(po_event);

            // Single atomic multi-stream commit across stock + journal + purchase order:
            // all three events share the exact same `period_bucket()` on Tier 1 JSONL and commit
            // atomically so an order write failure or crash leaves zero orphan stock or journals.
            store
                .append_expected_all(
                    &[
                        (
                            "stock",
                            prepared_mov.stock_aggregate_id.as_str(),
                            prepared_mov.stock_expected_version,
                        ),
                        ("po", po_id, po_version),
                    ],
                    &all_events,
                )
                .map_err(|e| map_phase3_erp_err(e, &hint))?;

            live_po
                .apply_prepared_receipt(&po_prepared)
                .map_err(|e| map_phase3_erp_err(e, &hint))?;
            updated_po_status = Some(live_po.status);
        } else {
            store
                .append_expected_all(
                    &[(
                        "stock",
                        prepared_mov.stock_aggregate_id.as_str(),
                        prepared_mov.stock_expected_version,
                    )],
                    &prepared_mov.events,
                )
                .map_err(|e| map_phase3_erp_err(e, &hint))?;
        }

        final_stock_event_id = prepared_mov.stock_event_id;
        final_journal_entry = prepared_mov.journal_entry;
        final_base_qty = prepared_mov.base_qty;
        final_total_value = prepared_mov.total_value;
    }

    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    // Re-project live StockLedger to prove Subledger == GL 0.00 variance (across ALL 6 accounts!)
    let ledger_after = StockLedger::project(&*store, &company)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    let recon = ledger_after.reconcile();
    let bucket = match wbs_opt {
        Some(wbs) => StockBucket::ProjectQStock(wbs),
        None => StockBucket::Unrestricted,
    };
    let dest_key = StockKey::new(
        company.clone(),
        plant.clone(),
        sloc.clone(),
        part_id.clone(),
        bucket,
        lot_id,
        None,
    );
    let updated_position: Option<&StockPosition> = ledger_after.position(&dest_key);
    let journal_id = final_journal_entry.as_ref().map(|j| j.id.clone());
    let variance_str = fmt_money_dp(recon.difference, final_total_value.currency);

    ok_json(json!({
        "gr_id": gr_id,
        "idempotent_replay": idempotent_replay,
        "recovered_interrupted_receipt": recovered_interrupted_receipt,
        "movement": {
            "event_id": final_stock_event_id,
            "sap_code": "101",
            "movement_type": "goods_receipt_po",
            "po_id": po_id,
            "company": company,
            "plant": plant,
            "storage_location": sloc,
            "part_id": part_id,
            "qty": final_base_qty.value.normalize().to_string(),
            "unit": format_unit_short(final_base_qty.unit),
            "unit_cost": unit_cost.to_string(),
            "total_value": fmt_money_dp(final_total_value.amount, final_total_value.currency),
            "currency": final_total_value.currency,
            "posting_date": posting_date,
        },
        "journal_id": journal_id,
        "journal_entry": final_journal_entry,
        "updated_position": updated_position,
        "po_status": updated_po_status,
        "subledger_gl_variance": variance_str,
        "is_reconciled": recon.is_reconciled && recon.difference.is_zero(),
        "events_emitted": emitted.len(),
    }))
}

// ============================================================================
// 9. POST /api/sales/sto-rescue (Live Cross-Plant S/4 -> B1 Intercompany STO Rescue)
// ============================================================================

#[derive(Debug, Deserialize)]
struct StoRescueRequest {
    from_plant: String,
    to_plant: String,
    part_id: String,
    #[serde(alias = "quantity", deserialize_with = "deserialize_decimal_flex")]
    qty: Decimal,
    #[serde(default, alias = "from_storage_location")]
    from_sloc: Option<String>,
    #[serde(default, alias = "to_storage_location")]
    to_sloc: Option<String>,
    #[serde(default)]
    from_company: Option<String>,
    #[serde(default)]
    to_company: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    sto_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    unit_cost: Option<Decimal>,
}

fn check_company_stock_not_backdated(
    store: &dyn EventStore,
    company: &CompanyCode,
    touched_keys: &BTreeSet<StockKey>,
    posting_date: NaiveDate,
    hint: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    if touched_keys.is_empty() {
        return Ok(());
    }
    let events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("stock".to_string()),
            ..Default::default()
        })
        .map_err(|e| map_phase3_erp_err(e, hint))?;
    let reversed: BTreeSet<EventId> = events.iter().filter_map(|e| e.reverses).collect();
    for ev in events {
        if reversed.contains(&ev.id) {
            continue;
        }
        let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload) else {
            continue;
        };
        if payload.posting_date <= posting_date {
            continue;
        }
        let touches = payload
            .layer_deltas
            .iter()
            .any(|d| touched_keys.contains(&d.stock_key))
            || payload
                .reservation_deltas
                .iter()
                .any(|r| touched_keys.contains(&r.stock_key));
        if touches {
            let kind = if payload.movement_type == MovementType::StandardCostRevaluation {
                "active standard-cost revaluation (MR21)"
            } else {
                "subsequent unreversed stock movement"
            };
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "cannot backdate STO rescue on {posting_date} for company '{company}' earlier than {kind} '{}' on {}",
                    ev.id, payload.posting_date
                ),
            ));
        }
    }
    Ok(())
}

fn check_ledger_valuation_compatible_preview(
    ledger: &StockLedger,
    part_id: &PartId,
    method: ValuationMethod,
    enforce_standard_cost_match: bool,
) -> Result<(), (StatusCode, Json<Value>)> {
    for pos in ledger.positions() {
        if &pos.key.part_id == part_id && pos.on_hand > Decimal::ZERO {
            if std::mem::discriminant(&pos.valuation_method) != std::mem::discriminant(&method) {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "valuation method mismatch for part '{}' in '{}': existing {:?} vs policy {:?}",
                        part_id, ledger.company, pos.valuation_method, method
                    ),
                ));
            }
            if enforce_standard_cost_match
                && let (
                    ValuationMethod::StandardCost {
                        standard_unit_cost: existing_std,
                    },
                    ValuationMethod::StandardCost {
                        standard_unit_cost: incoming_std,
                    },
                ) = (pos.valuation_method, method)
                && existing_std != incoming_std
            {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "standard cost mismatch for part '{}' in '{}': existing {} vs policy {}; run MR21 first",
                        part_id, ledger.company, existing_std, incoming_std
                    ),
                ));
            }
        }
    }
    Ok(())
}

async fn api_sales_sto_rescue(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StoRescueRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let hint = default_open_period_hint(&state);
    let default_co = state.inner.snapshot.default_company(&*store);

    // Check RBAC permission, Agent/Auditor block, and explicit company/plant scopes BEFORE
    // field / plant-company mismatch validation (403 before 422).
    if is_agent_or_auditor_only(&actor) || !actor.has_permission(Permission::PostStock) {
        return Err(map_rbac_err((
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: Permission::PostStock.to_string(),
                company: req
                    .from_company
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_co.as_str())
                    .to_string(),
            }
            .to_string(),
        )));
    }

    let from_plant_str = req.from_plant.trim();
    let to_plant_str = req.to_plant.trim();
    let part_id_str = req.part_id.trim();

    let from_co_opt = req
        .from_company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let to_co_opt = req
        .to_company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let from_pl_opt = (!from_plant_str.is_empty()).then(|| PlantId::new(from_plant_str));
    let to_pl_opt = (!to_plant_str.is_empty()).then(|| PlantId::new(to_plant_str));

    if let Some(ref co) = from_co_opt {
        authorize(&actor, Permission::PostStock, co, from_pl_opt.as_ref()).map_err(map_rbac_err)?;
    }
    if let Some(ref pl) = from_pl_opt {
        let owner = state
            .company_for_plant(pl)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, Permission::PostStock, &owner, Some(pl)).map_err(map_rbac_err)?;
    }
    if let Some(ref co) = to_co_opt {
        authorize(&actor, Permission::PostStock, co, to_pl_opt.as_ref()).map_err(map_rbac_err)?;
    }
    if let Some(ref pl) = to_pl_opt {
        let owner = state
            .company_for_plant(pl)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, Permission::PostStock, &owner, Some(pl)).map_err(map_rbac_err)?;
    }
    if from_co_opt.is_none()
        && from_pl_opt.is_none()
        && to_co_opt.is_none()
        && to_pl_opt.is_none()
    {
        let known = state.inner.snapshot.known_companies(&*store);
        authorize_any_company(&actor, Permission::PostStock, &known, &default_co)
            .map_err(map_rbac_err)?;
    }

    if from_plant_str.is_empty() || to_plant_str.is_empty() || part_id_str.is_empty() {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "from_plant, to_plant, and part_id are required",
        ));
    }
    if from_plant_str == to_plant_str {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "from_plant and to_plant must be distinct plants",
        ));
    }
    if req.qty <= Decimal::ZERO {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("qty must be > 0, got {}", req.qty),
        ));
    }
    if let Some(uc) = req.unit_cost
        && uc <= Decimal::ZERO
    {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("unit_cost must be > 0, got {uc}"),
        ));
    }

    let (from_company, from_plant) = resolve_company_and_plant(
        &state,
        &*store,
        req.from_company.as_deref(),
        Some(from_plant_str),
    )?;
    let (to_company, to_plant) = resolve_company_and_plant(
        &state,
        &*store,
        req.to_company.as_deref(),
        Some(to_plant_str),
    )?;

    // Strict RBAC on BOTH from_plant AND to_plant (matches LedgerService::post_movement)
    authorize(&actor, Permission::PostStock, &from_company, Some(&from_plant))
        .map_err(map_rbac_err)?;
    authorize(&actor, Permission::PostStock, &to_company, Some(&to_plant))
        .map_err(map_rbac_err)?;

    let posting_date = match req
        .posting_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("invalid posting_date '{s}'; expected YYYY-MM-DD"),
            )
        })?,
        None => default_open_posting_date(&state),
    };

    // Serialize validate -> multi-slice commit critical section so concurrent STO rescues
    // cannot race on donor stock or strand inventory in 1390 InTransit, and re-read `state.store()`
    // after acquiring `write_lock` in case graduation swapped stores.
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();

    // Pre-validate OB52 open periods across BOTH legal entities BEFORE writing any events!
    ensure_period_open_ob52(&state, &*store, &actor, &from_company, posting_date)?;
    if to_company != from_company {
        ensure_period_open_ob52(&state, &*store, &actor, &to_company, posting_date)?;
    }

    let part_id = PartId::new(part_id_str);
    let donor_ledger = StockLedger::project(&*store, &from_company)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    let recv_ledger_before = if to_company == from_company {
        donor_ledger.clone()
    } else {
        StockLedger::project(&*store, &to_company).map_err(|e| map_phase3_erp_err(e, &hint))?
    };

    let from_sloc_filter = req
        .from_sloc
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(StorageLocation::new);

    let mut donor_pools: Vec<&StockPosition> = donor_ledger
        .positions()
        .filter(|pos| {
            pos.key.plant == from_plant
                && pos.key.part_id == part_id
                && matches!(pos.key.bucket, StockBucket::Unrestricted)
                && pos.available() > Decimal::ZERO
                && from_sloc_filter
                    .as_ref()
                    .is_none_or(|f| &pos.key.storage_location == f)
        })
        .collect();
    // Deterministic ordering: non-serialized bulk pools first, then oldest/sloc order
    donor_pools.sort_by(|a, b| {
        a.key
            .serial_no
            .is_some()
            .cmp(&b.key.serial_no.is_some())
            .then(a.key.storage_location.cmp(&b.key.storage_location))
            .then(a.key.lot_id.cmp(&b.key.lot_id))
            .then(a.key.serial_no.cmp(&b.key.serial_no))
    });

    let total_available: Decimal = donor_pools
        .iter()
        .fold(Decimal::ZERO, |acc, p| acc + p.available());
    if total_available < req.qty {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "insufficient unrestricted stock for '{part_id}' at plant '{from_plant}': available={total_available}, requested={}",
                req.qty
            ),
        ));
    }

    let first_pool = donor_pools[0];
    let base_unit = first_pool.base_unit;
    let to_sloc = req
        .to_sloc
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(StorageLocation::new)
        .or_else(|| {
            state
                .inner
                .snapshot
                .plants
                .iter()
                .find(|p| p.id == to_plant)
                .map(|p| p.default_storage_location.clone())
        })
        .unwrap_or_else(|| first_pool.key.storage_location.clone());

    let companies_involved = if from_company == to_company {
        vec![from_company.clone()]
    } else {
        vec![from_company.clone(), to_company.clone()]
    };
    let policy = build_live_ledger_policy(
        &state,
        &*store,
        &companies_involved,
        Some((&part_id, base_unit, first_pool.inventory_class)),
    );

    // Pre-validate FX rates in BOTH directions between sender & receiver functional currencies.
    let from_ccy = policy.functional_currency(&from_company);
    let to_ccy = policy.functional_currency(&to_company);
    if from_ccy != to_ccy {
        policy
            .fx_table
            .rate(from_ccy, to_ccy, posting_date)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
        policy
            .fx_table
            .rate(to_ccy, from_ccy, posting_date)
            .map_err(|e| map_phase3_erp_err(e, &hint))?;
    }

    let is_intercompany = from_company != to_company;

    // Pre-validate valuation compatibility on both sender and receiver ledgers.
    let sender_cfg = policy.part_config(&from_company, &part_id);
    let receiver_cfg = policy.part_config(&to_company, &part_id);
    check_ledger_valuation_compatible_preview(
        &donor_ledger,
        &part_id,
        sender_cfg.valuation_method,
        false,
    )?;
    check_ledger_valuation_compatible_preview(
        &recv_ledger_before,
        &part_id,
        receiver_cfg.valuation_method,
        is_intercompany,
    )?;

    let sto_id = req
        .sto_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let short = &Uuid::now_v7().simple().to_string()[20..].to_ascii_uppercase();
            format!("STO-RESCUE-{short}")
        });

    // Build concrete transfer slices from donor unrestricted pools & pre-validate every slice.
    let mut slices: Vec<(
        StorageLocation,
        Option<bomcad_erp_core::LotId>,
        Option<bomcad_erp_core::SerialNo>,
        Decimal,
    )> = Vec::new();
    let mut remaining = req.qty;
    for pool in &donor_pools {
        if remaining <= Decimal::ZERO {
            break;
        }
        let take = pool.available().min(remaining);
        if take > Decimal::ZERO {
            if pool.key.serial_no.is_some() && take != Decimal::ONE {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "serialized pool {:?} requires whole-unit quantity 1, cannot take {take}",
                        pool.key.serial_no
                    ),
                ));
            }
            slices.push((
                pool.key.storage_location.clone(),
                pool.key.lot_id.clone(),
                pool.key.serial_no.clone(),
                take,
            ));
            remaining -= take;
        }
    }

    // Pre-validate serial uniqueness at receiver and no backdating on ANY touched StockKey
    // across BOTH sender and receiver BEFORE committing slice 1.
    let mut sender_touched_keys: BTreeSet<StockKey> = BTreeSet::new();
    let mut recv_touched_keys: BTreeSet<StockKey> = BTreeSet::new();
    for (from_sloc, lot_id, serial_no, _) in &slices {
        if is_intercompany
            && let Some(sn) = serial_no
            && let Some(existing) = recv_ledger_before.active_serial_position(sn)
        {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "serial '{sn}' is already on hand at receiver {}/{}/{}",
                    existing.key.company, existing.key.plant, existing.key.storage_location
                ),
            ));
        }
        let (transit_plant, transit_sloc) = if is_intercompany {
            (from_plant.clone(), from_sloc.clone())
        } else {
            (to_plant.clone(), to_sloc.clone())
        };
        sender_touched_keys.insert(StockKey::new(
            from_company.clone(),
            from_plant.clone(),
            from_sloc.clone(),
            part_id.clone(),
            StockBucket::Unrestricted,
            lot_id.clone(),
            serial_no.clone(),
        ));
        sender_touched_keys.insert(StockKey::new(
            from_company.clone(),
            transit_plant,
            transit_sloc,
            part_id.clone(),
            StockBucket::InTransit,
            lot_id.clone(),
            serial_no.clone(),
        ));
        let dest_key = StockKey::new(
            to_company.clone(),
            to_plant.clone(),
            to_sloc.clone(),
            part_id.clone(),
            StockBucket::Unrestricted,
            lot_id.clone(),
            serial_no.clone(),
        );
        if is_intercompany {
            recv_touched_keys.insert(dest_key);
        } else {
            sender_touched_keys.insert(dest_key);
        }
    }
    check_company_stock_not_backdated(&*store, &from_company, &sender_touched_keys, posting_date, &hint)?;
    if is_intercompany {
        check_company_stock_not_backdated(&*store, &to_company, &recv_touched_keys, posting_date, &hint)?;
    }

    let before_seq = store.latest_seq().unwrap_or(0);
    let mut pairs = Vec::with_capacity(slices.len());

    for (from_sloc, lot_id, serial_no, slice_qty) in slices {
        let qty = Qty::new(slice_qty, base_unit);
        let (transit_plant, transit_sloc) = if is_intercompany {
            (from_plant.clone(), from_sloc.clone())
        } else {
            (to_plant.clone(), to_sloc.clone())
        };

        // 1. Movement 641 (StoShip): Unrestricted (1300/1320) -> InTransit (1390)
        let mut ship_req = MovementRequest::sto_ship(
            from_company.clone(),
            from_plant.clone(),
            from_sloc.clone(),
            transit_plant.clone(),
            transit_sloc.clone(),
            part_id.clone(),
            qty,
            posting_date,
            sto_id.clone(),
        );
        ship_req.lot_id = lot_id.clone();
        ship_req.serial_no = serial_no.clone();
        ship_req.correlation_id = Some(sto_id.clone());
        if is_intercompany {
            ship_req.partner_company = Some(to_company.clone());
        }

        // 2. Movement 101-STO (StoReceive): clears 1390 InTransit -> receiver Unrestricted (1300/1320)
        //    For intercompany, atomically posts sender IC COGS/AR/Rev + receiver Inventory/IC Payable!
        let mut recv_req = MovementRequest::sto_receive(
            to_company.clone(),
            to_plant.clone(),
            to_sloc.clone(),
            part_id.clone(),
            qty,
            posting_date,
            sto_id.clone(),
        );
        recv_req.source_plant = Some(transit_plant);
        recv_req.source_storage_location = Some(transit_sloc);
        recv_req.lot_id = lot_id;
        recv_req.serial_no = serial_no;
        recv_req.correlation_id = Some(sto_id.clone());
        if is_intercompany {
            recv_req.partner_company = Some(from_company.clone());
            recv_req.unit_cost = req.unit_cost;
        }

        pairs.push((ship_req, recv_req));
    }

    // Prepare ALL 641 + 101-STO stock and journal events across every slice in memory and commit
    // them in ONE single atomic `append_expected_all` transaction — zero `1390 InTransit`
    // stranding window on crash or I/O error!
    let prepared_rescue = LedgerService::prepare_sto_rescue_batch(&*store, &actor, &policy, pairs)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    store
        .append_expected_all(
            &[(
                "stock",
                prepared_rescue.stock_aggregate_id.as_str(),
                prepared_rescue.stock_expected_version,
            )],
            &prepared_rescue.events,
        )
        .map_err(|e| map_phase3_erp_err(e, &hint))?;

    let ship_event_ids = prepared_rescue.ship_event_ids;
    let receive_event_ids = prepared_rescue.receive_event_ids;
    let journal_ids = prepared_rescue.journal_ids;

    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    // Re-project BOTH entities to prove 0.00 Subledger == GL variance across ALL 6 inventory accounts!
    let donor_after = StockLedger::project(&*store, &from_company)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    let donor_recon = donor_after.reconcile();
    let recv_after = StockLedger::project(&*store, &to_company)
        .map_err(|e| map_phase3_erp_err(e, &hint))?;
    let recv_recon = recv_after.reconcile();

    let donor_remaining = donor_after
        .summary_filtered(&part_id, Some(&from_plant), None)
        .unrestricted;
    let receiver_on_hand = recv_after
        .summary_filtered(&part_id, Some(&to_plant), None)
        .total_on_hand;
    let all_gl_reconciled = donor_recon.is_reconciled
        && donor_recon.difference.is_zero()
        && recv_recon.is_reconciled
        && recv_recon.difference.is_zero();

    ok_json(json!({
        "sto_id": sto_id,
        "intercompany": is_intercompany,
        "from_company": from_company,
        "from_plant": from_plant,
        "to_company": to_company,
        "to_plant": to_plant,
        "to_sloc": to_sloc,
        "part_id": part_id,
        "qty": req.qty.normalize().to_string(),
        "unit": format_unit_short(base_unit),
        "posting_date": posting_date,
        "donor_remaining": donor_remaining.normalize().to_string(),
        "receiver_on_hand": receiver_on_hand.normalize().to_string(),
        "donor_subledger_gl_variance": fmt_money_dp(donor_recon.difference, from_ccy),
        "receiver_subledger_gl_variance": fmt_money_dp(recv_recon.difference, to_ccy),
        "all_gl_reconciled": all_gl_reconciled,
        "ship_event_ids": ship_event_ids,
        "receive_event_ids": receive_event_ids,
        "journal_ids": journal_ids,
        "events_emitted": emitted.len(),
    }))
}
