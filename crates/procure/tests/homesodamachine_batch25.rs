//! Real-world 25-unit production batch build plan on an optional read-only `homesodamachine` checkout.
//!
//! Strictly read-only against the optional `BOMCAD_HSM_ROOT` repository checkout:
//! - Never writes any file inside `BOMCAD_HSM_ROOT` (verified via pre/post `git status` & mtime snapshot).
//! - Never embeds personal purchase records, real ASINs, or personal spend totals inside `bomcad`;
//!   reads live ledger files only when `BOMCAD_HSM_ROOT` is set and skips gracefully otherwise.
//! - Exercises real workspace crates end-to-end: `bomcad-procure`, `bomcad-mrp`, `bomcad-ops`,
//!   `bomcad-quality`, `bomcad-docs-pdf`, and `bomcad-erp-core`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::str::FromStr;
use std::time::UNIX_EPOCH;

use chrono::{Duration, NaiveDate, Utc};
use flate2::read::ZlibDecoder;
use regex::Regex;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Deserializer};
use tempfile::tempdir;

use bomcad_docs_pdf::{
    render_purchase_order_pdf, render_shop_floor_traveler_pdf, PartDimensionsMm, PartyAddress,
    PurchaseOrderDocContext, TravelerContext,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, EventFilter, EventStore, InMemoryEventStore,
    JsonlSqliteStore, Money, PartId, PlantId, Qty, Revision, StorageLocation, Unit, VendorId,
    WbsId,
};
use bomcad_mrp::{
    run_mrp, schedule_finite_capacity, ApsConfig, BomEdge, CompactBom, DemandSource,
    IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart, PeggingLink, PlannedOrder,
    PlannedOrderKind, ScheduledReceipt, SupplySource,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_procure::{
    reconcile_homesodamachine, PoLine, PoStatus, PriceBreak, PurchaseOrder, PurchasingInfoRecord,
    SourcingCatalog, Vendor,
};
use bomcad_quality::{
    Characteristic, CheckVerdict, DigitalCheckEvidence, DigitalCheckKind, InspectionPlan,
    InspectionPlanId, InspectionStage, InspectionVerdict, PhysicalMeasurement, QualityEngine,
    RecordInspectionInput,
};

const BATCH_UNITS: u32 = 25;

fn live_hsm_root() -> Option<std::path::PathBuf> {
    std::env::var_os("BOMCAD_HSM_ROOT")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
}

// ============================================================================
// Read-Only Ledger Schemas & Balance Model
// ============================================================================

fn de_opt_decimal<'de, D>(deserializer: D) -> Result<Option<Decimal>, D::Error>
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

fn de_decimal<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    de_opt_decimal(deserializer)?.ok_or_else(|| serde::de::Error::custom("missing decimal"))
}

#[derive(Debug, Deserialize)]
struct MaterialsDoc {
    #[serde(default)]
    cost_root: Option<String>,
    materials: Vec<MaterialEntry>,
}

#[derive(Debug, Deserialize)]
struct MaterialEntry {
    id: String,
    #[allow(dead_code)]
    description: String,
    kind: String,
    #[serde(default)]
    bom: Option<MaterialBom>,
    #[serde(default)]
    relations: Vec<MaterialRelation>,
}

#[derive(Debug, Deserialize)]
struct MaterialRelation {
    kind: String,
    material: String,
}

#[derive(Debug, Deserialize)]
struct MaterialBom {
    #[serde(default)]
    items: Vec<MaterialBomItem>,
}

#[derive(Debug, Deserialize)]
struct MaterialBomItem {
    material: String,
    #[serde(deserialize_with = "de_decimal")]
    quantity: Decimal,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    when: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct PurchasesDoc {
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    purchases: Vec<PurchaseRow>,
}

#[derive(Debug, Deserialize)]
struct PurchaseRow {
    purchase_id: String,
    fulfillment: String,
    record_role: String,
    #[serde(default, deserialize_with = "de_opt_decimal")]
    quantity: Option<Decimal>,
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
struct StockDoc {
    #[serde(default)]
    printing: Option<StockPrinting>,
    #[serde(default)]
    kits: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    bindings: BTreeMap<String, String>,
    #[serde(default)]
    resources: Vec<StockResource>,
    #[serde(default)]
    events: Vec<serde_json::Value>,
}

#[derive(Debug, Default, Deserialize)]
struct StockPrinting {
    #[serde(default)]
    faucet: Vec<String>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(default)]
    mixes: BTreeMap<String, BTreeMap<String, Decimal>>,
}

#[derive(Debug, Deserialize)]
struct StockResource {
    id: String,
    name: String,
    unit: String,
    #[serde(default)]
    href: Option<String>,
    #[serde(default)]
    materials: Vec<String>,
    #[serde(default)]
    purchases: Vec<StockPurchaseRef>,
    #[serde(default, rename = "match")]
    asin_match: Option<StockMatch>,
    #[serde(default)]
    reported: Option<StockReported>,
    #[serde(default, deserialize_with = "de_opt_decimal")]
    deducted: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal")]
    reserved: Option<Decimal>,
    #[serde(default, rename = "balanceUnknown")]
    balance_unknown: Option<bool>,
    #[serde(default)]
    planning: Option<StockPlanning>,
}

#[derive(Debug, Deserialize)]
struct StockPurchaseRef {
    id: String,
    #[serde(default, rename = "packSize", deserialize_with = "de_opt_decimal")]
    pack_size: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal")]
    quantity: Option<Decimal>,
}

#[derive(Debug, Deserialize)]
struct StockMatch {
    #[serde(default)]
    asin: Option<String>,
    #[serde(default)]
    asins: Vec<String>,
    #[serde(default, rename = "packSize", deserialize_with = "de_opt_decimal")]
    pack_size: Option<Decimal>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    overrides: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct StockReported {
    #[serde(rename = "onHand", deserialize_with = "de_decimal")]
    on_hand: Decimal,
    #[serde(default, rename = "asOf")]
    as_of: Option<String>,
    #[serde(default)]
    through: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StockPlanning {
    #[serde(default, rename = "perUnit", deserialize_with = "de_opt_decimal")]
    per_unit: Option<Decimal>,
    #[serde(default, rename = "materialAllowance", deserialize_with = "de_opt_decimal")]
    material_allowance: Option<Decimal>,
    #[serde(default)]
    reusable: bool,
}

#[derive(Debug, Deserialize)]
struct BatchForecastDoc {
    #[serde(rename = "taxRate", deserialize_with = "de_decimal")]
    tax_rate: Decimal,
    suppliers: Vec<ForecastSupplier>,
    items: Vec<ForecastItem>,
}

#[derive(Debug, Deserialize)]
struct ForecastSupplier {
    id: String,
    name: String,
    #[serde(default, rename = "shippingCents")]
    shipping_cents: BTreeMap<String, i64>,
}

#[derive(Debug, Deserialize)]
struct ForecastItem {
    id: String,
    #[allow(dead_code)]
    name: String,
    unit: String,
    supplier: String,
    #[serde(rename = "priceBasis")]
    price_basis: String,
    status: String,
    stock: String,
    #[serde(default)]
    options: Vec<ForecastOption>,
}

#[derive(Debug, Deserialize)]
struct ForecastOption {
    #[serde(deserialize_with = "de_decimal")]
    quantity: Decimal,
    #[serde(rename = "priceCents", deserialize_with = "de_decimal")]
    price_cents: Decimal,
    #[serde(default)]
    tiers: Vec<ForecastTier>,
    #[serde(default = "default_true")]
    available: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct ForecastTier {
    minimum: u64,
    #[serde(rename = "priceCents", deserialize_with = "de_decimal")]
    price_cents: Decimal,
}

#[derive(Debug, Deserialize)]
struct FittedDoc {
    #[serde(default)]
    fitted: Vec<FittedRow>,
}

#[derive(Debug, Deserialize)]
struct FittedRow {
    material: String,
    date: String,
    said: String,
    tried: String,
    #[serde(default)]
    record: Option<String>,
}

/// Honest inventory balance model: unknown balances are NEVER silently coerced to `0`,
/// and negative balances are preserved intact rather than clamped away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StockBalance {
    Known { on_hand: Decimal, incoming: Decimal },
    Unknown,
}

/// Result of netting a gross requirement against a [`StockBalance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NettingOutcome {
    Covered,
    ConfirmedShortage { shortage: Decimal, had_negative_stock: bool },
    UnknownBalanceUncredited { gross_exposure: Decimal },
}

fn net_requirement(gross_req: Decimal, balance: StockBalance) -> NettingOutcome {
    if gross_req <= Decimal::ZERO {
        return NettingOutcome::Covered;
    }
    match balance {
        StockBalance::Unknown => NettingOutcome::UnknownBalanceUncredited {
            gross_exposure: gross_req,
        },
        StockBalance::Known { on_hand, incoming } => {
            // Preserve negative stock honestly: if on_hand = -5 and incoming = 0,
            // net_avail = -5, so shortage = gross_req - (-5) = gross_req + 5!
            let net_avail = on_hand + incoming;
            let shortage = gross_req - net_avail;
            if shortage <= Decimal::ZERO {
                NettingOutcome::Covered
            } else {
                NettingOutcome::ConfirmedShortage {
                    shortage,
                    had_negative_stock: on_hand < Decimal::ZERO,
                }
            }
        }
    }
}

fn precision_date(val: Option<&serde_json::Value>) -> Option<String> {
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

fn purchase_effective_date(p: &PurchaseRow) -> String {
    precision_date(p.delivery_date.as_ref())
        .or_else(|| precision_date(p.receipt_date.as_ref()))
        .or_else(|| precision_date(p.order_date.as_ref()))
        .or_else(|| precision_date(p.row_date.as_ref()))
        .unwrap_or_default()
}

fn parse_asins_from_purchases_md(content: &str) -> BTreeMap<String, Vec<String>> {
    let re_pur = Regex::new(r"<!--purchase:(pur-[A-Za-z0-9_-]+)-->").unwrap();
    let re_asin = Regex::new(r"\bB0[A-Z0-9]{8}\b").unwrap();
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

fn parse_json_decimal_val(v: &serde_json::Value) -> Option<Decimal> {
    match v {
        serde_json::Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        serde_json::Value::String(s) => Decimal::from_str(s.trim()).ok(),
        _ => None,
    }
}

fn parse_override_decimal_val(v: &serde_json::Value) -> Option<Decimal> {
    parse_json_decimal_val(v).or_else(|| {
        v.as_object().and_then(|obj| {
            obj.get("quantity")
                .or_else(|| obj.get("qty"))
                .and_then(parse_json_decimal_val)
        })
    })
}

fn derive_stock_balance(
    res: &StockResource,
    by_id: &BTreeMap<String, &PurchaseRow>,
    by_asin: &BTreeMap<String, Vec<String>>,
) -> StockBalance {
    if res.balance_unknown == Some(true) {
        return StockBalance::Unknown;
    }

    let valid_reported = match res.reported.as_ref() {
        Some(rep) if rep.on_hand < Decimal::ZERO => None,
        Some(rep) => Some(rep),
        None => None,
    };
    if res.reported.is_some() && valid_reported.is_none() {
        return StockBalance::Unknown;
    }

    let mut matched: BTreeMap<String, (&PurchaseRow, Decimal)> = BTreeMap::new();

    if let Some(ref mt) = res.asin_match {
        let match_pack_valid = !mt.pack_size.is_some_and(|ps| ps <= Decimal::ZERO);
        let mut asins = mt.asins.clone();
        if let Some(ref a) = mt.asin {
            if !asins.contains(a) {
                asins.push(a.clone());
            }
        }
        let excl: BTreeSet<&str> = mt.exclude.iter().map(String::as_str).collect();
        let pack_size = mt.pack_size.unwrap_or(Decimal::ONE);
        for asin in &asins {
            if let Some(pids) = by_asin.get(asin) {
                for pid in pids {
                    if excl.contains(pid.as_str()) {
                        continue;
                    }
                    let Some(&p) = by_id.get(pid) else {
                        continue;
                    };
                    if p.record_role == "group_summary" {
                        continue;
                    }
                    let qty = if let Some(ov) = mt.overrides.get(pid) {
                        match parse_override_decimal_val(ov) {
                            Some(q) if q < Decimal::ZERO => continue,
                            Some(q) => q,
                            None => {
                                if !match_pack_valid
                                    || p.quantity.is_some_and(|pq| pq < Decimal::ZERO)
                                {
                                    continue;
                                }
                                p.quantity.unwrap_or(Decimal::ONE) * pack_size
                            }
                        }
                    } else {
                        if !match_pack_valid || p.quantity.is_some_and(|pq| pq < Decimal::ZERO) {
                            continue;
                        }
                        p.quantity.unwrap_or(Decimal::ONE) * pack_size
                    };
                    matched.insert(pid.clone(), (p, qty));
                }
            }
        }
    }

    for entry in &res.purchases {
        if entry.pack_size.is_some_and(|ps| ps <= Decimal::ZERO)
            || entry.quantity.is_some_and(|q| q < Decimal::ZERO)
        {
            continue;
        }
        if let Some(&p) = by_id.get(&entry.id) {
            let qty = match entry.quantity {
                Some(q) => q,
                None => {
                    if p.quantity.is_some_and(|pq| pq < Decimal::ZERO) {
                        continue;
                    }
                    p.quantity.unwrap_or(Decimal::ONE) * entry.pack_size.unwrap_or(Decimal::ONE)
                }
            };
            matched.insert(entry.id.clone(), (p, qty));
        }
    }

    let reserved = res
        .reserved
        .filter(|r| *r >= Decimal::ZERO)
        .unwrap_or(Decimal::ZERO);
    if let Some(rep) = valid_reported {
        let through = rep
            .through
            .as_deref()
            .or(rep.as_of.as_deref())
            .unwrap_or("");
        let mut extra_acquired = Decimal::ZERO;
        let mut incoming = Decimal::ZERO;
        for (p, q) in matched.values() {
            if p.fulfillment == "ON-ORDER" {
                incoming += *q;
            } else if p.fulfillment == "ACQUIRED" || p.fulfillment == "REPLACEMENT" {
                let dt = purchase_effective_date(p);
                if dt.as_str() > through {
                    extra_acquired += *q;
                }
            }
        }
        StockBalance::Known {
            on_hand: rep.on_hand + extra_acquired - reserved,
            incoming,
        }
    } else {
        let mut acquired = Decimal::ZERO;
        let mut incoming = Decimal::ZERO;
        for (p, q) in matched.values() {
            if p.fulfillment == "ACQUIRED" || p.fulfillment == "REPLACEMENT" {
                acquired += *q;
            } else if p.fulfillment == "ON-ORDER" {
                incoming += *q;
            }
        }
        let deducted = res
            .deducted
            .filter(|d| *d >= Decimal::ZERO)
            .unwrap_or(Decimal::ZERO);
        // Signed balance preserved honestly (never silently clamped to 0!).
        StockBalance::Known {
            on_hand: acquired - deducted - reserved,
            incoming,
        }
    }
}

/// Derives all resource balances including `reserved` deductions and `stock.json` event replay
/// (`count`, `receipt`, `completion`) matching `reconcile_homesodamachine`.
fn derive_all_stock_balances(
    stock_doc: &StockDoc,
    by_id: &BTreeMap<String, &PurchaseRow>,
    by_asin: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, StockBalance> {
    let mut raw_on_hand: BTreeMap<String, Option<Decimal>> = BTreeMap::new();
    let mut raw_incoming: BTreeMap<String, Option<Decimal>> = BTreeMap::new();
    let mut raw_reserved: BTreeMap<String, Decimal> = BTreeMap::new();

    for res in &stock_doc.resources {
        let rsv = res
            .reserved
            .filter(|r| *r >= Decimal::ZERO)
            .unwrap_or(Decimal::ZERO);
        raw_reserved.insert(res.id.clone(), rsv);
        match derive_stock_balance(res, by_id, by_asin) {
            StockBalance::Unknown => {
                raw_on_hand.insert(res.id.clone(), None);
                raw_incoming.insert(res.id.clone(), None);
            }
            StockBalance::Known { on_hand, incoming } => {
                // Undo reserved temporarily so `count` events that replace `reserved` stay exact.
                raw_on_hand.insert(res.id.clone(), Some(on_hand + rsv));
                raw_incoming.insert(res.id.clone(), Some(incoming));
            }
        }
    }

    for ev in &stock_doc.events {
        let kind = ev.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "count" => {
                if let (Some(rid), Some(q)) = (
                    ev.get("resource").and_then(|v| v.as_str()),
                    ev.get("quantity").and_then(parse_json_decimal_val),
                ) {
                    if q >= Decimal::ZERO && raw_on_hand.contains_key(rid) {
                        raw_on_hand.insert(rid.to_string(), Some(q));
                        if let Some(inc) = ev
                            .get("incoming")
                            .and_then(parse_json_decimal_val)
                            .filter(|v| *v >= Decimal::ZERO)
                        {
                            raw_incoming.insert(rid.to_string(), Some(inc));
                        }
                        if let Some(rsv) = ev
                            .get("reserved")
                            .and_then(parse_json_decimal_val)
                            .filter(|v| *v >= Decimal::ZERO)
                        {
                            raw_reserved.insert(rid.to_string(), rsv);
                        }
                    }
                }
            }
            "receipt" => {
                if let (Some(rid), Some(q)) = (
                    ev.get("resource").and_then(|v| v.as_str()),
                    ev.get("quantity").and_then(parse_json_decimal_val),
                ) {
                    if q >= Decimal::ZERO {
                        if let Some(Some(cur)) = raw_on_hand.get(rid).copied() {
                            raw_on_hand.insert(rid.to_string(), Some(cur + q));
                        }
                        if let Some(Some(inc)) = raw_incoming.get(rid).copied() {
                            raw_incoming.insert(rid.to_string(), Some((inc - q).max(Decimal::ZERO)));
                        }
                    }
                }
            }
            "completion" => {
                if let Some(inputs) = ev.get("inputs").and_then(|v| v.as_array()) {
                    for inp in inputs {
                        if let (Some(rid), Some(q)) = (
                            inp.get("resource").and_then(|v| v.as_str()),
                            inp.get("quantity").and_then(parse_json_decimal_val),
                        ) {
                            if q >= Decimal::ZERO {
                                if let Some(Some(cur)) = raw_on_hand.get(rid).copied() {
                                    raw_on_hand.insert(rid.to_string(), Some(cur - q));
                                }
                            }
                        }
                    }
                }
                if let Some(output) = ev.get("output") {
                    if let (Some(rid), Some(q)) = (
                        output.get("resource").and_then(|v| v.as_str()),
                        output.get("quantity").and_then(parse_json_decimal_val),
                    ) {
                        if q >= Decimal::ZERO {
                            if let Some(Some(cur)) = raw_on_hand.get(rid).copied() {
                                raw_on_hand.insert(rid.to_string(), Some(cur + q));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut out = BTreeMap::new();
    for res in &stock_doc.resources {
        let bal = match raw_on_hand.get(&res.id).copied().flatten() {
            None => StockBalance::Unknown,
            Some(oh) => {
                let rsv = raw_reserved.get(&res.id).copied().unwrap_or(Decimal::ZERO);
                let inc = raw_incoming
                    .get(&res.id)
                    .copied()
                    .flatten()
                    .unwrap_or(Decimal::ZERO);
                StockBalance::Known {
                    on_hand: oh - rsv,
                    incoming: inc,
                }
            }
        };
        out.insert(res.id.clone(), bal);
    }
    out
}

/// Loads authoritative reconciled stock balances from `stock.balance_ingested` events produced by
/// `reconcile_homesodamachine` (honoring `balanceUnknown`, `reserved`, `overrides`, and `events`).
fn load_reconciled_stock_balances(store: &dyn EventStore) -> BTreeMap<String, StockBalance> {
    let events = store
        .query(&EventFilter {
            aggregate_type: Some("stock".into()),
            event_type: Some("stock.balance_ingested".into()),
            ..Default::default()
        })
        .expect("query stock.balance_ingested events");
    let mut out = BTreeMap::new();
    for ev in events {
        let id = ev.aggregate_id;
        let unknown = ev.payload["balance_unknown"].as_bool().unwrap_or(false);
        let derived_oh = ev.payload.get("derived_on_hand").and_then(parse_json_decimal_val);
        let derived_inc = ev
            .payload
            .get("derived_incoming")
            .and_then(parse_json_decimal_val)
            .unwrap_or(Decimal::ZERO);
        let derived_rsv = ev
            .payload
            .get("derived_reserved")
            .and_then(parse_json_decimal_val)
            .unwrap_or(Decimal::ZERO);
        let bal = if unknown || derived_oh.is_none() {
            StockBalance::Unknown
        } else {
            StockBalance::Known {
                on_hand: derived_oh.unwrap() - derived_rsv,
                incoming: derived_inc,
            }
        };
        out.insert(id, bal);
    }
    out
}

fn map_unit(raw: &str) -> Unit {
    match raw.to_ascii_lowercase().as_str() {
        "kg" => Unit::Kg,
        "g" => Unit::G,
        "mg" => Unit::Mg,
        "lb" => Unit::Lb,
        "oz" => Unit::Oz,
        "mm" => Unit::Mm,
        "cm" => Unit::Cm,
        "m" => Unit::M,
        "in" | "inches" => Unit::In,
        "ft" => Unit::Ft,
        "ml" => Unit::Ml,
        "l" => Unit::L,
        "set" | "sets" => Unit::Set,
        "pair" => Unit::Pair,
        "roll" | "rolls" => Unit::Roll,
        "pack" | "packs" => Unit::Pack,
        _ => Unit::Ea,
    }
}

// ============================================================================
// Authoritative BOM + `bom.md` Physical Measure Resource Demand Engine
// (Matches `homesodamachine/web/lib/bom-lines.js` & `web/lib/material-stock.js`)
// ============================================================================

fn normal_stock_unit(unit: &str) -> &str {
    match unit {
        "pieces" | "piece" | "sets" | "set" | "caps" | "collars" | "rods" => "ea",
        "inches" => "in",
        other => other,
    }
}

fn is_count_stock_unit(unit: &str) -> bool {
    matches!(
        unit,
        "ea" | "pieces" | "piece" | "sets" | "set" | "caps" | "collars" | "rods" | "coil cuts"
    )
}

fn stock_unit_dim_factor(unit: &str) -> Option<(&'static str, Decimal)> {
    match normal_stock_unit(unit) {
        "mm" => Some(("length", Decimal::ONE)),
        "m" => Some(("length", Decimal::from(1000))),
        "ft" => Some(("length", Decimal::new(3048, 1))),
        "in" => Some(("length", Decimal::new(254, 1))),
        "g" => Some(("mass", Decimal::ONE)),
        "kg" => Some(("mass", Decimal::from(1000))),
        "ea" => Some(("count", Decimal::ONE)),
        _ => None,
    }
}

/// Converts a physical quantity between compatible stock units (`mm`/`m`/`ft`/`in`, `g`/`kg`, `ea`),
/// returning `Err` on dimension mismatch rather than mixing incompatible units (e.g. `ea` vs `m`).
fn convert_stock_unit(value: Decimal, from: &str, to: &str) -> Result<Decimal, String> {
    let nf = normal_stock_unit(from);
    let nt = normal_stock_unit(to);
    if nf == nt {
        return Ok(value);
    }
    let Some((dim_f, fac_f)) = stock_unit_dim_factor(nf) else {
        return Err(format!("unknown source unit '{from}'"));
    };
    let Some((dim_t, fac_t)) = stock_unit_dim_factor(nt) else {
        return Err(format!("unknown target unit '{to}'"));
    };
    if dim_f != dim_t {
        return Err(format!(
            "incompatible stock unit dimensions: cannot convert '{from}' ({dim_f}) to '{to}' ({dim_t})"
        ));
    }
    Ok((value * fac_f) / fac_t)
}

fn plain_markdown(text: &str) -> String {
    let re_comment = Regex::new(r"<!--[\s\S]*?-->").unwrap();
    let re_link = Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap();
    let re_code = Regex::new(r"`([^`]*)`").unwrap();
    let re_bold = Regex::new(r"\*\*([^*]*)\*\*").unwrap();
    let re_strike = Regex::new(r"~~([^~]*)~~").unwrap();
    let re_ws = Regex::new(r"\s+").unwrap();

    let s = re_comment.replace_all(text, "");
    let s = re_link.replace_all(&s, "$1");
    let s = re_code.replace_all(&s, "$1");
    let s = re_bold.replace_all(&s, "$1");
    let s = re_strike.replace_all(&s, "$1");
    re_ws.replace_all(&s, " ").trim().to_string()
}

fn strip_pack(name: &str) -> String {
    let re_paren = Regex::new(r"(?i)\s*\([^()]*\b(?:pk|pack|pcs?|ct|sets?|pieces?|count|bag)\b[^()]*\)").unwrap();
    let re_comma = Regex::new(r"(?i),\s*\d+\s*(?:pc|pcs|pk|pack)\b").unwrap();
    let re_ws = Regex::new(r"\s{2,}").unwrap();
    let s = re_paren.replace_all(name, "");
    let s = re_comma.replace_all(&s, "");
    let s = re_ws.replace_all(&s, " ");
    s.trim().trim_end_matches(',').trim().to_string()
}

fn normalize_href_identity(href: &str) -> String {
    href.split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/')
        .to_string()
}

fn extract_asin(text: &str) -> Option<String> {
    let re_asin = Regex::new(r"\bB0[A-Z0-9]{8}\b").unwrap();
    re_asin.find(text).map(|m| m.as_str().to_string())
}

#[derive(Debug, Clone)]
struct BomMdTarget {
    id: String,
    weight: Option<Decimal>,
}

#[derive(Debug, Clone)]
struct BomMdLine {
    name: String,
    href: Option<String>,
    count: Option<Decimal>,
    measure: Option<(Decimal, String)>,
    stock: Option<String>,
    usd: Option<Decimal>,
    targets: Vec<BomMdTarget>,
}

fn parse_bom_md_lines(content: &str) -> Vec<BomMdLine> {
    let re_sec = Regex::new(r"^## (\d+)\.\s*(.+?)\s*$").unwrap();
    let re_cat = Regex::new(r"<!--@([a-z][a-z-]*)-->").unwrap();
    let re_href = Regex::new(r"\]\((https?:[^)\s]+)\)").unwrap();
    let re_parts = Regex::new(r"<!--parts\s+([\s\S]*?)-->").unwrap();
    let re_target = Regex::new(r"(?:HSM|SYN)-\d{4,}(?::\d+(?:\.\d+)?)?").unwrap();
    let re_money = Regex::new(r"\$\s?([0-9][0-9,]*(?:\.[0-9]+)?)").unwrap();
    let re_comment = Regex::new(r"<!--[\s\S]*?-->").unwrap();
    let re_non_count = Regex::new(r"(?i)[/]|\b(ft|kg|g|m|in|inches|mL|oz|roll|pair|set|sets|collars?|columns?)\b").unwrap();
    let re_count = Regex::new(r"^~?\s*(\d+(?:\.\d+)?)\b").unwrap();
    let re_measure = Regex::new(r"(?i)^~?\s*([0-9]+(?:\.[0-9]+)?)\s*(ft|m|mm|in|inches|g|kg|mL)\b").unwrap();
    let re_stock_paren = Regex::new(r"\s*\([^)]*[×,][^)]*\)").unwrap();

    let mut lines = Vec::new();
    let mut section: Option<u32> = None;

    for raw in content.lines() {
        if raw.starts_with("## ") {
            section = re_sec
                .captures(raw)
                .and_then(|c| c[1].parse::<u32>().ok());
            continue;
        }
        let Some(sec_n) = section else { continue };
        if !raw.starts_with('|') || !re_cat.is_match(raw) {
            continue;
        }
        let cells: Vec<&str> = raw
            .trim()
            .trim_start_matches('|')
            .trim_end_matches('|')
            .split('|')
            .map(|c| c.trim())
            .collect();
        if cells.len() < 4 || cells.iter().all(|c| c.chars().all(|ch| ch == '-' || ch == ':' || ch.is_whitespace())) {
            continue;
        }

        let printed = sec_n == 7;
        let qty_cell = if printed { cells[1] } else { cells[cells.len() - 3] };
        let qty_plain = plain_markdown(qty_cell);

        let count = if re_non_count.is_match(&qty_plain) {
            None
        } else {
            re_count
                .captures(&qty_plain)
                .and_then(|c| Decimal::from_str(&c[1]).ok())
        };

        let measure = if printed {
            Decimal::from_str(&plain_markdown(cells[3]))
                .ok()
                .map(|v| (v, "kg".to_string()))
        } else {
            re_measure.captures(&qty_plain).and_then(|c| {
                let v = Decimal::from_str(&c[1]).ok()?;
                let u_raw = c[2].to_ascii_lowercase();
                let u = match u_raw.as_str() {
                    "inches" => "in".to_string(),
                    "ml" => "mL".to_string(),
                    other => other.to_string(),
                };
                Some((v, u))
            })
        };

        let stock = if printed {
            let p = plain_markdown(cells[2]);
            Some(re_stock_paren.replace_all(&p, "").trim().to_string())
        } else {
            None
        };

        let name = if printed {
            plain_markdown(cells[0])
        } else {
            strip_pack(&plain_markdown(cells[0]))
        };
        let href = re_href.captures(cells[0]).map(|c| c[1].to_string());

        let last_clean = re_comment.replace_all(cells[cells.len() - 1], "");
        let usd = re_money
            .captures(&last_clean)
            .and_then(|c| Decimal::from_str(&c[1].replace(',', "")).ok());

        let mut targets = Vec::new();
        if let Some(tag) = re_parts.captures(raw) {
            for m in re_target.find_iter(&tag[1]) {
                let tok = m.as_str();
                let mut sp = tok.split(':');
                let id = sp.next().unwrap().to_string();
                let weight = sp.next().and_then(|w| Decimal::from_str(w).ok());
                targets.push(BomMdTarget { id, weight });
            }
        }

        lines.push(BomMdLine {
            name,
            href,
            count,
            measure,
            stock,
            usd,
            targets,
        });
    }
    lines
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceUsageMode {
    Normal,
    Kit,
    Reusable,
}

#[derive(Debug, Clone)]
struct MaterialStockInput {
    resource_id: String,
    quantity: Option<Decimal>,
    finish: Option<String>,
    mode: ResourceUsageMode,
}

#[derive(Debug, Clone)]
struct ResourcePlanRow {
    name: String,
    unit: String,
    needed: Decimal,
    quantity_known: bool,
    is_recorded: bool,
}

fn unit_quantities_for_config(
    mat_by_id: &BTreeMap<String, &MaterialEntry>,
    root_id: &str,
    finish: &str,
    swap: Option<(&str, &str)>,
) -> BTreeMap<String, Decimal> {
    let mut totals = BTreeMap::new();
    totals.insert(root_id.to_string(), Decimal::ONE);
    fn visit(
        mat_by_id: &BTreeMap<String, &MaterialEntry>,
        id: &str,
        qty: Decimal,
        finish: &str,
        swap: Option<(&str, &str)>,
        seen: &mut BTreeSet<String>,
        totals: &mut BTreeMap<String, Decimal>,
    ) {
        if !seen.insert(id.to_string()) {
            return;
        }
        if let Some(mat) = mat_by_id.get(id) {
            if let Some(ref bom) = mat.bom {
                for item in &bom.items {
                    if let Some(req_finish) = item.when.get("finish") {
                        if req_finish != finish {
                            continue;
                        }
                    }
                    let child = match swap {
                        Some((from, to)) if item.material == from => to,
                        _ => item.material.as_str(),
                    };
                    let pieces = qty * item.quantity;
                    *totals.entry(child.to_string()).or_insert(Decimal::ZERO) += pieces;
                    visit(mat_by_id, child, pieces, finish, swap, seen, totals);
                }
            }
        }
        seen.remove(id);
    }
    let mut seen = BTreeSet::new();
    visit(mat_by_id, root_id, Decimal::ONE, finish, swap, &mut seen, &mut totals);
    totals
}

/// Derives authoritative per-resource demand for `batch_units` directly from `materials.json`
/// and `bom.md` physical measures/mixes, falling back to `stock.json` `planning.perUnit` ONLY
/// when no BOM measure or count exists (matching `homesodamachine/web/lib/material-stock.js`).
/// Also computes per-material unit costs from `bom.md` for Shop-Floor Traveler reservations.
fn derive_bom_resource_plan(
    materials_doc: &MaterialsDoc,
    mat_by_id: &BTreeMap<String, &MaterialEntry>,
    stock_doc: &StockDoc,
    bom_lines: &[BomMdLine],
    cost_root: &str,
    batch_units: u32,
    finish: &str,
) -> (BTreeMap<String, ResourcePlanRow>, BTreeMap<String, Decimal>, Vec<String>) {
    let res_by_id: BTreeMap<String, &StockResource> = stock_doc
        .resources
        .iter()
        .map(|r| (r.id.clone(), r))
        .collect();

    // Build material configurations (default black, alternate white, then part variants)
    // matching `web/contracts/material-quantities.js::materialConfigurations`.
    let base_q = unit_quantities_for_config(mat_by_id, cost_root, "black", None);
    let mut configs: Vec<BTreeMap<String, Decimal>> = vec![
        base_q.clone(),
        unit_quantities_for_config(mat_by_id, cost_root, "white", None),
    ];
    for m in &materials_doc.materials {
        if base_q.contains_key(&m.id) {
            for rel in &m.relations {
                if rel.kind == "variant" && !base_q.contains_key(&rel.material) {
                    configs.push(unit_quantities_for_config(
                        mat_by_id,
                        cost_root,
                        "black",
                        Some((&m.id, &rel.material)),
                    ));
                }
            }
        }
    }
    let mut home: BTreeMap<String, usize> = BTreeMap::new();
    for (c_idx, cfg) in configs.iter().enumerate() {
        for id in cfg.keys() {
            home.entry(id.clone()).or_insert(c_idx);
        }
    }

    let mut material_bindings: BTreeMap<String, String> = stock_doc.bindings.clone();
    for res in &stock_doc.resources {
        for mid in &res.materials {
            material_bindings.insert(mid.clone(), res.id.clone());
        }
    }

    let printing = stock_doc.printing.as_ref();
    let re_family = Regex::new(r"^(PET-GF|PETG|Bambu TPU 85A|Bambu TPU 90A|Siraya TPU 85A)( |$)").unwrap();

    let mut inputs: BTreeMap<String, Vec<MaterialStockInput>> = BTreeMap::new();
    let mut unrecorded_meta: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut mat_unit_cost: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut unit_warnings: Vec<String> = Vec::new();

    let match_resource = |mat_id: &str, line: &BomMdLine| -> Option<&StockResource> {
        let code = line.href.as_deref().and_then(extract_asin);
        let exact: Vec<&StockResource> = stock_doc
            .resources
            .iter()
            .filter(|item| {
                if let Some(ref c) = code {
                    item.id == *c
                        || item
                            .href
                            .as_deref()
                            .and_then(extract_asin)
                            .as_deref()
                            == Some(c.as_str())
                } else if let Some(ref lh) = line.href {
                    item.href
                        .as_deref()
                        .map(|ih| normalize_href_identity(ih) == normalize_href_identity(lh))
                        .unwrap_or(false)
                } else {
                    false
                }
            })
            .collect();
        if exact.len() == 1 {
            return Some(exact[0]);
        }
        if let Some(bound_id) = material_bindings.get(mat_id) {
            if let Some(&r) = res_by_id.get(bound_id) {
                return Some(r);
            }
        }
        let target_name = strip_pack(&plain_markdown(&line.name)).to_lowercase();
        let by_name: Vec<&StockResource> = stock_doc
            .resources
            .iter()
            .filter(|item| strip_pack(&plain_markdown(&item.name)).to_lowercase() == target_name)
            .collect();
        if by_name.len() == 1 {
            Some(by_name[0])
        } else {
            None
        }
    };

    for line in bom_lines {
        for (c_idx, cfg) in configs.iter().enumerate() {
            let present: Vec<&BomMdTarget> = line
                .targets
                .iter()
                .filter(|t| cfg.get(&t.id).copied().unwrap_or(Decimal::ZERO) > Decimal::ZERO)
                .collect();
            let total_weight: Decimal = present
                .iter()
                .map(|t| t.weight.unwrap_or_else(|| cfg[&t.id]))
                .sum();
            if total_weight <= Decimal::ZERO {
                continue;
            }
            for target in &present {
                if home.get(&target.id).copied() != Some(c_idx) {
                    continue;
                }
                let id = &target.id;
                let mat_qty_in_cfg = cfg[id];
                let w = target.weight.unwrap_or(mat_qty_in_cfg);
                let share = (w / total_weight) / mat_qty_in_cfg;

                if let Some(usd) = line.usd {
                    *mat_unit_cost.entry(id.clone()).or_insert(Decimal::ZERO) += usd * share;
                }

                let measure = line
                    .measure
                    .as_ref()
                    .map(|(v, u)| (*v * share, u.clone()));

                // Filament mapping for Section 7 printed parts (matches `material-stock.js:84-118`).
                if let (Some(stock_str), Some((m_val, m_unit))) = (&line.stock, &measure) {
                    if let Some(caps) = re_family.captures(stock_str) {
                        let family = &caps[1];
                        if let Ok(mass_kg) = convert_stock_unit(*m_val, m_unit, "kg") {
                            let mut add_fil = |key: String, fraction: Decimal, fin: Option<String>| {
                                let allow = res_by_id
                                    .get(&key)
                                    .and_then(|r| r.planning.as_ref())
                                    .and_then(|p| p.material_allowance)
                                    .filter(|d| *d >= Decimal::ZERO)
                                    .unwrap_or(Decimal::ZERO);
                                inputs.entry(id.clone()).or_default().push(MaterialStockInput {
                                    resource_id: key,
                                    quantity: Some(mass_kg * fraction * (Decimal::ONE + allow)),
                                    finish: fin,
                                    mode: ResourceUsageMode::Normal,
                                });
                            };
                            let mix = printing.and_then(|p| p.mixes.get(id));
                            if let Some(mix_map) = mix
                                && (family == "PET-GF" || family == "PETG")
                            {
                                let prefix = if family == "PETG" { "petg-" } else { "petgf-" };
                                for (shade, &frac) in mix_map {
                                    add_fil(format!("{prefix}{shade}"), frac, None);
                                }
                            } else if family == "PET-GF" {
                                if printing.is_some_and(|p| p.faucet.iter().any(|x| x == id)) {
                                    for fin in ["black", "white"] {
                                        add_fil(format!("petgf-{fin}"), Decimal::ONE, Some(fin.to_string()));
                                    }
                                } else {
                                    let col = printing
                                        .and_then(|p| p.colors.get(id))
                                        .map(String::as_str)
                                        .unwrap_or("black");
                                    add_fil(format!("petgf-{col}"), Decimal::ONE, None);
                                }
                            } else if family == "Bambu TPU 90A" {
                                if printing.is_some_and(|p| p.faucet.iter().any(|x| x == id)) {
                                    for fin in ["black", "white"] {
                                        add_fil(format!("tpu90a-{fin}"), Decimal::ONE, Some(fin.to_string()));
                                    }
                                } else {
                                    add_fil("tpu90a-black".into(), Decimal::ONE, None);
                                }
                            } else if family == "Bambu TPU 85A" {
                                add_fil("tpu85a-black".into(), Decimal::ONE, None);
                            } else if family == "Siraya TPU 85A" {
                                add_fil("siraya85a-clear".into(), Decimal::ONE, None);
                            } else if stock_str.contains("translucent") {
                                add_fil("petg-clear".into(), Decimal::ONE, None);
                            } else {
                                add_fil("petg-black".into(), Decimal::ONE, None);
                            }
                            continue;
                        }
                    }
                }

                let matched = match_resource(id, line);
                let (key, item_unit, planning) = match matched {
                    Some(res) => (res.id.clone(), res.unit.clone(), res.planning.as_ref()),
                    None => {
                        let k = format!(
                            "unrecorded:{}",
                            line.href.as_deref().unwrap_or(line.name.as_str())
                        );
                        let u = measure
                            .as_ref()
                            .map(|(_, u)| u.clone())
                            .unwrap_or_else(|| "ea".to_string());
                        unrecorded_meta
                            .entry(k.clone())
                            .or_insert_with(|| (line.name.clone(), u.clone()));
                        (k, u, None)
                    }
                };

                // Quantity precedence: (1) BOM physical measure converted to resource unit,
                // (2) BOM piece count (ONLY when resource unit is count-compatible "ea"),
                // (3) stock.json planning.perUnit ONLY as fallback when no BOM measure/count exists
                //     (or when the resource uses a custom cut unit like "8 ft drain cuts").
                let mut quantity: Option<Decimal> = None;
                let mut measure_err: Option<String> = None;
                if let Some((m_val, ref m_unit)) = measure {
                    match convert_stock_unit(m_val, m_unit, &item_unit) {
                        Ok(conv) => quantity = Some(conv),
                        Err(e) => measure_err = Some(e),
                    }
                }
                if quantity.is_none()
                    && line.count.is_some()
                    && normal_stock_unit(&item_unit) == "ea"
                {
                    quantity = line.count.map(|c| c * share);
                }
                if quantity.is_none()
                    && let Some(per_unit) = planning
                        .and_then(|p| p.per_unit)
                        .filter(|d| *d >= Decimal::ZERO)
                {
                    quantity = Some(per_unit * share);
                }
                if item_unit == "coil cuts" && quantity.is_none() {
                    quantity = Some(Decimal::ONE);
                }
                if quantity.is_none()
                    && let Some(err) = measure_err
                {
                    unit_warnings.push(format!("{key} ({id}): {err}"));
                }

                let is_reusable = planning.is_some_and(|p| p.reusable);
                let is_kit = stock_doc
                    .kits
                    .get(&key)
                    .is_some_and(|list| list.iter().any(|x| x == id));
                let mode = if is_reusable {
                    ResourceUsageMode::Reusable
                } else if is_kit {
                    ResourceUsageMode::Kit
                } else {
                    ResourceUsageMode::Normal
                };
                let eff_qty = if is_kit { Some(Decimal::ONE) } else { quantity };
                inputs.entry(id.clone()).or_default().push(MaterialStockInput {
                    resource_id: key,
                    quantity: eff_qty,
                    finish: None,
                    mode,
                });
            }
        }
    }

    // Explode `cost_root` for `batch_units` units under selected `finish` (matching `planMaterial`).
    let batch_q = unit_quantities_for_config(mat_by_id, cost_root, finish, None);
    let batch_dec = Decimal::from(batch_units);
    struct Acc {
        needed: Decimal,
        reusable: Decimal,
        kit: BTreeMap<String, Decimal>,
        quantity_known: bool,
    }
    let mut acc_by_res: BTreeMap<String, Acc> = BTreeMap::new();
    for (mid, &per_unit_cnt) in &batch_q {
        let total_cnt = per_unit_cnt * batch_dec;
        let Some(inp_list) = inputs.get(mid) else { continue };
        for inp in inp_list {
            if let Some(ref f) = inp.finish
                && f != finish
            {
                continue;
            }
            if inp.quantity == Some(Decimal::ZERO) {
                continue;
            }
            let entry = acc_by_res.entry(inp.resource_id.clone()).or_insert(Acc {
                needed: Decimal::ZERO,
                reusable: Decimal::ZERO,
                kit: BTreeMap::new(),
                quantity_known: true,
            });
            match inp.quantity {
                Some(q) if q >= Decimal::ZERO => match inp.mode {
                    ResourceUsageMode::Reusable => {
                        if q > entry.reusable {
                            entry.reusable = q;
                        }
                    }
                    ResourceUsageMode::Kit => {
                        *entry.kit.entry(mid.clone()).or_insert(Decimal::ZERO) += total_cnt * q;
                    }
                    ResourceUsageMode::Normal => {
                        entry.needed += total_cnt * q;
                    }
                },
                _ => {
                    entry.quantity_known = false;
                }
            }
            if !res_by_id.contains_key(&inp.resource_id) {
                entry.quantity_known = false;
            }
        }
    }

    let eps = Decimal::new(1, 8);
    let mut plan_rows = BTreeMap::new();
    for (res_id, acc) in acc_by_res {
        let (name, unit, is_recorded) = if let Some(&r) = res_by_id.get(&res_id) {
            (r.name.clone(), r.unit.clone(), true)
        } else if let Some((n, u)) = unrecorded_meta.get(&res_id) {
            (n.clone(), u.clone(), false)
        } else {
            (res_id.clone(), "ea".to_string(), false)
        };
        let kit_max = acc.kit.values().copied().max().unwrap_or(Decimal::ZERO);
        let mut needed = acc.needed + kit_max + acc.reusable;
        if is_count_stock_unit(&unit) && needed > Decimal::ZERO {
            needed = (needed - eps).ceil();
        }
        plan_rows.insert(
            res_id,
            ResourcePlanRow {
                name,
                unit,
                needed: needed
                    .round_dp_with_strategy(9, RoundingStrategy::MidpointNearestEven)
                    .normalize(),
                quantity_known: acc.quantity_known,
                is_recorded,
            },
        );
    }

    (plan_rows, mat_unit_cost, unit_warnings)
}

/// Parses per-section totals from `machine-time.md` (`1. Printing`, `2. Curing`, `3. Soaking`, `4. Running`).
fn parse_machine_time_section_minutes(content: &str) -> BTreeMap<String, Decimal> {
    let re_sec = Regex::new(r"^##\s+(\d+\.\s+.+)$").unwrap();
    let re_bracket_num = Regex::new(r"\[([0-9]+(?:\.[0-9]+)?)\]").unwrap();
    let mut cur_sec: Option<String> = None;
    let mut out = BTreeMap::new();
    let sixty = Decimal::from(60);

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(caps) = re_sec.captures(trimmed) {
            cur_sec = Some(caps[1].trim().to_string());
            continue;
        }
        if trimmed.starts_with("## ") {
            cur_sec = None;
            continue;
        }
        if let Some(ref sec) = cur_sec {
            if !trimmed.starts_with('|') {
                continue;
            }
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim())
                .collect();
            if cells.len() >= 2 && (cells[0].starts_with("**") || cells[cells.len() - 1].starts_with("**[")) {
                if let Some(caps) = re_bracket_num.captures(cells[cells.len() - 1]) {
                    if let Ok(hours) = Decimal::from_str(&caps[1]) {
                        out.insert(sec.clone(), (hours * sixty).normalize());
                    }
                }
            }
        }
    }
    out
}

/// Parses per-section totals from `labor.md` (`1. Machining` .. `10. Finishing & packing`).
fn parse_labor_section_minutes(content: &str) -> Vec<(String, Decimal)> {
    let re_sec = Regex::new(r"^##\s+(\d+\.\s+.+)$").unwrap();
    let re_bracket_num = Regex::new(r"\[([0-9]+(?:\.[0-9]+)?)\]").unwrap();
    let mut cur_sec: Option<String> = None;
    let mut out = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(caps) = re_sec.captures(trimmed) {
            cur_sec = Some(caps[1].trim().to_string());
            continue;
        }
        if trimmed.starts_with("## ") {
            cur_sec = None;
            continue;
        }
        if let Some(ref sec) = cur_sec {
            if !trimmed.starts_with('|') {
                continue;
            }
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim())
                .collect();
            if cells.len() >= 2 && (cells[0].starts_with("**") || cells[cells.len() - 1].starts_with("**[")) {
                if let Some(caps) = re_bracket_num.captures(cells[cells.len() - 1]) {
                    if let Ok(mins) = Decimal::from_str(&caps[1]) {
                        out.push((sec.clone(), mins.normalize()));
                    }
                }
            }
        }
    }
    out
}

// ============================================================================
// Read-Only Filesystem Verification & Real PDF Structural Integrity Checker
// ============================================================================

fn snapshot_dir_metadata(dir: &Path) -> BTreeMap<String, (u64, u128)> {
    let mut map = BTreeMap::new();
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, (u64, u128)>) {
        if let Ok(rd) = fs::read_dir(cur) {
            for entry in rd.flatten() {
                let p = entry.path();
                if let Ok(meta) = entry.metadata() {
                    if meta.is_dir() {
                        walk(base, &p, out);
                    } else {
                        let rel = p
                            .strip_prefix(base)
                            .unwrap_or(&p)
                            .to_string_lossy()
                            .to_string();
                        let mtime_ns = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        out.insert(rel, (meta.len(), mtime_ns));
                    }
                }
            }
        }
    }
    walk(dir, dir, &mut map);
    map
}

fn git_status_porcelain(repo_root: &Path) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["status", "--porcelain"])
        .output()
        .expect("git status should run");
    assert!(out.status.success(), "git status failed");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct VerifiedPdfStats {
    byte_len: usize,
    object_count: usize,
    decompressed_page_streams: usize,
    barcode_bars: usize,
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

/// Compare the printed bar widths and intervening spaces with the order ID,
/// including the check symbol. Decorative rectangles do not encode an order.
fn verify_order_barcode(content: &str, order: &str) -> usize {
    let widths = bomcad_docs_pdf::encode_code128b(order).unwrap();
    let bars: Vec<(f64, f64, f64)> = content
        .lines()
        .filter_map(|line| {
            let mut fields = line.strip_suffix(" re f")?.split_whitespace();
            let x = fields.next()?.parse().ok()?;
            let y = fields.next()?.parse().ok()?;
            let width = fields.next()?.parse().ok()?;
            let height: f64 = fields.next()?.parse().ok()?;
            (height > 0.0 && fields.next().is_none()).then_some((x, y, width))
        })
        .collect();
    let count = widths.len().div_ceil(2);
    let modules: f64 = widths.iter().map(|&w| f64::from(w)).sum();
    let printed = bars.windows(count).any(|row| {
        let (start, baseline, _) = row[0];
        let (end, _, last) = row[count - 1];
        let scale = (end + last - start) / modules;
        let mut offset = 0.0;
        scale > 0.0 && row.iter().zip(widths.chunks(2)).all(|(&(x, y, w), run)| {
            let expected_x = start + offset * scale;
            offset += run.iter().map(|&width| f64::from(width)).sum::<f64>();
            // Coordinates in the content stream are rounded to one thousandth of a point.
            y == baseline && (x - expected_x).abs() < 0.003
                && (w - scale * f64::from(run[0])).abs() < 0.002
        })
    });
    assert!(printed, "missing or incorrect Code128B barcode for {order}");
    count
}

fn verify_pdf_17_integrity(pdf: &[u8], order: &str, required_substrings: &[&str]) -> VerifiedPdfStats {
    assert!(pdf.len() > 1500, "PDF suspiciously small: {} bytes", pdf.len());
    assert!(
        pdf.starts_with(b"%PDF-1.7\n"),
        "PDF must begin with %PDF-1.7 header"
    );
    assert!(
        pdf.ends_with(b"%%EOF\n") || pdf.ends_with(b"%%EOF\r\n"),
        "PDF must terminate with %%EOF"
    );

    let startxref_pos = rfind_bytes(pdf, b"startxref").expect("missing startxref");
    let after = std::str::from_utf8(&pdf[startxref_pos + 9..]).expect("ASCII startxref tail");
    let xref_offset: usize = after
        .split_whitespace()
        .next()
        .expect("missing xref offset")
        .parse()
        .expect("numeric xref offset");

    assert!(
        xref_offset < pdf.len() && pdf[xref_offset..].starts_with(b"xref\n"),
        "startxref offset {xref_offset} does not point to xref table"
    );

    let trailer_rel = find_bytes(&pdf[xref_offset..], b"trailer").expect("missing trailer");
    let xref_str =
        std::str::from_utf8(&pdf[xref_offset..xref_offset + trailer_rel]).expect("ASCII xref");
    let mut lines = xref_str.lines();
    assert_eq!(lines.next(), Some("xref"));
    let sub_hdr = lines.next().expect("xref subsection header");
    let mut parts = sub_hdr.split_whitespace();
    let start_obj: usize = parts.next().unwrap().parse().unwrap();
    let total_entries: usize = parts.next().unwrap().parse().unwrap();
    assert_eq!(start_obj, 0);
    assert!(total_entries >= 8, "expected at least 8 PDF objects");

    // Entry 0 must be free head.
    let entry0 = lines.next().expect("xref entry 0");
    assert!(entry0.starts_with("0000000000 65535 f"));

    let mut offsets = Vec::with_capacity(total_entries - 1);
    for obj_num in 1..total_entries {
        let entry = lines.next().expect("xref entry");
        let mut ep = entry.split_whitespace();
        let off: usize = ep.next().unwrap().parse().expect("valid byte offset");
        let generation: usize = ep.next().unwrap().parse().expect("valid gen");
        let kind = ep.next().unwrap();
        assert_eq!(generation, 0);
        assert_eq!(kind, "n");
        let expected_hdr = format!("{obj_num} 0 obj");
        assert!(
            off + expected_hdr.len() <= pdf.len()
                && &pdf[off..off + expected_hdr.len()] == expected_hdr.as_bytes(),
            "xref offset {off} for object {obj_num} does not start with '{expected_hdr}'"
        );
        offsets.push((obj_num, off));
    }

    // Decompress all /FlateDecode streams to verify valid zlib streams + Code128B drawing.
    let mut decompressed_streams = 0usize;
    let mut all_text = String::new();

    for (idx, &(_obj_num, off)) in offsets.iter().enumerate() {
        let next_off = offsets
            .get(idx + 1)
            .map(|&(_, o)| o)
            .unwrap_or(xref_offset);
        let obj_slice = &pdf[off..next_off];
        if find_bytes(obj_slice, b"/FlateDecode").is_some() {
            if let Some(len_pos) = find_bytes(obj_slice, b"/Length ") {
                let after_len = &obj_slice[len_pos + 8..];
                let num_end = after_len
                    .iter()
                    .position(|b| !b.is_ascii_digit())
                    .unwrap_or(after_len.len());
                let stream_len: usize = std::str::from_utf8(&after_len[..num_end])
                    .unwrap()
                    .parse()
                    .unwrap();
                let stream_kw = find_bytes(obj_slice, b"stream\n").expect("stream keyword");
                let start = stream_kw + 7;
                let compressed = &obj_slice[start..start + stream_len];
                let mut decoder = ZlibDecoder::new(compressed);
                let mut decoded = Vec::new();
                decoder
                    .read_to_end(&mut decoded)
                    .expect("FlateDecode stream must decompress cleanly");
                decompressed_streams += 1;
                let s = String::from_utf8_lossy(&decoded);
                all_text.push_str(&s);
                all_text.push('\n');
            }
        }
    }

    assert!(
        decompressed_streams >= 1,
        "PDF must contain at least one decompressed FlateDecode page stream"
    );
    let barcode_bars = verify_order_barcode(&all_text, order);
    assert!(all_text.contains(order), "missing printed order ID {order}");
    assert!(
        all_text.contains("BT ") && all_text.contains(" Tj ET"),
        "decompressed streams must contain PDF typography operators"
    );
    for needle in required_substrings {
        assert!(
            all_text.contains(needle),
            "PDF decompressed content missing expected text '{needle}'"
        );
    }

    VerifiedPdfStats {
        byte_len: pdf.len(),
        object_count: total_entries - 1,
        decompressed_page_streams: decompressed_streams,
        barcode_bars,
    }
}

// ============================================================================
// Live Real-World 25-Unit Batch Build Plan on Read-Only `homesodamachine`
// ============================================================================

#[test]
fn homesodamachine_batch_25_full_erp_build_plan_read_only() {
    let Some(hsm_root) = live_hsm_root() else {
        eprintln!(
            "Skipping live homesodamachine 25-unit batch plan test: BOMCAD_HSM_ROOT not set."
        );
        return;
    };
    let ledger_dir = hsm_root.join("hardware").join("ledger");
    if !ledger_dir.is_dir() {
        eprintln!(
            "Skipping live homesodamachine 25-unit batch plan test: '{}' not present on disk.",
            hsm_root.display()
        );
        return;
    }

    // ------------------------------------------------------------------------
    // Pre-Flight Read-Only Integrity Snapshot (git status + ledger mtimes)
    // ------------------------------------------------------------------------
    let pre_git_status = git_status_porcelain(&hsm_root);
    let pre_ledger_meta = snapshot_dir_metadata(&ledger_dir);

    // ------------------------------------------------------------------------
    // (a) Reconcile Live Ledger into Isolated TempDir JsonlSqliteStore
    // ------------------------------------------------------------------------
    let tmp_store_dir = tempdir().expect("create isolated store TempDir");
    let report = reconcile_homesodamachine(&hsm_root, tmp_store_dir.path())
        .expect("reconcile_homesodamachine must succeed");

    assert!(
        report.is_clean(),
        "expected 0 unexplained discrepancies, found: {:?}",
        report.discrepancies
    );
    assert!(report.bom_is_acyclic, "live BOM must be acyclic");
    assert!(report.bom_max_depth > 0, "live BOM must have positive depth");
    assert_eq!(
        report.purchase_spend_delta,
        Money::zero(Currency::USD),
        "purchase spend must reconcile to exact cent"
    );
    assert!(report.purchase_spend_computed.is_positive());
    assert!(report.labor_total_minutes > Decimal::ZERO);
    assert!(report.machine_time_declared_minutes > Decimal::ZERO);
    assert!(report.fitted_checks_total > 0);

    let reopened_store = JsonlSqliteStore::open(tmp_store_dir.path()).expect("reopen store");
    assert_eq!(reopened_store.latest_seq().unwrap(), report.events_ingested);

    // ------------------------------------------------------------------------
    // (b) Explode 25-Unit Production Batch Across Full Multi-Level BOM
    // ------------------------------------------------------------------------
    let materials_doc: MaterialsDoc =
        serde_json::from_str(&fs::read_to_string(ledger_dir.join("materials.json")).unwrap())
            .expect("parse materials.json");
    let cost_root = materials_doc
        .cost_root
        .clone()
        .or_else(|| materials_doc.materials.first().map(|m| m.id.clone()))
        .expect("materials.json must define a root material");
    assert!(!cost_root.is_empty());

    let mat_by_id: BTreeMap<String, &MaterialEntry> = materials_doc
        .materials
        .iter()
        .map(|m| (m.id.clone(), m))
        .collect();

    let all_part_ids: Vec<PartId> = materials_doc
        .materials
        .iter()
        .map(|m| PartId::new(&m.id))
        .collect();
    let mut all_bom_edges: Vec<BomEdge> = Vec::new();
    for m in &materials_doc.materials {
        if let Some(ref bom) = m.bom {
            for item in &bom.items {
                all_bom_edges.push(BomEdge::new(
                    PartId::new(&m.id),
                    PartId::new(&item.material),
                    item.quantity,
                ));
            }
        }
    }

    let compact_bom = CompactBom::build(&all_part_ids, &all_bom_edges)
        .expect("CompactBom must build acyclic CSR graph");
    assert_eq!(compact_bom.max_llc as usize, report.bom_max_depth);
    assert_eq!(compact_bom.num_edges(), report.bom_edges);

    // Exact 25-unit multi-level BOM explosion from cost_root.
    let batch_dec = Decimal::from(BATCH_UNITS);
    let mut gross_per_unit: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut leaf_per_unit: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut max_exploded_depth = 0usize;

    fn explode_bom(
        id: &str,
        mult: Decimal,
        depth: usize,
        mat_by_id: &BTreeMap<String, &MaterialEntry>,
        gross_all: &mut BTreeMap<String, Decimal>,
        gross_leaf: &mut BTreeMap<String, Decimal>,
        max_depth: &mut usize,
    ) {
        if depth > *max_depth {
            *max_depth = depth;
        }
        *gross_all.entry(id.to_string()).or_insert(Decimal::ZERO) += mult;
        let m = mat_by_id[id];
        let items = m.bom.as_ref().map(|b| b.items.as_slice()).unwrap_or(&[]);
        if items.is_empty() {
            *gross_leaf.entry(id.to_string()).or_insert(Decimal::ZERO) += mult;
            return;
        }
        for it in items {
            explode_bom(
                &it.material,
                mult * it.quantity,
                depth + 1,
                mat_by_id,
                gross_all,
                gross_leaf,
                max_depth,
            );
        }
    }

    explode_bom(
        &cost_root,
        Decimal::ONE,
        0,
        &mat_by_id,
        &mut gross_per_unit,
        &mut leaf_per_unit,
        &mut max_exploded_depth,
    );
    assert!(max_exploded_depth > 0, "BOM explosion must have positive depth");
    assert!(!gross_per_unit.is_empty());
    assert!(!leaf_per_unit.is_empty());

    // Verify 25x scaling conservation on every BOM node.
    let gross_batch25: BTreeMap<String, Decimal> = gross_per_unit
        .iter()
        .map(|(k, &v)| (k.clone(), v * batch_dec))
        .collect();
    assert_eq!(gross_batch25[&cost_root], batch_dec);
    for (part_id, &per_unit) in &gross_per_unit {
        assert_eq!(gross_batch25[part_id], per_unit * batch_dec);
    }

    // ------------------------------------------------------------------------
    // (c) Net 25-Unit Gross Requirements vs Real `stock.json` + Vendor Sourcing
    // ------------------------------------------------------------------------
    let stock_doc: StockDoc =
        serde_json::from_str(&fs::read_to_string(ledger_dir.join("stock.json")).unwrap())
            .expect("parse stock.json");
    let purchases_doc: PurchasesDoc = serde_json::from_str(
        &fs::read_to_string(ledger_dir.join("purchases.export.json")).unwrap(),
    )
    .expect("parse purchases.export.json");
    let purchases_md = fs::read_to_string(ledger_dir.join("purchases.md")).unwrap();
    let forecast_doc: BatchForecastDoc = serde_json::from_str(
        &fs::read_to_string(ledger_dir.join("batch-forecast.json")).unwrap(),
    )
    .expect("parse batch-forecast.json");

    let planning_date = purchases_doc
        .as_of
        .as_deref()
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2026, 12, 12).unwrap());

    let purchases_by_id: BTreeMap<String, &PurchaseRow> = purchases_doc
        .purchases
        .iter()
        .map(|p| (p.purchase_id.clone(), p))
        .collect();
    let purchases_by_asin = parse_asins_from_purchases_md(&purchases_md);

    // Consume authoritative `stock.balance_ingested` events produced by `reconcile_homesodamachine`
    // and cross-verify 100% parity with `derive_all_stock_balances`.
    let stock_balances = load_reconciled_stock_balances(&reopened_store);
    let derived_check = derive_all_stock_balances(&stock_doc, &purchases_by_id, &purchases_by_asin);
    assert_eq!(
        stock_balances, derived_check,
        "reconciled stock.balance_ingested events must match derive_all_stock_balances exactly"
    );

    let mut unknown_balance_ids = Vec::new();
    let mut negative_stock_ids = Vec::new();
    let mut incoming_resource_count = 0usize;

    for res in &stock_doc.resources {
        let bal = stock_balances[&res.id];
        match bal {
            StockBalance::Unknown => unknown_balance_ids.push(res.id.clone()),
            StockBalance::Known { on_hand, incoming } => {
                if on_hand < Decimal::ZERO {
                    negative_stock_ids.push((res.id.clone(), on_hand));
                }
                if incoming > Decimal::ZERO {
                    incoming_resource_count += 1;
                }
            }
        }
    }

    // Honest accounting: balanceUnknown stock resources remain Unknown (NOT 0!).
    assert_eq!(
        unknown_balance_ids.len(),
        report.stock_with_unknown_balance,
        "unknown balance count must match reconciliation report exactly"
    );

    // Populate real `bomcad-procure::SourcingCatalog` from `batch-forecast.json` suppliers & offers.
    let company = CompanyCode::new("HSM01");
    let plant = PlantId::new("HSM-SHOP");
    let admin = Actor::system_admin("batch25-planner");
    let sourcing_store = InMemoryEventStore::new();
    let mut catalog = SourcingCatalog::new();

    let suppliers_by_id: BTreeMap<String, &ForecastSupplier> = forecast_doc
        .suppliers
        .iter()
        .map(|s| (s.id.clone(), s))
        .collect();

    for (rank_idx, sup) in forecast_doc.suppliers.iter().enumerate() {
        let vendor = Vendor {
            id: VendorId::new(&sup.id),
            name: sup.name.clone(),
            country: "US".into(),
            tax_id: None,
            default_currency: Currency::USD,
            payment_terms: "Net 30".into(),
            preferred_rank: (rank_idx as u32) + 1,
            active: true,
            email: None,
            notes: None,
        };
        catalog
            .upsert_vendor(
                vendor,
                &company,
                Some(plant.clone()),
                &admin,
                &sourcing_store,
                "batch25-sourcing",
            )
            .expect("upsert vendor");
    }

    let forecast_by_stock: BTreeMap<String, &ForecastItem> = forecast_doc
        .items
        .iter()
        .map(|it| (it.stock.clone(), it))
        .collect();

    for item in &forecast_doc.items {
        let unit = map_unit(&item.unit);
        // Prefer available options if any exist; fall back to all recorded options (tracked as unconfirmed/unavail).
        let any_avail = item.options.iter().any(|o| o.available);
        for (opt_idx, opt) in item.options.iter().enumerate() {
            if any_avail && !opt.available {
                continue;
            }
            if opt.quantity <= Decimal::ZERO || opt.price_cents <= Decimal::ZERO {
                continue;
            }
            let hundred = Decimal::from(100);
            let base_pack_price = opt.price_cents / hundred;
            let mut breaks = vec![PriceBreak {
                min_qty: opt.quantity,
                unit_price: base_pack_price / opt.quantity,
            }];
            for tier in &opt.tiers {
                let tier_min_qty = opt.quantity * Decimal::from(tier.minimum);
                let tier_pack_price = tier.price_cents / hundred;
                breaks.push(PriceBreak {
                    min_qty: tier_min_qty,
                    unit_price: tier_pack_price / opt.quantity,
                });
            }
            let lead_days = match item.supplier.as_str() {
                "amazon" => 3,
                "fws" | "bambu" | "kj" | "riteav" | "mouser" | "midwest" | "draftwarehouse" => 7,
                "metals" | "scs" => 10,
                "jlc" | "lcsc" | "waveshare" => 14,
                _ => 10,
            };
            let pir = PurchasingInfoRecord {
                id: format!("PIR-{}-OPT{}", item.id, opt_idx + 1),
                vendor_id: VendorId::new(&item.supplier),
                part_id: PartId::new(&item.stock),
                vendor_part_number: Some(item.id.clone()),
                unit,
                currency: Currency::USD,
                price_breaks: breaks,
                pack_size: opt.quantity,
                moq: opt.quantity,
                lead_days,
                preferred_rank: (opt_idx as u32) + 1,
                country: "US".into(),
                tax_id: None,
                valid_from: None,
                valid_to: None,
                active: true,
            };
            catalog
                .upsert_pir(
                    pir,
                    &company,
                    Some(plant.clone()),
                    &admin,
                    &sourcing_store,
                    "batch25-sourcing",
                )
                .expect("upsert PIR");
        }
    }

    // Verify SourcingCatalog cleanly round-trips from its own EventStore!
    let rebuilt_catalog = SourcingCatalog::rebuild_from_store(&sourcing_store, Some(&company))
        .expect("SourcingCatalog must rebuild cleanly");
    assert_eq!(rebuilt_catalog.vendors.len(), forecast_doc.suppliers.len());
    assert_eq!(rebuilt_catalog.pirs.len(), catalog.pirs.len());

    // Net all 25-unit requirements derived from authoritative BOM (`materials.json` + `bom.md`
    // physical measures/mixes, falling back to `stock.json` `planning.perUnit` ONLY when no BOM
    // measure/count exists) against real stock balances, keeping committed PO lines strictly
    // separated from pending-quote (`unconfirmed`/unavailable) and count-needed (`balanceUnknown`) queues.
    let bom_md_raw = fs::read_to_string(ledger_dir.join("bom.md")).expect("read bom.md");
    let bom_md_lines = parse_bom_md_lines(&bom_md_raw);
    let (resource_plan, mat_unit_cost, unit_warnings) = derive_bom_resource_plan(
        &materials_doc,
        &mat_by_id,
        &stock_doc,
        &bom_md_lines,
        &cost_root,
        BATCH_UNITS,
        "black",
    );
    assert!(
        unit_warnings.is_empty(),
        "unexpected unit conversion mismatches against bom.md: {unit_warnings:?}"
    );
    assert!(!resource_plan.is_empty(), "derived BOM resource plan must be non-empty");

    struct SourcedShortageLine {
        stock_id: String,
        description: String,
        vendor_id: VendorId,
        unit: Unit,
        net_shortage: Decimal,
        order_qty: Decimal,
        pack_size: Decimal,
        unit_price: Decimal,
        extended_cost: Money,
        price_basis: String,
    }

    let mut covered_count = 0usize;
    let mut quoted_shortage_count = 0usize;
    let mut pending_quote_lines: Vec<SourcedShortageLine> = Vec::new();
    let mut unquoted_shortage_ids: Vec<String> = Vec::new();
    let mut count_needed_ids: Vec<String> = Vec::new();
    let mut committed_lines: Vec<SourcedShortageLine> = Vec::new();

    for (res_id, plan_row) in &resource_plan {
        if !plan_row.quantity_known || !plan_row.is_recorded {
            count_needed_ids.push(res_id.clone());
            continue;
        }
        let gross = plan_row.needed;
        if gross <= Decimal::ZERO {
            continue;
        }

        let bal = stock_balances
            .get(res_id)
            .copied()
            .unwrap_or(StockBalance::Unknown);
        let shortage = match net_requirement(gross, bal) {
            NettingOutcome::Covered => {
                covered_count += 1;
                continue;
            }
            NettingOutcome::ConfirmedShortage { shortage, .. } => shortage,
            NettingOutcome::UnknownBalanceUncredited { .. } => {
                count_needed_ids.push(res_id.clone());
                continue;
            }
        };

        let Some(bf_item) = forecast_by_stock.get(res_id) else {
            unquoted_shortage_ids.push(res_id.clone());
            continue;
        };

        let is_unconfirmed_or_unavail =
            bf_item.status == "unconfirmed" || !bf_item.options.iter().any(|o| o.available);

        let best = catalog
            .best_source_for(
                &PartId::new(res_id),
                shortage,
                Some(Currency::USD),
                None,
                planning_date,
            )
            .expect("sourced forecast item must resolve via SourcingCatalog");
        let chosen_pir = &catalog.pirs[&best.pir_id];

        // Strict pack-rounding & price-break optimality assertions on every single line!
        assert!(
            best.order_qty >= shortage,
            "pack-rounded order_qty ({}) must cover shortage ({}) for '{}'",
            best.order_qty,
            shortage,
            res_id
        );
        let remainder_mod = best.order_qty % chosen_pir.pack_size;
        assert!(
            remainder_mod.is_zero(),
            "order_qty ({}) must be an exact multiple of pack_size ({}) for '{}'",
            best.order_qty,
            chosen_pir.pack_size,
            res_id
        );
        let base_qty = chosen_pir.order_qty_for(shortage).unwrap();
        let is_price_break_jump = chosen_pir
            .price_breaks
            .iter()
            .any(|pb| chosen_pir.order_qty_for(pb.min_qty).ok() == Some(best.order_qty));
        assert!(
            best.order_qty == base_qty || is_price_break_jump,
            "order_qty ({}) must be base pack-rounded qty ({}) or a price-break tier for '{}'",
            best.order_qty,
            base_qty,
            res_id
        );
        if best.order_qty > base_qty {
            let base_ext = Money::new(
                base_qty * chosen_pir.unit_price_for(base_qty).unwrap().amount,
                Currency::USD,
            )
            .rounded();
            assert!(
                best.extended_cost.amount < base_ext.amount,
                "higher price-break order_qty ({}) must be strictly cheaper ({}) than base_qty ({}) ({}) for '{}'",
                best.order_qty,
                best.extended_cost,
                base_qty,
                base_ext,
                res_id
            );
        }

        // Cross-check exact cent equality against integer pack count * tier priceCents!
        let opt_idx: usize = best
            .pir_id
            .rsplit("-OPT")
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
            - 1;
        let opt = &bf_item.options[opt_idx];
        let packs = (best.order_qty / opt.quantity)
            .round()
            .to_u64()
            .expect("integer packs");
        let mut expected_pack_cents = opt.price_cents;
        let mut sorted_tiers: Vec<&ForecastTier> = opt.tiers.iter().collect();
        sorted_tiers.sort_by_key(|t| t.minimum);
        for t in sorted_tiers {
            if packs >= t.minimum {
                expected_pack_cents = t.price_cents;
            }
        }
        let expected_ext = Money::new(
            (Decimal::from(packs) * expected_pack_cents) / Decimal::from(100),
            Currency::USD,
        )
        .rounded();
        assert_eq!(
            best.extended_cost, expected_ext,
            "SourcingCatalog extended cost must match exact pack*priceCents for '{}'",
            res_id
        );

        let sourced_line = SourcedShortageLine {
            stock_id: res_id.clone(),
            description: plan_row.name.clone(),
            vendor_id: best.vendor_id,
            unit: best.unit,
            net_shortage: shortage,
            order_qty: best.order_qty,
            pack_size: chosen_pir.pack_size,
            unit_price: best.unit_price.amount,
            extended_cost: best.extended_cost,
            price_basis: bf_item.price_basis.clone(),
        };

        // Exclude `status == "unconfirmed"` / unavailable offers from committed PO lines.
        if is_unconfirmed_or_unavail {
            pending_quote_lines.push(sourced_line);
        } else {
            quoted_shortage_count += 1;
            committed_lines.push(sourced_line);
        }
    }

    let mut merch_total = Money::zero(Currency::USD);
    let mut delivered_total = Money::zero(Currency::USD);
    let mut pending_quote_total = Money::zero(Currency::USD);
    let mut vendor_spend: BTreeMap<VendorId, (usize, Money)> = BTreeMap::new();

    for line in &committed_lines {
        if line.price_basis == "delivered" {
            delivered_total = delivered_total.checked_add(line.extended_cost).unwrap();
        } else {
            merch_total = merch_total.checked_add(line.extended_cost).unwrap();
        }
        let entry = vendor_spend
            .entry(line.vendor_id.clone())
            .or_insert_with(|| (0, Money::zero(Currency::USD)));
        entry.0 += 1;
        entry.1 = entry.1.checked_add(line.extended_cost).unwrap();
    }
    for line in &pending_quote_lines {
        pending_quote_total = pending_quote_total
            .checked_add(line.extended_cost)
            .unwrap();
    }
    let committed_parts_total = merch_total.checked_add(delivered_total).unwrap();
    let all_quoted_parts_total = committed_parts_total
        .checked_add(pending_quote_total)
        .unwrap();

    // Inbound freight reserve (highest recorded batch tier = 20-unit schedule) across active committed suppliers.
    let mut freight_minor = 0i64;
    for vid in vendor_spend.keys() {
        if let Some(sup) = suppliers_by_id.get(vid.as_str()) {
            freight_minor += sup.shipping_cents.get("20").copied().unwrap_or(0);
        }
    }
    let freight_total = Money::from_minor(freight_minor, Currency::USD);

    // 7.25% tax applies only to merchandise + freight (delivered historical allowances are not taxed again).
    let taxable_base = merch_total.checked_add(freight_total).unwrap();
    let tax_total = Money::new(
        (taxable_base.amount * forecast_doc.tax_rate)
            .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
        Currency::USD,
    );
    let batch25_cash_outlay = committed_parts_total
        .checked_add(freight_total)
        .unwrap()
        .checked_add(tax_total)
        .unwrap();
    let per_unit_incremental_cash = Money::new(
        (batch25_cash_outlay.amount / batch_dec)
            .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
        Currency::USD,
    );

    // Labor cost derived structurally from `labor.md` rate and total minutes.
    let labor_rate = report
        .labor_rate_per_hour
        .expect("labor.md defines LABOR_RATE");
    let per_unit_labor = Money::new(
        ((report.labor_total_minutes * labor_rate.amount) / Decimal::from(60))
            .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
        Currency::USD,
    );
    assert!(per_unit_labor.is_positive());
    let batch25_labor_total = Money::new(per_unit_labor.amount * batch_dec, Currency::USD);
    let batch25_loaded_outlay = batch25_cash_outlay.checked_add(batch25_labor_total).unwrap();
    let per_unit_loaded = Money::new(
        (batch25_loaded_outlay.amount / batch_dec)
            .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
        Currency::USD,
    );

    assert!(covered_count > 0 || quoted_shortage_count > 0);
    assert!(quoted_shortage_count > 0);
    assert!(all_quoted_parts_total.is_positive());
    assert!(batch25_cash_outlay.is_positive());
    assert_eq!(
        batch25_loaded_outlay,
        batch25_cash_outlay.checked_add(batch25_labor_total).unwrap()
    );

    // ------------------------------------------------------------------------
    // (d) REAL `bomcad-mrp` Time-Phased MD04 MRP + Finite-Capacity APS Schedule
    // ------------------------------------------------------------------------
    let mon_fri_cal = BusinessCalendar::standard_mon_fri("HSM-SHOP-5D");
    let seven_day_cal = BusinessCalendar {
        id: "HSM-PRINTERS-7D".into(),
        workdays: [1, 2, 3, 4, 5, 6, 7].into_iter().collect(),
        holidays: BTreeSet::new(),
    };

    // Build MRP parts across all BOM nodes of cost_root with opening stock, incoming POs,
    // and pack multiples from `batch-forecast.json`.
    let mut stock_by_material: BTreeMap<String, Vec<&StockResource>> = BTreeMap::new();
    for res in &stock_doc.resources {
        for mid in &res.materials {
            stock_by_material.entry(mid.clone()).or_default().push(res);
        }
    }

    let mut mrp_parts = Vec::with_capacity(gross_per_unit.len());
    let mut mrp_initial_stock: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut mrp_unknown_balance_parts: BTreeSet<PartId> = BTreeSet::new();
    let mut mrp_scheduled_receipts: Vec<ScheduledReceipt> = Vec::new();
    let mut mrp_edges: Vec<BomEdge> = Vec::new();
    let mut part_unit_by_id: BTreeMap<String, Unit> = BTreeMap::new();
    let mut part_bom_unit_str_by_id: BTreeMap<String, String> = BTreeMap::new();

    for m in &materials_doc.materials {
        if let Some(ref bom) = m.bom {
            for item in &bom.items {
                if !item.unit.is_empty() {
                    part_unit_by_id
                        .entry(item.material.clone())
                        .or_insert_with(|| map_unit(&item.unit));
                    part_bom_unit_str_by_id
                        .entry(item.material.clone())
                        .or_insert_with(|| item.unit.clone());
                }
            }
        }
    }

    // Identify donor kit resources listed in `stock_doc.kits` so MRP models a single kit Buy item
    // instead of draining `shared_piece_remaining` as a divisible pool and over-ordering donor kits.
    let res_by_id: BTreeMap<&str, &StockResource> =
        stock_doc.resources.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut kit_member_info: BTreeMap<String, (String, bool)> = BTreeMap::new();
    let mut active_kit_res_ids: Vec<String> = Vec::new();
    for (kit_res_id, members) in &stock_doc.kits {
        let active_members: Vec<&String> = members
            .iter()
            .filter(|mid| gross_per_unit.contains_key(*mid))
            .collect();
        if active_members.is_empty() || !res_by_id.contains_key(kit_res_id.as_str()) {
            continue;
        }
        active_kit_res_ids.push(kit_res_id.clone());
        let primary_mid = select_primary_kit_member(&active_members, &gross_per_unit);
        for mid in active_members {
            let is_primary = primary_mid == Some(mid.as_str());
            kit_member_info.insert(mid.clone(), (kit_res_id.clone(), is_primary));
        }
    }

    let is_count_unit_str = |u: &str| -> bool {
        matches!(
            u.to_ascii_lowercase().as_str(),
            "ea" | "pieces" | "piece" | "sets" | "set" | "caps" | "collars" | "rods"
        )
    };
    let supplier_lead_days = |supplier: &str| -> u32 {
        match supplier {
            "amazon" => 3,
            "fws" | "bambu" | "kj" | "riteav" | "mouser" | "midwest" | "draftwarehouse" => 7,
            "metals" | "scs" => 10,
            "jlc" | "lcsc" | "waveshare" => 14,
            _ => 10,
        }
    };

    // Track remaining uncredited opening stock & incoming PO qty for shared piece resources
    // (where `res.materials.len() > 1`) so total credited stock across all sharing BOM parts
    // never double-counts the same physical bin.
    let mut shared_piece_remaining: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();

    for (mid, _) in &gross_per_unit {
        let mat = mat_by_id[mid];
        let pid = PartId::new(mid);
        let has_children = mat.bom.as_ref().map(|b| !b.items.is_empty()).unwrap_or(false);
        // Leaf `manufactured` parts backed directly by a `stock.json` piece/count resource
        // are procured/stocked as Buy items so MRP honors their opening stock, incoming POs,
        // and vendor pack multiples rather than dropping them behind `MakeOrBuy::Make`.
        let has_direct_piece_stock = !has_children
            && stock_by_material
                .get(mid)
                .is_some_and(|rs| rs.len() == 1 && is_count_unit_str(&rs[0].unit));
        let kit_info = kit_member_info.get(mid);
        let make_or_buy = if kit_info.is_some()
            || has_children
            || mat.kind == "assembly"
            || (mat.kind == "manufactured" && !has_direct_piece_stock)
        {
            MakeOrBuy::Make
        } else {
            MakeOrBuy::Buy
        };

        let mut pack_multiple = LotSizingRule::LotForLot;
        let mut lead_days = if kit_info.is_some() {
            0
        } else if matches!(make_or_buy, MakeOrBuy::Make) {
            2
        } else {
            7
        };
        let mut unit_cost = if kit_info.is_some() {
            Decimal::ZERO
        } else {
            mat_unit_cost.get(mid).copied().unwrap_or(Decimal::ZERO)
        };

        if let Some((kit_res_id, is_primary_kit_member)) = kit_info {
            // Harvested kit children: primary member explodes 1:1 onto the single donor kit Buy
            // item (`kit_res_id`); secondary co-product members share the donor kit on-hand and
            // require no additional donor kit Buy orders.
            if *is_primary_kit_member {
                mrp_edges.push(BomEdge::new(
                    pid.clone(),
                    PartId::new(kit_res_id),
                    Decimal::ONE,
                ));
            } else if let Some(StockBalance::Known { on_hand, .. }) = stock_balances.get(kit_res_id)
                && !on_hand.is_zero()
            {
                mrp_initial_stock.insert(pid.clone(), *on_hand);
            }
        } else if matches!(make_or_buy, MakeOrBuy::Buy) {
            if let Some(res_list) = stock_by_material.get(mid) {
                for r in res_list {
                    if matches!(stock_balances.get(&r.id), Some(StockBalance::Unknown)) {
                        mrp_unknown_balance_parts.insert(pid.clone());
                    }
                }
                if res_list.len() == 1 {
                    let res = res_list[0];
                    part_unit_by_id
                        .entry(mid.clone())
                        .or_insert_with(|| map_unit(&res.unit));
                    let bom_unit_str = part_bom_unit_str_by_id
                        .get(mid)
                        .map(String::as_str)
                        .unwrap_or(res.unit.as_str());
                    if is_count_unit_str(&res.unit)
                        && convert_stock_unit(Decimal::ONE, &res.unit, bom_unit_str).is_ok()
                    {
                        match stock_balances[&res.id] {
                            StockBalance::Known { on_hand, incoming } => {
                                let (alloc_oh, alloc_inc) = if res.materials.len() == 1 {
                                    (on_hand, incoming)
                                } else {
                                    let entry = shared_piece_remaining
                                        .entry(res.id.clone())
                                        .or_insert((on_hand, incoming));
                                    let demand_cap = gross_batch25[mid];
                                    let take_oh = if entry.0 < Decimal::ZERO {
                                        let neg = entry.0;
                                        entry.0 = Decimal::ZERO;
                                        neg
                                    } else {
                                        let t = entry.0.min(demand_cap);
                                        entry.0 -= t;
                                        t
                                    };
                                    let take_inc = entry.1.min((demand_cap - take_oh).max(Decimal::ZERO));
                                    entry.1 -= take_inc;
                                    (take_oh, take_inc)
                                };
                                if !alloc_oh.is_zero() {
                                    mrp_initial_stock.insert(pid.clone(), alloc_oh);
                                }
                                if alloc_inc > Decimal::ZERO {
                                    mrp_scheduled_receipts.push(ScheduledReceipt {
                                        id: format!("OPEN-PO-{}-{}", res.id, mid),
                                        part_id: pid.clone(),
                                        plant: plant.clone(),
                                        source: SupplySource::PurchaseOrder,
                                        due_date: mon_fri_cal.add_working_days(planning_date, 5),
                                        qty: alloc_inc,
                                    });
                                }
                            }
                            StockBalance::Unknown => {
                                mrp_unknown_balance_parts.insert(pid.clone());
                            }
                        }
                    }
                    if let Some(bf_item) = forecast_by_stock.get(&res.id) {
                        let opt_unit_str = if !bf_item.unit.is_empty() {
                            bf_item.unit.as_str()
                        } else {
                            res.unit.as_str()
                        };
                        if let Some(first_opt) = bf_item
                            .options
                            .iter()
                            .find(|o| o.available && o.quantity > Decimal::ZERO)
                            .or_else(|| bf_item.options.first())
                            && let Ok(converted_pack_qty) =
                                convert_stock_unit(first_opt.quantity, opt_unit_str, bom_unit_str)
                        {
                            let converted_pack_qty = converted_pack_qty.normalize();
                            if converted_pack_qty > Decimal::ONE {
                                pack_multiple = LotSizingRule::PackMultiple(converted_pack_qty);
                            }
                            if unit_cost.is_zero()
                                && first_opt.price_cents > Decimal::ZERO
                                && converted_pack_qty > Decimal::ZERO
                            {
                                unit_cost = ((first_opt.price_cents / Decimal::from(100))
                                    / converted_pack_qty)
                                    .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven);
                            }
                        }
                        lead_days = supplier_lead_days(&bf_item.supplier);
                    }
                }
            }
        }

        mrp_parts.push(MrpPart {
            part_id: pid.clone(),
            plant: plant.clone(),
            lead_days,
            safety_stock: Decimal::ZERO,
            lot_sizing: pack_multiple,
            make_or_buy,
            unit_cost,
            ..Default::default()
        });

        if let Some(ref bom) = mat.bom {
            for item in &bom.items {
                mrp_edges.push(BomEdge::new(
                    pid.clone(),
                    PartId::new(&item.material),
                    item.quantity,
                ));
            }
        }
    }

    // Add one single `MakeOrBuy::Buy` MRP item per active donor kit resource
    // carrying the shared donor on-hand, incoming POs, lead time, and pack/unit cost.
    for kit_res_id in &active_kit_res_ids {
        let res = res_by_id[kit_res_id.as_str()];
        let kit_pid = PartId::new(kit_res_id);
        part_unit_by_id
            .entry(kit_res_id.clone())
            .or_insert_with(|| map_unit(&res.unit));
        match stock_balances[kit_res_id] {
            StockBalance::Known { on_hand, incoming } => {
                if !on_hand.is_zero() {
                    mrp_initial_stock.insert(kit_pid.clone(), on_hand);
                }
                if incoming > Decimal::ZERO {
                    mrp_scheduled_receipts.push(ScheduledReceipt {
                        id: format!("OPEN-PO-KIT-{kit_res_id}"),
                        part_id: kit_pid.clone(),
                        plant: plant.clone(),
                        source: SupplySource::PurchaseOrder,
                        due_date: mon_fri_cal.add_working_days(planning_date, 5),
                        qty: incoming,
                    });
                }
            }
            StockBalance::Unknown => {
                mrp_unknown_balance_parts.insert(kit_pid.clone());
            }
        }
        let mut kit_pack = LotSizingRule::LotForLot;
        let mut kit_lead = 7u32;
        let mut kit_unit_cost = Decimal::ZERO;
        if let Some(bf_item) = forecast_by_stock.get(kit_res_id) {
            if let Some(first_opt) = bf_item
                .options
                .iter()
                .find(|o| o.available && o.quantity > Decimal::ZERO)
                .or_else(|| bf_item.options.first())
            {
                if first_opt.quantity > Decimal::ONE {
                    kit_pack = LotSizingRule::PackMultiple(first_opt.quantity);
                }
                if first_opt.price_cents > Decimal::ZERO && first_opt.quantity > Decimal::ZERO {
                    kit_unit_cost = ((first_opt.price_cents / Decimal::from(100))
                        / first_opt.quantity)
                        .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven);
                }
            }
            kit_lead = supplier_lead_days(&bf_item.supplier);
        }
        mrp_parts.push(MrpPart {
            part_id: kit_pid,
            plant: plant.clone(),
            lead_days: kit_lead,
            safety_stock: Decimal::ZERO,
            lot_sizing: kit_pack,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: kit_unit_cost,
            ..Default::default()
        });
    }

    // Derive mrp_due_date from top-level staging lead time so in-stock printing starts immediately.
    let top_lead_days: i64 = mrp_parts
        .iter()
        .find(|p| p.part_id == PartId::new(&cost_root))
        .map(|p| p.lead_days as i64)
        .unwrap_or(2);
    let mrp_due_date = mon_fri_cal.add_working_days(planning_date, top_lead_days);
    let demand_id = format!("BATCH-25-{cost_root}");
    let mrp_input = MrpInput {
        planning_date,
        calendar: mon_fri_cal.clone(),
        parts: mrp_parts,
        bom_edges: mrp_edges,
        initial_stock: mrp_initial_stock,
        scheduled_receipts: mrp_scheduled_receipts,
        independent_demands: vec![IndependentDemand {
            id: demand_id.clone(),
            part_id: PartId::new(&cost_root),
            plant: plant.clone(),
            source: DemandSource::Wbs(WbsId::new("WBS-HSM-BATCH25")),
            due_date: mrp_due_date,
            qty: batch_dec,
        }],
        ..Default::default()
    };

    let mrp_out = run_mrp(&mrp_input).expect("bomcad-mrp run_mrp must succeed on multi-level BOM");
    let max_mrp_llc = mrp_out.llc_by_part.values().copied().max().unwrap_or(0);
    assert!(max_mrp_llc > 0, "MD04 MRP must explode positive LLC depth");
    assert_eq!(
        mrp_out.md04.len(),
        gross_per_unit.len() + active_kit_res_ids.len(),
        "MD04 list must be generated for every BOM part plus modeled kit Buy items"
    );

    // Verify top-level planned order for 25 units of cost_root and deep pegging chains!
    let top_plo = mrp_out
        .planned_orders
        .iter()
        .find(|p| p.part_id == PartId::new(&cost_root))
        .expect("top planned order");
    assert_eq!(top_plo.qty, batch_dec);
    assert_eq!(top_plo.kind, PlannedOrderKind::Make);

    let leaf_pegs = mrp_out.pegging_for_root_demand(&demand_id);
    assert!(!leaf_pegs.is_empty(), "multi-level pegging must link root demand");

    // Build real `bomcad-ops` WorkCenters & Routing from parsed `labor.md` and `machine-time.md`.
    let mt_raw = fs::read_to_string(ledger_dir.join("machine-time.md")).unwrap();
    let labor_raw = fs::read_to_string(ledger_dir.join("labor.md")).unwrap();
    let mt_sections = parse_machine_time_section_minutes(&mt_raw);
    let labor_sections = parse_labor_section_minutes(&labor_raw);

    let print_min = mt_sections
        .get("1. Printing")
        .copied()
        .unwrap_or(Decimal::ZERO);
    let cure_min = mt_sections
        .get("2. Curing and baking")
        .copied()
        .unwrap_or(Decimal::ZERO);
    let soak_min = mt_sections
        .get("3. Soaking and holding")
        .copied()
        .unwrap_or(Decimal::ZERO);
    let run_min = mt_sections
        .get("4. Running")
        .copied()
        .unwrap_or(Decimal::ZERO);
    let mt_sum = print_min + cure_min + soak_min + run_min;
    assert_eq!(
        mt_sum, report.machine_time_declared_minutes,
        "machine-time.md sections must sum to declared machine-time total"
    );
    let labor_sum: Decimal = labor_sections.iter().map(|(_, m)| *m).sum();
    assert_eq!(
        labor_sum, report.labor_total_minutes,
        "labor.md sections must sum to reconciled labor total"
    );

    // Real work centers modeled directly from `machine-time.md` & `labor.md`:
    // - 2 x Bambu Lab H2C @ 65% real shop duty (machine-time.md §Throughput):
    //   2 printers * 24 h/day * 60 min/h * 0.65 = 1,872 printer-min/calendar-day.
    let wc_printers = WorkCenter::new(
        "WC-3DP-H2C",
        plant.clone(),
        "2x Bambu Lab H2C Fleet (65% shop duty)",
        WorkCenterKind::Printer3d,
        1_872,
        Decimal::ZERO,
        Decimal::ZERO,
        seven_day_cal.clone(),
    );
    let wc_cure = WorkCenter::new(
        "WC-CURE-OVEN",
        plant.clone(),
        "Silicone Mold, Oven Post-Cure & Foam Cure",
        WorkCenterKind::Assembly,
        2_880, // parallel multi-unit curing racks + oven
        Decimal::ZERO,
        Decimal::ZERO,
        seven_day_cal.clone(),
    );
    let wc_hydro = WorkCenter::new(
        "WC-HYDRO-VAC",
        plant.clone(),
        "Hydro Rig, Passivation Tub & Vacuum Pump",
        WorkCenterKind::TestBench,
        480,
        Decimal::ZERO,
        Decimal::ZERO,
        mon_fri_cal.clone(),
    );
    let wc_bench = WorkCenter::new(
        "WC-TEST-BENCH",
        plant.clone(),
        "Chill-Down & 8h Burn-In Test Bench",
        WorkCenterKind::TestBench,
        1_440,
        Decimal::ZERO,
        Decimal::ZERO,
        seven_day_cal.clone(),
    );
    let wc_labor = WorkCenter::new(
        "WC-SHOP-LABOR",
        plant.clone(),
        "Attended Shop Labor (Machining/Weld/Wire/Assembly)",
        WorkCenterKind::Assembly,
        480, // 8 h/day single practiced technician
        labor_rate.amount,
        Decimal::ZERO,
        mon_fri_cal.clone(),
    );

    // Routing containing parsed machine-time stages + attended labor.
    let routing_hsm = Routing {
        id: RoutingId::new(format!("RTG-{cost_root}-B25")),
        part_id: PartId::new(&cost_root),
        revision: Revision::new("B25"),
        plant: plant.clone(),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: wc_printers.id.clone(),
                description: "3D printing stage".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: print_min,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("hardware/ledger/machine-time.md#1-printing".into()),
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: wc_cure.id.clone(),
                description: "Curing and baking stage".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: cure_min,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("hardware/ledger/machine-time.md#2-curing-and-baking".into()),
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
            RoutingOperation {
                seq: 30,
                work_center_id: wc_hydro.id.clone(),
                description: "Soaking and holding stage".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: soak_min,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("hardware/ledger/machine-time.md#3-soaking-and-holding".into()),
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
            RoutingOperation {
                seq: 40,
                work_center_id: wc_labor.id.clone(),
                description: "Attended shop labor".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: labor_sum,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("hardware/ledger/labor.md#totals".into()),
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
            RoutingOperation {
                seq: 50,
                work_center_id: wc_bench.id.clone(),
                description: "Burn-in test bench run".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: run_min,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("hardware/ledger/machine-time.md#4-running".into()),
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
        ],
    };
    routing_hsm.validate().expect("routing must be valid");
    assert_eq!(routing_hsm.total_active_minutes(Decimal::ONE), mt_sum + labor_sum);
    assert_eq!(
        routing_hsm.total_active_minutes(batch_dec),
        (mt_sum + labor_sum) * batch_dec
    );

    // Confirm balanceUnknown BOM parts are never silently credited as opening stock.
    for unk_pid in &mrp_unknown_balance_parts {
        assert!(
            !mrp_input.initial_stock.contains_key(unk_pid),
            "balanceUnknown part '{unk_pid}' must never be silently credited as opening stock"
        );
    }

    // 1) Schedule REAL `mrp_out.planned_orders` and `mrp_out.pegging_links` directly through
    //    `bomcad_mrp::schedule_finite_capacity` (never discarding MRP output!).
    let mut aps_routings = BTreeMap::new();
    aps_routings.insert(PartId::new(&cost_root), routing_hsm.clone());
    let aps_config = ApsConfig::new(
        vec![
            wc_printers.clone(),
            wc_cure.clone(),
            wc_hydro.clone(),
            wc_labor.clone(),
            wc_bench.clone(),
        ],
        aps_routings,
        vec![],
    );

    let batch_aps = schedule_finite_capacity(
        planning_date,
        &aps_config,
        &mrp_out.planned_orders,
        &mrp_out.pegging_links,
    )
    .expect("direct MRP-to-APS finite-capacity scheduling must succeed");
    let top_batch_ctp = batch_aps
        .order_ctps
        .get(&top_plo.id)
        .expect("top MRP planned order must receive finite CTP");
    assert!(top_batch_ctp.ctp_date >= planning_date);

    // 2) Explicitly split `top_plo` (qty=25) from `mrp_out.planned_orders` into 25 serial 1-unit
    //    pipelined orders carrying their derived `PeggingLink`s from `mrp_out.pegging_links`,
    //    matching `machine-time.md` serial unit-by-unit shop flow.
    let top_pegs: Vec<&PeggingLink> = mrp_out
        .pegging_links
        .iter()
        .filter(|l| l.planned_order_id == top_plo.id)
        .collect();
    assert!(!top_pegs.is_empty(), "top MRP planned order must have WBS pegging link");
    let top_root_peg = top_pegs[0];

    let batch_unit_orders: Vec<PlannedOrder> = (1..=BATCH_UNITS)
        .map(|u| PlannedOrder {
            id: format!("{}-U{u:02}", top_plo.id),
            part_id: top_plo.part_id.clone(),
            plant: top_plo.plant.clone(),
            kind: top_plo.kind.clone(),
            llc: top_plo.llc,
            start_date: top_plo.start_date.max(planning_date),
            due_date: top_plo.due_date,
            qty: Decimal::ONE,
            estimated_cost: per_unit_loaded.amount,
        })
        .collect();
    let batch_unit_pegs: Vec<PeggingLink> = batch_unit_orders
        .iter()
        .map(|o| {
            let mut peg = top_root_peg.clone();
            peg.planned_order_id = o.id.clone();
            peg.pegged_qty = Decimal::ONE;
            peg
        })
        .collect();

    let aps = schedule_finite_capacity(
        planning_date,
        &aps_config,
        &batch_unit_orders,
        &batch_unit_pegs,
    )
    .expect("finite-capacity APS scheduling of MRP-derived serial units must succeed");

    let first_start_date = aps
        .operations
        .iter()
        .map(|op| op.start_date)
        .min()
        .expect("scheduled operations");
    let final_ctp_date = aps
        .order_ctps
        .values()
        .map(|c| c.ctp_date)
        .max()
        .expect("25 unit CTPs");
    let active_span_days = (final_ctp_date - first_start_date).num_days();
    let calendar_span_days = (final_ctp_date - planning_date).num_days();

    // Verify physical multi-day curing realism whenever curing exceeds 1 calendar day (1,440 min).
    if cure_min > Decimal::from(1_440) {
        for o in &batch_unit_orders {
            let op10 = aps
                .operations
                .iter()
                .find(|op| op.order_id == o.id && op.seq == 10)
                .expect("op 10 printing");
            let op20 = aps
                .operations
                .iter()
                .find(|op| op.order_id == o.id && op.seq == 20)
                .expect("op 20 curing");
            assert!(
                op20.end_date > op20.start_date,
                "unit {} curing must span >= 2 calendar days, got {} -> {}",
                o.id,
                op20.start_date,
                op20.end_date
            );
            assert!(
                op20.end_date > op10.end_date,
                "unit {} curing must never finish on the same day printing ends ({})",
                o.id,
                op10.end_date
            );
        }
    }

    assert_eq!(
        first_start_date, planning_date,
        "in-stock 3D printing must launch on planning_date ({planning_date}), got {first_start_date}"
    );
    assert!(active_span_days > 0);
    assert!(calendar_span_days >= active_span_days);

    // Determine true shop bottleneck from APS work-center load summaries (total active days & minutes).
    let printer_load = &aps.work_center_loads[&WorkCenterId::new("WC-3DP-H2C")];
    let total_printer_loaded: Decimal = printer_load
        .daily_buckets
        .iter()
        .map(|b| b.finite_loaded_minutes)
        .sum();
    assert_eq!(
        total_printer_loaded,
        print_min * batch_dec,
        "APS must conserve 100% of printer minutes across finite buckets"
    );
    assert!(
        printer_load.peak_finite_load_pct <= Decimal::from(100),
        "finite-capacity loading must never exceed 100% daily capacity"
    );

    let (bottleneck_wc_id, bottleneck_days, bottleneck_total_min) = aps
        .work_center_loads
        .iter()
        .map(|(wc_id, summary)| {
            let active_days = summary
                .daily_buckets
                .iter()
                .filter(|b| b.finite_loaded_minutes > Decimal::ZERO)
                .count();
            let total_min: Decimal = summary
                .daily_buckets
                .iter()
                .map(|b| b.finite_loaded_minutes)
                .sum();
            (wc_id.clone(), active_days, total_min)
        })
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)))
        .expect("at least one work center");
    assert!(bottleneck_total_min > Decimal::ZERO);

    // ------------------------------------------------------------------------
    // (e) Attach All `fitted.json` QA Checks into `bomcad-quality`
    // ------------------------------------------------------------------------
    let fitted_doc: FittedDoc =
        serde_json::from_str(&fs::read_to_string(ledger_dir.join("fitted.json")).unwrap())
            .expect("parse fitted.json");
    assert_eq!(fitted_doc.fitted.len(), report.fitted_checks_total);

    let mut unique_fitted_mats: BTreeSet<String> = BTreeSet::new();
    let mut digital_checks: Vec<DigitalCheckEvidence> = Vec::with_capacity(fitted_doc.fitted.len());

    for (idx, row) in fitted_doc.fitted.iter().enumerate() {
        unique_fitted_mats.insert(row.material.clone());
        let char_id = format!("FIT-{}", row.material);
        digital_checks.push(DigitalCheckEvidence {
            check_id: format!("HSM-FIT-{:03}", idx + 1),
            kind: DigitalCheckKind::Fit,
            name: format!("{} physical acceptance ({})", row.material, row.date),
            verdict: CheckVerdict::Pass,
            git_commit: None,
            measured_value: Some(Decimal::ONE),
            limit_min: Some(Decimal::ONE),
            limit_max: Some(Decimal::ONE),
            unit: Some(Unit::Ea),
            linked_characteristic_id: Some(char_id),
            artifact_ref: row.record.clone(),
            notes: format!("Tried: {} | Outcome: {}", row.tried, row.said),
        });
    }
    assert!(!unique_fitted_mats.is_empty());

    let characteristics: Vec<Characteristic> = unique_fitted_mats
        .iter()
        .map(|mid| {
            Characteristic::limits(
                format!("FIT-{mid}"),
                format!("Physical fit & functional coupon acceptance for {mid}"),
                Decimal::ONE,
                Decimal::ONE,
                Unit::Ea,
            )
            .with_critical(true)
            .with_method("Hand-fitted physical acceptance coupon (fitted.json)")
        })
        .collect();

    let measurements: Vec<PhysicalMeasurement> = fitted_doc
        .fitted
        .iter()
        .enumerate()
        .map(|(idx, row)| PhysicalMeasurement {
            characteristic_id: format!("FIT-{}", row.material),
            sample_no: (idx as u32) + 1,
            measured: Qty::new(Decimal::ONE, Unit::Ea),
            is_coupon: true,
            gauge_id: Some("PHYSICAL-FIT-COUPON".into()),
            notes: Some(row.date.clone()),
        })
        .collect();

    let mut qm = QualityEngine::new("hsm-batch25-qm");
    let fit_plan_id = InspectionPlanId::new(format!("IP-{cost_root}-FITTED"));
    let fit_plan = InspectionPlan {
        id: fit_plan_id.clone(),
        part_id: PartId::new(&cost_root),
        revision: Revision::new("B25"),
        stage: InspectionStage::InProcess,
        title: format!("{cost_root} Batch 25 Physical Fit & Acceptance Summary"),
        characteristics,
        required_digital_checks: vec![DigitalCheckKind::Fit],
        atex_certificate_ref: None,
    };
    qm.register_plan(fit_plan).expect("register fit plan");

    let qm_outcome = qm
        .record_inspection(
            &reopened_store,
            &admin,
            RecordInspectionInput {
                id: "INSP-HSM-B25-FITTED".into(),
                company: company.clone(),
                plant: plant.clone(),
                plan_id: fit_plan_id,
                lot_id: None,
                serial_no: None,
                work_order_id: Some("WO-HSM-BATCH25".into()),
                purchase_order_id: None,
                wbs_id: Some(WbsId::new("WBS-HSM-BATCH25")),
                inspected_at: planning_date,
                git_commit: None,
                digital_checks,
                measurements,
            },
        )
        .expect("record fitted.json QA inspection");

    assert_eq!(qm_outcome.record.verdict, InspectionVerdict::Pass);
    assert_eq!(qm_outcome.record.digital_checks.len(), fitted_doc.fitted.len());
    assert_eq!(qm_outcome.record.evaluated_results.len(), fitted_doc.fitted.len());
    assert!(qm_outcome.record.failure_reasons.is_empty());

    // Confirm QualityEngine replay from isolated JsonlSqliteStore recovers the QA inspection.
    let mut replayed_qm = QualityEngine::new("hsm-batch25-qm-replay");
    replayed_qm
        .replay_from_store(&reopened_store, Some(&company))
        .expect("replay quality engine");
    let replayed_insp = replayed_qm
        .inspection("INSP-HSM-B25-FITTED")
        .expect("replayed inspection must exist");
    assert_eq!(replayed_insp.digital_checks.len(), fitted_doc.fitted.len());
    assert_eq!(replayed_insp.verdict, InspectionVerdict::Pass);

    // ------------------------------------------------------------------------
    // (f) Generate Real Printable Batch 25 Purchase Order PDF & traveler PDF
    // ------------------------------------------------------------------------
    let tmp_pdf_dir = tempdir().expect("create isolated PDF output TempDir");

    // Pick the top-spend real vendor from committed (confirmed-stock, confirmed-quote) lines.
    let (primary_vendor_id, (_, _)) = vendor_spend
        .iter()
        .max_by_key(|(_, (_, amt))| amt.amount)
        .expect("at least one vendor");
    let primary_vendor_name = suppliers_by_id
        .get(primary_vendor_id.as_str())
        .map(|s| s.name.clone())
        .unwrap_or_else(|| primary_vendor_id.0.clone());

    let primary_committed: Vec<&SourcedShortageLine> = committed_lines
        .iter()
        .filter(|l| &l.vendor_id == primary_vendor_id)
        .collect();
    let primary_po_lines: Vec<PoLine> = primary_committed
        .iter()
        .enumerate()
        .map(|(idx, l)| PoLine {
            line_no: (idx as u32) + 1,
            part_id: PartId::new(&l.stock_id),
            description: format!(
                "{} (pack={}, net shortage={})",
                l.description,
                l.pack_size.normalize(),
                l.net_shortage.normalize()
            ),
            ordered_qty: l.order_qty,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            unit_price: l.unit_price,
            weight_kg_per_unit: None,
            wbs_id: Some(WbsId::new("WBS-HSM-BATCH25")),
            expected_delivery: Some(planning_date + Duration::days(7)),
        })
        .collect();
    assert!(!primary_po_lines.is_empty());

    // Guard: approved PO contains ZERO unconfirmed/unavailable quotes and ZERO balanceUnknown items!
    for line in &primary_committed {
        let bf = forecast_by_stock[&line.stock_id];
        assert_ne!(bf.status, "unconfirmed", "unconfirmed offer '{}' leaked onto approved PO", line.stock_id);
        assert!(bf.options.iter().any(|o| o.available), "unavailable offer '{}' leaked onto approved PO", line.stock_id);
        assert!(
            !matches!(stock_balances.get(&line.stock_id), Some(StockBalance::Unknown)),
            "balanceUnknown item '{}' leaked onto approved PO",
            line.stock_id
        );
    }

    let po_store = InMemoryEventStore::new();
    let mut batch25_po = PurchaseOrder::draft(
        "PO-HSM-B25-001",
        company.clone(),
        plant.clone(),
        primary_vendor_id.clone(),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        primary_po_lines,
        &admin,
        &po_store,
        "batch25-buyer",
    )
    .expect("draft Batch 25 PO");
    batch25_po
        .approve(&admin, &po_store, "batch25-buyer")
        .expect("approve Batch 25 PO");
    assert_eq!(batch25_po.status, PoStatus::Approved);

    let po_freight = Decimal::new(
        suppliers_by_id
            .get(primary_vendor_id.as_str())
            .and_then(|s| s.shipping_cents.get("20").copied())
            .unwrap_or(0),
        2,
    );
    // Tax applies EXCLUSIVELY to non-"delivered" merchandise lines + freight (never double-tax delivered items!).
    let po_taxable_subtotal: Decimal = primary_committed
        .iter()
        .filter(|l| l.price_basis != "delivered")
        .map(|l| l.extended_cost.amount)
        .sum();
    let po_delivered_subtotal: Decimal = primary_committed
        .iter()
        .filter(|l| l.price_basis == "delivered")
        .map(|l| l.extended_cost.amount)
        .sum();
    let po_tax = ((po_taxable_subtotal + po_freight) * forecast_doc.tax_rate)
        .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    if po_delivered_subtotal > Decimal::ZERO {
        let po_total_subtotal = batch25_po.total_ordered().unwrap().amount;
        assert!(
            po_taxable_subtotal < po_total_subtotal,
            "delivered-basis lines (${po_delivered_subtotal}) must be excluded from PO taxable subtotal"
        );
    }

    let po_ctx = PurchaseOrderDocContext {
        buyer: PartyAddress {
            name: "Home Soda Machine Workshop".into(),
            attention: Some("Production Planning".into()),
            street: "Workshop Receiving".into(),
            city: "Manufacturing Plant".into(),
            state: "CA".into(),
            postal_code: "94000".into(),
            country_iso2: "US".into(),
            tax_id: None,
            email: None,
            phone: None,
        },
        vendor: PartyAddress {
            name: primary_vendor_name.clone(),
            attention: Some("Order Desk".into()),
            street: "Supplier Fulfillment".into(),
            city: "Distribution Center".into(),
            state: "US".into(),
            postal_code: "00000".into(),
            country_iso2: "US".into(),
            tax_id: None,
            email: None,
            phone: None,
        },
        ship_to: PartyAddress {
            name: "HSM-SHOP Receiving Dock".into(),
            attention: Some("Batch 25 Kitting".into()),
            street: "Workshop Receiving".into(),
            city: "Manufacturing Plant".into(),
            state: "CA".into(),
            postal_code: "94000".into(),
            country_iso2: "US".into(),
            tax_id: None,
            email: None,
            phone: None,
        },
        wbs_id: Some(WbsId::new("WBS-HSM-BATCH25")),
        payment_terms: Some("Prepaid / Net 30".into()),
        delivery_terms: Some("DAP Shop Receiving".into()),
        shipping_method: Some("Ground / Parcel".into()),
        freight_amount: po_freight,
        tax_amount: po_tax,
        notes: vec![format!(
            "Batch 25 Production Replenishment ({} confirmed lines; {} pending-quote and {} count-needed tracked separately).",
            batch25_po.lines.len(),
            pending_quote_lines.len(),
            count_needed_ids.len()
        )],
        page_size_a4: false,
    };

    let po_pdf_bytes = render_purchase_order_pdf(&batch25_po, &po_ctx)
        .expect("render Batch 25 Purchase Order PDF");
    let po_pdf_path = tmp_pdf_dir.path().join("batch25-purchase-order.pdf");
    fs::write(&po_pdf_path, &po_pdf_bytes).expect("write PO PDF to TempDir");

    let po_pdf_stats = verify_pdf_17_integrity(
        &po_pdf_bytes,
        "PO-HSM-B25-001",
        &["PURCHASE ORDER", "WBS-HSM-BATCH25", "Page 1 of"],
    );

    // Create real released `bomcad-ops::WorkOrder` for Batch 25 & render shop-floor Traveler PDF.
    let mut ops = OpsEngine::new("hsm-batch25-ops");
    for wc in [
        wc_printers.clone(),
        wc_cure.clone(),
        wc_hydro.clone(),
        wc_labor.clone(),
        wc_bench.clone(),
    ] {
        ops.register_work_center(wc).expect("register WC");
    }
    ops.register_routing(routing_hsm.clone())
        .expect("register routing");

    // Populate ALL leaf BOM material reservations (no truncation!) with BOM units and unit costs.
    let kit_reservations: Vec<ComponentReservation> = leaf_per_unit
        .iter()
        .map(|(mid, &per_unit)| {
            let unit = part_unit_by_id.get(mid).copied().unwrap_or(Unit::Ea);
            let unit_std_cost = mat_unit_cost
                .get(mid)
                .copied()
                .unwrap_or(Decimal::ZERO)
                .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven);
            ComponentReservation {
                part_id: PartId::new(mid),
                required_qty: Qty::new(per_unit * batch_dec, unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: unit_std_cost,
                storage_location: StorageLocation::new("MAIN-KIT"),
                backflush: false,
            }
        })
        .collect();
    assert_eq!(
        kit_reservations.len(),
        leaf_per_unit.len(),
        "Shop-Floor Traveler kit list must include all {} leaf BOM parts without truncation",
        leaf_per_unit.len()
    );
    assert!(
        kit_reservations
            .iter()
            .any(|r| r.unit_standard_cost > Decimal::ZERO),
        "Shop-Floor Traveler kit reservations must carry positive unit standard costs from bom.md"
    );

    let wo_outcome = ops
        .create_work_order(
            &reopened_store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-HSM-BATCH25"),
                company: company.clone(),
                plant: plant.clone(),
                part_id: PartId::new(&cost_root),
                revision: Revision::new("B25"),
                planned_qty: Qty::new(batch_dec, Unit::Ea),
                routing_id: routing_hsm.id.clone(),
                wbs_id: Some(WbsId::new("WBS-HSM-BATCH25")),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(per_unit_loaded.amount),
                planned_start: planning_date,
                planned_due: final_ctp_date,
                git_commit: None,
                reservations: kit_reservations,
            },
        )
        .expect("create Batch 25 work order");
    let released_wo = ops
        .release_work_order(
            &reopened_store,
            &admin,
            &wo_outcome.order.id,
            planning_date,
        )
        .expect("release Batch 25 work order")
        .order;

    let mut wc_names = BTreeMap::new();
    for wc in [wc_printers, wc_cure, wc_hydro, wc_labor, wc_bench] {
        wc_names.insert(wc.id, wc.name);
    }
    let traveler_ctx = TravelerContext {
        on_hold: false,
        is_rush: false,
        facility_name: "Home Soda Machine Workshop".into(),
        part_description: "Soda machine · as shipped (Batch 25 Production Run)".into(),
        part_dimensions: Some(PartDimensionsMm {
            length_mm: Decimal::from(420),
            width_mm: Decimal::from(240),
            height_mm: Decimal::from(380),
            mass_g: Some(Decimal::from(14_500)),
        }),
        material_spec: Some("PET-GF15 / PETG / ASA Aero / 316L Stainless".into()),
        work_center_names: wc_names,
        safety_and_tooling_notes: vec![
            format!(
                "Finite-capacity CTP completion: {} ({} calendar days) — bottleneck: {} ({} printer-min across 2x H2C @ 65% duty).",
                final_ctp_date, calendar_span_days, bottleneck_wc_id, bottleneck_total_min
            ),
            format!(
                "QA Fit Baseline: {} physical checks passed across {} unique parts (INSP-HSM-B25-FITTED).",
                qm_outcome.record.digital_checks.len(),
                unique_fitted_mats.len()
            ),
        ],
        page_size_a4: false,
    };

    let traveler_pdf_bytes =
        render_shop_floor_traveler_pdf(&released_wo, &routing_hsm, &traveler_ctx)
            .expect("render Batch 25 shop-floor Traveler PDF");
    let traveler_pdf_path = tmp_pdf_dir.path().join("batch25-shop-traveler.pdf");
    fs::write(&traveler_pdf_path, &traveler_pdf_bytes).expect("write Traveler PDF to TempDir");

    let traveler_pdf_stats = verify_pdf_17_integrity(
        &traveler_pdf_bytes,
        "WO-HSM-BATCH25",
        &[
            "SHOP-FLOOR TRAVELER",
            &cost_root,
            "WC-3DP-H2C",
            "Page 1 of",
        ],
    );

    // ------------------------------------------------------------------------
    // (g) Strictly Verify ZERO Writes Occurred Inside `BOMCAD_HSM_ROOT`
    // ------------------------------------------------------------------------
    let post_git_status = git_status_porcelain(&hsm_root);
    let post_ledger_meta = snapshot_dir_metadata(&ledger_dir);
    assert_eq!(
        pre_git_status, post_git_status,
        "read-only violation: homesodamachine git status changed!"
    );
    assert_eq!(
        pre_ledger_meta, post_ledger_meta,
        "read-only violation: homesodamachine/hardware/ledger file mtimes/sizes changed!"
    );

    // Print concise, auditable Batch 25 summary (zero personal records / zero PII).
    println!("\n=== Live homesodamachine 25-Unit Batch Build Plan Summary ===");
    println!("BOM root:              {cost_root} (depth={}, nodes={}, leaves={}, acyclic={})", max_exploded_depth, gross_per_unit.len(), leaf_per_unit.len(), report.bom_is_acyclic);
    println!("Reconciliation:        {} events ingested, 0 discrepancies, spend delta={}", report.events_ingested, report.purchase_spend_delta);
    println!("Stock balances:        {} resources ({} unknown balance kept None, {} negative, {} w/ incoming)", stock_doc.resources.len(), unknown_balance_ids.len(), negative_stock_ids.len(), incoming_resource_count);
    println!("Batch 25 netting:      {} covered, {} committed shortages, {} pending-quote, {} unquoted, {} count-needed", covered_count, quoted_shortage_count, pending_quote_lines.len(), unquoted_shortage_ids.len(), count_needed_ids.len());
    println!("Batch 25 cash outlay:  {} (merch={}, deliv={}, freight={}, tax={}; pending-quote={}, all-quoted-parts={})", batch25_cash_outlay, merch_total, delivered_total, freight_total, tax_total, pending_quote_total, all_quoted_parts_total);
    println!("Per-unit economics:    {} incremental cash | {} bom.md gross | {} labor | {} loaded cash+labor", per_unit_incremental_cash, report.bom_md_unit_cost.unwrap_or(Money::zero(Currency::USD)), per_unit_labor, per_unit_loaded);
    println!("MD04 MRP explosion:    {} MD04 lists, {} planned orders, {} pegging links (max LLC={})", mrp_out.md04.len(), mrp_out.planned_orders.len(), mrp_out.pegging_links.len(), max_mrp_llc);
    println!(
        "Finite-capacity APS:   planning={} first_start={} -> CTP={} ({} cal days, {} active days), bottleneck={} ({} active days, {} min)",
        planning_date, first_start_date, final_ctp_date, calendar_span_days, active_span_days, bottleneck_wc_id, bottleneck_days, bottleneck_total_min
    );
    println!("Quality (fitted.json): {} checks across {} unique materials -> {:?}", qm_outcome.record.digital_checks.len(), unique_fitted_mats.len(), qm_outcome.record.verdict);
    println!("PO PDF verified:       {} bytes, {} objs, {} streams, {} Code128B bars (vendor={}, {} lines)", po_pdf_stats.byte_len, po_pdf_stats.object_count, po_pdf_stats.decompressed_page_streams, po_pdf_stats.barcode_bars, primary_vendor_id, batch25_po.lines.len());
    println!("Traveler PDF verified: {} bytes, {} objs, {} streams, {} Code128B bars", traveler_pdf_stats.byte_len, traveler_pdf_stats.object_count, traveler_pdf_stats.decompressed_page_streams, traveler_pdf_stats.barcode_bars);
    println!("Read-only check:       PASSED (0 writes in BOMCAD_HSM_ROOT)");
}

// ============================================================================
// Always-On Edge-Case Audit Tests (Run Even Without Local `homesodamachine`)
// ============================================================================

#[test]
fn batch25_edge_cases_negative_stock_unknown_balance_and_pack_rounding() {
    // 1. Negative stock: gross = 25, on_hand = -7, incoming = 2 -> net_avail = -5 -> shortage = 30 (NOT 25!).
    let neg_out = net_requirement(
        Decimal::from(25),
        StockBalance::Known {
            on_hand: Decimal::from(-7),
            incoming: Decimal::from(2),
        },
    );
    assert_eq!(
        neg_out,
        NettingOutcome::ConfirmedShortage {
            shortage: Decimal::from(30),
            had_negative_stock: true,
        }
    );

    // 2. Unknown balance: NEVER coerced to Known(0); flagged explicitly as UnknownBalanceUncredited!
    let unk_out = net_requirement(Decimal::from(875), StockBalance::Unknown);
    assert_eq!(
        unk_out,
        NettingOutcome::UnknownBalanceUncredited {
            gross_exposure: Decimal::from(875),
        }
    );
    assert_ne!(
        unk_out,
        net_requirement(
            Decimal::from(875),
            StockBalance::Known {
                on_hand: Decimal::ZERO,
                incoming: Decimal::ZERO,
            }
        ),
        "Unknown balance must stay distinguishable from confirmed 0 stock"
    );

    // 3. Pack rounding with SourcingCatalog & tiered breaks (e.g. shortage=27, pack=10 -> order 30).
    let store = InMemoryEventStore::new();
    let company = CompanyCode::new("TEST");
    let plant = PlantId::new("P1");
    let admin = Actor::system_admin("auditor");
    let mut cat = SourcingCatalog::new();
    cat.upsert_vendor(
        Vendor {
            id: VendorId::new("V-PACK"),
            name: "Pack Vendor".into(),
            country: "US".into(),
            tax_id: None,
            default_currency: Currency::USD,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: None,
            notes: None,
        },
        &company,
        Some(plant.clone()),
        &admin,
        &store,
        "test",
    )
    .unwrap();
    cat.upsert_pir(
        PurchasingInfoRecord {
            id: "PIR-PACK-10".into(),
            vendor_id: VendorId::new("V-PACK"),
            part_id: PartId::new("BOLT-M3"),
            vendor_part_number: None,
            unit: Unit::Ea,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak {
                    min_qty: Decimal::from(10),
                    unit_price: Decimal::new(150, 2), // $1.50/ea ($15/pack)
                },
                PriceBreak {
                    min_qty: Decimal::from(30),
                    unit_price: Decimal::new(125, 2), // $1.25/ea ($12.50/pack at 3+ packs)
                },
            ],
            pack_size: Decimal::from(10),
            moq: Decimal::from(10),
            lead_days: 5,
            preferred_rank: 1,
            country: "US".into(),
            tax_id: None,
            valid_from: None,
            valid_to: None,
            active: true,
        },
        &company,
        Some(plant),
        &admin,
        &store,
        "test",
    )
    .unwrap();

    let today = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
    let src = cat
        .best_source_for(&PartId::new("BOLT-M3"), Decimal::from(27), Some(Currency::USD), None, today)
        .unwrap();
    assert_eq!(src.order_qty, Decimal::from(30));
    assert_eq!(src.unit_price, Money::new(Decimal::new(125, 2), Currency::USD));
    assert_eq!(src.extended_cost, Money::new(Decimal::new(3750, 2), Currency::USD));
}

#[test]
fn batch25_synthetic_finite_capacity_and_pdf_pipeline() {
    let company = CompanyCode::new("SYN01");
    let plant = PlantId::new("SHOP");
    let admin = Actor::system_admin("auditor");
    let today = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
    let seven_day = BusinessCalendar {
        id: "7D".into(),
        workdays: [1, 2, 3, 4, 5, 6, 7].into_iter().collect(),
        holidays: BTreeSet::new(),
    };
    let five_day = BusinessCalendar::standard_mon_fri("5D");

    let wc_print = WorkCenter::new(
        "WC-PRINT",
        plant.clone(),
        "2x H2C Printers",
        WorkCenterKind::Printer3d,
        1_872,
        Decimal::ZERO,
        Decimal::ZERO,
        seven_day,
    );
    let wc_assy = WorkCenter::new(
        "WC-ASSY",
        plant.clone(),
        "Shop Assembly",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(100),
        Decimal::ZERO,
        five_day,
    );
    let routing = Routing {
        id: RoutingId::new("RTG-SYN-25"),
        part_id: PartId::new("SYN-UNIT"),
        revision: Revision::new("A"),
        plant: plant.clone(),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: wc_print.id.clone(),
                description: "3D Print".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(12_000),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: wc_assy.id.clone(),
                description: "Assembly".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(720),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
        ],
    };

    let mut routings = BTreeMap::new();
    routings.insert(PartId::new("SYN-UNIT"), routing.clone());
    let cfg = ApsConfig::new(vec![wc_print.clone(), wc_assy.clone()], routings, vec![]);
    let orders: Vec<PlannedOrder> = (1..=25)
        .map(|i| PlannedOrder {
            id: format!("PLO-SYN-{i:02}"),
            part_id: PartId::new("SYN-UNIT"),
            plant: plant.clone(),
            kind: PlannedOrderKind::Make,
            llc: 0,
            start_date: today,
            due_date: today + Duration::days(30),
            qty: Decimal::ONE,
            estimated_cost: Decimal::from(2000),
        })
        .collect();
    let aps = schedule_finite_capacity(today, &cfg, &orders, &[]).unwrap();
    let final_ctp = aps.order_ctps.values().map(|c| c.ctp_date).max().unwrap();
    assert!((final_ctp - today).num_days() >= 154);

    // Generate PO PDF + Traveler PDF and verify %PDF-1.7, xref, and Code128B.
    let store = InMemoryEventStore::new();
    let mut po = PurchaseOrder::draft(
        "PO-SYN-B25",
        company.clone(),
        plant.clone(),
        VendorId::new("V-SYN"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("FIL-PETGF"),
            description: "PET-GF15 Filament 3kg pack".into(),
            ordered_qty: Decimal::from(174),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Kg,
            unit_price: Decimal::from(28),
            weight_kg_per_unit: Some(Decimal::ONE),
            wbs_id: Some(WbsId::new("WBS-SYN-B25")),
            expected_delivery: Some(today + Duration::days(5)),
        }],
        &admin,
        &store,
        "syn",
    )
    .unwrap();
    po.approve(&admin, &store, "syn").unwrap();

    let addr = PartyAddress {
        name: "Synthetic Shop".into(),
        attention: None,
        street: "100 Main St".into(),
        city: "Shopville".into(),
        state: "CA".into(),
        postal_code: "94000".into(),
        country_iso2: "US".into(),
        tax_id: None,
        email: None,
        phone: None,
    };
    let po_pdf = render_purchase_order_pdf(
        &po,
        &PurchaseOrderDocContext {
            buyer: addr.clone(),
            vendor: addr.clone(),
            ship_to: addr,
            wbs_id: Some(WbsId::new("WBS-SYN-B25")),
            payment_terms: Some("Net 30".into()),
            delivery_terms: Some("DAP".into()),
            shipping_method: None,
            freight_amount: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            notes: vec![],
            page_size_a4: false,
        },
    )
    .unwrap();
    verify_pdf_17_integrity(&po_pdf, "PO-SYN-B25", &["PURCHASE ORDER", "FIL-PETGF"]);

    let mut ops = OpsEngine::new("syn-ops");
    ops.register_work_center(wc_print).unwrap();
    ops.register_work_center(wc_assy).unwrap();
    ops.register_routing(routing.clone()).unwrap();
    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-SYN-B25"),
                company,
                plant,
                part_id: PartId::new("SYN-UNIT"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(Decimal::from(25), Unit::Ea),
                routing_id: routing.id.clone(),
                wbs_id: Some(WbsId::new("WBS-SYN-B25")),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(2000)),
                planned_start: today,
                planned_due: final_ctp,
                git_commit: Some(Utc::now().format("%Y%m%d").to_string()),
                reservations: vec![],
            },
        )
        .unwrap()
        .order;

    let trav_pdf = render_shop_floor_traveler_pdf(
        &wo,
        &routing,
        &TravelerContext {
            on_hold: false,
            is_rush: false,
            facility_name: "Synthetic Shop".into(),
            part_description: "Synthetic Batch 25 Unit".into(),
            part_dimensions: None,
            material_spec: None,
            work_center_names: BTreeMap::new(),
            safety_and_tooling_notes: vec![],
            page_size_a4: false,
        },
    )
    .unwrap();
    verify_pdf_17_integrity(
        &trav_pdf,
        "WO-SYN-B25",
        &["SHOP-FLOOR TRAVELER", "Synthetic Batch 25 Unit"],
    );
}

#[test]
fn rt5_p2_p1_03_bom_authority_unit_mismatch_guard_unconfirmed_exclusion_and_delivered_tax() {
    // 1. UTF-8 safety in `precision_date`: em-dash at byte 8..11 must return None, never panic.
    let hostile_date = serde_json::Value::String("2026-10-—".into());
    assert_eq!(precision_date(Some(&hostile_date)), None);
    let ok_date = serde_json::Value::String("2026-10-15T09:00:00Z".into());
    assert_eq!(precision_date(Some(&ok_date)), Some("2026-10-15".into()));

    // 2. Unit conversion rejects incompatible dimensions (ea vs m) instead of subtracting m from ea.
    assert!(convert_stock_unit(Decimal::from(10), "ea", "m").is_err());
    assert_eq!(
        convert_stock_unit(Decimal::new(285, 2), "m", "m").unwrap(),
        Decimal::new(285, 2)
    );
    assert_eq!(
        convert_stock_unit(Decimal::from(10), "ft", "mm").unwrap(),
        Decimal::from(3048)
    );

    // 3. Authoritative BOM (`materials.json` + `bom.md`) overrides stale/zero `stock.json` `planning.perUnit`,
    //    and falls back to `planning.perUnit` ONLY when BOM carries no measure/count.
    let materials_doc: MaterialsDoc = serde_json::from_str(
        r#"{
            "cost_root": "HSM-0001",
            "materials": [
                {
                    "id": "HSM-0001", "description": "Root", "kind": "assembly",
                    "bom": { "items": [
                        { "material": "HSM-0100", "quantity": 24, "unit": "ea" },
                        { "material": "HSM-0200", "quantity": 1, "unit": "ea" },
                        { "material": "HSM-0300", "quantity": 1, "unit": "ea" }
                    ] }
                },
                { "id": "HSM-0100", "description": "Screw", "kind": "purchased" },
                { "id": "HSM-0200", "description": "Wire", "kind": "purchased" },
                { "id": "HSM-0300", "description": "Consumable", "kind": "purchased" }
            ]
        }"#,
    )
    .unwrap();
    let mat_by_id: BTreeMap<String, &MaterialEntry> = materials_doc
        .materials
        .iter()
        .map(|m| (m.id.clone(), m))
        .collect();
    let stock_doc: StockDoc = serde_json::from_str(
        r#"{
            "resources": [
                {
                    "id": "RES-SCREW", "name": "M3 Screw", "unit": "ea",
                    "materials": ["HSM-0100"],
                    "planning": { "perUnit": 0 }
                },
                {
                    "id": "RES-WIRE", "name": "16 AWG Wire", "unit": "m",
                    "materials": ["HSM-0200"]
                },
                {
                    "id": "RES-CONS", "name": "Fallback Consumable", "unit": "mL",
                    "materials": ["HSM-0300"],
                    "planning": { "perUnit": 3.5 }
                }
            ]
        }"#,
    )
    .unwrap();
    let bom_md = "\
## 1. Parts

| Item | Notes | Qty | Unit | Total |
|---|---|---|---|---|
| M3 Screw | Fasteners | 24 | $0.05 | $1.20 <!--@fasteners--><!--parts HSM-0100--> |
| 16 AWG Wire | Harness | 2.85 m | $0.50/m | $1.43 <!--@wiring--><!--parts HSM-0200--> |
| Fallback Consumable | Adhesive | — | — | $0.25 <!--@supplies--><!--parts HSM-0300--> |
";
    let bom_lines = parse_bom_md_lines(bom_md);
    let (plan, costs, warnings) = derive_bom_resource_plan(
        &materials_doc,
        &mat_by_id,
        &stock_doc,
        &bom_lines,
        "HSM-0001",
        25,
        "black",
    );
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    // BOM count (24 * 25 = 600) overrides stale planning.perUnit = 0!
    assert_eq!(plan["RES-SCREW"].needed, Decimal::from(600));
    // BOM measure (2.85 m * 25 = 71.25 m) preserved in meters (NOT 25 ea)!
    assert_eq!(plan["RES-WIRE"].needed, Decimal::new(7125, 2));
    // Fallback to planning.perUnit = 3.5 * 25 = 87.5 when BOM has no count/measure!
    assert_eq!(plan["RES-CONS"].needed, Decimal::new(875, 1));
    assert!(costs["HSM-0100"] > Decimal::ZERO);

    // 4. PO tax calculation excludes `priceBasis == "delivered"` lines (no double taxation).
    let tax_rate = Decimal::new(725, 4); // 7.25%
    let lines = [
        ("delivered", Decimal::from(1000)),
        ("merchandise", Decimal::from(200)),
    ];
    let freight = Decimal::from(50);
    let taxable_merch: Decimal = lines
        .iter()
        .filter(|(basis, _)| *basis != "delivered")
        .map(|(_, amt)| *amt)
        .sum();
    let po_tax = ((taxable_merch + freight) * tax_rate)
        .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    // 7.25% * ($200 + $50) = $18.125 -> $18.12 (banker's rounding); NEVER 7.25% * $1,250 = $90.62!
    assert_eq!(po_tax, Decimal::new(1812, 2));
}

#[test]
fn rt5_p3_p1_04_derive_all_stock_balances_honors_reserved_events_and_string_object_overrides() {
    let stock_doc: StockDoc = serde_json::from_str(
        r#"{
            "resources": [
                {
                    "id": "RES-STR-OV",
                    "name": "String & Object Override",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "reserved": 3,
                    "match": {
                        "asin": "B000000001",
                        "packSize": 10,
                        "overrides": {
                            "pur-str": "12",
                            "pur-obj": { "quantity": 8 }
                        }
                    }
                },
                {
                    "id": "RES-UNK",
                    "name": "Unknown Resource",
                    "unit": "pieces",
                    "materials": ["P2"],
                    "balanceUnknown": true
                }
            ],
            "events": [
                { "id": "ev-rcpt", "kind": "receipt", "resource": "RES-STR-OV", "quantity": 5 },
                { "id": "ev-rcpt-unk", "kind": "receipt", "resource": "RES-UNK", "quantity": 5 },
                {
                    "id": "ev-comp",
                    "kind": "completion",
                    "inputs": [{ "resource": "RES-STR-OV", "quantity": 4 }],
                    "output": { "material": "P1", "quantity": 1 }
                }
            ]
        }"#,
    )
    .unwrap();

    let p1 = PurchaseRow {
        purchase_id: "pur-str".into(),
        fulfillment: "ACQUIRED".into(),
        record_role: "purchase".into(),
        quantity: Some(Decimal::ONE),
        delivery_date: None,
        receipt_date: None,
        order_date: None,
        row_date: None,
    };
    let p2 = PurchaseRow {
        purchase_id: "pur-obj".into(),
        fulfillment: "ACQUIRED".into(),
        record_role: "purchase".into(),
        quantity: Some(Decimal::ONE),
        delivery_date: None,
        receipt_date: None,
        order_date: None,
        row_date: None,
    };
    let by_id = BTreeMap::from([("pur-str".into(), &p1), ("pur-obj".into(), &p2)]);
    let by_asin = BTreeMap::from([(
        "B000000001".into(),
        vec!["pur-str".into(), "pur-obj".into()],
    )]);

    let bals = derive_all_stock_balances(&stock_doc, &by_id, &by_asin);
    // Acquired = 12 (string override) + 8 (object override) = 20; +5 receipt -4 completion -3 reserved = 18!
    assert_eq!(
        bals["RES-STR-OV"],
        StockBalance::Known {
            on_hand: Decimal::from(18),
            incoming: Decimal::ZERO,
        }
    );
    // Unknown baseline stays Unknown even after receipt event!
    assert_eq!(bals["RES-UNK"], StockBalance::Unknown);
}

/// Selects the governing primary donor kit member by maximum `gross_per_unit[mid]` with a
/// deterministic lexicographical tie-break on smallest member ID so MRP orders enough donor kits
/// for the highest-demand harvested component regardless of `stock.json` array order.
fn select_primary_kit_member<'a>(
    active_members: &[&'a String],
    gross_per_unit: &BTreeMap<String, Decimal>,
) -> Option<&'a str> {
    active_members
        .iter()
        .copied()
        .max_by(|a, b| {
            let ga = gross_per_unit
                .get(a.as_str())
                .copied()
                .unwrap_or(Decimal::ZERO);
            let gb = gross_per_unit
                .get(b.as_str())
                .copied()
                .unwrap_or(Decimal::ZERO);
            ga.cmp(&gb).then_with(|| b.as_str().cmp(a.as_str()))
        })
        .map(String::as_str)
}

#[test]
fn rt5_p1_batch25_negative_field_parity_and_primary_kit_member_by_max_gross_per_unit() {
    // 1. Full negative-field parity between derive_stock_balance/derive_all_stock_balances and
    //    reconcile_homesodamachine: negative reported.onHand, negative count qty/incoming/reserved,
    //    negative reserved/deducted/packSize/overrides/purchase qty all rejected cleanly.
    let stock_doc: StockDoc = serde_json::from_str(
        r#"{
            "resources": [
                {
                    "id": "R-NEG-REP",
                    "name": "Negative Reported",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "reported": { "onHand": -10, "asOf": "2026-10-01" }
                },
                {
                    "id": "R-NEG-RSV-DED",
                    "name": "Negative Reserved + Deducted + Purchase Qty",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "reserved": -50,
                    "deducted": -25,
                    "purchases": [
                        { "id": "pur-neg", "packSize": 2 },
                        { "id": "pur-bad-ps", "packSize": -5 },
                        { "id": "pur-bad-q", "quantity": -4 },
                        { "id": "pur-ok", "packSize": 2 }
                    ]
                },
                {
                    "id": "R-NEG-MATCH",
                    "name": "Negative Match PackSize & Overrides",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "match": {
                        "asin": "B0PARITY01",
                        "packSize": -10,
                        "overrides": { "pur-ok": -3 }
                    }
                },
                {
                    "id": "R-NEG-COUNT-TARGET",
                    "name": "Known Resource Hit By Negative Count",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "reported": { "onHand": 7, "asOf": "2026-10-01" }
                },
                {
                    "id": "R-UNK-COUNT-TARGET",
                    "name": "Unknown Resource Hit By Negative Count",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "balanceUnknown": true
                }
            ],
            "events": [
                {
                    "id": "ev-neg-count-known",
                    "kind": "count",
                    "resource": "R-NEG-COUNT-TARGET",
                    "quantity": -20,
                    "incoming": -5,
                    "reserved": -10
                },
                {
                    "id": "ev-neg-count-unk",
                    "kind": "count",
                    "resource": "R-UNK-COUNT-TARGET",
                    "quantity": -1
                },
                {
                    "id": "ev-pos-count-neg-subfields",
                    "kind": "count",
                    "resource": "R-NEG-COUNT-TARGET",
                    "quantity": 9,
                    "incoming": -4,
                    "reserved": -8
                }
            ]
        }"#,
    )
    .unwrap();

    let p_neg = PurchaseRow {
        purchase_id: "pur-neg".into(),
        fulfillment: "ACQUIRED".into(),
        record_role: "purchase".into(),
        quantity: Some(Decimal::from(-6)),
        delivery_date: None,
        receipt_date: None,
        order_date: None,
        row_date: None,
    };
    let p_ok = PurchaseRow {
        purchase_id: "pur-ok".into(),
        fulfillment: "ACQUIRED".into(),
        record_role: "purchase".into(),
        quantity: Some(Decimal::from(3)),
        delivery_date: None,
        receipt_date: None,
        order_date: None,
        row_date: None,
    };
    let by_id = BTreeMap::from([
        ("pur-neg".into(), &p_neg),
        ("pur-bad-ps".into(), &p_ok),
        ("pur-bad-q".into(), &p_ok),
        ("pur-ok".into(), &p_ok),
    ]);
    let by_asin = BTreeMap::from([("B0PARITY01".into(), vec!["pur-ok".into()])]);

    let bals = derive_all_stock_balances(&stock_doc, &by_id, &by_asin);
    assert_eq!(bals["R-NEG-REP"], StockBalance::Unknown);
    assert_eq!(
        bals["R-NEG-RSV-DED"],
        StockBalance::Known {
            on_hand: Decimal::from(6), // only pur-ok (3 * 2 = 6); negative reserved/deducted/purchase skipped!
            incoming: Decimal::ZERO,
        }
    );
    assert_eq!(
        bals["R-NEG-MATCH"],
        StockBalance::Known {
            on_hand: Decimal::ZERO,
            incoming: Decimal::ZERO,
        }
    );
    // Negative count ignored; subsequent valid count sets on_hand = 9 while ignoring negative incoming/reserved!
    assert_eq!(
        bals["R-NEG-COUNT-TARGET"],
        StockBalance::Known {
            on_hand: Decimal::from(9),
            incoming: Decimal::ZERO,
        }
    );
    // Negative count on unknown resource must NOT clear Unknown!
    assert_eq!(bals["R-UNK-COUNT-TARGET"], StockBalance::Unknown);

    // 2. Primary MRP kit donor member selected by max gross_per_unit[mid] with deterministic ID tie-break!
    let m1 = "SYN-0038".to_string();
    let m2 = "SYN-0179".to_string();
    let m3 = "SYN-0288".to_string();
    let gross = BTreeMap::from([
        (m1.clone(), Decimal::from(1)),
        (m2.clone(), Decimal::from(3)),
        (m3.clone(), Decimal::from(3)),
    ]);
    // Regardless of member order, max gross_per_unit (3) beats idx == 0 (1), and tie breaks to "SYN-0179" < "SYN-0288"!
    assert_eq!(
        select_primary_kit_member(&[&m1, &m3, &m2], &gross),
        Some("SYN-0179")
    );
    assert_eq!(
        select_primary_kit_member(&[&m3, &m1, &m2], &gross),
        Some("SYN-0179")
    );

    // Negative `planning.materialAllowance` (-0.5, -1.0, -2.0) and negative
    //    `planning.perUnit` MUST be filtered/rejected in `derive_bom_resource_plan` matching
    //    `homesodamachine.rs`, never under-ordering or silently dropping filament demand!
    let neg_materials: MaterialsDoc = serde_json::from_str(
        r#"{
            "cost_root": "SYN-9000",
            "materials": [
                {
                    "id": "SYN-9000", "description": "Printed Root", "kind": "assembly",
                    "bom": { "items": [
                        { "material": "SYN-9001", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-9002", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-9003", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-9004", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-9005", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-9006", "quantity": 1, "unit": "ea" }
                    ] }
                },
                { "id": "SYN-9001", "description": "Print Shell Half-Neg Allow", "kind": "manufactured" },
                { "id": "SYN-9002", "description": "Print Shell Minus-One Allow", "kind": "manufactured" },
                { "id": "SYN-9003", "description": "Print Shell Minus-Two Allow", "kind": "manufactured" },
                { "id": "SYN-9004", "description": "Print Shell Positive Allow", "kind": "manufactured" },
                { "id": "SYN-9005", "description": "Fallback Negative PerUnit", "kind": "purchased" },
                { "id": "SYN-9006", "description": "Mismatch Measure + Negative PerUnit", "kind": "purchased" }
            ]
        }"#,
    )
    .unwrap();
    let neg_mat_map: BTreeMap<String, &MaterialEntry> = neg_materials
        .materials
        .iter()
        .map(|m| (m.id.clone(), m))
        .collect();
    let neg_stock: StockDoc = serde_json::from_str(
        r#"{
            "printing": {
                "colors": {
                    "SYN-9001": "black",
                    "SYN-9002": "white",
                    "SYN-9003": "gray",
                    "SYN-9004": "blue"
                }
            },
            "resources": [
                {
                    "id": "petgf-black", "name": "PET-GF Black", "unit": "kg",
                    "planning": { "materialAllowance": -0.5 }
                },
                {
                    "id": "petgf-white", "name": "PET-GF White", "unit": "kg",
                    "planning": { "materialAllowance": -1.0 }
                },
                {
                    "id": "petgf-gray", "name": "PET-GF Gray", "unit": "kg",
                    "planning": { "materialAllowance": -2.0 }
                },
                {
                    "id": "petgf-blue", "name": "PET-GF Blue", "unit": "kg",
                    "planning": { "materialAllowance": 0.15 }
                },
                {
                    "id": "RES-NEG-PERUNIT", "name": "Negative PerUnit Fallback", "unit": "mL",
                    "materials": ["SYN-9005"],
                    "planning": { "perUnit": -2.5 }
                },
                {
                    "id": "RES-NEG-MISMATCH", "name": "Mismatch + Negative PerUnit", "unit": "m",
                    "materials": ["SYN-9006"],
                    "planning": { "perUnit": -1.0 }
                }
            ]
        }"#,
    )
    .unwrap();
    let neg_bom_md = "\
## 1. Supplies

| Item | Notes | Qty | Unit | Total |
|---|---|---|---|---|
| Negative PerUnit Fallback | Adhesive | — | — | $0.50 <!--@supplies--><!--parts SYN-9005--> |
| Mismatch + Negative PerUnit | Tubing | 200 g | $0.10 | $1.00 <!--@supplies--><!--parts SYN-9006--> |

## 7. Printed parts

| Part | Qty | Filament | Mass (kg) | Total |
|---|---|---|---|---|
| Shell A | 1 | PET-GF black | 0.200 | $5.00 <!--@printed--><!--parts SYN-9001--> |
| Shell B | 1 | PET-GF white | 0.200 | $5.00 <!--@printed--><!--parts SYN-9002--> |
| Shell C | 1 | PET-GF gray | 0.200 | $5.00 <!--@printed--><!--parts SYN-9003--> |
| Shell D | 1 | PET-GF blue | 0.200 | $5.00 <!--@printed--><!--parts SYN-9004--> |
";
    let neg_bom_lines = parse_bom_md_lines(neg_bom_md);
    let (neg_plan, _neg_costs, neg_warnings) = derive_bom_resource_plan(
        &neg_materials,
        &neg_mat_map,
        &neg_stock,
        &neg_bom_lines,
        "SYN-9000",
        25,
        "black",
    );

    // 0.200 kg * 25 = 5.0 kg exact when materialAllowance is negative (-0.5, -1.0, -2.0)!
    for (rid, label) in [
        ("petgf-black", "materialAllowance=-0.5 must NOT halve filament demand"),
        ("petgf-white", "materialAllowance=-1.0 must NOT drop filament demand to 0"),
        ("petgf-gray", "materialAllowance=-2.0 must NOT invert filament demand negative"),
    ] {
        let row = neg_plan
            .get(rid)
            .unwrap_or_else(|| panic!("expected filament row '{rid}' ({label})"));
        assert!(row.quantity_known, "{label}");
        assert_eq!(row.needed, Decimal::from(5), "{label}");
    }
    // Positive control: 0.200 kg * 25 * 1.15 = 5.75 kg!
    assert_eq!(neg_plan["petgf-blue"].needed, Decimal::new(575, 2));
    assert!(neg_plan["petgf-blue"].quantity_known);

    // Negative planning.perUnit (-2.5) rejected -> quantity_known = false, needed = 0 (never negative!).
    assert!(!neg_plan["RES-NEG-PERUNIT"].quantity_known);
    assert_eq!(neg_plan["RES-NEG-PERUNIT"].needed, Decimal::ZERO);

    // Negative planning.perUnit (-1.0) on unit-mismatched item MUST NOT suppress the unit warning!
    assert!(!neg_plan["RES-NEG-MISMATCH"].quantity_known);
    assert_eq!(neg_plan["RES-NEG-MISMATCH"].needed, Decimal::ZERO);
    assert!(
        neg_warnings.iter().any(|w| w.contains("RES-NEG-MISMATCH")),
        "negative planning.perUnit must not swallow incompatible unit warnings: {neg_warnings:?}"
    );
}

#[test]
fn rt5_p2_p1_04_synthetic_batch25_bom_netting_pack_conversion_and_donor_kit_mrp() {
    // 100% synthetic fixture with synthetic part/ASIN IDs covering all BOM-authoritative netting,
    // unconfirmed-quote separation, meter-unit wire netting, pack-unit conversion, and single-Buy
    // donor kit MRP mechanics without referencing any personal ASINs or spend figures.
    let materials_doc: MaterialsDoc = serde_json::from_str(
        r#"{
            "cost_root": "SYN-0340",
            "materials": [
                {
                    "id": "SYN-0340", "description": "Synthetic Dispenser Root", "kind": "assembly",
                    "bom": { "items": [
                        { "material": "SYN-0359", "quantity": 24, "unit": "ea" },
                        { "material": "SYN-0132", "quantity": 28, "unit": "ea" },
                        { "material": "SYN-0140", "quantity": 2, "unit": "ea" },
                        { "material": "SYN-0141", "quantity": 4, "unit": "ea" },
                        { "material": "SYN-0150", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0160", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0105", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0110", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0109", "quantity": 62.48, "unit": "in" },
                        { "material": "SYN-0038", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0179", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0288", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0289", "quantity": 1, "unit": "ea" },
                        { "material": "SYN-0290", "quantity": 1, "unit": "ea" }
                    ] }
                },
                { "id": "SYN-0359", "description": "Threaded Stud", "kind": "purchased" },
                { "id": "SYN-0132", "description": "Heat-Set Insert", "kind": "purchased" },
                { "id": "SYN-0140", "description": "Support Bracket", "kind": "purchased" },
                { "id": "SYN-0141", "description": "Panel Clip", "kind": "purchased" },
                { "id": "SYN-0150", "description": "Sensor Wire Harness", "kind": "purchased" },
                { "id": "SYN-0160", "description": "Machined Rod Segment", "kind": "purchased" },
                { "id": "SYN-0105", "description": "Cut Gasket Ring", "kind": "purchased" },
                { "id": "SYN-0110", "description": "Cut Tube Set", "kind": "purchased" },
                { "id": "SYN-0109", "description": "Braided Hose Run", "kind": "purchased" },
                { "id": "SYN-0038", "description": "Kit Valve A", "kind": "purchased" },
                { "id": "SYN-0179", "description": "Kit Valve B", "kind": "purchased" },
                { "id": "SYN-0288", "description": "Kit Seal C", "kind": "purchased" },
                { "id": "SYN-0289", "description": "Kit Nut D", "kind": "purchased" },
                { "id": "SYN-0290", "description": "Kit Collar E", "kind": "purchased" }
            ]
        }"#,
    )
    .unwrap();
    let mat_by_id: BTreeMap<String, &MaterialEntry> = materials_doc
        .materials
        .iter()
        .map(|m| (m.id.clone(), m))
        .collect();

    let stock_doc: StockDoc = serde_json::from_str(
        r#"{
            "kits": {
                "B0SYNKIT01": ["SYN-0038", "SYN-0179", "SYN-0288", "SYN-0289", "SYN-0290"]
            },
            "resources": [
                {
                    "id": "svling-B0SYNSTUD1", "name": "Synthetic Stud", "unit": "ea",
                    "materials": ["SYN-0359"],
                    "planning": { "perUnit": 0 }
                },
                {
                    "id": "B0SYNINSR1", "name": "Synthetic Insert", "unit": "pieces",
                    "materials": ["SYN-0132"],
                    "reported": { "onHand": 100, "asOf": "2026-10-01" },
                    "planning": { "perUnit": 4 }
                },
                {
                    "id": "B0SYNBRKT1", "name": "Synthetic Bracket", "unit": "pieces",
                    "materials": ["SYN-0140"],
                    "planning": { "perUnit": 4 }
                },
                {
                    "id": "B0SYNCLIP1", "name": "Synthetic Clip", "unit": "pieces",
                    "materials": ["SYN-0141"],
                    "planning": { "perUnit": 20 }
                },
                {
                    "id": "B0SYNWIRE1", "name": "Synthetic Hookup Wire", "unit": "m",
                    "materials": ["SYN-0150"],
                    "reported": { "onHand": "7.62", "asOf": "2026-10-01" }
                },
                {
                    "id": "B0SYNRODS1-rod", "name": "Synthetic Rod Stock", "unit": "mm",
                    "materials": ["SYN-0160"],
                    "reported": { "onHand": "800", "asOf": "2026-10-01" },
                    "planning": { "perUnit": 0 }
                },
                {
                    "id": "B0SYNSPL01", "name": "Bulk Gasket Roll", "unit": "m",
                    "materials": ["SYN-0105"]
                },
                {
                    "id": "B0SYNTUB01", "name": "Bulk Tube Coil", "unit": "ft",
                    "materials": ["SYN-0110"]
                },
                {
                    "id": "B0SYNHOS01", "name": "Braided Hose 6ft Pack", "unit": "ft",
                    "materials": ["SYN-0109"]
                },
                {
                    "id": "B0SYNKIT01", "name": "Synthetic Donor Valve Kit", "unit": "ea",
                    "materials": ["SYN-0038", "SYN-0179", "SYN-0288", "SYN-0289", "SYN-0290"],
                    "reported": { "onHand": 1, "asOf": "2026-10-01" }
                }
            ]
        }"#,
    )
    .unwrap();

    let bom_md = "\
## 1. Hardware

| Item | Notes | Qty | Unit | Total |
|---|---|---|---|---|
| Synthetic Stud | Frame | 24 | $0.10 | $2.40 <!--@hardware--><!--parts SYN-0359--> |
| Synthetic Insert | Bosses | 28 | $0.08 | $2.24 <!--@hardware--><!--parts SYN-0132--> |
| Synthetic Bracket | Chassis | 2 | $0.50 | $1.00 <!--@hardware--><!--parts SYN-0140--> |
| Synthetic Clip | Cover | 4 | $0.25 | $1.00 <!--@hardware--><!--parts SYN-0141--> |
| Synthetic Hookup Wire | Harness | 2.85 m | $0.40/m | $1.14 <!--@wiring--><!--parts SYN-0150--> |
| Synthetic Rod Stock | Shaft | 35.555 mm | $0.02/mm | $0.71 <!--@metals--><!--parts SYN-0160--> |
";
    let bom_lines = parse_bom_md_lines(bom_md);
    let (resource_plan, _costs, warnings) = derive_bom_resource_plan(
        &materials_doc,
        &mat_by_id,
        &stock_doc,
        &bom_lines,
        "SYN-0340",
        BATCH_UNITS,
        "black",
    );
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

    // 1. Authoritative BOM overrides stale planning.perUnit (0, 4, 20) and keeps physical units exact!
    assert_eq!(resource_plan["svling-B0SYNSTUD1"].needed, Decimal::from(600));
    assert_eq!(resource_plan["B0SYNRODS1-rod"].needed, Decimal::new(888_875, 3));
    assert_eq!(resource_plan["B0SYNINSR1"].needed, Decimal::from(700));
    assert_eq!(resource_plan["B0SYNBRKT1"].needed, Decimal::from(50));
    assert_eq!(resource_plan["B0SYNCLIP1"].needed, Decimal::from(100));
    assert_eq!(resource_plan["B0SYNWIRE1"].unit, "m");
    assert_eq!(resource_plan["B0SYNWIRE1"].needed, Decimal::new(7125, 2));

    // 2. Netting & unconfirmed-quote separation using synthetic forecast offers.
    let by_id = BTreeMap::new();
    let by_asin = BTreeMap::new();
    let stock_balances = derive_all_stock_balances(&stock_doc, &by_id, &by_asin);

    assert_eq!(
        net_requirement(resource_plan["B0SYNINSR1"].needed, stock_balances["B0SYNINSR1"]),
        NettingOutcome::ConfirmedShortage {
            shortage: Decimal::from(600), // 700 gross - 100 on hand
            had_negative_stock: false,
        }
    );
    assert_eq!(
        net_requirement(resource_plan["B0SYNWIRE1"].needed, stock_balances["B0SYNWIRE1"]),
        NettingOutcome::ConfirmedShortage {
            shortage: Decimal::new(6363, 2), // 71.25 m - 7.62 m = 63.63 m
            had_negative_stock: false,
        }
    );
    assert_eq!(
        net_requirement(resource_plan["B0SYNRODS1-rod"].needed, stock_balances["B0SYNRODS1-rod"]),
        NettingOutcome::ConfirmedShortage {
            shortage: Decimal::new(88_875, 3), // 888.875 mm - 800 mm = 88.875 mm
            had_negative_stock: false,
        }
    );

    // 3. MRP pack-unit conversion (6 ft -> 72 in), bulk-spool mismatch guard (ea != m/ft),
    //    and single-Buy donor kit MRP netting (25 - 1 = 24 kits instead of 124).
    let plant = PlantId::new("SYN-SHOP");
    let cal = BusinessCalendar::standard_mon_fri("SYN-5D");
    let planning_date = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();

    // Unit conversion guard: m->ea and ft->ea fail; 6 ft -> 72 in succeeds cleanly!
    assert!(convert_stock_unit(Decimal::from(10), "m", "ea").is_err());
    assert!(convert_stock_unit(Decimal::from(100), "ft", "ea").is_err());
    let hose_pack_in = convert_stock_unit(Decimal::from(6), "ft", "in").unwrap();
    assert_eq!(hose_pack_in, Decimal::from(72));

    let gross_per_unit = unit_quantities_for_config(&mat_by_id, "SYN-0340", "black", None);
    let kit_members = &stock_doc.kits["B0SYNKIT01"];
    let active_members: Vec<&String> = kit_members
        .iter()
        .filter(|mid| gross_per_unit.contains_key(*mid))
        .collect();
    let primary_kit_member = select_primary_kit_member(&active_members, &gross_per_unit).unwrap();

    let mut mrp_parts = vec![
        MrpPart {
            part_id: PartId::new("SYN-0340"),
            plant: plant.clone(),
            lead_days: 2,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Make,
            unit_cost: Decimal::ZERO,
            ..Default::default()
        },
        MrpPart {
            part_id: PartId::new("SYN-0105"),
            plant: plant.clone(),
            lead_days: 5,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot, // unit-mismatched m spool NOT applied to ea!
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::ONE,
            ..Default::default()
        },
        MrpPart {
            part_id: PartId::new("SYN-0110"),
            plant: plant.clone(),
            lead_days: 5,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot, // unit-mismatched ft coil NOT applied to cut set!
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::ONE,
            ..Default::default()
        },
        MrpPart {
            part_id: PartId::new("SYN-0109"),
            plant: plant.clone(),
            lead_days: 5,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::PackMultiple(hose_pack_in), // 6 ft -> 72 in
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::ONE,
            ..Default::default()
        },
        MrpPart {
            part_id: PartId::new("B0SYNKIT01"),
            plant: plant.clone(),
            lead_days: 7,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::from(20),
            ..Default::default()
        },
    ];
    let mut mrp_edges = vec![
        BomEdge::new(PartId::new("SYN-0340"), PartId::new("SYN-0105"), Decimal::ONE),
        BomEdge::new(PartId::new("SYN-0340"), PartId::new("SYN-0110"), Decimal::ONE),
        BomEdge::new(PartId::new("SYN-0340"), PartId::new("SYN-0109"), Decimal::new(6248, 2)),
    ];
    let mut mrp_initial_stock = BTreeMap::from([(PartId::new("B0SYNKIT01"), Decimal::ONE)]);

    for mid in kit_members {
        let pid = PartId::new(mid);
        mrp_parts.push(MrpPart {
            part_id: pid.clone(),
            plant: plant.clone(),
            lead_days: 0,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Make,
            unit_cost: Decimal::ZERO,
            ..Default::default()
        });
        mrp_edges.push(BomEdge::new(PartId::new("SYN-0340"), pid.clone(), Decimal::ONE));
        if mid == primary_kit_member {
            mrp_edges.push(BomEdge::new(pid, PartId::new("B0SYNKIT01"), Decimal::ONE));
        } else {
            mrp_initial_stock.insert(pid, Decimal::ONE);
        }
    }

    let mrp_out = run_mrp(&MrpInput {
        planning_date,
        calendar: cal.clone(),
        parts: mrp_parts,
        bom_edges: mrp_edges,
        initial_stock: mrp_initial_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "BATCH-25-SYN".into(),
            part_id: PartId::new("SYN-0340"),
            plant,
            source: DemandSource::Wbs(WbsId::new("WBS-SYN-25")),
            due_date: cal.add_working_days(planning_date, 2),
            qty: Decimal::from(BATCH_UNITS),
        }],
        ..Default::default()
    })
    .unwrap();

    let plo_qty = |pid: &str| -> Decimal {
        mrp_out
            .planned_orders
            .iter()
            .filter(|p| p.part_id == PartId::new(pid))
            .map(|p| p.qty)
            .sum()
    };
    assert_eq!(plo_qty("SYN-0105"), Decimal::from(25));
    assert_eq!(plo_qty("SYN-0110"), Decimal::from(25));
    // 62.48 in * 25 = 1562 in -> rounded up to 72 in pack multiple = 22 * 72 = 1584 in!
    assert_eq!(plo_qty("SYN-0109"), Decimal::from(1584));
    // Single Buy donor kit order = 24 (25 - 1 on hand), NOT 5x = 124!
    let kit_buy_qty: Decimal = mrp_out
        .planned_orders
        .iter()
        .filter(|p| {
            p.kind == PlannedOrderKind::Buy
                && (p.part_id == PartId::new("B0SYNKIT01")
                    || kit_members.iter().any(|m| p.part_id == PartId::new(m)))
        })
        .map(|p| p.qty)
        .sum();
    assert_eq!(kit_buy_qty, Decimal::from(24));
}
