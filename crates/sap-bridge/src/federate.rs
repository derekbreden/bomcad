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

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Actor, CompanyCode, Currency, ErpOrigin, EventEnvelope, EventFilter, EventId,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, Money, PartId, PlantId, Qty,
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
    PlkoRow, PlpoRow, S4CsvBundle, S4Extract, StkoRow, StpoRow, VariantDep, VariantTableRow,
    VbakRow, VbapRow, migrate_lovc_to_avc, normalize_company_code,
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

    for routing in graph.routings.values() {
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
                format!("routing:{}", routing.routing_id),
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

    // 2. Append canonical MATDOC StockEventPayload events across ALL entities (S/4 + B1)
    let mut stock_events = Vec::new();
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
            if qty <= Decimal::ZERO {
                continue;
            }
            let event_id = EventId::now();
            let stock_key = StockKey::new(
                pos.company.clone(),
                pos.plant.clone(),
                pos.storage_location.clone(),
                pos.part_id.clone(),
                bucket.clone(),
                None,
                None,
            );
            let total_value = qty
                .checked_mul(pos.unit_cost)
                .ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "stock valuation overflow for '{}' at '{}/{}' (qty={} * unit_cost={})",
                        pos.part_id, pos.plant, pos.storage_location, qty, pos.unit_cost
                    ))
                })?
                .round_dp(pos.currency.minor_units());
            let layer_id = format!(
                "FED-{}-{}-{}-{}-{}",
                pos.company, pos.plant, pos.storage_location, pos.part_id, bucket
            );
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

        // Preserve B1 committed stock as a non-financial soft reservation delta.
        if pos.committed > Decimal::ZERO {
            let stock_key = StockKey::new(
                pos.company.clone(),
                pos.plant.clone(),
                pos.storage_location.clone(),
                pos.part_id.clone(),
                StockBucket::Unrestricted,
                None,
                None,
            );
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
                stock_key.pool_slug(),
                "stock.reserved",
                serde_json::to_value(&payload)?,
            )
            .with_occurred_at(as_of_ts + chrono::Duration::seconds(1))
            .with_correlation(&snapshot.snapshot_id);
            stock_events.push(env);
        }
    }
    let appended_stock = target_store.append(&stock_events)?;

    // 3. Federate Purchase Orders via canonical `bomcad_procure::PurchaseOrder`
    let mut po_count = 0usize;
    for upo in &graph.purchase_orders {
        let func_ccy = graph
            .entities
            .get(&upo.company)
            .map(|e| e.functional_currency)
            .unwrap_or(upo.currency);
        let fx_rate = if upo.currency == func_ccy {
            Decimal::ONE
        } else {
            snapshot
                .fx_table
                .rate(upo.currency, func_ccy, upo.doc_date)
                .unwrap_or(Decimal::ONE)
        };
        let po_lines: Vec<PoLine> = upo
            .lines
            .iter()
            .filter(|l| l.quantity > Decimal::ZERO && l.unit_price >= Decimal::ZERO)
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
            match PurchaseOrder::draft(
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
                Ok(mut po) => {
                    let _ = po.approve(&actor, target_store, BRIDGE_WRITER);
                    po_count += 1;
                }
                Err(_) => {
                    let env = EventEnvelope::new(
                        upo.company.clone(),
                        Some(upo.plant.clone()),
                        BRIDGE_ACTOR,
                        BRIDGE_WRITER,
                        "po",
                        &upo.po_id,
                        "po.federated_dirty",
                        serde_json::to_value(upo)?,
                    )
                    .with_occurred_at(date_to_utc(upo.doc_date))
                    .with_correlation(&snapshot.snapshot_id);
                    target_store.append(&[env])?;
                    po_count += 1;
                }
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

    // 5a. S/4 ACDOCA journals
    for s4 in &snapshot.s4_extracts {
        let mut by_doc: BTreeMap<(CompanyCode, String), Vec<&AcdocaRow>> = BTreeMap::new();
        for row in &s4.acdoca {
            let co = normalize_company_code(&row.rbukrs);
            by_doc
                .entry((co, row.belnr.trim().to_string()))
                .or_default()
                .push(row);
        }

        for ((co, belnr), rows) in by_doc {
            let func_ccy = s4.functional_currency(&co);
            let posting_date = rows
                .first()
                .map(|r| r.budat)
                .unwrap_or(snapshot.as_of_date);

            // Check whether per-transaction-currency TSL balances; if not, mirror balanced HSL.
            let mut tsl_by_ccy: BTreeMap<Currency, Decimal> = BTreeMap::new();
            let mut tsl_valid = true;
            for r in &rows {
                match Currency::new(&r.rtcur) {
                    Ok(c) => {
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
            let use_tx_ccy = tsl_valid && tsl_by_ccy.values().all(|v| v.is_zero());

            let mut lines = Vec::with_capacity(rows.len());
            for r in &rows {
                let acct = s4.map_account(&r.racct);
                ensure_account_registered(&mut finance, &acct);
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
                    account: acct,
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
                    memo: if r.sgtxt.trim().is_empty() {
                        format!("SAP ACDOCA {belnr}/{}", r.docln)
                    } else {
                        r.sgtxt.clone()
                    },
                });
            }

            let entry = JournalEntry {
                id: format!("S4-{co}-{belnr}"),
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

            if entry.validate_balanced().is_ok() {
                if finance.post_journal(target_store, &actor, entry).is_ok() {
                    journals_posted += 1;
                }
            } else {
                let q_ev = EventEnvelope::new(
                    co,
                    None,
                    BRIDGE_ACTOR,
                    BRIDGE_WRITER,
                    "journal",
                    entry.id.clone(),
                    "journal.quarantined",
                    serde_json::to_value(&entry)?,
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
                            "B1 JDT1 FC debit sum overflow for TransId={trans_id} in {}",
                            b1.company_code
                        ))
                    })?;
                    e.1 = e.1.checked_add(l.fc_credit).ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "B1 JDT1 FC credit sum overflow for TransId={trans_id} in {}",
                            b1.company_code
                        ))
                    })?;
                }
            }
            let use_fc = all_have_fc && fc_by_ccy.values().all(|(d, c)| d == c);

            let mut lines = Vec::with_capacity(jlines.len());
            for l in &jlines {
                let acct = b1.map_account(&l.account);
                ensure_account_registered(&mut finance, &acct);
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
                    memo: if l.line_memo.trim().is_empty() {
                        memo.clone()
                    } else {
                        l.line_memo.clone()
                    },
                });
            }

            let entry = JournalEntry {
                id: format!("B1-{}-{trans_id}", b1.company_code),
                company: b1.company_code.clone(),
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

            if entry.validate_balanced().is_ok() {
                if finance.post_journal(target_store, &actor, entry).is_ok() {
                    journals_posted += 1;
                }
            } else {
                let q_ev = EventEnvelope::new(
                    b1.company_code.clone(),
                    Some(b1.plant_id.clone()),
                    BRIDGE_ACTOR,
                    BRIDGE_WRITER,
                    "journal",
                    entry.id.clone(),
                    "journal.quarantined",
                    serde_json::to_value(&entry)?,
                )
                .with_occurred_at(date_to_utc(posting_date))
                .with_correlation(&snapshot.snapshot_id);
                target_store.append(&[q_ev])?;
                journals_quarantined += 1;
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

    // Index S/4 sales orders for intercompany link construction.
    let mut s4_so_by_vbeln: BTreeMap<String, (CompanyCode, String)> = BTreeMap::new();
    let mut s4_so_by_bstnk: BTreeMap<String, (CompanyCode, String)> = BTreeMap::new();

    // ---- Ingest S/4HANA extracts ----
    for s4 in &snapshot.s4_extracts {
        for (co, &ccy) in &s4.companies {
            entities
                .entry(co.clone())
                .or_insert_with(|| FederatedEntity {
                    company_code: co.clone(),
                    origin: s4.origin,
                    functional_currency: ccy,
                    plants: BTreeSet::new(),
                });
        }
        for (plant, co) in &s4.plant_to_company {
            let ccy = s4.functional_currency(co);
            entities
                .entry(co.clone())
                .or_insert_with(|| FederatedEntity {
                    company_code: co.clone(),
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
            for co in s4.companies.keys() {
                sku_crosswalk.insert((co.clone(), m.matnr.trim().to_string()), pid.clone());
            }
        }

        // MARC -> PlantMrpProfile
        for marc in &s4.marc {
            let co = s4.resolve_company_for_plant(&marc.werks);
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

        // Compute implied unit costs from MBEW / MB51 / EKPO for federated stock layer valuation.
        let mut unit_cost_by_plant_mat: BTreeMap<(String, String), Decimal> = BTreeMap::new();
        for mbew in &s4.mbew {
            let p = mbew.checked_effective_unit_price()?;
            if p > Decimal::ZERO {
                unit_cost_by_plant_mat.insert(
                    (mbew.bwkey.trim().to_string(), mbew.matnr.trim().to_string()),
                    p,
                );
            }
        }
        // Validate every VBAP row's implied unit price upfront so even unmatched VBAP rows cannot panic.
        for vbap in &s4.vbap {
            let _ = vbap.checked_unit_price()?;
        }
        let mut mb51_accum: BTreeMap<(String, String), (Decimal, Decimal)> = BTreeMap::new();
        let mut mb51_global_accum: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
        for m in &s4.mb51 {
            let co = s4.resolve_company_for_plant(&m.werks);
            let func_ccy = s4.functional_currency(&co);
            let row_ccy = Currency::new(&m.waers).unwrap_or(func_ccy);
            let amt = if row_ccy == func_ccy {
                m.dmbtr.abs()
            } else {
                snapshot
                    .fx_table
                    .convert(Money::new(m.dmbtr.abs(), row_ccy), func_ccy, m.budat)
                    .map(|v| v.amount)
                    .unwrap_or_else(|_| m.dmbtr.abs())
            };
            let q = m.menge.abs();
            if q > Decimal::ZERO && amt > Decimal::ZERO {
                let e = mb51_accum
                    .entry((m.werks.trim().to_string(), m.matnr.trim().to_string()))
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                e.0 = e.0.checked_add(amt).ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "MB51 value accumulation overflow for '{}' in '{}'",
                        m.matnr, m.werks
                    ))
                })?;
                e.1 = e.1.checked_add(q).ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "MB51 quantity accumulation overflow for '{}' in '{}'",
                        m.matnr, m.werks
                    ))
                })?;
                let g = mb51_global_accum
                    .entry(m.matnr.trim().to_string())
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                g.0 = g.0.checked_add(amt).ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "MB51 global value accumulation overflow for '{}'",
                        m.matnr
                    ))
                })?;
                g.1 = g.1.checked_add(q).ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "MB51 global quantity accumulation overflow for '{}'",
                        m.matnr
                    ))
                })?;
            }
        }
        let ekko_by_ebeln: BTreeMap<&str, &EkkoRow> =
            s4.ekko.iter().map(|h| (h.ebeln.trim(), h)).collect();
        let mut ekpo_unit_cost: BTreeMap<String, (Decimal, Currency)> = BTreeMap::new();
        for line in &s4.ekpo {
            if line.netpr > Decimal::ZERO {
                let ccy = ekko_by_ebeln
                    .get(line.ebeln.trim())
                    .and_then(|h| Currency::new(&h.waers).ok())
                    .unwrap_or(Currency::USD);
                ekpo_unit_cost
                    .entry(line.matnr.trim().to_string())
                    .or_insert((line.netpr, ccy));
            }
        }

        // MARD -> UnifiedStockPosition
        for m in &s4.mard {
            let co = s4.resolve_company_for_plant(&m.werks);
            let plant = PlantId::from(m.werks.trim());
            let ccy = s4.functional_currency(&co);
            let pid = PartId::from(m.matnr.trim());
            let unit = parts.get(&pid).map(|p| p.base_unit).unwrap_or(Unit::Ea);
            let key = (m.werks.trim().to_string(), m.matnr.trim().to_string());
            let unit_cost = if let Some(&p) = unit_cost_by_plant_mat.get(&key) {
                p
            } else if let Some(&(val, qty)) = mb51_accum.get(&key)
                && qty > Decimal::ZERO
            {
                val.checked_div(qty)
                    .ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "MB51 unit cost division overflow for '{}' in '{}' ({val} / {qty})",
                            m.matnr, m.werks
                        ))
                    })?
                    .round_dp(6)
            } else if let Some(&(val, qty)) = mb51_global_accum.get(m.matnr.trim())
                && qty > Decimal::ZERO
            {
                val.checked_div(qty)
                    .ok_or_else(|| {
                        SapBridgeError::Validation(format!(
                            "MB51 global unit cost division overflow for '{}' ({val} / {qty})",
                            m.matnr
                        ))
                    })?
                    .round_dp(6)
            } else if let Some(&(netpr, po_ccy)) = ekpo_unit_cost.get(m.matnr.trim()) {
                if po_ccy == ccy {
                    netpr
                } else {
                    snapshot
                        .fx_table
                        .convert(Money::new(netpr, po_ccy), ccy, snapshot.as_of_date)
                        .map(|v| v.amount)
                        .unwrap_or(netpr)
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

        // STKO / STPO -> boms
        let stko_plant: BTreeMap<&str, &str> = s4
            .stko
            .iter()
            .filter(|h| !h.werks.trim().is_empty())
            .map(|h| (h.stlnr.trim(), h.werks.trim()))
            .collect();
        for item in &s4.stpo {
            let werks = if !item.werks.trim().is_empty() {
                item.werks.trim()
            } else {
                stko_plant.get(item.stlnr.trim()).copied().unwrap_or("GLOBAL")
            };
            let co = s4.resolve_company_for_plant(werks);
            let plant = PlantId::from(werks);
            let parent = PartId::from(item.matnr.trim());
            let child = PartId::from(item.idnrk.trim());
            let unit = Unit::parse(&item.meins).unwrap_or(Unit::Ea);
            boms.entry((co, plant, parent.clone()))
                .or_default()
                .push(UnifiedBomEdge {
                    bom_id: item.stlnr.clone(),
                    parent_part_id: parent,
                    child_part_id: child,
                    quantity: item.menge,
                    unit,
                    is_phantom: item.is_phantom(),
                    valid_from: item.datuv,
                    valid_to: item.datub,
                    source_origin: s4.origin,
                });
        }

        // PLKO / PLPO -> routings
        let mut plpo_by_plnnr: BTreeMap<&str, Vec<&PlpoRow>> = BTreeMap::new();
        for op in &s4.plpo {
            plpo_by_plnnr.entry(op.plnnr.trim()).or_default().push(op);
        }
        for hdr in &s4.plko {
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
                hdr.plnnr.trim().to_string(),
                UnifiedRouting {
                    routing_id: hdr.plnnr.trim().to_string(),
                    group_counter: if hdr.plnal.trim().is_empty() {
                        "01".to_string()
                    } else {
                        hdr.plnal.clone()
                    },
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

        // EKKO / EKPO -> purchase_orders
        let mut ekpo_by_ebeln: BTreeMap<&str, Vec<&EkpoRow>> = BTreeMap::new();
        for l in &s4.ekpo {
            ekpo_by_ebeln.entry(l.ebeln.trim()).or_default().push(l);
        }
        for hdr in &s4.ekko {
            let co = normalize_company_code(&hdr.bukrs);
            let ccy = Currency::new(&hdr.waers).unwrap_or_else(|_| s4.functional_currency(&co));
            let raw_lines = ekpo_by_ebeln
                .get(hdr.ebeln.trim())
                .cloned()
                .unwrap_or_default();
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
            let co = s4.resolve_company_for_plant(&wo.werks);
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

        // VBAK / VBAP -> sales_orders
        let mut vbap_by_vbeln: BTreeMap<&str, Vec<&VbapRow>> = BTreeMap::new();
        for l in &s4.vbap {
            vbap_by_vbeln.entry(l.vbeln.trim()).or_default().push(l);
        }
        for hdr in &s4.vbak {
            let co = s4.resolve_company_for_plant(&hdr.vkorg);
            let ccy = Currency::new(&hdr.waerk).unwrap_or_else(|_| s4.functional_currency(&co));
            let raw_lines = vbap_by_vbeln
                .get(hdr.vbeln.trim())
                .cloned()
                .unwrap_or_default();
            let plant = raw_lines
                .first()
                .map(|l| PlantId::from(l.werks.trim()))
                .or_else(|| {
                    entities
                        .get(&co)
                        .and_then(|e| e.plants.iter().next().cloned())
                })
                .unwrap_or_else(|| PlantId::from(hdr.vkorg.trim()));

            s4_so_by_vbeln.insert(
                hdr.vbeln.trim().to_string(),
                (co.clone(), hdr.vbeln.trim().to_string()),
            );
            if !hdr.bstnk.trim().is_empty() {
                s4_so_by_bstnk.insert(
                    hdr.bstnk.trim().to_string(),
                    (co.clone(), hdr.vbeln.trim().to_string()),
                );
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
        let ent = entities
            .entry(b1.company_code.clone())
            .or_insert_with(|| FederatedEntity {
                company_code: b1.company_code.clone(),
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
            sku_crosswalk.insert((b1.company_code.clone(), local.clone()), pid.clone());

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
                .entry(b1.company_code.clone())
                .or_default();
            if !aliases.contains(&local) {
                aliases.push(local);
            }
        }

        // OITW -> UnifiedStockPosition
        for w in &b1.oitw {
            let local = w.item_code.trim().to_string();
            let pid = local_to_canon
                .get(&local)
                .cloned()
                .unwrap_or_else(|| PartId::from(local.as_str()));
            let unit = local_unit.get(&local).copied().unwrap_or(Unit::Ea);
            let unit_cost = if w.avg_price > Decimal::ZERO {
                w.avg_price
            } else {
                local_avg_price
                    .get(&local)
                    .copied()
                    .unwrap_or(Decimal::ZERO)
            };
            stock_balances.push(UnifiedStockPosition {
                company: b1.company_code.clone(),
                plant: b1.plant_id.clone(),
                storage_location: StorageLocation::from(w.whs_code.trim()),
                part_id: pid,
                local_sku: local,
                origin: ErpOrigin::SapBusinessOne,
                unrestricted: w.on_hand,
                quarantine: Decimal::ZERO,
                blocked: Decimal::ZERO,
                committed: w.is_commited,
                unit,
                unit_cost,
                currency: b1.functional_currency,
            });
        }

        // ITT1 -> boms
        for line in &b1.itt1 {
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
            boms.entry((b1.company_code.clone(), b1.plant_id.clone(), parent.clone()))
                .or_default()
                .push(UnifiedBomEdge {
                    bom_id: format!("B1-BOM-{}-{}", b1.company_code, line.father.trim()),
                    parent_part_id: parent,
                    child_part_id: child,
                    quantity: line.quantity,
                    unit,
                    is_phantom: line.is_phantom(),
                    valid_from: None,
                    valid_to: None,
                    source_origin: ErpOrigin::SapBusinessOne,
                });
        }

        let ocrd_map: BTreeMap<&str, &crate::b1::OcrdRow> = b1
            .ocrd
            .iter()
            .map(|r| (r.card_code.trim(), r))
            .collect();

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

            let matched_s4 = s4_so_by_vbeln
                .get(po.num_at_card.trim())
                .or_else(|| s4_so_by_bstnk.get(po.doc_num.trim()))
                .or_else(|| s4_so_by_bstnk.get(po.num_at_card.trim()));
            if let Some(seller) = ic_partner
                .clone()
                .or_else(|| matched_s4.map(|(co, _)| co.clone()))
            {
                intercompany_links.push(IntercompanyOrderLink {
                    buyer_company: b1.company_code.clone(),
                    buyer_po_num: po.doc_num.clone(),
                    seller_company: matched_s4
                        .map(|(co, _)| co.clone())
                        .unwrap_or(seller),
                    seller_so_num: matched_s4.map(|(_, vbeln)| vbeln.clone()),
                    matched: matched_s4.is_some(),
                });
            }

            let lines = por1_by_entry
                .get(&po.doc_entry)
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, l)| {
                    let local = l.item_code.trim().to_string();
                    let pid = local_to_canon
                        .get(&local)
                        .cloned()
                        .unwrap_or_else(|| PartId::from(local.as_str()));
                    let unit = local_unit.get(&local).copied().unwrap_or(Unit::Ea);
                    UnifiedPoLine {
                        line_no: if l.line_num > 0 {
                            l.line_num
                        } else {
                            (i + 1) as u32
                        },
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
                po_id: format!("B1-PO-{}-{}", b1.company_code, po.doc_num.trim()),
                source_doc_num: po.doc_num.trim().to_string(),
                company: b1.company_code.clone(),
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
            for (i, l) in rdr1_by_entry
                .get(&so.doc_entry)
                .into_iter()
                .flatten()
                .enumerate()
            {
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
                    line_no: if l.line_num > 0 {
                        l.line_num
                    } else {
                        (i + 1) as u32
                    },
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
                so_id: format!("B1-SO-{}-{}", b1.company_code, so.doc_num.trim()),
                source_doc_num: so.doc_num.trim().to_string(),
                company: b1.company_code.clone(),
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

    // MARD: project live balances from EventStore via StockLedger::project (falling back to graph).
    let mut mard_accum: BTreeMap<(String, String, String), (Decimal, Decimal, Decimal)> =
        BTreeMap::new();
    let mut projected_any = false;
    for co in graph.entities.keys() {
        if let Ok(ledger) = StockLedger::project(store, co) {
            for pos in ledger.positions() {
                projected_any = true;
                let key = (
                    pos.key.plant.as_str().to_string(),
                    pos.key.storage_location.as_str().to_string(),
                    pos.key.part_id.as_str().to_string(),
                );
                let e = mard_accum
                    .entry(key)
                    .or_insert((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
                match pos.key.bucket {
                    StockBucket::Unrestricted | StockBucket::ProjectQStock(_) | StockBucket::InTransit => {
                        e.0 = e.0.saturating_add(pos.on_hand);
                    }
                    StockBucket::Quarantine => e.1 = e.1.saturating_add(pos.on_hand),
                    StockBucket::Blocked => e.2 = e.2.saturating_add(pos.on_hand),
                }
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
            extract.mard.push(MardRow {
                matnr: pos.part_id.as_str().to_string(),
                werks: pos.plant.as_str().to_string(),
                lgort: pos.storage_location.as_str().to_string(),
                labst: pos.unrestricted,
                insme: pos.quarantine,
                speme: pos.blocked,
            });
        }
    }

    // STKO / STPO
    let mut stko_seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    for ((_co, plant, parent), edges) in &graph.boms {
        for (idx, edge) in edges.iter().enumerate() {
            let hdr_key = (
                edge.bom_id.clone(),
                parent.as_str().to_string(),
                plant.as_str().to_string(),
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
                    stlan: "1".to_string(),
                    stlal: "01".to_string(),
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

    // PLKO / PLPO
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

    // EKKO / EKPO
    for po in &graph.purchase_orders {
        extract.ekko.push(EkkoRow {
            ebeln: po.source_doc_num.clone(),
            bukrs: po.company.as_str().to_string(),
            lifnr: po.vendor_id.as_str().to_string(),
            waers: po.currency.as_str().to_string(),
            bedat: Some(po.doc_date),
        });
        for l in &po.lines {
            extract.ekpo.push(EkpoRow {
                ebeln: po.source_doc_num.clone(),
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

    // VBAK / VBAP
    for so in &graph.sales_orders {
        extract.vbak.push(VbakRow {
            vbeln: so.source_doc_num.clone(),
            vkorg: so.company.as_str().to_string(),
            kunnr: so.customer_id.clone(),
            waerk: so.currency.as_str().to_string(),
            bstnk: so.customer_po_ref.clone(),
            audat: Some(so.doc_date),
            vdatu: so.due_date,
        });
        for l in &so.lines {
            extract.vbap.push(VbapRow {
                vbeln: so.source_doc_num.clone(),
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

    // MB51 from EventStore `stock.*` events
    let stock_evs = store.query(&EventFilter {
        aggregate_type: Some("stock".to_string()),
        ..Default::default()
    })?;
    for (idx, ev) in stock_evs.iter().enumerate() {
        let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone()) else {
            continue;
        };
        if matches!(
            payload.movement_type,
            MovementType::Reserve | MovementType::Unreserve
        ) {
            continue;
        }
        let key = payload.dest_key.as_ref().or(payload.source_key.as_ref());
        let (werks, lgort) = key
            .map(|k| {
                (
                    k.plant.as_str().to_string(),
                    k.storage_location.as_str().to_string(),
                )
            })
            .unwrap_or_else(|| {
                (
                    ev.plant
                        .as_ref()
                        .map(|p| p.as_str().to_string())
                        .unwrap_or_default(),
                    "MAIN".to_string(),
                )
            });
        let shkzg = if payload.dest_key.is_some() && payload.source_key.is_none() {
            "S"
        } else {
            "H"
        };
        extract.mb51.push(Mb51Row {
            mblnr: format!("49{:08}", idx + 1),
            bwart: payload.sap_code,
            matnr: payload.part_id.as_str().to_string(),
            werks,
            lgort,
            menge: payload.base_qty,
            dmbtr: payload.total_value,
            waers: payload.currency.as_str().to_string(),
            budat: payload.posting_date,
            meins: payload.base_unit.code().to_ascii_uppercase(),
            shkzg: shkzg.to_string(),
            ebeln: String::new(),
            aufnr: payload.order_id.unwrap_or_default(),
        });
    }

    // ACDOCA from EventStore `journal.posted` events
    let journal_evs = store.query(&EventFilter {
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.posted".to_string()),
        ..Default::default()
    })?;
    for ev in journal_evs {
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
