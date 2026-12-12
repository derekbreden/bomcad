use std::collections::BTreeMap;

use bomcad_erp_core::{BusinessCalendar, PartId, PlantId, WbsId};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bom::BomEdge;

/// Replenishment procurement type for an [`MrpPart`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MakeOrBuy {
    Make,
    Buy,
    Transfer { source_plant: PlantId },
}

/// Lot-sizing policy applied to net requirements during MRP planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LotSizingRule {
    /// Order exact net requirement (`EX`).
    LotForLot,
    /// Order multiples of a fixed batch quantity (`FX`).
    FixedOrderQty(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Round up to the nearest vendor/packaging multiple (e.g. reel of 1000, box of 50).
    PackMultiple(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Combine net requirements across a look-ahead window of `N` working days (`PD`/`WB`).
    PeriodOfSupply(u32),
}

/// Planning master attributes for a single SKU inside a plant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpPart {
    pub part_id: PartId,
    pub plant: PlantId,
    pub lead_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    pub lot_sizing: LotSizingRule,
    pub make_or_buy: MakeOrBuy,
    /// Standard unit cost (buy price or make unit cost) for spend & what-if delta calculations.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
}

/// Origin of a firm scheduled receipt (open supply).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupplySource {
    PurchaseOrder,
    WorkOrder,
    StockTransferOrder,
}

/// Firm scheduled incoming supply (open PO, released WO, or in-transit STO).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledReceipt {
    pub id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub source: SupplySource,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

/// Top-level demand driver.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemandSource {
    SalesOrder,
    Wbs(WbsId),
    Forecast,
}

/// Independent demand entering MRP at any BOM level (Sales Order, ETO WBS, or Forecast).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndependentDemand {
    pub id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub source: DemandSource,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

/// Complete input snapshot for a time-phased MRP run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpInput {
    pub planning_date: NaiveDate,
    pub calendar: BusinessCalendar,
    pub parts: Vec<MrpPart>,
    pub bom_edges: Vec<BomEdge>,
    pub initial_stock: BTreeMap<PartId, Decimal>,
    pub scheduled_receipts: Vec<ScheduledReceipt>,
    pub independent_demands: Vec<IndependentDemand>,
}

/// Generated planned replenishment order kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedOrderKind {
    Make,
    Buy,
    Transfer { source_plant: PlantId },
}

/// Time-phased replenishment recommendation produced by MRP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedOrder {
    pub id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub kind: PlannedOrderKind,
    pub llc: u32,
    pub start_date: NaiveDate,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_cost: Decimal,
}

/// Multi-level pegging link tracing a planned order back through parent planned orders
/// to the root independent demand (Sales Order, ETO WBS, or Forecast).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeggingLink {
    pub planned_order_id: String,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_planned_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_part_id: Option<PartId>,
    pub root_demand_id: String,
    pub root_source: DemandSource,
    pub root_part_id: PartId,
    pub root_due_date: NaiveDate,
    pub level: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub pegged_qty: Decimal,
}

/// SAP MD04-style planner exception message category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MrpExceptionKind {
    /// Open supply arrives after a net deficit; bring receipt forward (SAP msg 10).
    Expedite,
    /// Open supply arrives earlier than needed; postpone receipt (SAP msg 15).
    Defer,
    /// Open supply is surplus across the entire planning horizon; cancel (SAP msg 20).
    Cancel,
    /// Order start date or requirement lies before `planning_date` (SAP msg 05/06).
    PastDue,
    /// Requirement cannot be covered on time within lead time.
    Shortage,
    /// Projected available inventory drops below configured safety stock.
    SafetyStockBreach,
}

/// Actionable exception emitted during MRP netting and rescheduling analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpException {
    pub part_id: PartId,
    pub kind: MrpExceptionKind,
    pub reference_id: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub message: String,
}

/// Row classification in a SAP `MD04` Stock/Requirements list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Md04ElementKind {
    Stock,
    ScheduledReceipt(SupplySource),
    IndependentDemand(DemandSource),
    DependentDemand,
    PlannedOrder(PlannedOrderKind),
}

/// Single chronological line item in a part's `MD04` Stock/Requirements list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Md04Row {
    pub date: NaiveDate,
    pub kind: Md04ElementKind,
    pub reference_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub available_qty: Decimal,
    pub exception_kinds: Vec<MrpExceptionKind>,
}

/// Complete `MD04` Stock/Requirements list for one SKU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Md04List {
    pub part_id: PartId,
    pub plant: PlantId,
    pub llc: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    pub rows: Vec<Md04Row>,
}

/// Summary of how a lower-level planned order traces all the way to a root demand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootPegChain {
    pub root_demand_id: String,
    pub root_source: DemandSource,
    pub root_part_id: PartId,
    pub root_due_date: NaiveDate,
    /// Ordered chain of planned order IDs from leaf to root (`[leaf_plo, ..., top_plo]`).
    pub order_chain: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub pegged_qty: Decimal,
}

/// Complete output of a time-phased MRP run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpOutput {
    pub planning_date: NaiveDate,
    pub llc_by_part: BTreeMap<PartId, u32>,
    pub planned_orders: Vec<PlannedOrder>,
    pub pegging_links: Vec<PeggingLink>,
    pub exceptions: Vec<MrpException>,
    pub md04: BTreeMap<PartId, Md04List>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_planned_spend: Decimal,
}

impl MrpOutput {
    pub fn pegging_for_order(&self, planned_order_id: &str) -> Vec<&PeggingLink> {
        self.pegging_links
            .iter()
            .filter(|l| l.planned_order_id == planned_order_id)
            .collect()
    }

    pub fn pegging_for_root_demand(&self, root_demand_id: &str) -> Vec<&PeggingLink> {
        self.pegging_links
            .iter()
            .filter(|l| l.root_demand_id == root_demand_id)
            .collect()
    }

    /// Walks parent `PeggingLink` pointers from `planned_order_id` up to its root demand(s).
    pub fn trace_to_roots(&self, planned_order_id: &str) -> Vec<RootPegChain> {
        let mut by_id: BTreeMap<&str, Vec<&PeggingLink>> = BTreeMap::new();
        for link in &self.pegging_links {
            by_id.entry(link.planned_order_id.as_str()).or_default().push(link);
        }
        let mut results = Vec::new();
        let Some(direct) = by_id.get(planned_order_id) else {
            return results;
        };
        for link in direct {
            let mut chain = vec![link.planned_order_id.clone()];
            let mut cur_parent = link.parent_planned_order_id.as_deref();
            let mut guard = 0usize;
            while let Some(pid) = cur_parent {
                guard += 1;
                if guard > 128 {
                    break;
                }
                chain.push(pid.to_string());
                cur_parent = by_id
                    .get(pid)
                    .and_then(|links| {
                        links
                            .iter()
                            .find(|pl| pl.root_demand_id == link.root_demand_id)
                            .or_else(|| links.first())
                    })
                    .and_then(|pl| pl.parent_planned_order_id.as_deref());
            }
            results.push(RootPegChain {
                root_demand_id: link.root_demand_id.clone(),
                root_source: link.root_source.clone(),
                root_part_id: link.root_part_id.clone(),
                root_due_date: link.root_due_date,
                order_chain: chain,
                pegged_qty: link.pegged_qty,
            });
        }
        results
    }
}
