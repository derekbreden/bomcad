use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, CompanyCode, Currency, ErpResult, EventEnvelope, EventFilter, EventId, EventStore,
    JournalEntry, LotId, PartId, PlantId, SerialNo, StorageLocation, Unit, WbsId, accounts,
};

use crate::remnants::{RemnantCutPayload, RemnantReceivedPayload, RemnantScrappedPayload};
use crate::types::{
    CostLayer, InventoryClass, LayerDelta, MovementType, ReservationDelta, StockBucket,
    StockEventPayload, StockKey, ValuationMethod,
};

/// Projected balance and open cost layers for a single [`StockKey`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockPosition {
    pub key: StockKey,
    pub base_unit: Unit,
    pub currency: Currency,
    pub inventory_class: InventoryClass,
    pub valuation_method: ValuationMethod,
    #[serde(with = "rust_decimal::serde::str")]
    pub on_hand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub reserved: Decimal,
    /// Open cost layers ordered oldest-first by `(received_at, layer_id)`.
    pub layers: Vec<CostLayer>,
}

impl StockPosition {
    pub fn available(&self) -> Decimal {
        if self.key.bucket.can_issue_or_deliver() {
            (self.on_hand - self.reserved).max(Decimal::ZERO)
        } else {
            Decimal::ZERO
        }
    }

    pub fn total_value(&self) -> Decimal {
        self.layers
            .iter()
            .fold(Decimal::ZERO, |acc, l| acc + l.remaining_value)
    }

    pub fn average_unit_cost(&self) -> Option<Decimal> {
        if self.on_hand > Decimal::ZERO {
            Some(self.total_value() / self.on_hand)
        } else {
            None
        }
    }

    pub fn inventory_account(&self) -> AccountCode {
        self.key.bucket.inventory_account(self.inventory_class)
    }
}

/// Aggregated stock breakdown for a part (optionally filtered by plant/location).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartStockSummary {
    pub part_id: PartId,
    pub base_unit: Option<Unit>,
    #[serde(with = "rust_decimal::serde::str")]
    pub unrestricted: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub reserved: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub available: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub q_stock: Decimal,
    pub q_stock_by_wbs: BTreeMap<WbsId, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub quarantine: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub in_transit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub blocked: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub at_subcontractor: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub sales_order_e_stock: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub vendor_consignment_k_stock: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub customer_returns: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_on_hand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub fifo_layer_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_value: Decimal,
}

/// Subledger-to-GL inventory reconciliation proof (`1300`+`1310`+`1315`+`1320`+`1330`+`1340`+`1390`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryReconciliation {
    pub company: CompanyCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub subledger_stock_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub subledger_wip_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub subledger_total_value: Decimal,
    pub subledger_by_account: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_raw_1300: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_wip_1310: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub gl_at_subcontractor_1315: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_fg_1320: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_q_stock_1330: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_quarantine_1340: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_in_transit_1390: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_inventory_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub difference: Decimal,
    pub is_reconciled: bool,
}

/// One chronological stock event entry in a lot or serial genealogy trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenealogyStep {
    pub event_id: EventId,
    pub occurred_at: DateTime<Utc>,
    pub posting_date: NaiveDate,
    pub movement_type: MovementType,
    pub sap_code: String,
    pub part_id: PartId,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<StockKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_key: Option<StockKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_qty: Decimal,
    pub base_unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_value: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
    pub actor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses: Option<EventId>,
    pub is_reversed: bool,
}

/// End-to-end forward and backward genealogy trace for a lot/batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotGenealogy {
    pub lot_id: LotId,
    pub part_ids: BTreeSet<PartId>,
    pub steps: Vec<GenealogyStep>,
    pub current_positions: Vec<StockPosition>,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_on_hand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_value: Decimal,
    pub issued_to_orders: BTreeSet<String>,
    pub produced_from_orders: BTreeSet<String>,
    pub upstream_lots: BTreeSet<LotId>,
    pub upstream_serials: BTreeSet<SerialNo>,
    pub downstream_lots: BTreeSet<LotId>,
    pub downstream_serials: BTreeSet<SerialNo>,
}

/// Current lifecycle status of a serialized unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SerialStatus {
    OnHand { key: StockKey },
    IssuedToOrder { order_id: String },
    Delivered { reference: String },
    Scrapped { reference: String },
    Unknown,
}

/// End-to-end forward and backward genealogy trace for a serialized unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SerialGenealogy {
    pub serial_no: SerialNo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub status: SerialStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_position: Option<StockPosition>,
    pub steps: Vec<GenealogyStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produced_from_order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_to_order: Option<String>,
    pub upstream_lots: BTreeSet<LotId>,
    pub upstream_serials: BTreeSet<SerialNo>,
    pub downstream_lots: BTreeSet<LotId>,
    pub downstream_serials: BTreeSet<SerialNo>,
}

/// Projected MATDOC + ACDOCA inventory & valuation state for one company.
#[derive(Debug, Clone, PartialEq)]
pub struct StockLedger {
    pub company: CompanyCode,
    positions: BTreeMap<StockKey, StockPosition>,
    wip_by_order: BTreeMap<String, Decimal>,
    remnant_raw_value: Decimal,
    gl_balances: BTreeMap<AccountCode, Decimal>,
    reversed_event_ids: BTreeSet<EventId>,
    stock_history: Vec<(EventEnvelope, StockEventPayload)>,
    journal_entries: Vec<JournalEntry>,
}

impl StockLedger {
    /// Replays all stock and journal events for `company` from any [`EventStore`].
    pub fn project(store: &dyn EventStore, company: &CompanyCode) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            ..Default::default()
        })?;
        Self::project_events(company, &events)
    }

    /// Replays an explicit slice of [`EventEnvelope`]s for `company` deterministically.
    pub fn project_events(company: &CompanyCode, events: &[EventEnvelope]) -> ErpResult<Self> {
        let mut ordered: Vec<&EventEnvelope> = events
            .iter()
            .filter(|e| &e.company == company)
            .collect();
        ordered.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.cmp(&b.id)));

        let mut ledger = Self {
            company: company.clone(),
            positions: BTreeMap::new(),
            wip_by_order: BTreeMap::new(),
            remnant_raw_value: Decimal::ZERO,
            gl_balances: BTreeMap::new(),
            reversed_event_ids: BTreeSet::new(),
            stock_history: Vec::new(),
            journal_entries: Vec::new(),
        };

        for ev in ordered {
            ledger.apply_envelope(ev)?;
        }

        Ok(ledger)
    }

    pub(crate) fn apply_envelope(&mut self, ev: &EventEnvelope) -> ErpResult<()> {
        if ev.company != self.company {
            return Ok(());
        }
        if ev.aggregate_type == "stock" && ev.event_type.starts_with("stock.") {
            if let Some(target) = ev.reverses {
                self.reversed_event_ids.insert(target);
            }
            let payload: StockEventPayload = serde_json::from_value(ev.payload.clone())?;
            self.apply_stock_event(ev, payload);
        } else if ev.aggregate_type == "remnant" {
            match ev.event_type.as_str() {
                "stock.remnant_received" => {
                    let p: RemnantReceivedPayload = serde_json::from_value(ev.payload.clone())?;
                    self.remnant_raw_value += p.remnant.original_value;
                }
                "stock.remnant_cut" => {
                    let p: RemnantCutPayload = serde_json::from_value(ev.payload.clone())?;
                    self.remnant_raw_value -= p.cut_value;
                    *self.wip_by_order.entry(p.order_id).or_insert(Decimal::ZERO) += p.cut_value;
                }
                "stock.remnant_scrapped" => {
                    let p: RemnantScrappedPayload = serde_json::from_value(ev.payload.clone())?;
                    self.remnant_raw_value -= p.scrapped_value;
                }
                _ => {}
            }
        } else if ev.aggregate_type == "journal"
            && (ev.event_type == "journal.posted" || ev.event_type == "journal.reversed")
        {
            let je: JournalEntry = serde_json::from_value(ev.payload.clone())?;
            self.apply_journal_entry(je);
        }
        Ok(())
    }

    fn apply_stock_event(&mut self, env: &EventEnvelope, payload: StockEventPayload) {
        for delta in &payload.layer_deltas {
            self.apply_layer_delta(delta);
        }
        for res in &payload.reservation_deltas {
            self.apply_reservation_delta(res);
        }
        if !payload.wip_delta.is_zero() {
            let order_key = payload
                .order_id
                .clone()
                .unwrap_or_else(|| payload.reference.clone());
            let entry = self.wip_by_order.entry(order_key).or_insert(Decimal::ZERO);
            *entry += payload.wip_delta;
        }
        let mut canonical_env = env.clone();
        canonical_env.seq = None;
        self.stock_history.push((canonical_env, payload));
    }

    fn apply_layer_delta(&mut self, delta: &LayerDelta) {
        let pos = self
            .positions
            .entry(delta.stock_key.clone())
            .or_insert_with(|| StockPosition {
                key: delta.stock_key.clone(),
                base_unit: delta.base_unit,
                currency: delta.currency,
                inventory_class: delta.inventory_class,
                valuation_method: delta.valuation_method,
                on_hand: Decimal::ZERO,
                reserved: Decimal::ZERO,
                layers: Vec::new(),
            });

        pos.base_unit = delta.base_unit;
        pos.currency = delta.currency;
        pos.valuation_method = delta.valuation_method;

        if let Some(existing) = pos.layers.iter_mut().find(|l| l.layer_id == delta.layer_id) {
            existing.remaining_qty += delta.qty_delta;
            existing.remaining_value += delta.value_delta;
            if existing.inventory_class.is_none() {
                existing.inventory_class = Some(delta.inventory_class);
            }
            if existing.remaining_qty > Decimal::ZERO
                && (matches!(
                    delta.valuation_method,
                    ValuationMethod::MovingAverage | ValuationMethod::StandardCost { .. }
                ) || (delta.qty_delta.is_zero() && !delta.value_delta.is_zero()))
            {
                existing.unit_cost =
                    (existing.remaining_value / existing.remaining_qty).round_dp(6);
            }
        } else if !delta.qty_delta.is_zero() || !delta.value_delta.is_zero() {
            pos.layers.push(CostLayer {
                layer_id: delta.layer_id.clone(),
                received_at: delta.received_at,
                source_event_id: delta.source_event_id,
                lot_id: delta.stock_key.lot_id.clone(),
                serial_no: delta.stock_key.serial_no.clone(),
                unit_cost: delta.unit_cost,
                remaining_qty: delta.qty_delta,
                remaining_value: delta.value_delta,
                currency: delta.currency,
                inventory_class: Some(delta.inventory_class),
            });
            pos.layers
                .sort_by(|a, b| a.received_at.cmp(&b.received_at).then(a.layer_id.cmp(&b.layer_id)));
        }

        pos.layers
            .retain(|l| !l.remaining_qty.is_zero() || !l.remaining_value.is_zero());
        if let Some(active_class) = pos.layers.last().and_then(|l| l.inventory_class) {
            pos.inventory_class = active_class;
        } else {
            pos.inventory_class = delta.inventory_class;
        }
        pos.on_hand = pos
            .layers
            .iter()
            .fold(Decimal::ZERO, |acc, l| acc + l.remaining_qty);
    }

    fn apply_reservation_delta(&mut self, res: &ReservationDelta) {
        let pos = self
            .positions
            .entry(res.stock_key.clone())
            .or_insert_with(|| StockPosition {
                key: res.stock_key.clone(),
                base_unit: res.base_unit,
                currency: res.currency,
                inventory_class: res.inventory_class,
                valuation_method: res.valuation_method,
                on_hand: Decimal::ZERO,
                reserved: Decimal::ZERO,
                layers: Vec::new(),
            });
        pos.reserved += res.reserved_delta;
    }

    fn apply_journal_entry(&mut self, je: JournalEntry) {
        for line in &je.lines {
            let bal = self
                .gl_balances
                .entry(line.account.clone())
                .or_insert(Decimal::ZERO);
            *bal += line.functional_debit - line.functional_credit;
        }
        self.journal_entries.push(je);
    }

    pub fn position(&self, key: &StockKey) -> Option<&StockPosition> {
        self.positions.get(key)
    }

    pub fn positions(&self) -> impl Iterator<Item = &StockPosition> {
        self.positions.values()
    }

    pub fn non_zero_positions(&self) -> impl Iterator<Item = &StockPosition> {
        self.positions
            .values()
            .filter(|p| !p.on_hand.is_zero() || !p.reserved.is_zero())
    }

    pub fn on_hand(&self, key: &StockKey) -> Decimal {
        self.positions
            .get(key)
            .map(|p| p.on_hand)
            .unwrap_or(Decimal::ZERO)
    }

    pub fn reserved(&self, key: &StockKey) -> Decimal {
        self.positions
            .get(key)
            .map(|p| p.reserved)
            .unwrap_or(Decimal::ZERO)
    }

    pub fn available(&self, key: &StockKey) -> Decimal {
        self.positions
            .get(key)
            .map(|p| p.available())
            .unwrap_or(Decimal::ZERO)
    }

    pub fn fifo_layers(&self, key: &StockKey) -> &[CostLayer] {
        self.positions
            .get(key)
            .map(|p| p.layers.as_slice())
            .unwrap_or(&[])
    }

    /// Returns all active positions holding a given serialized unit (`on_hand > 0`).
    pub fn active_serial_position(&self, serial_no: &SerialNo) -> Option<&StockPosition> {
        self.positions.values().find(|p| {
            p.key.serial_no.as_ref() == Some(serial_no) && p.on_hand > Decimal::ZERO
        })
    }

    /// Aggregates stock quantities and valuation for a part across all plants and locations.
    pub fn part_summary(&self, part_id: &PartId) -> PartStockSummary {
        self.summary_filtered(part_id, None, None)
    }

    /// Aggregates stock quantities and valuation for a part with optional plant/location filters.
    pub fn summary_filtered(
        &self,
        part_id: &PartId,
        plant: Option<&PlantId>,
        storage_location: Option<&StorageLocation>,
    ) -> PartStockSummary {
        let mut summary = PartStockSummary {
            part_id: part_id.clone(),
            base_unit: None,
            unrestricted: Decimal::ZERO,
            reserved: Decimal::ZERO,
            available: Decimal::ZERO,
            q_stock: Decimal::ZERO,
            q_stock_by_wbs: BTreeMap::new(),
            quarantine: Decimal::ZERO,
            in_transit: Decimal::ZERO,
            blocked: Decimal::ZERO,
            at_subcontractor: Decimal::ZERO,
            sales_order_e_stock: Decimal::ZERO,
            vendor_consignment_k_stock: Decimal::ZERO,
            customer_returns: Decimal::ZERO,
            total_on_hand: Decimal::ZERO,
            fifo_layer_value: Decimal::ZERO,
            total_value: Decimal::ZERO,
        };

        for pos in self.positions.values() {
            if &pos.key.part_id != part_id {
                continue;
            }
            if let Some(pl) = plant
                && &pos.key.plant != pl
            {
                continue;
            }
            if let Some(loc) = storage_location
                && &pos.key.storage_location != loc
            {
                continue;
            }
            summary.base_unit = Some(pos.base_unit);
            summary.total_on_hand += pos.on_hand;

            let val = if pos.key.bucket.is_vendor_consignment_k() {
                Decimal::ZERO
            } else {
                pos.total_value()
            };
            summary.total_value += val;
            if matches!(pos.valuation_method, ValuationMethod::Fifo) {
                summary.fifo_layer_value += val;
            }

            match &pos.key.bucket {
                StockBucket::Unrestricted => {
                    summary.unrestricted += pos.on_hand;
                    summary.reserved += pos.reserved;
                }
                StockBucket::ProjectQStock(wbs) => {
                    summary.q_stock += pos.on_hand;
                    if !pos.on_hand.is_zero() {
                        *summary
                            .q_stock_by_wbs
                            .entry(wbs.clone())
                            .or_insert(Decimal::ZERO) += pos.on_hand;
                    }
                }
                StockBucket::Quarantine => summary.quarantine += pos.on_hand,
                StockBucket::InTransit => summary.in_transit += pos.on_hand,
                StockBucket::Blocked => summary.blocked += pos.on_hand,
                StockBucket::AtSubcontractor { .. } => summary.at_subcontractor += pos.on_hand,
                StockBucket::SalesOrderEStock { .. } => {
                    summary.sales_order_e_stock += pos.on_hand;
                }
                StockBucket::VendorConsignmentKStock { .. } => {
                    summary.vendor_consignment_k_stock += pos.on_hand;
                }
                StockBucket::CustomerReturns => summary.customer_returns += pos.on_hand,
            }
        }

        // General available stock is strictly unrestricted minus unrestricted reservations;
        // project-dedicated Q-stock (1330), quarantine, in-transit, blocked, subcontractor,
        // sales-order E-stock, vendor consignment K-stock, and customer returns are isolated
        // and must NEVER leak into general available stock.
        summary.available = (summary.unrestricted - summary.reserved).max(Decimal::ZERO);

        summary
    }

    /// Weighted average unit cost for a part across a plant (owned buckets with `on_hand > 0`,
    /// excluding vendor-owned consignment `K` stock).
    pub fn weighted_average_cost(&self, plant: &PlantId, part_id: &PartId) -> Option<Decimal> {
        let s = self.summary_filtered(part_id, Some(plant), None);
        let owned_on_hand = s.total_on_hand - s.vendor_consignment_k_stock;
        if owned_on_hand > Decimal::ZERO {
            Some(s.total_value / owned_on_hand)
        } else {
            None
        }
    }

    pub fn q_stock_for_wbs(&self, wbs_id: &WbsId) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| {
                !p.on_hand.is_zero()
                    && matches!(&p.key.bucket, StockBucket::ProjectQStock(w) if w == wbs_id)
            })
            .collect()
    }

    pub fn quarantine_positions(&self) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| !p.on_hand.is_zero() && matches!(p.key.bucket, StockBucket::Quarantine))
            .collect()
    }

    pub fn in_transit_positions(&self) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| !p.on_hand.is_zero() && matches!(p.key.bucket, StockBucket::InTransit))
            .collect()
    }

    pub fn at_subcontractor_positions(&self) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| {
                !p.on_hand.is_zero() && matches!(p.key.bucket, StockBucket::AtSubcontractor { .. })
            })
            .collect()
    }

    pub fn at_subcontractor_for_vendor(&self, vendor_id: &str) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| {
                !p.on_hand.is_zero()
                    && matches!(&p.key.bucket, StockBucket::AtSubcontractor { vendor_id: v } if v == vendor_id)
            })
            .collect()
    }

    pub fn sales_order_e_stock_positions(&self) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| {
                !p.on_hand.is_zero() && matches!(p.key.bucket, StockBucket::SalesOrderEStock { .. })
            })
            .collect()
    }

    pub fn vendor_consignment_k_positions(&self) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| {
                !p.on_hand.is_zero()
                    && matches!(p.key.bucket, StockBucket::VendorConsignmentKStock { .. })
            })
            .collect()
    }

    pub fn customer_returns_positions(&self) -> Vec<&StockPosition> {
        self.positions
            .values()
            .filter(|p| !p.on_hand.is_zero() && matches!(p.key.bucket, StockBucket::CustomerReturns))
            .collect()
    }

    /// Sum of open FIFO layer inventory values across all owned FIFO-valued positions
    /// (excluding vendor-owned consignment `K` stock).
    pub fn total_fifo_layer_value(&self) -> Decimal {
        self.positions
            .values()
            .filter(|p| {
                !p.key.bucket.is_vendor_consignment_k()
                    && matches!(p.valuation_method, ValuationMethod::Fifo)
            })
            .fold(Decimal::ZERO, |acc, p| acc + p.total_value())
    }

    /// Total subledger value of all owned physical, in-transit, subcontractor, and tracked
    /// bar-remnant stock (excluding vendor-owned consignment `K` stock).
    pub fn total_stock_value(&self) -> Decimal {
        self.positions
            .values()
            .filter(|p| !p.key.bucket.is_vendor_consignment_k())
            .fold(self.remnant_raw_value, |acc, p| acc + p.total_value())
    }

    /// Total subledger WIP (`1310`) balance across open work orders.
    pub fn total_wip_value(&self) -> Decimal {
        self.wip_by_order
            .values()
            .copied()
            .fold(Decimal::ZERO, |acc, v| acc + v)
    }

    pub fn wip_balance_for_order(&self, order_id: &str) -> Decimal {
        self.wip_by_order
            .get(order_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Total inventory valuation (all stock buckets + open WIP).
    pub fn total_inventory_value(&self) -> Decimal {
        self.total_stock_value() + self.total_wip_value()
    }

    /// Net GL debit balance (`debits - credits` in functional currency) for an account code.
    pub fn gl_balance(&self, account: &str) -> Decimal {
        self.gl_balances
            .get(&AccountCode::from(account))
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Total inventory GL balance (`1300`+`1310`+`1315`+`1320`+`1330`+`1340`+`1390`).
    pub fn inventory_gl_balance(&self) -> Decimal {
        self.gl_balance(accounts::INVENTORY_RAW)
            + self.gl_balance(accounts::INVENTORY_WIP)
            + self.gl_balance(accounts::INVENTORY_AT_SUBCONTRACTOR)
            + self.gl_balance(accounts::INVENTORY_FG)
            + self.gl_balance(accounts::INVENTORY_Q_STOCK)
            + self.gl_balance(accounts::INVENTORY_QUARANTINE)
            + self.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT)
    }

    pub fn journal_entries(&self) -> &[JournalEntry] {
        &self.journal_entries
    }

    pub fn is_event_reversed(&self, event_id: EventId) -> bool {
        self.reversed_event_ids.contains(&event_id)
    }

    pub(crate) fn stock_history(&self) -> &[(EventEnvelope, StockEventPayload)] {
        &self.stock_history
    }

    pub(crate) fn stock_history_creation_order(
        &self,
        seq_by_id: &BTreeMap<EventId, u64>,
    ) -> Vec<&(EventEnvelope, StockEventPayload)> {
        let mut ordered: Vec<&(EventEnvelope, StockEventPayload)> =
            self.stock_history.iter().collect();
        ordered.sort_by(|(a, _), (b, _)| {
            a.recorded_at
                .cmp(&b.recorded_at)
                .then_with(|| match (seq_by_id.get(&a.id), seq_by_id.get(&b.id)) {
                    (Some(sa), Some(sb)) => sa.cmp(sb),
                    _ => std::cmp::Ordering::Equal,
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        ordered
    }

    /// Proves subledger inventory valuation equals GL inventory balance (`1300..1390` incl. `1315`) to exact `0.00`.
    pub fn reconcile(&self) -> InventoryReconciliation {
        let mut subledger_by_account: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        for code in [
            accounts::INVENTORY_RAW,
            accounts::INVENTORY_WIP,
            accounts::INVENTORY_AT_SUBCONTRACTOR,
            accounts::INVENTORY_FG,
            accounts::INVENTORY_Q_STOCK,
            accounts::INVENTORY_QUARANTINE,
            accounts::INTERCOMPANY_IN_TRANSIT,
        ] {
            subledger_by_account.insert(AccountCode::from(code), Decimal::ZERO);
        }

        let mut subledger_stock_value = self.remnant_raw_value;
        if !self.remnant_raw_value.is_zero() {
            *subledger_by_account
                .entry(AccountCode::from(accounts::INVENTORY_RAW))
                .or_insert(Decimal::ZERO) += self.remnant_raw_value;
        }
        for pos in self.positions.values() {
            if pos.key.bucket.is_vendor_consignment_k() {
                // Vendor consignment (SAP MKOL special stock K) is vendor-owned at $0.00 GL value
                // and excluded from GL inventory tie-out until 411 K withdrawal transfers ownership.
                continue;
            }
            for layer in &pos.layers {
                let val = layer.remaining_value;
                subledger_stock_value += val;
                let cls = layer.inventory_class.unwrap_or(pos.inventory_class);
                let acct = pos.key.bucket.inventory_account(cls);
                *subledger_by_account
                    .entry(acct)
                    .or_insert(Decimal::ZERO) += val;
            }
        }

        let subledger_wip_value = self.total_wip_value();
        *subledger_by_account
            .entry(AccountCode::from(accounts::INVENTORY_WIP))
            .or_insert(Decimal::ZERO) += subledger_wip_value;

        let subledger_total_value = subledger_stock_value + subledger_wip_value;

        let gl_raw_1300 = self.gl_balance(accounts::INVENTORY_RAW);
        let gl_wip_1310 = self.gl_balance(accounts::INVENTORY_WIP);
        let gl_at_subcontractor_1315 = self.gl_balance(accounts::INVENTORY_AT_SUBCONTRACTOR);
        let gl_fg_1320 = self.gl_balance(accounts::INVENTORY_FG);
        let gl_q_stock_1330 = self.gl_balance(accounts::INVENTORY_Q_STOCK);
        let gl_quarantine_1340 = self.gl_balance(accounts::INVENTORY_QUARANTINE);
        let gl_in_transit_1390 = self.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT);
        let gl_inventory_total = gl_raw_1300
            + gl_wip_1310
            + gl_at_subcontractor_1315
            + gl_fg_1320
            + gl_q_stock_1330
            + gl_quarantine_1340
            + gl_in_transit_1390;

        let difference = subledger_total_value - gl_inventory_total;

        let sub_for = |code: &str| {
            subledger_by_account
                .get(&AccountCode::from(code))
                .copied()
                .unwrap_or(Decimal::ZERO)
        };
        let per_account_reconciled = sub_for(accounts::INVENTORY_RAW) == gl_raw_1300
            && sub_for(accounts::INVENTORY_WIP) == gl_wip_1310
            && sub_for(accounts::INVENTORY_AT_SUBCONTRACTOR) == gl_at_subcontractor_1315
            && sub_for(accounts::INVENTORY_FG) == gl_fg_1320
            && sub_for(accounts::INVENTORY_Q_STOCK) == gl_q_stock_1330
            && sub_for(accounts::INVENTORY_QUARANTINE) == gl_quarantine_1340
            && sub_for(accounts::INTERCOMPANY_IN_TRANSIT) == gl_in_transit_1390;

        InventoryReconciliation {
            company: self.company.clone(),
            subledger_stock_value,
            subledger_wip_value,
            subledger_total_value,
            subledger_by_account,
            gl_raw_1300,
            gl_wip_1310,
            gl_at_subcontractor_1315,
            gl_fg_1320,
            gl_q_stock_1330,
            gl_quarantine_1340,
            gl_in_transit_1390,
            gl_inventory_total,
            difference,
            is_reconciled: difference.is_zero() && per_account_reconciled,
        }
    }

    /// Computes full forward & backward genealogy for a lot/batch.
    pub fn trace_lot(&self, lot_id: &LotId) -> LotGenealogy {
        let mut part_ids = BTreeSet::new();
        let mut steps = Vec::new();
        let mut issued_to_orders = BTreeSet::new();
        let mut produced_from_orders = BTreeSet::new();

        for (env, payload) in &self.stock_history {
            if payload.lot_id.as_ref() != Some(lot_id) {
                continue;
            }
            let is_rev = self.reversed_event_ids.contains(&env.id);
            part_ids.insert(payload.part_id.clone());

            if !is_rev
                && let Some(oid) = &payload.order_id
            {
                match payload.movement_type {
                    MovementType::GoodsIssueToOrder => {
                        issued_to_orders.insert(oid.clone());
                    }
                    MovementType::GoodsReceiptFromOrder => {
                        produced_from_orders.insert(oid.clone());
                    }
                    _ => {}
                }
            }

            steps.push(Self::to_genealogy_step(env, payload, is_rev));
        }

        let (upstream_lots, upstream_serials) = self.collect_order_inputs(&produced_from_orders);
        let (downstream_lots, downstream_serials) = self.collect_order_outputs(&issued_to_orders);

        let current_positions: Vec<StockPosition> = self
            .positions
            .values()
            .filter(|p| p.key.lot_id.as_ref() == Some(lot_id) && !p.on_hand.is_zero())
            .cloned()
            .collect();
        let current_on_hand = current_positions
            .iter()
            .fold(Decimal::ZERO, |acc, p| acc + p.on_hand);
        let current_value = current_positions
            .iter()
            .fold(Decimal::ZERO, |acc, p| acc + p.total_value());

        LotGenealogy {
            lot_id: lot_id.clone(),
            part_ids,
            steps,
            current_positions,
            current_on_hand,
            current_value,
            issued_to_orders,
            produced_from_orders,
            upstream_lots,
            upstream_serials,
            downstream_lots,
            downstream_serials,
        }
    }

    /// Computes full lifecycle & forward/backward genealogy for a serialized unit.
    pub fn trace_serial(&self, serial_no: &SerialNo) -> SerialGenealogy {
        let mut part_id = None;
        let mut lot_id = None;
        let mut steps = Vec::new();
        let mut produced_from_orders = BTreeSet::new();
        let mut issued_to_orders = BTreeSet::new();
        let mut last_terminal_status: Option<SerialStatus> = None;

        for (env, payload) in &self.stock_history {
            if payload.serial_no.as_ref() != Some(serial_no) {
                continue;
            }
            let is_rev = self.reversed_event_ids.contains(&env.id);
            part_id = Some(payload.part_id.clone());
            if payload.lot_id.is_some() {
                lot_id = payload.lot_id.clone();
            }

            if !is_rev {
                match payload.movement_type {
                    MovementType::GoodsIssueToOrder => {
                        let oid = payload
                            .order_id
                            .clone()
                            .unwrap_or_else(|| payload.reference.clone());
                        issued_to_orders.insert(oid.clone());
                        last_terminal_status = Some(SerialStatus::IssuedToOrder { order_id: oid });
                    }
                    MovementType::GoodsReceiptFromOrder => {
                        if let Some(oid) = &payload.order_id {
                            produced_from_orders.insert(oid.clone());
                        }
                    }
                    MovementType::SalesDelivery => {
                        last_terminal_status = Some(SerialStatus::Delivered {
                            reference: payload.reference.clone(),
                        });
                    }
                    MovementType::Scrap => {
                        last_terminal_status = Some(SerialStatus::Scrapped {
                            reference: payload.reference.clone(),
                        });
                    }
                    _ => {}
                }
            }

            steps.push(Self::to_genealogy_step(env, payload, is_rev));
        }

        let current_position = self.active_serial_position(serial_no).cloned();
        let status = match &current_position {
            Some(pos) => SerialStatus::OnHand {
                key: pos.key.clone(),
            },
            None => last_terminal_status.unwrap_or(SerialStatus::Unknown),
        };

        let (upstream_lots, upstream_serials) = self.collect_order_inputs(&produced_from_orders);
        let (downstream_lots, downstream_serials) = self.collect_order_outputs(&issued_to_orders);

        SerialGenealogy {
            serial_no: serial_no.clone(),
            part_id,
            lot_id,
            status,
            current_position,
            steps,
            produced_from_order: produced_from_orders.into_iter().next(),
            issued_to_order: issued_to_orders.into_iter().next(),
            upstream_lots,
            upstream_serials,
            downstream_lots,
            downstream_serials,
        }
    }

    fn collect_order_inputs(
        &self,
        orders: &BTreeSet<String>,
    ) -> (BTreeSet<LotId>, BTreeSet<SerialNo>) {
        let mut lots = BTreeSet::new();
        let mut serials = BTreeSet::new();
        if orders.is_empty() {
            return (lots, serials);
        }
        for (env, payload) in &self.stock_history {
            if self.reversed_event_ids.contains(&env.id) {
                continue;
            }
            if payload.movement_type == MovementType::GoodsIssueToOrder {
                let oid = payload
                    .order_id
                    .as_ref()
                    .unwrap_or(&payload.reference);
                if orders.contains(oid) {
                    if let Some(l) = &payload.lot_id {
                        lots.insert(l.clone());
                    }
                    if let Some(s) = &payload.serial_no {
                        serials.insert(s.clone());
                    }
                }
            }
        }
        (lots, serials)
    }

    fn collect_order_outputs(
        &self,
        orders: &BTreeSet<String>,
    ) -> (BTreeSet<LotId>, BTreeSet<SerialNo>) {
        let mut lots = BTreeSet::new();
        let mut serials = BTreeSet::new();
        if orders.is_empty() {
            return (lots, serials);
        }
        for (env, payload) in &self.stock_history {
            if self.reversed_event_ids.contains(&env.id) {
                continue;
            }
            if payload.movement_type == MovementType::GoodsReceiptFromOrder {
                let oid = payload
                    .order_id
                    .as_ref()
                    .unwrap_or(&payload.reference);
                if orders.contains(oid) {
                    if let Some(l) = &payload.lot_id {
                        lots.insert(l.clone());
                    }
                    if let Some(s) = &payload.serial_no {
                        serials.insert(s.clone());
                    }
                }
            }
        }
        (lots, serials)
    }

    fn to_genealogy_step(
        env: &EventEnvelope,
        payload: &StockEventPayload,
        is_reversed: bool,
    ) -> GenealogyStep {
        GenealogyStep {
            event_id: env.id,
            occurred_at: env.occurred_at,
            posting_date: payload.posting_date,
            movement_type: payload.movement_type,
            sap_code: payload.sap_code.clone(),
            part_id: payload.part_id.clone(),
            reference: payload.reference.clone(),
            order_id: payload.order_id.clone(),
            wbs_id: payload.wbs_id.clone(),
            source_key: payload.source_key.clone(),
            dest_key: payload.dest_key.clone(),
            lot_id: payload.lot_id.clone(),
            serial_no: payload.serial_no.clone(),
            base_qty: payload.base_qty,
            base_unit: payload.base_unit,
            total_value: payload.total_value,
            currency: payload.currency,
            partner_company: payload.partner_company.clone(),
            actor_id: env.actor_id.clone(),
            reverses: env.reverses,
            is_reversed,
        }
    }

    /// Returns the maximum `occurred_at` across all events on a given calendar date (UTC),
    /// used by `LedgerService` to guarantee strictly monotonic causal ordering within a date.
    pub(crate) fn max_occurred_at_on_date(&self, date: NaiveDate) -> Option<DateTime<Utc>> {
        self.stock_history
            .iter()
            .map(|(env, _)| env.occurred_at)
            .filter(|dt| dt.date_naive() == date)
            .max()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::LedgerService;
    use crate::types::{LedgerPolicy, MovementRequest, PartValuationConfig};
    use bomcad_erp_core::{Actor, FiscalPeriod, InMemoryEventStore, JournalLine, Qty};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().expect("valid decimal")
    }

    #[test]
    fn rt_p0_04_company_parts_policy_isolates_class_and_standard_cost() {
        let us01 = CompanyCode::new("US01");
        let mx01 = CompanyCode::new("MX01");
        let de01 = CompanyCode::new("DE01");
        let part = PartId::new("VT-DUAL-01");

        let policy = LedgerPolicy::new(Currency::USD)
            .with_company_currency(us01.clone(), Currency::USD)
            .with_company_currency(mx01.clone(), Currency::MXN)
            .with_company_currency(de01.clone(), Currency::EUR)
            .with_part(PartValuationConfig::new(
                part.clone(),
                Unit::Ea,
                ValuationMethod::Fifo,
                InventoryClass::Raw,
                Currency::EUR,
            ))
            .with_company_part(
                us01.clone(),
                PartValuationConfig::new(
                    part.clone(),
                    Unit::Ea,
                    ValuationMethod::StandardCost {
                        standard_unit_cost: dec("100.00"),
                    },
                    InventoryClass::FinishedGoods,
                    Currency::USD,
                ),
            )
            .with_company_part(
                mx01.clone(),
                PartValuationConfig::new(
                    part.clone(),
                    Unit::Ea,
                    ValuationMethod::StandardCost {
                        standard_unit_cost: dec("2000.00"),
                    },
                    InventoryClass::Raw,
                    Currency::MXN,
                ),
            );

        let us_cfg = policy.part_config_for(&us01, &part);
        assert_eq!(us_cfg.inventory_class, InventoryClass::FinishedGoods);
        assert_eq!(
            us_cfg.valuation_method,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec("100.00"),
            }
        );
        assert_eq!(us_cfg.currency, Currency::USD);

        let mx_cfg = policy.part_config(&mx01, &part);
        assert_eq!(mx_cfg.inventory_class, InventoryClass::Raw);
        assert_eq!(
            mx_cfg.valuation_method,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec("2000.00"),
            }
        );
        assert_eq!(mx_cfg.currency, Currency::MXN);

        // Unlisted company falls back to `parts` with its own functional currency
        let de_cfg = policy.part_config_for(&de01, &part);
        assert_eq!(de_cfg.inventory_class, InventoryClass::Raw);
        assert_eq!(de_cfg.valuation_method, ValuationMethod::Fifo);
        assert_eq!(de_cfg.currency, Currency::EUR);

        // JSON serde round-trip preserves `company_parts`
        let serialized = serde_json::to_string(&policy).expect("serialize LedgerPolicy");
        let roundtrip: LedgerPolicy =
            serde_json::from_str(&serialized).expect("deserialize LedgerPolicy");
        assert_eq!(roundtrip.part_config_for(&us01, &part), us_cfg);
        assert_eq!(roundtrip.part_config_for(&mx01, &part), mx_cfg);
    }

    #[test]
    fn rt_p0_04_depletion_credits_position_inventory_class_across_all_5_depletion_movements() {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("ledger-audit");
        let us01 = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let part = PartId::new("VT-FG-DEP-01");

        // Receive 20 units classified as FinishedGoods (GL 1320)
        let fg_policy = LedgerPolicy::new(Currency::USD)
            .with_company_currency(us01.clone(), Currency::USD)
            .with_part(PartValuationConfig::new(
                part.clone(),
                Unit::Ea,
                ValuationMethod::Fifo,
                InventoryClass::FinishedGoods,
                Currency::USD,
            ));
        LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::goods_receipt_po(
                us01.clone(),
                plant.clone(),
                "FG01",
                part.clone(),
                Qty::new(dec("20"), Unit::Ea),
                dec("50.00"),
                d(2026, 1, 5),
                "PO-FG-1",
            ),
        )
        .expect("initial FG receipt");

        // Now pass a mismatched policy claiming InventoryClass::Raw (1300) for all 5 depletions!
        let drifted_raw_policy = LedgerPolicy::new(Currency::USD)
            .with_company_currency(us01.clone(), Currency::USD)
            .with_part(PartValuationConfig::new(
                part.clone(),
                Unit::Ea,
                ValuationMethod::Fifo,
                InventoryClass::Raw,
                Currency::USD,
            ));

        // 1. GoodsIssueToOrder (261)
        let r261 = LedgerService::post_movement(
            &store,
            &admin,
            &drifted_raw_policy,
            MovementRequest::goods_issue_to_order(
                us01.clone(),
                plant.clone(),
                "FG01",
                part.clone(),
                Qty::new(dec("2"), Unit::Ea),
                d(2026, 1, 6),
                "WO-1",
            ),
        )
        .expect("261 issue");
        assert!(
            r261.journal_entry
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .any(|l| l.account.as_str() == accounts::INVENTORY_FG && l.credit == dec("100.00")),
            "261 must credit 1320 FG matching depleted position class"
        );

        // 2. SalesDelivery (601)
        let r601 = LedgerService::post_movement(
            &store,
            &admin,
            &drifted_raw_policy,
            MovementRequest::sales_delivery(
                us01.clone(),
                plant.clone(),
                "FG01",
                part.clone(),
                Qty::new(dec("3"), Unit::Ea),
                d(2026, 1, 7),
                "SO-1",
            ),
        )
        .expect("601 delivery");
        assert!(
            r601.journal_entry
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .any(|l| l.account.as_str() == accounts::INVENTORY_FG && l.credit == dec("150.00")),
            "601 must credit 1320 FG matching depleted position class"
        );

        // 3. Scrap (551)
        let r551 = LedgerService::post_movement(
            &store,
            &admin,
            &drifted_raw_policy,
            MovementRequest::scrap(
                us01.clone(),
                plant.clone(),
                "FG01",
                part.clone(),
                Qty::new(dec("1"), Unit::Ea),
                d(2026, 1, 8),
                "SCRAP-1",
            ),
        )
        .expect("551 scrap");
        assert!(
            r551.journal_entry
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .any(|l| l.account.as_str() == accounts::INVENTORY_FG && l.credit == dec("50.00")),
            "551 must credit 1320 FG matching depleted position class"
        );

        // 4. CycleCountAdjustment negative (702)
        let r702 = LedgerService::post_movement(
            &store,
            &admin,
            &drifted_raw_policy,
            MovementRequest::cycle_count(
                us01.clone(),
                plant.clone(),
                "FG01",
                part.clone(),
                Qty::new(dec("-2"), Unit::Ea),
                d(2026, 1, 9),
                "CC-702",
            ),
        )
        .expect("702 cycle count loss");
        assert!(
            r702.journal_entry
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .any(|l| l.account.as_str() == accounts::INVENTORY_FG && l.credit == dec("100.00")),
            "702 must credit 1320 FG matching depleted position class"
        );

        // 5. Value-preserving transfer (StoShip 641)
        let r641 = LedgerService::post_movement(
            &store,
            &admin,
            &drifted_raw_policy,
            MovementRequest::sto_ship(
                us01.clone(),
                plant.clone(),
                "FG01",
                plant.clone(),
                "FG01",
                part.clone(),
                Qty::new(dec("4"), Unit::Ea),
                d(2026, 1, 10),
                "STO-641",
            ),
        )
        .expect("641 sto ship");
        assert!(
            r641.journal_entry
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .any(|l| l.account.as_str() == accounts::INVENTORY_FG && l.credit == dec("200.00")),
            "641 must credit 1320 FG matching depleted position class"
        );

        let ledger = StockLedger::project(&store, &us01).expect("project");
        let recon = ledger.reconcile();
        assert!(
            recon.is_reconciled,
            "all 6 inventory accounts must reconcile per-account: {recon:?}"
        );
        assert_eq!(recon.difference, Decimal::ZERO);
        assert_eq!(recon.gl_raw_1300, Decimal::ZERO);
        assert_eq!(recon.gl_wip_1310, dec("100.00"));
        assert_eq!(recon.gl_fg_1320, dec("400.00"));
        assert_eq!(recon.gl_in_transit_1390, dec("200.00"));
    }

    #[test]
    fn rt_p0_04_reconcile_requires_per_account_equality_across_all_6_inventory_accounts() {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("ledger-audit");
        let us01 = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let policy = LedgerPolicy::new(Currency::USD)
            .with_company_currency(us01.clone(), Currency::USD);

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                us01.clone(),
                plant,
                "RAW1",
                "RAW-PART",
                Qty::new(dec("10"), Unit::Ea),
                dec("10.00"),
                d(2026, 1, 5),
                "PO-RAW-1",
            ),
        )
        .expect("receipt");

        let recon_ok = StockLedger::project(&store, &us01).unwrap().reconcile();
        assert!(recon_ok.is_reconciled);

        // Inject offsetting misclassification between 1300 and 1320 (total GL inventory stays 100.00!)
        let reclass = JournalEntry {
            id: "JE-MISCLASS-1".into(),
            company: us01.clone(),
            posting_date: d(2026, 1, 6),
            document_date: d(2026, 1, 6),
            period: FiscalPeriod::new(2026, 1).unwrap(),
            reference: "MISCLASS".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "Dr FG"),
                JournalLine::credit(
                    accounts::INVENTORY_RAW,
                    dec("100.00"),
                    Currency::USD,
                    "Cr Raw",
                ),
            ],
        };
        let env = EventEnvelope::new(
            us01.clone(),
            None,
            &admin.id,
            "test",
            "journal",
            &reclass.id,
            "journal.posted",
            serde_json::to_value(&reclass).unwrap(),
        );
        store.append(&[env]).unwrap();

        let recon_bad = StockLedger::project(&store, &us01).unwrap().reconcile();
        assert_eq!(recon_bad.difference, Decimal::ZERO);
        assert!(
            !recon_bad.is_reconciled,
            "offsetting 1300 vs 1320 mismatch must fail per-account reconciliation"
        );
    }
}
