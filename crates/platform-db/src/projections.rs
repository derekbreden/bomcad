//! Atomic in-transaction CQRS materialized projection engine.
//!
//! Every [`EventEnvelope`] appended to the canonical `events` table is projected synchronously
//! inside the same database transaction into the `proj_*` materialized read-model tables.
//! Running [`rebuild_all_projections_in_tx`] clears the materialized tables and replays `events`
//! through the exact same deterministic projection function, guaranteeing 100% live/rebuild parity.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventId, JournalEntry, PlantId,
    UpcasterRegistry,
};

// ============================================================================
// Materialized Read-Model Row Types
// ============================================================================

/// O(1) tenant health summary read directly from `proj_meta` (zero `events` table scans).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantHealthStats {
    pub tenant_slug: Option<String>,
    pub business_profile: Option<String>,
    pub schema_version: u32,
    pub last_seq: u64,
    pub event_count: u64,
    pub companies: Vec<CompanyCode>,
    pub wal_mode: bool,
    pub reader_pool_size: usize,
    pub db_path: Option<String>,
}

/// Materialized row from `proj_companies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyProjectionRow {
    pub company_code: CompanyCode,
    pub legal_name: String,
    pub currency: String,
    pub profile: String,
    pub data_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_gl_balances`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlBalanceRow {
    pub company: CompanyCode,
    pub account_code: String,
    pub period: String,
    pub currency: String,
    pub debit_cents: i64,
    pub credit_cents: i64,
    pub functional_debit_str: String,
    pub functional_credit_str: String,
}

/// Materialized row from `proj_gl_entries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlEntryRow {
    pub event_id: String,
    pub seq: u64,
    pub company: CompanyCode,
    pub posting_date: String,
    pub period: String,
    pub source_event_id: Option<String>,
    pub memo: Option<String>,
    pub reversed_by: Option<String>,
    pub payload_json: String,
}

/// Materialized row from `proj_stock_positions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockPositionRow {
    pub key_hash: String,
    pub company: CompanyCode,
    pub plant: String,
    pub sloc: String,
    pub part_id: String,
    pub revision: String,
    pub lot_id: String,
    pub serial_no: String,
    pub bucket: String,
    pub wbs: String,
    pub qty_str: String,
    pub value_str: String,
    pub currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vfdat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hsdat: Option<String>,
    pub updated_seq: u64,
}

/// Materialized row from `proj_documents`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentRow {
    pub doc_id: String,
    pub doc_kind: String,
    pub company: CompanyCode,
    pub party_id: Option<String>,
    pub status: String,
    pub doc_date: Option<String>,
    pub due_date: Option<String>,
    pub total_str: String,
    pub balance_str: String,
    pub currency: String,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_planned_orders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedOrderRow {
    pub plo_id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub part_id: String,
    pub segment: String,
    pub kind: String,
    pub firmed: bool,
    pub qty_str: String,
    pub due_date: String,
    pub start_date: String,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_bank_lines`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankLineRow {
    pub line_id: String,
    pub company: CompanyCode,
    pub account_code: String,
    pub posted_date: String,
    pub amount_str: String,
    pub status: String,
    pub fitid: Option<String>,
    pub check_num: Option<String>,
    pub matched_event_id: Option<String>,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_pm_outages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmOutageRow {
    pub outage_id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub work_center_id: String,
    pub equipment_id: String,
    pub start_date: String,
    pub duration_hours_str: String,
    pub active: bool,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_proposals`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalRow {
    pub proposal_id: String,
    pub company: CompanyCode,
    pub area: String,
    pub kind: String,
    pub status: String,
    pub proposed_by: String,
    pub verification_passed: bool,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_purchase_orders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseOrderProjRow {
    pub po_id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub vendor_id: String,
    pub status: String,
    pub order_date: Option<String>,
    pub expected_date: Option<String>,
    pub currency: String,
    pub total_ordered_qty_str: String,
    pub total_received_qty_str: String,
    pub is_subcontract: bool,
    pub parent_wo_id: Option<String>,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_work_orders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderProjRow {
    pub wo_id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub item_id: String,
    pub revision: String,
    pub status: String,
    pub qty_ordered_str: String,
    pub qty_completed_str: String,
    pub qty_scrapped_str: String,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub sales_order_id: Option<String>,
    pub wbs_id: Option<String>,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_sales_orders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderProjRow {
    pub so_id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub customer_id: String,
    pub status: String,
    pub order_date: Option<String>,
    pub requested_date: Option<String>,
    pub currency: String,
    pub total_ordered_qty_str: String,
    pub total_shipped_qty_str: String,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Materialized row from `proj_requisitions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequisitionProjRow {
    pub pr_id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub item_id: String,
    pub qty_str: String,
    pub needed_date: Option<String>,
    pub status: String,
    pub preferred_vendor_id: Option<String>,
    pub converted_po_id: Option<String>,
    pub payload_json: String,
    pub updated_seq: u64,
}

/// Persisted Stock Transfer Order companion row (`proj_stos`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoRow {
    pub sto_id: String,
    pub company: CompanyCode,
    pub supplying_plant: String,
    pub receiving_plant: String,
    pub part_id: String,
    pub qty_ordered_str: String,
    pub qty_in_transit_str: String,
    pub qty_received_str: String,
    pub due_date: Option<String>,
    pub status: String,
    pub segment: Option<String>,
    pub payload_json: String,
    pub updated_seq: u64,
    pub updated_at: String,
}

/// Persisted Engineering Change Order companion row (`proj_ecos`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoRow {
    pub eco_id: String,
    pub company: CompanyCode,
    pub part_id: String,
    pub from_rev: String,
    pub to_rev: String,
    pub title: String,
    pub status: String,
    pub process_kind: Option<String>,
    pub before_file_id: Option<String>,
    pub after_file_id: Option<String>,
    pub payload_json: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Persisted Planned Independent Requirement row (`mrp_pirs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpPirRow {
    pub pir_id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub part_id: String,
    pub period_date: String,
    pub qty_str: String,
    pub consumed_qty_str: String,
    pub consumption_mode: String,
    pub bwd_days: u32,
    pub fwd_days: u32,
    pub version: String,
    pub active: bool,
    pub payload_json: String,
    pub updated_at: String,
}

/// Persisted MRP Source List row (`mrp_source_lists` / SAP `EORD`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpSourceListRow {
    pub id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub part_id: String,
    pub vendor_id: String,
    pub valid_from: String,
    pub valid_to: String,
    pub fixed_vendor: bool,
    pub blocked: bool,
    pub supply_plant: Option<String>,
    pub payload_json: String,
    pub updated_at: String,
}

/// Persisted MRP Quota Arrangement row (`mrp_quota_arrangements` / SAP `EQUK`/`EQUP`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpQuotaArrangementRow {
    pub id: String,
    pub company: CompanyCode,
    pub plant: String,
    pub part_id: String,
    pub valid_from: String,
    pub valid_to: String,
    pub payload_json: String,
    pub updated_at: String,
}

/// Persisted MRP exception triage row (`mrp_exception_triage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpExceptionTriageRow {
    pub company: CompanyCode,
    pub exception_key: String,
    pub status: String,
    pub note: Option<String>,
    pub updated_by: String,
    pub updated_at: String,
}

/// Persisted webhook idempotency ledger row (`webhook_idempotency`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookIdempotencyRow {
    pub provider: String,
    pub external_event_id: String,
    pub company: Option<String>,
    pub payload_sha256: String,
    pub status: String,
    pub processed_at: String,
    pub response_json: Option<String>,
}

/// Persisted SAP HANA baseline master-data snapshot row (`hana_baseline_master_snapshot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBaselineSnapshotRow {
    pub sandbox_id: String,
    pub table_name: String,
    pub row_key: String,
    pub row_json: String,
    pub captured_at: String,
}

fn default_pdm_state() -> String {
    "in_work".to_string()
}

/// Persisted tenant file vault metadata row (`tenant_files`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantFileRow {
    pub file_id: String,
    pub company: CompanyCode,
    pub filename: String,
    pub mime_type: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub storage_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_entity_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_entity_id: Option<String>,
    pub uploaded_by: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default = "default_pdm_state")]
    pub pdm_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_out_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_out_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_id: Option<String>,
}

/// Partial update patch for PDM & entity-link fields on `tenant_files`.
///
/// Outer `None` leaves the column unchanged; `Some(None)` clears the column to SQL `NULL`;
/// `Some(Some(val))` sets the column to `val`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePdmFieldsUpdate {
    pub doc_number: Option<Option<String>>,
    pub revision: Option<Option<String>>,
    pub pdm_state: Option<String>,
    pub checked_out_by: Option<Option<String>>,
    pub checked_out_at: Option<Option<String>>,
    pub supersedes_file_id: Option<Option<String>>,
    pub eco_id: Option<Option<String>>,
    pub linked_entity_kind: Option<Option<String>>,
    pub linked_entity_id: Option<Option<String>>,
}

/// Configurable ECO approval workflow template (`eco_workflows`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoWorkflowRow {
    pub workflow_id: String,
    pub company: CompanyCode,
    pub name: String,
    pub lane: String,
    pub stages_json: String,
    pub required_checklist_json: String,
    pub required_artifacts_json: String,
    pub block_self_approval: bool,
    pub is_default: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// ECO stage sign-off audit record (`eco_signoffs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoSignoffRow {
    pub id: String,
    pub eco_id: String,
    pub company: CompanyCode,
    pub stage_id: String,
    pub stage_name: String,
    pub role: String,
    pub actor_id: String,
    pub actor_name: String,
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub created_at: String,
}

/// ECO checklist item (`eco_checklist_items`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoChecklistItemRow {
    pub id: String,
    pub eco_id: String,
    pub company: CompanyCode,
    pub label: String,
    pub required: bool,
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_rule_id: Option<String>,
}

/// ECO threaded comment / review discussion item (`eco_comments`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoCommentRow {
    pub id: String,
    pub eco_id: String,
    pub company: CompanyCode,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    pub mentions_json: String,
    pub created_at: String,
}

/// Saved 3D CAD fit clearance rule (`cad_fit_rules`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CadFitRuleRow {
    pub rule_id: String,
    pub company: CompanyCode,
    pub part_id: String,
    pub name: String,
    pub solid_a: String,
    pub solid_b: String,
    pub min_clearance_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_clearance_mm: Option<f64>,
    pub gate_eco: bool,
    pub created_at: String,
}

/// Persisted 3D CAD fit verification run result (`cad_fit_runs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CadFitRunRow {
    pub run_id: String,
    pub company: CompanyCode,
    pub file_id: String,
    pub part_id: Option<String>,
    pub verdict: String,
    pub results_json: String,
    pub created_at: String,
    pub actor_id: String,
}

/// 2D engineering drawing inspection balloon annotation (`drawing_balloons`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingBalloonRow {
    pub id: String,
    pub file_id: String,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub characteristic_id: Option<String>,
    pub balloon_no: u32,
    pub page: u32,
    pub x_pct: f64,
    pub y_pct: f64,
    pub label: String,
    pub created_at: String,
}

// ============================================================================
// Pure Shared Helpers & Deterministic Hashing
// ============================================================================

/// Computes lowercase hex SHA-256 digest without external hex crates.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Computes the deterministic SHA-256 primary key hash for a stock position tuple.
#[allow(clippy::too_many_arguments)]
pub fn stock_position_key_hash(
    company: &str,
    plant: &str,
    sloc: &str,
    part_id: &str,
    revision: &str,
    lot_id: &str,
    serial_no: &str,
    bucket: &str,
    wbs: &str,
) -> String {
    let composite = format!(
        "{company}\0{plant}\0{sloc}\0{part_id}\0{revision}\0{lot_id}\0{serial_no}\0{bucket}\0{wbs}"
    );
    sha256_hex(composite.as_bytes())
}

pub(crate) fn decimal_to_minor_units(amount: Decimal, currency: &str) -> i64 {
    let dp = Currency::new(currency)
        .map(|c| c.minor_units())
        .unwrap_or(2);
    let factor = 10_i64.checked_pow(dp).unwrap_or(100);
    amount
        .checked_mul(Decimal::from(factor))
        .map(|d| d.round_dp(0))
        .and_then(|d| d.to_i64())
        .unwrap_or(0)
}

pub(crate) fn format_decimal(d: Decimal) -> String {
    if d.is_zero() {
        "0".to_string()
    } else {
        d.normalize().to_string()
    }
}

pub(crate) fn add_decimal_str(existing: &str, delta: Decimal) -> String {
    let base = Decimal::from_str(existing.trim()).unwrap_or(Decimal::ZERO);
    let sum = base.checked_add(delta).unwrap_or(base);
    format_decimal(sum)
}

pub(crate) fn sub_decimal_str(existing: &str, delta: Decimal) -> (String, Decimal) {
    let base = Decimal::from_str(existing.trim()).unwrap_or(Decimal::ZERO);
    let diff = base.checked_sub(delta).unwrap_or(base);
    (format_decimal(diff), diff)
}

fn parse_decimal_val(v: &Value) -> Option<Decimal> {
    match v {
        Value::String(s) => Decimal::from_str(s.trim()).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    }
}

fn get_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn get_decimal(obj: &Value, keys: &[&str]) -> Option<Decimal> {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(d) = parse_decimal_val(val) {
                return Some(d);
            }
            if let Some(inner) = val.get("amount").and_then(parse_decimal_val) {
                return Some(inner);
            }
        }
    }
    None
}

pub(crate) fn merge_json_payload(existing_json: &str, incoming: &Value) -> String {
    let Ok(mut base) = serde_json::from_str::<Value>(existing_json) else {
        return serde_json::to_string(incoming).unwrap_or_else(|_| "{}".to_string());
    };
    if let (Some(base_obj), Some(inc_obj)) = (base.as_object_mut(), incoming.as_object()) {
        for (k, v) in inc_obj {
            base_obj.insert(k.clone(), v.clone());
        }
        return serde_json::to_string(&base).unwrap_or_else(|_| incoming.to_string());
    }
    serde_json::to_string(incoming).unwrap_or_else(|_| "{}".to_string())
}

// ============================================================================
// Pure Domain-Event Extraction Structures (Shared by SQLite & PostgreSQL)
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct CompanyProfileUpdate {
    pub company_code: String,
    pub legal_name: String,
    pub currency: String,
    pub profile: String,
    pub data_json: String,
    pub tenant_slug: Option<String>,
    pub business_profile: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct GlBalanceDelta {
    pub company: String,
    pub account_code: String,
    pub period: String,
    pub currency: String,
    pub debit_cents: i64,
    pub credit_cents: i64,
    pub functional_debit: Decimal,
    pub functional_credit: Decimal,
}

#[derive(Debug, Clone)]
pub(crate) struct GlProjection {
    pub event_id: String,
    pub seq: u64,
    pub company: String,
    pub posting_date: String,
    pub period: String,
    pub source_event_id: Option<String>,
    pub memo: Option<String>,
    pub reverses_event_id: Option<String>,
    pub reverses_entry_id: Option<String>,
    pub payload_json: String,
    pub balance_deltas: Vec<GlBalanceDelta>,
}

#[derive(Debug, Clone)]
pub(crate) struct StockPositionDelta {
    pub key_hash: String,
    pub company: String,
    pub plant: String,
    pub sloc: String,
    pub part_id: String,
    pub revision: String,
    pub lot_id: String,
    pub serial_no: String,
    pub bucket: String,
    pub wbs: String,
    pub qty_delta: Decimal,
    pub value_delta: Decimal,
    pub currency: String,
    pub vfdat: Option<String>,
    pub hsdat: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum DocumentProjection {
    Upsert {
        doc_id: String,
        doc_kind: String,
        company: String,
        party_id: Option<String>,
        status: Option<String>,
        doc_date: Option<String>,
        due_date: Option<String>,
        total: Option<Decimal>,
        balance: Option<Decimal>,
        currency: Option<String>,
        payload: Value,
        replace_payload: bool,
    },
    ApplyPayment {
        doc_kind: &'static str,
        doc_id: String,
        amount: Decimal,
        settled_status: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum PlannedOrderProjection {
    Upsert {
        plo_id: String,
        company: String,
        plant: String,
        part_id: String,
        segment: String,
        kind: String,
        firmed: bool,
        qty_str: String,
        due_date: String,
        start_date: String,
        payload_json: String,
    },
    Firm {
        plo_id: String,
        firmed: bool,
    },
    Delete {
        plo_id: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum BankLineProjection {
    Upsert {
        line_id: String,
        company: String,
        account_code: String,
        posted_date: String,
        amount_str: String,
        status: String,
        fitid: Option<String>,
        check_num: Option<String>,
        payload_json: String,
    },
    Match {
        line_id: String,
        matched_event_id: String,
    },
    Unmatch {
        line_id: String,
    },
    Reconcile {
        line_ids: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum PmOutageProjection {
    Upsert {
        outage_id: String,
        company: String,
        plant: String,
        work_center_id: String,
        equipment_id: String,
        start_date: String,
        duration_hours_str: String,
        active: bool,
        payload_json: String,
    },
    UpdateStatus {
        outage_id: String,
        active: bool,
        start_date: Option<String>,
        duration_hours_str: Option<String>,
        payload: Value,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum ProposalProjection {
    Upsert {
        proposal_id: String,
        company: String,
        area: String,
        kind: String,
        status: String,
        proposed_by: String,
        verification_passed: bool,
        payload_json: String,
    },
    UpdateStatus {
        proposal_id: String,
        status: String,
        payload: Value,
    },
}

pub(crate) fn extract_company_profile_update(ev: &EventEnvelope) -> Option<CompanyProfileUpdate> {
    let et = ev.event_type.as_str();
    let is_company_ev = ev.aggregate_type == "company"
        || ev.aggregate_type == "tenant"
        || et.starts_with("company.")
        || et.starts_with("tenant.")
        || et == "master.company_upserted";

    if !is_company_ev {
        return None;
    }

    let p = &ev.payload;
    let company_code = get_str(p, &["company_code", "code"])
        .unwrap_or_else(|| ev.company.as_str())
        .to_string();
    let legal_name = get_str(p, &["legal_name", "name"])
        .unwrap_or(&company_code)
        .to_string();
    let currency = get_str(p, &["functional_currency", "currency"])
        .unwrap_or("USD")
        .to_string();
    let profile = get_str(p, &["business_profile", "profile", "erp_origin"])
        .unwrap_or("standard")
        .to_string();
    let tenant_slug = get_str(p, &["tenant_slug", "slug"]).map(ToOwned::to_owned);
    let business_profile = get_str(p, &["business_profile"]).map(ToOwned::to_owned);
    let data_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

    Some(CompanyProfileUpdate {
        company_code,
        legal_name,
        currency,
        profile,
        data_json,
        tenant_slug,
        business_profile,
    })
}

pub(crate) fn extract_gl_projection(ev: &EventEnvelope, seq: u64) -> Option<GlProjection> {
    let et = ev.event_type.as_str();
    if ev.aggregate_type != "journal"
        && et != "journal.posted"
        && et != "journal.reversed"
        && !et.starts_with("gl.")
    {
        return None;
    }

    let payload_json = serde_json::to_string(&ev.payload).unwrap_or_else(|_| "{}".to_string());

    if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload.clone()) {
        let period = je.period.key();
        let posting_date = je.posting_date.to_string();
        let source_event_id = je
            .source_event_id
            .map(|u| u.to_string())
            .or_else(|| ev.causation_id.map(|u| u.to_string()));
        let memo = if !je.reference.trim().is_empty() {
            Some(je.reference.clone())
        } else {
            je.lines
                .iter()
                .find(|l| !l.memo.trim().is_empty())
                .map(|l| l.memo.clone())
        };
        let balance_deltas = je
            .lines
            .iter()
            .map(|line| {
                let currency = line.currency.as_str();
                GlBalanceDelta {
                    company: ev.company.as_str().to_string(),
                    account_code: line.account.as_str().to_string(),
                    period: period.clone(),
                    currency: currency.to_string(),
                    debit_cents: decimal_to_minor_units(line.debit, currency),
                    credit_cents: decimal_to_minor_units(line.credit, currency),
                    functional_debit: line.functional_debit,
                    functional_credit: line.functional_credit,
                }
            })
            .collect();

        return Some(GlProjection {
            event_id: ev.id.to_string(),
            seq,
            company: ev.company.as_str().to_string(),
            posting_date,
            period,
            source_event_id,
            memo,
            reverses_event_id: ev.reverses.map(|u| u.to_string()),
            reverses_entry_id: je.reverses_entry_id,
            payload_json,
            balance_deltas,
        });
    }

    // Fallback for lightweight/custom journal payloads.
    let p = &ev.payload;
    let posting_date = get_str(p, &["posting_date", "date"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| ev.occurred_at.date_naive().to_string());
    let period = get_str(p, &["period"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if posting_date.len() >= 7 {
                posting_date[..7].to_string()
            } else {
                ev.period_bucket()
            }
        });
    let source_event_id = get_str(p, &["source_event_id"])
        .map(ToOwned::to_owned)
        .or_else(|| ev.causation_id.map(|u| u.to_string()));
    let memo = get_str(p, &["memo", "reference", "description"]).map(ToOwned::to_owned);
    let reverses_entry_id = get_str(p, &["reverses_entry_id"]).map(ToOwned::to_owned);

    let mut balance_deltas = Vec::new();
    if let Some(lines) = p.get("lines").and_then(Value::as_array) {
        for line in lines {
            let Some(account) = get_str(line, &["account", "account_code"]) else {
                continue;
            };
            let currency = get_str(line, &["currency"]).unwrap_or("USD").to_string();
            let debit = get_decimal(line, &["debit"]).unwrap_or(Decimal::ZERO);
            let credit = get_decimal(line, &["credit"]).unwrap_or(Decimal::ZERO);
            let fn_debit = get_decimal(line, &["functional_debit"]).unwrap_or(debit);
            let fn_credit = get_decimal(line, &["functional_credit"]).unwrap_or(credit);
            let debit_cents = decimal_to_minor_units(debit, &currency);
            let credit_cents = decimal_to_minor_units(credit, &currency);
            balance_deltas.push(GlBalanceDelta {
                company: ev.company.as_str().to_string(),
                account_code: account.to_string(),
                period: period.clone(),
                currency,
                debit_cents,
                credit_cents,
                functional_debit: fn_debit,
                functional_credit: fn_credit,
            });
        }
    }

    Some(GlProjection {
        event_id: ev.id.to_string(),
        seq,
        company: ev.company.as_str().to_string(),
        posting_date,
        period,
        source_event_id,
        memo,
        reverses_event_id: ev.reverses.map(|u| u.to_string()),
        reverses_entry_id,
        payload_json,
        balance_deltas,
    })
}

fn parse_bucket_and_wbs(bucket_val: Option<&Value>, fallback_wbs: &str) -> (String, String) {
    match bucket_val {
        Some(Value::String(s)) => (s.trim().to_string(), fallback_wbs.to_string()),
        Some(Value::Object(map)) => {
            let kind = map
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("unrestricted")
                .to_string();
            let wbs = map
                .get("wbs_id")
                .and_then(Value::as_str)
                .unwrap_or(fallback_wbs)
                .to_string();
            (kind, wbs)
        }
        _ => ("unrestricted".to_string(), fallback_wbs.to_string()),
    }
}

pub(crate) fn extract_stock_deltas(ev: &EventEnvelope) -> Vec<StockPositionDelta> {
    if ev.aggregate_type != "stock" && !ev.event_type.starts_with("stock.") {
        return Vec::new();
    }

    let p = &ev.payload;
    let default_company = ev.company.as_str();
    let default_plant = ev.plant.as_ref().map(|pl| pl.as_str()).unwrap_or("");
    let default_rev = get_str(p, &["revision", "rev"]).unwrap_or("");
    let default_wbs = get_str(p, &["wbs_id", "wbs"]).unwrap_or("");

    let mut out = Vec::new();
    if let Some(deltas) = p.get("layer_deltas").and_then(Value::as_array)
        && !deltas.is_empty()
    {
        for delta in deltas {
            let Some(sk) = delta.get("stock_key") else {
                continue;
            };
            let company = get_str(sk, &["company"])
                .unwrap_or(default_company)
                .to_string();
            let plant = get_str(sk, &["plant"])
                .unwrap_or(default_plant)
                .to_string();
            let sloc = get_str(sk, &["storage_location", "sloc"])
                .unwrap_or("")
                .to_string();
            let Some(part_id) = get_str(sk, &["part_id"]).map(ToOwned::to_owned) else {
                continue;
            };
            let revision = get_str(delta, &["revision", "rev"])
                .or_else(|| get_str(sk, &["revision", "rev"]))
                .unwrap_or(default_rev)
                .to_string();
            let lot_id = get_str(sk, &["lot_id"]).unwrap_or("").to_string();
            let serial_no = get_str(sk, &["serial_no"]).unwrap_or("").to_string();
            let (bucket, wbs) = parse_bucket_and_wbs(sk.get("bucket"), default_wbs);
            let qty_delta = get_decimal(delta, &["qty_delta"]).unwrap_or(Decimal::ZERO);
            let value_delta = get_decimal(delta, &["value_delta"]).unwrap_or(Decimal::ZERO);
            let currency = get_str(delta, &["currency"])
                .or_else(|| get_str(p, &["currency"]))
                .unwrap_or("USD")
                .to_string();
            let vfdat = get_str(delta, &["vfdat", "shelf_life_expiration_date", "expiry_date"])
                .or_else(|| get_str(sk, &["vfdat", "shelf_life_expiration_date", "expiry_date"]))
                .or_else(|| get_str(p, &["vfdat", "shelf_life_expiration_date", "expiry_date"]))
                .map(ToOwned::to_owned);
            let hsdat = get_str(delta, &["hsdat", "manufacture_date", "mfg_date"])
                .or_else(|| get_str(sk, &["hsdat", "manufacture_date", "mfg_date"]))
                .or_else(|| get_str(p, &["hsdat", "manufacture_date", "mfg_date"]))
                .map(ToOwned::to_owned);

            let key_hash = stock_position_key_hash(
                &company, &plant, &sloc, &part_id, &revision, &lot_id, &serial_no, &bucket, &wbs,
            );
            out.push(StockPositionDelta {
                key_hash,
                company,
                plant,
                sloc,
                part_id,
                revision,
                lot_id,
                serial_no,
                bucket,
                wbs,
                qty_delta,
                value_delta,
                currency,
                vfdat,
                hsdat,
            });
        }
        return out;
    }

    // Fallback for flat stock payloads (e.g., direct stock adjustment/ingestion events).
    if let Some(part_id) = get_str(p, &["part_id"]) {
        let company = default_company.to_string();
        let plant = get_str(p, &["plant"]).unwrap_or(default_plant).to_string();
        let sloc = get_str(p, &["storage_location", "sloc"])
            .unwrap_or("")
            .to_string();
        let revision = default_rev.to_string();
        let lot_id = get_str(p, &["lot_id"]).unwrap_or("").to_string();
        let serial_no = get_str(p, &["serial_no"]).unwrap_or("").to_string();
        let (bucket, wbs) = parse_bucket_and_wbs(p.get("bucket"), default_wbs);
        let qty_delta = get_decimal(p, &["qty_delta", "base_qty", "qty", "quantity"])
            .unwrap_or(Decimal::ZERO);
        let value_delta = get_decimal(p, &["value_delta", "total_value", "value"])
            .unwrap_or(Decimal::ZERO);
        let currency = get_str(p, &["currency"]).unwrap_or("USD").to_string();
        let vfdat = get_str(p, &["vfdat", "shelf_life_expiration_date", "expiry_date"])
            .map(ToOwned::to_owned);
        let hsdat = get_str(p, &["hsdat", "manufacture_date", "mfg_date"])
            .map(ToOwned::to_owned);

        if !qty_delta.is_zero() || !value_delta.is_zero() {
            let key_hash = stock_position_key_hash(
                &company, &plant, &sloc, part_id, &revision, &lot_id, &serial_no, &bucket, &wbs,
            );
            out.push(StockPositionDelta {
                key_hash,
                company,
                plant,
                sloc,
                part_id: part_id.to_string(),
                revision,
                lot_id,
                serial_no,
                bucket,
                wbs,
                qty_delta,
                value_delta,
                currency,
                vfdat,
                hsdat,
            });
        }
    }

    out
}

fn subledger_document(event: &str) -> &'static str {
    if event.starts_with("ap.") { "vendor_bill" } else { "invoice" }
}

fn settlement_updates(
    kind: &str,
    payload: &Value,
    aggregate_id: &str,
    reverse: bool,
) -> Vec<DocumentProjection> {
    let credit = matches!(kind, "ar.credit_note_applied" | "ap.credit_note_applied");
    let refund = kind == "ar.credit_note_refunded";
    let id = get_str(payload, &["target_invoice_id", "invoice_id", "bill_id"])
        .unwrap_or(aggregate_id);
    let amount = get_decimal(payload, &["amount", "applied_amount", "credit_amount"])
        .unwrap_or_default();
    let amount = if reverse { -amount } else { amount };
    let status = if refund { "refunded" } else if credit { "credited" } else { "paid" };
    let doc_kind = subledger_document(kind);
    let mut changes = vec![DocumentProjection::ApplyPayment {
        doc_kind,
        doc_id: id.into(),
        amount: if refund { -amount } else { amount },
        settled_status: status.into(),
    }];
    if credit && let Some(memo) = get_str(payload, &["credit_note_id"]) {
        changes.push(DocumentProjection::ApplyPayment {
            doc_kind,
            doc_id: memo.into(),
            amount: -amount,
            settled_status: "applied".into(),
        });
    }
    changes
}

pub(crate) fn extract_document_projections(ev: &EventEnvelope) -> Vec<DocumentProjection> {
    let et = ev.event_type.as_str();
    let p = &ev.payload;
    let company = ev.company.as_str().to_string();

    match et {
        // ---- Purchase Orders ----
        "po.drafted" | "po.created" => {
            let doc_id = get_str(p, &["id", "po_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(p, &["total_amount", "grand_total", "total"]);
            let status = get_str(p, &["status"])
                .unwrap_or(if et == "po.drafted" { "draft" } else { "open" })
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "po".to_string(),
                company,
                party_id: get_str(p, &["vendor_id", "supplier_id"]).map(ToOwned::to_owned),
                status: Some(status),
                doc_date: get_str(p, &["date", "order_date", "doc_date"]).map(ToOwned::to_owned),
                due_date: get_str(p, &["needed_by", "due_date"]).map(ToOwned::to_owned),
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "po.approved" | "po.sent" | "po.received" | "po.partially_received" | "po.closed"
        | "po.cancelled" => {
            let status = match et {
                "po.approved" => "approved",
                "po.sent" => "sent",
                "po.received" => "received",
                "po.partially_received" => "partially_received",
                "po.closed" => "closed",
                "po.cancelled" => "cancelled",
                _ => "open",
            };
            let doc_id = get_str(p, &["po_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "po".to_string(),
                company,
                party_id: get_str(p, &["vendor_id"]).map(ToOwned::to_owned),
                status: Some(status.to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: None,
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }
        // ---- Sales Orders ----
        "so.created" => {
            let doc_id = get_str(p, &["id", "so_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(p, &["total_amount", "grand_total", "total"]);
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "so".to_string(),
                company,
                party_id: get_str(p, &["customer_id"]).map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or("created").to_string()),
                doc_date: get_str(p, &["order_date", "date"]).map(ToOwned::to_owned),
                due_date: get_str(p, &["requested_delivery_date", "due_date"])
                    .map(ToOwned::to_owned),
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "so.allocated" | "so.shipped" | "so.invoiced" | "so.closed" | "so.cancelled" => {
            let status = et.strip_prefix("so.").unwrap_or("open");
            let doc_id = get_str(p, &["sales_order_id", "so_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "so".to_string(),
                company,
                party_id: None,
                status: Some(status.to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: None,
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }

        // ---- Quotes & Estimates ----
        "quote.created" | "rfq.created" => {
            let doc_id = get_str(p, &["estimate_id", "quote_id", "rfq_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(p, &["total", "grand_total", "quoted_total", "amount"]);
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "quote".to_string(),
                company,
                party_id: get_str(p, &["customer_id", "vendor_id"]).map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or("open").to_string()),
                doc_date: get_str(p, &["date", "quote_date", "created_date"]).map(ToOwned::to_owned),
                due_date: get_str(p, &["valid_until", "due_date"]).map(ToOwned::to_owned),
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "quote.revised" | "quote.sent" | "quote.accepted" | "quote.converted" | "quote.expired"
        | "rfq.awarded" | "rfq.closed" => {
            let status = match et {
                "quote.revised" => "draft",
                "quote.sent" => "sent",
                "quote.converted" => "converted",
                "quote.accepted" => "accepted",
                "quote.expired" => "expired",
                "rfq.awarded" => "awarded",
                "rfq.closed" => "closed",
                _ => "updated",
            };
            let doc_id = get_str(p, &["estimate_id", "quote_id", "rfq_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "quote".to_string(),
                company,
                party_id: None,
                status: Some(status.to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: None,
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }

        // ---- Customer Invoices / AR ----
        "books.invoice_recorded" | "ar.invoice_posted" | "invoice.created" | "invoice.issued" => {
            let doc_id = get_str(p, &["invoice_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let credit = et == "ar.invoice_posted" && get_str(p, &["kind"]) == Some("credit_note");
            let total = get_decimal(p, &["grand_total", "total", "amount", "functional_grand_total"])
                .map(|n| if credit { -n } else { n });
            let status = if credit { "credit_open" } else { "open" };
            let doc_date = get_str(p, &["date", "issue_date", "posting_date"])
                .map(ToOwned::to_owned)
                .or_else(|| Some(ev.occurred_at.date_naive().to_string()));
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "invoice".to_string(),
                company,
                party_id: get_str(p, &["customer_id", "counterparty_id", "party_id"])
                    .map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or(status).to_string()),
                doc_date,
                due_date: get_str(p, &["due_date"]).map(ToOwned::to_owned),
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "ar.receipt_posted" | "ar.credit_note_applied" | "ar.credit_note_refunded"
        | "ap.payment_posted" | "ap.credit_note_applied" =>
            settlement_updates(et, p, &ev.aggregate_id, false),
        "invoice.paid" | "invoice.voided" => {
            let status = if et == "invoice.paid" { "paid" } else { "voided" };
            let doc_id = get_str(p, &["invoice_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "invoice".to_string(),
                company,
                party_id: None,
                status: Some(status.to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: Some(Decimal::ZERO),
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }

        // ---- Vendor Bills / AP ----
        "books.bill_recorded" | "ap.invoice_posted" | "bill.created" => {
            let doc_id = get_str(p, &["internal_bill_id", "invoice_id", "bill_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let credit = et == "ap.invoice_posted" && get_str(p, &["kind"]) == Some("credit_note");
            let total = get_decimal(p, &["amount", "grand_total", "total", "functional_grand_total"])
                .map(|n| if credit { -n } else { n });
            let status = if credit { "credit_open" } else { "open" };
            let doc_date = get_str(p, &["date", "issue_date", "posting_date"])
                .map(ToOwned::to_owned)
                .or_else(|| Some(ev.occurred_at.date_naive().to_string()));
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "vendor_bill".to_string(),
                company,
                party_id: get_str(p, &["vendor_id", "counterparty_id", "party_id"])
                    .map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or(status).to_string()),
                doc_date,
                due_date: get_str(p, &["due_date"]).map(ToOwned::to_owned),
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "ap.invoice_blocked" => {
            let doc_id = get_str(p, &["invoice_id", "bill_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "vendor_bill".to_string(),
                company,
                party_id: get_str(p, &["vendor_id"]).map(ToOwned::to_owned),
                status: Some("blocked".to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: None,
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }
        "bill.paid" => {
            let doc_id = get_str(p, &["bill_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "vendor_bill".to_string(),
                company,
                party_id: None,
                status: Some("paid".to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: Some(Decimal::ZERO),
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }

        // ---- Work Orders ----
        "wo.created" => {
            let inner = p.get("order").unwrap_or(p);
            let doc_id = get_str(inner, &["id", "work_order_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(inner, &["total_cost", "planned_cost", "total_value"]);
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "work_order".to_string(),
                company,
                party_id: get_str(inner, &["part_id", "assembly_part_id"]).map(ToOwned::to_owned),
                status: Some(get_str(inner, &["status"]).unwrap_or("created").to_string()),
                doc_date: get_str(inner, &["start_date", "date", "created_date"])
                    .map(ToOwned::to_owned),
                due_date: get_str(inner, &["due_date"]).map(ToOwned::to_owned),
                total,
                balance: Some(Decimal::ZERO),
                currency: get_str(inner, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "wo.released" | "wo.kitted" | "wo.operation_confirmed" | "wo.received" | "wo.completed" | "wo.closed"
        | "wo.cancelled" => {
            let status = match et {
                "wo.released" => "released",
                "wo.kitted" => "kitted",
                "wo.operation_confirmed" | "wo.received" => "in_progress",
                "wo.completed" => "completed",
                "wo.closed" => "closed",
                "wo.cancelled" => "cancelled",
                _ => "open",
            };
            let doc_id = get_str(p, &["work_order_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "work_order".to_string(),
                company,
                party_id: None,
                status: Some(status.to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: None,
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }

        // ---- Receipts ----
        "books.receipt_ingested" | "receipt.ingested" => {
            let doc_id = get_str(p, &["receipt_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let extracted = p.get("extracted").unwrap_or(p);
            let total = get_decimal(extracted, &["total", "amount"])
                .or_else(|| get_decimal(p, &["total", "amount"]));
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "receipt".to_string(),
                company,
                party_id: get_str(extracted, &["vendor_name", "merchant", "vendor_id"])
                    .map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or("needs_review").to_string()),
                doc_date: get_str(extracted, &["date"]).map(ToOwned::to_owned),
                due_date: None,
                total,
                balance: total,
                currency: get_str(extracted, &["currency"])
                    .or_else(|| get_str(p, &["currency"]))
                    .map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "books.receipt_approved" | "books.receipt_rejected" | "receipt.approved" => {
            let status = if et == "books.receipt_rejected" {
                "rejected"
            } else {
                "approved"
            };
            let doc_id = get_str(p, &["receipt_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "receipt".to_string(),
                company,
                party_id: None,
                status: Some(status.to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance: Some(Decimal::ZERO),
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }

        // ---- Checks ----
        "check.issued" | "books.check_issued" | "books.check_written" => {
            let doc_id = get_str(p, &["check_id", "check_num", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(p, &["amount", "total"]);
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "check".to_string(),
                company,
                party_id: get_str(p, &["payee_id", "vendor_id", "payee_name", "payee"])
                    .map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or("issued").to_string()),
                doc_date: get_str(p, &["date", "issue_date"]).map(ToOwned::to_owned),
                due_date: None,
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "check.printed" | "check.cleared" | "check.voided" | "books.check_voided" => {
            let status = match et {
                "check.printed" => "printed",
                "check.cleared" => "cleared",
                _ => "voided",
            };
            let doc_id = get_str(p, &["check_id", "check_num", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let balance = if status == "cleared" || status == "voided" {
                Some(Decimal::ZERO)
            } else {
                None
            };
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "check".to_string(),
                company,
                party_id: None,
                status: Some(status.to_string()),
                doc_date: None,
                due_date: None,
                total: None,
                balance,
                currency: None,
                payload: p.clone(),
                replace_payload: false,
            }]
        }

        _ => Vec::new(),
    }
}

pub(crate) fn extract_planned_order_projection(
    ev: &EventEnvelope,
) -> Option<PlannedOrderProjection> {
    let et = ev.event_type.as_str();
    let is_plo = ev.aggregate_type == "planned_order"
        || ev.aggregate_type == "mrp_planned_order"
        || et.starts_with("mrp.planned_order")
        || et.starts_with("planned_order.");
    if !is_plo {
        return None;
    }

    let p = &ev.payload;
    let plo_id = get_str(p, &["plo_id", "id"])
        .unwrap_or(&ev.aggregate_id)
        .to_string();

    match et {
        "mrp.planned_order_deleted"
        | "mrp.planned_order_cancelled"
        | "planned_order.deleted"
        | "planned_order.cancelled" => Some(PlannedOrderProjection::Delete { plo_id }),
        "mrp.planned_order_firmed" | "planned_order.firmed" => {
            Some(PlannedOrderProjection::Firm {
                plo_id,
                firmed: true,
            })
        }
        "mrp.planned_order_unfirmed" | "planned_order.unfirmed" => {
            Some(PlannedOrderProjection::Firm {
                plo_id,
                firmed: false,
            })
        }
        _ => {
            let plant = get_str(p, &["plant"])
                .or_else(|| ev.plant.as_ref().map(|pl| pl.as_str()))
                .unwrap_or("")
                .to_string();
            let part_id = get_str(p, &["part_id"]).unwrap_or("").to_string();
            let segment = get_str(p, &["segment", "wbs_id"])
                .unwrap_or("plant")
                .to_string();
            let kind = match p.get("kind") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Object(map)) => map
                    .keys()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "make".to_string()),
                _ => "make".to_string(),
            };
            let firmed = p.get("firmed").and_then(Value::as_bool).unwrap_or(false);
            let qty_str = get_decimal(p, &["qty", "quantity"])
                .map(format_decimal)
                .unwrap_or_else(|| "0".to_string());
            let due_date = get_str(p, &["due_date"])
                .unwrap_or("")
                .to_string();
            let start_date = get_str(p, &["start_date"])
                .unwrap_or(&due_date)
                .to_string();
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            Some(PlannedOrderProjection::Upsert {
                plo_id,
                company: ev.company.as_str().to_string(),
                plant,
                part_id,
                segment,
                kind,
                firmed,
                qty_str,
                due_date,
                start_date,
                payload_json,
            })
        }
    }
}

pub(crate) fn extract_bank_line_projection(ev: &EventEnvelope) -> Option<BankLineProjection> {
    let et = ev.event_type.as_str();
    let p = &ev.payload;
    match et {
        "books.statement_line_imported"
        | "books.statement_line_updated"
        | "bank.line_imported"
        | "bank.line_updated" => {
            let line_id = get_str(p, &["line_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let account_code = get_str(p, &["account_code"]).unwrap_or("").to_string();
            let posted_date = get_str(p, &["date", "posted_date"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ev.occurred_at.date_naive().to_string());
            let amount_str = get_decimal(p, &["amount"])
                .map(format_decimal)
                .unwrap_or_else(|| "0".to_string());
            let status = if let Some(s) = get_str(p, &["status"]) {
                s.to_string()
            } else if p.get("removed").and_then(Value::as_bool).unwrap_or(false) {
                "removed".to_string()
            } else if p.get("pending").and_then(Value::as_bool).unwrap_or(false) {
                "pending".to_string()
            } else {
                "unmatched".to_string()
            };
            let fitid = get_str(p, &["fitid", "external_id"]).map(ToOwned::to_owned);
            let check_num = get_str(p, &["check_num", "check_number"]).map(ToOwned::to_owned);
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            Some(BankLineProjection::Upsert {
                line_id,
                company: ev.company.as_str().to_string(),
                account_code,
                posted_date,
                amount_str,
                status,
                fitid,
                check_num,
                payload_json,
            })
        }
        "books.statement_line_matched" | "bank.line_matched" => {
            let line_id = get_str(p, &["line_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let matched_event_id = get_str(p, &["matched_event_id", "journal_entry_id"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ev.id.to_string());
            Some(BankLineProjection::Match {
                line_id,
                matched_event_id,
            })
        }
        "books.statement_line_unmatched" | "bank.line_unmatched" => {
            let line_id = get_str(p, &["line_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            Some(BankLineProjection::Unmatch { line_id })
        }
        "books.reconciliation_completed" | "bank.reconciliation_completed" => {
            let line_ids = p
                .get("line_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if line_ids.is_empty() {
                None
            } else {
                Some(BankLineProjection::Reconcile { line_ids })
            }
        }
        _ => None,
    }
}

fn downtime_hours_from_value(obj: &Value) -> Option<String> {
    if let Some(hours) = get_decimal(obj, &["duration_hours", "outage_hours"]) {
        return Some(format_decimal(hours));
    }
    if let Some(mins) = get_decimal(obj, &["actual_downtime_minutes", "estimated_downtime_minutes"])
    {
        let hours = (mins / Decimal::from(60)).round_dp(4);
        return Some(format_decimal(hours));
    }
    None
}

pub(crate) fn extract_pm_outage_projection(ev: &EventEnvelope) -> Option<PmOutageProjection> {
    let et = ev.event_type.as_str();
    let p = &ev.payload;
    match et {
        "pm.order_created"
        | "pm.breakdown_reported"
        | "pm.outage_created"
        | "pm.outage_scheduled" => {
            let inner = p.get("order").unwrap_or(p);
            let outage_id = get_str(inner, &["outage_id", "order_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let plant = get_str(inner, &["plant"])
                .or_else(|| ev.plant.as_ref().map(|pl| pl.as_str()))
                .unwrap_or("")
                .to_string();
            let work_center_id = get_str(inner, &["work_center_id"]).unwrap_or("").to_string();
            let equipment_id = get_str(inner, &["equipment_id"]).unwrap_or("").to_string();
            let start_date = get_str(inner, &["start_date", "scheduled_start", "actual_start"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ev.occurred_at.date_naive().to_string());
            let duration_hours_str =
                downtime_hours_from_value(inner).unwrap_or_else(|| "0".to_string());
            let status_str = get_str(inner, &["status"]).unwrap_or("scheduled");
            let active = inner
                .get("active")
                .and_then(Value::as_bool)
                .unwrap_or(!matches!(status_str, "completed" | "cancelled"));
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            Some(PmOutageProjection::Upsert {
                outage_id,
                company: ev.company.as_str().to_string(),
                plant,
                work_center_id,
                equipment_id,
                start_date,
                duration_hours_str,
                active,
                payload_json,
            })
        }
        "pm.order_started" => {
            let outage_id = get_str(p, &["outage_id", "order_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            Some(PmOutageProjection::UpdateStatus {
                outage_id,
                active: true,
                start_date: get_str(p, &["start_date"]).map(ToOwned::to_owned),
                duration_hours_str: downtime_hours_from_value(p),
                payload: p.clone(),
            })
        }
        "pm.order_completed"
        | "pm.order_cancelled"
        | "pm.outage_cleared"
        | "pm.outage_completed" => {
            let outage_id = get_str(p, &["outage_id", "order_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            Some(PmOutageProjection::UpdateStatus {
                outage_id,
                active: false,
                start_date: None,
                duration_hours_str: downtime_hours_from_value(p),
                payload: p.clone(),
            })
        }
        _ => None,
    }
}

pub(crate) fn extract_proposal_projection(ev: &EventEnvelope) -> Option<ProposalProjection> {
    let et = ev.event_type.as_str();
    let p = &ev.payload;
    match et {
        "copilot.proposed" | "proposal.created" => {
            let proposal_id = get_str(p, &["id", "proposal_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let kind = get_str(p, &["copilot_kind", "kind"])
                .unwrap_or("general")
                .to_string();
            let area = get_str(p, &["area"])
                .unwrap_or(match kind.as_str() {
                    "shortage_reschedule" => "mrp",
                    "invoice_three_way_match" => "finance",
                    "sap_dirty_data_repair" => "integration",
                    _ => "operations",
                })
                .to_string();
            let status = get_str(p, &["status"])
                .unwrap_or("pending_approval")
                .to_string();
            let proposed_by = get_str(p, &["proposed_by_actor", "proposed_by"])
                .unwrap_or(&ev.actor_id)
                .to_string();
            let verification_passed = p
                .get("verification_passed")
                .and_then(Value::as_bool)
                .or_else(|| {
                    p.get("evidence")
                        .and_then(|e| e.get("verification_passed").and_then(Value::as_bool))
                })
                .or_else(|| {
                    p.get("evidence")
                        .and_then(|e| e.get("passed").and_then(Value::as_bool))
                })
                .unwrap_or(false);
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            Some(ProposalProjection::Upsert {
                proposal_id,
                company: ev.company.as_str().to_string(),
                area,
                kind,
                status,
                proposed_by,
                verification_passed,
                payload_json,
            })
        }
        "copilot.approved"
        | "copilot.rejected"
        | "copilot.execution_claimed"
        | "copilot.executed"
        | "copilot.execution_failed"
        | "proposal.approved"
        | "proposal.rejected"
        | "proposal.executed" => {
            let status = match et {
                "copilot.approved" | "proposal.approved" => "approved",
                "copilot.rejected" | "proposal.rejected" => "rejected",
                "copilot.execution_claimed" => "executing",
                "copilot.executed" | "proposal.executed" => "executed",
                "copilot.execution_failed" => "failed",
                _ => "pending_approval",
            };
            let proposal_id = get_str(p, &["proposal_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            Some(ProposalProjection::UpdateStatus {
                proposal_id,
                status: status.to_string(),
                payload: p.clone(),
            })
        }
        _ => None,
    }
}

// ============================================================================
// SQLite In-Transaction Projection Application
// ============================================================================

/// Applies a single appended event to all relevant `proj_*` tables inside an active transaction.
pub(crate) fn project_event_in_tx(
    tx: &Connection,
    ev: &EventEnvelope,
    seq: u64,
) -> ErpResult<()> {
    // 1. Update proj_meta (`last_seq`, `event_count`) and ensure `ev.company` is tracked.
    tx.execute(
        "INSERT INTO proj_meta (key, value) VALUES ('last_seq', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = CAST(MAX(CAST(proj_meta.value AS INTEGER), CAST(excluded.value AS INTEGER)) AS TEXT)",
        params![seq.to_string()],
    )?;
    tx.execute(
        "INSERT INTO proj_meta (key, value) VALUES ('event_count', '1') \
         ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(proj_meta.value AS INTEGER) + 1 AS TEXT)",
        [],
    )?;

    ensure_company_tracked_in_tx(tx, ev.company.as_str(), seq)?;

    if let Some(cu) = extract_company_profile_update(ev) {
        let existed: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM proj_companies WHERE company_code = ?1",
                params![cu.company_code],
                |r| r.get(0),
            )
            .optional()?;
        tx.execute(
            "INSERT INTO proj_companies (company_code, legal_name, currency, profile, data_json, updated_seq) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(company_code) DO UPDATE SET \
                legal_name = excluded.legal_name, \
                currency = excluded.currency, \
                profile = excluded.profile, \
                data_json = excluded.data_json, \
                updated_seq = excluded.updated_seq",
            params![
                cu.company_code,
                cu.legal_name,
                cu.currency,
                cu.profile,
                cu.data_json,
                seq as i64,
            ],
        )?;
        if existed.is_none() {
            sync_companies_json_in_tx(tx)?;
        }
        if let Some(slug) = cu.tenant_slug {
            tx.execute(
                "INSERT INTO proj_meta (key, value) VALUES ('tenant_slug', ?1) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![slug],
            )?;
        }
        if let Some(bp) = cu.business_profile {
            tx.execute(
                "INSERT INTO proj_meta (key, value) VALUES ('business_profile', ?1) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![bp],
            )?;
        }
    }

    // 2. GL Entries & GL Balances
    if let Some(gl) = extract_gl_projection(ev, seq) {
        apply_gl_in_tx(tx, &gl)?;
    }

    // 3. Stock Positions
    for delta in extract_stock_deltas(ev) {
        apply_stock_delta_in_tx(tx, &delta, seq)?;
    }

    // A journal can cover several payments. Its reversal restores each share once,
    // including when a check also records its own void.
    if ev.event_type == "journal.reversed"
        && let Some(entry) = get_str(&ev.payload, &["reverses_entry_id"])
    {
        restore_documents(tx, ev.company.as_str(), entry, seq)?;
    }
    for doc_proj in extract_document_projections(ev) {
        apply_document_in_tx(tx, doc_proj, ev.company.as_str(), seq)?;
    }

    // 5. MRP Planned Orders
    if let Some(plo) = extract_planned_order_projection(ev) {
        apply_planned_order_in_tx(tx, plo, seq)?;
    }

    // 6. Bank Statement Lines
    if let Some(bank) = extract_bank_line_projection(ev) {
        apply_bank_line_in_tx(tx, bank, seq)?;
    }

    // 7. Plant Maintenance Outages
    if let Some(pm) = extract_pm_outage_projection(ev) {
        apply_pm_outage_in_tx(tx, pm, seq)?;
    }

    // 8. Copilot / Approval Proposals
    if let Some(prop) = extract_proposal_projection(ev) {
        apply_proposal_in_tx(tx, prop, seq)?;
    }

    // 9. V2 Indexed Execution Order Projections (PO, WO, SO, PR)
    apply_execution_order_projections_in_tx(tx, ev, seq)?;

    Ok(())
}

fn ensure_company_tracked_in_tx(tx: &Connection, company_code: &str, seq: u64) -> ErpResult<()> {
    if company_code.trim().is_empty() {
        return Ok(());
    }
    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM proj_companies WHERE company_code = ?1",
            params![company_code],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_some() {
        return Ok(());
    }
    tx.execute(
        "INSERT OR IGNORE INTO proj_companies (company_code, legal_name, currency, profile, data_json, updated_seq) \
         VALUES (?1, ?2, 'USD', 'standard', '{}', ?3)",
        params![company_code, company_code, seq as i64],
    )?;
    sync_companies_json_in_tx(tx)?;
    Ok(())
}

fn sync_companies_json_in_tx(tx: &Connection) -> ErpResult<()> {
    let mut stmt =
        tx.prepare("SELECT company_code FROM proj_companies ORDER BY company_code ASC")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut list = Vec::new();
    for r in rows {
        list.push(r?);
    }
    let json = serde_json::to_string(&list)?;
    tx.execute(
        "INSERT INTO proj_meta (key, value) VALUES ('companies_json', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![json],
    )?;
    Ok(())
}

fn apply_gl_in_tx(tx: &Connection, gl: &GlProjection) -> ErpResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO proj_gl_entries \
         (event_id, seq, company, posting_date, period, source_event_id, memo, reversed_by, payload_json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
        params![
            gl.event_id,
            gl.seq as i64,
            gl.company,
            gl.posting_date,
            gl.period,
            gl.source_event_id,
            gl.memo,
            gl.payload_json,
        ],
    )?;

    if let Some(ref rev_ev_id) = gl.reverses_event_id {
        tx.execute(
            "UPDATE proj_gl_entries SET reversed_by = ?1 WHERE event_id = ?2",
            params![gl.event_id, rev_ev_id],
        )?;
    }
    if let Some(ref rev_entry_id) = gl.reverses_entry_id {
        tx.execute(
            "UPDATE proj_gl_entries SET reversed_by = ?1 \
             WHERE company = ?2 AND reversed_by IS NULL AND json_extract(payload_json, '$.id') = ?3",
            params![gl.event_id, gl.company, rev_entry_id],
        )?;
    }

    for delta in &gl.balance_deltas {
        let existing: Option<(i64, i64, String, String)> = tx
            .query_row(
                "SELECT debit_cents, credit_cents, functional_debit_str, functional_credit_str \
                 FROM proj_gl_balances \
                 WHERE company = ?1 AND account_code = ?2 AND period = ?3 AND currency = ?4",
                params![delta.company, delta.account_code, delta.period, delta.currency],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;

        let (debit_cents, credit_cents, fn_debit_str, fn_credit_str) = match existing {
            Some((dc, cc, fd, fc)) => (
                dc.saturating_add(delta.debit_cents),
                cc.saturating_add(delta.credit_cents),
                add_decimal_str(&fd, delta.functional_debit),
                add_decimal_str(&fc, delta.functional_credit),
            ),
            None => (
                delta.debit_cents,
                delta.credit_cents,
                format_decimal(delta.functional_debit),
                format_decimal(delta.functional_credit),
            ),
        };

        tx.execute(
            "INSERT INTO proj_gl_balances \
             (company, account_code, period, currency, debit_cents, credit_cents, functional_debit_str, functional_credit_str) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(company, account_code, period, currency) DO UPDATE SET \
                debit_cents = excluded.debit_cents, \
                credit_cents = excluded.credit_cents, \
                functional_debit_str = excluded.functional_debit_str, \
                functional_credit_str = excluded.functional_credit_str",
            params![
                delta.company,
                delta.account_code,
                delta.period,
                delta.currency,
                debit_cents,
                credit_cents,
                fn_debit_str,
                fn_credit_str,
            ],
        )?;
    }

    Ok(())
}

fn apply_stock_delta_in_tx(
    tx: &Connection,
    delta: &StockPositionDelta,
    seq: u64,
) -> ErpResult<()> {
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT qty_str, value_str FROM proj_stock_positions WHERE key_hash = ?1",
            params![delta.key_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    let (qty_str, value_str) = match existing {
        Some((q, v)) => (
            add_decimal_str(&q, delta.qty_delta),
            add_decimal_str(&v, delta.value_delta),
        ),
        None => (
            format_decimal(delta.qty_delta),
            format_decimal(delta.value_delta),
        ),
    };

    tx.execute(
        "INSERT INTO proj_stock_positions \
         (key_hash, company, plant, sloc, part_id, revision, lot_id, serial_no, bucket, wbs, qty_str, value_str, currency, vfdat, hsdat, updated_seq) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
         ON CONFLICT(key_hash) DO UPDATE SET \
            qty_str = excluded.qty_str, \
            value_str = excluded.value_str, \
            currency = excluded.currency, \
            vfdat = COALESCE(excluded.vfdat, proj_stock_positions.vfdat), \
            hsdat = COALESCE(excluded.hsdat, proj_stock_positions.hsdat), \
            updated_seq = excluded.updated_seq",
        params![
            delta.key_hash,
            delta.company,
            delta.plant,
            delta.sloc,
            delta.part_id,
            delta.revision,
            delta.lot_id,
            delta.serial_no,
            delta.bucket,
            delta.wbs,
            qty_str,
            value_str,
            delta.currency,
            delta.vfdat,
            delta.hsdat,
            seq as i64,
        ],
    )?;

    Ok(())
}

fn restore_documents(tx: &Connection, company: &str, entry: &str, seq: u64) -> ErpResult<()> {
    let mut stmt = tx.prepare_cached(
        "SELECT event_type, aggregate_id, payload_json FROM events
         WHERE company = ?1 AND seq < ?2 AND aggregate_type IN ('ap','ar')
           AND event_type IN ('ap.invoice_posted','ar.invoice_posted','ap.payment_posted',
             'ar.receipt_posted','ar.credit_note_refunded','ar.credit_note_applied','ap.credit_note_applied')
           AND json_extract(payload_json, '$.journal_entry_id') = ?3 ORDER BY seq"
    )?;
    let mut rows = stmt.query(params![company, seq, entry])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let id: String = row.get(1)?;
        let payload: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        if matches!(kind.as_str(), "ap.invoice_posted" | "ar.invoice_posted") {
            tx.execute(
                "UPDATE proj_documents SET balance_str = '0', status = 'voided', updated_seq = ?1
                 WHERE doc_id = ?2 AND company = ?3 AND doc_kind = ?4",
                params![seq, get_str(&payload, &["invoice_id"]).unwrap_or(&id), company, subledger_document(&kind)],
            )?;
        } else {
            for update in settlement_updates(&kind, &payload, &id, true) {
                apply_document_in_tx(tx, update, company, seq)?;
            }
        }
    }
    Ok(())
}

fn apply_document_in_tx(
    tx: &Connection,
    proj: DocumentProjection,
    company: &str,
    seq: u64,
) -> ErpResult<()> {
    match proj {
        DocumentProjection::Upsert {
            doc_id,
            doc_kind,
            company,
            party_id,
            status,
            doc_date,
            due_date,
            total,
            balance,
            currency,
            payload,
            replace_payload,
        } => {
            let existing: Option<(
                Option<String>,
                String,
                Option<String>,
                Option<String>,
                String,
                String,
                String,
                String,
            )> = tx
                .query_row(
                    "SELECT party_id, status, doc_date, due_date, total_str, balance_str, currency, payload_json \
                     FROM proj_documents WHERE doc_id = ?1 AND company = ?2 AND doc_kind = ?3",
                    params![doc_id, company, doc_kind],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                        ))
                    },
                )
                .optional()?;

            let (
                final_party,
                final_status,
                final_doc_date,
                final_due_date,
                final_total,
                final_balance,
                final_currency,
                final_payload,
            ) = match existing {
                Some((ep, es, edd, edue, etot, ebal, eccy, epayload)) => {
                    let merged_payload = if replace_payload {
                        serde_json::to_string(&payload).unwrap_or(epayload)
                    } else {
                        merge_json_payload(&epayload, &payload)
                    };
                    (
                        party_id.or(ep),
                        status.unwrap_or(es),
                        doc_date.or(edd),
                        due_date.or(edue),
                        total.map(format_decimal).unwrap_or(etot),
                        balance.map(format_decimal).unwrap_or(ebal),
                        currency.unwrap_or(eccy),
                        merged_payload,
                    )
                }
                None => {
                    let tot = total.map(format_decimal).unwrap_or_else(|| "0".to_string());
                    let bal = balance.map(format_decimal).unwrap_or_else(|| tot.clone());
                    (
                        party_id,
                        status.unwrap_or_else(|| "open".to_string()),
                        doc_date,
                        due_date,
                        tot,
                        bal,
                        currency.unwrap_or_else(|| "USD".to_string()),
                        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()),
                    )
                }
            };

            let saved = tx.execute(
                "INSERT INTO proj_documents \
                 (doc_id, doc_kind, company, party_id, status, doc_date, due_date, total_str, balance_str, currency, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                 ON CONFLICT DO UPDATE SET \
                    party_id = excluded.party_id, \
                    status = excluded.status, \
                    doc_date = excluded.doc_date, \
                    due_date = excluded.due_date, \
                    total_str = excluded.total_str, \
                    balance_str = excluded.balance_str, \
                    currency = excluded.currency, \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq \
                 WHERE company = excluded.company AND doc_kind = excluded.doc_kind",
                params![
                    doc_id,
                    doc_kind,
                    company,
                    final_party,
                    final_status,
                    final_doc_date,
                    final_due_date,
                    final_total,
                    final_balance,
                    final_currency,
                    final_payload,
                    seq as i64,
                ],
            )?;
            if saved != 1 {
                return Err(ErpError::Storage(format!("Could not save {doc_kind} {doc_id} for {company}.")));
            }
        }
        DocumentProjection::ApplyPayment {
            doc_kind,
            doc_id,
            amount,
            settled_status,
        } => {
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT balance_str, total_str FROM proj_documents
                     WHERE doc_id = ?1 AND company = ?2 AND doc_kind = ?3",
                    params![doc_id, company, doc_kind],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((ebal, total)) = existing {
                let (new_bal_str, remaining) = sub_decimal_str(&ebal, amount);
                let next_status = if remaining.is_zero() {
                    settled_status
                } else if remaining < Decimal::ZERO {
                    "credit_open".to_string()
                } else if total.parse::<Decimal>().ok() == Some(remaining) {
                    "open".to_string()
                } else {
                    "partially_paid".to_string()
                };
                tx.execute(
                    "UPDATE proj_documents SET balance_str = ?1, status = ?2, updated_seq = ?3
                     WHERE doc_id = ?4 AND company = ?5 AND doc_kind = ?6",
                    params![new_bal_str, next_status, seq as i64, doc_id, company, doc_kind],
                )?;
            }
        }
    }
    Ok(())
}

fn apply_planned_order_in_tx(
    tx: &Connection,
    proj: PlannedOrderProjection,
    seq: u64,
) -> ErpResult<()> {
    match proj {
        PlannedOrderProjection::Upsert {
            plo_id,
            company,
            plant,
            part_id,
            segment,
            kind,
            firmed,
            qty_str,
            due_date,
            start_date,
            payload_json,
        } => {
            tx.execute(
                "INSERT INTO proj_planned_orders \
                 (plo_id, company, plant, part_id, segment, kind, firmed, qty_str, due_date, start_date, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                 ON CONFLICT(plo_id) DO UPDATE SET \
                    company = excluded.company, \
                    plant = excluded.plant, \
                    part_id = excluded.part_id, \
                    segment = excluded.segment, \
                    kind = excluded.kind, \
                    firmed = excluded.firmed, \
                    qty_str = excluded.qty_str, \
                    due_date = excluded.due_date, \
                    start_date = excluded.start_date, \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    plo_id,
                    company,
                    plant,
                    part_id,
                    segment,
                    kind,
                    i64::from(firmed),
                    qty_str,
                    due_date,
                    start_date,
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        PlannedOrderProjection::Firm { plo_id, firmed } => {
            tx.execute(
                "UPDATE proj_planned_orders SET firmed = ?1, updated_seq = ?2 WHERE plo_id = ?3",
                params![i64::from(firmed), seq as i64, plo_id],
            )?;
        }
        PlannedOrderProjection::Delete { plo_id } => {
            tx.execute(
                "DELETE FROM proj_planned_orders WHERE plo_id = ?1",
                params![plo_id],
            )?;
        }
    }
    Ok(())
}

fn apply_bank_line_in_tx(
    tx: &Connection,
    proj: BankLineProjection,
    seq: u64,
) -> ErpResult<()> {
    match proj {
        BankLineProjection::Upsert {
            line_id,
            company,
            account_code,
            posted_date,
            amount_str,
            status,
            fitid,
            check_num,
            payload_json,
        } => {
            tx.execute(
                "INSERT INTO proj_bank_lines \
                 (line_id, company, account_code, posted_date, amount_str, status, fitid, check_num, matched_event_id, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10) \
                 ON CONFLICT(line_id) DO UPDATE SET \
                    account_code = excluded.account_code, \
                    posted_date = excluded.posted_date, \
                    amount_str = excluded.amount_str, \
                    status = CASE WHEN proj_bank_lines.status IN ('matched', 'reconciled') AND excluded.status != 'removed' \
                                  THEN proj_bank_lines.status ELSE excluded.status END, \
                    fitid = COALESCE(excluded.fitid, proj_bank_lines.fitid), \
                    check_num = COALESCE(excluded.check_num, proj_bank_lines.check_num), \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    line_id,
                    company,
                    account_code,
                    posted_date,
                    amount_str,
                    status,
                    fitid,
                    check_num,
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        BankLineProjection::Match {
            line_id,
            matched_event_id,
        } => {
            tx.execute(
                "UPDATE proj_bank_lines SET status = 'matched', matched_event_id = ?1, updated_seq = ?2 WHERE line_id = ?3",
                params![matched_event_id, seq as i64, line_id],
            )?;
        }
        BankLineProjection::Unmatch { line_id } => {
            tx.execute(
                "UPDATE proj_bank_lines SET status = 'unmatched', matched_event_id = NULL, updated_seq = ?1 WHERE line_id = ?2",
                params![seq as i64, line_id],
            )?;
        }
        BankLineProjection::Reconcile { line_ids } => {
            for lid in line_ids {
                tx.execute(
                    "UPDATE proj_bank_lines SET status = 'reconciled', updated_seq = ?1 WHERE line_id = ?2",
                    params![seq as i64, lid],
                )?;
            }
        }
    }
    Ok(())
}

fn apply_pm_outage_in_tx(
    tx: &Connection,
    proj: PmOutageProjection,
    seq: u64,
) -> ErpResult<()> {
    match proj {
        PmOutageProjection::Upsert {
            outage_id,
            company,
            plant,
            work_center_id,
            equipment_id,
            start_date,
            duration_hours_str,
            active,
            payload_json,
        } => {
            tx.execute(
                "INSERT INTO proj_pm_outages \
                 (outage_id, company, plant, work_center_id, equipment_id, start_date, duration_hours_str, active, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(outage_id) DO UPDATE SET \
                    plant = excluded.plant, \
                    work_center_id = excluded.work_center_id, \
                    equipment_id = excluded.equipment_id, \
                    start_date = excluded.start_date, \
                    duration_hours_str = excluded.duration_hours_str, \
                    active = excluded.active, \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    outage_id,
                    company,
                    plant,
                    work_center_id,
                    equipment_id,
                    start_date,
                    duration_hours_str,
                    i64::from(active),
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        PmOutageProjection::UpdateStatus {
            outage_id,
            active,
            start_date,
            duration_hours_str,
            payload,
        } => {
            let existing: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT start_date, duration_hours_str, payload_json FROM proj_pm_outages WHERE outage_id = ?1",
                    params![outage_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((old_start, old_dur, old_payload)) = existing {
                let merged = merge_json_payload(&old_payload, &payload);
                tx.execute(
                    "UPDATE proj_pm_outages \
                     SET active = ?1, start_date = ?2, duration_hours_str = ?3, payload_json = ?4, updated_seq = ?5 \
                     WHERE outage_id = ?6",
                    params![
                        i64::from(active),
                        start_date.unwrap_or(old_start),
                        duration_hours_str.unwrap_or(old_dur),
                        merged,
                        seq as i64,
                        outage_id,
                    ],
                )?;
            }
        }
    }
    Ok(())
}

fn apply_proposal_in_tx(
    tx: &Connection,
    proj: ProposalProjection,
    seq: u64,
) -> ErpResult<()> {
    match proj {
        ProposalProjection::Upsert {
            proposal_id,
            company,
            area,
            kind,
            status,
            proposed_by,
            verification_passed,
            payload_json,
        } => {
            tx.execute(
                "INSERT INTO proj_proposals \
                 (proposal_id, company, area, kind, status, proposed_by, verification_passed, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(proposal_id) DO UPDATE SET \
                    area = excluded.area, \
                    kind = excluded.kind, \
                    status = excluded.status, \
                    proposed_by = excluded.proposed_by, \
                    verification_passed = excluded.verification_passed, \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    proposal_id,
                    company,
                    area,
                    kind,
                    status,
                    proposed_by,
                    i64::from(verification_passed),
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        ProposalProjection::UpdateStatus {
            proposal_id,
            status,
            payload,
        } => {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT payload_json FROM proj_proposals WHERE proposal_id = ?1",
                    params![proposal_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(old_payload) = existing {
                let merged = merge_json_payload(&old_payload, &payload);
                tx.execute(
                    "UPDATE proj_proposals SET status = ?1, payload_json = ?2, updated_seq = ?3 WHERE proposal_id = ?4",
                    params![status, merged, seq as i64, proposal_id],
                )?;
            }
        }
    }
    Ok(())
}

// ============================================================================
// Full Deterministic Rebuild (Disaster Recovery / Parity Verification)
// ============================================================================

/// Clears all materialized `proj_*` tables (preserving `proj_sequences`, `tenant_slug`, and
/// `business_profile`) and replays every row in `events ORDER BY seq ASC`.
pub(crate) fn rebuild_all_projections_in_tx(
    tx: &Connection,
    upcasters: &UpcasterRegistry,
) -> ErpResult<u64> {
    let preserved_slug: Option<String> = tx
        .query_row(
            "SELECT value FROM proj_meta WHERE key = 'tenant_slug'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let preserved_profile: Option<String> = tx
        .query_row(
            "SELECT value FROM proj_meta WHERE key = 'business_profile'",
            [],
            |r| r.get(0),
        )
        .optional()?;

    tx.execute_batch(
        "DELETE FROM proj_meta;
         DELETE FROM proj_companies;
         DELETE FROM proj_gl_balances;
         DELETE FROM proj_gl_entries;
         DELETE FROM proj_stock_positions;
         DELETE FROM proj_documents;
         DELETE FROM proj_planned_orders;
         DELETE FROM proj_bank_lines;
         DELETE FROM proj_pm_outages;
         DELETE FROM proj_proposals;
         DELETE FROM proj_purchase_orders;
         DELETE FROM proj_work_orders;
         DELETE FROM proj_sales_orders;
         DELETE FROM proj_requisitions;",
    )?;

    tx.execute(
        "INSERT INTO proj_meta (key, value) VALUES ('last_seq', '0'), ('event_count', '0'), ('companies_json', '[]')",
        [],
    )?;
    if let Some(slug) = preserved_slug {
        tx.execute(
            "INSERT INTO proj_meta (key, value) VALUES ('tenant_slug', ?1)",
            params![slug],
        )?;
    }
    if let Some(profile) = preserved_profile {
        tx.execute(
            "INSERT INTO proj_meta (key, value) VALUES ('business_profile', ?1)",
            params![profile],
        )?;
    }

    let events: Vec<(u64, EventEnvelope)> = {
        let mut stmt = tx.prepare(
            "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
             writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
             git_commit, event_type, payload_json FROM events ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([], row_to_event)?;
        let mut list = Vec::new();
        for row in rows {
            let ev = upcasters.upcast(row?)?;
            let seq = ev.seq.unwrap_or(0);
            list.push((seq, ev));
        }
        list
    };

    let mut replayed = 0u64;
    for (seq, ev) in &events {
        project_event_in_tx(tx, ev, *seq)?;
        replayed += 1;
    }

    Ok(replayed)
}

/// Converts a canonical `events` row into an [`EventEnvelope`].
pub(crate) fn row_to_event(row: &Row<'_>) -> rusqlite::Result<EventEnvelope> {
    let seq: i64 = row.get(0)?;
    let id_str: String = row.get(1)?;
    let schema_version: u32 = row.get(2)?;
    let occ_str: String = row.get(3)?;
    let rec_str: String = row.get(4)?;
    let company: String = row.get(5)?;
    let plant: Option<String> = row.get(6)?;
    let actor_id: String = row.get(7)?;
    let writer_id: String = row.get(8)?;
    let aggregate_type: String = row.get(9)?;
    let aggregate_id: String = row.get(10)?;
    let correlation_id: Option<String> = row.get(11)?;
    let causation_str: Option<String> = row.get(12)?;
    let reverses_str: Option<String> = row.get(13)?;
    let git_commit: Option<String> = row.get(14)?;
    let event_type: String = row.get(15)?;
    let payload_str: String = row.get(16)?;

    let id = uuid::Uuid::parse_str(&id_str)
        .map(EventId)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let occurred_at = DateTime::parse_from_rfc3339(&occ_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let recorded_at = DateTime::parse_from_rfc3339(&rec_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let causation_id = match causation_str {
        Some(s) => Some(uuid::Uuid::parse_str(&s).map(EventId).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };
    let reverses = match reverses_str {
        Some(s) => Some(uuid::Uuid::parse_str(&s).map(EventId).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(13, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };
    let payload: Value = serde_json::from_str(&payload_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(16, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(EventEnvelope {
        id,
        seq: Some(seq as u64),
        schema_version,
        occurred_at,
        recorded_at,
        company: CompanyCode(company),
        plant: plant.map(PlantId),
        actor_id,
        writer_id,
        aggregate_type,
        aggregate_id,
        correlation_id,
        causation_id,
        reverses,
        git_commit,
        event_type,
        payload,
    })
}

// ============================================================================
// O(1) Materialized Projection Readers
// ============================================================================

/// Reads `TenantHealthStats` exclusively from `proj_meta` and SQLite pragmas (zero `events` scans).
pub(crate) fn read_health_stats(
    conn: &Connection,
    reader_pool_size: usize,
    db_path: Option<String>,
) -> ErpResult<TenantHealthStats> {
    let mut meta: BTreeMap<String, String> = BTreeMap::new();
    {
        let mut stmt = conn.prepare("SELECT key, value FROM proj_meta")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (k, v) = r?;
            meta.insert(k, v);
        }
    }

    let last_seq = meta
        .get("last_seq")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let event_count = meta
        .get("event_count")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let companies: Vec<CompanyCode> = meta
        .get("companies_json")
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .map(|v| v.into_iter().map(CompanyCode).collect())
        .unwrap_or_default();

    let schema_version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;

    Ok(TenantHealthStats {
        tenant_slug: meta.get("tenant_slug").cloned(),
        business_profile: meta.get("business_profile").cloned(),
        schema_version,
        last_seq,
        event_count,
        companies,
        wal_mode: journal_mode.eq_ignore_ascii_case("wal"),
        reader_pool_size,
        db_path,
    })
}

/// Reads known companies in O(1) from `proj_meta` / `proj_companies` without scanning `events`.
pub(crate) fn read_known_companies(conn: &Connection) -> ErpResult<Vec<CompanyCode>> {
    let json_opt: Option<String> = conn
        .query_row(
            "SELECT value FROM proj_meta WHERE key = 'companies_json'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = json_opt
        && let Ok(list) = serde_json::from_str::<Vec<String>>(&raw)
    {
        let sorted: BTreeSet<CompanyCode> = list.into_iter().map(CompanyCode).collect();
        return Ok(sorted.into_iter().collect());
    }

    let mut stmt =
        conn.prepare("SELECT company_code FROM proj_companies ORDER BY company_code ASC")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(CompanyCode(r?));
    }
    Ok(out)
}

pub(crate) fn read_company_projections(conn: &Connection) -> ErpResult<Vec<CompanyProjectionRow>> {
    let mut stmt = conn.prepare(
        "SELECT company_code, legal_name, currency, profile, data_json, updated_seq \
         FROM proj_companies ORDER BY company_code ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(CompanyProjectionRow {
            company_code: CompanyCode(r.get(0)?),
            legal_name: r.get(1)?,
            currency: r.get(2)?,
            profile: r.get(3)?,
            data_json: r.get(4)?,
            updated_seq: r.get::<_, i64>(5)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_gl_balances(
    conn: &Connection,
    company: &str,
    period: Option<&str>,
) -> ErpResult<Vec<GlBalanceRow>> {
    let mut sql = String::from(
        "SELECT company, account_code, period, currency, debit_cents, credit_cents, \
         functional_debit_str, functional_credit_str FROM proj_gl_balances WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(p) = period {
        sql.push_str(" AND period = ?");
        vals.push(p.to_string().into());
    }
    sql.push_str(" ORDER BY account_code ASC, period ASC, currency ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(GlBalanceRow {
            company: CompanyCode(r.get(0)?),
            account_code: r.get(1)?,
            period: r.get(2)?,
            currency: r.get(3)?,
            debit_cents: r.get(4)?,
            credit_cents: r.get(5)?,
            functional_debit_str: r.get(6)?,
            functional_credit_str: r.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_gl_entries(
    conn: &Connection,
    company: &str,
    period: Option<&str>,
    limit: Option<usize>,
) -> ErpResult<Vec<GlEntryRow>> {
    let mut sql = String::from(
        "SELECT event_id, seq, company, posting_date, period, source_event_id, memo, reversed_by, payload_json \
         FROM proj_gl_entries WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(p) = period {
        sql.push_str(" AND period = ?");
        vals.push(p.to_string().into());
    }
    sql.push_str(" ORDER BY posting_date ASC, seq ASC");
    if let Some(lim) = limit {
        sql.push_str(&format!(" LIMIT {lim}"));
    }

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(GlEntryRow {
            event_id: r.get(0)?,
            seq: r.get::<_, i64>(1)? as u64,
            company: CompanyCode(r.get(2)?),
            posting_date: r.get(3)?,
            period: r.get(4)?,
            source_event_id: r.get(5)?,
            memo: r.get(6)?,
            reversed_by: r.get(7)?,
            payload_json: r.get(8)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_stock_positions(
    conn: &Connection,
    company: &str,
    plant: Option<&str>,
    part_id: Option<&str>,
) -> ErpResult<Vec<StockPositionRow>> {
    let mut sql = String::from(
        "SELECT key_hash, company, plant, sloc, part_id, revision, lot_id, serial_no, bucket, wbs, \
         qty_str, value_str, currency, vfdat, hsdat, updated_seq FROM proj_stock_positions WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pl) = plant {
        sql.push_str(" AND plant = ?");
        vals.push(pl.to_string().into());
    }
    if let Some(part) = part_id {
        sql.push_str(" AND part_id = ?");
        vals.push(part.to_string().into());
    }
    sql.push_str(" ORDER BY plant ASC, part_id ASC, sloc ASC, key_hash ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(StockPositionRow {
            key_hash: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            sloc: r.get(3)?,
            part_id: r.get(4)?,
            revision: r.get(5)?,
            lot_id: r.get(6)?,
            serial_no: r.get(7)?,
            bucket: r.get(8)?,
            wbs: r.get(9)?,
            qty_str: r.get(10)?,
            value_str: r.get(11)?,
            currency: r.get(12)?,
            vfdat: r.get(13)?,
            hsdat: r.get(14)?,
            updated_seq: r.get::<_, i64>(15)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_documents(
    conn: &Connection,
    company: &str,
    doc_kind: Option<&str>,
    status: Option<&str>,
) -> ErpResult<Vec<DocumentRow>> {
    let mut sql = String::from(
        "SELECT doc_id, doc_kind, company, party_id, status, doc_date, due_date, \
         total_str, balance_str, currency, payload_json, updated_seq \
         FROM proj_documents WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(kind) = doc_kind {
        sql.push_str(" AND doc_kind = ?");
        vals.push(kind.to_string().into());
    }
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY updated_seq ASC, doc_id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(DocumentRow {
            doc_id: r.get(0)?,
            doc_kind: r.get(1)?,
            company: CompanyCode(r.get(2)?),
            party_id: r.get(3)?,
            status: r.get(4)?,
            doc_date: r.get(5)?,
            due_date: r.get(6)?,
            total_str: r.get(7)?,
            balance_str: r.get(8)?,
            currency: r.get(9)?,
            payload_json: r.get(10)?,
            updated_seq: r.get::<_, i64>(11)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_planned_orders(
    conn: &Connection,
    company: &str,
    plant: Option<&str>,
    part_id: Option<&str>,
) -> ErpResult<Vec<PlannedOrderRow>> {
    let mut sql = String::from(
        "SELECT plo_id, company, plant, part_id, segment, kind, firmed, qty_str, \
         due_date, start_date, payload_json, updated_seq \
         FROM proj_planned_orders WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pl) = plant {
        sql.push_str(" AND plant = ?");
        vals.push(pl.to_string().into());
    }
    if let Some(part) = part_id {
        sql.push_str(" AND part_id = ?");
        vals.push(part.to_string().into());
    }
    sql.push_str(" ORDER BY due_date ASC, plo_id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(PlannedOrderRow {
            plo_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            part_id: r.get(3)?,
            segment: r.get(4)?,
            kind: r.get(5)?,
            firmed: r.get::<_, i64>(6)? != 0,
            qty_str: r.get(7)?,
            due_date: r.get(8)?,
            start_date: r.get(9)?,
            payload_json: r.get(10)?,
            updated_seq: r.get::<_, i64>(11)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_bank_lines(
    conn: &Connection,
    company: &str,
    account_code: Option<&str>,
    status: Option<&str>,
) -> ErpResult<Vec<BankLineRow>> {
    let mut sql = String::from(
        "SELECT line_id, company, account_code, posted_date, amount_str, status, \
         fitid, check_num, matched_event_id, payload_json, updated_seq \
         FROM proj_bank_lines WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(acct) = account_code {
        sql.push_str(" AND account_code = ?");
        vals.push(acct.to_string().into());
    }
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY posted_date ASC, line_id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(BankLineRow {
            line_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            account_code: r.get(2)?,
            posted_date: r.get(3)?,
            amount_str: r.get(4)?,
            status: r.get(5)?,
            fitid: r.get(6)?,
            check_num: r.get(7)?,
            matched_event_id: r.get(8)?,
            payload_json: r.get(9)?,
            updated_seq: r.get::<_, i64>(10)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_pm_outages(
    conn: &Connection,
    company: &str,
    plant: Option<&str>,
    active_only: bool,
) -> ErpResult<Vec<PmOutageRow>> {
    let mut sql = String::from(
        "SELECT outage_id, company, plant, work_center_id, equipment_id, start_date, \
         duration_hours_str, active, payload_json, updated_seq \
         FROM proj_pm_outages WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pl) = plant {
        sql.push_str(" AND plant = ?");
        vals.push(pl.to_string().into());
    }
    if active_only {
        sql.push_str(" AND active = 1");
    }
    sql.push_str(" ORDER BY start_date ASC, outage_id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(PmOutageRow {
            outage_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            work_center_id: r.get(3)?,
            equipment_id: r.get(4)?,
            start_date: r.get(5)?,
            duration_hours_str: r.get(6)?,
            active: r.get::<_, i64>(7)? != 0,
            payload_json: r.get(8)?,
            updated_seq: r.get::<_, i64>(9)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_proposals(
    conn: &Connection,
    company: &str,
    status: Option<&str>,
) -> ErpResult<Vec<ProposalRow>> {
    let mut sql = String::from(
        "SELECT proposal_id, company, area, kind, status, proposed_by, \
         verification_passed, payload_json, updated_seq \
         FROM proj_proposals WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY updated_seq ASC, proposal_id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(ProposalRow {
            proposal_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            area: r.get(2)?,
            kind: r.get(3)?,
            status: r.get(4)?,
            proposed_by: r.get(5)?,
            verification_passed: r.get::<_, i64>(6)? != 0,
            payload_json: r.get(7)?,
            updated_seq: r.get::<_, i64>(8)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

// ============================================================================
// V2 Indexed Order Projections & Companion Tables (PO, WO, SO, PR, STO, ECO, MRP, Files, HANA)
// ============================================================================

fn sum_lines_decimal(payload: &Value, qty_keys: &[&str]) -> Option<Decimal> {
    let lines = payload.get("lines")?.as_array()?;
    if lines.is_empty() {
        return None;
    }
    let mut total = Decimal::ZERO;
    let mut found = false;
    for line in lines {
        if let Some(q) = get_decimal(line, qty_keys) {
            total += q;
            found = true;
        }
    }
    found.then_some(total)
}

fn apply_execution_order_projections_in_tx(
    tx: &Connection,
    ev: &EventEnvelope,
    seq: u64,
) -> ErpResult<()> {
    let et = ev.event_type.as_str();
    let p = &ev.payload;
    let company = ev.company.as_str();
    let default_plant = ev.plant.as_ref().map(|pl| pl.as_str()).unwrap_or("");

    match et {
        // ---- Purchase Orders ----
        "po.drafted" | "po.created" => {
            let po_id = get_str(p, &["id", "po_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let plant = get_str(p, &["plant", "plant_id"])
                .unwrap_or(default_plant)
                .to_string();
            let vendor_id = get_str(p, &["vendor_id", "supplier_id"])
                .unwrap_or("")
                .to_string();
            let status = get_str(p, &["status"])
                .unwrap_or(if et == "po.drafted" { "draft" } else { "issued" })
                .to_string();
            let order_date =
                get_str(p, &["order_date", "date", "doc_date"]).map(ToOwned::to_owned);
            let expected_date =
                get_str(p, &["expected_date", "needed_by", "due_date"]).map(ToOwned::to_owned);
            let currency = get_str(p, &["currency"]).unwrap_or("USD").to_string();
            let ordered_qty = sum_lines_decimal(p, &["qty_ordered", "quantity", "qty"])
                .or_else(|| get_decimal(p, &["qty_ordered", "total_qty", "qty"]))
                .unwrap_or(Decimal::ZERO);
            let received_qty = sum_lines_decimal(p, &["qty_received", "received_qty"])
                .or_else(|| get_decimal(p, &["qty_received", "received_qty"]))
                .unwrap_or(Decimal::ZERO);
            let is_subcontract = p
                .get("is_subcontract")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let parent_wo_id = get_str(p, &["parent_wo_id"]).map(ToOwned::to_owned);
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            tx.execute(
                "INSERT INTO proj_purchase_orders \
                 (po_id, company, plant, vendor_id, status, order_date, expected_date, currency, \
                  total_ordered_qty_str, total_received_qty_str, is_subcontract, parent_wo_id, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
                 ON CONFLICT(po_id) DO UPDATE SET \
                    plant = excluded.plant, \
                    vendor_id = excluded.vendor_id, \
                    status = excluded.status, \
                    order_date = COALESCE(excluded.order_date, proj_purchase_orders.order_date), \
                    expected_date = COALESCE(excluded.expected_date, proj_purchase_orders.expected_date), \
                    currency = excluded.currency, \
                    total_ordered_qty_str = excluded.total_ordered_qty_str, \
                    total_received_qty_str = excluded.total_received_qty_str, \
                    is_subcontract = excluded.is_subcontract, \
                    parent_wo_id = COALESCE(excluded.parent_wo_id, proj_purchase_orders.parent_wo_id), \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    po_id,
                    company,
                    plant,
                    vendor_id,
                    status,
                    order_date,
                    expected_date,
                    currency,
                    format_decimal(ordered_qty),
                    format_decimal(received_qty),
                    i64::from(is_subcontract),
                    parent_wo_id,
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        "po.approved" | "po.sent" | "po.updated" | "po.rescheduled" | "po.received"
        | "po.partially_received" | "po.closed" | "po.cancelled" => {
            let po_id = get_str(p, &["po_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let existing: Option<(String, Option<String>, String, String)> = tx
                .query_row(
                    "SELECT status, expected_date, total_received_qty_str, payload_json \
                     FROM proj_purchase_orders WHERE po_id = ?1",
                    params![po_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if let Some((old_status, old_exp, old_rec, old_payload)) = existing {
                let next_status = get_str(p, &["po_status", "status"])
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| match et {
                        "po.approved" => "approved".to_string(),
                        "po.sent" => "sent".to_string(),
                        "po.received" => "received".to_string(),
                        "po.partially_received" => "partially_received".to_string(),
                        "po.closed" => "closed".to_string(),
                        "po.cancelled" => "cancelled".to_string(),
                        _ => old_status,
                    });
                let next_exp = get_str(p, &["expected_date", "new_delivery_date", "due_date"])
                    .map(ToOwned::to_owned)
                    .or(old_exp);
                let delta_rec = sum_lines_decimal(p, &["quantity_received", "qty_received"])
                    .or_else(|| get_decimal(p, &["quantity_received", "qty_received"]));
                let next_rec = match delta_rec {
                    Some(d) if matches!(et, "po.received" | "po.partially_received") => {
                        add_decimal_str(&old_rec, d)
                    }
                    _ => old_rec,
                };
                let merged = merge_json_payload(&old_payload, p);
                tx.execute(
                    "UPDATE proj_purchase_orders \
                     SET status = ?1, expected_date = ?2, total_received_qty_str = ?3, payload_json = ?4, updated_seq = ?5 \
                     WHERE po_id = ?6",
                    params![next_status, next_exp, next_rec, merged, seq as i64, po_id],
                )?;
            }
        }

        // ---- Work Orders ----
        "wo.created" => {
            let inner = p.get("order").unwrap_or(p);
            let wo_id = get_str(inner, &["id", "work_order_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let plant = get_str(inner, &["plant", "plant_id"])
                .unwrap_or(default_plant)
                .to_string();
            let item_id = get_str(inner, &["item_id", "part_id", "assembly_part_id"])
                .unwrap_or("")
                .to_string();
            let revision = get_str(inner, &["revision", "rev"]).unwrap_or("A").to_string();
            let status = get_str(inner, &["status"]).unwrap_or("planned").to_string();
            let qty_ord = get_decimal(inner, &["qty_ordered", "qty", "quantity"])
                .unwrap_or(Decimal::ZERO);
            let qty_comp =
                get_decimal(inner, &["qty_completed", "good_qty"]).unwrap_or(Decimal::ZERO);
            let qty_scrap = get_decimal(inner, &["qty_scrapped", "scrap_qty"])
                .unwrap_or(Decimal::ZERO);
            let start_date =
                get_str(inner, &["planned_start", "start_date", "date"]).map(ToOwned::to_owned);
            let due_date = get_str(inner, &["planned_due", "due_date"]).map(ToOwned::to_owned);
            let so_id = get_str(inner, &["sales_order_id"]).map(ToOwned::to_owned);
            let wbs_id = get_str(inner, &["wbs_id", "wbs"]).map(ToOwned::to_owned);
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            tx.execute(
                "INSERT INTO proj_work_orders \
                 (wo_id, company, plant, item_id, revision, status, qty_ordered_str, qty_completed_str, \
                  qty_scrapped_str, start_date, due_date, sales_order_id, wbs_id, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
                 ON CONFLICT(wo_id) DO UPDATE SET \
                    status = excluded.status, \
                    qty_ordered_str = excluded.qty_ordered_str, \
                    qty_completed_str = excluded.qty_completed_str, \
                    qty_scrapped_str = excluded.qty_scrapped_str, \
                    start_date = COALESCE(excluded.start_date, proj_work_orders.start_date), \
                    due_date = COALESCE(excluded.due_date, proj_work_orders.due_date), \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    wo_id,
                    company,
                    plant,
                    item_id,
                    revision,
                    status,
                    format_decimal(qty_ord),
                    format_decimal(qty_comp),
                    format_decimal(qty_scrap),
                    start_date,
                    due_date,
                    so_id,
                    wbs_id,
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        "wo.released" | "wo.kitted" | "wo.operation_confirmed" | "wo.received" | "wo.completed" | "wo.closed"
        | "wo.rescheduled" | "wo.cancelled" | "wo.eco_hold" => {
            let wo_id = get_str(p, &["work_order_id", "wo_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let existing: Option<(String, String, String, Option<String>, Option<String>, String)> = tx
                .query_row(
                    "SELECT status, qty_completed_str, qty_scrapped_str, start_date, due_date, payload_json \
                     FROM proj_work_orders WHERE wo_id = ?1",
                    params![wo_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()?;
            if let Some((old_status, old_comp, old_scrap, old_start, old_due, old_payload)) = existing {
                let next_status = get_str(p, &["status"])
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| match et {
                        "wo.released" => "released".to_string(),
                        "wo.kitted" => "kitted".to_string(),
                        "wo.operation_confirmed" | "wo.received" => "in_progress".to_string(),
                        "wo.completed" => "completed".to_string(),
                        "wo.closed" => "closed".to_string(),
                        "wo.cancelled" => "cancelled".to_string(),
                        "wo.eco_hold" => "on_hold".to_string(),
                        _ => old_status,
                    });
                let next_comp = if let Some(g) = get_decimal(p, &["good_qty", "qty_completed"]) {
                    add_decimal_str(&old_comp, g)
                } else {
                    old_comp
                };
                let next_scrap = if let Some(s) = get_decimal(p, &["scrap_qty", "qty_scrapped"]) {
                    add_decimal_str(&old_scrap, s)
                } else {
                    old_scrap
                };
                let schedule = p.get("record").unwrap_or(p);
                let next_start = get_str(schedule, &["new_planned_start", "start_date", "new_start_date"])
                    .map(ToOwned::to_owned)
                    .or(old_start);
                let next_due = get_str(schedule, &["new_planned_due", "due_date", "new_due_date"])
                    .map(ToOwned::to_owned)
                    .or(old_due);
                let merged = merge_json_payload(&old_payload, p);
                tx.execute(
                    "UPDATE proj_work_orders \
                     SET status = ?1, qty_completed_str = ?2, qty_scrapped_str = ?3, \
                         start_date = ?4, due_date = ?5, payload_json = ?6, updated_seq = ?7 \
                     WHERE wo_id = ?8",
                    params![
                        next_status,
                        next_comp,
                        next_scrap,
                        next_start,
                        next_due,
                        merged,
                        seq as i64,
                        wo_id,
                    ],
                )?;
            }
        }

        // ---- Sales Orders ----
        "so.created" => {
            let so_id = get_str(p, &["id", "so_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let plant = get_str(p, &["plant", "plant_id"])
                .unwrap_or(default_plant)
                .to_string();
            let customer_id = get_str(p, &["customer_id"]).unwrap_or("").to_string();
            let status = get_str(p, &["status"]).unwrap_or("confirmed").to_string();
            let order_date = get_str(p, &["order_date", "date"]).map(ToOwned::to_owned);
            let requested_date = get_str(p, &["requested_date", "requested_delivery_date", "due_date"])
                .map(ToOwned::to_owned);
            let currency = get_str(p, &["currency"]).unwrap_or("USD").to_string();
            let ordered_qty = sum_lines_decimal(p, &["qty_ordered", "quantity", "qty"])
                .or_else(|| get_decimal(p, &["qty_ordered", "total_qty"]))
                .unwrap_or(Decimal::ZERO);
            let shipped_qty = sum_lines_decimal(p, &["qty_shipped", "quantity_shipped"])
                .or_else(|| get_decimal(p, &["qty_shipped"]))
                .unwrap_or(Decimal::ZERO);
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            tx.execute(
                "INSERT INTO proj_sales_orders \
                 (so_id, company, plant, customer_id, status, order_date, requested_date, currency, \
                  total_ordered_qty_str, total_shipped_qty_str, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                 ON CONFLICT(so_id) DO UPDATE SET \
                    status = excluded.status, \
                    requested_date = COALESCE(excluded.requested_date, proj_sales_orders.requested_date), \
                    total_ordered_qty_str = excluded.total_ordered_qty_str, \
                    total_shipped_qty_str = excluded.total_shipped_qty_str, \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    so_id,
                    company,
                    plant,
                    customer_id,
                    status,
                    order_date,
                    requested_date,
                    currency,
                    format_decimal(ordered_qty),
                    format_decimal(shipped_qty),
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        "so.confirmed" | "so.allocated" | "so.shipped" | "so.partially_shipped"
        | "so.invoiced" | "so.closed" | "so.rescheduled" | "so.cancelled" => {
            let so_id = get_str(p, &["sales_order_id", "so_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let existing: Option<(String, Option<String>, String, String)> = tx
                .query_row(
                    "SELECT status, requested_date, total_shipped_qty_str, payload_json \
                     FROM proj_sales_orders WHERE so_id = ?1",
                    params![so_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if let Some((old_status, old_req, old_ship, old_payload)) = existing {
                let next_status = get_str(p, &["status"])
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| {
                        if et == "so.rescheduled" {
                            old_status
                        } else {
                            et.strip_prefix("so.").unwrap_or("confirmed").to_string()
                        }
                    });
                let next_req = get_str(p, &["requested_date", "new_requested_date", "due_date"])
                    .map(ToOwned::to_owned)
                    .or(old_req);
                let ship_delta = sum_lines_decimal(p, &["quantity_shipped", "qty_shipped"])
                    .or_else(|| get_decimal(p, &["quantity_shipped", "qty_shipped"]));
                let next_ship = match ship_delta {
                    Some(d) if matches!(et, "so.shipped" | "so.partially_shipped") => {
                        add_decimal_str(&old_ship, d)
                    }
                    _ => old_ship,
                };
                let merged = merge_json_payload(&old_payload, p);
                tx.execute(
                    "UPDATE proj_sales_orders \
                     SET status = ?1, requested_date = ?2, total_shipped_qty_str = ?3, payload_json = ?4, updated_seq = ?5 \
                     WHERE so_id = ?6",
                    params![next_status, next_req, next_ship, merged, seq as i64, so_id],
                )?;
            }
        }

        // ---- Purchase Requisitions ----
        "pr.created" | "requisition.created" => {
            let pr_id = get_str(p, &["pr_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let plant = get_str(p, &["plant", "plant_id"])
                .unwrap_or(default_plant)
                .to_string();
            let item_id = get_str(p, &["item_id", "part_id"]).unwrap_or("").to_string();
            let qty_str = get_decimal(p, &["qty", "quantity"])
                .map(format_decimal)
                .unwrap_or_else(|| "0".to_string());
            let needed_date = get_str(p, &["needed_date", "due_date"]).map(ToOwned::to_owned);
            let status = get_str(p, &["status"]).unwrap_or("open").to_string();
            let preferred_vendor_id =
                get_str(p, &["preferred_vendor_id", "vendor_id"]).map(ToOwned::to_owned);
            let converted_po_id = get_str(p, &["converted_po_id"]).map(ToOwned::to_owned);
            let payload_json = serde_json::to_string(p).unwrap_or_else(|_| "{}".to_string());

            tx.execute(
                "INSERT INTO proj_requisitions \
                 (pr_id, company, plant, item_id, qty_str, needed_date, status, preferred_vendor_id, converted_po_id, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
                 ON CONFLICT(pr_id) DO UPDATE SET \
                    qty_str = excluded.qty_str, \
                    needed_date = COALESCE(excluded.needed_date, proj_requisitions.needed_date), \
                    status = excluded.status, \
                    preferred_vendor_id = COALESCE(excluded.preferred_vendor_id, proj_requisitions.preferred_vendor_id), \
                    converted_po_id = COALESCE(excluded.converted_po_id, proj_requisitions.converted_po_id), \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
                params![
                    pr_id,
                    company,
                    plant,
                    item_id,
                    qty_str,
                    needed_date,
                    status,
                    preferred_vendor_id,
                    converted_po_id,
                    payload_json,
                    seq as i64,
                ],
            )?;
        }
        "pr.approved" | "pr.converted" | "pr.rejected" | "pr.cancelled"
        | "requisition.approved" | "requisition.converted" | "requisition.cancelled" => {
            let pr_id = get_str(p, &["pr_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let existing: Option<(Option<String>, String)> = tx
                .query_row(
                    "SELECT converted_po_id, payload_json FROM proj_requisitions WHERE pr_id = ?1",
                    params![pr_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((old_po, old_payload)) = existing {
                let status = et.rsplit('.').next().unwrap_or("open").to_string();
                let next_po = get_str(p, &["converted_po_id", "po_id"])
                    .map(ToOwned::to_owned)
                    .or(old_po);
                let merged = merge_json_payload(&old_payload, p);
                tx.execute(
                    "UPDATE proj_requisitions \
                     SET status = ?1, converted_po_id = ?2, payload_json = ?3, updated_seq = ?4 \
                     WHERE pr_id = ?5",
                    params![status, next_po, merged, seq as i64, pr_id],
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn read_purchase_orders(
    conn: &Connection,
    company: &str,
    status: Option<&str>,
) -> ErpResult<Vec<PurchaseOrderProjRow>> {
    let mut sql = String::from(
        "SELECT po_id, company, plant, vendor_id, status, order_date, expected_date, currency, \
         total_ordered_qty_str, total_received_qty_str, is_subcontract, parent_wo_id, payload_json, updated_seq \
         FROM proj_purchase_orders WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY updated_seq ASC, po_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(PurchaseOrderProjRow {
            po_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            vendor_id: r.get(3)?,
            status: r.get(4)?,
            order_date: r.get(5)?,
            expected_date: r.get(6)?,
            currency: r.get(7)?,
            total_ordered_qty_str: r.get(8)?,
            total_received_qty_str: r.get(9)?,
            is_subcontract: r.get::<_, i64>(10)? != 0,
            parent_wo_id: r.get(11)?,
            payload_json: r.get(12)?,
            updated_seq: r.get::<_, i64>(13)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_work_orders(
    conn: &Connection,
    company: &str,
    status: Option<&str>,
) -> ErpResult<Vec<WorkOrderProjRow>> {
    let mut sql = String::from(
        "SELECT wo_id, company, plant, item_id, revision, status, qty_ordered_str, qty_completed_str, \
         qty_scrapped_str, start_date, due_date, sales_order_id, wbs_id, payload_json, updated_seq \
         FROM proj_work_orders WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY updated_seq ASC, wo_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(WorkOrderProjRow {
            wo_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            item_id: r.get(3)?,
            revision: r.get(4)?,
            status: r.get(5)?,
            qty_ordered_str: r.get(6)?,
            qty_completed_str: r.get(7)?,
            qty_scrapped_str: r.get(8)?,
            start_date: r.get(9)?,
            due_date: r.get(10)?,
            sales_order_id: r.get(11)?,
            wbs_id: r.get(12)?,
            payload_json: r.get(13)?,
            updated_seq: r.get::<_, i64>(14)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_sales_orders(
    conn: &Connection,
    company: &str,
    status: Option<&str>,
) -> ErpResult<Vec<SalesOrderProjRow>> {
    let mut sql = String::from(
        "SELECT so_id, company, plant, customer_id, status, order_date, requested_date, currency, \
         total_ordered_qty_str, total_shipped_qty_str, payload_json, updated_seq \
         FROM proj_sales_orders WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY updated_seq ASC, so_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(SalesOrderProjRow {
            so_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            customer_id: r.get(3)?,
            status: r.get(4)?,
            order_date: r.get(5)?,
            requested_date: r.get(6)?,
            currency: r.get(7)?,
            total_ordered_qty_str: r.get(8)?,
            total_shipped_qty_str: r.get(9)?,
            payload_json: r.get(10)?,
            updated_seq: r.get::<_, i64>(11)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_requisitions(
    conn: &Connection,
    company: &str,
    status: Option<&str>,
) -> ErpResult<Vec<RequisitionProjRow>> {
    let mut sql = String::from(
        "SELECT pr_id, company, plant, item_id, qty_str, needed_date, status, \
         preferred_vendor_id, converted_po_id, payload_json, updated_seq \
         FROM proj_requisitions WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY updated_seq ASC, pr_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(RequisitionProjRow {
            pr_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            item_id: r.get(3)?,
            qty_str: r.get(4)?,
            needed_date: r.get(5)?,
            status: r.get(6)?,
            preferred_vendor_id: r.get(7)?,
            converted_po_id: r.get(8)?,
            payload_json: r.get(9)?,
            updated_seq: r.get::<_, i64>(10)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_sto_row(conn: &Connection, row: &StoRow) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO proj_stos \
         (sto_id, company, supplying_plant, receiving_plant, part_id, qty_ordered_str, \
          qty_in_transit_str, qty_received_str, due_date, status, segment, payload_json, updated_seq, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
         ON CONFLICT(sto_id) DO UPDATE SET \
            supplying_plant = excluded.supplying_plant, \
            receiving_plant = excluded.receiving_plant, \
            part_id = excluded.part_id, \
            qty_ordered_str = excluded.qty_ordered_str, \
            qty_in_transit_str = excluded.qty_in_transit_str, \
            qty_received_str = excluded.qty_received_str, \
            due_date = excluded.due_date, \
            status = excluded.status, \
            segment = excluded.segment, \
            payload_json = excluded.payload_json, \
            updated_seq = excluded.updated_seq, \
            updated_at = excluded.updated_at",
        params![
            row.sto_id,
            row.company.as_str(),
            row.supplying_plant,
            row.receiving_plant,
            row.part_id,
            row.qty_ordered_str,
            row.qty_in_transit_str,
            row.qty_received_str,
            row.due_date,
            row.status,
            row.segment,
            row.payload_json,
            row.updated_seq as i64,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_sto_by_id(conn: &Connection, sto_id: &str) -> ErpResult<Option<StoRow>> {
    let row = conn
        .query_row(
            "SELECT sto_id, company, supplying_plant, receiving_plant, part_id, qty_ordered_str, \
             qty_in_transit_str, qty_received_str, due_date, status, segment, payload_json, updated_seq, updated_at \
             FROM proj_stos WHERE sto_id = ?1",
            params![sto_id],
            |r| {
                Ok(StoRow {
                    sto_id: r.get(0)?,
                    company: CompanyCode(r.get(1)?),
                    supplying_plant: r.get(2)?,
                    receiving_plant: r.get(3)?,
                    part_id: r.get(4)?,
                    qty_ordered_str: r.get(5)?,
                    qty_in_transit_str: r.get(6)?,
                    qty_received_str: r.get(7)?,
                    due_date: r.get(8)?,
                    status: r.get(9)?,
                    segment: r.get(10)?,
                    payload_json: r.get(11)?,
                    updated_seq: r.get::<_, i64>(12)? as u64,
                    updated_at: r.get(13)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub(crate) fn read_stos(
    conn: &Connection,
    company: &str,
    receiving_plant: Option<&str>,
    status: Option<&str>,
) -> ErpResult<Vec<StoRow>> {
    let mut sql = String::from(
        "SELECT sto_id, company, supplying_plant, receiving_plant, part_id, qty_ordered_str, \
         qty_in_transit_str, qty_received_str, due_date, status, segment, payload_json, updated_seq, updated_at \
         FROM proj_stos WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(rp) = receiving_plant {
        sql.push_str(" AND receiving_plant = ?");
        vals.push(rp.to_string().into());
    }
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY due_date ASC, sto_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(StoRow {
            sto_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            supplying_plant: r.get(2)?,
            receiving_plant: r.get(3)?,
            part_id: r.get(4)?,
            qty_ordered_str: r.get(5)?,
            qty_in_transit_str: r.get(6)?,
            qty_received_str: r.get(7)?,
            due_date: r.get(8)?,
            status: r.get(9)?,
            segment: r.get(10)?,
            payload_json: r.get(11)?,
            updated_seq: r.get::<_, i64>(12)? as u64,
            updated_at: r.get(13)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_eco_row(conn: &Connection, row: &EcoRow) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO proj_ecos \
         (eco_id, company, part_id, from_rev, to_rev, title, status, process_kind, \
          before_file_id, after_file_id, payload_json, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
         ON CONFLICT(eco_id) DO UPDATE SET \
            part_id = excluded.part_id, \
            from_rev = excluded.from_rev, \
            to_rev = excluded.to_rev, \
            title = excluded.title, \
            status = excluded.status, \
            process_kind = excluded.process_kind, \
            before_file_id = excluded.before_file_id, \
            after_file_id = excluded.after_file_id, \
            payload_json = excluded.payload_json, \
            updated_at = excluded.updated_at",
        params![
            row.eco_id,
            row.company.as_str(),
            row.part_id,
            row.from_rev,
            row.to_rev,
            row.title,
            row.status,
            row.process_kind,
            row.before_file_id,
            row.after_file_id,
            row.payload_json,
            row.created_at,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_eco_by_id(conn: &Connection, eco_id: &str) -> ErpResult<Option<EcoRow>> {
    let row = conn
        .query_row(
            "SELECT eco_id, company, part_id, from_rev, to_rev, title, status, process_kind, \
             before_file_id, after_file_id, payload_json, created_at, updated_at \
             FROM proj_ecos WHERE eco_id = ?1",
            params![eco_id],
            |r| {
                Ok(EcoRow {
                    eco_id: r.get(0)?,
                    company: CompanyCode(r.get(1)?),
                    part_id: r.get(2)?,
                    from_rev: r.get(3)?,
                    to_rev: r.get(4)?,
                    title: r.get(5)?,
                    status: r.get(6)?,
                    process_kind: r.get(7)?,
                    before_file_id: r.get(8)?,
                    after_file_id: r.get(9)?,
                    payload_json: r.get(10)?,
                    created_at: r.get(11)?,
                    updated_at: r.get(12)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub(crate) fn read_ecos(
    conn: &Connection,
    company: &str,
    part_id: Option<&str>,
    status: Option<&str>,
) -> ErpResult<Vec<EcoRow>> {
    let mut sql = String::from(
        "SELECT eco_id, company, part_id, from_rev, to_rev, title, status, process_kind, \
         before_file_id, after_file_id, payload_json, created_at, updated_at \
         FROM proj_ecos WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pid) = part_id {
        sql.push_str(" AND part_id = ?");
        vals.push(pid.to_string().into());
    }
    if let Some(st) = status {
        sql.push_str(" AND status = ?");
        vals.push(st.to_string().into());
    }
    sql.push_str(" ORDER BY updated_at DESC, eco_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(EcoRow {
            eco_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            part_id: r.get(2)?,
            from_rev: r.get(3)?,
            to_rev: r.get(4)?,
            title: r.get(5)?,
            status: r.get(6)?,
            process_kind: r.get(7)?,
            before_file_id: r.get(8)?,
            after_file_id: r.get(9)?,
            payload_json: r.get(10)?,
            created_at: r.get(11)?,
            updated_at: r.get(12)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_mrp_pir_row(conn: &Connection, row: &MrpPirRow) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO mrp_pirs \
         (pir_id, company, plant, part_id, period_date, qty_str, consumed_qty_str, \
          consumption_mode, bwd_days, fwd_days, version, active, payload_json, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
         ON CONFLICT(pir_id) DO UPDATE SET \
            plant = excluded.plant, \
            part_id = excluded.part_id, \
            period_date = excluded.period_date, \
            qty_str = excluded.qty_str, \
            consumed_qty_str = excluded.consumed_qty_str, \
            consumption_mode = excluded.consumption_mode, \
            bwd_days = excluded.bwd_days, \
            fwd_days = excluded.fwd_days, \
            version = excluded.version, \
            active = excluded.active, \
            payload_json = excluded.payload_json, \
            updated_at = excluded.updated_at",
        params![
            row.pir_id,
            row.company.as_str(),
            row.plant,
            row.part_id,
            row.period_date,
            row.qty_str,
            row.consumed_qty_str,
            row.consumption_mode,
            i64::from(row.bwd_days),
            i64::from(row.fwd_days),
            row.version,
            i64::from(row.active),
            row.payload_json,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_mrp_pirs(
    conn: &Connection,
    company: &str,
    plant: Option<&str>,
    part_id: Option<&str>,
) -> ErpResult<Vec<MrpPirRow>> {
    let mut sql = String::from(
        "SELECT pir_id, company, plant, part_id, period_date, qty_str, consumed_qty_str, \
         consumption_mode, bwd_days, fwd_days, version, active, payload_json, updated_at \
         FROM mrp_pirs WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pl) = plant {
        sql.push_str(" AND plant = ?");
        vals.push(pl.to_string().into());
    }
    if let Some(pid) = part_id {
        sql.push_str(" AND part_id = ?");
        vals.push(pid.to_string().into());
    }
    sql.push_str(" ORDER BY period_date ASC, pir_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(MrpPirRow {
            pir_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            part_id: r.get(3)?,
            period_date: r.get(4)?,
            qty_str: r.get(5)?,
            consumed_qty_str: r.get(6)?,
            consumption_mode: r.get(7)?,
            bwd_days: r.get::<_, i64>(8)?.max(0) as u32,
            fwd_days: r.get::<_, i64>(9)?.max(0) as u32,
            version: r.get(10)?,
            active: r.get::<_, i64>(11)? != 0,
            payload_json: r.get(12)?,
            updated_at: r.get(13)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_mrp_source_list_row(
    conn: &Connection,
    row: &MrpSourceListRow,
) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO mrp_source_lists \
         (id, company, plant, part_id, vendor_id, valid_from, valid_to, fixed_vendor, blocked, supply_plant, payload_json, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
         ON CONFLICT(id) DO UPDATE SET \
            plant = excluded.plant, \
            part_id = excluded.part_id, \
            vendor_id = excluded.vendor_id, \
            valid_from = excluded.valid_from, \
            valid_to = excluded.valid_to, \
            fixed_vendor = excluded.fixed_vendor, \
            blocked = excluded.blocked, \
            supply_plant = excluded.supply_plant, \
            payload_json = excluded.payload_json, \
            updated_at = excluded.updated_at",
        params![
            row.id,
            row.company.as_str(),
            row.plant,
            row.part_id,
            row.vendor_id,
            row.valid_from,
            row.valid_to,
            i64::from(row.fixed_vendor),
            i64::from(row.blocked),
            row.supply_plant,
            row.payload_json,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_mrp_source_lists(
    conn: &Connection,
    company: &str,
    plant: Option<&str>,
    part_id: Option<&str>,
) -> ErpResult<Vec<MrpSourceListRow>> {
    let mut sql = String::from(
        "SELECT id, company, plant, part_id, vendor_id, valid_from, valid_to, \
         fixed_vendor, blocked, supply_plant, payload_json, updated_at \
         FROM mrp_source_lists WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pl) = plant {
        sql.push_str(" AND plant = ?");
        vals.push(pl.to_string().into());
    }
    if let Some(pid) = part_id {
        sql.push_str(" AND part_id = ?");
        vals.push(pid.to_string().into());
    }
    sql.push_str(" ORDER BY plant ASC, part_id ASC, valid_from ASC, id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(MrpSourceListRow {
            id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            part_id: r.get(3)?,
            vendor_id: r.get(4)?,
            valid_from: r.get(5)?,
            valid_to: r.get(6)?,
            fixed_vendor: r.get::<_, i64>(7)? != 0,
            blocked: r.get::<_, i64>(8)? != 0,
            supply_plant: r.get(9)?,
            payload_json: r.get(10)?,
            updated_at: r.get(11)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_mrp_quota_row(
    conn: &Connection,
    row: &MrpQuotaArrangementRow,
) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO mrp_quota_arrangements \
         (id, company, plant, part_id, valid_from, valid_to, payload_json, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(id) DO UPDATE SET \
            plant = excluded.plant, \
            part_id = excluded.part_id, \
            valid_from = excluded.valid_from, \
            valid_to = excluded.valid_to, \
            payload_json = excluded.payload_json, \
            updated_at = excluded.updated_at",
        params![
            row.id,
            row.company.as_str(),
            row.plant,
            row.part_id,
            row.valid_from,
            row.valid_to,
            row.payload_json,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_mrp_quotas(
    conn: &Connection,
    company: &str,
    plant: Option<&str>,
    part_id: Option<&str>,
) -> ErpResult<Vec<MrpQuotaArrangementRow>> {
    let mut sql = String::from(
        "SELECT id, company, plant, part_id, valid_from, valid_to, payload_json, updated_at \
         FROM mrp_quota_arrangements WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pl) = plant {
        sql.push_str(" AND plant = ?");
        vals.push(pl.to_string().into());
    }
    if let Some(pid) = part_id {
        sql.push_str(" AND part_id = ?");
        vals.push(pid.to_string().into());
    }
    sql.push_str(" ORDER BY plant ASC, part_id ASC, valid_from ASC, id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(MrpQuotaArrangementRow {
            id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            plant: r.get(2)?,
            part_id: r.get(3)?,
            valid_from: r.get(4)?,
            valid_to: r.get(5)?,
            payload_json: r.get(6)?,
            updated_at: r.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_mrp_exception_triage_row(
    conn: &Connection,
    row: &MrpExceptionTriageRow,
) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO mrp_exception_triage \
         (company, exception_key, status, note, updated_by, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(company, exception_key) DO UPDATE SET \
            status = excluded.status, \
            note = excluded.note, \
            updated_by = excluded.updated_by, \
            updated_at = excluded.updated_at",
        params![
            row.company.as_str(),
            row.exception_key,
            row.status,
            row.note,
            row.updated_by,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_mrp_exception_triage(
    conn: &Connection,
    company: &str,
) -> ErpResult<Vec<MrpExceptionTriageRow>> {
    let mut stmt = conn.prepare(
        "SELECT company, exception_key, status, note, updated_by, updated_at \
         FROM mrp_exception_triage WHERE company = ?1 ORDER BY exception_key ASC",
    )?;
    let rows = stmt.query_map(params![company], |r| {
        Ok(MrpExceptionTriageRow {
            company: CompanyCode(r.get(0)?),
            exception_key: r.get(1)?,
            status: r.get(2)?,
            note: r.get(3)?,
            updated_by: r.get(4)?,
            updated_at: r.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn read_webhook_idempotency(
    conn: &Connection,
    provider: &str,
    external_event_id: &str,
) -> ErpResult<Option<WebhookIdempotencyRow>> {
    let row = conn
        .query_row(
            "SELECT provider, external_event_id, company, payload_sha256, status, processed_at, response_json \
             FROM webhook_idempotency WHERE provider = ?1 AND external_event_id = ?2",
            params![provider, external_event_id],
            |r| {
                Ok(WebhookIdempotencyRow {
                    provider: r.get(0)?,
                    external_event_id: r.get(1)?,
                    company: r.get(2)?,
                    payload_sha256: r.get(3)?,
                    status: r.get(4)?,
                    processed_at: r.get(5)?,
                    response_json: r.get(6)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub(crate) fn insert_webhook_idempotency(
    conn: &Connection,
    row: &WebhookIdempotencyRow,
) -> ErpResult<bool> {
    let changed = conn.execute(
        "INSERT OR IGNORE INTO webhook_idempotency \
         (provider, external_event_id, company, payload_sha256, status, processed_at, response_json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            row.provider,
            row.external_event_id,
            row.company,
            row.payload_sha256,
            row.status,
            row.processed_at,
            row.response_json,
        ],
    )?;
    Ok(changed > 0)
}

pub(crate) fn update_webhook_idempotency(
    conn: &Connection,
    provider: &str,
    external_event_id: &str,
    status: &str,
    response_json: Option<&str>,
) -> ErpResult<()> {
    conn.execute(
        "UPDATE webhook_idempotency SET status = ?1, response_json = ?2 \
         WHERE provider = ?3 AND external_event_id = ?4",
        params![status, response_json, provider, external_event_id],
    )?;
    Ok(())
}

const TENANT_FILE_SELECT_COLS: &str = "\
    file_id, company, filename, mime_type, sha256, size_bytes, storage_rel_path, \
    linked_entity_kind, linked_entity_id, uploaded_by, created_at, \
    doc_number, revision, pdm_state, checked_out_by, checked_out_at, \
    supersedes_file_id, eco_id";

fn map_tenant_file_row(r: &Row<'_>) -> rusqlite::Result<TenantFileRow> {
    let pdm_state = r
        .get::<_, Option<String>>(13)?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(default_pdm_state);
    Ok(TenantFileRow {
        file_id: r.get(0)?,
        company: CompanyCode(r.get(1)?),
        filename: r.get(2)?,
        mime_type: r.get(3)?,
        sha256: r.get(4)?,
        size_bytes: r.get::<_, i64>(5)?.max(0) as u64,
        storage_rel_path: r.get(6)?,
        linked_entity_kind: r.get(7)?,
        linked_entity_id: r.get(8)?,
        uploaded_by: r.get(9)?,
        created_at: r.get(10)?,
        doc_number: r.get(11)?,
        revision: r.get(12)?,
        pdm_state,
        checked_out_by: r.get(14)?,
        checked_out_at: r.get(15)?,
        supersedes_file_id: r.get(16)?,
        eco_id: r.get(17)?,
    })
}

pub(crate) fn insert_tenant_file_row(conn: &Connection, row: &TenantFileRow) -> ErpResult<()> {
    let pdm_state = if row.pdm_state.trim().is_empty() {
        "in_work"
    } else {
        row.pdm_state.trim()
    };
    conn.execute(
        "INSERT INTO tenant_files \
         (file_id, company, filename, mime_type, sha256, size_bytes, storage_rel_path, \
          linked_entity_kind, linked_entity_id, uploaded_by, created_at, \
          doc_number, revision, pdm_state, checked_out_by, checked_out_at, \
          supersedes_file_id, eco_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18) \
         ON CONFLICT(file_id) DO UPDATE SET \
            filename = excluded.filename, \
            mime_type = excluded.mime_type, \
            linked_entity_kind = COALESCE(excluded.linked_entity_kind, tenant_files.linked_entity_kind), \
            linked_entity_id = COALESCE(excluded.linked_entity_id, tenant_files.linked_entity_id), \
            doc_number = COALESCE(excluded.doc_number, tenant_files.doc_number), \
            revision = COALESCE(excluded.revision, tenant_files.revision), \
            pdm_state = COALESCE(NULLIF(excluded.pdm_state, ''), tenant_files.pdm_state), \
            checked_out_by = COALESCE(excluded.checked_out_by, tenant_files.checked_out_by), \
            checked_out_at = COALESCE(excluded.checked_out_at, tenant_files.checked_out_at), \
            supersedes_file_id = COALESCE(excluded.supersedes_file_id, tenant_files.supersedes_file_id), \
            eco_id = COALESCE(excluded.eco_id, tenant_files.eco_id)",
        params![
            row.file_id,
            row.company.as_str(),
            row.filename,
            row.mime_type,
            row.sha256,
            row.size_bytes as i64,
            row.storage_rel_path,
            row.linked_entity_kind,
            row.linked_entity_id,
            row.uploaded_by,
            row.created_at,
            row.doc_number,
            row.revision,
            pdm_state,
            row.checked_out_by,
            row.checked_out_at,
            row.supersedes_file_id,
            row.eco_id,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_tenant_file_by_id(
    conn: &Connection,
    file_id: &str,
) -> ErpResult<Option<TenantFileRow>> {
    let sql = format!("SELECT {TENANT_FILE_SELECT_COLS} FROM tenant_files WHERE file_id = ?1");
    let row = conn
        .query_row(&sql, params![file_id], map_tenant_file_row)
        .optional()?;
    Ok(row)
}

pub(crate) fn read_tenant_file_by_sha256(
    conn: &Connection,
    company: &str,
    sha256: &str,
) -> ErpResult<Option<TenantFileRow>> {
    let sql = format!(
        "SELECT {TENANT_FILE_SELECT_COLS} FROM tenant_files WHERE company = ?1 AND sha256 = ?2 LIMIT 1"
    );
    let row = conn
        .query_row(&sql, params![company, sha256], map_tenant_file_row)
        .optional()?;
    Ok(row)
}

pub(crate) fn read_tenant_files(
    conn: &Connection,
    company: &str,
    linked_entity_id: Option<&str>,
) -> ErpResult<Vec<TenantFileRow>> {
    let mut sql = format!("SELECT {TENANT_FILE_SELECT_COLS} FROM tenant_files WHERE company = ?");
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(lid) = linked_entity_id {
        sql.push_str(" AND linked_entity_id = ?");
        vals.push(lid.to_string().into());
    }
    sql.push_str(" ORDER BY created_at DESC, file_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), map_tenant_file_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn update_tenant_file_pdm_fields(
    conn: &Connection,
    file_id: &str,
    update: &FilePdmFieldsUpdate,
) -> ErpResult<Option<TenantFileRow>> {
    let Some(mut row) = read_tenant_file_by_id(conn, file_id)? else {
        return Ok(None);
    };
    if let Some(ref v) = update.doc_number {
        row.doc_number = v.clone();
    }
    if let Some(ref v) = update.revision {
        row.revision = v.clone();
    }
    if let Some(ref v) = update.pdm_state {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            row.pdm_state = trimmed.to_string();
        }
    }
    if let Some(ref v) = update.checked_out_by {
        row.checked_out_by = v.clone();
    }
    if let Some(ref v) = update.checked_out_at {
        row.checked_out_at = v.clone();
    }
    if let Some(ref v) = update.supersedes_file_id {
        row.supersedes_file_id = v.clone();
    }
    if let Some(ref v) = update.eco_id {
        row.eco_id = v.clone();
    }
    if let Some(ref v) = update.linked_entity_kind {
        row.linked_entity_kind = v.clone();
    }
    if let Some(ref v) = update.linked_entity_id {
        row.linked_entity_id = v.clone();
    }
    conn.execute(
        "UPDATE tenant_files SET \
            doc_number = ?1, \
            revision = ?2, \
            pdm_state = ?3, \
            checked_out_by = ?4, \
            checked_out_at = ?5, \
            supersedes_file_id = ?6, \
            eco_id = ?7, \
            linked_entity_kind = ?8, \
            linked_entity_id = ?9 \
         WHERE file_id = ?10",
        params![
            row.doc_number,
            row.revision,
            row.pdm_state,
            row.checked_out_by,
            row.checked_out_at,
            row.supersedes_file_id,
            row.eco_id,
            row.linked_entity_kind,
            row.linked_entity_id,
            file_id,
        ],
    )?;
    Ok(Some(row))
}

pub(crate) fn read_tenant_file_history(
    conn: &Connection,
    company: &str,
    file_id: &str,
) -> ErpResult<Vec<TenantFileRow>> {
    let Some(anchor) = read_tenant_file_by_id(conn, file_id)? else {
        return Ok(Vec::new());
    };
    if anchor.company.as_str() != company {
        return Ok(Vec::new());
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut history: Vec<TenantFileRow> = Vec::new();

    if let Some(doc_no) = anchor
        .doc_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let sql = format!(
            "SELECT {TENANT_FILE_SELECT_COLS} FROM tenant_files \
             WHERE company = ?1 AND doc_number = ?2 \
             ORDER BY created_at DESC, file_id DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![company, doc_no], map_tenant_file_row)?;
        for r in rows {
            let row = r?;
            if seen.insert(row.file_id.clone()) {
                history.push(row);
            }
        }
    }

    // Also traverse the `supersedes_file_id` lineage (both ancestors and descendants) so files
    // without a shared `doc_number` still return their complete revision chain.
    let mut frontier: Vec<TenantFileRow> = if history.is_empty() {
        seen.insert(anchor.file_id.clone());
        history.push(anchor.clone());
        vec![anchor]
    } else {
        history.clone()
    };

    let child_sql = format!(
        "SELECT {TENANT_FILE_SELECT_COLS} FROM tenant_files \
         WHERE company = ?1 AND supersedes_file_id = ?2 \
         ORDER BY created_at DESC, file_id DESC"
    );
    while let Some(cur) = frontier.pop() {
        if let Some(prev_id) = cur
            .supersedes_file_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !seen.contains(prev_id)
            && let Some(prev) = read_tenant_file_by_id(conn, prev_id)?
            && prev.company.as_str() == company
        {
            seen.insert(prev.file_id.clone());
            history.push(prev.clone());
            frontier.push(prev);
        }
        let mut stmt = conn.prepare(&child_sql)?;
        let children = stmt.query_map(params![company, &cur.file_id], map_tenant_file_row)?;
        for c in children {
            let child = c?;
            if seen.insert(child.file_id.clone()) {
                history.push(child.clone());
                frontier.push(child);
            }
        }
    }

    history.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.file_id.cmp(&a.file_id))
    });
    Ok(history)
}

pub(crate) fn read_tenant_files_for_entity(
    conn: &Connection,
    company: &str,
    linked_entity_kind: Option<&str>,
    linked_entity_id: &str,
) -> ErpResult<Vec<TenantFileRow>> {
    let mut sql = format!(
        "SELECT {TENANT_FILE_SELECT_COLS} FROM tenant_files \
         WHERE company = ? AND linked_entity_id = ?"
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![
        company.to_string().into(),
        linked_entity_id.to_string().into(),
    ];
    if let Some(kind) = linked_entity_kind.map(str::trim).filter(|s| !s.is_empty()) {
        sql.push_str(" AND linked_entity_kind = ?");
        vals.push(kind.to_string().into());
    }
    sql.push_str(" ORDER BY created_at DESC, file_id DESC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), map_tenant_file_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

// ---- Migration v3 Companion Tables: ECO Workflows, Signoffs, Checklists, Comments, CAD Fit & Balloons ----

pub(crate) fn upsert_eco_workflow_row(conn: &Connection, row: &EcoWorkflowRow) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO eco_workflows \
         (workflow_id, company, name, lane, stages_json, required_checklist_json, \
          required_artifacts_json, block_self_approval, is_default, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(workflow_id) DO UPDATE SET \
            name = excluded.name, \
            lane = excluded.lane, \
            stages_json = excluded.stages_json, \
            required_checklist_json = excluded.required_checklist_json, \
            required_artifacts_json = excluded.required_artifacts_json, \
            block_self_approval = excluded.block_self_approval, \
            is_default = excluded.is_default, \
            updated_at = excluded.updated_at",
        params![
            row.workflow_id,
            row.company.as_str(),
            row.name,
            row.lane,
            row.stages_json,
            row.required_checklist_json,
            row.required_artifacts_json,
            i64::from(row.block_self_approval),
            i64::from(row.is_default),
            row.created_at,
            row.updated_at,
        ],
    )?;
    Ok(())
}

fn map_eco_workflow_row(r: &Row<'_>) -> rusqlite::Result<EcoWorkflowRow> {
    Ok(EcoWorkflowRow {
        workflow_id: r.get(0)?,
        company: CompanyCode(r.get(1)?),
        name: r.get(2)?,
        lane: r.get(3)?,
        stages_json: r.get(4)?,
        required_checklist_json: r.get(5)?,
        required_artifacts_json: r.get(6)?,
        block_self_approval: r.get::<_, i64>(7)? != 0,
        is_default: r.get::<_, i64>(8)? != 0,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

pub(crate) fn read_eco_workflow_by_id(
    conn: &Connection,
    workflow_id: &str,
) -> ErpResult<Option<EcoWorkflowRow>> {
    let row = conn
        .query_row(
            "SELECT workflow_id, company, name, lane, stages_json, required_checklist_json, \
             required_artifacts_json, block_self_approval, is_default, created_at, updated_at \
             FROM eco_workflows WHERE workflow_id = ?1",
            params![workflow_id],
            map_eco_workflow_row,
        )
        .optional()?;
    Ok(row)
}

pub(crate) fn read_eco_workflows(
    conn: &Connection,
    company: &str,
    lane: Option<&str>,
) -> ErpResult<Vec<EcoWorkflowRow>> {
    let mut sql = String::from(
        "SELECT workflow_id, company, name, lane, stages_json, required_checklist_json, \
         required_artifacts_json, block_self_approval, is_default, created_at, updated_at \
         FROM eco_workflows WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(ln) = lane.map(str::trim).filter(|s| !s.is_empty()) {
        sql.push_str(" AND lane = ?");
        vals.push(ln.to_string().into());
    }
    sql.push_str(" ORDER BY is_default DESC, name ASC, workflow_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), map_eco_workflow_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn delete_eco_workflow_row(conn: &Connection, workflow_id: &str) -> ErpResult<bool> {
    let n = conn.execute(
        "DELETE FROM eco_workflows WHERE workflow_id = ?1",
        params![workflow_id],
    )?;
    Ok(n > 0)
}

pub(crate) fn insert_eco_signoff_row(conn: &Connection, row: &EcoSignoffRow) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO eco_signoffs \
         (id, eco_id, company, stage_id, stage_name, role, actor_id, actor_name, decision, comment, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(id) DO UPDATE SET \
            stage_id = excluded.stage_id, \
            stage_name = excluded.stage_name, \
            role = excluded.role, \
            actor_id = excluded.actor_id, \
            actor_name = excluded.actor_name, \
            decision = excluded.decision, \
            comment = excluded.comment",
        params![
            row.id,
            row.eco_id,
            row.company.as_str(),
            row.stage_id,
            row.stage_name,
            row.role,
            row.actor_id,
            row.actor_name,
            row.decision,
            row.comment,
            row.created_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_eco_signoffs(
    conn: &Connection,
    company: &str,
    eco_id: &str,
) -> ErpResult<Vec<EcoSignoffRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, eco_id, company, stage_id, stage_name, role, actor_id, actor_name, \
         decision, comment, created_at \
         FROM eco_signoffs WHERE company = ?1 AND eco_id = ?2 \
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![company, eco_id], |r| {
        Ok(EcoSignoffRow {
            id: r.get(0)?,
            eco_id: r.get(1)?,
            company: CompanyCode(r.get(2)?),
            stage_id: r.get(3)?,
            stage_name: r.get(4)?,
            role: r.get(5)?,
            actor_id: r.get(6)?,
            actor_name: r.get(7)?,
            decision: r.get(8)?,
            comment: r.get(9)?,
            created_at: r.get(10)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_eco_checklist_item_row(
    conn: &Connection,
    row: &EcoChecklistItemRow,
) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO eco_checklist_items \
         (id, eco_id, company, label, required, completed, completed_by, completed_at, linked_rule_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
         ON CONFLICT(id) DO UPDATE SET \
            label = excluded.label, \
            required = excluded.required, \
            completed = excluded.completed, \
            completed_by = excluded.completed_by, \
            completed_at = excluded.completed_at, \
            linked_rule_id = excluded.linked_rule_id",
        params![
            row.id,
            row.eco_id,
            row.company.as_str(),
            row.label,
            i64::from(row.required),
            i64::from(row.completed),
            row.completed_by,
            row.completed_at,
            row.linked_rule_id,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_eco_checklist_items(
    conn: &Connection,
    company: &str,
    eco_id: &str,
) -> ErpResult<Vec<EcoChecklistItemRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, eco_id, company, label, required, completed, completed_by, completed_at, linked_rule_id \
         FROM eco_checklist_items WHERE company = ?1 AND eco_id = ?2 \
         ORDER BY required DESC, id ASC",
    )?;
    let rows = stmt.query_map(params![company, eco_id], |r| {
        Ok(EcoChecklistItemRow {
            id: r.get(0)?,
            eco_id: r.get(1)?,
            company: CompanyCode(r.get(2)?),
            label: r.get(3)?,
            required: r.get::<_, i64>(4)? != 0,
            completed: r.get::<_, i64>(5)? != 0,
            completed_by: r.get(6)?,
            completed_at: r.get(7)?,
            linked_rule_id: r.get(8)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn delete_eco_checklist_item_row(conn: &Connection, id: &str) -> ErpResult<bool> {
    let n = conn.execute("DELETE FROM eco_checklist_items WHERE id = ?1", params![id])?;
    Ok(n > 0)
}

pub(crate) fn insert_eco_comment_row(conn: &Connection, row: &EcoCommentRow) -> ErpResult<()> {
    let mentions_json = if row.mentions_json.trim().is_empty() {
        "[]"
    } else {
        row.mentions_json.as_str()
    };
    conn.execute(
        "INSERT INTO eco_comments \
         (id, eco_id, company, author_id, author_name, body, mentions_json, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(id) DO UPDATE SET \
            body = excluded.body, \
            mentions_json = excluded.mentions_json",
        params![
            row.id,
            row.eco_id,
            row.company.as_str(),
            row.author_id,
            row.author_name,
            row.body,
            mentions_json,
            row.created_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_eco_comments(
    conn: &Connection,
    company: &str,
    eco_id: &str,
) -> ErpResult<Vec<EcoCommentRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, eco_id, company, author_id, author_name, body, mentions_json, created_at \
         FROM eco_comments WHERE company = ?1 AND eco_id = ?2 \
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![company, eco_id], |r| {
        Ok(EcoCommentRow {
            id: r.get(0)?,
            eco_id: r.get(1)?,
            company: CompanyCode(r.get(2)?),
            author_id: r.get(3)?,
            author_name: r.get(4)?,
            body: r.get(5)?,
            mentions_json: r.get(6)?,
            created_at: r.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_cad_fit_rule_row(conn: &Connection, row: &CadFitRuleRow) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO cad_fit_rules \
         (rule_id, company, part_id, name, solid_a, solid_b, min_clearance_mm, max_clearance_mm, gate_eco, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT(rule_id) DO UPDATE SET \
            part_id = excluded.part_id, \
            name = excluded.name, \
            solid_a = excluded.solid_a, \
            solid_b = excluded.solid_b, \
            min_clearance_mm = excluded.min_clearance_mm, \
            max_clearance_mm = excluded.max_clearance_mm, \
            gate_eco = excluded.gate_eco",
        params![
            row.rule_id,
            row.company.as_str(),
            row.part_id,
            row.name,
            row.solid_a,
            row.solid_b,
            row.min_clearance_mm,
            row.max_clearance_mm,
            i64::from(row.gate_eco),
            row.created_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_cad_fit_rules(
    conn: &Connection,
    company: &str,
    part_id: Option<&str>,
) -> ErpResult<Vec<CadFitRuleRow>> {
    let mut sql = String::from(
        "SELECT rule_id, company, part_id, name, solid_a, solid_b, min_clearance_mm, \
         max_clearance_mm, gate_eco, created_at \
         FROM cad_fit_rules WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pid) = part_id.map(str::trim).filter(|s| !s.is_empty()) {
        sql.push_str(" AND part_id = ?");
        vals.push(pid.to_string().into());
    }
    sql.push_str(" ORDER BY part_id ASC, name ASC, rule_id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(CadFitRuleRow {
            rule_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            part_id: r.get(2)?,
            name: r.get(3)?,
            solid_a: r.get(4)?,
            solid_b: r.get(5)?,
            min_clearance_mm: r.get(6)?,
            max_clearance_mm: r.get(7)?,
            gate_eco: r.get::<_, i64>(8)? != 0,
            created_at: r.get(9)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn delete_cad_fit_rule_row(conn: &Connection, rule_id: &str) -> ErpResult<bool> {
    let n = conn.execute(
        "DELETE FROM cad_fit_rules WHERE rule_id = ?1",
        params![rule_id],
    )?;
    Ok(n > 0)
}

pub(crate) fn insert_cad_fit_run_row(conn: &Connection, row: &CadFitRunRow) -> ErpResult<()> {
    conn.execute(
        "INSERT INTO cad_fit_runs \
         (run_id, company, file_id, part_id, verdict, results_json, created_at, actor_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(run_id) DO UPDATE SET \
            verdict = excluded.verdict, \
            results_json = excluded.results_json",
        params![
            row.run_id,
            row.company.as_str(),
            row.file_id,
            row.part_id.as_deref().unwrap_or_default(),
            row.verdict,
            row.results_json,
            row.created_at,
            row.actor_id,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_cad_fit_runs(
    conn: &Connection,
    company: &str,
    part_id: Option<&str>,
    file_id: Option<&str>,
) -> ErpResult<Vec<CadFitRunRow>> {
    let mut sql = String::from(
        "SELECT run_id, company, file_id, NULLIF(part_id, ''), verdict, results_json, created_at, actor_id \
         FROM cad_fit_runs WHERE company = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![company.to_string().into()];
    if let Some(pid) = part_id.map(str::trim).filter(|s| !s.is_empty()) {
        sql.push_str(" AND part_id = ?");
        vals.push(pid.to_string().into());
    }
    if let Some(fid) = file_id.map(str::trim).filter(|s| !s.is_empty()) {
        sql.push_str(" AND file_id = ?");
        vals.push(fid.to_string().into());
    }
    sql.push_str(" ORDER BY created_at DESC, run_id DESC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(CadFitRunRow {
            run_id: r.get(0)?,
            company: CompanyCode(r.get(1)?),
            file_id: r.get(2)?,
            part_id: r.get(3)?,
            verdict: r.get(4)?,
            results_json: r.get(5)?,
            created_at: r.get(6)?,
            actor_id: r.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn upsert_drawing_balloon_row(
    conn: &Connection,
    row: &DrawingBalloonRow,
) -> ErpResult<()> {
    let page = row.page.max(1);
    conn.execute(
        "INSERT INTO drawing_balloons \
         (id, file_id, company, plan_id, characteristic_id, balloon_no, page, x_pct, y_pct, label, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(id) DO UPDATE SET \
            plan_id = excluded.plan_id, \
            characteristic_id = excluded.characteristic_id, \
            balloon_no = excluded.balloon_no, \
            page = excluded.page, \
            x_pct = excluded.x_pct, \
            y_pct = excluded.y_pct, \
            label = excluded.label",
        params![
            row.id,
            row.file_id,
            row.company.as_str(),
            row.plan_id,
            row.characteristic_id,
            i64::from(row.balloon_no),
            i64::from(page),
            row.x_pct,
            row.y_pct,
            row.label,
            row.created_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn read_drawing_balloons(
    conn: &Connection,
    company: &str,
    file_id: &str,
) -> ErpResult<Vec<DrawingBalloonRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, file_id, company, plan_id, characteristic_id, balloon_no, page, x_pct, y_pct, label, created_at \
         FROM drawing_balloons WHERE company = ?1 AND file_id = ?2 \
         ORDER BY page ASC, balloon_no ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![company, file_id], |r| {
        Ok(DrawingBalloonRow {
            id: r.get(0)?,
            file_id: r.get(1)?,
            company: CompanyCode(r.get(2)?),
            plan_id: r.get(3)?,
            characteristic_id: r.get(4)?,
            balloon_no: r.get::<_, i64>(5)?.max(0) as u32,
            page: r.get::<_, i64>(6)?.max(1) as u32,
            x_pct: r.get(7)?,
            y_pct: r.get(8)?,
            label: r.get(9)?,
            created_at: r.get(10)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn delete_drawing_balloon_row(conn: &Connection, id: &str) -> ErpResult<bool> {
    let n = conn.execute("DELETE FROM drawing_balloons WHERE id = ?1", params![id])?;
    Ok(n > 0)
}

fn sqlite_table_exists(conn: &Connection, table: &str) -> ErpResult<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![table],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn save_hana_baseline_snapshot_rows(
    conn: &Connection,
    sandbox_id: &str,
    rows: &[(&str, &str, &str)],
) -> ErpResult<usize> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "DELETE FROM hana_baseline_master_snapshot WHERE sandbox_id = ?1",
        params![sandbox_id],
    )?;
    let mut stmt = conn.prepare(
        "INSERT INTO hana_baseline_master_snapshot \
         (sandbox_id, table_name, row_key, row_json, captured_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut count = 0usize;
    for &(table_name, row_key, row_json) in rows {
        stmt.execute(params![sandbox_id, table_name, row_key, row_json, now])?;
        count += 1;
    }
    Ok(count)
}

pub(crate) fn capture_hana_baseline_master_snapshot(
    conn: &Connection,
    sandbox_id: &str,
) -> ErpResult<usize> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "DELETE FROM hana_baseline_master_snapshot WHERE sandbox_id = ?1",
        params![sandbox_id],
    )?;
    let mut count = 0usize;

    if sqlite_table_exists(conn, "master_entities")? {
        let mut captured = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT entity_kind, id, company, code, name, status, parent_id, payload_json, \
                 search_text, version, created_at, updated_at FROM master_entities",
            )?;
            let rows = stmt.query_map([], |r| {
                let kind: String = r.get(0)?;
                let id: String = r.get(1)?;
                let row_val = serde_json::json!({
                    "entity_kind": kind,
                    "id": id,
                    "company": r.get::<_, String>(2)?,
                    "code": r.get::<_, Option<String>>(3)?,
                    "name": r.get::<_, String>(4)?,
                    "status": r.get::<_, String>(5)?,
                    "parent_id": r.get::<_, Option<String>>(6)?,
                    "payload_json": r.get::<_, String>(7)?,
                    "search_text": r.get::<_, String>(8)?,
                    "version": r.get::<_, i64>(9)?,
                    "created_at": r.get::<_, String>(10)?,
                    "updated_at": r.get::<_, String>(11)?,
                });
                Ok((format!("{kind}:{id}"), row_val.to_string()))
            })?;
            for r in rows {
                captured.push(r?);
            }
        }
        let mut ins = conn.prepare(
            "INSERT INTO hana_baseline_master_snapshot \
             (sandbox_id, table_name, row_key, row_json, captured_at) \
             VALUES (?1, 'master_entities', ?2, ?3, ?4)",
        )?;
        for (key, json) in captured {
            ins.execute(params![sandbox_id, key, json, now])?;
            count += 1;
        }
    }

    if sqlite_table_exists(conn, "master_accounts")? {
        let mut captured = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT code, company, name, account_type, parent_code, role, tax_line_hint, \
                 is_control, is_active, updated_at FROM master_accounts",
            )?;
            let rows = stmt.query_map([], |r| {
                let code: String = r.get(0)?;
                let company: String = r.get(1)?;
                let row_val = serde_json::json!({
                    "code": code,
                    "company": company,
                    "name": r.get::<_, String>(2)?,
                    "account_type": r.get::<_, String>(3)?,
                    "parent_code": r.get::<_, Option<String>>(4)?,
                    "role": r.get::<_, Option<String>>(5)?,
                    "tax_line_hint": r.get::<_, Option<String>>(6)?,
                    "is_control": r.get::<_, i64>(7)?,
                    "is_active": r.get::<_, i64>(8)?,
                    "updated_at": r.get::<_, String>(9)?,
                });
                Ok((format!("{company}:{code}"), row_val.to_string()))
            })?;
            for r in rows {
                captured.push(r?);
            }
        }
        let mut ins = conn.prepare(
            "INSERT INTO hana_baseline_master_snapshot \
             (sandbox_id, table_name, row_key, row_json, captured_at) \
             VALUES (?1, 'master_accounts', ?2, ?3, ?4)",
        )?;
        for (key, json) in captured {
            ins.execute(params![sandbox_id, key, json, now])?;
            count += 1;
        }
    }

    Ok(count)
}

pub(crate) fn read_hana_baseline_snapshot(
    conn: &Connection,
    sandbox_id: &str,
    table_name: Option<&str>,
) -> ErpResult<Vec<HanaBaselineSnapshotRow>> {
    let mut sql = String::from(
        "SELECT sandbox_id, table_name, row_key, row_json, captured_at \
         FROM hana_baseline_master_snapshot WHERE sandbox_id = ?",
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![sandbox_id.to_string().into()];
    if let Some(tbl) = table_name {
        sql.push_str(" AND table_name = ?");
        vals.push(tbl.to_string().into());
    }
    sql.push_str(" ORDER BY table_name ASC, row_key ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
        Ok(HanaBaselineSnapshotRow {
            sandbox_id: r.get(0)?,
            table_name: r.get(1)?,
            row_key: r.get(2)?,
            row_json: r.get(3)?,
            captured_at: r.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn restore_hana_baseline_master_snapshot(
    conn: &Connection,
    sandbox_id: &str,
) -> ErpResult<usize> {
    let rows = read_hana_baseline_snapshot(conn, sandbox_id, None)?;
    let mut restored = 0usize;

    if sqlite_table_exists(conn, "master_entities")? {
        conn.execute("DELETE FROM master_entities", [])?;
        let mut ins = conn.prepare(
            "INSERT INTO master_entities \
             (entity_kind, id, company, code, name, status, parent_id, payload_json, \
              search_text, version, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        for row in rows.iter().filter(|r| r.table_name == "master_entities") {
            let v: Value = serde_json::from_str(&row.row_json)?;
            ins.execute(params![
                v.get("entity_kind").and_then(Value::as_str).unwrap_or(""),
                v.get("id").and_then(Value::as_str).unwrap_or(""),
                v.get("company").and_then(Value::as_str).unwrap_or(""),
                v.get("code").and_then(Value::as_str),
                v.get("name").and_then(Value::as_str).unwrap_or(""),
                v.get("status").and_then(Value::as_str).unwrap_or("active"),
                v.get("parent_id").and_then(Value::as_str),
                v.get("payload_json").and_then(Value::as_str).unwrap_or("{}"),
                v.get("search_text").and_then(Value::as_str).unwrap_or(""),
                v.get("version").and_then(Value::as_i64).unwrap_or(1),
                v.get("created_at").and_then(Value::as_str).unwrap_or(""),
                v.get("updated_at").and_then(Value::as_str).unwrap_or(""),
            ])?;
            restored += 1;
        }
    }

    if sqlite_table_exists(conn, "master_accounts")? {
        conn.execute("DELETE FROM master_accounts", [])?;
        let mut ins = conn.prepare(
            "INSERT INTO master_accounts \
             (code, company, name, account_type, parent_code, role, tax_line_hint, \
              is_control, is_active, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for row in rows.iter().filter(|r| r.table_name == "master_accounts") {
            let v: Value = serde_json::from_str(&row.row_json)?;
            ins.execute(params![
                v.get("code").and_then(Value::as_str).unwrap_or(""),
                v.get("company").and_then(Value::as_str).unwrap_or(""),
                v.get("name").and_then(Value::as_str).unwrap_or(""),
                v.get("account_type").and_then(Value::as_str).unwrap_or("asset"),
                v.get("parent_code").and_then(Value::as_str),
                v.get("role").and_then(Value::as_str),
                v.get("tax_line_hint").and_then(Value::as_str),
                v.get("is_control").and_then(Value::as_i64).unwrap_or(0),
                v.get("is_active").and_then(Value::as_i64).unwrap_or(1),
                v.get("updated_at").and_then(Value::as_str).unwrap_or(""),
            ])?;
            restored += 1;
        }
    }

    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_to_minor_units_respects_iso_currency_precision() {
        assert_eq!(
            decimal_to_minor_units(Decimal::new(12_345, 2), "USD"),
            12_345
        );
        // Zero-decimal JPY must NEVER multiply by 100.
        assert_eq!(decimal_to_minor_units(Decimal::from(617_000), "JPY"), 617_000);
        // Three-decimal KWD / BHD scales by 1000.
        assert_eq!(
            decimal_to_minor_units(Decimal::new(12_345, 3), "KWD"),
            12_345
        );
        // Unknown currency falls back to 2 dp.
        assert_eq!(
            decimal_to_minor_units(Decimal::new(500, 2), "???"),
            500
        );
    }
}
