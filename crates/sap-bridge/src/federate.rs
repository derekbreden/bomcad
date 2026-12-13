//! Multi-Entity SAP R/3, S/4HANA & Business One Federation Engine and S/4 CSV Round-Trip Exporter.
//!
//! [`federate_and_audit`] unifies corporate SAP S/4HANA entities (e.g. `US01`/`US-01`, `DE01`/`DE-01`)
//! and regional SAP Business One islands (e.g. `MX01`/`MX-01`) into:
//! 1. A canonical BOMCAD [`EventStore`] populated with master data, replayable MATDOC stock layers
//!    ([`bomcad_ledger::StockEventPayload`]), Purchase Orders ([`bomcad_procure::PurchaseOrder`]),
//!    Production Orders (`wo.created`), Sales Orders (`so.created`), and balanced Universal Journal
//!    entries ([`bomcad_finance::FinanceEngine::post_journal`]).
//! 2. A deterministic [`UnifiedEntityGraph`] indexing all entities, SKU crosswalks, BOMs, routings,
//!    stock positions, orders, intercompany links, and LO-VC → AVC migrations.
//! 3. A complete 6-category [`ShadowAnomaly`] report + exact [`RescueTransferPlan`]s from
//!    [`crate::audit::run_shadow_audit`].
//!
//! [`export_to_sap_s4_csv`] round-trips the unified BOMCAD graph & `EventStore` back into SAP
//! S/4HANA CSV tables ([`S4CsvBundle`]).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Actor, CompanyCode, Currency, ErpError, ErpOrigin, EventEnvelope, EventFilter,
    EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine, Money, PartId, PlantId, Qty,
    StorageLocation, Unit, VendorId, WbsId,
};
use bomcad_finance::{AccountDef, FinanceEngine};
use bomcad_ledger::{
    InventoryClass, LayerDelta, MovementType, ReservationDelta, StockBucket, StockEventPayload,
    StockKey, StockLedger, ValuationMethod,
};
use bomcad_procure::{PoLine, PurchaseOrder};

use crate::audit::{
    AuditSummary, RescueTransferPlan, SapLandscapeSnapshot, ShadowAnomaly, run_shadow_audit,
};
use crate::b1::B1Extract;
use crate::error::{SapBridgeError, SapBridgeResult};
use crate::s4::{
    AcdocaRow, AfkoRow, AvcMigrationReport, EkkoRow, EkpoRow, MaraRow, MarcRow, MardRow, Mb51Row,
    PlkoRow, PlpoRow, S4CsvBundle, S4Extract, S4LandscapeContext, StkoIndex, StkoLookup, StkoRow,
    StpoRow, VariantDep, VariantTableRow, VbakRow, VbapRow, migrate_lovc_to_avc,
    normalize_company_code,
};

const BRIDGE_ACTOR: &str = "sap-bridge";
const BRIDGE_WRITER: &str = "sap-bridge-federator";

/// One legal entity federated into the unified BOMCAD enterprise graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedEntity {
    pub company_code: CompanyCode,
    pub origin: ErpOrigin,
    pub functional_currency: Currency,
    pub plants: BTreeSet<PlantId>,
}

/// Canonical material master unified across S/4 `MARA` and regional B1 `OITM` shadow records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalPart {
    pub part_id: PartId,
    pub description: String,
    pub material_type: String,
    pub base_unit: Unit,
    pub inventory_class: InventoryClass,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_weight: Decimal,
    pub weight_unit: String,
    /// Regional shadow item codes mapped to this canonical `PartId` (`entity -> local ItemCode`).
    pub regional_aliases: BTreeMap<CompanyCode, Vec<String>>,
}

/// Plant-level MRP & phantom settings unified from S/4 `MARC`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantMrpProfile {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub mrp_type: String,
    pub planned_delivery_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    pub procurement_type: String,
    pub special_procurement: String,
    pub is_phantom: bool,
}

/// One normalized BOM parent → child edge in the unified graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedBomEdge {
    pub bom_id: String,
    pub parent_part_id: PartId,
    pub child_part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    pub is_phantom: bool,
    pub valid_from: Option<NaiveDate>,
    pub valid_to: Option<NaiveDate>,
    pub source_origin: ErpOrigin,
    /// SAP BOM Usage (`STKO.STLAN`, e.g. `"1"` Production, `"2"` Engineering).
    #[serde(default)]
    pub stlan: String,
    /// SAP Alternative BOM (`STKO.STLAL`, e.g. `"01"`, `"02"`).
    #[serde(default)]
    pub stlal: String,
}

/// One routing operation unified from `PLPO`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedOperation {
    pub operation_no: String,
    pub work_center: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_time: Decimal,
    pub setup_unit: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_time: Decimal,
    pub run_unit: String,
    pub description: String,
}

/// One routing unified from `PLKO` + `PLPO`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedRouting {
    pub routing_id: String,
    pub group_counter: String,
    pub part_id: Option<PartId>,
    pub plant: Option<PlantId>,
    pub description: String,
    pub operations: Vec<UnifiedOperation>,
}

/// Unified stock position across S/4 `MARD` and B1 `OITW`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedStockPosition {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    pub part_id: PartId,
    pub local_sku: String,
    pub origin: ErpOrigin,
    #[serde(with = "rust_decimal::serde::str")]
    pub unrestricted: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub quarantine: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub blocked: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub committed: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    pub currency: Currency,
}

/// Unified Purchase Order line (from S/4 `EKPO` or B1 `POR1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedPoLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub local_sku: String,
    pub plant: PlantId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub account_assignment: String,
    pub wbs_id: Option<WbsId>,
}

/// Unified Purchase Order (from S/4 `EKKO`/`EKPO` or B1 `OPOR`/`POR1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedPurchaseOrder {
    pub po_id: String,
    pub source_doc_num: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub vendor_id: VendorId,
    pub origin: ErpOrigin,
    pub currency: Currency,
    pub doc_date: NaiveDate,
    pub vendor_ref: String,
    pub intercompany_partner: Option<CompanyCode>,
    pub lines: Vec<UnifiedPoLine>,
}

/// Unified Sales Order line (from S/4 `VBAP` or B1 `RDR1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedSalesOrderLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub local_sku: String,
    pub plant: PlantId,
    pub warehouse: StorageLocation,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub ship_date: Option<NaiveDate>,
}

/// Unified Sales Order (from S/4 `VBAK`/`VBAP` or B1 `ORDR`/`RDR1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedSalesOrder {
    pub so_id: String,
    pub source_doc_num: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: String,
    pub origin: ErpOrigin,
    pub currency: Currency,
    pub doc_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub customer_po_ref: String,
    pub is_open: bool,
    pub lines: Vec<UnifiedSalesOrderLine>,
}

/// Unified Production Order (from S/4 `AFKO`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedProductionOrder {
    pub order_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    pub start_date: Option<NaiveDate>,
    pub finish_date: Option<NaiveDate>,
}

/// Link pairing a regional B1 intercompany PO with its counterparty S/4 sales order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntercompanyOrderLink {
    pub buyer_company: CompanyCode,
    pub buyer_po_num: String,
    pub seller_company: CompanyCode,
    pub seller_so_num: Option<String>,
    pub matched: bool,
}

/// Counts of canonical BOMCAD events persisted into the target [`EventStore`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationStats {
    pub entities_federated: usize,
    pub parts_federated: usize,
    pub stock_events_appended: usize,
    pub purchase_orders_federated: usize,
    pub sales_orders_federated: usize,
    pub production_orders_federated: usize,
    pub journal_entries_posted: usize,
    pub journal_entries_quarantined: usize,
    pub total_events_appended: usize,
}

/// Complete unified multi-entity graph spanning SAP R/3, S/4HANA, and SAP Business One islands.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedEntityGraph {
    pub snapshot_id: String,
    pub as_of_date: NaiveDate,
    pub entities: BTreeMap<CompanyCode, FederatedEntity>,
    pub parts: BTreeMap<PartId, CanonicalPart>,
    /// Mapping from `(company_code, local_sku)` → canonical `PartId`.
    pub sku_crosswalk: BTreeMap<(CompanyCode, String), PartId>,
    pub plant_mrp: Vec<PlantMrpProfile>,
    /// Unified BOM edges grouped by `(company_code, plant_id, parent_part_id)`.
    pub boms: BTreeMap<(CompanyCode, PlantId, PartId), Vec<UnifiedBomEdge>>,
    pub routings: BTreeMap<String, UnifiedRouting>,
    pub stock_balances: Vec<UnifiedStockPosition>,
    pub purchase_orders: Vec<UnifiedPurchaseOrder>,
    pub sales_orders: Vec<UnifiedSalesOrder>,
    pub production_orders: Vec<UnifiedProductionOrder>,
    pub intercompany_links: Vec<IntercompanyOrderLink>,
    pub variant_tables: Vec<VariantTableRow>,
    pub variant_deps: Vec<VariantDep>,
    pub avc_migration: AvcMigrationReport,
    pub federation_stats: FederationStats,
}

/// Combined output returned by [`federate_and_audit`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederationAuditReport {
    pub graph: UnifiedEntityGraph,
    pub anomalies: Vec<ShadowAnomaly>,
    pub rescue_plans: Vec<RescueTransferPlan>,
    pub summary: AuditSummary,
}

fn date_to_utc(d: NaiveDate) -> DateTime<Utc> {
    let dt = d.and_hms_opt(12, 0, 0).expect("valid noon time");
    Utc.from_utc_datetime(&dt)
}

fn parse_line_no(raw: &str, fallback: u32) -> u32 {
    raw.trim()
        .trim_start_matches('0')
        .parse::<u32>()
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(fallback)
}

fn assign_b1_line_nos(raw_line_nums: &[u32]) -> Vec<u32> {
    let zero_based = raw_line_nums.iter().any(|&n| n == 0);
    let mut used = BTreeSet::new();
    let mut next_fallback = 1u32;
    raw_line_nums
        .iter()
        .map(|&n| {
            let candidate = if zero_based { n.saturating_add(1) } else { n };
            if candidate > 0 && used.insert(candidate) {
                candidate
            } else {
                while !used.insert(next_fallback) {
                    next_fallback = next_fallback.saturating_add(1);
                }
                next_fallback
            }
        })
        .collect()
}

#[derive(Debug, Default, Clone, Copy)]
struct Mb51CostStats {
    net_val: Decimal,
    net_qty: Decimal,
    rcpt_val: Decimal,
    rcpt_qty: Decimal,
}

impl Mb51CostStats {
    fn record_checked(
        &mut self,
        amt_abs: Decimal,
        qty_abs: Decimal,
        direction_sign: i32,
        ctx: &str,
    ) -> SapBridgeResult<()> {
        let (signed_val, signed_qty) = if direction_sign < 0 {
            (-amt_abs, -qty_abs)
        } else {
            (amt_abs, qty_abs)
        };
        self.net_val = self.net_val.checked_add(signed_val).ok_or_else(|| {
            SapBridgeError::Validation(format!("MB51 net value accumulation overflow for {ctx}"))
        })?;
        self.net_qty = self.net_qty.checked_add(signed_qty).ok_or_else(|| {
            SapBridgeError::Validation(format!("MB51 net quantity accumulation overflow for {ctx}"))
        })?;
        if direction_sign > 0 && (qty_abs > Decimal::ZERO || amt_abs > Decimal::ZERO) {
            self.rcpt_val = self.rcpt_val.checked_add(amt_abs).ok_or_else(|| {
                SapBridgeError::Validation(format!(
                    "MB51 receipt value accumulation overflow for {ctx}"
                ))
            })?;
            self.rcpt_qty = self.rcpt_qty.checked_add(qty_abs).ok_or_else(|| {
                SapBridgeError::Validation(format!(
                    "MB51 receipt quantity accumulation overflow for {ctx}"
                ))
            })?;
        }
        Ok(())
    }

    fn effective_unit_cost(&self, ctx: &str) -> SapBridgeResult<Option<Decimal>> {
        if self.net_qty > Decimal::ZERO && self.net_val >= Decimal::ZERO {
            let uc = self
                .net_val
                .checked_div(self.net_qty)
                .ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "MB51 net unit cost division overflow for {ctx} ({} / {})",
                        self.net_val, self.net_qty
                    ))
                })?
                .round_dp(6);
            Ok(Some(uc))
        } else if self.rcpt_qty > Decimal::ZERO && self.rcpt_val > Decimal::ZERO {
            let uc = self
                .rcpt_val
                .checked_div(self.rcpt_qty)
                .ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "MB51 receipt unit cost division overflow for {ctx} ({} / {})",
                        self.rcpt_val, self.rcpt_qty
                    ))
                })?
                .round_dp(6);
            Ok(Some(uc))
        } else {
            Ok(None)
        }
    }
}

fn quarantine_journal_payload(
    entry: &JournalEntry,
    reason: &str,
) -> SapBridgeResult<serde_json::Value> {
    let mut val = serde_json::to_value(entry)?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "quarantine_reason".to_string(),
            serde_json::Value::String(reason.to_string()),
        );
    }
    Ok(val)
}

/// Federates all S/4HANA and B1 entities from `snapshot` into ONE canonical BOMCAD [`EventStore`]
/// and [`UnifiedEntityGraph`], and executes the full 6-category shadow-diff anomaly audit.
pub fn federate_and_audit(
    snapshot: &SapLandscapeSnapshot,
    target_store: &dyn EventStore,
) -> SapBridgeResult<FederationAuditReport> {
    let seq_before = target_store.latest_seq()?;
    let audit = run_shadow_audit(snapshot);

    let mut graph = build_unified_graph(snapshot)?;
    let actor = Actor::system_admin(BRIDGE_ACTOR);
    let as_of_ts = date_to_utc(snapshot.as_of_date);

    // 1. Append master federation events (companies, parts, BOMs, routings, LO-VC migration)
    let mut master_events = Vec::new();
    for entity in graph.entities.values() {
        master_events.push(
            EventEnvelope::new(
                entity.company_code.clone(),
                entity.plants.iter().next().cloned(),
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "master",
                format!("company:{}", entity.company_code),
                "master.company_federated",
                serde_json::to_value(entity)?,
            )
            .with_occurred_at(as_of_ts)
            .with_correlation(&snapshot.snapshot_id),
        );
    }

    let primary_company = graph
        .entities
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| CompanyCode::from("CORP"));

    for part in graph.parts.values() {
        master_events.push(
            EventEnvelope::new(
                primary_company.clone(),
                None,
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "master",
                format!("part:{}", part.part_id),
                "master.part_federated",
                serde_json::to_value(part)?,
            )
            .with_occurred_at(as_of_ts)
            .with_correlation(&snapshot.snapshot_id),
        );
    }

    for ((co, plant, parent), edges) in &graph.boms {
        master_events.push(
            EventEnvelope::new(
                co.clone(),
                Some(plant.clone()),
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "master",
                format!("bom:{plant}:{parent}"),
                "master.bom_federated",
                serde_json::to_value(edges)?,
            )
            .with_occurred_at(as_of_ts)
            .with_correlation(&snapshot.snapshot_id),
        );
    }

    for (routing_key, routing) in &graph.routings {
        let routing_co = routing
            .plant
            .as_ref()
            .and_then(|p| {
                graph
                    .entities
                    .values()
                    .find(|e| e.plants.contains(p))
                    .map(|e| e.company_code.clone())
            })
            .unwrap_or_else(|| primary_company.clone());
        master_events.push(
            EventEnvelope::new(
                routing_co,
                routing.plant.clone(),
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "master",
                format!("routing:{routing_key}"),
                "master.routing_federated",
                serde_json::to_value(routing)?,
            )
            .with_occurred_at(as_of_ts)
            .with_correlation(&snapshot.snapshot_id),
        );
    }

    if !graph.avc_migration.tables.is_empty() || !graph.avc_migration.rules.is_empty() {
        master_events.push(
            EventEnvelope::new(
                primary_company.clone(),
                None,
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "master",
                format!("lovc:{}", snapshot.snapshot_id),
                "master.lovc_migrated",
                serde_json::to_value(&graph.avc_migration)?,
            )
            .with_occurred_at(as_of_ts)
            .with_correlation(&snapshot.snapshot_id),
        );
    }
    target_store.append(&master_events)?;

    // 2. Append canonical MATDOC StockEventPayload events across ALL entities (S/4 + B1).
    //    Query existing federated stock layers & reservations first so replay/retry is strictly
    //    idempotent and never doubles opening balances; quarantine negative balances explicitly.
    let existing_stock_evs = target_store.query(&EventFilter {
        aggregate_type: Some("stock".to_string()),
        ..Default::default()
    })?;
    let mut existing_fed_layers: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
    let mut existing_fed_reservations: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
    for ev in &existing_stock_evs {
        if let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone()) {
            for delta in &payload.layer_deltas {
                if delta.layer_id.starts_with("FED-")
                    || ev.correlation_id.as_deref() == Some(snapshot.snapshot_id.as_str())
                {
                    existing_fed_layers.insert((ev.company.clone(), delta.layer_id.clone()));
                }
            }
            if ev.event_type == "stock.reserved"
                && (payload.reference.starts_with("SAP-RES:")
                    || ev.correlation_id.as_deref() == Some(snapshot.snapshot_id.as_str()))
            {
                existing_fed_reservations.insert((ev.company.clone(), ev.aggregate_id.clone()));
            }
        }
    }
    let existing_quarantine_evs = target_store.query(&EventFilter {
        aggregate_type: Some("stock_quarantine".to_string()),
        ..Default::default()
    })?;
    let mut existing_quarantined_stock: BTreeSet<(CompanyCode, String, Option<String>)> =
        BTreeSet::new();
    for ev in &existing_quarantine_evs {
        existing_quarantined_stock.insert((
            ev.company.clone(),
            ev.aggregate_id.clone(),
            ev.correlation_id.clone(),
        ));
    }

    let mut stock_events = Vec::new();
    let mut quarantined_stock_events = Vec::new();
    for pos in &graph.stock_balances {
        let inv_class = graph
            .parts
            .get(&pos.part_id)
            .map(|p| p.inventory_class)
            .unwrap_or(InventoryClass::Raw);
        let buckets = [
            (StockBucket::Unrestricted, pos.unrestricted),
            (StockBucket::Quarantine, pos.quarantine),
            (StockBucket::Blocked, pos.blocked),
        ];
        for (bucket, qty) in buckets {
            if qty.is_zero() {
                continue;
            }
            let stock_key = StockKey::new(
                pos.company.clone(),
                pos.plant.clone(),
                pos.storage_location.clone(),
                pos.part_id.clone(),
                bucket.clone(),
                None,
                None,
            );
            if qty < Decimal::ZERO {
                let agg_id = stock_key.pool_slug();
                let q_key = (
                    pos.company.clone(),
                    agg_id.clone(),
                    Some(snapshot.snapshot_id.clone()),
                );
                if existing_quarantined_stock.insert(q_key) {
                    let mut payload = serde_json::to_value(pos)?;
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "bucket".to_string(),
                            serde_json::Value::String(bucket.to_string()),
                        );
                        obj.insert(
                            "negative_qty".to_string(),
                            serde_json::Value::String(qty.to_string()),
                        );
                        obj.insert(
                            "quarantine_reason".to_string(),
                            serde_json::Value::String(format!(
                                "negative {bucket} stock balance ({qty}) for '{}' at '{}/{}' cannot be seeded into positive MATDOC layers",
                                pos.part_id, pos.plant, pos.storage_location
                            )),
                        );
                    }
                    quarantined_stock_events.push(
                        EventEnvelope::new(
                            pos.company.clone(),
                            Some(pos.plant.clone()),
                            BRIDGE_ACTOR,
                            BRIDGE_WRITER,
                            "stock_quarantine",
                            agg_id,
                            "stock.quarantined",
                            payload,
                        )
                        .with_occurred_at(as_of_ts)
                        .with_correlation(&snapshot.snapshot_id),
                    );
                }
                continue;
            }
            let layer_id = format!(
                "FED-{}-{}-{}-{}-{}",
                pos.company, pos.plant, pos.storage_location, pos.part_id, bucket
            );
            if existing_fed_layers.contains(&(pos.company.clone(), layer_id.clone())) {
                continue;
            }
            let event_id = EventId::now();
            let total_value = qty
                .checked_mul(pos.unit_cost)
                .ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "stock valuation overflow for '{}' at '{}/{}' (qty={} * unit_cost={})",
                        pos.part_id, pos.plant, pos.storage_location, qty, pos.unit_cost
                    ))
                })?
                .round_dp(pos.currency.minor_units());
            let delta = LayerDelta {
                stock_key: stock_key.clone(),
                layer_id,
                received_at: as_of_ts,
                source_event_id: event_id,
                unit_cost: pos.unit_cost,
                qty_delta: qty,
                value_delta: total_value,
                currency: pos.currency,
                base_unit: pos.unit,
                inventory_class: inv_class,
                valuation_method: ValuationMethod::MovingAverage,
            };
            let payload = StockEventPayload {
                movement_type: MovementType::GoodsReceiptPo,
                sap_code: "561".to_string(),
                part_id: pos.part_id.clone(),
                posting_date: snapshot.as_of_date,
                reference: format!("SAP-FED:{}", snapshot.snapshot_id),
                base_unit: pos.unit,
                base_qty: qty,
                tx_qty: Qty::new(qty, pos.unit),
                currency: pos.currency,
                valuation_method: ValuationMethod::MovingAverage,
                inventory_class: inv_class,
                total_value,
                variance_account: None,
                variance_amount: None,
                source_key: None,
                dest_key: Some(stock_key.clone()),
                lot_id: None,
                serial_no: None,
                order_id: None,
                wbs_id: None,
                partner_company: None,
                wip_delta: Decimal::ZERO,
                layer_deltas: vec![delta],
                reservation_deltas: Vec::new(),
                journal_event_id: None,
                paired_event_id: None,
                reason: Some(format!("Federated opening balance from {:?}", pos.origin)),
            };
            let mut env = EventEnvelope::new(
                pos.company.clone(),
                Some(pos.plant.clone()),
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "stock",
                stock_key.pool_slug(),
                "stock.received",
                serde_json::to_value(&payload)?,
            )
            .with_occurred_at(as_of_ts)
            .with_correlation(&snapshot.snapshot_id);
            env.id = event_id;
            stock_events.push(env);
        }

        // Preserve B1 committed stock as a non-financial soft reservation delta (quarantine negative).
        if pos.committed < Decimal::ZERO {
            let stock_key = StockKey::new(
                pos.company.clone(),
                pos.plant.clone(),
                pos.storage_location.clone(),
                pos.part_id.clone(),
                StockBucket::Unrestricted,
                None,
                None,
            );
            let agg_id = format!("{}:committed", stock_key.pool_slug());
            let q_key = (
                pos.company.clone(),
                agg_id.clone(),
                Some(snapshot.snapshot_id.clone()),
            );
            if existing_quarantined_stock.insert(q_key) {
                let mut payload = serde_json::to_value(pos)?;
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert(
                        "bucket".to_string(),
                        serde_json::Value::String("committed".to_string()),
                    );
                    obj.insert(
                        "negative_qty".to_string(),
                        serde_json::Value::String(pos.committed.to_string()),
                    );
                    obj.insert(
                        "quarantine_reason".to_string(),
                        serde_json::Value::String(format!(
                            "negative committed stock ({}) for '{}' at '{}/{}' quarantined",
                            pos.committed, pos.part_id, pos.plant, pos.storage_location
                        )),
                    );
                }
                quarantined_stock_events.push(
                    EventEnvelope::new(
                        pos.company.clone(),
                        Some(pos.plant.clone()),
                        BRIDGE_ACTOR,
                        BRIDGE_WRITER,
                        "stock_quarantine",
                        agg_id,
                        "stock.quarantined",
                        payload,
                    )
                    .with_occurred_at(as_of_ts + chrono::Duration::seconds(1))
                    .with_correlation(&snapshot.snapshot_id),
                );
            }
        } else if pos.committed > Decimal::ZERO {
            let stock_key = StockKey::new(
                pos.company.clone(),
                pos.plant.clone(),
                pos.storage_location.clone(),
                pos.part_id.clone(),
                StockBucket::Unrestricted,
                None,
                None,
            );
            let pool_slug = stock_key.pool_slug();
            if existing_fed_reservations.contains(&(pos.company.clone(), pool_slug.clone())) {
                continue;
            }
            let res_delta = ReservationDelta {
                stock_key: stock_key.clone(),
                reserved_delta: pos.committed,
                base_unit: pos.unit,
                currency: pos.currency,
                inventory_class: inv_class,
                valuation_method: ValuationMethod::MovingAverage,
            };
            let payload = StockEventPayload {
                movement_type: MovementType::Reserve,
                sap_code: "RES".to_string(),
                part_id: pos.part_id.clone(),
                posting_date: snapshot.as_of_date,
                reference: format!("SAP-RES:{}", snapshot.snapshot_id),
                base_unit: pos.unit,
                base_qty: pos.committed,
                tx_qty: Qty::new(pos.committed, pos.unit),
                currency: pos.currency,
                valuation_method: ValuationMethod::MovingAverage,
                inventory_class: inv_class,
                total_value: Decimal::ZERO,
                variance_account: None,
                variance_amount: None,
                source_key: Some(stock_key.clone()),
                dest_key: None,
                lot_id: None,
                serial_no: None,
                order_id: None,
                wbs_id: None,
                partner_company: None,
                wip_delta: Decimal::ZERO,
                layer_deltas: Vec::new(),
                reservation_deltas: vec![res_delta],
                journal_event_id: None,
                paired_event_id: None,
                reason: Some(format!("Federated commitment from {:?}", pos.origin)),
            };
            let env = EventEnvelope::new(
                pos.company.clone(),
                Some(pos.plant.clone()),
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "stock",
                pool_slug,
                "stock.reserved",
                serde_json::to_value(&payload)?,
            )
            .with_occurred_at(as_of_ts + chrono::Duration::seconds(1))
            .with_correlation(&snapshot.snapshot_id);
            stock_events.push(env);
        }
    }
    let appended_stock = target_store.append(&stock_events)?;
    if !quarantined_stock_events.is_empty() {
        target_store.append(&quarantined_stock_events)?;
    }

    // 3. Federate Purchase Orders via canonical `bomcad_procure::PurchaseOrder`
    let mut po_count = 0usize;
    for upo in &graph.purchase_orders {
        let func_ccy = graph
            .entities
            .get(&upo.company)
            .map(|e| e.functional_currency)
            .unwrap_or(upo.currency);
        let fx_rate_res = if upo.currency == func_ccy {
            Ok(Decimal::ONE)
        } else {
            snapshot
                .fx_table
                .rate(upo.currency, func_ccy, upo.doc_date)
                .map_err(|e| {
                    format!(
                        "missing FX rate {} -> {} on {} for PO '{}': {e}",
                        upo.currency, func_ccy, upo.doc_date, upo.po_id
                    )
                })
        };
        // Pass ALL PO lines directly to PurchaseOrder::draft without stripping invalid lines so any
        // corrupt line (qty <= 0 or price < 0) quarantines the entire PO into `po.federated_dirty`.
        let po_lines: Vec<PoLine> = upo
            .lines
            .iter()
            .map(|l| PoLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: graph
                    .parts
                    .get(&l.part_id)
                    .map(|p| p.description.clone())
                    .unwrap_or_else(|| l.part_id.as_str().to_string()),
                ordered_qty: l.quantity,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_price,
                weight_kg_per_unit: None,
                wbs_id: l.wbs_id.clone(),
                expected_delivery: None,
            })
            .collect();

        if !po_lines.is_empty() {
            let dirty_reason = match fx_rate_res {
                Ok(fx_rate) => match PurchaseOrder::draft(
                    &upo.po_id,
                    upo.company.clone(),
                    upo.plant.clone(),
                    upo.vendor_id.clone(),
                    upo.currency,
                    func_ccy,
                    fx_rate,
                    None,
                    po_lines,
                    &actor,
                    target_store,
                    BRIDGE_WRITER,
                ) {
                    Ok(mut po) => match po.approve(&actor, target_store, BRIDGE_WRITER) {
                        Ok(_) => {
                            po_count += 1;
                            None
                        }
                        Err(ErpError::Storage(msg)) => {
                            return Err(SapBridgeError::Erp(ErpError::Storage(msg)));
                        }
                        Err(e) => Some(format!("PO approval failed: {e}")),
                    },
                    Err(ErpError::Storage(msg)) => {
                        return Err(SapBridgeError::Erp(ErpError::Storage(msg)));
                    }
                    Err(e) => Some(e.to_string()),
                },
                Err(reason) => Some(reason),
            };
            if let Some(reason) = dirty_reason {
                let mut payload = serde_json::to_value(upo)?;
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert(
                        "quarantine_reason".to_string(),
                        serde_json::Value::String(reason),
                    );
                }
                let env = EventEnvelope::new(
                    upo.company.clone(),
                    Some(upo.plant.clone()),
                    BRIDGE_ACTOR,
                    BRIDGE_WRITER,
                    "po",
                    &upo.po_id,
                    "po.federated_dirty",
                    payload,
                )
                .with_occurred_at(date_to_utc(upo.doc_date))
                .with_correlation(&snapshot.snapshot_id);
                target_store.append(&[env])?;
                po_count += 1;
            }
        }
    }

    // 4. Federate Production Orders (`wo.created`) and Sales Orders (`so.created`)
    let mut order_events = Vec::new();
    for wo in &graph.production_orders {
        order_events.push(
            EventEnvelope::new(
                wo.company.clone(),
                Some(wo.plant.clone()),
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "wo",
                &wo.order_id,
                "wo.created",
                serde_json::to_value(wo)?,
            )
            .with_occurred_at(date_to_utc(wo.start_date.unwrap_or(snapshot.as_of_date)))
            .with_correlation(&snapshot.snapshot_id),
        );
    }
    for so in &graph.sales_orders {
        order_events.push(
            EventEnvelope::new(
                so.company.clone(),
                Some(so.plant.clone()),
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "so",
                &so.so_id,
                "so.created",
                serde_json::to_value(so)?,
            )
            .with_occurred_at(date_to_utc(so.doc_date))
            .with_correlation(&snapshot.snapshot_id),
        );
    }
    target_store.append(&order_events)?;

    // 5. Federate Universal Journals (`ACDOCA` + `OJDT`/`JDT1`) via `bomcad_finance::FinanceEngine`
    let mut finance = FinanceEngine::new(BRIDGE_WRITER);
    let mut journals_posted = 0usize;
    let mut journals_quarantined = 0usize;
    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);

    // 5a. S/4 ACDOCA journals (grouped across all extracts by (RBUKRS, BUDAT.year(), BELNR))
    let mut by_doc: BTreeMap<(CompanyCode, i32, String), Vec<(&AcdocaRow, AccountCode)>> =
        BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for row in &s4.acdoca {
            let co = normalize_company_code(&row.rbukrs);
            let mapped = s4_ctx.map_account_with(&s4.account_map, &row.racct);
            by_doc
                .entry((co, row.budat.year(), row.belnr.trim().to_string()))
                .or_default()
                .push((row, mapped));
        }
    }

    for ((co, year, belnr), rows) in by_doc {
        let declared_func_ccy = s4_ctx.declared_functional_currency(&co);
        let func_ccy = declared_func_ccy.unwrap_or(Currency::USD);
        let posting_date = rows
            .first()
            .map(|(r, _)| r.budat)
            .unwrap_or(snapshot.as_of_date);

        // Pre-posting integrity checks: single BUDAT per (co, year, belnr), valid RHCUR matching
        // declared company functional currency, and non-blank G/L account (RACCT).
        let mut pre_quarantine_reasons: Vec<String> = Vec::new();
        let distinct_dates: BTreeSet<NaiveDate> = rows.iter().map(|(r, _)| r.budat).collect();
        if distinct_dates.len() > 1 {
            let dlist: Vec<String> = distinct_dates.iter().map(|d| d.to_string()).collect();
            pre_quarantine_reasons.push(format!(
                "ACDOCA document '{belnr}' in {co} ({year}) mixes distinct BUDAT posting dates [{}]",
                dlist.join(", ")
            ));
        }
        for (r, acct) in &rows {
            let rhcur_raw = r.rhcur.trim();
            if !rhcur_raw.is_empty() {
                match Currency::new(rhcur_raw) {
                    Ok(parsed) => {
                        if let Some(expected) = declared_func_ccy
                            && parsed != expected
                        {
                            pre_quarantine_reasons.push(format!(
                                "ACDOCA document '{belnr}' in {co} ({year}) has RHCUR '{parsed}' which does not match company functional currency '{expected}'"
                            ));
                            break;
                        }
                    }
                    Err(_) => {
                        pre_quarantine_reasons.push(format!(
                            "ACDOCA document '{belnr}' in {co} ({year}) has invalid RHCUR '{rhcur_raw}'"
                        ));
                        break;
                    }
                }
            }
            if r.racct.trim().is_empty() && acct.as_str().is_empty() {
                pre_quarantine_reasons.push(format!(
                    "ACDOCA document '{belnr}' in {co} ({year}) contains blank RACCT G/L account"
                ));
                break;
            }
        }

        // Check whether per-transaction-currency TSL balances cleanly (and agrees with HSL
        // whenever RTCUR == RHCUR, e.g. FX clearing/revaluation adjustments); otherwise mirror HSL.
        let mut tsl_by_ccy: BTreeMap<Currency, Decimal> = BTreeMap::new();
        let mut tsl_valid = true;
        let mut any_same_ccy_mismatch = false;
        for (r, _) in &rows {
            let row_func_ccy = Currency::new(&r.rhcur).unwrap_or(func_ccy);
            match Currency::new(&r.rtcur) {
                Ok(c) => {
                    if c == row_func_ccy && r.tsl != r.hsl {
                        any_same_ccy_mismatch = true;
                    }
                    let entry = tsl_by_ccy.entry(c).or_insert(Decimal::ZERO);
                    match entry.checked_add(r.tsl) {
                        Some(sum) => *entry = sum,
                        None => {
                            return Err(SapBridgeError::Validation(format!(
                                "ACDOCA TSL sum overflow for document '{belnr}' in company '{co}'"
                            )));
                        }
                    }
                }
                Err(_) => tsl_valid = false,
            }
        }
        let use_tx_ccy =
            tsl_valid && !any_same_ccy_mismatch && tsl_by_ccy.values().all(|v| v.is_zero());

        let mut lines = Vec::with_capacity(rows.len());
        for (r, acct) in &rows {
            if pre_quarantine_reasons.is_empty() {
                ensure_account_registered(&mut finance, acct);
            }
            let row_func_ccy = Currency::new(&r.rhcur).unwrap_or(func_ccy);
            let (tx_ccy, debit, credit) = if use_tx_ccy {
                let c = Currency::new(&r.rtcur).unwrap_or(row_func_ccy);
                if r.tsl >= Decimal::ZERO {
                    (c, r.tsl, Decimal::ZERO)
                } else {
                    (c, Decimal::ZERO, -r.tsl)
                }
            } else if r.hsl >= Decimal::ZERO {
                (row_func_ccy, r.hsl, Decimal::ZERO)
            } else {
                (row_func_ccy, Decimal::ZERO, -r.hsl)
            };
            let (f_debit, f_credit) = if r.hsl >= Decimal::ZERO {
                (r.hsl, Decimal::ZERO)
            } else {
                (Decimal::ZERO, -r.hsl)
            };
            let partner = if r.vbund.trim().is_empty() {
                None
            } else {
                Some(normalize_company_code(&r.vbund))
            };
            let wbs = if r.ps_posid.trim().is_empty() {
                None
            } else {
                Some(WbsId::from(r.ps_posid.trim()))
            };
            lines.push(JournalLine {
                account: acct.clone(),
                debit,
                credit,
                currency: tx_ccy,
                functional_debit: f_debit,
                functional_credit: f_credit,
                functional_currency: row_func_ccy,
                cost_center: None,
                wbs,
                partner_company: partner,
                part_id: None,
                lot_id: None,
                dimensions: None,
                memo: if r.sgtxt.trim().is_empty() {
                    format!("SAP ACDOCA {belnr}/{}", r.docln)
                } else {
                    r.sgtxt.clone()
                },
            });
        }

        let entry = JournalEntry {
            id: format!("S4-{co}-{year}-{belnr}"),
            company: co.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: belnr.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: BRIDGE_ACTOR.to_string(),
        };

        if !pre_quarantine_reasons.is_empty() {
            let reason = pre_quarantine_reasons.join("; ");
            let q_ev = EventEnvelope::new(
                co,
                None,
                BRIDGE_ACTOR,
                BRIDGE_WRITER,
                "journal",
                entry.id.clone(),
                "journal.quarantined",
                quarantine_journal_payload(&entry, &reason)?,
            )
            .with_occurred_at(date_to_utc(posting_date))
            .with_correlation(&snapshot.snapshot_id);
            target_store.append(&[q_ev])?;
            journals_quarantined += 1;
            continue;
        }

        let post_res = entry
            .validate_balanced()
            .and_then(|()| finance.post_journal(target_store, &actor, entry.clone()));
        match post_res {
            Ok(_) => {
                journals_posted += 1;
            }
            Err(ErpError::Storage(msg)) => {
                return Err(SapBridgeError::Erp(ErpError::Storage(msg)));
            }
            Err(err) => {
                let q_ev = EventEnvelope::new(
                    co,
                    None,
                    BRIDGE_ACTOR,
                    BRIDGE_WRITER,
                    "journal",
                    entry.id.clone(),
                    "journal.quarantined",
                    quarantine_journal_payload(&entry, &err.to_string())?,
                )
                .with_occurred_at(date_to_utc(posting_date))
                .with_correlation(&snapshot.snapshot_id);
                target_store.append(&[q_ev])?;
                journals_quarantined += 1;
            }
        }
    }

    // 5b. SAP B1 OJDT/JDT1 journals
    for b1 in &snapshot.b1_extracts {
        let b1_co = normalize_company_code(b1.company_code.as_str());
        let hdr_map: BTreeMap<u64, &crate::b1::OjdtRow> =
            b1.ojdt.iter().map(|h| (h.trans_id, h)).collect();
        let mut lines_by_trans: BTreeMap<u64, Vec<&crate::b1::Jdt1Row>> = BTreeMap::new();
        for l in &b1.jdt1 {
            lines_by_trans.entry(l.trans_id).or_default().push(l);
        }

        for (trans_id, jlines) in lines_by_trans {
            let hdr = hdr_map.get(&trans_id).copied();
            let posting_date = hdr.map(|h| h.ref_date).unwrap_or(snapshot.as_of_date);
            let memo = hdr
                .map(|h| h.memo.clone())
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| format!("B1 OJDT {trans_id}"));

            let has_blank_acct = jlines
                .iter()
                .any(|l| l.account.trim().is_empty() && b1.map_account(&l.account).as_str().is_empty());

            // Use foreign currency as transaction currency only when every line carries a balanced FC.
            let mut fc_by_ccy: BTreeMap<Currency, (Decimal, Decimal)> = BTreeMap::new();
            let all_have_fc = !jlines.is_empty()
                && jlines.iter().all(|l| {
                    !l.fc_currency.trim().is_empty()
                        && Currency::new(&l.fc_currency).is_ok()
                        && (l.fc_debit > Decimal::ZERO || l.fc_credit > Decimal::ZERO)
                });
            if all_have_fc {
                for l in &jlines {
                    let c = Currency::new(&l.fc_currency).unwrap();
                    let e = fc_by_ccy.entry(c).or_default();
                    e.0 = e.0.checked_add(l.fc_debit).ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "B1 JDT1 FC debit sum overflow for TransId={trans_id} in {b1_co}"
                        ))
                    })?;
                    e.1 = e.1.checked_add(l.fc_credit).ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "B1 JDT1 FC credit sum overflow for TransId={trans_id} in {b1_co}"
                        ))
                    })?;
                }
            }
            let any_same_ccy_mismatch = jlines.iter().any(|l| {
                Currency::new(&l.fc_currency).ok() == Some(b1.functional_currency)
                    && (l.fc_debit != l.debit || l.fc_credit != l.credit)
            });
            let use_fc =
                all_have_fc && !any_same_ccy_mismatch && fc_by_ccy.values().all(|(d, c)| d == c);

            let mut lines = Vec::with_capacity(jlines.len());
            for l in &jlines {
                let acct = b1.map_account(&l.account);
                if !has_blank_acct {
                    ensure_account_registered(&mut finance, &acct);
                }
                let (tx_ccy, debit, credit) = if use_fc {
                    (
                        Currency::new(&l.fc_currency).unwrap_or(b1.functional_currency),
                        l.fc_debit,
                        l.fc_credit,
                    )
                } else {
                    (b1.functional_currency, l.debit, l.credit)
                };
                lines.push(JournalLine {
                    account: acct,
                    debit,
                    credit,
                    currency: tx_ccy,
                    functional_debit: l.debit,
                    functional_credit: l.credit,
                    functional_currency: b1.functional_currency,
                    cost_center: None,
                    wbs: None,
                    partner_company: None,
                    part_id: None,
                    lot_id: None,
                    dimensions: None,
                    memo: if l.line_memo.trim().is_empty() {
                        memo.clone()
                    } else {
                        l.line_memo.clone()
                    },
                });
            }

            let entry = JournalEntry {
                id: format!("B1-{b1_co}-{trans_id}"),
                company: b1_co.clone(),
                posting_date,
                document_date: posting_date,
                period: FiscalPeriod::from_date(posting_date),
                reference: hdr
                    .map(|h| h.base_ref.clone())
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or_else(|| format!("OJDT-{trans_id}")),
                source_event_id: None,
                reverses_entry_id: None,
                lines,
                posted_by: BRIDGE_ACTOR.to_string(),
            };

            if has_blank_acct {
                let reason = format!(
                    "B1 OJDT/JDT1 TransId={trans_id} in {b1_co} contains blank G/L Account"
                );
                let q_ev = EventEnvelope::new(
                    b1_co.clone(),
                    Some(b1.plant_id.clone()),
                    BRIDGE_ACTOR,
                    BRIDGE_WRITER,
                    "journal",
                    entry.id.clone(),
                    "journal.quarantined",
                    quarantine_journal_payload(&entry, &reason)?,
                )
                .with_occurred_at(date_to_utc(posting_date))
                .with_correlation(&snapshot.snapshot_id);
                target_store.append(&[q_ev])?;
                journals_quarantined += 1;
                continue;
            }

            let post_res = entry
                .validate_balanced()
                .and_then(|()| finance.post_journal(target_store, &actor, entry.clone()));
            match post_res {
                Ok(_) => {
                    journals_posted += 1;
                }
                Err(ErpError::Storage(msg)) => {
                    return Err(SapBridgeError::Erp(ErpError::Storage(msg)));
                }
                Err(err) => {
                    let q_ev = EventEnvelope::new(
                        b1_co.clone(),
                        Some(b1.plant_id.clone()),
                        BRIDGE_ACTOR,
                        BRIDGE_WRITER,
                        "journal",
                        entry.id.clone(),
                        "journal.quarantined",
                        quarantine_journal_payload(&entry, &err.to_string())?,
                    )
                    .with_occurred_at(date_to_utc(posting_date))
                    .with_correlation(&snapshot.snapshot_id);
                    target_store.append(&[q_ev])?;
                    journals_quarantined += 1;
                }
            }
        }
    }

    // 6. Append shadow-audit provenance event
    let audit_ev = EventEnvelope::new(
        primary_company,
        None,
        BRIDGE_ACTOR,
        BRIDGE_WRITER,
        "audit",
        format!("shadow-audit:{}", snapshot.snapshot_id),
        "sap_bridge.shadow_audit_completed",
        serde_json::to_value(&audit.summary)?,
    )
    .with_occurred_at(as_of_ts)
    .with_correlation(&snapshot.snapshot_id);
    target_store.append(&[audit_ev])?;

    let seq_after = target_store.latest_seq()?;
    graph.federation_stats = FederationStats {
        entities_federated: graph.entities.len(),
        parts_federated: graph.parts.len(),
        stock_events_appended: appended_stock.len(),
        purchase_orders_federated: po_count,
        sales_orders_federated: graph.sales_orders.len(),
        production_orders_federated: graph.production_orders.len(),
        journal_entries_posted: journals_posted,
        journal_entries_quarantined: journals_quarantined,
        total_events_appended: (seq_after - seq_before) as usize,
    };

    Ok(FederationAuditReport {
        graph,
        anomalies: audit.anomalies,
        rescue_plans: audit.rescue_plans,
        summary: audit.summary,
    })
}

fn ensure_account_registered(finance: &mut FinanceEngine, code: &AccountCode) {
    if !finance.coa().contains(code) {
        let acct_type = finance.coa().classify(code);
        finance.coa_mut().register(AccountDef::new(
            code.clone(),
            format!("SAP Federated Account {}", code.as_str()),
            acct_type,
        ));
    }
}

fn build_unified_graph(snapshot: &SapLandscapeSnapshot) -> SapBridgeResult<UnifiedEntityGraph> {
    let mut entities: BTreeMap<CompanyCode, FederatedEntity> = BTreeMap::new();
    let mut parts: BTreeMap<PartId, CanonicalPart> = BTreeMap::new();
    let mut sku_crosswalk: BTreeMap<(CompanyCode, String), PartId> = BTreeMap::new();
    let mut plant_mrp: Vec<PlantMrpProfile> = Vec::new();
    let mut boms: BTreeMap<(CompanyCode, PlantId, PartId), Vec<UnifiedBomEdge>> = BTreeMap::new();
    let mut routings: BTreeMap<String, UnifiedRouting> = BTreeMap::new();
    let mut stock_balances: Vec<UnifiedStockPosition> = Vec::new();
    let mut purchase_orders: Vec<UnifiedPurchaseOrder> = Vec::new();
    let mut sales_orders: Vec<UnifiedSalesOrder> = Vec::new();
    let mut production_orders: Vec<UnifiedProductionOrder> = Vec::new();
    let mut intercompany_links: Vec<IntercompanyOrderLink> = Vec::new();
    let mut variant_tables: Vec<VariantTableRow> = Vec::new();
    let mut variant_deps: Vec<VariantDep> = Vec::new();

    // Index S/4 sales orders for strict counterparty-matched intercompany link construction.
    let b1_company_set: BTreeSet<CompanyCode> = snapshot
        .b1_extracts
        .iter()
        .map(|b| normalize_company_code(b.company_code.as_str()))
        .collect();
    let mut s4_so_by_vbeln: BTreeMap<String, Vec<(CompanyCode, String, Option<CompanyCode>)>> =
        BTreeMap::new();
    let mut s4_so_by_bstnk: BTreeMap<String, Vec<(CompanyCode, String, Option<CompanyCode>)>> =
        BTreeMap::new();

    // ---- Ingest S/4HANA extracts (two passes so split extracts share MARA/MBEW/MB51/STKO/PLPO) ----
    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);
    let stko_index = StkoIndex::from_extracts(&snapshot.s4_extracts);

    let mut unit_cost_by_plant_mat: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut mb51_accum: BTreeMap<(String, String), Mb51CostStats> = BTreeMap::new();
    let mut mb51_global_accum: BTreeMap<(String, Currency), Mb51CostStats> = BTreeMap::new();
    let mut ekko_ccy_by_ebeln: BTreeMap<String, Currency> = BTreeMap::new();
    let mut ekpo_unit_cost: BTreeMap<String, (Decimal, Currency)> = BTreeMap::new();
    let mut plpo_by_plnnr: BTreeMap<&str, Vec<&PlpoRow>> = BTreeMap::new();

    for (co, &ccy) in &s4_ctx.companies {
        let origin = snapshot
            .s4_extracts
            .first()
            .map(|s| s.origin)
            .unwrap_or(ErpOrigin::SapS4Hana);
        entities
            .entry(co.clone())
            .or_insert_with(|| FederatedEntity {
                company_code: co.clone(),
                origin,
                functional_currency: ccy,
                plants: BTreeSet::new(),
            });
    }

    // Pass 1: companies/plants, MARA, MARC, MBEW (with FX conversion), VBAP validation, MB51, EKPO prices, PLPO
    for s4 in &snapshot.s4_extracts {
        for (co_raw, &ccy) in &s4.companies {
            let co = normalize_company_code(co_raw.as_str());
            entities
                .entry(co.clone())
                .or_insert_with(|| FederatedEntity {
                    company_code: co,
                    origin: s4.origin,
                    functional_currency: ccy,
                    plants: BTreeSet::new(),
                });
        }
        for (plant, co_raw) in &s4.plant_to_company {
            let co = normalize_company_code(co_raw.as_str());
            let ccy = s4_ctx.functional_currency(&co);
            entities
                .entry(co.clone())
                .or_insert_with(|| FederatedEntity {
                    company_code: co,
                    origin: s4.origin,
                    functional_currency: ccy,
                    plants: BTreeSet::new(),
                })
                .plants
                .insert(plant.clone());
        }

        // MARA -> CanonicalPart
        for m in &s4.mara {
            let pid = PartId::from(m.matnr.trim());
            let unit = Unit::parse(&m.meins).unwrap_or(Unit::Ea);
            parts.entry(pid.clone()).or_insert_with(|| CanonicalPart {
                part_id: pid.clone(),
                description: m.maktx.clone(),
                material_type: m.mtart.clone(),
                base_unit: unit,
                inventory_class: m.inventory_class(),
                gross_weight: m.brgew,
                weight_unit: m.gewei.clone(),
                regional_aliases: BTreeMap::new(),
            });
            for co in s4_ctx.companies.keys() {
                sku_crosswalk.insert((co.clone(), m.matnr.trim().to_string()), pid.clone());
            }
        }

        // MARC -> PlantMrpProfile
        for marc in &s4.marc {
            let co = s4_ctx.resolve_company_for_plant(&marc.werks);
            let plant = PlantId::from(marc.werks.trim());
            if let Some(ent) = entities.get_mut(&co) {
                ent.plants.insert(plant.clone());
            }
            plant_mrp.push(PlantMrpProfile {
                company: co,
                plant,
                part_id: PartId::from(marc.matnr.trim()),
                mrp_type: marc.dismm.clone(),
                planned_delivery_days: marc.plifz,
                safety_stock: marc.eisbe,
                procurement_type: marc.beskz.clone(),
                special_procurement: marc.sobsl.clone(),
                is_phantom: marc.is_phantom(),
            });
        }

        // MBEW -> implied unit costs (converting non-empty MBEW.WAERS into company functional currency)
        for mbew in &s4.mbew {
            let bwkey = mbew.bwkey.trim().to_string();
            let matnr = mbew.matnr.trim().to_string();
            let co = s4_ctx.resolve_company_for_plant(&bwkey);
            let func_ccy = s4_ctx.functional_currency(&co);
            let raw_p = {
                let p = mbew.checked_effective_unit_price()?;
                if p.is_zero() && !mbew.salk3.is_zero() && mbew.lbkum > Decimal::ZERO {
                    mbew.salk3
                        .checked_div(mbew.lbkum)
                        .map(|v| v.round_dp(6))
                        .ok_or_else(|| {
                            SapBridgeError::Validation(format!(
                                "MBEW SALK3/LBKUM division overflow for '{matnr}' in '{bwkey}'"
                            ))
                        })?
                } else {
                    p
                }
            };
            let mbew_ccy = if mbew.waers.trim().is_empty() {
                func_ccy
            } else {
                Currency::new(mbew.waers.trim()).map_err(|e| {
                    SapBridgeError::Validation(format!(
                        "invalid MBEW.WAERS '{}' for '{matnr}' in '{bwkey}': {e}",
                        mbew.waers
                    ))
                })?
            };
            if raw_p > Decimal::ZERO || !mbew.salk3.is_zero() {
                let p = if mbew_ccy == func_ccy {
                    raw_p
                } else {
                    let rate = snapshot
                        .fx_table
                        .rate(mbew_ccy, func_ccy, snapshot.as_of_date)
                        .map_err(|e| {
                            SapBridgeError::Validation(format!(
                                "missing FX rate {mbew_ccy} -> {func_ccy} on {} for MBEW '{matnr}' in '{bwkey}': {e}",
                                snapshot.as_of_date
                            ))
                        })?;
                    raw_p
                        .checked_mul(rate)
                        .ok_or_else(|| {
                            SapBridgeError::Validation(format!(
                                "MBEW FX unit price overflow for '{matnr}' in '{bwkey}' ({raw_p} * {rate})"
                            ))
                        })?
                        .round_dp(6)
                };
                if p > Decimal::ZERO {
                    unit_cost_by_plant_mat.insert((bwkey, matnr), p);
                }
            }
        }

        // Validate every VBAP row's implied unit price upfront so even unmatched VBAP rows cannot panic.
        for vbap in &s4.vbap {
            let _ = vbap.checked_unit_price()?;
        }

        for m in &s4.mb51 {
            let co = s4_ctx.resolve_company_for_plant(&m.werks);
            let func_ccy = s4_ctx.functional_currency(&co);
            let row_ccy = Currency::new(&m.waers).unwrap_or(func_ccy);
            let amt = if row_ccy == func_ccy {
                m.dmbtr.abs()
            } else {
                snapshot
                    .fx_table
                    .convert(Money::new(m.dmbtr.abs(), row_ccy), func_ccy, m.budat)
                    .map_err(|e| {
                        SapBridgeError::Validation(format!(
                            "missing FX rate {row_ccy} -> {func_ccy} on {} for MB51 '{}' in '{}': {e}",
                            m.budat, m.matnr, m.werks
                        ))
                    })?
                    .amount
            };
            let q = m.menge.abs();
            let dir = m.direction_sign();
            // Include 511 FOC receipts (q > 0, amt == 0) and MR21 revaluations (q == 0, amt > 0).
            if q > Decimal::ZERO || amt > Decimal::ZERO {
                let ctx = format!("'{}' in '{}'", m.matnr, m.werks);
                mb51_accum
                    .entry((m.werks.trim().to_string(), m.matnr.trim().to_string()))
                    .or_default()
                    .record_checked(amt, q, dir, &ctx)?;
                let gctx = format!("'{}' ({func_ccy})", m.matnr);
                mb51_global_accum
                    .entry((m.matnr.trim().to_string(), func_ccy))
                    .or_default()
                    .record_checked(amt, q, dir, &gctx)?;
            }
        }

        for h in &s4.ekko {
            if let Ok(c) = Currency::new(&h.waers) {
                ekko_ccy_by_ebeln
                    .entry(h.ebeln.trim().to_string())
                    .or_insert(c);
            }
        }
        for op in &s4.plpo {
            plpo_by_plnnr.entry(op.plnnr.trim()).or_default().push(op);
        }
    }

    for s4 in &snapshot.s4_extracts {
        for line in &s4.ekpo {
            if line.netpr > Decimal::ZERO {
                let ccy = ekko_ccy_by_ebeln
                    .get(line.ebeln.trim())
                    .copied()
                    .unwrap_or(Currency::USD);
                ekpo_unit_cost
                    .entry(line.matnr.trim().to_string())
                    .or_insert((line.netpr, ccy));
            }
        }
    }

    // Pass 2: MARD stock, STKO/STPO BOMs, PLKO/PLPO routings, EKKO/EKPO POs, AFKO WOs, VBAK/VBAP SOs
    for s4 in &snapshot.s4_extracts {
        // MARD -> UnifiedStockPosition
        for m in &s4.mard {
            let co = s4_ctx.resolve_company_for_plant(&m.werks);
            let plant = PlantId::from(m.werks.trim());
            let ccy = s4_ctx.functional_currency(&co);
            let pid = PartId::from(m.matnr.trim());
            let unit = parts.get(&pid).map(|p| p.base_unit).unwrap_or(Unit::Ea);
            let mat = m.matnr.trim();
            let key = (m.werks.trim().to_string(), mat.to_string());
            let unit_cost = if let Some(&p) = unit_cost_by_plant_mat.get(&key) {
                p
            } else if let Some(stats) = mb51_accum.get(&key)
                && let Some(uc) = stats.effective_unit_cost(&format!("'{mat}' in '{}'", m.werks))?
            {
                uc
            } else if let Some(stats) = mb51_global_accum.get(&(mat.to_string(), ccy))
                && let Some(uc) = stats.effective_unit_cost(&format!("'{mat}' ({ccy})"))?
            {
                uc
            } else if let Some((src_ccy, uc_src)) = mb51_global_accum
                .iter()
                .filter(|((gm, _), _)| gm == mat)
                .find_map(|((_, sc), stats)| {
                    match stats.effective_unit_cost(&format!("'{mat}' ({sc})")) {
                        Ok(Some(uc)) => Some(Ok((*sc, uc))),
                        Ok(None) => None,
                        Err(e) => Some(Err(e)),
                    }
                })
                .transpose()?
            {
                let rate = snapshot
                    .fx_table
                    .rate(src_ccy, ccy, snapshot.as_of_date)
                    .map_err(|e| {
                        SapBridgeError::Validation(format!(
                            "missing FX rate {src_ccy} -> {ccy} on {} for MARD fallback cost of '{mat}' in '{}': {e}",
                            snapshot.as_of_date, m.werks
                        ))
                    })?;
                uc_src
                    .checked_mul(rate)
                    .ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "MB51 global FX unit cost overflow for '{mat}' ({uc_src} * {rate})"
                        ))
                    })?
                    .round_dp(6)
            } else if let Some(&(netpr, po_ccy)) = ekpo_unit_cost.get(mat) {
                if po_ccy == ccy {
                    netpr
                } else {
                    let rate = snapshot
                        .fx_table
                        .rate(po_ccy, ccy, snapshot.as_of_date)
                        .map_err(|e| {
                            SapBridgeError::Validation(format!(
                                "missing FX rate {po_ccy} -> {ccy} on {} for EKPO fallback cost of '{mat}' in '{}': {e}",
                                snapshot.as_of_date, m.werks
                            ))
                        })?;
                    netpr
                        .checked_mul(rate)
                        .ok_or_else(|| {
                            SapBridgeError::Validation(format!(
                                "EKPO FX unit cost overflow for '{mat}' ({netpr} * {rate})"
                            ))
                        })?
                        .round_dp(6)
                }
            } else {
                Decimal::ZERO
            };

            stock_balances.push(UnifiedStockPosition {
                company: co,
                plant,
                storage_location: StorageLocation::from(m.lgort.trim()),
                part_id: pid,
                local_sku: m.matnr.trim().to_string(),
                origin: s4.origin,
                unrestricted: m.labst,
                quarantine: m.insme,
                blocked: m.speme,
                committed: Decimal::ZERO,
                unit,
                unit_cost,
                currency: ccy,
            });
        }

        // STKO / STPO -> boms (normalize by active STKO.BMENG & preserve STLAN/STLAL for CSV export)
        for item in &s4.stpo {
            if !item.is_active_on(snapshot.as_of_date) {
                continue;
            }
            let hdr_opt = match stko_index.resolve(
                &item.stlnr,
                &item.werks,
                &item.matnr,
                snapshot.as_of_date,
            ) {
                StkoLookup::AllExpired => continue,
                StkoLookup::Active(h) => Some(h),
                StkoLookup::NoHeader => None,
            };
            let base_qty = match hdr_opt {
                Some(h) if h.bmeng <= Decimal::ZERO => continue,
                Some(h) => h.bmeng,
                None => Decimal::ONE,
            };
            let norm_qty = if base_qty == Decimal::ONE {
                item.menge
            } else {
                item.menge
                    .checked_div(base_qty)
                    .ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "STPO quantity normalization overflow for BOM '{}' ({} / {})",
                            item.stlnr, item.menge, base_qty
                        ))
                    })?
                    .normalize()
            };
            let werks = if !item.werks.trim().is_empty() {
                item.werks.trim()
            } else if let Some(h) = hdr_opt
                && !h.werks.trim().is_empty()
            {
                h.werks.trim()
            } else {
                "GLOBAL"
            };
            let co = s4_ctx.resolve_company_for_plant(werks);
            let plant = PlantId::from(werks);
            let parent = PartId::from(item.matnr.trim());
            let child = PartId::from(item.idnrk.trim());
            let unit = Unit::parse(&item.meins).unwrap_or(Unit::Ea);
            let (stlan, stlal) = hdr_opt
                .map(|h| (h.stlan.trim().to_string(), h.stlal.trim().to_string()))
                .unwrap_or_default();
            boms.entry((co, plant, parent.clone()))
                .or_default()
                .push(UnifiedBomEdge {
                    bom_id: item.stlnr.clone(),
                    parent_part_id: parent,
                    child_part_id: child,
                    quantity: norm_qty,
                    unit,
                    is_phantom: item.is_phantom(),
                    valid_from: item.datuv,
                    valid_to: item.datub,
                    source_origin: s4.origin,
                    stlan,
                    stlal,
                });
        }

        // PLKO / PLPO -> routings (keyed by `(PLNNR, PLNAL)` so shared PLNNR counters never clobber)
        for hdr in &s4.plko {
            let group_counter = if hdr.plnal.trim().is_empty() {
                "01".to_string()
            } else {
                hdr.plnal.trim().to_string()
            };
            let routing_key = format!("{}:{}", hdr.plnnr.trim(), group_counter);
            let ops = plpo_by_plnnr
                .get(hdr.plnnr.trim())
                .into_iter()
                .flatten()
                .map(|op| UnifiedOperation {
                    operation_no: op.vornr.clone(),
                    work_center: op.arbpl.clone(),
                    setup_time: op.vgw01,
                    setup_unit: if op.vge01.trim().is_empty() {
                        "MIN".to_string()
                    } else {
                        op.vge01.clone()
                    },
                    run_time: op.vgw02,
                    run_unit: if op.vge02.trim().is_empty() {
                        "MIN".to_string()
                    } else {
                        op.vge02.clone()
                    },
                    description: op.ltxa1.clone(),
                })
                .collect();
            routings.insert(
                routing_key,
                UnifiedRouting {
                    routing_id: hdr.plnnr.trim().to_string(),
                    group_counter,
                    part_id: if hdr.matnr.trim().is_empty() {
                        None
                    } else {
                        Some(PartId::from(hdr.matnr.trim()))
                    },
                    plant: if hdr.werks.trim().is_empty() {
                        None
                    } else {
                        Some(PlantId::from(hdr.werks.trim()))
                    },
                    description: hdr.ktext.clone(),
                    operations: ops,
                },
            );
        }

        // EKKO / EKPO -> purchase_orders (scope EKPO by company when multiple EKKO headers share EBELN)
        let mut ekko_ebeln_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for hdr in &s4.ekko {
            *ekko_ebeln_counts.entry(hdr.ebeln.trim()).or_insert(0) += 1;
        }
        let mut ekpo_by_ebeln: BTreeMap<&str, Vec<&EkpoRow>> = BTreeMap::new();
        for l in &s4.ekpo {
            ekpo_by_ebeln.entry(l.ebeln.trim()).or_default().push(l);
        }
        for hdr in &s4.ekko {
            let co = normalize_company_code(&hdr.bukrs);
            let ccy = Currency::new(&hdr.waers).unwrap_or_else(|_| s4_ctx.functional_currency(&co));
            let colliding_ebeln = ekko_ebeln_counts
                .get(hdr.ebeln.trim())
                .copied()
                .unwrap_or(0)
                > 1;
            let raw_lines: Vec<&EkpoRow> = ekpo_by_ebeln
                .get(hdr.ebeln.trim())
                .into_iter()
                .flatten()
                .copied()
                .filter(|l| {
                    !colliding_ebeln
                        || l.werks.trim().is_empty()
                        || s4_ctx.resolve_company_for_plant(&l.werks) == co
                })
                .collect();
            let default_plant = raw_lines
                .first()
                .map(|l| PlantId::from(l.werks.trim()))
                .or_else(|| {
                    entities
                        .get(&co)
                        .and_then(|e| e.plants.iter().next().cloned())
                })
                .unwrap_or_else(|| PlantId::from(co.as_str()));
            let lines = raw_lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let pid = PartId::from(l.matnr.trim());
                    let unit = if !l.meins.trim().is_empty() {
                        Unit::parse(&l.meins).unwrap_or(Unit::Ea)
                    } else {
                        parts.get(&pid).map(|p| p.base_unit).unwrap_or(Unit::Ea)
                    };
                    UnifiedPoLine {
                        line_no: parse_line_no(&l.ebelp, ((i + 1) * 10) as u32),
                        part_id: pid,
                        local_sku: l.matnr.trim().to_string(),
                        plant: PlantId::from(l.werks.trim()),
                        quantity: l.menge,
                        open_qty: l.menge,
                        unit,
                        unit_price: l.netpr,
                        account_assignment: l.knttp.clone(),
                        wbs_id: if l.ps_psp_pnr.trim().is_empty() {
                            None
                        } else {
                            Some(WbsId::from(l.ps_psp_pnr.trim()))
                        },
                    }
                })
                .collect();

            purchase_orders.push(UnifiedPurchaseOrder {
                po_id: format!("S4-PO-{}-{}", co, hdr.ebeln.trim()),
                source_doc_num: hdr.ebeln.trim().to_string(),
                company: co,
                plant: default_plant,
                vendor_id: VendorId::from(hdr.lifnr.trim()),
                origin: s4.origin,
                currency: ccy,
                doc_date: hdr.bedat.unwrap_or(snapshot.as_of_date),
                vendor_ref: String::new(),
                intercompany_partner: None,
                lines,
            });
        }

        // AFKO -> production_orders
        for wo in &s4.afko {
            let co = s4_ctx.resolve_company_for_plant(&wo.werks);
            let pid = PartId::from(wo.matnr.trim());
            let unit = if !wo.gmein.trim().is_empty() {
                Unit::parse(&wo.gmein).unwrap_or(Unit::Ea)
            } else {
                parts.get(&pid).map(|p| p.base_unit).unwrap_or(Unit::Ea)
            };
            production_orders.push(UnifiedProductionOrder {
                order_id: format!("S4-WO-{}-{}", co, wo.aufnr.trim()),
                company: co,
                plant: PlantId::from(wo.werks.trim()),
                part_id: pid,
                quantity: wo.gamng,
                unit,
                start_date: wo.gstrp,
                finish_date: wo.gltrp,
            });
        }

        // VBAK / VBAP -> sales_orders (scope VBAP by company on colliding VBELN + index VBAP.BSTNK)
        let mut vbak_vbeln_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for hdr in &s4.vbak {
            *vbak_vbeln_counts.entry(hdr.vbeln.trim()).or_insert(0) += 1;
        }
        let mut vbap_by_vbeln: BTreeMap<&str, Vec<&VbapRow>> = BTreeMap::new();
        for l in &s4.vbap {
            vbap_by_vbeln.entry(l.vbeln.trim()).or_default().push(l);
        }
        for hdr in &s4.vbak {
            let co = s4_ctx.resolve_company_for_plant(&hdr.vkorg);
            let ccy = Currency::new(&hdr.waerk).unwrap_or_else(|_| s4_ctx.functional_currency(&co));
            let colliding_vbeln = vbak_vbeln_counts
                .get(hdr.vbeln.trim())
                .copied()
                .unwrap_or(0)
                > 1;
            let raw_lines: Vec<&VbapRow> = vbap_by_vbeln
                .get(hdr.vbeln.trim())
                .into_iter()
                .flatten()
                .copied()
                .filter(|l| {
                    !colliding_vbeln
                        || l.werks.trim().is_empty()
                        || s4_ctx.resolve_company_for_plant(&l.werks) == co
                })
                .collect();
            let plant = raw_lines
                .first()
                .map(|l| PlantId::from(l.werks.trim()))
                .or_else(|| {
                    entities
                        .get(&co)
                        .and_then(|e| e.plants.iter().next().cloned())
                })
                .unwrap_or_else(|| PlantId::from(hdr.vkorg.trim()));

            let target_b1 = s4
                .customer_to_entity
                .get(hdr.kunnr.trim())
                .map(|c| normalize_company_code(c.as_str()))
                .filter(|c| b1_company_set.contains(c))
                .or_else(|| {
                    let norm = normalize_company_code(&hdr.kunnr);
                    if b1_company_set.contains(&norm) {
                        Some(norm)
                    } else {
                        b1_company_set
                            .iter()
                            .find(|b| norm.as_str().ends_with(b.as_str()))
                            .cloned()
                    }
                });
            let so_ref = (co.clone(), hdr.vbeln.trim().to_string(), target_b1);
            s4_so_by_vbeln
                .entry(hdr.vbeln.trim().to_string())
                .or_default()
                .push(so_ref.clone());
            let mut indexed_bstnks: BTreeSet<&str> = BTreeSet::new();
            let hdr_bstnk = hdr.bstnk.trim();
            if !hdr_bstnk.is_empty() && indexed_bstnks.insert(hdr_bstnk) {
                s4_so_by_bstnk
                    .entry(hdr_bstnk.to_string())
                    .or_default()
                    .push(so_ref.clone());
            }
            for l in &raw_lines {
                let lb = l.bstnk.trim();
                if !lb.is_empty() && indexed_bstnks.insert(lb) {
                    s4_so_by_bstnk
                        .entry(lb.to_string())
                        .or_default()
                        .push(so_ref.clone());
                }
            }

            let mut lines = Vec::with_capacity(raw_lines.len());
            for (i, l) in raw_lines.iter().enumerate() {
                let pid = PartId::from(l.matnr.trim());
                let unit = if !l.vrkme.trim().is_empty() {
                    Unit::parse(&l.vrkme).unwrap_or(Unit::Ea)
                } else {
                    parts.get(&pid).map(|p| p.base_unit).unwrap_or(Unit::Ea)
                };
                lines.push(UnifiedSalesOrderLine {
                    line_no: parse_line_no(&l.posnr, ((i + 1) * 10) as u32),
                    part_id: pid,
                    local_sku: l.matnr.trim().to_string(),
                    plant: PlantId::from(l.werks.trim()),
                    warehouse: StorageLocation::from("FG"),
                    quantity: l.kwmeng,
                    open_qty: l.kwmeng,
                    unit,
                    net_value: l.netwr,
                    unit_price: l.checked_unit_price()?,
                    ship_date: hdr.vdatu,
                });
            }

            sales_orders.push(UnifiedSalesOrder {
                so_id: format!("S4-SO-{}-{}", co, hdr.vbeln.trim()),
                source_doc_num: hdr.vbeln.trim().to_string(),
                company: co,
                plant,
                customer_id: hdr.kunnr.trim().to_string(),
                origin: s4.origin,
                currency: ccy,
                doc_date: hdr.audat.unwrap_or(snapshot.as_of_date),
                due_date: hdr.vdatu,
                customer_po_ref: hdr.bstnk.trim().to_string(),
                is_open: true,
                lines,
            });
        }

        variant_tables.extend(s4.variant_tables.clone());
        variant_deps.extend(s4.variant_deps.clone());
    }

    // ---- Ingest SAP Business One regional-island extracts ----
    for b1 in &snapshot.b1_extracts {
        let b1_co = normalize_company_code(b1.company_code.as_str());
        let ent = entities
            .entry(b1_co.clone())
            .or_insert_with(|| FederatedEntity {
                company_code: b1_co.clone(),
                origin: ErpOrigin::SapBusinessOne,
                functional_currency: b1.functional_currency,
                plants: BTreeSet::new(),
            });
        ent.plants.insert(b1.plant_id.clone());

        let mut local_to_canon: BTreeMap<String, PartId> = BTreeMap::new();
        let mut local_unit: BTreeMap<String, Unit> = BTreeMap::new();
        let mut local_avg_price: BTreeMap<String, Decimal> = BTreeMap::new();

        for item in &b1.oitm {
            let local = item.item_code.trim().to_string();
            let corp = item.u_corp_matnr.trim();
            let pid = if corp.is_empty() {
                PartId::from(local.as_str())
            } else {
                PartId::from(corp)
            };
            let u = Unit::parse(&item.invntry_uom).unwrap_or(Unit::Ea);
            local_to_canon.insert(local.clone(), pid.clone());
            local_unit.insert(local.clone(), u);
            local_avg_price.insert(local.clone(), item.avg_price);
            sku_crosswalk.insert((b1_co.clone(), local.clone()), pid.clone());

            let entry = parts.entry(pid.clone()).or_insert_with(|| CanonicalPart {
                part_id: pid,
                description: item.item_name.clone(),
                material_type: "HAWA".to_string(),
                base_unit: u,
                inventory_class: InventoryClass::Raw,
                gross_weight: Decimal::ZERO,
                weight_unit: "KG".to_string(),
                regional_aliases: BTreeMap::new(),
            });
            let aliases = entry
                .regional_aliases
                .entry(b1_co.clone())
                .or_default();
            if !aliases.contains(&local) {
                aliases.push(local);
            }
        }

        // OITW -> UnifiedStockPosition (normalize into CanonicalPart.base_unit when compatible)
        for w in &b1.oitw {
            let local = w.item_code.trim().to_string();
            let pid = local_to_canon
                .get(&local)
                .cloned()
                .unwrap_or_else(|| PartId::from(local.as_str()));
            let raw_unit = local_unit.get(&local).copied().unwrap_or(Unit::Ea);
            let raw_unit_cost = if w.avg_price > Decimal::ZERO {
                w.avg_price
            } else {
                local_avg_price
                    .get(&local)
                    .copied()
                    .unwrap_or(Decimal::ZERO)
            };
            let canon_unit = parts.get(&pid).map(|p| p.base_unit).unwrap_or(raw_unit);
            let (unit, unrestricted, committed, unit_cost) = if raw_unit != canon_unit
                && let Ok(oh_conv) = Qty::new(w.on_hand, raw_unit).convert_to(canon_unit)
                && let Ok(comm_conv) = Qty::new(w.is_commited, raw_unit).convert_to(canon_unit)
                && let Ok(per_canon) = Qty::new(Decimal::ONE, canon_unit).convert_to(raw_unit)
            {
                let scaled_cost = raw_unit_cost
                    .checked_mul(per_canon.value)
                    .ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "B1 OITW unit cost conversion overflow for '{local}' ({raw_unit_cost} * {})",
                            per_canon.value
                        ))
                    })?
                    .round_dp(6);
                (canon_unit, oh_conv.value, comm_conv.value, scaled_cost)
            } else {
                (raw_unit, w.on_hand, w.is_commited, raw_unit_cost)
            };
            stock_balances.push(UnifiedStockPosition {
                company: b1_co.clone(),
                plant: b1.plant_id.clone(),
                storage_location: StorageLocation::from(w.whs_code.trim()),
                part_id: pid,
                local_sku: local,
                origin: ErpOrigin::SapBusinessOne,
                unrestricted,
                quarantine: Decimal::ZERO,
                blocked: Decimal::ZERO,
                committed,
                unit,
                unit_cost,
                currency: b1.functional_currency,
            });
        }

        // OITT / ITT1 -> boms (normalize component quantities by OITT.Quantity into per-1-parent-unit)
        let oitt_qty: BTreeMap<&str, Decimal> = b1
            .oitt
            .iter()
            .map(|h| (h.code.trim(), h.quantity))
            .collect();
        for line in &b1.itt1 {
            let base_qty = oitt_qty
                .get(line.father.trim())
                .copied()
                .unwrap_or(Decimal::ONE);
            if base_qty <= Decimal::ZERO {
                continue;
            }
            let norm_qty = if base_qty == Decimal::ONE {
                line.quantity
            } else {
                line.quantity
                    .checked_div(base_qty)
                    .ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "B1 ITT1 quantity normalization overflow for '{}' ({} / {})",
                            line.father, line.quantity, base_qty
                        ))
                    })?
                    .normalize()
            };
            let parent = local_to_canon
                .get(line.father.trim())
                .cloned()
                .unwrap_or_else(|| PartId::from(line.father.trim()));
            let child = local_to_canon
                .get(line.code.trim())
                .cloned()
                .unwrap_or_else(|| PartId::from(line.code.trim()));
            let unit = local_unit
                .get(line.code.trim())
                .copied()
                .unwrap_or(Unit::Ea);
            boms.entry((b1_co.clone(), b1.plant_id.clone(), parent.clone()))
                .or_default()
                .push(UnifiedBomEdge {
                    bom_id: format!("B1-BOM-{b1_co}-{}", line.father.trim()),
                    parent_part_id: parent,
                    child_part_id: child,
                    quantity: norm_qty,
                    unit,
                    is_phantom: line.is_phantom(),
                    valid_from: None,
                    valid_to: None,
                    source_origin: ErpOrigin::SapBusinessOne,
                    stlan: "1".to_string(),
                    stlal: "01".to_string(),
                });
        }

        let ocrd_map: BTreeMap<&str, &crate::b1::OcrdRow> = b1
            .ocrd
            .iter()
            .map(|r| (r.card_code.trim(), r))
            .collect();
        let b1_co_norm = b1_co.clone();

        // OPOR / POR1 -> purchase_orders + intercompany_links
        let mut por1_by_entry: BTreeMap<u64, Vec<&crate::b1::Por1Row>> = BTreeMap::new();
        for l in &b1.por1 {
            por1_by_entry.entry(l.doc_entry).or_default().push(l);
        }
        for po in &b1.opor {
            let ic_partner = ocrd_map
                .get(po.card_code.trim())
                .and_then(|bp| bp.intercompany_entity())
                .map(normalize_company_code);
            let ccy = Currency::new(&po.doc_cur).unwrap_or(b1.functional_currency);

            let matches_ic_so = |cand: &&(CompanyCode, String, Option<CompanyCode>)| -> bool {
                if ic_partner.is_none() && cand.2.is_none() {
                    return false;
                }
                let buyer_ok = cand.2.as_ref().is_some_and(|t| t == &b1_co_norm);
                let seller_ok = ic_partner.as_ref().is_none_or(|e| &cand.0 == e);
                buyer_ok && seller_ok
            };
            let matched_s4 = s4_so_by_vbeln
                .get(po.num_at_card.trim())
                .and_then(|v| v.iter().find(matches_ic_so))
                .or_else(|| {
                    s4_so_by_bstnk
                        .get(po.doc_num.trim())
                        .and_then(|v| v.iter().find(matches_ic_so))
                })
                .or_else(|| {
                    s4_so_by_bstnk
                        .get(po.num_at_card.trim())
                        .and_then(|v| v.iter().find(matches_ic_so))
                });
            if let Some(seller) = ic_partner
                .clone()
                .or_else(|| matched_s4.map(|(co, _, _)| co.clone()))
            {
                intercompany_links.push(IntercompanyOrderLink {
                    buyer_company: b1_co.clone(),
                    buyer_po_num: po.doc_num.clone(),
                    seller_company: matched_s4
                        .map(|(co, _, _)| co.clone())
                        .unwrap_or(seller),
                    seller_so_num: matched_s4.map(|(_, vbeln, _)| vbeln.clone()),
                    matched: matched_s4.is_some(),
                });
            }

            let raw_por_lines = por1_by_entry
                .get(&po.doc_entry)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let por_raw_nums: Vec<u32> = raw_por_lines.iter().map(|l| l.line_num).collect();
            let por_line_nos = assign_b1_line_nos(&por_raw_nums);
            let lines = raw_por_lines
                .iter()
                .zip(por_line_nos)
                .map(|(l, line_no)| {
                    let local = l.item_code.trim().to_string();
                    let pid = local_to_canon
                        .get(&local)
                        .cloned()
                        .unwrap_or_else(|| PartId::from(local.as_str()));
                    let unit = local_unit.get(&local).copied().unwrap_or(Unit::Ea);
                    UnifiedPoLine {
                        line_no,
                        part_id: pid,
                        local_sku: local,
                        plant: b1.plant_id.clone(),
                        quantity: l.quantity,
                        open_qty: l.open_qty,
                        unit,
                        unit_price: l.price,
                        account_assignment: String::new(),
                        wbs_id: None,
                    }
                })
                .collect();

            purchase_orders.push(UnifiedPurchaseOrder {
                po_id: format!("B1-PO-{b1_co}-{}", po.doc_num.trim()),
                source_doc_num: po.doc_num.trim().to_string(),
                company: b1_co.clone(),
                plant: b1.plant_id.clone(),
                vendor_id: VendorId::from(po.card_code.trim()),
                origin: ErpOrigin::SapBusinessOne,
                currency: ccy,
                doc_date: po.doc_date,
                vendor_ref: po.num_at_card.trim().to_string(),
                intercompany_partner: ic_partner,
                lines,
            });
        }

        // ORDR / RDR1 -> sales_orders
        let mut rdr1_by_entry: BTreeMap<u64, Vec<&crate::b1::Rdr1Row>> = BTreeMap::new();
        for l in &b1.rdr1 {
            rdr1_by_entry.entry(l.doc_entry).or_default().push(l);
        }
        for so in &b1.ordr {
            let ccy = Currency::new(&so.doc_cur).unwrap_or(b1.functional_currency);
            let mut lines = Vec::new();
            let raw_rdr_lines = rdr1_by_entry
                .get(&so.doc_entry)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let rdr_raw_nums: Vec<u32> = raw_rdr_lines.iter().map(|l| l.line_num).collect();
            let rdr_line_nos = assign_b1_line_nos(&rdr_raw_nums);
            for (l, line_no) in raw_rdr_lines.iter().zip(rdr_line_nos) {
                let local = l.item_code.trim().to_string();
                let pid = local_to_canon
                    .get(&local)
                    .cloned()
                    .unwrap_or_else(|| PartId::from(local.as_str()));
                let unit = local_unit.get(&local).copied().unwrap_or(Unit::Ea);
                let net_val = l
                    .quantity
                    .checked_mul(l.price)
                    .ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "B1 RDR1 extended amount overflow for SO '{}' item '{}' ({} * {})",
                            so.doc_num.trim(),
                            local,
                            l.quantity,
                            l.price
                        ))
                    })?
                    .round_dp(ccy.minor_units());
                lines.push(UnifiedSalesOrderLine {
                    line_no,
                    part_id: pid,
                    local_sku: local,
                    plant: b1.plant_id.clone(),
                    warehouse: StorageLocation::from(l.whs_code.trim()),
                    quantity: l.quantity,
                    open_qty: l.effective_open_qty(),
                    unit,
                    net_value: net_val,
                    unit_price: l.price,
                    ship_date: l.ship_date,
                });
            }

            sales_orders.push(UnifiedSalesOrder {
                so_id: format!("B1-SO-{b1_co}-{}", so.doc_num.trim()),
                source_doc_num: so.doc_num.trim().to_string(),
                company: b1_co.clone(),
                plant: b1.plant_id.clone(),
                customer_id: so.card_code.trim().to_string(),
                origin: ErpOrigin::SapBusinessOne,
                currency: ccy,
                doc_date: so.doc_date,
                due_date: Some(so.doc_due_date),
                customer_po_ref: String::new(),
                is_open: so.is_open(),
                lines,
            });
        }
    }

    let avc_migration = migrate_lovc_to_avc(&variant_tables, &variant_deps);

    Ok(UnifiedEntityGraph {
        snapshot_id: snapshot.snapshot_id.clone(),
        as_of_date: snapshot.as_of_date,
        entities,
        parts,
        sku_crosswalk,
        plant_mrp,
        boms,
        routings,
        stock_balances,
        purchase_orders,
        sales_orders,
        production_orders,
        intercompany_links,
        variant_tables,
        variant_deps,
        avc_migration,
        federation_stats: FederationStats::default(),
    })
}

// ============================================================================
// SAP S/4HANA CSV Exporter (Round-Trip Shadow Data Export)
// ============================================================================

/// Exports a [`UnifiedEntityGraph`] + live [`EventStore`] state to canonical SAP S/4HANA CSV tables.
pub fn export_to_sap_s4_csv(
    graph: &UnifiedEntityGraph,
    store: &dyn EventStore,
) -> SapBridgeResult<S4CsvBundle> {
    let mut extract = S4Extract::new(ErpOrigin::SapS4Hana);

    for entity in graph.entities.values() {
        extract
            .companies
            .insert(entity.company_code.clone(), entity.functional_currency);
        for p in &entity.plants {
            extract
                .plant_to_company
                .insert(p.clone(), entity.company_code.clone());
        }
    }

    // MARA
    for part in graph.parts.values() {
        extract.mara.push(MaraRow {
            matnr: part.part_id.as_str().to_string(),
            mtart: part.material_type.clone(),
            meins: part.base_unit.code().to_ascii_uppercase(),
            maktx: part.description.clone(),
            brgew: part.gross_weight,
            gewei: part.weight_unit.clone(),
        });
    }

    // MARC
    for mrp in &graph.plant_mrp {
        extract.marc.push(MarcRow {
            matnr: mrp.part_id.as_str().to_string(),
            werks: mrp.plant.as_str().to_string(),
            dismm: mrp.mrp_type.clone(),
            plifz: mrp.planned_delivery_days,
            eisbe: mrp.safety_stock,
            beskz: mrp.procurement_type.clone(),
            sobsl: mrp.special_procurement.clone(),
        });
    }

    // MARD: project live balances from EventStore via StockLedger::project (falling back to graph),
    // converting into CanonicalPart.base_unit (MARA.MEINS) and excluding InTransit/ProjectQStock
    // from unrestricted MARD.LABST.
    let mut mard_accum: BTreeMap<(String, String, String), (Decimal, Decimal, Decimal)> =
        BTreeMap::new();
    let mut projected_any = false;
    for co in graph.entities.keys() {
        let ledger = StockLedger::project(store, co)?;
        for pos in ledger.positions() {
            projected_any = true;
            if matches!(
                pos.key.bucket,
                StockBucket::InTransit
                    | StockBucket::ProjectQStock(_)
                    | StockBucket::AtSubcontractor { .. }
                    | StockBucket::SalesOrderEStock { .. }
                    | StockBucket::VendorConsignmentKStock { .. }
                    | StockBucket::CustomerReturns
            ) {
                continue;
            }
            let target_unit = graph
                .parts
                .get(&pos.key.part_id)
                .map(|p| p.base_unit)
                .unwrap_or(pos.base_unit);
            let conv_qty = if pos.base_unit != target_unit {
                Qty::new(pos.on_hand, pos.base_unit)
                    .convert_to(target_unit)
                    .map_err(|e| {
                        SapBridgeError::Validation(format!(
                            "cannot export MARD stock for '{}' at '{}/{}': incompatible unit {} vs MARA.MEINS {}: {e}",
                            pos.key.part_id,
                            pos.key.plant,
                            pos.key.storage_location,
                            pos.base_unit,
                            target_unit
                        ))
                    })?
                    .value
            } else {
                pos.on_hand
            };
            let key = (
                pos.key.plant.as_str().to_string(),
                pos.key.storage_location.as_str().to_string(),
                pos.key.part_id.as_str().to_string(),
            );
            let e = mard_accum
                .entry(key)
                .or_insert((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
            match pos.key.bucket {
                StockBucket::Unrestricted => e.0 = e.0.saturating_add(conv_qty),
                StockBucket::Quarantine => e.1 = e.1.saturating_add(conv_qty),
                StockBucket::Blocked => e.2 = e.2.saturating_add(conv_qty),
                StockBucket::InTransit
                | StockBucket::ProjectQStock(_)
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns => {}
            }
        }
    }
    if projected_any {
        for ((werks, lgort, matnr), (labst, insme, speme)) in mard_accum {
            extract.mard.push(MardRow {
                matnr,
                werks,
                lgort,
                labst,
                insme,
                speme,
            });
        }
    } else {
        for pos in &graph.stock_balances {
            let target_unit = graph
                .parts
                .get(&pos.part_id)
                .map(|p| p.base_unit)
                .unwrap_or(pos.unit);
            let conv = |q: Decimal| -> SapBridgeResult<Decimal> {
                if pos.unit != target_unit {
                    Ok(Qty::new(q, pos.unit)
                        .convert_to(target_unit)
                        .map_err(|e| {
                            SapBridgeError::Validation(format!(
                                "cannot export MARD stock for '{}' at '{}/{}': incompatible unit {} vs MARA.MEINS {}: {e}",
                                pos.part_id, pos.plant, pos.storage_location, pos.unit, target_unit
                            ))
                        })?
                        .value)
                } else {
                    Ok(q)
                }
            };
            extract.mard.push(MardRow {
                matnr: pos.part_id.as_str().to_string(),
                werks: pos.plant.as_str().to_string(),
                lgort: pos.storage_location.as_str().to_string(),
                labst: conv(pos.unrestricted)?,
                insme: conv(pos.quarantine)?,
                speme: conv(pos.blocked)?,
            });
        }
    }

    // STKO / STPO (preserve STLAN and STLAL so Production/Engineering/Alt BOMs never collapse)
    let mut stko_seen: BTreeSet<(String, String, String, String, String)> = BTreeSet::new();
    for ((_co, plant, parent), edges) in &graph.boms {
        for (idx, edge) in edges.iter().enumerate() {
            let stlan = if edge.stlan.trim().is_empty() {
                "1".to_string()
            } else {
                edge.stlan.trim().to_string()
            };
            let stlal = if edge.stlal.trim().is_empty() {
                "01".to_string()
            } else {
                edge.stlal.trim().to_string()
            };
            let hdr_key = (
                edge.bom_id.clone(),
                parent.as_str().to_string(),
                plant.as_str().to_string(),
                stlan.clone(),
                stlal.clone(),
            );
            if stko_seen.insert(hdr_key) {
                let base_uom = graph
                    .parts
                    .get(parent)
                    .map(|p| p.base_unit.code().to_ascii_uppercase())
                    .unwrap_or_else(|| "EA".to_string());
                extract.stko.push(StkoRow {
                    stlnr: edge.bom_id.clone(),
                    matnr: parent.as_str().to_string(),
                    werks: plant.as_str().to_string(),
                    stlan,
                    stlal,
                    bmeng: Decimal::ONE,
                    bmein: base_uom,
                    datuv: edge.valid_from,
                    datub: edge.valid_to,
                });
            }
            extract.stpo.push(StpoRow {
                stlnr: edge.bom_id.clone(),
                matnr: parent.as_str().to_string(),
                idnrk: edge.child_part_id.as_str().to_string(),
                menge: edge.quantity,
                meins: edge.unit.code().to_ascii_uppercase(),
                dumps: if edge.is_phantom {
                    "X".to_string()
                } else {
                    String::new()
                },
                datuv: edge.valid_from,
                datub: edge.valid_to,
                posnr: format!("{:04}", (idx + 1) * 10),
                werks: plant.as_str().to_string(),
            });
        }
    }

    // PLKO / PLPO (deduplicate PLPO rows per PLNNR when multiple PLNAL counters share one PLNNR)
    let mut plpo_emitted_plnnr: BTreeSet<String> = BTreeSet::new();
    for r in graph.routings.values() {
        extract.plko.push(PlkoRow {
            plnnr: r.routing_id.clone(),
            plnal: r.group_counter.clone(),
            matnr: r
                .part_id
                .as_ref()
                .map(|p| p.as_str().to_string())
                .unwrap_or_default(),
            werks: r
                .plant
                .as_ref()
                .map(|p| p.as_str().to_string())
                .unwrap_or_default(),
            ktext: r.description.clone(),
        });
        if plpo_emitted_plnnr.insert(r.routing_id.clone()) {
            for op in &r.operations {
                extract.plpo.push(PlpoRow {
                    plnnr: r.routing_id.clone(),
                    vornr: op.operation_no.clone(),
                    arbpl: op.work_center.clone(),
                    vgw01: op.setup_time,
                    vgw02: op.run_time,
                    vge01: op.setup_unit.clone(),
                    vge02: op.run_unit.clone(),
                    ltxa1: op.description.clone(),
                });
            }
        }
    }

    // EKKO / EKPO (disambiguate colliding EBELN across companies/orders so re-import never merges them)
    let mut po_doc_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for po in &graph.purchase_orders {
        *po_doc_counts.entry(po.source_doc_num.as_str()).or_insert(0) += 1;
    }
    let mut used_ebeln: BTreeSet<String> = BTreeSet::new();
    for (idx, po) in graph.purchase_orders.iter().enumerate() {
        let base_ebeln = if po_doc_counts
            .get(po.source_doc_num.as_str())
            .copied()
            .unwrap_or(0)
            > 1
        {
            format!("{}-{}", po.company, po.source_doc_num)
        } else {
            po.source_doc_num.clone()
        };
        let export_ebeln = if used_ebeln.insert(base_ebeln.clone()) {
            base_ebeln
        } else {
            let fallback = format!("{base_ebeln}-{}", idx + 1);
            used_ebeln.insert(fallback.clone());
            fallback
        };
        extract.ekko.push(EkkoRow {
            ebeln: export_ebeln.clone(),
            bukrs: po.company.as_str().to_string(),
            lifnr: po.vendor_id.as_str().to_string(),
            waers: po.currency.as_str().to_string(),
            bedat: Some(po.doc_date),
        });
        for l in &po.lines {
            extract.ekpo.push(EkpoRow {
                ebeln: export_ebeln.clone(),
                ebelp: format!("{:05}", l.line_no),
                matnr: l.part_id.as_str().to_string(),
                werks: l.plant.as_str().to_string(),
                menge: l.quantity,
                netpr: l.unit_price,
                knttp: l.account_assignment.clone(),
                ps_psp_pnr: l
                    .wbs_id
                    .as_ref()
                    .map(|w| w.as_str().to_string())
                    .unwrap_or_default(),
                meins: l.unit.code().to_ascii_uppercase(),
            });
        }
    }

    // AFKO
    for wo in &graph.production_orders {
        extract.afko.push(AfkoRow {
            aufnr: wo.order_id.clone(),
            matnr: wo.part_id.as_str().to_string(),
            werks: wo.plant.as_str().to_string(),
            gamng: wo.quantity,
            gstrp: wo.start_date,
            gltrp: wo.finish_date,
            gmein: wo.unit.code().to_ascii_uppercase(),
        });
    }

    // VBAK / VBAP (disambiguate colliding VBELN across companies/orders)
    let mut so_doc_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for so in &graph.sales_orders {
        *so_doc_counts.entry(so.source_doc_num.as_str()).or_insert(0) += 1;
    }
    let mut used_vbeln: BTreeSet<String> = BTreeSet::new();
    for (idx, so) in graph.sales_orders.iter().enumerate() {
        let base_vbeln = if so_doc_counts
            .get(so.source_doc_num.as_str())
            .copied()
            .unwrap_or(0)
            > 1
        {
            format!("{}-{}", so.company, so.source_doc_num)
        } else {
            so.source_doc_num.clone()
        };
        let export_vbeln = if used_vbeln.insert(base_vbeln.clone()) {
            base_vbeln
        } else {
            let fallback = format!("{base_vbeln}-{}", idx + 1);
            used_vbeln.insert(fallback.clone());
            fallback
        };
        extract.vbak.push(VbakRow {
            vbeln: export_vbeln.clone(),
            vkorg: so.company.as_str().to_string(),
            kunnr: so.customer_id.clone(),
            waerk: so.currency.as_str().to_string(),
            bstnk: so.customer_po_ref.clone(),
            audat: Some(so.doc_date),
            vdatu: so.due_date,
        });
        for l in &so.lines {
            extract.vbap.push(VbapRow {
                vbeln: export_vbeln.clone(),
                posnr: format!("{:06}", l.line_no),
                matnr: l.part_id.as_str().to_string(),
                werks: l.plant.as_str().to_string(),
                kwmeng: l.quantity,
                netwr: l.net_value,
                bstnk: so.customer_po_ref.clone(),
                vrkme: l.unit.code().to_ascii_uppercase(),
            });
        }
    }

    // MB51 from EventStore `stock.*` events (conserving stock across paired transfer rows,
    // skipping non-physical soft reservations/reversals, populating EBELN on PO GR / 102 reversals)
    let stock_evs = store.query(&EventFilter {
        aggregate_type: Some("stock".to_string()),
        ..Default::default()
    })?;
    let mut po_ref_by_event_id: BTreeMap<EventId, String> = BTreeMap::new();
    for ev in &stock_evs {
        if let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone())
            && payload.movement_type == MovementType::GoodsReceiptPo
            && payload.sap_code.trim() == "101"
        {
            let po_ref = if !payload.reference.trim().is_empty() {
                payload.reference.trim().to_string()
            } else {
                payload.order_id.unwrap_or_default()
            };
            if !po_ref.is_empty() {
                po_ref_by_event_id.insert(ev.id, po_ref);
            }
        }
    }

    for (idx, ev) in stock_evs.iter().enumerate() {
        let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone()) else {
            continue;
        };
        if matches!(
            payload.movement_type,
            MovementType::Reserve | MovementType::Unreserve
        ) || payload.layer_deltas.is_empty()
        {
            continue;
        }
        let mblnr = format!("49{:08}", idx + 1);
        let target_unit = graph
            .parts
            .get(&payload.part_id)
            .map(|p| p.base_unit)
            .unwrap_or(payload.base_unit);
        let (export_qty, export_unit) = if payload.base_unit != target_unit {
            let c = Qty::new(payload.base_qty.abs(), payload.base_unit)
                .convert_to(target_unit)
                .map_err(|e| {
                    SapBridgeError::Validation(format!(
                        "cannot export MB51 movement '{mblnr}' for '{}': incompatible unit {} vs MARA.MEINS {}: {e}",
                        payload.part_id, payload.base_unit, target_unit
                    ))
                })?;
            (c.value, target_unit)
        } else {
            (payload.base_qty.abs(), payload.base_unit)
        };
        let export_val = payload.total_value.abs();
        let meins = export_unit.code().to_ascii_uppercase();
        let waers = payload.currency.as_str().to_string();
        let aufnr = payload.order_id.clone().unwrap_or_default();
        let (ebeln, export_bwart) = if payload.movement_type == MovementType::GoodsReceiptPo
            && payload.sap_code.trim() == "101"
        {
            let r = if !payload.reference.trim().is_empty() {
                payload.reference.trim().to_string()
            } else {
                aufnr.clone()
            };
            (r, payload.sap_code.clone())
        } else if payload.movement_type == MovementType::Reversal
            && let Some(po_ref) = ev
                .reverses
                .and_then(|orig_id| po_ref_by_event_id.get(&orig_id).cloned())
        {
            (po_ref, "102".to_string())
        } else {
            (String::new(), payload.sap_code.clone())
        };

        match (payload.source_key.as_ref(), payload.dest_key.as_ref()) {
            (Some(src), Some(dst)) => {
                // Paired transfer: issue ("H") from source and receipt ("S") at destination.
                extract.mb51.push(Mb51Row {
                    mblnr: mblnr.clone(),
                    bwart: export_bwart.clone(),
                    matnr: payload.part_id.as_str().to_string(),
                    werks: src.plant.as_str().to_string(),
                    lgort: src.storage_location.as_str().to_string(),
                    menge: export_qty,
                    dmbtr: export_val,
                    waers: waers.clone(),
                    budat: payload.posting_date,
                    meins: meins.clone(),
                    shkzg: "H".to_string(),
                    ebeln: String::new(),
                    aufnr: aufnr.clone(),
                });
                extract.mb51.push(Mb51Row {
                    mblnr,
                    bwart: export_bwart,
                    matnr: payload.part_id.as_str().to_string(),
                    werks: dst.plant.as_str().to_string(),
                    lgort: dst.storage_location.as_str().to_string(),
                    menge: export_qty,
                    dmbtr: export_val,
                    waers,
                    budat: payload.posting_date,
                    meins,
                    shkzg: "S".to_string(),
                    ebeln: String::new(),
                    aufnr,
                });
            }
            (None, Some(dst)) => {
                let shkzg = if payload.base_qty.is_zero() && payload.total_value < Decimal::ZERO {
                    "H"
                } else {
                    "S"
                };
                extract.mb51.push(Mb51Row {
                    mblnr,
                    bwart: export_bwart,
                    matnr: payload.part_id.as_str().to_string(),
                    werks: dst.plant.as_str().to_string(),
                    lgort: dst.storage_location.as_str().to_string(),
                    menge: export_qty,
                    dmbtr: export_val,
                    waers,
                    budat: payload.posting_date,
                    meins,
                    shkzg: shkzg.to_string(),
                    ebeln,
                    aufnr,
                });
            }
            (Some(src), None) => {
                extract.mb51.push(Mb51Row {
                    mblnr,
                    bwart: export_bwart,
                    matnr: payload.part_id.as_str().to_string(),
                    werks: src.plant.as_str().to_string(),
                    lgort: src.storage_location.as_str().to_string(),
                    menge: export_qty,
                    dmbtr: export_val,
                    waers,
                    budat: payload.posting_date,
                    meins,
                    shkzg: "H".to_string(),
                    ebeln,
                    aufnr,
                });
            }
            (None, None) => {
                // Value-only movements such as MR21 StandardCostRevaluation carry exact plant/sloc
                // deltas in `layer_deltas`: group by `(werks, lgort)` for faithful round-trip.
                let mut reval_by_loc: BTreeMap<(String, String), Decimal> = BTreeMap::new();
                for d in &payload.layer_deltas {
                    let e = reval_by_loc
                        .entry((
                            d.stock_key.plant.as_str().to_string(),
                            d.stock_key.storage_location.as_str().to_string(),
                        ))
                        .or_insert(Decimal::ZERO);
                    *e = e.saturating_add(d.value_delta);
                }
                if reval_by_loc.is_empty() {
                    let werks = ev
                        .plant
                        .as_ref()
                        .map(|p| p.as_str().to_string())
                        .unwrap_or_default();
                    let shkzg = if payload.total_value < Decimal::ZERO {
                        "H"
                    } else {
                        "S"
                    };
                    extract.mb51.push(Mb51Row {
                        mblnr,
                        bwart: export_bwart,
                        matnr: payload.part_id.as_str().to_string(),
                        werks,
                        lgort: "MAIN".to_string(),
                        menge: export_qty,
                        dmbtr: export_val,
                        waers,
                        budat: payload.posting_date,
                        meins,
                        shkzg: shkzg.to_string(),
                        ebeln: String::new(),
                        aufnr,
                    });
                } else {
                    for ((werks, lgort), val_delta) in reval_by_loc {
                        let shkzg = if val_delta < Decimal::ZERO { "H" } else { "S" };
                        extract.mb51.push(Mb51Row {
                            mblnr: mblnr.clone(),
                            bwart: export_bwart.clone(),
                            matnr: payload.part_id.as_str().to_string(),
                            werks,
                            lgort,
                            menge: export_qty,
                            dmbtr: val_delta.abs(),
                            waers: waers.clone(),
                            budat: payload.posting_date,
                            meins: meins.clone(),
                            shkzg: shkzg.to_string(),
                            ebeln: String::new(),
                            aufnr: aufnr.clone(),
                        });
                    }
                }
            }
        }
    }

    // ACDOCA from EventStore `journal.posted` and `journal.reversed` events
    let journal_evs = store.query(&EventFilter {
        aggregate_type: Some("journal".to_string()),
        event_type: None,
        ..Default::default()
    })?;
    for ev in journal_evs {
        if ev.event_type != "journal.posted" && ev.event_type != "journal.reversed" {
            continue;
        }
        let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload.clone()) else {
            continue;
        };
        for (idx, line) in je.lines.iter().enumerate() {
            extract.acdoca.push(AcdocaRow {
                rbukrs: je.company.as_str().to_string(),
                belnr: je.id.clone(),
                docln: format!("{:06}", idx + 1),
                racct: line.account.as_str().to_string(),
                tsl: line.debit - line.credit,
                rtcur: line.currency.as_str().to_string(),
                hsl: line.functional_debit - line.functional_credit,
                rhcur: line.functional_currency.as_str().to_string(),
                budat: je.posting_date,
                vbund: line
                    .partner_company
                    .as_ref()
                    .map(|c| c.as_str().to_string())
                    .unwrap_or_default(),
                ps_posid: line
                    .wbs
                    .as_ref()
                    .map(|w| w.as_str().to_string())
                    .unwrap_or_default(),
                sgtxt: line.memo.clone(),
            });
        }
    }

    extract.variant_tables = graph.variant_tables.clone();
    extract.variant_deps = graph.variant_deps.clone();

    S4CsvBundle::from_extract(&extract)
}

/// Convenience helper exporting a standalone [`S4Extract`] directly to [`S4CsvBundle`].
pub fn export_s4_extract_to_csv(extract: &S4Extract) -> SapBridgeResult<S4CsvBundle> {
    S4CsvBundle::from_extract(extract)
}

/// Convenience helper exporting a standalone [`B1Extract`] directly to [`crate::b1::B1CsvBundle`].
pub fn export_b1_extract_to_csv(extract: &B1Extract) -> SapBridgeResult<crate::b1::B1CsvBundle> {
    crate::b1::B1CsvBundle::from_extract(extract)
}
