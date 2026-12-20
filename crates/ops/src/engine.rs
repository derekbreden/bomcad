use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    accounts, Actor, Authorizer, CompanyCode, CostCenter, Currency, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine,
    PartId, Permission, PlantId, Qty, Revision, StorageLocation, Unit, WbsId,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use crate::costing::{compute_job_costing_sheet, compute_job_costing_sheet_with_quote, JobCostingSheet};
use crate::routing::{Routing, RoutingId, SubcontractOperation};
use crate::transfer_ops::WoOperationTransferredPayload;
use crate::work_center::{WorkCenter, WorkCenterExtensions, WorkCenterId};
use crate::work_order::{
    ComponentReservation, ExecutionOwnership, KitIssueLine, OperationConfirmation,
    OperationConfirmationInput, OperationTransfer, OutsideProcessReceiptInput,
    OutsideProcessRecord, OutsideProcessSendInput, RemnantReturnInput, RemnantReturnRecord,
    ReplacementMaterialRequirement, ScrapAndRemakeInput, ScrapRemakeRecord, WorkOrder,
    WorkOrderCancellation, WorkOrderEcoHold, WorkOrderId, WorkOrderRemakeSummary,
    WorkOrderRescheduleRecord, WorkOrderStatus,
};

/// Input payload to create a new planned [`WorkOrder`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWorkOrderInput {
    pub id: WorkOrderId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub revision: Revision,
    pub planned_qty: Qty,
    pub routing_id: RoutingId,
    pub wbs_id: Option<WbsId>,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate: Decimal,
    /// Optional explicit standard unit cost; if `None`, computed automatically from reservations + routing!
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard_unit_cost: Option<Decimal>,
    pub planned_start: NaiveDate,
    pub planned_due: NaiveDate,
    pub git_commit: Option<String>,
    pub reservations: Vec<ComponentReservation>,
}

/// Input payload to complete a [`WorkOrder`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteOrderInput {
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    pub completion_date: NaiveDate,
    #[serde(default = "default_true")]
    pub backflush_remaining: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReceiptBasis {
    Standard,
    Actual,
}

/// Result returned by every state-mutating shop-floor operation.
#[derive(Debug, Clone)]
pub struct WorkOrderOutcome {
    pub order: WorkOrder,
    pub journal_entries: Vec<JournalEntry>,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoCreatedPayload {
    order: WorkOrder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoReleasedPayload {
    work_order_id: WorkOrderId,
    release_date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoKittedPayload {
    work_order_id: WorkOrderId,
    issue_date: NaiveDate,
    issued_lines: Vec<IssuedComponentRecord>,
    #[serde(with = "rust_decimal::serde::str")]
    total_material_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_functional_cost: Decimal,
    journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IssuedComponentRecord {
    part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    line_cost: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoOperationConfirmedPayload {
    work_order_id: WorkOrderId,
    confirmation: OperationConfirmation,
    #[serde(with = "rust_decimal::serde::str")]
    functional_wip_delta: Decimal,
    journal_entry_id: Option<String>,
    #[serde(default)]
    is_final_op: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_transfer: Option<OperationTransfer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoScrappedPayload {
    work_order_id: WorkOrderId,
    seq: u32,
    #[serde(with = "rust_decimal::serde::str")]
    scrap_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    scrap_cost: Decimal,
    reason: Option<String>,
    date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoReceiptPayload {
    work_order_id: WorkOrderId,
    #[serde(with = "rust_decimal::serde::str")]
    good_qty: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    scrap_qty: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    scrap_cost: Decimal,
    completion_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    fg_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    usage_variance: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    functional_usage_variance: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    functional_scrap_cost: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str")]
    remaining_functional_wip: Decimal,
    journal_entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scrap_journal_entry_id: Option<String>,
}

/// Result returned by [`OpsEngine::record_scrap_and_remake`].
#[derive(Debug, Clone)]
pub struct ScrapRemakeOutcome {
    pub order: WorkOrder,
    pub record: ScrapRemakeRecord,
    pub summary: WorkOrderRemakeSummary,
    pub journal_entries: Vec<JournalEntry>,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoClosedPayload {
    work_order_id: WorkOrderId,
    close_date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoRescheduledPayload {
    record: WorkOrderRescheduleRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoCancelledPayload {
    cancellation: WorkOrderCancellation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoEcoHoldPlacedPayload {
    hold: WorkOrderEcoHold,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoEcoHoldReleasedPayload {
    work_order_id: WorkOrderId,
    eco_id: String,
    released_date: NaiveDate,
    released_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoScrappedWithRemakePayload {
    record: ScrapRemakeRecord,
    #[serde(with = "rust_decimal::serde::str")]
    functional_wip_credit: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoRemnantReturnedPayload {
    record: RemnantReturnRecord,
    #[serde(with = "rust_decimal::serde::str")]
    functional_wip_credit: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoOutsideProcessPayload {
    record: OutsideProcessRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoQuoteLinkedPayload {
    work_order_id: WorkOrderId,
    #[serde(with = "rust_decimal::serde::str")]
    quoted_revenue: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    quoted_cost_total: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_ref: Option<String>,
}

fn default_unit_ea() -> Unit {
    Unit::Ea
}

#[derive(Debug, Clone, Deserialize)]
struct WoComponentUpdateItem {
    part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    qty_required: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    qty_issued: Decimal,
    #[serde(default = "default_unit_ea")]
    unit: Unit,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    unit_standard_cost: Option<Decimal>,
}

#[derive(Debug, Clone, Deserialize)]
struct WoComponentsUpdatedPayload {
    work_order_id: WorkOrderId,
    #[serde(default)]
    components: Vec<WoComponentUpdateItem>,
    #[serde(default)]
    components_replaced: Option<bool>,
}

fn parse_payload_decimal(v: Option<&serde_json::Value>) -> Option<Decimal> {
    match v? {
        serde_json::Value::String(s) => s.trim().parse::<Decimal>().ok(),
        serde_json::Value::Number(n) => n.to_string().parse::<Decimal>().ok(),
        _ => None,
    }
}

struct StagedKitIssue {
    issued_records: Vec<IssuedComponentRecord>,
    total_tx: Decimal,
    total_fn: Decimal,
    je_lines: Vec<JournalLine>,
}

/// Shop-floor Operations Engine managing work centers, routings, work orders,
/// balanced WIP/Labor/Overhead/Variance journal entries, and `wo.*` event sourcing.
#[derive(Debug, Default)]
pub struct OpsEngine {
    pub writer_id: String,
    work_centers: BTreeMap<WorkCenterId, WorkCenter>,
    /// R9 side-map of per-work-center extensions (alternate overflow WC, machine count,
    /// shifts/day, dedicated setup rate) keyed by `WorkCenterId::as_str()`.
    pub wc_extensions: BTreeMap<String, WorkCenterExtensions>,
    pub(crate) routings: BTreeMap<RoutingId, Routing>,
    subcontract_ops: BTreeMap<(RoutingId, u32), SubcontractOperation>,
    pub(crate) orders: BTreeMap<WorkOrderId, WorkOrder>,
    release_order: Vec<WorkOrderId>,
    cancelled_orders: BTreeMap<WorkOrderId, WorkOrderCancellation>,
    reschedule_history: BTreeMap<WorkOrderId, Vec<WorkOrderRescheduleRecord>>,
    pub(crate) eco_holds: BTreeMap<WorkOrderId, WorkOrderEcoHold>,
    quality_holds: BTreeSet<WorkOrderId>,
    pub(crate) qty_remake: BTreeMap<WorkOrderId, Decimal>,
    received: BTreeMap<WorkOrderId, Decimal>,
    pub(crate) scrap_remake_records: BTreeMap<WorkOrderId, Vec<ScrapRemakeRecord>>,
    remnant_returns: BTreeMap<WorkOrderId, Vec<RemnantReturnRecord>>,
    outside_process_records: BTreeMap<WorkOrderId, Vec<OutsideProcessRecord>>,
    non_stock_wip_cost: BTreeMap<WorkOrderId, Decimal>,
    wip_at_subcontractor: BTreeMap<WorkOrderId, Decimal>,
    quoted_revenues: BTreeMap<WorkOrderId, (Decimal, Option<Decimal>)>,
    journal_seq: u64,
}

impl OpsEngine {
    pub fn new(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            work_centers: BTreeMap::new(),
            wc_extensions: BTreeMap::new(),
            routings: BTreeMap::new(),
            subcontract_ops: BTreeMap::new(),
            orders: BTreeMap::new(),
            release_order: Vec::new(),
            cancelled_orders: BTreeMap::new(),
            reschedule_history: BTreeMap::new(),
            eco_holds: BTreeMap::new(),
            quality_holds: BTreeSet::new(),
            qty_remake: BTreeMap::new(),
            received: BTreeMap::new(),
            scrap_remake_records: BTreeMap::new(),
            remnant_returns: BTreeMap::new(),
            outside_process_records: BTreeMap::new(),
            non_stock_wip_cost: BTreeMap::new(),
            wip_at_subcontractor: BTreeMap::new(),
            quoted_revenues: BTreeMap::new(),
            journal_seq: 0,
        }
    }

    pub fn register_work_center(&mut self, wc: WorkCenter) -> ErpResult<()> {
        wc.validate()?;
        self.work_centers.insert(wc.id.clone(), wc);
        Ok(())
    }

    /// Registers capacity/overflow/setup-rate extensions for `work_center_id`.
    pub fn register_work_center_extensions(
        &mut self,
        work_center_id: impl Into<String>,
        extensions: WorkCenterExtensions,
    ) -> ErpResult<()> {
        if let Some(setup_rate) = extensions.setup_rate_per_hr
            && setup_rate < Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "setup_rate_per_hr cannot be negative".into(),
            ));
        }
        self.wc_extensions.insert(work_center_id.into(), extensions);
        Ok(())
    }

    pub fn work_center_extensions(&self, work_center_id: &str) -> Option<&WorkCenterExtensions> {
        self.wc_extensions.get(work_center_id)
    }

    pub fn is_order_cancelled(&self, work_order_id: &WorkOrderId) -> bool {
        self.cancelled_orders.contains_key(work_order_id)
    }

    pub fn cancellation_for(&self, work_order_id: &WorkOrderId) -> Option<&WorkOrderCancellation> {
        self.cancelled_orders.get(work_order_id)
    }

    pub fn on_quality_hold(&self, id: &WorkOrderId) -> bool {
        self.quality_holds.contains(id)
    }

    pub fn require_quality_release(&self, id: &WorkOrderId) -> ErpResult<()> {
        if self.on_quality_hold(id) {
            return Err(ErpError::Validation(format!(
                "Work order {id} is on quality hold. Resolve the non-conformance in Quality before resuming work."
            )));
        }
        Ok(())
    }

    pub fn eco_hold_for(&self, work_order_id: &WorkOrderId) -> Option<&WorkOrderEcoHold> {
        self.eco_holds.get(work_order_id)
    }

    pub fn reschedule_history_for(
        &self,
        work_order_id: &WorkOrderId,
    ) -> &[WorkOrderRescheduleRecord] {
        self.reschedule_history
            .get(work_order_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn register_routing(&mut self, routing: Routing) -> ErpResult<()> {
        routing.validate()?;
        for op in &routing.operations {
            if !self.work_centers.contains_key(&op.work_center_id) {
                return Err(ErpError::NotFound(format!(
                    "work center '{}' not registered for routing '{}' op {}",
                    op.work_center_id, routing.id, op.seq
                )));
            }
        }
        self.routings.insert(routing.id.clone(), routing);
        Ok(())
    }

    /// Registers an outside-processing [`SubcontractOperation`] (minimum lot charge + per-unit
    /// vendor rate) on operation `seq` of an already-registered [`Routing`].
    pub fn register_subcontract_operation(
        &mut self,
        routing_id: &RoutingId,
        seq: u32,
        subcontract: SubcontractOperation,
    ) -> ErpResult<()> {
        subcontract.validate()?;
        let routing = self.routings.get(routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{routing_id}' not found"))
        })?;
        if routing.operation(seq).is_none() {
            return Err(ErpError::NotFound(format!(
                "operation seq {seq} not found on routing '{routing_id}'"
            )));
        }
        self.subcontract_ops
            .insert((routing_id.clone(), seq), subcontract);
        Ok(())
    }

    pub fn subcontract_operation(
        &self,
        routing_id: &RoutingId,
        seq: u32,
    ) -> Option<&SubcontractOperation> {
        self.subcontract_ops.get(&(routing_id.clone(), seq))
    }

    pub fn subcontract_operations_for_routing(
        &self,
        routing_id: &RoutingId,
    ) -> BTreeMap<u32, SubcontractOperation> {
        self.subcontract_ops
            .iter()
            .filter(|((rid, _), _)| rid == routing_id)
            .map(|((_, seq), sub)| (*seq, sub.clone()))
            .collect()
    }

    /// Returns the amortized outside-processing subcontract cost per unit for `(routing_id, seq)`
    /// at batch size `qty` (respecting `outside_min_lot_charge` floor).
    pub fn subcontract_cost_per_unit(
        &self,
        routing_id: &RoutingId,
        seq: u32,
        qty: Decimal,
        currency: Currency,
    ) -> ErpResult<Decimal> {
        match self.subcontract_operation(routing_id, seq) {
            Some(sub) => sub.subcontract_cost_per_unit(qty, currency),
            None => Ok(Decimal::ZERO),
        }
    }

    /// Computes total planned outside-processing subcontract cost across all outside-processed
    /// operations on `routing_id` for `qty`.
    pub fn planned_subcontract_cost(
        &self,
        routing_id: &RoutingId,
        qty: Decimal,
        currency: Currency,
    ) -> ErpResult<Decimal> {
        let routing = self.routings.get(routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{routing_id}' not found"))
        })?;
        let mut total = Decimal::ZERO;
        for op in &routing.operations {
            if let Some(sub) = self.subcontract_operation(routing_id, op.seq) {
                let cost = sub.planned_lot_cost(qty, currency)?;
                total = total.checked_add(cost).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "routing '{routing_id}' planned subcontract cost numeric overflow at op {}",
                        op.seq
                    ))
                })?;
            }
        }
        Ok(total)
    }

    pub fn qty_remake(&self, id: &WorkOrderId) -> Decimal {
        self.qty_remake.get(id).copied().unwrap_or(Decimal::ZERO)
    }

    /// Remaining good customer-deliverable units (`planned_qty - completed_qty`), preserving the
    /// full customer target quantity when scrapped units have been scheduled for remake.
    pub fn remaining_good_qty_to_deliver(&self, id: &WorkOrderId) -> Decimal {
        let Some(order) = self.orders.get(id) else {
            return Decimal::ZERO;
        };
        crate::work_order::remaining_output(
            order.planned_qty.value, order.completed_qty, order.scrapped_qty, self.qty_remake(id),
        )
    }

    pub fn remake_summary(&self, id: &WorkOrderId) -> Option<WorkOrderRemakeSummary> {
        let order = self.orders.get(id)?;
        let remake = self.qty_remake(id);
        let replacement_requirements = self
            .scrap_remake_records
            .get(id)
            .map(|recs| {
                recs.iter()
                    .flat_map(|r| r.replacement_requirements.iter().cloned())
                    .collect()
            })
            .unwrap_or_default();
        Some(WorkOrderRemakeSummary {
            work_order_id: order.id.clone(),
            target_good_qty: order.planned_qty.value,
            qty_remake: remake,
            gross_qty_to_start: order.planned_qty.value.saturating_add(remake),
            completed_qty: order.completed_qty,
            scrapped_qty: order.scrapped_qty,
            remaining_good_qty_to_deliver: self.remaining_good_qty_to_deliver(id),
            replacement_requirements,
        })
    }

    pub fn scrap_remake_records(&self, id: &WorkOrderId) -> &[ScrapRemakeRecord] {
        self.scrap_remake_records
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn remnant_returns(&self, id: &WorkOrderId) -> &[RemnantReturnRecord] {
        self.remnant_returns
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn outside_process_records(&self, id: &WorkOrderId) -> &[OutsideProcessRecord] {
        self.outside_process_records
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn wip_at_subcontractor_balance(&self, id: &WorkOrderId) -> Decimal {
        self.wip_at_subcontractor
            .get(id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    pub fn non_stock_wip_cost(&self, id: &WorkOrderId) -> Decimal {
        self.non_stock_wip_cost
            .get(id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    pub fn actual_outside_cost(&self, id: &WorkOrderId) -> Decimal {
        let sub_cost = self
            .outside_process_records
            .get(id)
            .map(|recs| {
                recs.iter()
                    .fold(Decimal::ZERO, |acc, r| acc.saturating_add(r.outside_service_cost))
            })
            .unwrap_or(Decimal::ZERO);
        sub_cost.saturating_add(self.non_stock_wip_cost(id))
    }

    pub fn current_wip_balance(&self, id: &WorkOrderId) -> Decimal {
        self.orders
            .get(id)
            .map(|o| {
                o.current_wip_balance()
                    .saturating_add(self.non_stock_wip_cost(id))
            })
            .unwrap_or(Decimal::ZERO)
    }

    fn checked_order_wip_tx(&self, order: &WorkOrder) -> ErpResult<Decimal> {
        let extra = self.non_stock_wip_cost(&order.id);
        order
            .checked_current_wip_balance()?
            .checked_add(extra)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' WIP balance numeric overflow",
                    order.id
                ))
            })
    }

    /// Computes the Quoted-vs-Actual [`JobCostingSheet`] for `work_order_id` from live `store` events.
    pub fn compute_job_costing_sheet(
        &self,
        work_order_id: &WorkOrderId,
        store: &dyn EventStore,
    ) -> ErpResult<JobCostingSheet> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        match self.quoted_revenues.get(work_order_id) {
            Some(&(rev, cost_opt)) => {
                compute_job_costing_sheet_with_quote(order, store, Some(rev), cost_opt)
            }
            None => compute_job_costing_sheet(order, store),
        }
    }

    pub fn work_center(&self, id: &WorkCenterId) -> Option<&WorkCenter> {
        self.work_centers.get(id)
    }

    pub fn work_centers(&self) -> &BTreeMap<WorkCenterId, WorkCenter> {
        &self.work_centers
    }

    pub fn routing(&self, id: &RoutingId) -> Option<&Routing> {
        self.routings.get(id)
    }

    pub fn routings(&self) -> &BTreeMap<RoutingId, Routing> {
        &self.routings
    }

    pub fn work_order(&self, id: &WorkOrderId) -> Option<&WorkOrder> {
        self.orders.get(id)
    }

    pub fn work_orders(&self) -> &BTreeMap<WorkOrderId, WorkOrder> {
        &self.orders
    }

    pub(crate) fn released_orders(&self) -> impl Iterator<Item = &WorkOrder> {
        self.release_order.iter().filter_map(|id| self.orders.get(id)).filter(|order| {
            order.status != WorkOrderStatus::Planned
                && order.status.is_open_for_scheduling()
                && !self.is_order_cancelled(&order.id)
        })
    }

    fn allocate_journal_id(
        seq: &mut u64,
        wo_id: &WorkOrderId,
        suffix: &str,
    ) -> ErpResult<String> {
        let next = seq.checked_add(1).ok_or_else(|| {
            ErpError::Validation("journal sequence counter overflow".into())
        })?;
        *seq = next;
        Ok(format!("JE-{}-{}-{:04}", wo_id, suffix, next))
    }

    fn observe_journal_id(seq: &mut u64, journal_entry_id: Option<&str>) {
        if let Some(id) = journal_entry_id {
            let parsed = id
                .rsplit_once('-')
                .and_then(|(_, suffix)| suffix.parse::<u64>().ok());
            match parsed {
                Some(n) => {
                    *seq = (*seq).max(n);
                }
                None => {
                    *seq = seq.saturating_add(1);
                }
            }
        }
    }

    fn stage_kit_issue(
        updated: &mut WorkOrder,
        issue_plan: Vec<KitIssueLine>,
    ) -> ErpResult<StagedKitIssue> {
        let mut issued_records = Vec::new();
        let mut cr_lines = Vec::new();
        let mut total_tx = Decimal::ZERO;
        let mut total_fn = Decimal::ZERO;
        let mat_acct = Self::inventory_material_account(&updated.wbs_id);

        for line in issue_plan {
            if line.qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "kit issue qty for '{}' must be positive",
                    line.part_id
                )));
            }
            let res = updated
                .reservations
                .iter_mut()
                .find(|r| r.part_id == line.part_id)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "component '{}' is not reserved on work order '{}'",
                        line.part_id, updated.id
                    ))
                })?;
            let unit_cost = line.actual_unit_cost.unwrap_or(res.unit_standard_cost);
            if unit_cost < Decimal::ZERO {
                return Err(ErpError::Validation(
                    "component unit cost cannot be negative".into(),
                ));
            }
            let new_issued = res.issued_qty.checked_add(line.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' component '{}' issued_qty numeric overflow ({} + {})",
                    updated.id, line.part_id, res.issued_qty, line.qty
                ))
            })?;
            let raw_tx = line.qty.checked_mul(unit_cost).ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' component '{}' kit issue cost numeric overflow ({} * {})",
                    updated.id, line.part_id, line.qty, unit_cost
                ))
            })?;
            let line_tx = Self::round_ccy(raw_tx, updated.currency);
            let cr = JournalLine::credit(
                mat_acct,
                line_tx,
                updated.currency,
                format!("Kit issue {} ({}) to {}", line.part_id, line.qty, updated.id),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(line.part_id.clone()), None);

            total_tx = total_tx.checked_add(line_tx).ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' kit issue total cost numeric overflow",
                    updated.id
                ))
            })?;
            total_fn = total_fn.checked_add(cr.functional_credit).ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' kit issue total functional cost numeric overflow",
                    updated.id
                ))
            })?;
            res.issued_qty = new_issued;
            if line_tx > Decimal::ZERO {
                cr_lines.push(cr);
            }
            issued_records.push(IssuedComponentRecord {
                part_id: line.part_id,
                qty: line.qty,
                unit_cost,
                line_cost: line_tx,
            });
        }

        if updated.status == WorkOrderStatus::Released {
            updated.status = WorkOrderStatus::Kitted;
        }
        updated.wip_material_cost = updated
            .wip_material_cost
            .checked_add(total_tx)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_material_cost numeric overflow",
                    updated.id
                ))
            })?;
        updated.wip_functional_balance = updated
            .wip_functional_balance
            .checked_add(total_fn)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_functional_balance numeric overflow",
                    updated.id
                ))
            })?;
        updated.checked_current_wip_balance()?;

        let je_lines = if total_tx > Decimal::ZERO {
            let mut dr = JournalLine::debit(
                accounts::INVENTORY_WIP,
                total_tx,
                updated.currency,
                format!("WIP material kit issue for {}", updated.id),
            )
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            dr.functional_currency = updated.functional_currency;
            dr.functional_debit = total_fn;

            let mut lines = Vec::with_capacity(1 + cr_lines.len());
            lines.push(dr);
            lines.extend(cr_lines);
            lines
        } else {
            Vec::new()
        };

        Ok(StagedKitIssue {
            issued_records,
            total_tx,
            total_fn,
            je_lines,
        })
    }

    fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
        amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
    }

    fn inventory_material_account(wbs: &Option<WbsId>) -> &'static str {
        if wbs.is_some() {
            accounts::INVENTORY_Q_STOCK
        } else {
            accounts::INVENTORY_RAW
        }
    }

    fn inventory_fg_account(wbs: &Option<WbsId>) -> &'static str {
        if wbs.is_some() {
            accounts::INVENTORY_Q_STOCK
        } else {
            accounts::INVENTORY_FG
        }
    }

    /// Creates a new `Planned` work order and appends `wo.created` into `store`.
    pub fn create_work_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: CreateWorkOrderInput,
    ) -> ErpResult<WorkOrderOutcome> {
        self.create_work_order_with_ownership(store, actor, input, ExecutionOwnership::Native)
    }

    /// Creates a new planned [`WorkOrder`] with explicit [`ExecutionOwnership`] (`Native` or
    /// `ExternalErp { system, external_order_id, suppress_local_gl }`).
    pub fn create_work_order_with_ownership(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: CreateWorkOrderInput,
        ownership: ExecutionOwnership,
    ) -> ErpResult<WorkOrderOutcome> {
        Authorizer::check(actor, Permission::WriteDraft, &input.company, Some(&input.plant))?;
        if self.orders.contains_key(&input.id) {
            return Err(ErpError::Validation(format!(
                "work order '{}' already exists",
                input.id
            )));
        }
        if input.planned_qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Enter a planned quantity greater than zero.".into(),
            ));
        }
        if input.fx_rate <= Decimal::ZERO {
            return Err(ErpError::Validation("fx_rate must be positive".into()));
        }
        if input.currency == input.functional_currency && input.fx_rate != Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "work order '{}' fx_rate must be 1 when currency == functional_currency ({})",
                input.id, input.functional_currency
            )));
        }
        if input.planned_due < input.planned_start {
            return Err(ErpError::Validation(
                "Set the due date to the start date or later.".into(),
            ));
        }
        let routing = self.routings.get(&input.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", input.routing_id))
        })?;
        for op in &routing.operations {
            let wc = self.work_centers.get(&op.work_center_id).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "work center '{}' not found for routing '{}' op {}",
                    op.work_center_id, routing.id, op.seq
                ))
            })?;
            if wc.currency != input.currency {
                return Err(ErpError::CurrencyMismatch {
                    expected: input.currency,
                    actual: wc.currency,
                });
            }
        }

        let mut seen_parts = BTreeSet::new();
        for r in &input.reservations {
            if r.required_qty.value <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "work order '{}' component reservation '{}' required_qty must be positive",
                    input.id, r.part_id
                )));
            }
            if !r.issued_qty.is_zero() {
                return Err(ErpError::Validation(format!(
                    "work order '{}' component reservation '{}' must start with zero issued_qty",
                    input.id, r.part_id
                )));
            }
            if r.unit_standard_cost < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "work order '{}' component reservation '{}' unit_standard_cost cannot be negative",
                    input.id, r.part_id
                )));
            }
            if !seen_parts.insert(&r.part_id) {
                return Err(ErpError::Validation(format!(
                    "work order '{}' contains duplicate component reservation for part '{}'",
                    input.id, r.part_id
                )));
            }
        }

        let standard_unit_cost = match input.standard_unit_cost {
            Some(c) => {
                if c < Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "standard_unit_cost cannot be negative".into(),
                    ));
                }
                c
            }
            None => {
                let mut mat_total = Decimal::ZERO;
                for r in &input.reservations {
                    let planned = r.checked_planned_cost()?;
                    mat_total = mat_total.checked_add(planned).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "work order '{}' planned material cost numeric overflow",
                            input.id
                        ))
                    })?;
                }
                let sub_map = self.subcontract_operations_for_routing(&input.routing_id);
                let (lab_total, mach_total, sub_total) = routing.planned_total_conversion_cost(
                    input.planned_qty.value,
                    &self.work_centers,
                    &sub_map,
                    input.currency,
                )?;
                let total_std = mat_total
                    .checked_add(lab_total)
                    .and_then(|v| v.checked_add(mach_total))
                    .and_then(|v| v.checked_add(sub_total))
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "work order '{}' total planned standard cost numeric overflow",
                            input.id
                        ))
                    })?;
                let per_unit = total_std
                    .checked_div(input.planned_qty.value)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "work order '{}' standard unit cost division overflow ({} / {})",
                            input.id, total_std, input.planned_qty.value
                        ))
                    })?;
                Self::round_ccy(per_unit, input.currency)
            }
        };
        if standard_unit_cost < Decimal::ZERO {
            return Err(ErpError::Validation(
                "standard_unit_cost cannot be negative".into(),
            ));
        }

        let order = WorkOrder {
            id: input.id.clone(),
            company: input.company.clone(),
            plant: input.plant.clone(),
            part_id: input.part_id,
            revision: input.revision,
            planned_qty: input.planned_qty,
            completed_qty: Decimal::ZERO,
            scrapped_qty: Decimal::ZERO,
            status: WorkOrderStatus::Planned,
            routing_id: input.routing_id,
            wbs_id: input.wbs_id,
            currency: input.currency,
            functional_currency: input.functional_currency,
            fx_rate: input.fx_rate,
            standard_unit_cost,
            planned_start: input.planned_start,
            planned_due: input.planned_due,
            actual_start: None,
            actual_finish: None,
            git_commit: input.git_commit.clone(),
            reservations: input.reservations,
            confirmations: Vec::new(),
            transfers: Vec::new(),
            ownership,
            wip_material_cost: Decimal::ZERO,
            wip_labor_cost: Decimal::ZERO,
            wip_machine_cost: Decimal::ZERO,
            wip_scrapped_cost: Decimal::ZERO,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        };

        let mut ev = EventEnvelope::new(
            order.company.clone(),
            Some(order.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            order.id.as_str(),
            "wo.created",
            serde_json::to_value(WoCreatedPayload {
                order: order.clone(),
            })?,
        );
        if let Some(sha) = &order.git_commit {
            ev = ev.with_git_commit(sha.clone());
        }
        let appended = store.append(&[ev])?;
        self.orders.insert(order.id.clone(), order.clone());

        Ok(WorkOrderOutcome {
            order,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Transitions a `Planned` work order to `Released` and appends `wo.released`.
    pub fn release_work_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        release_date: NaiveDate,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        self.require_quality_release(&order.id)?;
        if order.status != WorkOrderStatus::Planned {
            return Err(ErpError::Validation(format!(
                "Work order {work_order_id} is already {}.",
                order.status
            )));
        }

        let mut updated = order.clone();
        updated.status = WorkOrderStatus::Released;

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.released",
            serde_json::to_value(WoReleasedPayload {
                work_order_id: updated.id.clone(),
                release_date,
            })?,
        );
        let appended = store.append(&[ev])?;
        self.release_order.push(updated.id.clone());
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Issues reserved components to WIP (`DR 1310 WIP / CR 1300 Raw or 1330 Q-Stock`),
    /// transitions `Released -> Kitted`, and appends `wo.kitted`.
    ///
    /// Pass `lines: None` to issue all remaining non-backflush reservations, or `Some(lines)`
    /// for explicit/partial/over-issue kitting.
    pub fn issue_kit(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        issue_date: NaiveDate,
        lines: Option<Vec<KitIssueLine>>,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        self.require_quality_release(&order.id)?;
        order
            .require_released("issuing components")
            .map_err(ErpError::Validation)?;

        let mut updated = order.clone();
        let issue_plan: Vec<KitIssueLine> = match lines {
            Some(explicit) => explicit,
            None => {
                let mut plan = Vec::new();
                for r in &updated.reservations {
                    if !r.backflush {
                        let rem = r.checked_remaining_qty()?;
                        if rem > Decimal::ZERO {
                            plan.push(KitIssueLine {
                                part_id: r.part_id.clone(),
                                qty: rem,
                                actual_unit_cost: None,
                            });
                        }
                    }
                }
                plan
            }
        };

        let staged = Self::stage_kit_issue(&mut updated, issue_plan)?;
        let mut next_seq = self.journal_seq;
        let mut journal_entries = Vec::new();
        let je_id = if !staged.je_lines.is_empty() && !updated.ownership.suppress_local_gl() {
            let je_id = Self::allocate_journal_id(&mut next_seq, &updated.id, "KIT")?;
            let je = JournalEntry {
                id: je_id.clone(),
                company: updated.company.clone(),
                posting_date: issue_date,
                document_date: issue_date,
                period: FiscalPeriod::from_date(issue_date),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: staged.je_lines,
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            journal_entries.push(je);
            Some(je_id)
        } else {
            None
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.kitted",
            serde_json::to_value(WoKittedPayload {
                work_order_id: updated.id.clone(),
                issue_date,
                issued_lines: staged.issued_records,
                total_material_cost: staged.total_tx,
                total_functional_cost: staged.total_fn,
                journal_entry_id: je_id,
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.journal_seq = next_seq;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries,
            events: appended,
        })
    }

    /// Confirms actual setup/run/labor/machine minutes and optional scrap on an operation.
    /// Generates balanced WIP/Labor/Overhead/Scrap `JournalEntry`, transitions to `InProgress`,
    /// and emits `wo.operation_confirmed` (plus `wo.scrapped` when `scrap_qty > 0`).
    pub fn confirm_operation(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        input: OperationConfirmationInput,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        self.require_quality_release(&order.id)?;
        order
            .require_released("confirming an operation")
            .map_err(ErpError::Validation)?;
        if let Some(hold) = self.eco_holds.get(work_order_id) {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' is on ECO stop-work hold '{}' ({})",
                hold.eco_id, hold.reason
            )));
        }
        if input.actual_setup_minutes < Decimal::ZERO
            || input.actual_run_minutes < Decimal::ZERO
            || input.actual_labor_minutes < Decimal::ZERO
            || input.actual_machine_minutes < Decimal::ZERO
            || input.good_qty < Decimal::ZERO
            || input.scrap_qty < Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "confirmation durations and quantities must be non-negative".into(),
            ));
        }

        let routing = self.routings.get(&order.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", order.routing_id))
        })?;
        let is_final_op = routing
            .operations
            .last()
            .is_some_and(|last| last.seq == input.seq);
        let op = routing.operation(input.seq).ok_or_else(|| {
            ErpError::NotFound(format!(
                "Routing step {} is missing from routing {}. Check the step number.",
                input.seq, routing.id
            ))
        })?;
        let wc = self.work_centers.get(&op.work_center_id).ok_or_else(|| {
            ErpError::NotFound(format!("work center '{}' not found", op.work_center_id))
        })?;
        if wc.currency != order.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: order.currency,
                actual: wc.currency,
            });
        }
        let (confirmed_slot, next_seq_opt) =
            self.validate_confirm_op_flow(order, input.seq, input.good_qty, input.scrap_qty)?;

        let labor_cost = if let Some(setup_rate) = self
            .wc_extensions
            .get(wc.id.as_str())
            .and_then(|ext| ext.setup_rate_per_hr)
        {
            let setup_min = input.actual_setup_minutes.min(input.actual_labor_minutes);
            let run_labor_min = input.actual_labor_minutes - setup_min;
            let setup_cost =
                WorkCenter::checked_cost_for_minutes(setup_min, setup_rate, order.currency)?;
            let run_cost = WorkCenter::checked_cost_for_minutes(
                run_labor_min,
                wc.labor_rate_per_hr,
                order.currency,
            )?;
            setup_cost.checked_add(run_cost).ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' labor cost numeric overflow",
                    order.id
                ))
            })?
        } else {
            WorkCenter::checked_cost_for_minutes(
                input.actual_labor_minutes,
                wc.labor_rate_per_hr,
                order.currency,
            )?
        };
        let machine_cost = WorkCenter::checked_cost_for_minutes(
            input.actual_machine_minutes,
            wc.machine_rate_per_hr,
            order.currency,
        )?;
        let scrap_cost = if input.scrap_qty > Decimal::ZERO {
            let raw_scrap = input
                .scrap_qty
                .checked_mul(order.standard_unit_cost)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' scrap cost numeric overflow ({} * {})",
                        order.id, input.scrap_qty, order.standard_unit_cost
                    ))
                })?;
            Self::round_ccy(raw_scrap, order.currency)
        } else {
            Decimal::ZERO
        };

        let mut updated = order.clone();
        updated.status = WorkOrderStatus::InProgress;
        if updated.actual_start.is_none() {
            updated.actual_start = Some(input.confirmed_at);
        }
        updated.scrapped_qty = updated
            .scrapped_qty
            .checked_add(input.scrap_qty)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' scrapped_qty numeric overflow",
                    updated.id
                ))
            })?;
        updated.wip_labor_cost = updated
            .wip_labor_cost
            .checked_add(labor_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_labor_cost numeric overflow",
                    updated.id
                ))
            })?;
        updated.wip_machine_cost = updated
            .wip_machine_cost
            .checked_add(machine_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_machine_cost numeric overflow",
                    updated.id
                ))
            })?;
        updated.wip_scrapped_cost = updated
            .wip_scrapped_cost
            .checked_add(scrap_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_scrapped_cost numeric overflow",
                    updated.id
                ))
            })?;

        let confirmation = OperationConfirmation {
            seq: input.seq,
            work_center_id: wc.id.clone(),
            actual_setup_minutes: input.actual_setup_minutes,
            actual_run_minutes: input.actual_run_minutes,
            actual_labor_minutes: input.actual_labor_minutes,
            actual_machine_minutes: input.actual_machine_minutes,
            good_qty: input.good_qty,
            scrap_qty: input.scrap_qty,
            scrap_reason: input.scrap_reason.clone(),
            scrap_category: input.scrap_category,
            scrap_reason_code: input.scrap_reason_code.clone(),
            labor_cost,
            machine_cost,
            scrap_cost,
            confirmed_at: input.confirmed_at,
            operator_id: actor.id.clone(),
        };
        updated.confirmations.push(confirmation.clone());
        let auto_release_qty = crate::op_flow::unscale_qty(confirmed_slot.auto_released_qty());
        debug_assert_eq!(confirmed_slot.slot().seq, input.seq);
        let auto_transfer = if auto_release_qty > Decimal::ZERO {
            let tr = OperationTransfer {
                from_seq: input.seq,
                to_seq: next_seq_opt,
                qty: auto_release_qty,
                transferred_at: input.confirmed_at,
                operator_id: actor.id.clone(),
                auto_released: true,
                lot_id: None,
                note: None,
            };
            updated.transfers.push(tr.clone());
            Some(tr)
        } else {
            None
        };
        if is_final_op {
            updated.completed_qty = updated.confirmed_good_qty_for_op(input.seq);
        }

        let mut je_lines = Vec::new();
        let mut fn_wip_delta = Decimal::ZERO;
        let cc: Option<CostCenter> = wc.cost_center.clone();

        if labor_cost > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::INVENTORY_WIP,
                labor_cost,
                updated.currency,
                format!("Direct labor applied op {} on {}", input.seq, updated.id),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let mut cr = JournalLine::credit(
                accounts::DIRECT_LABOR_APPLIED,
                labor_cost,
                updated.currency,
                format!("Direct labor applied ({} min) on {}", input.actual_labor_minutes, wc.id),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone());
            cr.cost_center = cc.clone();
            fn_wip_delta = fn_wip_delta
                .checked_add(dr.functional_debit)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' functional WIP delta numeric overflow on labor",
                        updated.id
                    ))
                })?;
            je_lines.push(dr);
            je_lines.push(cr);
        }

        if machine_cost > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::INVENTORY_WIP,
                machine_cost,
                updated.currency,
                format!("Machine overhead applied op {} on {}", input.seq, updated.id),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let mut cr = JournalLine::credit(
                accounts::MACHINE_OVERHEAD_APPLIED,
                machine_cost,
                updated.currency,
                format!(
                    "Machine overhead applied ({} min) on {}",
                    input.actual_machine_minutes, wc.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone());
            cr.cost_center = cc;
            fn_wip_delta = fn_wip_delta
                .checked_add(dr.functional_debit)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' functional WIP delta numeric overflow on machine overhead",
                        updated.id
                    ))
                })?;
            je_lines.push(dr);
            je_lines.push(cr);
        }

        if scrap_cost > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::SCRAP_CYCLE_VARIANCE,
                scrap_cost,
                updated.currency,
                format!(
                    "Scrap variance ({} units) op {} on {}",
                    input.scrap_qty, input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let cr = JournalLine::credit(
                accounts::INVENTORY_WIP,
                scrap_cost,
                updated.currency,
                format!("Scrap relieved from WIP op {} on {}", input.seq, updated.id),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            fn_wip_delta = fn_wip_delta
                .checked_sub(cr.functional_credit)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' functional WIP delta numeric overflow on scrap",
                        updated.id
                    ))
                })?;
            je_lines.push(dr);
            je_lines.push(cr);
        }

        updated.wip_functional_balance = updated
            .wip_functional_balance
            .checked_add(fn_wip_delta)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_functional_balance numeric overflow",
                    updated.id
                ))
            })?;
        updated.checked_current_wip_balance()?;

        let mut next_seq = self.journal_seq;
        let mut journal_entries = Vec::new();
        let je_id = if !je_lines.is_empty() && !updated.ownership.suppress_local_gl() {
            let id = Self::allocate_journal_id(&mut next_seq, &updated.id, &format!("OP{}", input.seq))?;
            let je = JournalEntry {
                id: id.clone(),
                company: updated.company.clone(),
                posting_date: input.confirmed_at,
                document_date: input.confirmed_at,
                period: FiscalPeriod::from_date(input.confirmed_at),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            journal_entries.push(je);
            Some(id)
        } else {
            None
        };

        let mut events_to_append = Vec::new();
        let confirm_ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.operation_confirmed",
            serde_json::to_value(WoOperationConfirmedPayload {
                work_order_id: updated.id.clone(),
                confirmation,
                functional_wip_delta: fn_wip_delta,
                journal_entry_id: je_id,
                is_final_op,
                auto_transfer,
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(confirm_ev.id);
        }
        events_to_append.push(confirm_ev);

        if input.scrap_qty > Decimal::ZERO {
            let scrap_ev = EventEnvelope::new(
                updated.company.clone(),
                Some(updated.plant.clone()),
                actor.id.clone(),
                self.writer_id.clone(),
                "wo",
                updated.id.as_str(),
                "wo.scrapped",
                serde_json::to_value(WoScrappedPayload {
                    work_order_id: updated.id.clone(),
                    seq: input.seq,
                    scrap_qty: input.scrap_qty,
                    scrap_cost,
                    reason: input.scrap_reason,
                    date: input.confirmed_at,
                })?,
            );
            events_to_append.push(scrap_ev);
        }

        let appended = store.append(&events_to_append)?;
        self.journal_seq = next_seq;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries,
            events: appended,
        })
    }

    /// A routing confirmation records yield. Stock increases only on a receipt.
    pub fn received_qty(&self, id: &WorkOrderId) -> Decimal {
        self.received.get(id).copied().unwrap_or_default()
    }

    pub(crate) fn receipt_target(
        &self,
        order: &WorkOrder,
        good: Decimal,
        scrap: Decimal,
    ) -> ErpResult<Decimal> {
        let open = crate::work_order::remaining_output(
            order.planned_qty.value, self.received_qty(&order.id),
            order.scrapped_qty, self.qty_remake(&order.id),
        );
        if good < Decimal::ZERO || scrap < Decimal::ZERO || scrap > open || good > open - scrap {
            return Err(ErpError::Validation(format!(
                "{} has {} left to receive or scrap.", order.id, open.normalize()
            )));
        }
        Ok(open - scrap)
    }

    /// Receive finished goods and settle their share of work in process.
    pub fn complete_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        input: CompleteOrderInput,
    ) -> ErpResult<WorkOrderOutcome> {
        self.complete_order_with_scrap(
            store,
            actor,
            work_order_id,
            input,
            Decimal::ZERO,
            ReceiptBasis::Standard,
        )
    }

    /// Settle scrap first so its cost is excluded from finished stock.
    pub fn complete_order_with_scrap(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        input: CompleteOrderInput,
        scrap_qty: Decimal,
        basis: ReceiptBasis,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        self.require_quality_release(&order.id)?;
        order
            .require_released("recording finished units")
            .map_err(ErpError::Validation)?;
        if let Some(hold) = self.eco_holds.get(work_order_id) {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' cannot be completed while on ECO stop-work hold '{}' ({})",
                hold.eco_id, hold.reason
            )));
        }
        let target = self.receipt_target(order, input.good_qty, scrap_qty)?;
        let finished = input.good_qty == target;
        let received = self.received_qty(work_order_id) + input.good_qty;
        let mut updated = order.clone();
        let mut next_seq = self.journal_seq;
        let mut all_journals = Vec::new();
        let mut events_to_append = Vec::new();

        // Stage optional backflush of remaining `backflush: true` components in memory before
        // validating and atomically appending both `wo.kitted` and `wo.completed`.
        if input.backflush_remaining {
            let mut bf_lines = Vec::new();
            for r in &updated.reservations {
                if r.backflush {
                    let rem = r.checked_remaining_qty()?;
                    if rem > Decimal::ZERO {
                        bf_lines.push(KitIssueLine {
                            part_id: r.part_id.clone(),
                            qty: rem,
                            actual_unit_cost: None,
                        });
                    }
                }
            }
            if !bf_lines.is_empty() {
                let staged_bf = Self::stage_kit_issue(&mut updated, bf_lines)?;
                let mut bf_je =
                    if !staged_bf.je_lines.is_empty() && !updated.ownership.suppress_local_gl() {
                    let je_id = Self::allocate_journal_id(&mut next_seq, &updated.id, "KIT")?;
                    let je = JournalEntry {
                        id: je_id,
                        company: updated.company.clone(),
                        posting_date: input.completion_date,
                        document_date: input.completion_date,
                        period: FiscalPeriod::from_date(input.completion_date),
                        reference: updated.id.0.clone(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: staged_bf.je_lines,
                        posted_by: actor.id.clone(),
                    };
                    je.validate_balanced()?;
                    Some(je)
                } else {
                    None
                };
                let bf_ev = EventEnvelope::new(
                    updated.company.clone(),
                    Some(updated.plant.clone()),
                    actor.id.clone(),
                    self.writer_id.clone(),
                    "wo",
                    updated.id.as_str(),
                    "wo.kitted",
                    serde_json::to_value(WoKittedPayload {
                        work_order_id: updated.id.clone(),
                        issue_date: input.completion_date,
                        issued_lines: staged_bf.issued_records,
                        total_material_cost: staged_bf.total_tx,
                        total_functional_cost: staged_bf.total_fn,
                        journal_entry_id: bf_je.as_ref().map(|j| j.id.clone()),
                    })?,
                );
                if let Some(mut je) = bf_je.take() {
                    je.source_event_id = Some(bf_ev.id);
                    all_journals.push(je);
                }
                events_to_append.push(bf_ev);
            }
        }

        let (completion_scrap_tx, completion_scrap_fn, completion_scrap_je_id) =
            if scrap_qty > Decimal::ZERO {
            let pre_scrap_wip_tx = self.checked_order_wip_tx(&updated)?;
            let scrap_tx = if updated.standard_unit_cost > Decimal::ZERO {
                let raw = scrap_qty
                    .checked_mul(updated.standard_unit_cost)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "work order '{}' completion scrap cost numeric overflow ({} * {})",
                            updated.id, scrap_qty, updated.standard_unit_cost
                        ))
                    })?;
                Self::round_ccy(raw, updated.currency)
            } else if pre_scrap_wip_tx > Decimal::ZERO {
                let total_out = input.good_qty.checked_add(scrap_qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' completion quantity numeric overflow",
                        updated.id
                    ))
                })?;
                if total_out > Decimal::ZERO {
                    let raw = pre_scrap_wip_tx
                        .checked_mul(scrap_qty)
                        .and_then(|v| v.checked_div(total_out))
                        .ok_or_else(|| {
                            ErpError::Validation(format!(
                                "work order '{}' proportional completion scrap overflow",
                                updated.id
                            ))
                        })?;
                    Self::round_ccy(raw, updated.currency)
                } else {
                    Decimal::ZERO
                }
            } else {
                Decimal::ZERO
            };

            let (mut scrap_je, scrap_fn) = if scrap_tx > Decimal::ZERO {
                let dr = JournalLine::debit(
                    accounts::SCRAP_CYCLE_VARIANCE,
                    scrap_tx,
                    updated.currency,
                    format!(
                        "Scrap variance ({} {}) on completion of {}",
                        scrap_qty, updated.planned_qty.unit, updated.id
                    ),
                )
                .try_with_functional(updated.functional_currency, updated.fx_rate)?
                .with_wbs(updated.wbs_id.clone())
                .with_part(Some(updated.part_id.clone()), None);
                let cr = JournalLine::credit(
                    accounts::INVENTORY_WIP,
                    scrap_tx,
                    updated.currency,
                    format!("Completion scrap relieved from WIP on {}", updated.id),
                )
                .try_with_functional(updated.functional_currency, updated.fx_rate)?
                .with_wbs(updated.wbs_id.clone())
                .with_part(Some(updated.part_id.clone()), None);
                let fn_amt = cr.functional_credit;
                if updated.ownership.suppress_local_gl() {
                    (None, fn_amt)
                } else {
                    let je_id = Self::allocate_journal_id(&mut next_seq, &updated.id, "SCRAP")?;
                    let je = JournalEntry {
                        id: je_id,
                        company: updated.company.clone(),
                        posting_date: input.completion_date,
                        document_date: input.completion_date,
                        period: FiscalPeriod::from_date(input.completion_date),
                        reference: updated.id.0.clone(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: vec![dr, cr],
                        posted_by: actor.id.clone(),
                    };
                    je.validate_balanced()?;
                    (Some(je), fn_amt)
                }
            } else {
                (None, Decimal::ZERO)
            };

            updated.scrapped_qty = updated
                .scrapped_qty
                .checked_add(scrap_qty)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' scrapped_qty numeric overflow",
                        updated.id
                    ))
                })?;
            updated.wip_scrapped_cost = updated
                .wip_scrapped_cost
                .checked_add(scrap_tx)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' wip_scrapped_cost numeric overflow",
                        updated.id
                    ))
                })?;
            updated.wip_functional_balance = updated
                .wip_functional_balance
                .checked_sub(scrap_fn)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' wip_functional_balance numeric overflow on completion scrap",
                        updated.id
                    ))
                })?;

            let scrap_je_id = scrap_je.as_ref().map(|j| j.id.clone());
            let scrap_ev = EventEnvelope::new(
                updated.company.clone(),
                Some(updated.plant.clone()),
                actor.id.clone(),
                self.writer_id.clone(),
                "wo",
                updated.id.as_str(),
                "wo.scrapped",
                serde_json::to_value(WoScrappedPayload {
                    work_order_id: updated.id.clone(),
                    seq: 0,
                    scrap_qty,
                    scrap_cost: scrap_tx,
                    reason: Some("Completion scrap".to_string()),
                    date: input.completion_date,
                })?,
            );
            if let Some(mut je) = scrap_je.take() {
                je.source_event_id = Some(scrap_ev.id);
                all_journals.push(je);
            }
            events_to_append.push(scrap_ev);
            (scrap_tx, scrap_fn, scrap_je_id)
        } else {
            (Decimal::ZERO, Decimal::ZERO, None)
        };

        // Apportion the unsettled balance. The last receipt takes any rounding remainder.
        let share = |balance: Decimal, currency| -> ErpResult<Decimal> {
            if finished {
                return Ok(balance);
            }
            balance.checked_mul(input.good_qty)
                .and_then(|cost| cost.checked_div(target))
                .map(|cost| Self::round_ccy(cost, currency))
                .ok_or_else(|| ErpError::Validation(format!(
                    "Cannot allocate the remaining cost of {}.", updated.id
                )))
        };
        let wip_tx = share(self.checked_order_wip_tx(&updated)?, updated.currency)?;
        let wip_fn = share(updated.wip_functional_balance, updated.functional_currency)?;
        let fg_raw = match basis {
            ReceiptBasis::Actual => wip_tx,
            ReceiptBasis::Standard => input
                .good_qty
                .checked_mul(updated.standard_unit_cost)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "work order '{}' finished goods cost numeric overflow ({} * {})",
                        updated.id, input.good_qty, updated.standard_unit_cost
                    ))
                })?,
        };
        let fg_tx = Self::round_ccy(fg_raw, updated.currency);
        let fg_acct = Self::inventory_fg_account(&updated.wbs_id);
        let fg_line = JournalLine::debit(
            fg_acct,
            fg_tx,
            updated.currency,
            format!(
                "FG receipt ({} {}) from {}",
                input.good_qty, updated.planned_qty.unit, updated.id
            ),
        )
        .try_with_functional(updated.functional_currency, updated.fx_rate)?
        .with_wbs(updated.wbs_id.clone())
        .with_part(Some(updated.part_id.clone()), None);
        let fg_fn = fg_line.functional_debit;

        let variance_tx = wip_tx.checked_sub(fg_tx).ok_or_else(|| {
            ErpError::Validation(format!(
                "work order '{}' manufacturing variance numeric overflow ({} - {})",
                updated.id, wip_tx, fg_tx
            ))
        })?;
        let variance_fn = wip_fn.checked_sub(fg_fn).ok_or_else(|| {
            ErpError::Validation(format!(
                "work order '{}' functional manufacturing variance numeric overflow ({} - {})",
                updated.id, wip_fn, fg_fn
            ))
        })?;

        let mut lines = Vec::new();

        if fg_tx > Decimal::ZERO || fg_fn > Decimal::ZERO {
            lines.push(fg_line);
        }

        Self::push_signed_line(
            &mut lines,
            accounts::INVENTORY_WIP,
            -wip_tx,
            -wip_fn,
            updated.currency,
            updated.functional_currency,
            &updated.wbs_id,
            Some(updated.part_id.clone()),
            &format!("WIP relieved on receipt from {}", updated.id),
        );

        Self::push_signed_line(
            &mut lines,
            accounts::MFG_USAGE_VARIANCE,
            variance_tx,
            variance_fn,
            updated.currency,
            updated.functional_currency,
            &updated.wbs_id,
            Some(updated.part_id.clone()),
            &format!("Mfg usage/rate variance on {}", updated.id),
        );

        updated.completed_qty = received;
        updated.actual_finish = finished.then_some(input.completion_date);
        updated.status = if finished { WorkOrderStatus::Completed } else { WorkOrderStatus::InProgress };
        updated.wip_completed_fg_cost = updated
            .wip_completed_fg_cost
            .checked_add(fg_tx)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_completed_fg_cost numeric overflow",
                    updated.id
                ))
            })?;
        updated.variance_posted = updated
            .variance_posted
            .checked_add(variance_tx)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' variance_posted numeric overflow",
                    updated.id
                ))
            })?;
        updated.wip_functional_balance -= wip_fn;
        self.checked_order_wip_tx(&updated)?;

        let mut cmp_je = if !lines.is_empty() && !updated.ownership.suppress_local_gl() {
            let id = Self::allocate_journal_id(&mut next_seq, &updated.id, "CMP")?;
            let je = JournalEntry {
                id,
                company: updated.company.clone(),
                posting_date: input.completion_date,
                document_date: input.completion_date,
                period: FiscalPeriod::from_date(input.completion_date),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines,
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            Some(je)
        } else {
            None
        };

        let cmp_ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            if finished { "wo.completed" } else { "wo.received" },
            serde_json::to_value(WoReceiptPayload {
                work_order_id: updated.id.clone(),
                good_qty: input.good_qty,
                scrap_qty,
                scrap_cost: completion_scrap_tx,
                completion_date: input.completion_date,
                fg_value: fg_tx,
                usage_variance: variance_tx,
                functional_usage_variance: Some(variance_fn),
                functional_scrap_cost: Some(completion_scrap_fn),
                remaining_functional_wip: updated.wip_functional_balance,
                journal_entry_id: cmp_je.as_ref().map(|j| j.id.clone()),
                scrap_journal_entry_id: completion_scrap_je_id,
            })?,
        );
        if let Some(mut je) = cmp_je.take() {
            je.source_event_id = Some(cmp_ev.id);
            all_journals.push(je);
        }
        events_to_append.push(cmp_ev);

        let all_events = store.append(&events_to_append)?;
        self.received.insert(updated.id.clone(), received);
        self.journal_seq = next_seq;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: all_journals,
            events: all_events,
        })
    }

    /// Links a quoted revenue (and optional quoted total cost) to a [`WorkOrder`], persisting
    /// `wo.quote_linked` in `store` so [`compute_job_costing_sheet`] computes exact quoted vs.
    /// actual gross margins and effective shop rate ($/hr).
    pub fn link_quoted_revenue(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        quoted_revenue: Decimal,
        quoted_cost_total: Option<Decimal>,
        quote_ref: Option<String>,
    ) -> ErpResult<EventEnvelope> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::WriteDraft, &order.company, Some(&order.plant))?;
        if quoted_revenue < Decimal::ZERO {
            return Err(ErpError::Validation(
                "quoted_revenue cannot be negative".into(),
            ));
        }
        if let Some(c) = quoted_cost_total
            && c < Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "quoted_cost_total cannot be negative".into(),
            ));
        }
        let rev = Self::round_ccy(quoted_revenue, order.currency);
        let cost_opt = quoted_cost_total.map(|c| Self::round_ccy(c, order.currency));

        let ev = EventEnvelope::new(
            order.company.clone(),
            Some(order.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            order.id.as_str(),
            "wo.quote_linked",
            serde_json::to_value(WoQuoteLinkedPayload {
                work_order_id: order.id.clone(),
                quoted_revenue: rev,
                quoted_cost_total: cost_opt,
                quote_ref,
            })?,
        );
        let appended = store.append(&[ev])?;
        self.quoted_revenues
            .insert(work_order_id.clone(), (rev, cost_opt));
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("wo.quote_linked not appended".into()))
    }

    /// Credits usable material remnants / bar-stock drops returned from WIP back to inventory
    /// (`DR 1300 Raw / 1330 Q-Stock`, `CR 1310 WIP`), lowering net WIP material cost and
    /// emitting `wo.remnant_returned`.
    pub fn record_remnant_return(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        input: RemnantReturnInput,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        order.require_released("returning a remnant")
            .map_err(ErpError::Validation)?;
        if input.returned_qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Enter a return quantity greater than zero.".into(),
            ));
        }

        let unit_cost = match input.unit_cost {
            Some(c) => {
                if c < Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "remnant unit_cost cannot be negative".into(),
                    ));
                }
                c
            }
            None => order
                .reservations
                .iter()
                .find(|r| r.part_id == input.part_id)
                .map(|r| r.unit_standard_cost)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "part '{}' is not reserved on work order '{work_order_id}' and no unit_cost provided",
                        input.part_id
                    ))
                })?,
        };

        let raw_credit = input
            .returned_qty
            .value
            .checked_mul(unit_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "remnant credit numeric overflow ({} * {})",
                    input.returned_qty.value, unit_cost
                ))
            })?;
        let credit_tx = Self::round_ccy(raw_credit, order.currency);
        if credit_tx > order.wip_material_cost {
            return Err(ErpError::Validation(format!(
                "remnant credit ({credit_tx}) exceeds work order '{work_order_id}' wip_material_cost ({})",
                order.wip_material_cost
            )));
        }

        let mut updated = order.clone();
        let mat_acct = Self::inventory_material_account(&updated.wbs_id);
        let mut next_seq = self.journal_seq;
        let mut journal_entries = Vec::new();
        let mut fn_credit = Decimal::ZERO;

        let je_id = if credit_tx > Decimal::ZERO {
            let dr = JournalLine::debit(
                mat_acct,
                credit_tx,
                updated.currency,
                format!(
                    "Remnant return {} ({}) from {}",
                    input.part_id, input.returned_qty, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(input.part_id.clone()), None);
            let cr = JournalLine::credit(
                accounts::INVENTORY_WIP,
                credit_tx,
                updated.currency,
                format!(
                    "Credit WIP for remnant {} ({}) on {}",
                    input.part_id, input.returned_qty, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            fn_credit = cr.functional_credit;

            let id = Self::allocate_journal_id(&mut next_seq, &updated.id, "REM")?;
            let je = JournalEntry {
                id: id.clone(),
                company: updated.company.clone(),
                posting_date: input.return_date,
                document_date: input.return_date,
                period: FiscalPeriod::from_date(input.return_date),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![dr, cr],
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            journal_entries.push(je);
            Some(id)
        } else {
            None
        };

        updated.wip_material_cost = updated
            .wip_material_cost
            .checked_sub(credit_tx)
            .ok_or_else(|| ErpError::Validation("wip_material_cost underflow on remnant".into()))?;
        updated.wip_functional_balance = updated
            .wip_functional_balance
            .checked_sub(fn_credit)
            .ok_or_else(|| {
                ErpError::Validation("wip_functional_balance underflow on remnant".into())
            })?;
        updated.checked_current_wip_balance()?;

        let record = RemnantReturnRecord {
            work_order_id: updated.id.clone(),
            part_id: input.part_id,
            remnant_lot_id: input.remnant_lot_id,
            returned_qty: input.returned_qty,
            unit_cost,
            credit_value: credit_tx,
            return_date: input.return_date,
            note: input.note,
            journal_entry_id: je_id,
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.remnant_returned",
            serde_json::to_value(WoRemnantReturnedPayload {
                record: record.clone(),
                functional_wip_credit: fn_credit,
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.journal_seq = next_seq;
        self.orders.insert(updated.id.clone(), updated.clone());
        self.remnant_returns
            .entry(updated.id.clone())
            .or_default()
            .push(record);

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries,
            events: appended,
        })
    }

    /// Transfers WIP parts out to an outside-processing vendor (`DR 1315 INVENTORY_AT_SUBCONTRACTOR`,
    /// `CR 1310 INVENTORY_WIP`) and emits `wo.outside_process_sent`.
    pub fn send_to_outside_process(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: OutsideProcessSendInput,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(&input.work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{}' not found", input.work_order_id))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        self.require_quality_release(&order.id)?;
        order
            .require_released("sending parts to a subcontractor")
            .map_err(ErpError::Validation)?;
        if input.vendor_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "Choose the subcontractor for this operation.".into(),
            ));
        }
        if input.qty <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "outside process qty must be positive".into(),
            ));
        }
        if input.transferred_wip_value < Decimal::ZERO {
            return Err(ErpError::Validation(
                "transferred_wip_value cannot be negative".into(),
            ));
        }
        let routing = self.routings.get(&order.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", order.routing_id))
        })?;
        if routing.operation(input.seq).is_none() {
            return Err(ErpError::NotFound(format!(
                "Routing step {} is missing from routing {}. Check the step number.",
                input.seq, routing.id
            )));
        }

        let transfer_tx = Self::round_ccy(input.transferred_wip_value, order.currency);
        let mut updated = order.clone();
        updated.status = WorkOrderStatus::InProgress;
        if updated.actual_start.is_none() {
            updated.actual_start = Some(input.sent_date);
        }

        let mut next_seq = self.journal_seq;
        let mut journal_entries = Vec::new();
        let je_id = if transfer_tx > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::INVENTORY_AT_SUBCONTRACTOR,
                transfer_tx,
                updated.currency,
                format!(
                    "WIP sent to outside process vendor {} op {} ({})",
                    input.vendor_id, input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let cr = JournalLine::credit(
                accounts::INVENTORY_WIP,
                transfer_tx,
                updated.currency,
                format!(
                    "Relieve WIP to subcontractor {} op {} ({})",
                    input.vendor_id, input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let id = Self::allocate_journal_id(&mut next_seq, &updated.id, &format!("OSS{}", input.seq))?;
            let je = JournalEntry {
                id: id.clone(),
                company: updated.company.clone(),
                posting_date: input.sent_date,
                document_date: input.sent_date,
                period: FiscalPeriod::from_date(input.sent_date),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![dr, cr],
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            journal_entries.push(je);
            Some(id)
        } else {
            None
        };

        let record = OutsideProcessRecord {
            work_order_id: updated.id.clone(),
            seq: input.seq,
            vendor_id: input.vendor_id,
            qty: input.qty,
            wip_transferred_to_subcontractor: transfer_tx,
            wip_returned_from_subcontractor: Decimal::ZERO,
            outside_service_cost: Decimal::ZERO,
            date: input.sent_date,
            po_ref: input.po_ref,
            cert_ref: input.process_spec,
            vendor_invoice_ref: None,
            journal_entry_id: je_id,
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.outside_process_sent",
            serde_json::to_value(WoOutsideProcessPayload {
                record: record.clone(),
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.journal_seq = next_seq;
        self.orders.insert(updated.id.clone(), updated.clone());
        let sub_bal = self
            .wip_at_subcontractor
            .entry(updated.id.clone())
            .or_insert(Decimal::ZERO);
        *sub_bal = sub_bal.saturating_add(transfer_tx);
        self.outside_process_records
            .entry(updated.id.clone())
            .or_default()
            .push(record);

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries,
            events: appended,
        })
    }

    /// Receives parts back from an outside-processing subcontractor:
    /// - Reclaims WIP custody (`DR 1310 INVENTORY_WIP / CR 1315 INVENTORY_AT_SUBCONTRACTOR`),
    /// - Books the actual outside-processing vendor service charge (`DR 5020 SUBCONTRACT_COGS / CR 2110 GR_IR_CLEARING`),
    /// - Emits `wo.outside_process_received`.
    pub fn receive_from_outside_process(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: OutsideProcessReceiptInput,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(&input.work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{}' not found", input.work_order_id))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        order.require_released("receiving parts from a subcontractor")
            .map_err(ErpError::Validation)?;
        if input.vendor_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "Choose the subcontractor for this operation.".into(),
            ));
        }
        if input.qty_received <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Enter the quantity received from the subcontractor. It must be greater than zero."
                    .into(),
            ));
        }
        if input.outside_service_cost < Decimal::ZERO {
            return Err(ErpError::Validation(
                "outside_service_cost cannot be negative".into(),
            ));
        }

        let open_sub_wip = self.wip_at_subcontractor_balance(&order.id);
        let release_tx = Self::round_ccy(
            input.release_wip_at_subcontractor.unwrap_or(open_sub_wip),
            order.currency,
        );
        if release_tx < Decimal::ZERO {
            return Err(ErpError::Validation(
                "release_wip_at_subcontractor cannot be negative".into(),
            ));
        }
        if release_tx > open_sub_wip {
            return Err(ErpError::Validation(format!(
                "release_wip_at_subcontractor ({release_tx}) exceeds open 1315 balance ({open_sub_wip}) on '{}'",
                order.id
            )));
        }

        let service_tx = Self::round_ccy(input.outside_service_cost, order.currency);
        let mut updated = order.clone();
        updated.status = WorkOrderStatus::InProgress;
        if updated.actual_start.is_none() {
            updated.actual_start = Some(input.received_date);
        }

        let mut je_lines = Vec::new();
        if release_tx > Decimal::ZERO {
            let dr_wip = JournalLine::debit(
                accounts::INVENTORY_WIP,
                release_tx,
                updated.currency,
                format!(
                    "Return WIP from subcontractor {} op {} ({})",
                    input.vendor_id, input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let cr_sub = JournalLine::credit(
                accounts::INVENTORY_AT_SUBCONTRACTOR,
                release_tx,
                updated.currency,
                format!(
                    "Clear subcontractor custody {} op {} ({})",
                    input.vendor_id, input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            je_lines.push(dr_wip);
            je_lines.push(cr_sub);
        }
        if service_tx > Decimal::ZERO {
            let dr_svc = JournalLine::debit(
                accounts::SUBCONTRACT_COGS,
                service_tx,
                updated.currency,
                format!(
                    "Outside processing fee vendor {} op {} ({})",
                    input.vendor_id, input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let cr_grir = JournalLine::credit(
                accounts::GR_IR_CLEARING,
                service_tx,
                updated.currency,
                format!(
                    "GR/IR accrual outside process vendor {} op {} ({})",
                    input.vendor_id, input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            je_lines.push(dr_svc);
            je_lines.push(cr_grir);
        }

        let mut next_seq = self.journal_seq;
        let mut journal_entries = Vec::new();
        let je_id = if !je_lines.is_empty() && !updated.ownership.suppress_local_gl() {
            let id =
                Self::allocate_journal_id(&mut next_seq, &updated.id, &format!("OSR{}", input.seq))?;
            let je = JournalEntry {
                id: id.clone(),
                company: updated.company.clone(),
                posting_date: input.received_date,
                document_date: input.received_date,
                period: FiscalPeriod::from_date(input.received_date),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            journal_entries.push(je);
            Some(id)
        } else {
            None
        };

        let record = OutsideProcessRecord {
            work_order_id: updated.id.clone(),
            seq: input.seq,
            vendor_id: input.vendor_id,
            qty: input.qty_received,
            wip_transferred_to_subcontractor: Decimal::ZERO,
            wip_returned_from_subcontractor: release_tx,
            outside_service_cost: service_tx,
            date: input.received_date,
            po_ref: None,
            cert_ref: input.cert_ref,
            vendor_invoice_ref: input.vendor_invoice_ref,
            journal_entry_id: je_id,
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.outside_process_received",
            serde_json::to_value(WoOutsideProcessPayload {
                record: record.clone(),
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.journal_seq = next_seq;
        self.orders.insert(updated.id.clone(), updated.clone());
        let sub_bal = self
            .wip_at_subcontractor
            .entry(updated.id.clone())
            .or_insert(Decimal::ZERO);
        *sub_bal = sub_bal.saturating_sub(release_tx).max(Decimal::ZERO);
        self.outside_process_records
            .entry(updated.id.clone())
            .or_default()
            .push(record);

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries,
            events: appended,
        })
    }

    /// Records mid-routing scrap with an automatic remake so the work order still delivers its
    /// full customer target `planned_qty` good parts:
    /// 1. Computes exact accrued WIP cost through operation `input.seq` (material + operations
    ///    with `c.seq <= input.seq`, excluding unexecuted downstream ops),
    /// 2. Posts balanced GL write-off (`DR 5120 SCRAP_CYCLE_VARIANCE / CR 1310 INVENTORY_WIP`),
    /// 3. Emits replacement material requirements (e.g., `+2.375"` bar stock) and adds them to
    ///    the work order's reservations so replacement stock can be kitted immediately,
    /// 4. Increments `qty_remake` and appends `wo.scrapped_with_remake` to `store`.
    pub fn record_scrap_and_remake(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        fixed_materials: &BTreeMap<PartId, Decimal>,
        input: ScrapAndRemakeInput,
    ) -> ErpResult<ScrapRemakeOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        order.require_released("recording scrap")
            .map_err(ErpError::Validation)?;
        if input.scrap_qty <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Enter the number of units to scrap and remake. It must be greater than zero."
                    .into(),
            ));
        }
        if input.reason.trim().is_empty() {
            return Err(ErpError::Validation(
                "scrap reason must not be empty".into(),
            ));
        }
        let routing = self.routings.get(&order.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", order.routing_id))
        })?;
        if routing.operation(input.seq).is_none() {
            return Err(ErpError::NotFound(format!(
                "Routing step {} is missing from routing {}. Check the step number.",
                input.seq, routing.id
            )));
        }
        let (confirmed_scrap_slot, _) =
            self.validate_confirm_op_flow(order, input.seq, Decimal::ZERO, input.scrap_qty)?;
        debug_assert_eq!(confirmed_scrap_slot.slot().seq, input.seq);

        let prior_remake = self.qty_remake(work_order_id);
        let gross_prior_units = order
            .planned_qty
            .value
            .checked_add(prior_remake)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{work_order_id}' gross_prior_units overflow"
                ))
            })?;
        let expanded_supply = crate::op_flow::apply_remake(
            crate::op_flow::scale_qty(gross_prior_units).map_err(crate::op_flow::op_flow_error)?,
            crate::op_flow::scale_qty(input.scrap_qty).map_err(crate::op_flow::op_flow_error)?,
        )
        .map_err(crate::op_flow::op_flow_error)?;
        let verified_gross_after = crate::op_flow::unscale_qty(expanded_supply.lot_supply());
        debug_assert!(verified_gross_after >= gross_prior_units);
        let active_lot_units = gross_prior_units
            .saturating_sub(order.scrapped_qty)
            .max(Decimal::ONE);

        // 1. Compute exact accrued WIP cost through `input.seq` (excluding downstream ops > seq).
        let (material_wip_written_off, conversion_wip_written_off, total_scrap_tx) =
            match input.accrued_unit_wip_cost_override {
                Some(unit_override) => {
                    if unit_override < Decimal::ZERO {
                        return Err(ErpError::Validation(
                            "accrued_unit_wip_cost_override cannot be negative".into(),
                        ));
                    }
                    let raw = input.scrap_qty.checked_mul(unit_override).ok_or_else(|| {
                        ErpError::Validation("scrap write-off numeric overflow".into())
                    })?;
                    let total = Self::round_ccy(raw, order.currency);
                    (Decimal::ZERO, total, total)
                }
                None => {
                    let mat_per_unit = if order.wip_material_cost > Decimal::ZERO
                        && gross_prior_units > Decimal::ZERO
                    {
                        order.wip_material_cost / gross_prior_units
                    } else {
                        Decimal::ZERO
                    };
                    let mut conv_per_unit = Decimal::ZERO;
                    for c in &order.confirmations {
                        if c.seq <= input.seq {
                            let op_cost = c.labor_cost.saturating_add(c.machine_cost);
                            if op_cost > Decimal::ZERO {
                                let op_units = c.good_qty.saturating_add(c.scrap_qty);
                                let denom = if c.seq == input.seq
                                    && c.scrap_qty.is_zero()
                                    && op_units.saturating_add(input.scrap_qty) <= active_lot_units
                                {
                                    op_units.saturating_add(input.scrap_qty)
                                } else if op_units > Decimal::ZERO {
                                    op_units
                                } else {
                                    active_lot_units
                                };
                                conv_per_unit = conv_per_unit.saturating_add(op_cost / denom);
                            }
                        }
                    }
                    let mat_off = Self::round_ccy(
                        mat_per_unit.saturating_mul(input.scrap_qty),
                        order.currency,
                    );
                    let conv_off = Self::round_ccy(
                        conv_per_unit.saturating_mul(input.scrap_qty),
                        order.currency,
                    );
                    let total = mat_off.checked_add(conv_off).ok_or_else(|| {
                        ErpError::Validation("accrued WIP scrap write-off overflow".into())
                    })?;
                    if total.is_zero() && order.standard_unit_cost > Decimal::ZERO {
                        let fallback = Self::round_ccy(
                            input.scrap_qty.saturating_mul(order.standard_unit_cost),
                            order.currency,
                        );
                        (Decimal::ZERO, fallback, fallback)
                    } else {
                        (mat_off, conv_off, total)
                    }
                }
            };

        // 2. Build replacement material requirements (explicit or proportionally derived).
        let mut replacement_requirements: Vec<ReplacementMaterialRequirement> = Vec::new();
        if !input.replacement_materials.is_empty() {
            for rm in &input.replacement_materials {
                if rm.qty.value <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "replacement material '{}' qty must be positive",
                        rm.part_id
                    )));
                }
                let existing = order.reservations.iter().find(|r| r.part_id == rm.part_id);
                let unit_std = rm
                    .unit_standard_cost
                    .or_else(|| existing.map(|r| r.unit_standard_cost))
                    .unwrap_or(Decimal::ZERO);
                if unit_std < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "replacement material '{}' unit_standard_cost cannot be negative",
                        rm.part_id
                    )));
                }
                let loc = rm
                    .storage_location
                    .clone()
                    .or_else(|| existing.map(|r| r.storage_location.clone()))
                    .unwrap_or_else(|| bomcad_erp_core::StorageLocation::new("RAW"));
                let est = Self::round_ccy(rm.qty.value.saturating_mul(unit_std), order.currency);
                replacement_requirements.push(ReplacementMaterialRequirement {
                    part_id: rm.part_id.clone(),
                    additional_qty: rm.qty,
                    unit_standard_cost: unit_std,
                    estimated_cost: est,
                    storage_location: loc,
                });
            }
        } else if gross_prior_units > Decimal::ZERO {
            for res in &order.reservations {
                let fixed = fixed_materials.get(&res.part_id).copied().unwrap_or(Decimal::ZERO);
                let per_unit = (res.required_qty.value - fixed).max(Decimal::ZERO) / gross_prior_units;
                let add_val = (per_unit * input.scrap_qty)
                    .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
                    .normalize();
                if add_val > Decimal::ZERO {
                    let est =
                        Self::round_ccy(add_val.saturating_mul(res.unit_standard_cost), order.currency);
                    replacement_requirements.push(ReplacementMaterialRequirement {
                        part_id: res.part_id.clone(),
                        additional_qty: Qty::new(add_val, res.required_qty.unit),
                        unit_standard_cost: res.unit_standard_cost,
                        estimated_cost: est,
                        storage_location: res.storage_location.clone(),
                    });
                }
            }
        }

        // 3. Apply state mutation to cloned order and stage balanced GL JE (DR 5120 / CR 1310).
        let mut updated = order.clone();
        updated.status = WorkOrderStatus::InProgress;
        if updated.actual_start.is_none() {
            updated.actual_start = Some(input.scrap_date);
        }
        updated.scrapped_qty = updated
            .scrapped_qty
            .checked_add(input.scrap_qty)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' scrapped_qty numeric overflow",
                    updated.id
                ))
            })?;
        updated.wip_scrapped_cost = updated
            .wip_scrapped_cost
            .checked_add(total_scrap_tx)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_scrapped_cost numeric overflow",
                    updated.id
                ))
            })?;

        for req in &replacement_requirements {
            if let Some(res) = updated
                .reservations
                .iter_mut()
                .find(|r| r.part_id == req.part_id)
            {
                let converted = req.additional_qty.convert_to(res.required_qty.unit)?;
                res.required_qty.value = res
                    .required_qty
                    .value
                    .checked_add(converted.value)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "work order '{}' replacement reservation overflow for '{}'",
                            updated.id, req.part_id
                        ))
                    })?;
            } else {
                updated.reservations.push(ComponentReservation {
                    part_id: req.part_id.clone(),
                    required_qty: req.additional_qty,
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: req.unit_standard_cost,
                    storage_location: req.storage_location.clone(),
                    backflush: false,
                });
            }
        }

        let mut next_seq = self.journal_seq;
        let mut journal_entries = Vec::new();
        let mut fn_scrap_credit = Decimal::ZERO;
        let je_id = if total_scrap_tx > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::SCRAP_CYCLE_VARIANCE,
                total_scrap_tx,
                updated.currency,
                format!(
                    "Scrap & remake write-off ({} units at op {}) on {}: {}",
                    input.scrap_qty, input.seq, updated.id, input.reason
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let cr = JournalLine::credit(
                accounts::INVENTORY_WIP,
                total_scrap_tx,
                updated.currency,
                format!(
                    "Relieve accrued WIP through op {} for scrapped units on {}",
                    input.seq, updated.id
                ),
            )
            .try_with_functional(updated.functional_currency, updated.fx_rate)?
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            fn_scrap_credit = cr.functional_credit;

            if updated.ownership.suppress_local_gl() {
                None
            } else {
                let id = Self::allocate_journal_id(
                    &mut next_seq,
                    &updated.id,
                    &format!("SCR{}", input.seq),
                )?;
                let je = JournalEntry {
                    id: id.clone(),
                    company: updated.company.clone(),
                    posting_date: input.scrap_date,
                    document_date: input.scrap_date,
                    period: FiscalPeriod::from_date(input.scrap_date),
                    reference: updated.id.0.clone(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![dr, cr],
                    posted_by: actor.id.clone(),
                };
                je.validate_balanced()?;
                journal_entries.push(je);
                Some(id)
            }
        } else {
            None
        };

        updated.wip_functional_balance = updated
            .wip_functional_balance
            .checked_sub(fn_scrap_credit)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' wip_functional_balance overflow on scrap/remake",
                    updated.id
                ))
            })?;
        updated.checked_current_wip_balance()?;

        let cumulative_qty_remake = prior_remake
            .checked_add(input.scrap_qty)
            .ok_or_else(|| ErpError::Validation("qty_remake numeric overflow".into()))?;

        let record = ScrapRemakeRecord {
            work_order_id: updated.id.clone(),
            seq: input.seq,
            scrap_qty: input.scrap_qty,
            qty_remake_added: input.scrap_qty,
            cumulative_qty_remake,
            material_wip_written_off,
            conversion_wip_written_off,
            accrued_wip_written_off: total_scrap_tx,
            reason: input.reason,
            scrap_category: input.scrap_category,
            scrap_reason_code: input.scrap_reason_code,
            date: input.scrap_date,
            replacement_requirements,
            journal_entry_id: je_id,
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.scrapped_with_remake",
            serde_json::to_value(WoScrappedWithRemakePayload {
                record: record.clone(),
                functional_wip_credit: fn_scrap_credit,
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.journal_seq = next_seq;
        self.orders.insert(updated.id.clone(), updated.clone());
        self.qty_remake
            .insert(updated.id.clone(), cumulative_qty_remake);
        self.scrap_remake_records
            .entry(updated.id.clone())
            .or_default()
            .push(record.clone());

        let summary = self
            .remake_summary(&updated.id)
            .expect("work order inserted above");

        Ok(ScrapRemakeOutcome {
            order: updated,
            record,
            summary,
            journal_entries,
            events: appended,
        })
    }

    /// Closes a `Completed` work order after verifying WIP has settled to zero, emitting `wo.closed`.
    pub fn close_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        close_date: NaiveDate,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        if order.status != WorkOrderStatus::Completed {
            order.require_open().map_err(ErpError::Validation)?;
            return Err(ErpError::Validation(format!(
                "Work order {work_order_id} is {}. Complete it before closing it.",
                order.status
            )));
        }
        let wip_tx = self.checked_order_wip_tx(order)?;
        if !wip_tx.is_zero() || !order.wip_functional_balance.is_zero() {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' has unsettled WIP balance ({wip_tx} tx / {} fn)",
                order.wip_functional_balance
            )));
        }
        let sub_wip = self.wip_at_subcontractor_balance(work_order_id);
        if !sub_wip.is_zero() {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' has unsettled WIP at subcontractor balance ({sub_wip} on 1315)"
            )));
        }

        let mut updated = order.clone();
        updated.status = WorkOrderStatus::Closed;

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.closed",
            serde_json::to_value(WoClosedPayload {
                work_order_id: updated.id.clone(),
                close_date,
            })?,
        );
        let appended = store.append(&[ev])?;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Reschedules an open work order's `planned_start` and `planned_due` dates and emits
    /// `wo.rescheduled`.
    pub fn reschedule_work_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        new_planned_start: NaiveDate,
        new_planned_due: NaiveDate,
        reason: impl Into<String>,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        order.require_open().map_err(ErpError::Validation)?;
        if new_planned_due < new_planned_start {
            return Err(ErpError::Validation(format!(
                "Work order {work_order_id} starts on {new_planned_start}. Set the due date to that day or later."
            )));
        }

        let record = WorkOrderRescheduleRecord {
            work_order_id: order.id.clone(),
            previous_planned_start: order.planned_start,
            previous_planned_due: order.planned_due,
            new_planned_start,
            new_planned_due,
            reason: reason.into(),
            rescheduled_by: actor.id.clone(),
        };

        let mut updated = order.clone();
        updated.planned_start = new_planned_start;
        updated.planned_due = new_planned_due;

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.rescheduled",
            serde_json::to_value(WoRescheduledPayload {
                record: record.clone(),
            })?,
        );
        let appended = store.append(&[ev])?;
        self.orders.insert(updated.id.clone(), updated.clone());
        self.reschedule_history
            .entry(updated.id.clone())
            .or_default()
            .push(record);

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Cancels an open work order (`Planned`, `Released`, `Kitted`, or `InProgress` with zero
    /// unsettled WIP and zero WIP at subcontractor), closes it (`WorkOrderStatus::Closed`),
    /// records cancellation metadata in `cancelled_orders`, and emits `wo.cancelled`.
    pub fn cancel_work_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        cancelled_date: NaiveDate,
        reason: impl Into<String>,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        order.require_open().map_err(ErpError::Validation)?;
        let wip_tx = self.checked_order_wip_tx(order)?;
        if !wip_tx.is_zero() || !order.wip_functional_balance.is_zero() {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' has unsettled WIP balance ({wip_tx} tx / {} fn); return material or relieve WIP before cancelling",
                order.wip_functional_balance
            )));
        }
        let sub_wip = self.wip_at_subcontractor_balance(work_order_id);
        if !sub_wip.is_zero() {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' has unsettled WIP at subcontractor ({sub_wip} on 1315); receive or clear before cancelling"
            )));
        }

        let cancellation = WorkOrderCancellation {
            work_order_id: order.id.clone(),
            cancelled_date,
            reason: reason.into(),
            actor_id: actor.id.clone(),
        };

        let mut updated = order.clone();
        updated.status = WorkOrderStatus::Closed;

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.cancelled",
            serde_json::to_value(WoCancelledPayload {
                cancellation: cancellation.clone(),
            })?,
        );
        let appended = store.append(&[ev])?;
        self.orders.insert(updated.id.clone(), updated.clone());
        self.cancelled_orders.insert(updated.id.clone(), cancellation);
        self.eco_holds.remove(&updated.id);

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Places an ECO Stop-Work Hold on an open work order (`wo.eco_hold_placed`), blocking
    /// operation confirmations and order completion until released.
    #[allow(clippy::too_many_arguments)]
    pub fn place_eco_hold(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        eco_id: impl Into<String>,
        reason: impl Into<String>,
        placed_date: NaiveDate,
        nc_stale: bool,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        order.require_open().map_err(ErpError::Validation)?;

        let hold = WorkOrderEcoHold {
            work_order_id: order.id.clone(),
            eco_id: eco_id.into(),
            reason: reason.into(),
            placed_date,
            placed_by: actor.id.clone(),
            nc_stale,
        };
        let ev = EventEnvelope::new(
            order.company.clone(),
            Some(order.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            order.id.as_str(),
            "wo.eco_hold_placed",
            serde_json::to_value(WoEcoHoldPlacedPayload { hold: hold.clone() })?,
        );
        let appended = store.append(&[ev])?;
        let snapshot = order.clone();
        self.eco_holds.insert(order.id.clone(), hold);

        Ok(WorkOrderOutcome {
            order: snapshot,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Releases an active ECO Stop-Work Hold on `work_order_id` (`wo.eco_hold_released`).
    pub fn release_eco_hold(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        released_date: NaiveDate,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        let hold = self.eco_holds.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!(
                "work order '{work_order_id}' does not have an active ECO hold"
            ))
        })?;
        let ev = EventEnvelope::new(
            order.company.clone(),
            Some(order.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            order.id.as_str(),
            "wo.eco_hold_released",
            serde_json::to_value(WoEcoHoldReleasedPayload {
                work_order_id: order.id.clone(),
                eco_id: hold.eco_id.clone(),
                released_date,
                released_by: actor.id.clone(),
            })?,
        );
        let appended = store.append(&[ev])?;
        let snapshot = order.clone();
        self.eco_holds.remove(work_order_id);

        Ok(WorkOrderOutcome {
            order: snapshot,
            journal_entries: Vec::new(),
            events: appended,
        })
    }
    pub fn replay_orders_from_store(
        &mut self,
        store: &dyn EventStore,
        company: Option<&CompanyCode>,
    ) -> ErpResult<usize> {
        self.replay_orders_from_store_as_of(store, company, NaiveDate::MAX)
    }

    /// Replays all work orders and non-stock PO WIP events up to and including `cutoff`.
    pub fn replay_orders_from_store_as_of(
        &mut self,
        store: &dyn EventStore,
        company: Option<&CompanyCode>,
        cutoff: NaiveDate,
    ) -> ErpResult<usize> {
        let ev_business_date = |ev: &EventEnvelope| -> NaiveDate {
            let parse_iso = |v: Option<&serde_json::Value>| -> Option<NaiveDate> {
                let s = v?.as_str()?.trim();
                let date_part = s.get(..10).unwrap_or(s);
                NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()
            };
            parse_iso(ev.payload.get("posting_date"))
                .or_else(|| parse_iso(ev.payload.get("completion_date")))
                .or_else(|| parse_iso(ev.payload.get("close_date")))
                .or_else(|| parse_iso(ev.payload.get("date")))
                .or_else(|| parse_iso(ev.payload.get("confirmation").and_then(|c| c.get("confirmed_at"))))
                .or_else(|| parse_iso(ev.payload.get("record").and_then(|r| r.get("date"))))
                .unwrap_or_else(|| ev.occurred_at.date_naive())
        };
        let mut events = store.query(&EventFilter {
            company: company.cloned(),
            aggregate_type: Some("wo".into()),
            ..Default::default()
        })?;
        let ns_events = store.query(&EventFilter {
            company: company.cloned(),
            event_type: Some("procure.non_stock_received".into()),
            ..Default::default()
        })?;
        if !ns_events.is_empty() {
            let reversed_ns_ids: BTreeSet<EventId> =
                ns_events.iter().filter_map(|e| e.reverses).collect();
            for ev in ns_events {
                if !reversed_ns_ids.contains(&ev.id) && ev.reverses.is_none() {
                    events.push(ev);
                }
            }
            events.sort_by_key(|ev| (ev.seq.unwrap_or(u64::MAX), ev.recorded_at));
        }
        if cutoff < NaiveDate::MAX {
            events.retain(|ev| ev_business_date(ev) <= cutoff);
        }
        let mut replayed_orders: BTreeMap<WorkOrderId, WorkOrder> = BTreeMap::new();
        let mut release_order = Vec::new();
        let mut replayed_cancelled: BTreeMap<WorkOrderId, WorkOrderCancellation> = BTreeMap::new();
        let mut replayed_reschedules: BTreeMap<WorkOrderId, Vec<WorkOrderRescheduleRecord>> =
            BTreeMap::new();
        let mut quality_holds = BTreeSet::new();
        let mut replayed_eco_holds: BTreeMap<WorkOrderId, WorkOrderEcoHold> = BTreeMap::new();
        let mut replayed_qty_remake: BTreeMap<WorkOrderId, Decimal> = BTreeMap::new();
        let mut received = BTreeMap::<WorkOrderId, Decimal>::new();
        let mut replayed_scrap_remakes: BTreeMap<WorkOrderId, Vec<ScrapRemakeRecord>> =
            BTreeMap::new();
        let mut replayed_remnants: BTreeMap<WorkOrderId, Vec<RemnantReturnRecord>> =
            BTreeMap::new();
        let mut replayed_outside_ops: BTreeMap<WorkOrderId, Vec<OutsideProcessRecord>> =
            BTreeMap::new();
        let mut replayed_non_stock_wip: BTreeMap<WorkOrderId, Decimal> = BTreeMap::new();
        let mut replayed_sub_wip: BTreeMap<WorkOrderId, Decimal> = BTreeMap::new();
        let mut replayed_quotes: BTreeMap<WorkOrderId, (Decimal, Option<Decimal>)> =
            BTreeMap::new();
        let mut last_components_update_writer: BTreeMap<WorkOrderId, String> = BTreeMap::new();
        let mut replayed_journal_seq: u64 = 0;

        for ev in &events {
            if let Some(co) = company
                && &ev.company != co
            {
                continue;
            }
            if ev.aggregate_type == "wo"
                && ev.event_type != "wo.components_updated"
                && ev.event_type != "wo.split"
            {
                last_components_update_writer.remove(&WorkOrderId::new(&ev.aggregate_id));
            }
            match ev.event_type.as_str() {
                "wo.created" => {
                    let Ok(p) = serde_json::from_value::<WoCreatedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.order.id.as_str() != ev.aggregate_id
                        || p.order.company != ev.company
                        || ev.plant.as_ref() != Some(&p.order.plant)
                    {
                        continue;
                    }
                    if replayed_orders.contains_key(&p.order.id) {
                        continue;
                    }
                    replayed_orders.insert(p.order.id.clone(), p.order);
                }
                "wo.released" => {
                    let Ok(p) = serde_json::from_value::<WoReleasedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        if o.status == WorkOrderStatus::Planned {
                            release_order.push(o.id.clone());
                            o.status = WorkOrderStatus::Released;
                        }
                    }
                }
                "wo.kitted" => {
                    let Ok(p) = serde_json::from_value::<WoKittedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.journal_entry_id.as_deref(),
                        );
                        for line in p.issued_lines {
                            if let Some(res) =
                                o.reservations.iter_mut().find(|r| r.part_id == line.part_id)
                            {
                                res.issued_qty =
                                    res.issued_qty.checked_add(line.qty).ok_or_else(|| {
                                        ErpError::Validation(format!(
                                            "replay overflow on work order '{}' issued_qty for '{}'",
                                            o.id, line.part_id
                                        ))
                                    })?;
                            }
                        }
                        if o.status == WorkOrderStatus::Released {
                            o.status = WorkOrderStatus::Kitted;
                        }
                        o.wip_material_cost = o
                            .wip_material_cost
                            .checked_add(p.total_material_cost)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_material_cost",
                                    o.id
                                ))
                            })?;
                        o.wip_functional_balance = o
                            .wip_functional_balance
                            .checked_add(p.total_functional_cost)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_functional_balance",
                                    o.id
                                ))
                            })?;
                    } else {
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.journal_entry_id.as_deref(),
                        );
                    }
                }
                "wo.operation_confirmed" => {
                    let Ok(p) =
                        serde_json::from_value::<WoOperationConfirmedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.journal_entry_id.as_deref(),
                        );
                        o.status = WorkOrderStatus::InProgress;
                        if o.actual_start.is_none() {
                            o.actual_start = Some(p.confirmation.confirmed_at);
                        }
                        o.scrapped_qty = o
                            .scrapped_qty
                            .checked_add(p.confirmation.scrap_qty)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' scrapped_qty",
                                    o.id
                                ))
                            })?;
                        o.wip_labor_cost = o
                            .wip_labor_cost
                            .checked_add(p.confirmation.labor_cost)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_labor_cost",
                                    o.id
                                ))
                            })?;
                        o.wip_machine_cost = o
                            .wip_machine_cost
                            .checked_add(p.confirmation.machine_cost)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_machine_cost",
                                    o.id
                                ))
                            })?;
                        o.wip_scrapped_cost = o
                            .wip_scrapped_cost
                            .checked_add(p.confirmation.scrap_cost)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_scrapped_cost",
                                    o.id
                                ))
                            })?;
                        o.wip_functional_balance = o
                            .wip_functional_balance
                            .checked_add(p.functional_wip_delta)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_functional_balance",
                                    o.id
                                ))
                            })?;
                        let conf_seq = p.confirmation.seq;
                        o.confirmations.push(p.confirmation);
                        if let Some(tr) = p.auto_transfer {
                            o.transfers.push(tr);
                        }
                        if p.is_final_op {
                            o.completed_qty = o.confirmed_good_qty_for_op(conf_seq);
                        }
                    }
                }
                "wo.operation_transferred" => {
                    let Ok(p) =
                        serde_json::from_value::<WoOperationTransferredPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        o.transfers.push(p.transfer);
                    }
                }
                "wo.scrapped" => {
                    // Scrap accounting is applied on wo.operation_confirmed; wo.scrapped is the audit/analytics event.
                }
                "wo.received" | "wo.completed" => {
                    let Ok(p) = serde_json::from_value::<WoReceiptPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.journal_entry_id.as_deref(),
                        );
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.scrap_journal_entry_id.as_deref(),
                        );
                        o.scrapped_qty = o
                            .scrapped_qty
                            .checked_add(p.scrap_qty)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' scrapped_qty",
                                    o.id
                                ))
                            })?;
                        o.wip_scrapped_cost = o
                            .wip_scrapped_cost
                            .checked_add(p.scrap_cost)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_scrapped_cost",
                                    o.id
                                ))
                            })?;
                        let qty = received.entry(o.id.clone()).or_default();
                        *qty = qty.checked_add(p.good_qty).ok_or_else(|| ErpError::Validation(
                            format!("Receipt quantity overflow on {}.", o.id)
                        ))?;
                        o.completed_qty = *qty;
                        let finished = ev.event_type == "wo.completed";
                        o.actual_finish = finished.then_some(p.completion_date);
                        o.status = if finished { WorkOrderStatus::Completed } else { WorkOrderStatus::InProgress };
                        o.wip_completed_fg_cost = o
                            .wip_completed_fg_cost
                            .checked_add(p.fg_value)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_completed_fg_cost",
                                    o.id
                                ))
                            })?;
                        o.variance_posted = o
                            .variance_posted
                            .checked_add(p.usage_variance)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' variance_posted",
                                    o.id
                                ))
                            })?;
                        o.wip_functional_balance = p.remaining_functional_wip;
                    }
                }
                "wo.scrapped_with_remake" => {
                    let Ok(p) = serde_json::from_value::<WoScrappedWithRemakePayload>(
                        ev.payload.clone(),
                    ) else {
                        continue;
                    };
                    if p.record.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.record.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.record.journal_entry_id.as_deref(),
                        );
                        o.status = WorkOrderStatus::InProgress;
                        if o.actual_start.is_none() {
                            o.actual_start = Some(p.record.date);
                        }
                        o.scrapped_qty = o
                            .scrapped_qty
                            .checked_add(p.record.scrap_qty)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' scrapped_qty",
                                    o.id
                                ))
                            })?;
                        o.wip_scrapped_cost = o
                            .wip_scrapped_cost
                            .checked_add(p.record.accrued_wip_written_off)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_scrapped_cost",
                                    o.id
                                ))
                            })?;
                        o.wip_functional_balance = o
                            .wip_functional_balance
                            .checked_sub(p.functional_wip_credit)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "replay overflow on work order '{}' wip_functional_balance",
                                    o.id
                                ))
                            })?;
                        for req in &p.record.replacement_requirements {
                            if let Some(res) =
                                o.reservations.iter_mut().find(|r| r.part_id == req.part_id)
                            {
                                if let Ok(converted) =
                                    req.additional_qty.convert_to(res.required_qty.unit)
                                {
                                    res.required_qty.value =
                                        res.required_qty.value.saturating_add(converted.value);
                                }
                            } else {
                                o.reservations.push(ComponentReservation {
                                    part_id: req.part_id.clone(),
                                    required_qty: req.additional_qty,
                                    issued_qty: Decimal::ZERO,
                                    unit_standard_cost: req.unit_standard_cost,
                                    storage_location: req.storage_location.clone(),
                                    backflush: false,
                                });
                            }
                        }
                        let rem_entry = replayed_qty_remake
                            .entry(o.id.clone())
                            .or_insert(Decimal::ZERO);
                        *rem_entry = rem_entry.saturating_add(p.record.qty_remake_added);
                        replayed_scrap_remakes
                            .entry(o.id.clone())
                            .or_default()
                            .push(p.record);
                    }
                }
                "wo.remnant_returned" => {
                    let Ok(p) =
                        serde_json::from_value::<WoRemnantReturnedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.record.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.record.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.record.journal_entry_id.as_deref(),
                        );
                        o.wip_material_cost =
                            o.wip_material_cost.saturating_sub(p.record.credit_value);
                        o.wip_functional_balance =
                            o.wip_functional_balance.saturating_sub(p.functional_wip_credit);
                        replayed_remnants
                            .entry(o.id.clone())
                            .or_default()
                            .push(p.record);
                    }
                }
                "wo.outside_process_sent" => {
                    let Ok(p) =
                        serde_json::from_value::<WoOutsideProcessPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.record.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.record.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.record.journal_entry_id.as_deref(),
                        );
                        o.status = WorkOrderStatus::InProgress;
                        if o.actual_start.is_none() {
                            o.actual_start = Some(p.record.date);
                        }
                        let bal = replayed_sub_wip
                            .entry(o.id.clone())
                            .or_insert(Decimal::ZERO);
                        *bal = bal.saturating_add(p.record.wip_transferred_to_subcontractor);
                        replayed_outside_ops
                            .entry(o.id.clone())
                            .or_default()
                            .push(p.record);
                    }
                }
                "wo.outside_process_received" => {
                    let Ok(p) =
                        serde_json::from_value::<WoOutsideProcessPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.record.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.record.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        Self::observe_journal_id(
                            &mut replayed_journal_seq,
                            p.record.journal_entry_id.as_deref(),
                        );
                        o.status = WorkOrderStatus::InProgress;
                        let bal = replayed_sub_wip
                            .entry(o.id.clone())
                            .or_insert(Decimal::ZERO);
                        *bal = bal
                            .saturating_sub(p.record.wip_returned_from_subcontractor)
                            .max(Decimal::ZERO);
                        replayed_outside_ops
                            .entry(o.id.clone())
                            .or_default()
                            .push(p.record);
                    }
                }
                "wo.quote_linked" => {
                    let Ok(p) = serde_json::from_value::<WoQuoteLinkedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        replayed_quotes
                            .insert(o.id.clone(), (p.quoted_revenue, p.quoted_cost_total));
                    }
                }
                "wo.closed" => {
                    let Ok(p) = serde_json::from_value::<WoClosedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        o.status = WorkOrderStatus::Closed;
                    }
                }
                "wo.rescheduled" => {
                    let Ok(p) = serde_json::from_value::<WoRescheduledPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.record.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.record.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        o.planned_start = p.record.new_planned_start;
                        o.planned_due = p.record.new_planned_due;
                        replayed_reschedules
                            .entry(o.id.clone())
                            .or_default()
                            .push(p.record);
                    }
                }
                "wo.cancelled" => {
                    let Ok(p) = serde_json::from_value::<WoCancelledPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.cancellation.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.cancellation.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        o.status = WorkOrderStatus::Closed;
                        replayed_eco_holds.remove(&o.id);
                        replayed_cancelled.insert(o.id.clone(), p.cancellation);
                    }
                }
                "wo.components_updated" => {
                    let Ok(p) =
                        serde_json::from_value::<WoComponentsUpdatedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if p.components_replaced == Some(false)
                        || (p.components_replaced.is_none() && p.components.is_empty())
                    {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        let existing_by_part: BTreeMap<PartId, ComponentReservation> = o
                            .reservations
                            .iter()
                            .map(|r| (r.part_id.clone(), r.clone()))
                            .collect();
                        let default_sloc = o
                            .reservations
                            .first()
                            .map(|r| r.storage_location.clone())
                            .unwrap_or_else(|| StorageLocation::new("MAIN"));
                        let mut next_reservations = Vec::with_capacity(p.components.len());
                        let mut seen_parts = BTreeSet::new();
                        for comp in p.components {
                            if comp.qty_required <= Decimal::ZERO
                                || !seen_parts.insert(comp.part_id.clone())
                            {
                                continue;
                            }
                            let prev = existing_by_part.get(&comp.part_id);
                            let issued_qty = prev
                                .map(|r| r.issued_qty.max(comp.qty_issued))
                                .unwrap_or(comp.qty_issued)
                                .max(Decimal::ZERO);
                            let unit_standard_cost = comp
                                .unit_standard_cost
                                .or_else(|| prev.map(|r| r.unit_standard_cost))
                                .unwrap_or(Decimal::ZERO);
                            let storage_location = prev
                                .map(|r| r.storage_location.clone())
                                .unwrap_or_else(|| default_sloc.clone());
                            let backflush = prev.is_some_and(|r| r.backflush);
                            next_reservations.push(ComponentReservation {
                                part_id: comp.part_id,
                                required_qty: Qty::new(comp.qty_required, comp.unit),
                                issued_qty,
                                unit_standard_cost,
                                storage_location,
                                backflush,
                            });
                        }
                        o.reservations = next_reservations;
                        last_components_update_writer.insert(o.id.clone(), ev.writer_id.clone());
                    }
                }
                "wo.split" => {
                    let Some(parent_new_qty) =
                        parse_payload_decimal(ev.payload.get("parent_new_qty"))
                    else {
                        continue;
                    };
                    if parent_new_qty <= Decimal::ZERO {
                        continue;
                    }
                    let wo_id = ev
                        .payload
                        .get("parent_work_order_id")
                        .or_else(|| ev.payload.get("work_order_id"))
                        .and_then(|v| v.as_str())
                        .map(WorkOrderId::new)
                        .unwrap_or_else(|| WorkOrderId::new(&ev.aggregate_id));
                    if wo_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get_mut(&wo_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        let components_already_updated = last_components_update_writer
                            .remove(&o.id)
                            .is_some_and(|w| w == ev.writer_id);
                        let old_planned = o.planned_qty.value;
                        if !components_already_updated && parent_new_qty < old_planned {
                            let old_remaining =
                                (old_planned - o.completed_qty).max(Decimal::ZERO);
                            let new_remaining =
                                (parent_new_qty - o.completed_qty).max(Decimal::ZERO);
                            if old_remaining > Decimal::ZERO {
                                for res in &mut o.reservations {
                                    let unissued = (res.required_qty.value - res.issued_qty)
                                        .max(Decimal::ZERO);
                                    if unissued > Decimal::ZERO {
                                        let scaled_unissued =
                                            (unissued * new_remaining / old_remaining)
                                                .round_dp(4)
                                                .normalize();
                                        res.required_qty.value = (res.issued_qty + scaled_unissued)
                                            .round_dp(4)
                                            .normalize();
                                    }
                                }
                            }
                        }
                        o.planned_qty.value = parent_new_qty.normalize();
                    }
                }
                "wo.quality_hold_placed" | "wo.quality_hold_released" => {
                    let id = WorkOrderId::new(&ev.aggregate_id);
                    if ev.payload["work_order_id"].as_str() != Some(id.as_str())
                        || replayed_orders.get(&id).is_some_and(|o| {
                            ev.company != o.company || ev.plant.as_ref() != Some(&o.plant)
                        })
                    {
                        continue;
                    }
                    if ev.event_type == "wo.quality_hold_placed" {
                        quality_holds.insert(id);
                    } else {
                        quality_holds.remove(&id);
                    }
                }
                "wo.eco_hold_placed" => {
                    let Ok(p) =
                        serde_json::from_value::<WoEcoHoldPlacedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.hold.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get(&p.hold.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        replayed_eco_holds.insert(o.id.clone(), p.hold);
                    }
                }
                "wo.eco_hold_released" => {
                    let Ok(p) =
                        serde_json::from_value::<WoEcoHoldReleasedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if p.work_order_id.as_str() != ev.aggregate_id {
                        continue;
                    }
                    if let Some(o) = replayed_orders.get(&p.work_order_id) {
                        if ev.company != o.company || ev.plant.as_ref() != Some(&o.plant) {
                            continue;
                        }
                        replayed_eco_holds.remove(&o.id);
                    }
                }
                "procure.non_stock_received" => {
                    let Some(wo_id_str) = ev
                        .payload
                        .get("work_order_id")
                        .or_else(|| ev.payload.get("linked_wo_id"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let acct = ev
                        .payload
                        .get("expense_account")
                        .or_else(|| ev.payload.get("debit_account"))
                        .or_else(|| ev.payload.get("gl_account"))
                        .and_then(|v| v.as_str())
                        .map(str::trim);
                    if acct != Some(accounts::INVENTORY_WIP) {
                        continue;
                    }
                    let Some(raw_amt) = parse_payload_decimal(
                        ev.payload
                            .get("functional_amount")
                            .or_else(|| ev.payload.get("amount"))
                            .or_else(|| ev.payload.get("total_cost")),
                    ) else {
                        continue;
                    };
                    if raw_amt <= Decimal::ZERO {
                        continue;
                    }
                    let wo_id = WorkOrderId::new(wo_id_str);
                    let Some(o) = replayed_orders.get_mut(&wo_id) else {
                        continue;
                    };
                    if ev.company != o.company {
                        continue;
                    }
                    let ev_ccy = ev
                        .payload
                        .get("currency")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Currency>().ok());
                    let explicit_fn = parse_payload_decimal(ev.payload.get("functional_amount"));
                    let (tx_amt, fn_amt) = if ev_ccy == Some(o.functional_currency)
                        && o.currency != o.functional_currency
                        && o.fx_rate > Decimal::ZERO
                    {
                        let fn_v =
                            Self::round_ccy(explicit_fn.unwrap_or(raw_amt), o.functional_currency);
                        let tx_v = Self::round_ccy(raw_amt / o.fx_rate, o.currency);
                        (tx_v, fn_v)
                    } else {
                        let tx_v = Self::round_ccy(raw_amt, o.currency);
                        let fn_v = match explicit_fn {
                            Some(v) => Self::round_ccy(v, o.functional_currency),
                            None if o.currency == o.functional_currency => tx_v,
                            None => Self::round_ccy(tx_v * o.fx_rate, o.functional_currency),
                        };
                        (tx_v, fn_v)
                    };
                    let entry = replayed_non_stock_wip
                        .entry(o.id.clone())
                        .or_insert(Decimal::ZERO);
                    *entry = entry.checked_add(tx_amt).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "replay overflow on work order '{}' non_stock_wip_cost",
                            o.id
                        ))
                    })?;
                    o.wip_functional_balance = o
                        .wip_functional_balance
                        .checked_add(fn_amt)
                        .ok_or_else(|| {
                            ErpError::Validation(format!(
                                "replay overflow on work order '{}' wip_functional_balance",
                                o.id
                            ))
                        })?;
                }
                _ => {}
            }
        }
        self.orders = replayed_orders;
        self.release_order = release_order;
        self.cancelled_orders = replayed_cancelled;
        self.reschedule_history = replayed_reschedules;
        self.eco_holds = replayed_eco_holds;
        self.quality_holds = quality_holds;
        self.qty_remake = replayed_qty_remake;
        self.received = received;
        self.scrap_remake_records = replayed_scrap_remakes;
        self.remnant_returns = replayed_remnants;
        self.outside_process_records = replayed_outside_ops;
        self.non_stock_wip_cost = replayed_non_stock_wip;
        self.wip_at_subcontractor = replayed_sub_wip;
        self.quoted_revenues = replayed_quotes;
        self.journal_seq = replayed_journal_seq;
        Ok(self.orders.len())
    }

    /// Emits positive-only debit/credit line(s) for a signed `(tx, fn)` posting
    /// (positive = Debit, negative = Credit), safely handling rare 1-cent FX rounding sign splits.
    #[allow(clippy::too_many_arguments)]
    fn push_signed_line(
        lines: &mut Vec<JournalLine>,
        account: &str,
        signed_tx: Decimal,
        signed_fn: Decimal,
        tx_ccy: Currency,
        fn_ccy: Currency,
        wbs: &Option<WbsId>,
        part_id: Option<PartId>,
        memo: &str,
    ) {
        if signed_tx.is_zero() && signed_fn.is_zero() {
            return;
        }
        let same_sign_dr = signed_tx >= Decimal::ZERO && signed_fn >= Decimal::ZERO;
        let same_sign_cr = signed_tx <= Decimal::ZERO && signed_fn <= Decimal::ZERO;
        if same_sign_dr {
            let mut l = JournalLine::debit(account, signed_tx, tx_ccy, memo)
                .with_wbs(wbs.clone())
                .with_part(part_id, None);
            l.functional_currency = fn_ccy;
            l.functional_debit = signed_fn;
            lines.push(l);
        } else if same_sign_cr {
            let mut l = JournalLine::credit(account, signed_tx.abs(), tx_ccy, memo)
                .with_wbs(wbs.clone())
                .with_part(part_id, None);
            l.functional_currency = fn_ccy;
            l.functional_credit = signed_fn.abs();
            lines.push(l);
        } else {
            // Opposite signs between tx and fn (can happen only on sub-cent FX rounding boundary).
            if !signed_tx.is_zero() {
                let mut l = if signed_tx > Decimal::ZERO {
                    JournalLine::debit(account, signed_tx, tx_ccy, memo)
                } else {
                    JournalLine::credit(account, signed_tx.abs(), tx_ccy, memo)
                }
                .with_wbs(wbs.clone())
                .with_part(part_id.clone(), None);
                l.functional_currency = fn_ccy;
                l.functional_debit = Decimal::ZERO;
                l.functional_credit = Decimal::ZERO;
                lines.push(l);
            }
            if !signed_fn.is_zero() {
                let mut l = JournalLine::debit(account, Decimal::ZERO, tx_ccy, format!("{memo} (FX rounding)"))
                    .with_wbs(wbs.clone())
                    .with_part(part_id, None);
                l.functional_currency = fn_ccy;
                if signed_fn > Decimal::ZERO {
                    l.functional_debit = signed_fn;
                } else {
                    l.functional_credit = signed_fn.abs();
                }
                lines.push(l);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{
        Actor, BusinessCalendar, CompanyCode, Currency, EventEnvelope, EventFilter, EventStore,
        InMemoryEventStore, JournalEntry, PartId, PlantId, Qty, Revision, SerialNo,
        StorageLocation, Unit,
    };
    use bomcad_ledger::inventory_service::{FlexDec, build_tenant_ledger_policy};
    use bomcad_ledger::{LedgerService, MovementRequest, StockBucket, StockKey, StockLedger};
    use bomcad_master::{
        BusinessProfile, CompanyRecord, ItemKind, ItemRecord, MasterStore,
        WorkOrderComponentRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
    };
    use bomcad_platform_db::TenantDb;
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use serde_json::json;
    use std::collections::BTreeMap;

    use crate::routing::{Routing, RoutingId, RoutingOperation};
    use crate::service::OpsCaller;
    use crate::service::execution::{CompleteWorkOrderBody, complete_work_order};
    use crate::service::hydration::hydrate_ops_engine;
    use crate::work_center::{WorkCenter, WorkCenterId, WorkCenterKind};
    use crate::work_order::{ComponentReservation, WorkOrderId, WorkOrderStatus};

    use super::{CompleteOrderInput, CreateWorkOrderInput, OpsEngine};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn setup_split_engine() -> OpsEngine {
        let cal = BusinessCalendar::for_country("US", 2026);
        let mut engine = OpsEngine::new("test-split");
        engine
            .register_work_center(
                WorkCenter::new(
                    "WC-MILL-01",
                    "US-01",
                    "CNC Mill Bay 1",
                    WorkCenterKind::Printer3d,
                    480,
                    Decimal::from(50),
                    Decimal::from(25),
                    cal,
                )
                .with_currency(Currency::USD),
            )
            .unwrap();
        engine
            .register_routing(Routing {
                id: RoutingId::new("RTG-BRKT-A"),
                part_id: PartId::new("BRKT-100"),
                revision: Revision::new("A"),
                plant: PlantId::new("US-01"),
                operations: vec![RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("WC-MILL-01"),
                    description: "Machine bracket".into(),
                    setup_minutes: Decimal::from(15),
                    run_minutes_per_unit: Decimal::from(30),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                }],
            })
            .unwrap();
        engine
    }

    #[test]
    fn replay_wo_split_updates_parent_planned_qty_and_completes_cleanly() {
        let mut engine = setup_split_engine();
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("austin");
        let company = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let wo_id = WorkOrderId::new("WO-SPLIT-100");

        engine
            .create_work_order(
                &store,
                &admin,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: company.clone(),
                    plant: plant.clone(),
                    part_id: PartId::new("BRKT-100"),
                    revision: Revision::new("A"),
                    planned_qty: Qty::each(10),
                    routing_id: RoutingId::new("RTG-BRKT-A"),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(Decimal::from(40)),
                    planned_start: d(2026, 6, 1),
                    planned_due: d(2026, 6, 5),
                    git_commit: None,
                    reservations: vec![ComponentReservation {
                        part_id: PartId::new("AL-6061-BAR"),
                        required_qty: Qty::new(Decimal::from(20), Unit::Ea),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(5),
                        storage_location: StorageLocation::new("MAIN"),
                        backflush: true,
                    }],
                },
            )
            .unwrap();
        engine
            .release_work_order(&store, &admin, &wo_id, d(2026, 6, 1))
            .unwrap();

        // Append `wo.split` event matching `post_ops_split_work_order` payload (`10 -> 6 + 4`).
        let split_ev = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &admin.id,
            "v2-ops-split",
            "wo",
            wo_id.as_str(),
            "wo.split",
            json!({
                "parent_work_order_id": wo_id.as_str(),
                "child_work_order_id": "WO-SPLIT-100-S1",
                "original_qty": "10",
                "parent_new_qty": "6",
                "split_qty": "4",
                "reason": "Rush partial batch",
            }),
        );
        store.append(&[split_ev]).unwrap();

        let mut replayed = setup_split_engine();
        replayed
            .replay_orders_from_store(&store, Some(&company))
            .unwrap();

        let parent = replayed.work_order(&wo_id).expect("parent WO replayed");
        assert_eq!(parent.planned_qty.value, Decimal::from(6));
        assert_eq!(
            replayed.remaining_good_qty_to_deliver(&wo_id),
            Decimal::from(6)
        );
        // Standalone `wo.split` without `wo.components_updated` proportionally scales unissued reservations (20 -> 12).
        assert_eq!(parent.reservations[0].required_qty.value, Decimal::from(12));

        // Completing parent for the remaining 6 units cleanly transitions to `Completed` with 0 remaining.
        let completed = replayed
            .complete_order(
                &store,
                &admin,
                &wo_id,
                CompleteOrderInput {
                    good_qty: Decimal::from(6),
                    completion_date: d(2026, 6, 4),
                    backflush_remaining: true,
                },
            )
            .unwrap();
        assert_eq!(completed.order.status, WorkOrderStatus::Completed);
        assert_eq!(completed.order.completed_qty, Decimal::from(6));
        assert_eq!(
            replayed.remaining_good_qty_to_deliver(&wo_id),
            Decimal::ZERO
        );
    }

    #[test]
    fn replay_wo_split_is_idempotent_with_preceding_wo_components_updated() {
        let mut engine = setup_split_engine();
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("austin");
        let company = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let wo_id = WorkOrderId::new("WO-SPLIT-200");

        engine
            .create_work_order(
                &store,
                &admin,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: company.clone(),
                    plant: plant.clone(),
                    part_id: PartId::new("BRKT-100"),
                    revision: Revision::new("A"),
                    planned_qty: Qty::each(10),
                    routing_id: RoutingId::new("RTG-BRKT-A"),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(Decimal::from(40)),
                    planned_start: d(2026, 6, 1),
                    planned_due: d(2026, 6, 5),
                    git_commit: None,
                    reservations: vec![ComponentReservation {
                        part_id: PartId::new("AL-6061-BAR"),
                        required_qty: Qty::new(Decimal::from(20), Unit::Ea),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(5),
                        storage_location: StorageLocation::new("MAIN"),
                        backflush: false,
                    }],
                },
            )
            .unwrap();

        // Exact event sequence emitted by `post_ops_split_work_order`:
        // `wo.components_updated` (already scaled to 12) followed by `wo.split` (`parent_new_qty = 6`).
        let comps_ev = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &admin.id,
            "v2-ops-split",
            "wo",
            wo_id.as_str(),
            "wo.components_updated",
            json!({
                "work_order_id": wo_id.as_str(),
                "components_replaced": true,
                "components": [{
                    "part_id": "AL-6061-BAR",
                    "qty_required": "12",
                    "qty_issued": "0",
                    "unit": "ea"
                }]
            }),
        );
        let split_ev = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &admin.id,
            "v2-ops-split",
            "wo",
            wo_id.as_str(),
            "wo.split",
            json!({
                "parent_work_order_id": wo_id.as_str(),
                "child_work_order_id": "WO-SPLIT-200-S1",
                "original_qty": "10",
                "parent_new_qty": "6",
                "split_qty": "4",
                "reason": "Rush split",
            }),
        );
        store.append(&[comps_ev, split_ev]).unwrap();

        let mut replayed = setup_split_engine();
        replayed
            .replay_orders_from_store(&store, Some(&company))
            .unwrap();

        let parent = replayed.work_order(&wo_id).expect("parent WO replayed");
        assert_eq!(parent.planned_qty.value, Decimal::from(6));
        // Must NOT double-scale 12 down to 7.2!
        assert_eq!(parent.reservations[0].required_qty.value, Decimal::from(12));
    }

    #[test]
    fn complete_order_with_scrap_persists_across_replay_and_posts_scrap_variance() {
        let mut engine = setup_split_engine();
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("austin");
        let company = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let wo_id = WorkOrderId::new("WO-SCRAP-CMP");

        engine
            .create_work_order(
                &store,
                &admin,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: company.clone(),
                    plant: plant.clone(),
                    part_id: PartId::new("BRKT-100"),
                    revision: Revision::new("A"),
                    planned_qty: Qty::each(10),
                    routing_id: RoutingId::new("RTG-BRKT-A"),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(Decimal::from(50)),
                    planned_start: d(2026, 6, 1),
                    planned_due: d(2026, 6, 5),
                    git_commit: None,
                    reservations: vec![ComponentReservation {
                        part_id: PartId::new("AL-6061-BAR"),
                        required_qty: Qty::new(Decimal::from(10), Unit::Ea),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(50),
                        storage_location: StorageLocation::new("MAIN"),
                        backflush: false,
                    }],
                },
            )
            .unwrap();
        engine
            .release_work_order(&store, &admin, &wo_id, d(2026, 6, 1))
            .unwrap();
        engine
            .issue_kit(&store, &admin, &wo_id, d(2026, 6, 2), None)
            .unwrap();

        let out = engine
            .complete_order_with_scrap(
                &store,
                &admin,
                &wo_id,
                CompleteOrderInput {
                    good_qty: Decimal::from(8),
                    completion_date: d(2026, 6, 4),
                    backflush_remaining: false,
                },
                Decimal::from(2),
                super::ReceiptBasis::Standard,
            )
            .unwrap();
        assert_eq!(out.order.completed_qty, Decimal::from(8));
        assert_eq!(out.order.scrapped_qty, Decimal::from(2));
        assert_eq!(out.order.wip_scrapped_cost, Decimal::from(100));
        assert_eq!(out.order.wip_completed_fg_cost, Decimal::from(400));
        assert_eq!(out.order.variance_posted, Decimal::ZERO);
        assert_eq!(out.order.current_wip_balance(), Decimal::ZERO);
        assert_eq!(out.order.wip_functional_balance, Decimal::ZERO);
        assert!(out.events.iter().any(|e| e.event_type == "wo.scrapped"));
        assert!(out.events.iter().any(|e| e.event_type == "wo.completed"));

        let scrap_je = out
            .journal_entries
            .iter()
            .find(|je| je.lines.iter().any(|l| l.account.as_str() == "5120"))
            .expect("5120 scrap variance journal entry");
        scrap_je.validate_balanced().unwrap();
        assert_eq!(
            scrap_je
                .lines
                .iter()
                .find(|l| l.account.as_str() == "5120")
                .unwrap()
                .debit,
            Decimal::from(100)
        );
        assert_eq!(
            scrap_je
                .lines
                .iter()
                .find(|l| l.account.as_str() == "1310")
                .unwrap()
                .credit,
            Decimal::from(100)
        );

        let mut replayed = setup_split_engine();
        replayed
            .replay_orders_from_store(&store, Some(&company))
            .unwrap();
        let wo = replayed.work_order(&wo_id).expect("replayed WO");
        assert_eq!(wo.completed_qty, Decimal::from(8));
        assert_eq!(wo.scrapped_qty, Decimal::from(2));
        assert_eq!(wo.wip_scrapped_cost, Decimal::from(100));
        assert_eq!(wo.wip_completed_fg_cost, Decimal::from(400));
        assert_eq!(wo.current_wip_balance(), Decimal::ZERO);
    }

    fn gl_account_net_balance(db: &TenantDb, co: &CompanyCode, account: &str) -> Decimal {
        let events = db
            .query(&EventFilter {
                company: Some(co.clone()),
                event_type: Some("journal.posted".to_string()),
                ..Default::default()
            })
            .expect("query journal events");
        let mut net = Decimal::ZERO;
        for ev in events {
            let je: JournalEntry = serde_json::from_value(ev.payload).expect("journal payload");
            for line in &je.lines {
                if line.account.as_str() == account {
                    net += line.debit - line.credit;
                }
            }
        }
        net
    }

    fn seed_complete_wo_tenant(
        db: &TenantDb,
        co: &CompanyCode,
        plant: &PlantId,
        wo_id: &str,
        components: Vec<WorkOrderComponentRecord>,
    ) {
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            if MasterStore::get::<CompanyRecord>(tx, co.as_str())?.is_none() {
                MasterStore::create(
                    tx,
                    &CompanyRecord {
                        company_code: co.clone(),
                        legal_name: "Test Mfg".into(),
                        business_profile: BusinessProfile::EnterpriseMfg,
                        base_currency: Currency::USD,
                        fiscal_year_start_month: 1,
                        tax_id: String::new(),
                        street: String::new(),
                        city: String::new(),
                        state: String::new(),
                        postal_code: String::new(),
                        country_iso2: "US".into(),
                        phone: None,
                        email: None,
                        website: None,
                        remit_to_note: None,
                        logo_base64: None,
                        show_barcode: false,
                        multi_entity_group_id: None,
                    },
                )?;
            }
            for (id, name, kind, std_cost) in [
                ("ASM-DRIVE", "Drive Assembly", ItemKind::Manufactured, Decimal::from(10)),
                ("COMP-BAR", "Alloy Bar", ItemKind::Purchased, Decimal::from(5)),
            ] {
                if MasterStore::get::<ItemRecord>(tx, id)?.is_none() {
                    MasterStore::create(
                        tx,
                        &ItemRecord {
                            id: PartId::new(id),
                            company: co.clone(),
                            sku: id.into(),
                            name: name.into(),
                            description: String::new(),
                            kind,
                            base_unit: Unit::Ea,
                            uom_conversions: Vec::new(),
                            standard_unit_cost_6dp: std_cost,
                            default_sell_price: Decimal::from(25),
                            revenue_account: None,
                            cogs_account: None,
                            inventory_account: None,
                            service_tax_category: None,
                            cad_part_id: None,
                            cad_file: None,
                            cad_digest: None,
                            min_remaining_shelf_life_days: None,
                            total_shelf_life_days: None,
                            valuation_method: None,
                            plant_mrp: BTreeMap::new(),
                            revision: Some(Revision::new("A")),
                            material_status: None,
                            purchasing_group: None,
                            procurement_type: None,
                        },
                    )?;
                }
            }
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: wo_id.to_string(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    item_id: PartId::new("ASM-DRIVE"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(5),
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: d(2026, 12, 14),
                    due_date: d(2026, 12, 23),
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".into(),
                    is_rush: false,
                    components,
                    ownership: bomcad_master::ExecutionOwnership::Native,
                },
            )?;
            Ok(())
        })
        .expect("seed completion fixture");
    }

    #[test]
    fn staged_receipts_settle_actual_and_standard_costs_without_reusing_stock() {
        for reviewed in [true, false] {
            verify_receipts(reviewed);
        }
    }

    fn verify_receipts(reviewed: bool) {
        let db = TenantDb::open_in_memory().unwrap();
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("P100");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };
        let id = "WO-REVIEW";
        seed_complete_wo_tenant(
            &db,
            &co,
            &plant,
            id,
            vec![WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: PartId::new("COMP-BAR"),
                description: "Alloy Bar".into(),
                qty_required: Decimal::from(10),
                qty_issued: Decimal::ZERO,
                unit: Unit::Ea,
            }],
        );
        let sale: bomcad_master::SalesOrderRecord = serde_json::from_value(json!({
            "id":"SO-1", "company":co, "plant_id":plant, "customer_id":"C-1",
            "order_date":"2026-12-14", "currency":"USD", "status":"confirmed",
            "lines":[{"line_no":1, "item_id":"ASM-DRIVE", "unit":"ea", "qty_ordered":"5",
                "description":"Configured drive", "unit_price":"23.00", "is_configured_mto":reviewed,
                "configuration_json":{"study":{"toRevision":"A","materialCost":50}}}]
        }))
        .unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &sale)?;
            let mut order = MasterStore::get::<WorkOrderRecord>(tx, id)?.unwrap();
            order.data.sales_order_id = Some(sale.id.clone());
            MasterStore::update(tx, &order.data, order.version)?;
            Ok(())
        })
        .unwrap();
        let policy = build_tenant_ledger_policy(&db, &co, "test").unwrap();
        LedgerService::post_movement(
            &db,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                plant,
                StorageLocation::new("WH-MKE"),
                PartId::new("COMP-BAR"),
                Qty::each(10),
                Decimal::from(6),
                d(2026, 12, 14),
                "PO-1",
            ),
        )
        .unwrap();
        let receive = |qty| {
            complete_work_order(
                &db,
                caller,
                id,
                CompleteWorkOrderBody {
                    company: Some("US01".into()),
                    good_qty: FlexDec::Int(qty),
                    scrap_qty: None,
                    completion_date: Some("2026-12-15".into()),
                    storage_location: "WH-MKE".into(),
                    lot_id: Some("FIVE".into()),
                    backflush_remaining: Some(true),
                    close_when_complete: Some(true),
                    serials: Vec::new(),
                },
            )
        };
        let check = |qty: i64, status: WorkOrderStatus| {
            let engine = hydrate_ops_engine(&db, &co, "verify").unwrap();
            let order = engine.work_order(&WorkOrderId::new(id)).unwrap();
            let value = Decimal::from((if reviewed { 12 } else { 10 }) * qty);
            let variance = Decimal::from((if reviewed { 0 } else { 2 }) * qty);
            let wip = Decimal::from((5 - qty) * 12);
            assert_eq!(order.status, status);
            assert_eq!(order.completed_qty, Decimal::from(qty));
            assert_eq!(order.wip_material_cost, Decimal::from(60));
            assert_eq!(order.wip_completed_fg_cost, value);
            assert_eq!(order.variance_posted, variance);
            assert_eq!(order.current_wip_balance(), wip);
            assert_eq!(order.wip_functional_balance, wip);
            assert_eq!(gl_account_net_balance(&db, &co, "1310"), wip);
            assert_eq!(gl_account_net_balance(&db, &co, "1320"), value);
            assert_eq!(gl_account_net_balance(&db, &co, "5110"), variance);
            let master = db.with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, id))
                .unwrap().unwrap().data;
            assert_eq!(master.qty_completed, Decimal::from(qty));
            assert_eq!(master.components[0].qty_issued, Decimal::from(10));
        };
        receive(2).unwrap();
        check(2, WorkOrderStatus::InProgress);
        assert!(receive(4).is_err());
        check(2, WorkOrderStatus::InProgress);
        receive(3).unwrap();
        check(5, WorkOrderStatus::Closed);
    }

    #[test]
    fn complete_work_order_persists_scrap_and_backflush_reconciles_gl_1300() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };

        seed_complete_wo_tenant(
            &db,
            &co,
            &p100,
            "WO-BF-SCRAP",
            vec![WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: PartId::new("COMP-BAR"),
                description: "Alloy Bar".into(),
                qty_required: Decimal::from(10),
                qty_issued: Decimal::ZERO,
                unit: Unit::Ea,
            }],
        );

        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("policy");
        LedgerService::post_movement(
            &db,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                p100.clone(),
                StorageLocation::new("WH-MKE"),
                PartId::new("COMP-BAR"),
                Qty::new(Decimal::from(20), Unit::Ea),
                Decimal::from(5),
                d(2026, 12, 14),
                "PO-SEED-BF",
            ),
        )
        .expect("seed raw stock");

        let out = complete_work_order(
            &db,
            caller,
            "WO-BF-SCRAP",
            CompleteWorkOrderBody {
                company: Some("US01".into()),
                good_qty: FlexDec::Int(4),
                scrap_qty: Some(FlexDec::Int(1)),
                completion_date: Some("2026-12-15".into()),
                storage_location: "MAIN".into(),
                lot_id: None,
                backflush_remaining: Some(true),
                close_when_complete: Some(false),
                serials: Vec::new(),
            },
        )
        .expect("complete with backflush and scrap");

        assert_eq!(
            out.data["backflush_stock_event_ids"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let replayed = hydrate_ops_engine(&db, &co, "verify").expect("hydrate ops");
        let wo = replayed
            .work_order(&WorkOrderId::new("WO-BF-SCRAP"))
            .expect("replayed WO");
        assert_eq!(wo.completed_qty, Decimal::from(4));
        assert_eq!(wo.scrapped_qty, Decimal::from(1));
        assert_eq!(wo.wip_scrapped_cost, Decimal::from(10));
        assert_eq!(wo.reservations[0].issued_qty, Decimal::from(10));

        let master = db
            .with_reader(|c| MasterStore::get::<WorkOrderRecord>(c, "WO-BF-SCRAP"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(master.qty_scrapped, Decimal::from(1));
        assert_eq!(master.components[0].qty_issued, Decimal::from(10));

        let ledger = StockLedger::project(&db, &co).expect("project ledger");
        let raw_key = StockKey::new(
            co.clone(),
            p100,
            StorageLocation::new("WH-MKE"),
            PartId::new("COMP-BAR"),
            StockBucket::Unrestricted,
            None,
            None,
        );
        let raw_pos = ledger.position(&raw_key).expect("raw position");
        assert_eq!(raw_pos.on_hand, Decimal::from(10));
        assert_eq!(raw_pos.total_value(), Decimal::from(50));
        assert_eq!(
            gl_account_net_balance(&db, &co, "1300"),
            raw_pos.total_value()
        );
        assert_eq!(gl_account_net_balance(&db, &co, "5120"), Decimal::from(10));
        assert_eq!(gl_account_net_balance(&db, &co, "1320"), Decimal::from(40));
        assert_eq!(gl_account_net_balance(&db, &co, "1310"), Decimal::ZERO);
    }

    #[test]
    fn complete_work_order_backflush_fails_closed_when_stock_short() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };

        seed_complete_wo_tenant(
            &db,
            &co,
            &p100,
            "WO-BF-SHORT",
            vec![WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: PartId::new("COMP-BAR"),
                description: "Alloy Bar".into(),
                qty_required: Decimal::from(10),
                qty_issued: Decimal::ZERO,
                unit: Unit::Ea,
            }],
        );

        let err = complete_work_order(
            &db,
            caller,
            "WO-BF-SHORT",
            CompleteWorkOrderBody {
                company: Some("US01".into()),
                good_qty: FlexDec::Int(5),
                scrap_qty: None,
                completion_date: Some("2026-12-15".into()),
                storage_location: "MAIN".into(),
                lot_id: None,
                backflush_remaining: Some(true),
                close_when_complete: Some(false),
                serials: Vec::new(),
            },
        )
        .expect_err("backflush without stock must fail closed");
        assert!(matches!(err, crate::service::OpsServiceError::Validation(_)));
        assert_eq!(gl_account_net_balance(&db, &co, "1300"), Decimal::ZERO);
        let replayed = hydrate_ops_engine(&db, &co, "verify").expect("hydrate ops");
        let wo = replayed
            .work_order(&WorkOrderId::new("WO-BF-SHORT"))
            .expect("wo remains released");
        assert_eq!(wo.status, WorkOrderStatus::Released);
        assert_eq!(wo.completed_qty, Decimal::ZERO);
    }
    #[test]
    fn each_finished_unit_goes_on_the_shelf_under_its_own_serial() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };
        seed_complete_wo_tenant(
            &db,
            &co,
            &p100,
            "WO-SODA-1",
            vec![WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: PartId::new("COMP-BAR"),
                description: "Alloy Bar".into(),
                qty_required: Decimal::from(5),
                qty_issued: Decimal::ZERO,
                unit: Unit::Ea,
            }],
        );
        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("policy");
        LedgerService::post_movement(
            &db,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                p100.clone(),
                StorageLocation::new("MAIN"),
                PartId::new("COMP-BAR"),
                Qty::each(5),
                Decimal::from(5),
                d(2026, 12, 14),
                "PO-SEED-SN",
            ),
        )
        .expect("seed raw stock");
        let complete = |serials: &[&str]| {
            complete_work_order(
                &db,
                caller,
                "WO-SODA-1",
                CompleteWorkOrderBody {
                    company: Some("US01".into()),
                    good_qty: FlexDec::Int(3),
                    scrap_qty: None,
                    completion_date: Some("2026-12-15".into()),
                    storage_location: "MAIN".into(),
                    lot_id: None,
                    backflush_remaining: Some(true),
                    close_when_complete: Some(false),
                    serials: serials.iter().map(|serial| serial.to_string()).collect(),
                },
            )
        };

        let postings = || {
            db.query(&EventFilter::default())
                .unwrap()
                .iter()
                .filter(|ev| ev.event_type.starts_with("stock.") || ev.event_type == "journal.posted")
                .count()
        };
        let before = postings();
        assert!(complete(&["SM-1", "SM-1", "SM-2"]).is_err());
        assert!(complete(&["SM-1", "SM-2"]).is_err());
        assert_eq!(postings(), before, "a rejected list moves no stock and posts no journal");

        complete(&["SM-1", "SM-2", "SM-3"]).expect("three units under three serials");
        let ledger = StockLedger::project(&db, &co).expect("project ledger");
        for serial in ["SM-1", "SM-2", "SM-3"] {
            let unit = ledger
                .active_serial_position(&SerialNo::new(serial))
                .expect("each serial is on the shelf");
            assert_eq!(unit.key.part_id, PartId::new("ASM-DRIVE"));
            assert_eq!(unit.on_hand, Decimal::ONE);
        }
        assert_eq!(gl_account_net_balance(&db, &co, "1320"), Decimal::from(30));

        let again = complete_work_order(
            &db,
            caller,
            "WO-SODA-1",
            CompleteWorkOrderBody {
                company: Some("US01".into()),
                good_qty: FlexDec::Int(1),
                scrap_qty: None,
                completion_date: Some("2026-12-16".into()),
                storage_location: "MAIN".into(),
                lot_id: None,
                backflush_remaining: Some(true),
                close_when_complete: Some(false),
                serials: vec!["SM-2".into()],
            },
        );
        assert!(again.unwrap_err().to_string().contains("SM-2 is already in stock"));
    }
}
