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
    CompanyCode, Currency, ErpResult, EventEnvelope, EventId, JournalEntry, PlantId,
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
            });
        }
    }

    out
}

pub(crate) fn extract_document_projections(ev: &EventEnvelope) -> Vec<DocumentProjection> {
    let et = ev.event_type.as_str();
    let p = &ev.payload;
    let company = ev.company.as_str().to_string();

    match et {
        // ---- Purchase Orders ----
        "po.drafted" | "books.po_created" => {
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
        "books.po_received" => {
            let mut out = Vec::new();
            let receipt_id = get_str(p, &["receipt_id", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(p, &["total_cost", "total_amount", "amount"]);
            out.push(DocumentProjection::Upsert {
                doc_id: receipt_id,
                doc_kind: "receipt".to_string(),
                company: company.clone(),
                party_id: get_str(p, &["vendor_id"]).map(ToOwned::to_owned),
                status: Some("received".to_string()),
                doc_date: get_str(p, &["date", "received_date"]).map(ToOwned::to_owned),
                due_date: None,
                total,
                balance: Some(Decimal::ZERO),
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            });
            if let Some(po_id) = get_str(p, &["po_id"]) {
                out.push(DocumentProjection::Upsert {
                    doc_id: po_id.to_string(),
                    doc_kind: "po".to_string(),
                    company,
                    party_id: None,
                    status: Some(
                        get_str(p, &["po_status"])
                            .unwrap_or("received")
                            .to_string(),
                    ),
                    doc_date: None,
                    due_date: None,
                    total: None,
                    balance: None,
                    currency: None,
                    payload: p.clone(),
                    replace_payload: false,
                });
            }
            out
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
        "books.estimate_created" | "books.future_quote_recorded" | "quote.created"
        | "rfq.created" => {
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
                doc_date: get_str(p, &["date", "created_date"]).map(ToOwned::to_owned),
                due_date: get_str(p, &["valid_until", "due_date"]).map(ToOwned::to_owned),
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "books.estimate_converted" | "quote.accepted" | "quote.converted" | "quote.expired"
        | "rfq.awarded" | "rfq.closed" => {
            let status = match et {
                "books.estimate_converted" | "quote.converted" => "converted",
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
            let total = get_decimal(p, &["grand_total", "total", "amount", "functional_grand_total"]);
            let doc_date = get_str(p, &["date", "issue_date", "posting_date"])
                .map(ToOwned::to_owned)
                .or_else(|| Some(ev.occurred_at.date_naive().to_string()));
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "invoice".to_string(),
                company,
                party_id: get_str(p, &["customer_id", "counterparty_id", "party_id"])
                    .map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or("open").to_string()),
                doc_date,
                due_date: get_str(p, &["due_date"]).map(ToOwned::to_owned),
                total,
                balance: total,
                currency: get_str(p, &["currency"]).map(ToOwned::to_owned),
                payload: p.clone(),
                replace_payload: true,
            }]
        }
        "ar.receipt_posted" | "ar.credit_note_applied" => {
            let doc_id = get_str(p, &["invoice_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let amount = get_decimal(p, &["amount", "applied_amount", "credit_amount"])
                .unwrap_or(Decimal::ZERO);
            let settled_status = if et == "ar.credit_note_applied" {
                "credited".to_string()
            } else {
                "paid".to_string()
            };
            vec![DocumentProjection::ApplyPayment {
                doc_id,
                amount,
                settled_status,
            }]
        }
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
            let total = get_decimal(p, &["amount", "grand_total", "total", "functional_grand_total"]);
            let doc_date = get_str(p, &["date", "issue_date", "posting_date"])
                .map(ToOwned::to_owned)
                .or_else(|| Some(ev.occurred_at.date_naive().to_string()));
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "vendor_bill".to_string(),
                company,
                party_id: get_str(p, &["vendor_id", "counterparty_id", "party_id"])
                    .map(ToOwned::to_owned),
                status: Some(get_str(p, &["status"]).unwrap_or("open").to_string()),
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
        "ap.payment_posted" | "ap.credit_note_applied" => {
            let doc_id = get_str(p, &["invoice_id", "bill_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let amount = get_decimal(p, &["amount", "applied_amount", "credit_amount"])
                .unwrap_or(Decimal::ZERO);
            let settled_status = if et == "ap.credit_note_applied" {
                "credited".to_string()
            } else {
                "paid".to_string()
            };
            vec![DocumentProjection::ApplyPayment {
                doc_id,
                amount,
                settled_status,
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
        "wo.created" | "books.build_recorded" => {
            let inner = p.get("order").unwrap_or(p);
            let doc_id = get_str(inner, &["id", "work_order_id", "build_id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(inner, &["total_cost", "planned_cost", "total_value"]);
            let default_status = if et == "books.build_recorded" {
                "completed"
            } else {
                "created"
            };
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "work_order".to_string(),
                company,
                party_id: get_str(inner, &["part_id", "assembly_part_id"]).map(ToOwned::to_owned),
                status: Some(
                    get_str(inner, &["status"])
                        .unwrap_or(default_status)
                        .to_string(),
                ),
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
        "wo.released" | "wo.kitted" | "wo.operation_confirmed" | "wo.completed" | "wo.closed"
        | "wo.cancelled" => {
            let status = match et {
                "wo.released" => "released",
                "wo.kitted" => "kitted",
                "wo.operation_confirmed" => "in_progress",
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
        "check.issued" | "books.check_issued" => {
            let doc_id = get_str(p, &["check_id", "check_num", "id"])
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let total = get_decimal(p, &["amount", "total"]);
            vec![DocumentProjection::Upsert {
                doc_id,
                doc_kind: "check".to_string(),
                company,
                party_id: get_str(p, &["payee_id", "vendor_id", "payee"]).map(ToOwned::to_owned),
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

    // 4. Unified Documents
    for doc_proj in extract_document_projections(ev) {
        apply_document_in_tx(tx, doc_proj, seq)?;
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
         (key_hash, company, plant, sloc, part_id, revision, lot_id, serial_no, bucket, wbs, qty_str, value_str, currency, updated_seq) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
         ON CONFLICT(key_hash) DO UPDATE SET \
            qty_str = excluded.qty_str, \
            value_str = excluded.value_str, \
            currency = excluded.currency, \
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
            seq as i64,
        ],
    )?;

    Ok(())
}

fn apply_document_in_tx(
    tx: &Connection,
    proj: DocumentProjection,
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
                     FROM proj_documents WHERE doc_id = ?1",
                    params![doc_id],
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

            tx.execute(
                "INSERT INTO proj_documents \
                 (doc_id, doc_kind, company, party_id, status, doc_date, due_date, total_str, balance_str, currency, payload_json, updated_seq) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                 ON CONFLICT(doc_id) DO UPDATE SET \
                    doc_kind = excluded.doc_kind, \
                    company = excluded.company, \
                    party_id = excluded.party_id, \
                    status = excluded.status, \
                    doc_date = excluded.doc_date, \
                    due_date = excluded.due_date, \
                    total_str = excluded.total_str, \
                    balance_str = excluded.balance_str, \
                    currency = excluded.currency, \
                    payload_json = excluded.payload_json, \
                    updated_seq = excluded.updated_seq",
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
        }
        DocumentProjection::ApplyPayment {
            doc_id,
            amount,
            settled_status,
        } => {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT balance_str FROM proj_documents WHERE doc_id = ?1",
                    params![doc_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(ebal) = existing {
                let (new_bal_str, remaining) = sub_decimal_str(&ebal, amount);
                let next_status = if remaining <= Decimal::ZERO {
                    settled_status
                } else {
                    "partially_paid".to_string()
                };
                tx.execute(
                    "UPDATE proj_documents SET balance_str = ?1, status = ?2, updated_seq = ?3 WHERE doc_id = ?4",
                    params![new_bal_str, next_status, seq as i64, doc_id],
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
         DELETE FROM proj_proposals;",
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
         qty_str, value_str, currency, updated_seq FROM proj_stock_positions WHERE company = ?",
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
            updated_seq: r.get::<_, i64>(13)? as u64,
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
