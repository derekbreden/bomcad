//! Read-only real-world ledger reconciliation engine for `homesodamachine/hardware/ledger/`.
//!
//! Strictly read-only on `hsm_root`: parses `materials.json`, `stock.json`, `purchases.export.json`,
//! `labor.md`, `machine-time.md`, `fitted.json` (and optional `bom.md` / `purchases.figures.json`),
//! ingests normalized domain events into an isolated [`JsonlSqliteStore`] under a caller-supplied
//! `store_dir`, and verifies BOM integrity, exact-cent spend reconciliation, stock & fitted
//! referential integrity, and labor/machine-time totals.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventStore, JsonlSqliteStore, Money,
    PlantId,
};

// ============================================================================
// Public Reconciliation Report
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HsmReconciliationReport {
    pub hsm_root: String,
    pub store_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<String>,

    // Materials & BOM
    pub parts_total: usize,
    pub parts_by_kind: BTreeMap<String, usize>,
    pub bom_roots: usize,
    pub bom_assemblies: usize,
    pub bom_edges: usize,
    pub bom_max_depth: usize,
    pub bom_is_acyclic: bool,
    pub bom_md_line_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_md_unit_cost: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_md_declared_total: Option<Money>,

    // Purchases & Spend Reconciliation
    pub vendors_total: usize,
    pub orders_total: usize,
    pub purchase_lines_total: usize,
    pub purchase_lines_contributing: usize,
    pub purchase_lines_excluded: usize,
    pub payment_events_total: usize,
    pub allocations_total: usize,
    pub csv_purchase_rows_verified: Option<usize>,
    pub purchase_spend_computed: Money,
    pub purchase_spend_summary_declared: Money,
    pub purchase_spend_delta: Money,
    pub spend_by_fulfillment: BTreeMap<String, Money>,
    pub spend_by_purpose: BTreeMap<String, Money>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub purchase_spend_computed_by_currency: BTreeMap<String, Money>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub purchase_spend_summary_declared_by_currency: BTreeMap<String, Money>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub purchase_spend_delta_by_currency: BTreeMap<String, Money>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub spend_by_fulfillment_and_currency: BTreeMap<String, BTreeMap<String, Money>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub spend_by_purpose_and_currency: BTreeMap<String, BTreeMap<String, Money>>,

    // Stock
    pub stock_resources_total: usize,
    pub stock_events_total: usize,
    pub stock_with_reported_baseline: usize,
    pub stock_with_deductions: usize,
    pub stock_with_unknown_balance: usize,

    // Labor & Machine Time
    pub labor_sections: usize,
    pub labor_operations: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub labor_total_minutes: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labor_declared_minutes: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labor_rate_per_hour: Option<Money>,

    pub machine_time_sections: usize,
    pub machine_time_operations: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_time_row_sum_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_time_declared_minutes: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_turnaround_hours: Option<Decimal>,

    // Physical Fit / Clearance Coupons
    pub fitted_checks_total: usize,
    pub fitted_unique_materials: usize,

    // Event Store Ingestion & Health
    pub events_ingested: u64,
    pub source_validation_warnings: usize,
    pub discrepancies: Vec<String>,
}

impl HsmReconciliationReport {
    /// Returns `true` when BOM is acyclic, spend reconciles to the exact minor unit across every
    /// currency, and zero discrepancies exist.
    pub fn is_clean(&self) -> bool {
        self.discrepancies.is_empty()
            && self.purchase_spend_delta.is_zero()
            && self
                .purchase_spend_delta_by_currency
                .values()
                .all(|m| m.is_zero())
            && self.bom_is_acyclic
    }
}

// ============================================================================
// Raw File Schemas (Read-Only Parsers)
// ============================================================================

fn deserialize_opt_decimal<'de, D>(deserializer: D) -> Result<Option<Decimal>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    match opt {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => Decimal::from_str(&n.to_string())
            .map(Some)
            .map_err(serde::de::Error::custom),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Decimal::from_str(trimmed)
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
        }
        Some(other) => Err(serde::de::Error::custom(format!(
            "expected number or string for decimal, got {other}"
        ))),
    }
}

fn deserialize_decimal<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_opt_decimal(deserializer)?
        .ok_or_else(|| serde::de::Error::custom("missing required decimal value"))
}

#[derive(Debug, Deserialize)]
struct MaterialsFile {
    #[allow(dead_code)]
    schema: u32,
    #[serde(default)]
    roots: Vec<String>,
    #[serde(default)]
    cost_root: Option<String>,
    materials: Vec<RawMaterial>,
}

#[derive(Debug, Deserialize)]
struct RawMaterial {
    id: String,
    description: String,
    #[serde(default, rename = "shortName")]
    short_name: Option<String>,
    kind: String,
    #[serde(default)]
    manufacturer_number: Option<String>,
    #[serde(default)]
    bom: Option<RawBom>,
}

#[derive(Debug, Deserialize)]
struct RawBom {
    #[serde(default)]
    items: Vec<RawBomItem>,
}

#[derive(Debug, Deserialize)]
struct RawBomItem {
    material: String,
    #[serde(deserialize_with = "deserialize_decimal")]
    quantity: Decimal,
    unit: String,
}

#[derive(Debug, Deserialize)]
struct StockFile {
    #[allow(dead_code)]
    schema: u32,
    #[serde(default)]
    opening: Option<StockOpening>,
    #[serde(default)]
    resources: Vec<RawStockResource>,
    #[serde(default)]
    events: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct StockOpening {
    #[serde(default, rename = "asOf")]
    as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawStockResource {
    id: String,
    name: String,
    unit: String,
    #[serde(default)]
    materials: Vec<String>,
    #[serde(default)]
    purchases: Vec<RawStockPurchaseRef>,
    #[serde(default, rename = "match")]
    asin_match: Option<RawStockMatch>,
    #[serde(default)]
    planning: Option<RawStockPlanning>,
    #[serde(default)]
    reported: Option<RawStockReported>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal")]
    deducted: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal")]
    reserved: Option<Decimal>,
    #[serde(default, rename = "balanceUnknown")]
    balance_unknown: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct RawStockMatch {
    #[serde(default)]
    asin: Option<String>,
    #[serde(default)]
    asins: Vec<String>,
    #[serde(default, rename = "packSize", deserialize_with = "deserialize_opt_decimal")]
    pack_size: Option<Decimal>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    overrides: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawStockPlanning {
    #[serde(default)]
    root: Option<String>,
    #[serde(default, rename = "perUnit", deserialize_with = "deserialize_opt_decimal")]
    per_unit: Option<Decimal>,
    #[serde(default, rename = "materialAllowance", deserialize_with = "deserialize_opt_decimal")]
    material_allowance: Option<Decimal>,
    #[serde(default)]
    reusable: bool,
}

#[derive(Debug, Deserialize)]
struct RawStockPurchaseRef {
    id: String,
    #[serde(default, rename = "packSize", deserialize_with = "deserialize_opt_decimal")]
    pack_size: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal")]
    quantity: Option<Decimal>,
}

#[derive(Debug, Deserialize)]
struct RawStockReported {
    #[serde(rename = "onHand", deserialize_with = "deserialize_decimal")]
    on_hand: Decimal,
    #[serde(default, rename = "asOf")]
    as_of: Option<String>,
    #[serde(default)]
    through: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FittedFile {
    #[allow(dead_code)]
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    fitted: Vec<RawFittedEntry>,
}

#[derive(Debug, Deserialize)]
struct RawFittedEntry {
    material: String,
    date: String,
    said: String,
    tried: String,
    #[serde(default)]
    record: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PurchasesExportFile {
    #[allow(dead_code)]
    schema_version: u32,
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    currency_scales: BTreeMap<String, u32>,
    #[serde(default)]
    orders: Vec<RawOrder>,
    #[serde(default)]
    purchases: Vec<RawPurchase>,
    #[serde(default)]
    events: Vec<RawPaymentEvent>,
    #[serde(default)]
    allocations: Vec<RawAllocation>,
    summary: RawPurchaseSummary,
    validation: RawValidation,
}

#[derive(Debug, Deserialize)]
struct RawOrder {
    order_id: String,
    vendor: String,
    reference: String,
    #[serde(default)]
    order_date: Option<serde_json::Value>,
    #[serde(default)]
    purchase_ids: Vec<String>,
    #[serde(default)]
    allocation_status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPurchase {
    purchase_id: String,
    #[serde(default)]
    ledger_purchase_id: Option<String>,
    vendor: String,
    description: String,
    section: String,
    purpose: String,
    stream: String,
    record_role: String,
    fulfillment: String,
    contributes: bool,
    currency: String,
    #[serde(default)]
    amount_minor: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal")]
    quantity: Option<Decimal>,
    #[serde(default)]
    order_ids: Vec<String>,
    #[serde(default)]
    delivery_date: Option<serde_json::Value>,
    #[serde(default)]
    receipt_date: Option<serde_json::Value>,
    #[serde(default)]
    order_date: Option<serde_json::Value>,
    #[serde(default)]
    row_date: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawPaymentEvent {
    event_id: String,
    event_type: String,
    vendor: String,
    currency: String,
    #[serde(default)]
    amount_minor: Option<i64>,
    #[serde(default)]
    confirmation: Option<String>,
    #[serde(default)]
    event_date: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawAllocation {
    allocation_id: String,
    event_id: String,
    order_id: String,
    #[serde(default)]
    purchase_id: Option<String>,
    currency: String,
    amount_minor: i64,
}

#[derive(Debug, Deserialize)]
struct RawPurchaseSummary {
    fulfillment: RawFulfillmentSummary,
    procurement: RawProcurementSummary,
}

#[derive(Debug, Deserialize)]
struct RawFulfillmentSummary {
    #[serde(default)]
    by_status: Vec<RawFulfillmentBucket>,
}

#[derive(Debug, Deserialize)]
struct RawFulfillmentBucket {
    fulfillment: String,
    currency: String,
    amount_minor: i64,
}

#[derive(Debug, Deserialize)]
struct RawProcurementSummary {
    #[serde(default)]
    totals: Vec<RawProcurementTotal>,
    #[serde(default)]
    purpose_totals: Vec<RawPurposeTotal>,
    #[serde(default)]
    monthly: Vec<RawMonthlyTotal>,
    #[serde(default)]
    undated_unallocated: Vec<RawUndatedTotal>,
}

#[derive(Debug, Deserialize)]
struct RawProcurementTotal {
    currency: String,
    total_minor: i64,
}

#[derive(Debug, Deserialize)]
struct RawPurposeTotal {
    purpose: String,
    currency: String,
    amount_minor: i64,
}

#[derive(Debug, Deserialize)]
struct RawMonthlyTotal {
    #[allow(dead_code)]
    month: String,
    currency: String,
    total_minor: i64,
}

#[derive(Debug, Deserialize)]
struct RawUndatedTotal {
    currency: String,
    total_minor: i64,
}

#[derive(Debug, Deserialize)]
struct RawValidation {
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    warnings: Vec<String>,
}

// ============================================================================
// Helpers: Read-Only Guard, Date & Markdown Parsing
// ============================================================================

fn resolve_path_safely(path: &Path) -> ErpResult<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    // Walk component-by-component, resolving symlinks on every existing prefix before handling
    // `..` and collapsing lexical `..`/`.` on non-existent tails.
    let mut cur = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::Prefix(p) => cur.push(p.as_os_str()),
            std::path::Component::RootDir => cur.push(comp.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if cur.exists() {
                    cur = fs::canonicalize(&cur)?;
                }
                cur.pop();
            }
            std::path::Component::Normal(seg) => {
                cur.push(seg);
                if cur.exists() {
                    cur = fs::canonicalize(&cur)?;
                }
            }
        }
    }

    if cur.exists() {
        cur = fs::canonicalize(&cur)?;
    }
    Ok(cur)
}

fn ensure_store_outside_hsm_root(hsm_root: &Path, store_dir: &Path) -> ErpResult<()> {
    let canonical_hsm = fs::canonicalize(hsm_root).map_err(|e| {
        ErpError::Io(std::io::Error::new(
            e.kind(),
            format!("cannot read hsm_root '{}': {e}", hsm_root.display()),
        ))
    })?;

    let resolved_store = resolve_path_safely(store_dir)?;

    if resolved_store.starts_with(&canonical_hsm) {
        return Err(ErpError::Validation(format!(
            "refusing to create JsonlSqliteStore inside read-only hsm_root: store_dir='{}', hsm_root='{}'",
            resolved_store.display(),
            canonical_hsm.display()
        )));
    }
    Ok(())
}

fn precision_day_str(val: Option<&serde_json::Value>) -> Option<String> {
    let v = val?;
    let raw = match v {
        serde_json::Value::String(s) => s.as_str(),
        serde_json::Value::Object(map) => {
            if map.get("precision").and_then(|p| p.as_str()) == Some("day") {
                map.get("value").and_then(|x| x.as_str())?
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let prefix = raw.get(..10)?;
    if NaiveDate::parse_from_str(prefix, "%Y-%m-%d").is_ok() {
        Some(prefix.to_string())
    } else {
        None
    }
}

fn purchase_effective_day(p: &RawPurchase) -> String {
    precision_day_str(p.delivery_date.as_ref())
        .or_else(|| precision_day_str(p.receipt_date.as_ref()))
        .or_else(|| precision_day_str(p.order_date.as_ref()))
        .or_else(|| precision_day_str(p.row_date.as_ref()))
        .unwrap_or_default()
}

fn parse_asins_from_purchases_md(content: &str) -> BTreeMap<String, Vec<String>> {
    let re_pur = Regex::new(r"<!--purchase:(pur-[A-Za-z0-9_-]+)-->").expect("valid regex");
    let re_asin = Regex::new(r"\bB0[A-Z0-9]{8}\b").expect("valid regex");
    let mut by_asin: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for line in content.lines() {
        let Some(caps) = re_pur.captures(line) else {
            continue;
        };
        let pid = caps[1].to_string();
        let trimmed = line.trim().trim_matches('|');
        let cells: Vec<&str> = trimmed.split('|').collect();
        if cells.len() == 8 {
            let mut seen = BTreeSet::new();
            for m in re_asin.find_iter(cells[1]) {
                let asin = m.as_str().to_string();
                if seen.insert(asin.clone()) {
                    by_asin.entry(asin).or_default().push(pid.clone());
                }
            }
        }
    }
    by_asin
}

fn parse_asins_from_purchases_export(purchases: &[RawPurchase]) -> BTreeMap<String, Vec<String>> {
    let re_asin = Regex::new(r"\bB0[A-Z0-9]{8}\b").expect("valid regex");
    let mut by_asin: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in purchases {
        let mut seen = BTreeSet::new();
        for m in re_asin.find_iter(&p.description) {
            let asin = m.as_str().to_string();
            if seen.insert(asin.clone()) {
                by_asin.entry(asin).or_default().push(p.purchase_id.clone());
            }
        }
    }
    by_asin
}

fn parse_override_decimal(v: &serde_json::Value) -> Option<Decimal> {
    match v {
        serde_json::Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        serde_json::Value::String(s) => Decimal::from_str(s.trim()).ok(),
        serde_json::Value::Object(map) => map
            .get("quantity")
            .or_else(|| map.get("qty"))
            .and_then(parse_override_decimal),
        _ => None,
    }
}

fn parse_flexible_date(val: Option<&serde_json::Value>, fallback: DateTime<Utc>) -> DateTime<Utc> {
    let Some(v) = val else {
        return fallback;
    };
    let s_opt = match v {
        serde_json::Value::String(s) => Some(s.as_str()),
        serde_json::Value::Object(map) => map.get("value").and_then(|x| x.as_str()),
        _ => None,
    };
    let Some(raw) = s_opt else {
        return fallback;
    };
    if let Ok(d) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Utc
            .with_ymd_and_hms(d.year_ce().1 as i32, d.month(), d.day(), 12, 0, 0)
            .single()
            .unwrap_or(fallback);
    }
    if raw.len() == 7 {
        let with_day = format!("{raw}-01");
        if let Ok(d) = NaiveDate::parse_from_str(&with_day, "%Y-%m-%d") {
            return Utc
                .with_ymd_and_hms(d.year_ce().1 as i32, d.month(), d.day(), 12, 0, 0)
                .single()
                .unwrap_or(fallback);
        }
    }
    fallback
}

use chrono::Datelike;

fn checked_add_minor(acc: &mut i64, delta: i64, context: &str) -> ErpResult<()> {
    *acc = acc.checked_add(delta).ok_or_else(|| {
        ErpError::Validation(format!(
            "monetary minor-unit overflow while accumulating {context}: {acc} + {delta}"
        ))
    })?;
    Ok(())
}

fn checked_dec_add(a: Decimal, b: Decimal, context: &str) -> ErpResult<Decimal> {
    a.checked_add(b).ok_or_else(|| {
        ErpError::Validation(format!(
            "numeric overflow adding {context}: {a} + {b}"
        ))
    })
}

fn checked_dec_sub(a: Decimal, b: Decimal, context: &str) -> ErpResult<Decimal> {
    a.checked_sub(b).ok_or_else(|| {
        ErpError::Validation(format!(
            "numeric overflow subtracting {context}: {a} - {b}"
        ))
    })
}

fn checked_dec_mul(a: Decimal, b: Decimal, context: &str) -> ErpResult<Decimal> {
    a.checked_mul(b).ok_or_else(|| {
        ErpError::Validation(format!(
            "numeric overflow multiplying {context}: {a} * {b}"
        ))
    })
}

fn money_from_minor(minor: i64, currency_str: &str, scales: &BTreeMap<String, u32>) -> ErpResult<Money> {
    let ccy = Currency::new(currency_str)?;
    let scale = scales
        .get(ccy.as_str())
        .copied()
        .unwrap_or_else(|| ccy.minor_units());
    if scale > 28 {
        return Err(ErpError::Validation(format!(
            "currency '{}' scale {} exceeds maximum Decimal scale (28)",
            ccy.as_str(),
            scale
        )));
    }
    let dec = Decimal::try_new(minor, scale).map_err(|e| {
        ErpError::Validation(format!(
            "invalid minor amount {minor} with scale {scale} for currency '{}': {e}",
            ccy.as_str()
        ))
    })?;
    Ok(Money::new(dec, ccy))
}

fn parse_json_decimal(v: &serde_json::Value) -> Option<Decimal> {
    match v {
        serde_json::Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        serde_json::Value::String(s) => Decimal::from_str(s.trim()).ok(),
        _ => None,
    }
}

fn parse_dollar_money(raw: &str) -> Option<Money> {
    let cleaned = raw
        .trim()
        .trim_start_matches('$')
        .replace(',', "");
    let dec = Decimal::from_str(&cleaned).ok()?;
    Some(Money::new(dec, Currency::USD).rounded())
}

fn parse_hm_to_minutes(s: &str) -> Option<Decimal> {
    let trimmed = s.trim();
    let re_hm = Regex::new(r"^(?:[~≈]\s*)?(?:(\d+)\s*h(?:\s*(\d+)\s*m)?|(\d+)\s*m)$").ok()?;
    if let Some(caps) = re_hm.captures(trimmed) {
        let h = caps
            .get(1)
            .and_then(|m| m.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        let m = caps
            .get(2)
            .or_else(|| caps.get(3))
            .and_then(|m| m.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        let total = h.checked_mul(60)?.checked_add(m)?;
        return Some(Decimal::from(total));
    }
    let re_dec_h = Regex::new(r"^(?:[~≈]\s*)?(\d+\.\d+)\s*h$").ok()?;
    if let Some(caps) = re_dec_h.captures(trimmed) {
        let hours = Decimal::from_str(&caps[1]).ok()?;
        return hours.checked_mul(Decimal::from(60)).map(|d| d.normalize());
    }
    None
}

struct ParsedLaborOp {
    section: String,
    operation: String,
    minutes: Decimal,
    parts: Vec<String>,
}

struct ParsedLabor {
    sections: usize,
    operations: Vec<ParsedLaborOp>,
    total_minutes: Decimal,
    declared_total_minutes: Option<Decimal>,
    rate_per_hour: Option<Money>,
    discrepancies: Vec<String>,
}

fn parse_labor_md(content: &str, known_materials: &BTreeSet<String>) -> ErpResult<ParsedLabor> {
    let re_sec = Regex::new(r"^##\s+(\d+\.\s+.+)$").unwrap();
    let re_bracket_num = Regex::new(r"\[([0-9]+(?:\.[0-9]+)?)\]").unwrap();
    let re_leading_num = Regex::new(r"^([0-9]+(?:\.[0-9]+)?)").unwrap();
    let re_parts = Regex::new(r"<!--parts\s+([^>]+)-->").unwrap();
    let re_rate = Regex::new(r"\[\$([0-9,]+(?:\.[0-9]+)?)\]\(LABOR_RATE\)").unwrap();
    let re_total_hm = Regex::new(r"\[([^\]]+)\]\(LAB_HM\)").unwrap();

    let rate_per_hour = re_rate
        .captures(content)
        .and_then(|c| c.get(1))
        .and_then(|m| parse_dollar_money(m.as_str()));

    let mut current_section: Option<String> = None;
    let mut in_totals = false;
    let mut section_count = 0usize;
    let mut section_sum = Decimal::ZERO;
    let mut operations = Vec::new();
    let mut declared_total_minutes = None;
    let mut discrepancies = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(caps) = re_sec.captures(trimmed) {
            current_section = Some(caps[1].trim().to_string());
            in_totals = false;
            section_count += 1;
            section_sum = Decimal::ZERO;
            continue;
        }
        if trimmed.starts_with("## Totals") {
            current_section = None;
            in_totals = true;
            continue;
        }
        if trimmed.starts_with("## ") {
            current_section = None;
            in_totals = false;
            continue;
        }

        if in_totals && trimmed.starts_with("|") && trimmed.contains("(LAB_HM)") {
            if let Some(caps) = re_total_hm.captures(trimmed) {
                match parse_hm_to_minutes(&caps[1]) {
                    Some(mins) => declared_total_minutes = Some(mins),
                    None => discrepancies.push(format!(
                        "labor.md failed to parse declared total [{}](LAB_HM)",
                        &caps[1]
                    )),
                }
            } else {
                discrepancies.push(format!(
                    "labor.md Totals row references (LAB_HM) without parseable [...](LAB_HM) token: {trimmed}"
                ));
            }
            continue;
        }

        if let Some(ref sec) = current_section {
            if !trimmed.starts_with('|') || trimmed.starts_with("|---") || trimmed.starts_with("| Operation") {
                continue;
            }
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim())
                .collect();
            if cells.len() < 2 {
                continue;
            }
            let first = cells[0];
            let last = cells[cells.len() - 1];

            if first.starts_with("**") || last.starts_with("**[") {
                match re_bracket_num
                    .captures(last)
                    .and_then(|c| Decimal::from_str(&c[1]).ok())
                {
                    Some(declared) => {
                        let diff = checked_dec_sub(
                            section_sum,
                            declared,
                            &format!("labor.md section '{sec}' subtotal diff"),
                        )?;
                        if diff.abs() > Decimal::ZERO {
                            discrepancies.push(format!(
                                "labor.md section '{sec}': row sum ({section_sum}) != declared subtotal ({declared})"
                            ));
                        }
                    }
                    None => {
                        discrepancies.push(format!(
                            "labor.md section '{sec}': failed to parse bold subtotal cell '{last}'"
                        ));
                    }
                }
                continue;
            }

            if let Some(caps) = re_leading_num.captures(last) {
                match Decimal::from_str(&caps[1]) {
                    Ok(mins) => {
                        section_sum = checked_dec_add(
                            section_sum,
                            mins,
                            &format!("labor.md section '{sec}' minutes"),
                        )?;
                        let mut parts = Vec::new();
                        for pc in re_parts.captures_iter(last) {
                            for tok in pc[1].split_whitespace() {
                                let pid = tok.split(':').next().unwrap_or("").trim();
                                if !pid.is_empty() {
                                    if !known_materials.contains(pid) {
                                        discrepancies.push(format!(
                                            "labor.md section '{sec}' references unknown material '{pid}'"
                                        ));
                                    }
                                    parts.push(pid.to_string());
                                }
                            }
                        }
                        operations.push(ParsedLaborOp {
                            section: sec.clone(),
                            operation: first.to_string(),
                            minutes: mins,
                            parts,
                        });
                    }
                    Err(e) => discrepancies.push(format!(
                        "labor.md section '{sec}' failed to parse minutes '{}': {e}",
                        &caps[1]
                    )),
                }
            }
        }
    }

    let mut total_minutes = Decimal::ZERO;
    for op in &operations {
        total_minutes = checked_dec_add(total_minutes, op.minutes, "labor.md total minutes")?;
    }
    if let Some(decl) = declared_total_minutes {
        let diff = checked_dec_sub(total_minutes, decl, "labor.md total diff")?;
        if diff.abs() > Decimal::ZERO {
            discrepancies.push(format!(
                "labor.md total minutes ({total_minutes}) != declared Totals ({decl})"
            ));
        }
    }

    Ok(ParsedLabor {
        sections: section_count,
        operations,
        total_minutes: total_minutes.normalize(),
        declared_total_minutes,
        rate_per_hour,
        discrepancies,
    })
}

struct ParsedMachineOp {
    section: String,
    process: String,
    hours: Decimal,
}

struct ParsedMachineTime {
    sections: usize,
    operations: Vec<ParsedMachineOp>,
    row_sum_hours: Decimal,
    declared_hours: Decimal,
    turnaround_hours: Option<Decimal>,
    discrepancies: Vec<String>,
}

fn parse_machine_time_md(content: &str) -> ErpResult<ParsedMachineTime> {
    let re_sec = Regex::new(r"^##\s+(\d+\.\s+.+)$").unwrap();
    let re_bracket_num = Regex::new(r"\[([0-9]+(?:\.[0-9]+)?)\]").unwrap();
    let re_leading_num = Regex::new(r"^([0-9]+(?:\.[0-9]+)?)").unwrap();
    let re_turn = Regex::new(r"\[([0-9]+(?:\.[0-9]+)?)\]\(MT_H_TURN\)").unwrap();

    let turnaround_hours = re_turn
        .captures(content)
        .and_then(|c| Decimal::from_str(&c[1]).ok());

    let mut current_section: Option<String> = None;
    let mut section_count = 0usize;
    let mut section_row_sum = Decimal::ZERO;
    let mut section_row_count = 0usize;
    let mut declared_total_hours = Decimal::ZERO;
    let mut operations = Vec::new();
    let mut discrepancies = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(caps) = re_sec.captures(trimmed) {
            current_section = Some(caps[1].trim().to_string());
            section_count += 1;
            section_row_sum = Decimal::ZERO;
            section_row_count = 0;
            continue;
        }
        if trimmed.starts_with("## ") {
            current_section = None;
            continue;
        }
        if let Some(ref sec) = current_section {
            if !trimmed.starts_with('|')
                || trimmed.starts_with("|---")
                || trimmed.starts_with("| Group")
                || trimmed.starts_with("| Process")
            {
                continue;
            }
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim())
                .collect();
            if cells.len() < 2 {
                continue;
            }
            let first = cells[0];
            let last = cells[cells.len() - 1];

            if first.starts_with("**") || last.starts_with("**[") {
                match re_bracket_num
                    .captures(last)
                    .and_then(|c| Decimal::from_str(&c[1]).ok())
                {
                    Some(declared) => {
                        declared_total_hours = checked_dec_add(
                            declared_total_hours,
                            declared,
                            &format!("machine-time.md section '{sec}' declared hours"),
                        )?;
                        // Each displayed row is rounded to 0.1 h, so up to 0.05 * N display drift is expected.
                        let max_rounding_drift = checked_dec_mul(
                            Decimal::new(5, 2),
                            Decimal::from(section_row_count as u64),
                            "machine-time.md rounding drift bound",
                        )?;
                        let diff = checked_dec_sub(
                            section_row_sum,
                            declared,
                            &format!("machine-time.md section '{sec}' subtotal diff"),
                        )?;
                        if diff.abs() > max_rounding_drift {
                            discrepancies.push(format!(
                                "machine-time.md section '{sec}': row sum ({section_row_sum} h) differs from declared ({declared} h) beyond rounding bound ({max_rounding_drift} h)"
                            ));
                        }
                    }
                    None => {
                        discrepancies.push(format!(
                            "machine-time.md section '{sec}': failed to parse bold subtotal cell '{last}'"
                        ));
                    }
                }
                continue;
            }

            let parsed_h = re_bracket_num
                .captures(last)
                .and_then(|c| Decimal::from_str(&c[1]).ok())
                .or_else(|| {
                    re_leading_num
                        .captures(last)
                        .and_then(|c| Decimal::from_str(&c[1]).ok())
                });

            if let Some(h) = parsed_h {
                section_row_sum = checked_dec_add(
                    section_row_sum,
                    h,
                    &format!("machine-time.md section '{sec}' hours"),
                )?;
                section_row_count += 1;
                operations.push(ParsedMachineOp {
                    section: sec.clone(),
                    process: first.to_string(),
                    hours: h,
                });
            }
        }
    }

    let mut row_sum_hours = Decimal::ZERO;
    for op in &operations {
        row_sum_hours = checked_dec_add(row_sum_hours, op.hours, "machine-time.md row sum hours")?;
    }
    if declared_total_hours.is_zero() {
        declared_total_hours = row_sum_hours;
    }

    Ok(ParsedMachineTime {
        sections: section_count,
        operations,
        row_sum_hours: row_sum_hours.normalize(),
        declared_hours: declared_total_hours.normalize(),
        turnaround_hours,
        discrepancies,
    })
}

struct ParsedBomMd {
    priced_rows: usize,
    computed_total: Money,
    declared_total: Option<Money>,
    discrepancies: Vec<String>,
}

fn parse_bom_md(content: &str, known_materials: &BTreeSet<String>) -> ErpResult<ParsedBomMd> {
    let re_sec = Regex::new(r"^##\s+(\d+\.\s+.+)$").unwrap();
    let re_dollar = Regex::new(r"\$([0-9,]+\.\d+)").unwrap();
    let re_parts = Regex::new(r"<!--parts\s+([^>]+)-->").unwrap();
    let re_grand = Regex::new(r"\[\$([0-9,]+\.\d+)\]\(BOM_GRAND\)").unwrap();

    let mut in_section = false;
    let mut priced_rows = 0usize;
    let mut sum = Decimal::ZERO;
    let mut discrepancies = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if re_sec.is_match(trimmed) {
            in_section = true;
            continue;
        }
        if trimmed.starts_with("## ") {
            in_section = false;
            continue;
        }
        if !in_section
            || !trimmed.starts_with('|')
            || trimmed.starts_with("|---")
            || trimmed.starts_with("| Part")
        {
            continue;
        }
        let cells: Vec<&str> = trimmed
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim())
            .collect();
        if cells.len() < 2 || cells[0].starts_with("**") {
            continue;
        }
        let last = cells[cells.len() - 1];
        for pc in re_parts.captures_iter(last) {
            for tok in pc[1].split_whitespace() {
                let pid = tok.split(':').next().unwrap_or("").trim();
                if !pid.is_empty() && !known_materials.contains(pid) {
                    discrepancies.push(format!("bom.md references unknown material '{pid}'"));
                }
            }
        }
        if let Some(caps) = re_dollar.captures(last) {
            if let Some(m) = parse_dollar_money(&caps[1]) {
                sum = checked_dec_add(sum, m.amount, "bom.md priced row total")?;
                priced_rows += 1;
            }
        }
    }

    let declared_total = re_grand
        .captures(content)
        .and_then(|c| parse_dollar_money(&c[1]));
    let computed_total = Money::new(sum, Currency::USD).rounded();

    if let Some(decl) = declared_total {
        if computed_total != decl {
            discrepancies.push(format!(
                "bom.md priced row sum ({computed_total}) != BOM_GRAND ({decl})"
            ));
        }
    }

    Ok(ParsedBomMd {
        priced_rows,
        computed_total,
        declared_total,
        discrepancies,
    })
}

/// Checks BOM graph acyclicity via 3-color DFS and returns `(is_acyclic, max_depth, cycle_descriptions)`.
fn verify_bom_dag(
    adj: &BTreeMap<String, Vec<String>>,
) -> (bool, usize, Vec<String>) {
    // state: 0 = unvisited, 1 = visiting, 2 = visited
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    let mut depth_memo: BTreeMap<&str, usize> = BTreeMap::new();
    let mut cycles = Vec::new();

    fn dfs<'a>(
        node: &'a str,
        adj: &'a BTreeMap<String, Vec<String>>,
        state: &mut BTreeMap<&'a str, u8>,
        depth_memo: &mut BTreeMap<&'a str, usize>,
        cycles: &mut Vec<String>,
    ) -> usize {
        if let Some(&d) = depth_memo.get(node) {
            return d;
        }
        state.insert(node, 1);
        let mut max_child_depth = 0usize;
        if let Some(children) = adj.get(node) {
            for child in children {
                match state.get(child.as_str()).copied().unwrap_or(0) {
                    1 => {
                        cycles.push(format!("BOM cycle detected: {node} -> {child}"));
                    }
                    0 => {
                        let cd = dfs(child.as_str(), adj, state, depth_memo, cycles);
                        max_child_depth = max_child_depth.max(cd + 1);
                    }
                    _ => {
                        let cd = depth_memo.get(child.as_str()).copied().unwrap_or(0);
                        max_child_depth = max_child_depth.max(cd + 1);
                    }
                }
            }
        }
        state.insert(node, 2);
        depth_memo.insert(node, max_child_depth);
        max_child_depth
    }

    let mut max_depth = 0usize;
    for node in adj.keys() {
        let d = dfs(node.as_str(), adj, &mut state, &mut depth_memo, &mut cycles);
        max_depth = max_depth.max(d);
    }

    (cycles.is_empty(), max_depth, cycles)
}

// ============================================================================
// Main Read-Only Reconciliation Engine
// ============================================================================

/// Reads `/hardware/ledger/` under `hsm_root` strictly read-only, ingests normalized domain events
/// into an isolated [`JsonlSqliteStore`] under `store_dir`, and verifies cross-file referential
/// integrity, BOM acyclicity, exact-cent spend totals, stock, labor/machine minutes, and fitted checks.
pub fn reconcile_homesodamachine(
    hsm_root: &Path,
    store_dir: &Path,
) -> ErpResult<HsmReconciliationReport> {
    ensure_store_outside_hsm_root(hsm_root, store_dir)?;

    let ledger_dir = hsm_root.join("hardware").join("ledger");
    if !ledger_dir.is_dir() {
        return Err(ErpError::NotFound(format!(
            "homesodamachine ledger directory not found at '{}'",
            ledger_dir.display()
        )));
    }

    let materials_path = ledger_dir.join("materials.json");
    let stock_path = ledger_dir.join("stock.json");
    let purchases_path = ledger_dir.join("purchases.export.json");
    let labor_path = ledger_dir.join("labor.md");
    let machine_time_path = ledger_dir.join("machine-time.md");
    let fitted_path = ledger_dir.join("fitted.json");
    let bom_md_path = ledger_dir.join("bom.md");
    let purchases_figures_path = ledger_dir.join("purchases.figures.json");

    let materials_file: MaterialsFile = serde_json::from_str(&fs::read_to_string(&materials_path)?)?;
    let stock_file: StockFile = serde_json::from_str(&fs::read_to_string(&stock_path)?)?;
    let purchases_file: PurchasesExportFile =
        serde_json::from_str(&fs::read_to_string(&purchases_path)?)?;
    let labor_md = fs::read_to_string(&labor_path)?;
    let machine_time_md = fs::read_to_string(&machine_time_path)?;
    let fitted_file: FittedFile = serde_json::from_str(&fs::read_to_string(&fitted_path)?)?;

    let mut discrepancies: Vec<String> = Vec::new();
    let company = CompanyCode::new("HSM01");
    let plant = PlantId::new("HSM-SHOP");
    let actor_id = "hsm-reconciler";
    let writer_id = "hsm-reconcile";

    let default_ts = purchases_file
        .as_of
        .as_deref()
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .and_then(|d| Utc.with_ymd_and_hms(d.year(), d.month(), d.day(), 12, 0, 0).single())
        .unwrap_or_else(Utc::now);

    let mut events_to_append: Vec<EventEnvelope> = Vec::with_capacity(
        materials_file.materials.len()
            + purchases_file.purchases.len()
            + purchases_file.orders.len()
            + stock_file.resources.len()
            + fitted_file.fitted.len()
            + 200,
    );

    // ------------------------------------------------------------------------
    // 1. Materials & BOM Integrity
    // ------------------------------------------------------------------------
    let mut known_materials: BTreeSet<String> = BTreeSet::new();
    let mut parts_by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut bom_adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut bom_assemblies = 0usize;
    let mut bom_edges = 0usize;

    for m in &materials_file.materials {
        if !known_materials.insert(m.id.clone()) {
            discrepancies.push(format!("materials.json duplicate material id '{}'", m.id));
        }
        *parts_by_kind.entry(m.kind.clone()).or_insert(0) += 1;
    }

    for r in &materials_file.roots {
        if !known_materials.contains(r) {
            discrepancies.push(format!("materials.json root '{r}' not found in materials"));
        }
    }
    if let Some(ref cr) = materials_file.cost_root {
        if !known_materials.contains(cr) {
            discrepancies.push(format!(
                "materials.json cost_root '{cr}' not found in materials"
            ));
        }
    }

    for m in &materials_file.materials {
        let mut children = Vec::new();
        if let Some(ref bom) = m.bom {
            bom_assemblies += 1;
            for item in &bom.items {
                bom_edges += 1;
                if !known_materials.contains(&item.material) {
                    discrepancies.push(format!(
                        "materials.json BOM for '{}' references unknown part '{}'",
                        m.id, item.material
                    ));
                }
                if item.quantity <= Decimal::ZERO {
                    discrepancies.push(format!(
                        "materials.json BOM for '{}' -> '{}' has non-positive qty {}",
                        m.id, item.material, item.quantity
                    ));
                }
                if item.unit.trim().is_empty() {
                    discrepancies.push(format!(
                        "materials.json BOM for '{}' -> '{}' has empty unit",
                        m.id, item.material
                    ));
                }
                children.push(item.material.clone());
            }
        }
        bom_adj.entry(m.id.clone()).or_default().extend(children);

        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "master",
                &m.id,
                "part.ingested",
                serde_json::json!({
                    "id": m.id,
                    "description": m.description,
                    "short_name": m.short_name,
                    "kind": m.kind,
                    "manufacturer_number": m.manufacturer_number,
                    "bom_item_count": m.bom.as_ref().map(|b| b.items.len()).unwrap_or(0),
                }),
            )
            .with_occurred_at(default_ts),
        );
    }

    let (bom_is_acyclic, bom_max_depth, bom_cycles) = verify_bom_dag(&bom_adj);
    discrepancies.extend(bom_cycles);

    // Optional bom.md cross-check
    let (bom_md_line_count, bom_md_unit_cost, bom_md_declared_total) = if bom_md_path.is_file() {
        let bom_md_raw = fs::read_to_string(&bom_md_path)?;
        let parsed = parse_bom_md(&bom_md_raw, &known_materials)?;
        discrepancies.extend(parsed.discrepancies);
        (
            parsed.priced_rows,
            Some(parsed.computed_total),
            parsed.declared_total,
        )
    } else {
        (0, None, None)
    };

    // ------------------------------------------------------------------------
    // 2. Purchases, Vendors, Orders, Allocations & Exact-Cent Spend Reconciliation
    // ------------------------------------------------------------------------
    for (ccy, &scale) in &purchases_file.currency_scales {
        if scale > 28 {
            return Err(ErpError::Validation(format!(
                "purchases.export.json currency_scales['{ccy}'] = {scale} exceeds maximum Decimal scale (28)"
            )));
        }
    }
    for err in &purchases_file.validation.errors {
        discrepancies.push(format!("purchases.export.json validation error: {err}"));
    }

    let mut vendors: BTreeSet<String> = BTreeSet::new();
    let mut purchase_ids: BTreeSet<String> = BTreeSet::new();
    let mut order_ids: BTreeSet<String> = BTreeSet::new();
    let mut payment_event_ids: BTreeSet<String> = BTreeSet::new();

    for o in &purchases_file.orders {
        vendors.insert(o.vendor.clone());
        order_ids.insert(o.order_id.clone());
        let ts = parse_flexible_date(o.order_date.as_ref(), default_ts);
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "po",
                &o.order_id,
                "po.ingested",
                serde_json::json!({
                    "order_id": o.order_id,
                    "vendor": o.vendor,
                    "reference": o.reference,
                    "purchase_count": o.purchase_ids.len(),
                    "allocation_status": o.allocation_status,
                }),
            )
            .with_occurred_at(ts),
        );
    }

    let mut contributing_count = 0usize;
    let mut excluded_count = 0usize;
    let mut contributing_minor_by_ccy: BTreeMap<String, i64> = BTreeMap::new();
    let mut by_fulfillment_minor: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut by_purpose_minor: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut purchases_by_id: BTreeMap<String, &RawPurchase> = BTreeMap::new();

    for p in &purchases_file.purchases {
        vendors.insert(p.vendor.clone());
        purchases_by_id.insert(p.purchase_id.clone(), p);
        if !purchase_ids.insert(p.purchase_id.clone()) {
            discrepancies.push(format!(
                "purchases.export.json duplicate purchase_id '{}'",
                p.purchase_id
            ));
        }
        let ccy_code = p.currency.to_ascii_uppercase();
        if Currency::new(&ccy_code).is_err() {
            discrepancies.push(format!(
                "purchase '{}' has invalid currency '{}'",
                p.purchase_id, p.currency
            ));
        }
        if let Some(q) = p.quantity
            && q < Decimal::ZERO
        {
            discrepancies.push(format!(
                "purchase '{}' has negative quantity ({q})",
                p.purchase_id
            ));
        }
        if p.contributes {
            contributing_count += 1;
            let amt = p.amount_minor.unwrap_or(0);
            checked_add_minor(
                contributing_minor_by_ccy.entry(ccy_code.clone()).or_insert(0),
                amt,
                &format!("contributing spend ({ccy_code}) at purchase '{}'", p.purchase_id),
            )?;
            checked_add_minor(
                by_fulfillment_minor
                    .entry((p.fulfillment.clone(), ccy_code.clone()))
                    .or_insert(0),
                amt,
                &format!("fulfillment '{}' spend ({ccy_code})", p.fulfillment),
            )?;
            checked_add_minor(
                by_purpose_minor
                    .entry((p.purpose.clone(), ccy_code))
                    .or_insert(0),
                amt,
                &format!("purpose '{}' spend", p.purpose),
            )?;
        } else {
            excluded_count += 1;
        }

        let ts = parse_flexible_date(
            p.order_date.as_ref().or(p.row_date.as_ref()),
            default_ts,
        );
        let money = p
            .amount_minor
            .map(|m| money_from_minor(m, &p.currency, &purchases_file.currency_scales))
            .transpose()?;

        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "po",
                &p.purchase_id,
                "po.line_ingested",
                serde_json::json!({
                    "purchase_id": p.purchase_id,
                    "ledger_purchase_id": p.ledger_purchase_id,
                    "vendor": p.vendor,
                    "description": p.description,
                    "section": p.section,
                    "purpose": p.purpose,
                    "stream": p.stream,
                    "record_role": p.record_role,
                    "fulfillment": p.fulfillment,
                    "contributes": p.contributes,
                    "amount": money,
                    "quantity": p.quantity.map(|q| q.to_string()),
                    "order_ids": p.order_ids,
                }),
            )
            .with_occurred_at(ts),
        );
    }

    for v in &vendors {
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "vendor",
                v,
                "vendor.ingested",
                serde_json::json!({ "vendor": v, "source": "homesodamachine" }),
            )
            .with_occurred_at(default_ts),
        );
    }

    for ev in &purchases_file.events {
        payment_event_ids.insert(ev.event_id.clone());
        let ts = parse_flexible_date(ev.event_date.as_ref(), default_ts);
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "ap",
                &ev.event_id,
                "ap.payment_event_ingested",
                serde_json::json!({
                    "event_id": ev.event_id,
                    "event_type": ev.event_type,
                    "vendor": ev.vendor,
                    "currency": ev.currency,
                    "amount_minor": ev.amount_minor,
                    "confirmation": ev.confirmation,
                }),
            )
            .with_occurred_at(ts),
        );
    }

    for alloc in &purchases_file.allocations {
        if Currency::new(&alloc.currency).is_err() {
            discrepancies.push(format!(
                "allocation '{}' has invalid currency '{}'",
                alloc.allocation_id, alloc.currency
            ));
        }
        if alloc.amount_minor < 0 {
            discrepancies.push(format!(
                "allocation '{}' has negative amount_minor {}",
                alloc.allocation_id, alloc.amount_minor
            ));
        }
        if !payment_event_ids.contains(&alloc.event_id) {
            discrepancies.push(format!(
                "allocation '{}' references unknown event '{}'",
                alloc.allocation_id, alloc.event_id
            ));
        }
        if !order_ids.contains(&alloc.order_id) {
            discrepancies.push(format!(
                "allocation '{}' references unknown order '{}'",
                alloc.allocation_id, alloc.order_id
            ));
        }
        if let Some(ref pid) = alloc.purchase_id {
            if !purchase_ids.contains(pid) {
                discrepancies.push(format!(
                    "allocation '{}' references unknown purchase '{}'",
                    alloc.allocation_id, pid
                ));
            }
        }
    }

    // Reconcile computed contributing spend against all summary tables per currency to the exact minor unit.
    let mut summary_declared_by_ccy: BTreeMap<String, i64> = BTreeMap::new();
    for t in &purchases_file.summary.procurement.totals {
        let ccy_code = t.currency.to_ascii_uppercase();
        if Currency::new(&ccy_code).is_err() {
            discrepancies.push(format!(
                "summary.procurement.totals has invalid currency '{}'",
                t.currency
            ));
        }
        checked_add_minor(
            summary_declared_by_ccy.entry(ccy_code.clone()).or_insert(0),
            t.total_minor,
            &format!("summary.procurement.totals ({ccy_code})"),
        )?;
    }
    let all_currencies: BTreeSet<String> = contributing_minor_by_ccy
        .keys()
        .chain(summary_declared_by_ccy.keys())
        .cloned()
        .collect();
    for ccy_code in &all_currencies {
        let calc = contributing_minor_by_ccy.get(ccy_code).copied().unwrap_or(0);
        let decl = summary_declared_by_ccy.get(ccy_code).copied().unwrap_or(0);
        if calc != decl {
            discrepancies.push(format!(
                "purchase spend mismatch ({ccy_code}): computed contributing minor ({calc}) != summary.procurement.totals ({decl})"
            ));
        }
    }

    let mut fulfillment_summary_by_ccy: BTreeMap<String, i64> = BTreeMap::new();
    let mut seen_fulfillment_keys: BTreeSet<(String, String)> = BTreeSet::new();
    for bucket in &purchases_file.summary.fulfillment.by_status {
        let ccy_code = bucket.currency.to_ascii_uppercase();
        if Currency::new(&ccy_code).is_err() {
            discrepancies.push(format!(
                "summary.fulfillment.by_status '{}' has invalid currency '{}'",
                bucket.fulfillment, bucket.currency
            ));
        }
        checked_add_minor(
            fulfillment_summary_by_ccy
                .entry(ccy_code.clone())
                .or_insert(0),
            bucket.amount_minor,
            &format!("summary.fulfillment.by_status ({ccy_code})"),
        )?;
        let key = (bucket.fulfillment.clone(), ccy_code.clone());
        seen_fulfillment_keys.insert(key.clone());
        let calc = by_fulfillment_minor.get(&key).copied().unwrap_or(0);
        if calc != bucket.amount_minor {
            discrepancies.push(format!(
                "fulfillment bucket '{}' ({ccy_code}) mismatch: computed ({calc}) != summary ({})",
                bucket.fulfillment, bucket.amount_minor
            ));
        }
    }
    for (key, &calc) in &by_fulfillment_minor {
        if !seen_fulfillment_keys.contains(key) && calc != 0 {
            discrepancies.push(format!(
                "fulfillment bucket '{}' ({}) missing from summary.fulfillment.by_status (computed {calc})",
                key.0, key.1
            ));
        }
    }
    for ccy_code in all_currencies
        .iter()
        .chain(fulfillment_summary_by_ccy.keys())
        .cloned()
        .collect::<BTreeSet<_>>()
    {
        let calc = contributing_minor_by_ccy.get(&ccy_code).copied().unwrap_or(0);
        let sum_f = fulfillment_summary_by_ccy
            .get(&ccy_code)
            .copied()
            .unwrap_or(0);
        if calc != sum_f {
            discrepancies.push(format!(
                "fulfillment spend mismatch ({ccy_code}): computed ({calc}) != summary.fulfillment.by_status ({sum_f})"
            ));
        }
    }

    let mut purpose_summary_by_ccy: BTreeMap<String, i64> = BTreeMap::new();
    let mut seen_purpose_keys: BTreeSet<(String, String)> = BTreeSet::new();
    for bucket in &purchases_file.summary.procurement.purpose_totals {
        let ccy_code = bucket.currency.to_ascii_uppercase();
        if Currency::new(&ccy_code).is_err() {
            discrepancies.push(format!(
                "summary.procurement.purpose_totals '{}' has invalid currency '{}'",
                bucket.purpose, bucket.currency
            ));
        }
        checked_add_minor(
            purpose_summary_by_ccy.entry(ccy_code.clone()).or_insert(0),
            bucket.amount_minor,
            &format!("summary.procurement.purpose_totals ({ccy_code})"),
        )?;
        let key = (bucket.purpose.clone(), ccy_code.clone());
        seen_purpose_keys.insert(key.clone());
        let calc = by_purpose_minor.get(&key).copied().unwrap_or(0);
        if calc != bucket.amount_minor {
            discrepancies.push(format!(
                "purpose bucket '{}' ({ccy_code}) mismatch: computed ({calc}) != summary ({})",
                bucket.purpose, bucket.amount_minor
            ));
        }
    }
    for (key, &calc) in &by_purpose_minor {
        if !seen_purpose_keys.contains(key) && calc != 0 {
            discrepancies.push(format!(
                "purpose bucket '{}' ({}) missing from summary.procurement.purpose_totals (computed {calc})",
                key.0, key.1
            ));
        }
    }
    for ccy_code in all_currencies
        .iter()
        .chain(purpose_summary_by_ccy.keys())
        .cloned()
        .collect::<BTreeSet<_>>()
    {
        let calc = contributing_minor_by_ccy.get(&ccy_code).copied().unwrap_or(0);
        let sum_p = purpose_summary_by_ccy.get(&ccy_code).copied().unwrap_or(0);
        if calc != sum_p {
            discrepancies.push(format!(
                "purpose spend mismatch ({ccy_code}): computed ({calc}) != summary.procurement.purpose_totals ({sum_p})"
            ));
        }
    }

    let mut monthly_plus_undated_by_ccy: BTreeMap<String, i64> = BTreeMap::new();
    for m in &purchases_file.summary.procurement.monthly {
        let ccy_code = m.currency.to_ascii_uppercase();
        if Currency::new(&ccy_code).is_err() {
            discrepancies.push(format!(
                "summary.procurement.monthly has invalid currency '{}'",
                m.currency
            ));
        }
        checked_add_minor(
            monthly_plus_undated_by_ccy.entry(ccy_code.clone()).or_insert(0),
            m.total_minor,
            &format!("summary.procurement.monthly ({ccy_code})"),
        )?;
    }
    for u in &purchases_file.summary.procurement.undated_unallocated {
        let ccy_code = u.currency.to_ascii_uppercase();
        if Currency::new(&ccy_code).is_err() {
            discrepancies.push(format!(
                "summary.procurement.undated_unallocated has invalid currency '{}'",
                u.currency
            ));
        }
        checked_add_minor(
            monthly_plus_undated_by_ccy.entry(ccy_code.clone()).or_insert(0),
            u.total_minor,
            &format!("summary.procurement.undated_unallocated ({ccy_code})"),
        )?;
    }
    for ccy_code in all_currencies
        .iter()
        .chain(monthly_plus_undated_by_ccy.keys())
        .cloned()
        .collect::<BTreeSet<_>>()
    {
        let calc = contributing_minor_by_ccy.get(&ccy_code).copied().unwrap_or(0);
        let sum_mu = monthly_plus_undated_by_ccy
            .get(&ccy_code)
            .copied()
            .unwrap_or(0);
        if calc != sum_mu {
            discrepancies.push(format!(
                "monthly + undated spend mismatch ({ccy_code}): computed ({calc}) != monthly+undated ({sum_mu})"
            ));
        }
    }

    // Optional cross-check against purchases.export.csv when present (grouped by currency).
    let csv_path = ledger_dir.join("purchases.export.csv");
    let csv_purchase_rows_verified = if csv_path.is_file() {
        let mut rdr = csv::Reader::from_path(&csv_path)
            .map_err(|e| ErpError::Validation(format!("failed to read purchases.export.csv: {e}")))?;
        let headers = rdr
            .headers()
            .map_err(|e| ErpError::Validation(format!("failed to read CSV headers: {e}")))?
            .clone();
        let idx_type = headers.iter().position(|h| h == "record_type");
        let idx_contrib = headers.iter().position(|h| h == "contributes");
        let idx_amt = headers.iter().position(|h| h == "amount_minor");
        let idx_ccy = headers.iter().position(|h| h == "currency");
        if let (Some(it), Some(ic), Some(ia)) = (idx_type, idx_contrib, idx_amt) {
            let mut csv_pur_count = 0usize;
            let mut csv_pur_minor_by_ccy: BTreeMap<String, i64> = BTreeMap::new();
            for rec in rdr.records() {
                let rec = rec.map_err(|e| {
                    ErpError::Validation(format!("failed to parse purchases.export.csv row: {e}"))
                })?;
                if rec.get(it) == Some("purchase") {
                    csv_pur_count += 1;
                    if rec.get(ic) == Some("true") {
                        let row_ccy = idx_ccy
                            .and_then(|i| rec.get(i))
                            .filter(|s| !s.is_empty())
                            .unwrap_or("USD")
                            .to_ascii_uppercase();
                        if let Some(amt_s) = rec.get(ia).filter(|s| !s.is_empty()) {
                            match amt_s.parse::<i64>() {
                                Ok(v) => {
                                    checked_add_minor(
                                        csv_pur_minor_by_ccy.entry(row_ccy.clone()).or_insert(0),
                                        v,
                                        &format!("purchases.export.csv ({row_ccy})"),
                                    )?;
                                }
                                Err(e) => discrepancies.push(format!(
                                    "purchases.export.csv invalid amount_minor '{amt_s}': {e}"
                                )),
                            }
                        }
                    }
                }
            }
            if csv_pur_count != purchases_file.purchases.len() {
                discrepancies.push(format!(
                    "purchases.export.csv purchase row count ({csv_pur_count}) != JSON ({})",
                    purchases_file.purchases.len()
                ));
            }
            for ccy_code in all_currencies
                .iter()
                .chain(csv_pur_minor_by_ccy.keys())
                .cloned()
                .collect::<BTreeSet<_>>()
            {
                let csv_m = csv_pur_minor_by_ccy.get(&ccy_code).copied().unwrap_or(0);
                let json_m = contributing_minor_by_ccy.get(&ccy_code).copied().unwrap_or(0);
                if csv_m != json_m {
                    discrepancies.push(format!(
                        "purchases.export.csv contributing minor ({ccy_code}: {csv_m}) != JSON ({json_m})"
                    ));
                }
            }
            Some(csv_pur_count)
        } else {
            discrepancies.push("purchases.export.csv missing expected columns".into());
            None
        }
    } else {
        None
    };

    let mut purchase_spend_computed_by_currency: BTreeMap<String, Money> = BTreeMap::new();
    let mut purchase_spend_summary_declared_by_currency: BTreeMap<String, Money> = BTreeMap::new();
    let mut purchase_spend_delta_by_currency: BTreeMap<String, Money> = BTreeMap::new();
    for ccy_code in &all_currencies {
        if Currency::new(ccy_code).is_err() {
            continue;
        }
        let comp = money_from_minor(
            contributing_minor_by_ccy.get(ccy_code).copied().unwrap_or(0),
            ccy_code,
            &purchases_file.currency_scales,
        )?;
        let decl = money_from_minor(
            summary_declared_by_ccy.get(ccy_code).copied().unwrap_or(0),
            ccy_code,
            &purchases_file.currency_scales,
        )?;
        let delta = comp.checked_sub(decl)?;
        purchase_spend_computed_by_currency.insert(ccy_code.clone(), comp);
        purchase_spend_summary_declared_by_currency.insert(ccy_code.clone(), decl);
        purchase_spend_delta_by_currency.insert(ccy_code.clone(), delta);
    }

    let primary_ccy = if purchase_spend_computed_by_currency.contains_key("USD") {
        "USD".to_string()
    } else {
        purchase_spend_computed_by_currency
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| "USD".to_string())
    };
    let purchase_spend_computed = purchase_spend_computed_by_currency
        .get(&primary_ccy)
        .copied()
        .unwrap_or_else(|| Money::zero(Currency::USD));
    let purchase_spend_summary_declared = purchase_spend_summary_declared_by_currency
        .get(&primary_ccy)
        .copied()
        .unwrap_or_else(|| Money::zero(purchase_spend_computed.currency));
    let purchase_spend_delta =
        purchase_spend_computed.checked_sub(purchase_spend_summary_declared)?;

    // Optional cross-check against purchases.figures.json LEDGER_GRAND_TOTAL (USD figure)
    if purchases_figures_path.is_file() {
        let figs_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&purchases_figures_path)?)?;
        if let Some(grand_str) = figs_val
            .as_object()
            .and_then(|obj| obj.values().next())
            .and_then(|inner| inner.get("LEDGER_GRAND_TOTAL"))
            .and_then(|v| v.as_str())
        {
            if let Some(fig_money) = parse_dollar_money(grand_str) {
                let usd_computed = purchase_spend_computed_by_currency
                    .get("USD")
                    .copied()
                    .unwrap_or(purchase_spend_computed);
                if fig_money != usd_computed {
                    discrepancies.push(format!(
                        "purchases.figures.json LEDGER_GRAND_TOTAL ({fig_money}) != computed spend ({usd_computed})"
                    ));
                }
            }
        }
    }

    let mut spend_by_fulfillment: BTreeMap<String, Money> = BTreeMap::new();
    let mut spend_by_fulfillment_and_currency: BTreeMap<String, BTreeMap<String, Money>> =
        BTreeMap::new();
    for ((fulfillment, ccy_code), &minor) in &by_fulfillment_minor {
        if Currency::new(ccy_code).is_err() {
            continue;
        }
        let m = money_from_minor(minor, ccy_code, &purchases_file.currency_scales)?;
        spend_by_fulfillment_and_currency
            .entry(fulfillment.clone())
            .or_default()
            .insert(ccy_code.clone(), m);
        if ccy_code == &primary_ccy {
            spend_by_fulfillment.insert(fulfillment.clone(), m);
        }
    }

    let mut spend_by_purpose: BTreeMap<String, Money> = BTreeMap::new();
    let mut spend_by_purpose_and_currency: BTreeMap<String, BTreeMap<String, Money>> =
        BTreeMap::new();
    for ((purpose, ccy_code), &minor) in &by_purpose_minor {
        if Currency::new(ccy_code).is_err() {
            continue;
        }
        let m = money_from_minor(minor, ccy_code, &purchases_file.currency_scales)?;
        spend_by_purpose_and_currency
            .entry(purpose.clone())
            .or_default()
            .insert(ccy_code.clone(), m);
        if ccy_code == &primary_ccy {
            spend_by_purpose.insert(purpose.clone(), m);
        }
    }

    // ------------------------------------------------------------------------
    // 3. Stock Resources & Cross-File Referential Integrity (including `match` & `planning`)
    // ------------------------------------------------------------------------
    let stock_ts = stock_file
        .opening
        .as_ref()
        .and_then(|o| o.as_of.as_deref())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .and_then(|d| Utc.with_ymd_and_hms(d.year(), d.month(), d.day(), 12, 0, 0).single())
        .unwrap_or(default_ts);

    let purchases_md_path = ledger_dir.join("purchases.md");
    let purchases_by_asin: BTreeMap<String, Vec<String>> = if purchases_md_path.is_file() {
        let md = fs::read_to_string(&purchases_md_path)?;
        parse_asins_from_purchases_md(&md)
    } else {
        parse_asins_from_purchases_export(&purchases_file.purchases)
    };

    struct DerivedResourceState<'a> {
        res: &'a RawStockResource,
        purchase_refs_json: Vec<serde_json::Value>,
        match_json: Option<serde_json::Value>,
        planning_json: Option<serde_json::Value>,
        derived_on_hand: Option<Decimal>,
        derived_incoming: Option<Decimal>,
        derived_reserved: Decimal,
        balance_unknown: bool,
        needs_count: bool,
        as_of: Option<String>,
        last_event: Option<String>,
    }

    let mut stock_with_reported_baseline = 0usize;
    let mut stock_with_deductions = 0usize;
    let mut derived_resources: Vec<DerivedResourceState<'_>> =
        Vec::with_capacity(stock_file.resources.len());
    let mut resource_idx_by_id: BTreeMap<String, usize> = BTreeMap::new();

    for res in &stock_file.resources {
        if res.reported.is_some() {
            stock_with_reported_baseline += 1;
        }
        let valid_reported = match res.reported.as_ref() {
            Some(rep) if rep.on_hand < Decimal::ZERO => {
                discrepancies.push(format!(
                    "stock.json resource '{}' has negative reported.onHand ({})",
                    res.id, rep.on_hand
                ));
                None
            }
            Some(rep) => Some(rep),
            None => None,
        };
        if res.deducted.is_some() {
            stock_with_deductions += 1;
        }
        let valid_reserved = match res.reserved {
            Some(r) if r < Decimal::ZERO => {
                discrepancies.push(format!(
                    "stock.json resource '{}' has negative reserved ({r})",
                    res.id
                ));
                Decimal::ZERO
            }
            Some(r) => r,
            None => Decimal::ZERO,
        };
        let valid_deducted = match res.deducted {
            Some(d) if d < Decimal::ZERO => {
                discrepancies.push(format!(
                    "stock.json resource '{}' has negative deducted ({d})",
                    res.id
                ));
                Decimal::ZERO
            }
            Some(d) => d,
            None => Decimal::ZERO,
        };
        for mid in &res.materials {
            if !known_materials.contains(mid) {
                discrepancies.push(format!(
                    "stock.json resource '{}' references unknown material '{mid}'",
                    res.id
                ));
            }
        }
        for pr in &res.purchases {
            if !purchase_ids.contains(&pr.id) {
                discrepancies.push(format!(
                    "stock.json resource '{}' references unknown purchase '{}'",
                    res.id, pr.id
                ));
            }
        }
        if let Some(ref pl) = res.planning {
            if let Some(ref root_mat) = pl.root
                && !known_materials.contains(root_mat)
            {
                discrepancies.push(format!(
                    "stock.json resource '{}' planning.root references unknown material '{root_mat}'",
                    res.id
                ));
            }
            if let Some(pu) = pl.per_unit
                && pu < Decimal::ZERO
            {
                discrepancies.push(format!(
                    "stock.json resource '{}' has negative planning.perUnit ({pu})",
                    res.id
                ));
            }
            if let Some(ma) = pl.material_allowance
                && ma < Decimal::ZERO
            {
                discrepancies.push(format!(
                    "stock.json resource '{}' has negative planning.materialAllowance ({ma})",
                    res.id
                ));
            }
        }

        // Resolve linked purchases from `match` (ASIN links with exclude/overrides) + explicit `purchases`.
        let mut matched_purchases: BTreeMap<String, (&RawPurchase, Decimal, Option<Decimal>, &'static str)> =
            BTreeMap::new();
        if let Some(ref mt) = res.asin_match {
            for excl_id in &mt.exclude {
                if !purchase_ids.contains(excl_id) {
                    discrepancies.push(format!(
                        "stock.json resource '{}' match.exclude references unknown purchase '{excl_id}'",
                        res.id
                    ));
                }
            }
            let match_pack_valid = match mt.pack_size {
                Some(ps) if ps <= Decimal::ZERO => {
                    discrepancies.push(format!(
                        "stock.json resource '{}' match.packSize ({ps}) must be positive",
                        res.id
                    ));
                    false
                }
                _ => true,
            };
            for (ov_id, ov_val) in &mt.overrides {
                if !purchase_ids.contains(ov_id) {
                    discrepancies.push(format!(
                        "stock.json resource '{}' match.overrides references unknown purchase '{ov_id}'",
                        res.id
                    ));
                }
                match parse_override_decimal(ov_val) {
                    None => {
                        discrepancies.push(format!(
                            "stock.json resource '{}' match.overrides['{ov_id}'] has invalid quantity override: {ov_val}",
                            res.id
                        ));
                    }
                    Some(q) if q < Decimal::ZERO => {
                        discrepancies.push(format!(
                            "stock.json resource '{}' match.overrides['{ov_id}'] has negative quantity override: {q}",
                            res.id
                        ));
                    }
                    Some(_) => {}
                }
            }

            let mut asins = mt.asins.clone();
            if let Some(ref a) = mt.asin
                && !asins.contains(a)
            {
                asins.push(a.clone());
            }
            let excl: BTreeSet<&str> = mt.exclude.iter().map(String::as_str).collect();
            let pack_size = mt.pack_size.unwrap_or(Decimal::ONE);
            for asin in &asins {
                if let Some(pids) = purchases_by_asin.get(asin) {
                    for pid in pids {
                        if excl.contains(pid.as_str()) {
                            continue;
                        }
                        let Some(&p) = purchases_by_id.get(pid) else {
                            continue;
                        };
                        if p.record_role == "group_summary" {
                            continue;
                        }
                        let qty = if let Some(ov) = mt.overrides.get(pid) {
                            match parse_override_decimal(ov) {
                                Some(q) if q < Decimal::ZERO => continue,
                                Some(q) => q,
                                None => {
                                    if !match_pack_valid
                                        || p.quantity.is_some_and(|pq| pq < Decimal::ZERO)
                                    {
                                        continue;
                                    }
                                    checked_dec_mul(
                                        p.quantity.unwrap_or(Decimal::ONE),
                                        pack_size,
                                        &format!("stock.json resource '{}' purchase '{pid}' qty*packSize", res.id),
                                    )?
                                }
                            }
                        } else {
                            if !match_pack_valid || p.quantity.is_some_and(|pq| pq < Decimal::ZERO)
                            {
                                continue;
                            }
                            checked_dec_mul(
                                p.quantity.unwrap_or(Decimal::ONE),
                                pack_size,
                                &format!("stock.json resource '{}' purchase '{pid}' qty*packSize", res.id),
                            )?
                        };
                        matched_purchases.insert(pid.clone(), (p, qty, mt.pack_size, "asin_match"));
                    }
                }
            }
        }
        for pr in &res.purchases {
            let mut ref_valid = true;
            if let Some(ps) = pr.pack_size
                && ps <= Decimal::ZERO
            {
                discrepancies.push(format!(
                    "stock.json resource '{}' purchase '{}' has non-positive packSize ({ps})",
                    res.id, pr.id
                ));
                ref_valid = false;
            }
            if let Some(q) = pr.quantity
                && q < Decimal::ZERO
            {
                discrepancies.push(format!(
                    "stock.json resource '{}' purchase '{}' has negative quantity ({q})",
                    res.id, pr.id
                ));
                ref_valid = false;
            }
            if !ref_valid {
                continue;
            }
            if let Some(&p) = purchases_by_id.get(&pr.id) {
                let qty = match pr.quantity {
                    Some(q) => q,
                    None => {
                        if p.quantity.is_some_and(|pq| pq < Decimal::ZERO) {
                            continue;
                        }
                        checked_dec_mul(
                            p.quantity.unwrap_or(Decimal::ONE),
                            pr.pack_size.unwrap_or(Decimal::ONE),
                            &format!("stock.json resource '{}' explicit purchase '{}' qty*packSize", res.id, pr.id),
                        )?
                    }
                };
                matched_purchases.insert(pr.id.clone(), (p, qty, pr.pack_size, "explicit"));
            }
        }

        // Derive opening on_hand and incoming balances (preserving None for balanceUnknown and
        // skipping invalid negative reported.onHand baselines).
        let (derived_on_hand, derived_incoming, effective_balance_unknown) =
            if res.balance_unknown == Some(true) {
                (None, None, true)
            } else if res.reported.is_some() {
                if let Some(rep) = valid_reported {
                    let through = rep
                        .through
                        .as_deref()
                        .or(rep.as_of.as_deref())
                        .unwrap_or("");
                    let mut extra_acquired = Decimal::ZERO;
                    let mut incoming = Decimal::ZERO;
                    for (p, q, _, _) in matched_purchases.values() {
                        if p.fulfillment == "ON-ORDER" {
                            incoming = checked_dec_add(
                                incoming,
                                *q,
                                &format!("stock.json resource '{}' incoming", res.id),
                            )?;
                        } else if p.fulfillment == "ACQUIRED" || p.fulfillment == "REPLACEMENT" {
                            let dt = purchase_effective_day(p);
                            if dt.as_str() > through {
                                extra_acquired = checked_dec_add(
                                    extra_acquired,
                                    *q,
                                    &format!("stock.json resource '{}' post-cutoff acquired", res.id),
                                )?;
                            }
                        }
                    }
                    let total_on_hand = checked_dec_add(
                        rep.on_hand,
                        extra_acquired,
                        &format!("stock.json resource '{}' reported.onHand + extra_acquired", res.id),
                    )?;
                    (Some(total_on_hand), Some(incoming), false)
                } else {
                    (None, None, true)
                }
            } else {
                let mut acquired = Decimal::ZERO;
                let mut incoming = Decimal::ZERO;
                for (p, q, _, _) in matched_purchases.values() {
                    if p.fulfillment == "ACQUIRED" || p.fulfillment == "REPLACEMENT" {
                        acquired = checked_dec_add(
                            acquired,
                            *q,
                            &format!("stock.json resource '{}' acquired", res.id),
                        )?;
                    } else if p.fulfillment == "ON-ORDER" {
                        incoming = checked_dec_add(
                            incoming,
                            *q,
                            &format!("stock.json resource '{}' incoming", res.id),
                        )?;
                    }
                }
                let deducted = valid_deducted;
                let net_on_hand = checked_dec_sub(
                    acquired,
                    deducted,
                    &format!("stock.json resource '{}' acquired - deducted", res.id),
                )?;
                (Some(net_on_hand), Some(incoming), false)
            };

        let purchase_refs_json: Vec<serde_json::Value> = matched_purchases
            .iter()
            .map(|(pid, (_, qty, pack, source))| {
                serde_json::json!({
                    "id": pid,
                    "pack_size": pack.map(|d| d.to_string()),
                    "quantity": qty.normalize().to_string(),
                    "source": source,
                })
            })
            .collect();

        let match_json = res.asin_match.as_ref().map(|m| {
            serde_json::json!({
                "asin": m.asin,
                "asins": m.asins,
                "pack_size": m.pack_size.map(|d| d.normalize().to_string()),
                "exclude": m.exclude,
                "overrides": m.overrides,
            })
        });
        let planning_json = res.planning.as_ref().map(|p| {
            serde_json::json!({
                "root": p.root,
                "per_unit": p.per_unit.filter(|d| *d >= Decimal::ZERO).map(|d| d.normalize().to_string()),
                "material_allowance": p.material_allowance.filter(|d| *d >= Decimal::ZERO).map(|d| d.normalize().to_string()),
                "reusable": p.reusable,
            })
        });

        let idx = derived_resources.len();
        if resource_idx_by_id.insert(res.id.clone(), idx).is_some() {
            discrepancies.push(format!("stock.json duplicate resource id '{}'", res.id));
        }
        derived_resources.push(DerivedResourceState {
            res,
            purchase_refs_json,
            match_json,
            planning_json,
            derived_on_hand,
            derived_incoming,
            derived_reserved: valid_reserved,
            balance_unknown: effective_balance_unknown,
            needs_count: false,
            as_of: res
                .reported
                .as_ref()
                .and_then(|r| r.as_of.clone())
                .or_else(|| stock_file.opening.as_ref().and_then(|o| o.as_of.clone())),
            last_event: None,
        });
    }

    // Replay stock.json `events` (`count`, `receipt`, `completion`) in posting order onto derived
    // balances (preserving negative on_hand on consumption exceeding balance, matching
    // web/lib/stock-ledger.js) and validate every resource/material reference.
    let mut material_balances: BTreeMap<String, Option<Decimal>> = BTreeMap::new();
    let validate_target = |entry: &serde_json::Value,
                           ev_id: &str,
                           ctx: &str,
                           resource_idx_by_id: &BTreeMap<String, usize>,
                           known_materials: &BTreeSet<String>,
                           discrepancies: &mut Vec<String>|
     -> Option<Result<usize, String>> {
        let res_ref = entry.get("resource").and_then(|v| v.as_str());
        let mat_ref = entry.get("material").and_then(|v| v.as_str());
        if let Some(mat_id) = mat_ref {
            if !known_materials.contains(mat_id) {
                discrepancies.push(format!(
                    "stock.json event '{ev_id}' ({ctx}) references unknown material '{mat_id}'"
                ));
            }
        }
        if let Some(res_id) = res_ref {
            if let Some(&ridx) = resource_idx_by_id.get(res_id) {
                return Some(Ok(ridx));
            }
            discrepancies.push(format!(
                "stock.json event '{ev_id}' ({ctx}) references unknown resource '{res_id}'"
            ));
            return None;
        }
        if let Some(mat_id) = mat_ref {
            if known_materials.contains(mat_id) {
                let key = match entry.get("finish").and_then(|v| v.as_str()).filter(|f| !f.is_empty()) {
                    Some(fin) => format!("{mat_id}:{fin}"),
                    None => mat_id.to_string(),
                };
                return Some(Err(key));
            }
            return None;
        }
        discrepancies.push(format!(
            "stock.json event '{ev_id}' ({ctx}) is missing a resource or material target"
        ));
        None
    };

    for (idx, ev_val) in stock_file.events.iter().enumerate() {
        let ev_id = ev_val
            .get("id")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("stock-event-{idx}"));
        let occurred_at = ev_val
            .get("occurredAt")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        let kind = ev_val.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "count" => {
                let target = validate_target(
                    ev_val,
                    &ev_id,
                    "count",
                    &resource_idx_by_id,
                    &known_materials,
                    &mut discrepancies,
                );
                let qty = match ev_val.get("quantity").and_then(parse_json_decimal) {
                    Some(q) => Some(q),
                    None => {
                        discrepancies.push(format!(
                            "stock.json event '{ev_id}' (count) missing/invalid quantity"
                        ));
                        None
                    }
                };
                if let (Some(tgt), Some(q)) = (target, qty) {
                    if q < Decimal::ZERO {
                        discrepancies.push(format!(
                            "stock.json event '{ev_id}' (count) has negative quantity {q}"
                        ));
                    } else {
                        match tgt {
                            Ok(ridx) => {
                                let st = &mut derived_resources[ridx];
                                st.derived_on_hand = Some(q);
                                st.balance_unknown = false;
                                if let Some(inc_val) = ev_val.get("incoming").filter(|v| !v.is_null()) {
                                    match parse_json_decimal(inc_val) {
                                        Some(inc) if inc >= Decimal::ZERO => {
                                            st.derived_incoming = Some(inc);
                                        }
                                        Some(inc) => {
                                            discrepancies.push(format!(
                                                "stock.json event '{ev_id}' (count) has negative incoming ({inc})"
                                            ));
                                        }
                                        None => {
                                            discrepancies.push(format!(
                                                "stock.json event '{ev_id}' (count) has invalid incoming: {inc_val}"
                                            ));
                                        }
                                    }
                                }
                                if let Some(rsv_val) = ev_val.get("reserved").filter(|v| !v.is_null()) {
                                    match parse_json_decimal(rsv_val) {
                                        Some(rsv) if rsv >= Decimal::ZERO => {
                                            st.derived_reserved = rsv;
                                        }
                                        Some(rsv) => {
                                            discrepancies.push(format!(
                                                "stock.json event '{ev_id}' (count) has negative reserved ({rsv})"
                                            ));
                                        }
                                        None => {
                                            discrepancies.push(format!(
                                                "stock.json event '{ev_id}' (count) has invalid reserved: {rsv_val}"
                                            ));
                                        }
                                    }
                                }
                                if let Some(ref d) = occurred_at {
                                    st.as_of = Some(d.clone());
                                }
                                st.last_event = Some(ev_id.clone());
                            }
                            Err(mat_key) => {
                                material_balances.insert(mat_key, Some(q));
                            }
                        }
                    }
                }
            }
            "receipt" => {
                let target = validate_target(
                    ev_val,
                    &ev_id,
                    "receipt",
                    &resource_idx_by_id,
                    &known_materials,
                    &mut discrepancies,
                );
                let qty = match ev_val.get("quantity").and_then(parse_json_decimal) {
                    Some(q) => Some(q),
                    None => {
                        discrepancies.push(format!(
                            "stock.json event '{ev_id}' (receipt) missing/invalid quantity"
                        ));
                        None
                    }
                };
                if let (Some(tgt), Some(q)) = (target, qty) {
                    if q < Decimal::ZERO {
                        discrepancies.push(format!(
                            "stock.json event '{ev_id}' (receipt) has negative quantity {q}"
                        ));
                    } else {
                        match tgt {
                            Ok(ridx) => {
                                let st = &mut derived_resources[ridx];
                                // Preserve derived_on_hand = None and balance_unknown = true for
                                // unknown-baseline resources; only an explicit `count` establishes a baseline.
                                if let Some(cur) = st.derived_on_hand {
                                    st.derived_on_hand = Some(checked_dec_add(
                                        cur,
                                        q,
                                        &format!("stock.json receipt '{ev_id}' on resource '{}'", st.res.id),
                                    )?);
                                }
                                if let Some(cur_inc) = st.derived_incoming {
                                    st.derived_incoming = Some(
                                        checked_dec_sub(
                                            cur_inc,
                                            q,
                                            &format!("stock.json receipt '{ev_id}' incoming on '{}'", st.res.id),
                                        )?
                                        .max(Decimal::ZERO),
                                    );
                                }
                                if let Some(ref d) = occurred_at {
                                    st.as_of = Some(d.clone());
                                }
                                st.last_event = Some(ev_id.clone());
                            }
                            Err(mat_key) => {
                                match material_balances.get(&mat_key).copied() {
                                    Some(Some(cur)) => {
                                        let next = checked_dec_add(
                                            cur,
                                            q,
                                            &format!("stock.json receipt '{ev_id}' on material '{mat_key}'"),
                                        )?;
                                        material_balances.insert(mat_key, Some(next));
                                    }
                                    Some(None) => {}
                                    None => {
                                        material_balances.insert(mat_key, Some(q));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "completion" => {
                if let Some(inputs) = ev_val.get("inputs").and_then(|v| v.as_array()) {
                    for (in_idx, inp) in inputs.iter().enumerate() {
                        let ctx = format!("completion.inputs[{in_idx}]");
                        let target = validate_target(
                            inp,
                            &ev_id,
                            &ctx,
                            &resource_idx_by_id,
                            &known_materials,
                            &mut discrepancies,
                        );
                        let qty = match inp.get("quantity").and_then(parse_json_decimal) {
                            Some(q) => Some(q),
                            None => {
                                discrepancies.push(format!(
                                    "stock.json event '{ev_id}' ({ctx}) missing/invalid quantity"
                                ));
                                None
                            }
                        };
                        if let (Some(tgt), Some(q)) = (target, qty) {
                            if q < Decimal::ZERO {
                                discrepancies.push(format!(
                                    "stock.json event '{ev_id}' ({ctx}) has negative quantity {q}"
                                ));
                            } else {
                                match tgt {
                                    Ok(ridx) => {
                                        let st = &mut derived_resources[ridx];
                                        if let Some(cur) = st.derived_on_hand {
                                            st.derived_on_hand = Some(checked_dec_sub(
                                                cur,
                                                q,
                                                &format!("stock.json {ctx} '{ev_id}' on resource '{}'", st.res.id),
                                            )?);
                                        }
                                        if let Some(ref d) = occurred_at {
                                            st.as_of = Some(d.clone());
                                        }
                                        st.last_event = Some(ev_id.clone());
                                    }
                                    Err(mat_key) => {
                                        if let Some(Some(cur)) = material_balances.get(&mat_key).copied() {
                                            let next = checked_dec_sub(
                                                cur,
                                                q,
                                                &format!("stock.json {ctx} '{ev_id}' on material '{mat_key}'"),
                                            )?;
                                            material_balances.insert(mat_key, Some(next));
                                        } else {
                                            material_balances.entry(mat_key).or_insert(None);
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    discrepancies.push(format!(
                        "stock.json event '{ev_id}' (completion) missing inputs array"
                    ));
                }
                if let Some(output) = ev_val.get("output") {
                    let target = validate_target(
                        output,
                        &ev_id,
                        "completion.output",
                        &resource_idx_by_id,
                        &known_materials,
                        &mut discrepancies,
                    );
                    let qty = match output.get("quantity").and_then(parse_json_decimal) {
                        Some(q) => Some(q),
                        None => {
                            discrepancies.push(format!(
                                "stock.json event '{ev_id}' (completion.output) missing/invalid quantity"
                            ));
                            None
                        }
                    };
                    if let (Some(tgt), Some(q)) = (target, qty) {
                        if q < Decimal::ZERO {
                            discrepancies.push(format!(
                                "stock.json event '{ev_id}' (completion.output) has negative quantity {q}"
                            ));
                        } else {
                            match tgt {
                                Ok(ridx) => {
                                    let st = &mut derived_resources[ridx];
                                    // Preserve derived_on_hand = None and balance_unknown = true
                                    // when completing output into a resource with unknown baseline.
                                    if let Some(cur) = st.derived_on_hand {
                                        st.derived_on_hand = Some(checked_dec_add(
                                            cur,
                                            q,
                                            &format!("stock.json completion.output '{ev_id}' on resource '{}'", st.res.id),
                                        )?);
                                    }
                                    if let Some(ref d) = occurred_at {
                                        st.as_of = Some(d.clone());
                                    }
                                    st.last_event = Some(ev_id.clone());
                                }
                                Err(mat_key) => {
                                    match material_balances.get(&mat_key).copied() {
                                        Some(Some(cur)) => {
                                            let next = checked_dec_add(
                                                cur,
                                                q,
                                                &format!("stock.json completion.output '{ev_id}' on material '{mat_key}'"),
                                            )?;
                                            material_balances.insert(mat_key, Some(next));
                                        }
                                        Some(None) => {}
                                        None => {
                                            material_balances.insert(mat_key, Some(q));
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    discrepancies.push(format!(
                        "stock.json event '{ev_id}' (completion) missing output object"
                    ));
                }
            }
            other => {
                discrepancies.push(format!(
                    "stock.json event '{ev_id}' has unsupported kind '{other}'"
                ));
            }
        }
    }

    let mut stock_with_unknown_balance = 0usize;
    for st in &mut derived_resources {
        if st.balance_unknown {
            stock_with_unknown_balance += 1;
        }
        if st.derived_on_hand.is_some_and(|v| v < Decimal::ZERO) {
            st.needs_count = true;
        }
        let res = st.res;
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "stock",
                &res.id,
                "stock.balance_ingested",
                serde_json::json!({
                    "id": res.id,
                    "name": res.name,
                    "unit": res.unit,
                    "materials": res.materials,
                    "purchase_refs": st.purchase_refs_json,
                    "match": st.match_json,
                    "planning": st.planning_json,
                    "reported_on_hand": res.reported.as_ref().map(|r| r.on_hand.to_string()),
                    "reported_as_of": res.reported.as_ref().and_then(|r| r.as_of.clone()),
                    "reported_through": res.reported.as_ref().and_then(|r| r.through.clone()),
                    "derived_on_hand": st.derived_on_hand.map(|d| d.normalize().to_string()),
                    "derived_incoming": st.derived_incoming.map(|d| d.normalize().to_string()),
                    "derived_reserved": st.derived_reserved.normalize().to_string(),
                    "deducted": res.deducted.map(|d| d.to_string()),
                    "balance_unknown": st.balance_unknown,
                    "needs_count": st.needs_count,
                    "as_of": st.as_of,
                    "last_event": st.last_event,
                }),
            )
            .with_occurred_at(stock_ts),
        );
    }

    for (idx, ev_val) in stock_file.events.iter().enumerate() {
        let ev_ts = parse_flexible_date(ev_val.get("occurredAt"), stock_ts);
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "stock",
                format!("stock-event-{idx}"),
                "stock.event_ingested",
                ev_val.clone(),
            )
            .with_occurred_at(ev_ts),
        );
    }

    // ------------------------------------------------------------------------
    // 4. Labor & Machine-Time Markdown Tables
    // ------------------------------------------------------------------------
    let labor = parse_labor_md(&labor_md, &known_materials)?;
    discrepancies.extend(labor.discrepancies);
    for (idx, op) in labor.operations.iter().enumerate() {
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "routing",
                format!("labor-{:03}", idx + 1),
                "labor.operation_ingested",
                serde_json::json!({
                    "section": op.section,
                    "operation": op.operation,
                    "minutes": op.minutes.to_string(),
                    "parts": op.parts,
                }),
            )
            .with_occurred_at(default_ts),
        );
    }

    let mt = parse_machine_time_md(&machine_time_md)?;
    discrepancies.extend(mt.discrepancies);
    let sixty = Decimal::from(60);
    for (idx, op) in mt.operations.iter().enumerate() {
        let op_minutes = checked_dec_mul(
            op.hours,
            sixty,
            &format!("machine-time.md op '{}' hours*60", op.process),
        )?;
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "routing",
                format!("machine-time-{:03}", idx + 1),
                "machine_time.operation_ingested",
                serde_json::json!({
                    "section": op.section,
                    "process": op.process,
                    "hours": op.hours.to_string(),
                    "minutes": op_minutes.normalize().to_string(),
                }),
            )
            .with_occurred_at(default_ts),
        );
    }

    // ------------------------------------------------------------------------
    // 5. Fitted Physical Clearance & Acceptance Coupons
    // ------------------------------------------------------------------------
    let mut fitted_unique: BTreeSet<String> = BTreeSet::new();
    for (idx, entry) in fitted_file.fitted.iter().enumerate() {
        if !known_materials.contains(&entry.material) {
            discrepancies.push(format!(
                "fitted.json row {} references unknown material '{}'",
                idx, entry.material
            ));
        }
        fitted_unique.insert(entry.material.clone());
        let ts = match NaiveDate::parse_from_str(&entry.date, "%Y-%m-%d") {
            Ok(d) => Utc
                .with_ymd_and_hms(d.year(), d.month(), d.day(), 12, 0, 0)
                .single()
                .unwrap_or(default_ts),
            Err(e) => {
                discrepancies.push(format!(
                    "fitted.json row {} has invalid date '{}': {e}",
                    idx, entry.date
                ));
                default_ts
            }
        };
        events_to_append.push(
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor_id,
                writer_id,
                "qm",
                format!("fitted-{}-{:03}", entry.material, idx + 1),
                "fitted.check_ingested",
                serde_json::json!({
                    "material": entry.material,
                    "date": entry.date,
                    "tried": entry.tried,
                    "said": entry.said,
                    "record": entry.record,
                }),
            )
            .with_occurred_at(ts),
        );
    }

    // ------------------------------------------------------------------------
    // 6. Isolated JsonlSqliteStore Ingestion & Round-Trip Verification
    // ------------------------------------------------------------------------
    let store = JsonlSqliteStore::open(store_dir)?;
    let expected_count = events_to_append.len() as u64;
    let appended = store.append(&events_to_append)?;
    if appended.len() as u64 != expected_count {
        discrepancies.push(format!(
            "event ingestion count mismatch: attempted {expected_count}, appended {}",
            appended.len()
        ));
    }
    let latest_seq = store.latest_seq()?;
    if latest_seq < expected_count {
        discrepancies.push(format!(
            "JsonlSqliteStore latest_seq ({latest_seq}) < ingested events ({expected_count})"
        ));
    }

    let machine_time_row_sum_minutes = checked_dec_mul(
        mt.row_sum_hours,
        sixty,
        "machine-time.md row_sum_hours*60",
    )?
    .normalize();
    let machine_time_declared_minutes = checked_dec_mul(
        mt.declared_hours,
        sixty,
        "machine-time.md declared_hours*60",
    )?
    .normalize();

    Ok(HsmReconciliationReport {
        hsm_root: hsm_root.display().to_string(),
        store_dir: store_dir.display().to_string(),
        as_of: purchases_file.as_of,
        parts_total: materials_file.materials.len(),
        parts_by_kind,
        bom_roots: materials_file.roots.len(),
        bom_assemblies,
        bom_edges,
        bom_max_depth,
        bom_is_acyclic,
        bom_md_line_count,
        bom_md_unit_cost,
        bom_md_declared_total,
        vendors_total: vendors.len(),
        orders_total: purchases_file.orders.len(),
        purchase_lines_total: purchases_file.purchases.len(),
        purchase_lines_contributing: contributing_count,
        purchase_lines_excluded: excluded_count,
        payment_events_total: purchases_file.events.len(),
        allocations_total: purchases_file.allocations.len(),
        csv_purchase_rows_verified,
        purchase_spend_computed,
        purchase_spend_summary_declared,
        purchase_spend_delta,
        spend_by_fulfillment,
        spend_by_purpose,
        purchase_spend_computed_by_currency,
        purchase_spend_summary_declared_by_currency,
        purchase_spend_delta_by_currency,
        spend_by_fulfillment_and_currency,
        spend_by_purpose_and_currency,
        stock_resources_total: stock_file.resources.len(),
        stock_events_total: stock_file.events.len(),
        stock_with_reported_baseline,
        stock_with_deductions,
        stock_with_unknown_balance,
        labor_sections: labor.sections,
        labor_operations: labor.operations.len(),
        labor_total_minutes: labor.total_minutes,
        labor_declared_minutes: labor.declared_total_minutes,
        labor_rate_per_hour: labor.rate_per_hour,
        machine_time_sections: mt.sections,
        machine_time_operations: mt.operations.len(),
        machine_time_row_sum_minutes,
        machine_time_declared_minutes,
        machine_turnaround_hours: mt.turnaround_hours,
        fitted_checks_total: fitted_file.fitted.len(),
        fitted_unique_materials: fitted_unique.len(),
        events_ingested: appended.len() as u64,
        source_validation_warnings: purchases_file.validation.warnings.len(),
        discrepancies,
    })
}
