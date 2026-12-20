//! Quoted-vs-Actual Job Costing Sheet aggregation over live [`WorkOrder`] and [`EventStore`] state.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    accounts, Currency, ErpError, ErpResult, EventFilter, EventId, EventStore, JournalEntry, PartId,
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::work_order::{
    OutsideProcessRecord, RemnantReturnRecord, ReplacementMaterialRequirement, ScrapRemakeRecord,
    WorkOrder, WorkOrderId,
};

/// Per-component actual material consumption & remnant return credit line on a [`JobCostingSheet`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobMaterialCostLine {
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_issued_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_material_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remnant_returned_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remnant_credit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_material_cost: Decimal,
}

/// Optional structured quoted-cost baseline per cost element for computing element-level
/// quoted-vs-actual variances on a [`JobCostingSheet`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedCostBreakdown {
    #[serde(default, with = "rust_decimal::serde::str")]
    pub material: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub labor: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub machine_overhead: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub outside_process: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub scrap: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub tooling: Decimal,
}

impl QuotedCostBreakdown {
    pub fn total(&self) -> Decimal {
        self.material
            .saturating_add(self.labor)
            .saturating_add(self.machine_overhead)
            .saturating_add(self.outside_process)
            .saturating_add(self.scrap)
            .saturating_add(self.tooling)
    }
}

/// Quoted-vs-actual cost variances (`actual - quoted`; positive = unfavorable cost overrun,
/// negative = favorable savings) broken down by cost element.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobCostElementVariances {
    #[serde(default, with = "rust_decimal::serde::str")]
    pub material: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub labor: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub outside_process: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub scrap: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub tooling: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total: Decimal,
}

/// Complete Quoted-vs-Actual Job Costing Sheet for a manufacturing [`WorkOrder`],
/// aggregating Quoted Revenue vs. multi-component Actual Material (net of remnants),
/// Actual Setup Labor, Actual Run Labor, Machine Overhead, Outside Processing (`5020`/`1315`),
/// and Scrap (`5120`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobCostingSheet {
    pub work_order_id: WorkOrderId,
    pub part_id: PartId,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub completed_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrapped_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_remake: Decimal,
    /// Quantity denominator used for `actual_unit_cost` (`completed_qty` if > 0, else `planned_qty`).
    #[serde(with = "rust_decimal::serde::str")]
    pub good_units_basis: Decimal,

    // Quoted / Planned baseline
    #[serde(with = "rust_decimal::serde::str")]
    pub quoted_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub quoted_cost_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub quoted_gross_margin: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub quoted_gross_margin_pct: Option<Decimal>,

    // Actual Material (multi-component + remnants)
    pub material_lines: Vec<JobMaterialCostLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_material_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remnant_credit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_material_cost: Decimal,

    // Actual Labor & Machine Overhead (Setup vs Run explicitly separated)
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_machine_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_shop_hours: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_setup_labor_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_run_labor_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_total_labor_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_machine_overhead_cost: Decimal,

    // Outside Processing (5020 / 1315) & Scrap (5120)
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_processing_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_at_subcontractor_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_cost: Decimal,

    // Totals, Unit Cost, Margin & Effective Shop Rate
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_total_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_gross_margin: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub actual_gross_margin_pct: Option<Decimal>,
    /// Value-added revenue per shop hour:
    /// `(quoted_revenue - actual_material_cost - outside_processing_cost) / total_shop_hours`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub effective_shop_rate_per_hr: Option<Decimal>,

    #[serde(default)]
    pub replacement_requirements: Vec<ReplacementMaterialRequirement>,

    // Additive CNC job-costing metrics (backward-compatible #[serde(default)] fields)
    /// Direct tooling / carbide insert / fixture cost posted to GL `6410` or `wo.tooling_charged`.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub tooling_cost: Decimal,
    /// Lights-out / unattended spindle hours (`(actual_machine_minutes - actual_labor_minutes).max(0) / 60`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub unattended_spindle_hours: Decimal,
    /// Total confirmed setup hours (`actual_setup_minutes / 60`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub setup_hours: Decimal,
    /// Total confirmed run hours (`actual_run_minutes / 60`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub run_hours: Decimal,
    /// Quoted-vs-actual variances across material, labor, outside processing, scrap, and tooling.
    #[serde(default)]
    pub element_variances: JobCostElementVariances,
}

#[derive(Debug, Deserialize)]
struct KittedEventView {
    work_order_id: WorkOrderId,
    issued_lines: Vec<KittedLineView>,
}

#[derive(Debug, Deserialize)]
struct KittedLineView {
    part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    line_cost: Decimal,
}

#[derive(Debug, Deserialize)]
struct RemnantReturnedEventView {
    record: RemnantReturnRecord,
}

#[derive(Debug, Deserialize)]
struct OutsideProcessEventView {
    record: OutsideProcessRecord,
}

#[derive(Debug, Deserialize)]
struct ScrappedWithRemakeEventView {
    record: ScrapRemakeRecord,
}

#[derive(Debug, Deserialize)]
struct QuoteLinkedEventView {
    work_order_id: WorkOrderId,
    #[serde(with = "rust_decimal::serde::str")]
    quoted_revenue: Decimal,
    #[serde(
        default,
        with = "rust_decimal::serde::str_option"
    )]
    quoted_cost_total: Option<Decimal>,
    #[serde(default)]
    quoted_breakdown: Option<QuotedCostBreakdown>,
}

#[derive(Debug, Deserialize)]
struct ToolingChargedEventView {
    work_order_id: WorkOrderId,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
}

#[derive(Debug, Deserialize)]
struct RemnantCutEventView {
    part_id: PartId,
    order_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    total_consumed_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    cut_value: Decimal,
}

#[derive(Debug, Deserialize)]
struct LedgerRemnantReturnedEventView {
    part_id: PartId,
    order_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    returned_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    credit_value: Decimal,
}

#[derive(Debug, Deserialize)]
struct StockLayerDeltaView {
    #[serde(with = "rust_decimal::serde::str")]
    value_delta: Decimal,
}

#[derive(Debug, Deserialize)]
struct StockMovementEventView {
    part_id: PartId,
    #[serde(default)]
    order_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    base_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_value: Decimal,
    #[serde(default)]
    layer_deltas: Vec<StockLayerDeltaView>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    service_fee_total: Option<Decimal>,
}

fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
}

fn parse_decimal_value(v: Option<&serde_json::Value>) -> Option<Decimal> {
    match v? {
        serde_json::Value::String(s) => s.trim().parse::<Decimal>().ok(),
        serde_json::Value::Number(n) => n.to_string().parse::<Decimal>().ok(),
        _ => None,
    }
}

fn compute_margin_pct(revenue: Decimal, cost: Decimal) -> Option<Decimal> {
    if revenue <= Decimal::ZERO {
        return None;
    }
    let margin = revenue.checked_sub(cost)?;
    margin
        .checked_div(revenue)
        .and_then(|r| r.checked_mul(Decimal::from(100)))
        .map(|p| p.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven))
}

/// Aggregates a complete Quoted-vs-Actual [`JobCostingSheet`] directly from a [`WorkOrder`]
/// and all its persisted events in `store`.
pub fn compute_job_costing_sheet(
    wo: &WorkOrder,
    store: &dyn EventStore,
) -> ErpResult<JobCostingSheet> {
    compute_job_costing_sheet_with_quote(wo, store, None, None)
}

/// Variant of [`compute_job_costing_sheet`] allowing an explicit quoted revenue / quoted cost
/// override when computing margins before or independently of a `wo.quote_linked` event.
pub fn compute_job_costing_sheet_with_quote(
    wo: &WorkOrder,
    store: &dyn EventStore,
    quoted_revenue_override: Option<Decimal>,
    quoted_cost_override: Option<Decimal>,
) -> ErpResult<JobCostingSheet> {
    compute_job_costing_sheet_with_breakdown(
        wo,
        store,
        quoted_revenue_override,
        quoted_cost_override,
        None,
    )
}

/// Full variant of [`compute_job_costing_sheet`] accepting an optional element-level
/// [`QuotedCostBreakdown`] for granular quoted-vs-actual variance analysis.
pub fn compute_job_costing_sheet_with_breakdown(
    wo: &WorkOrder,
    store: &dyn EventStore,
    quoted_revenue_override: Option<Decimal>,
    quoted_cost_override: Option<Decimal>,
    quoted_breakdown_override: Option<&QuotedCostBreakdown>,
) -> ErpResult<JobCostingSheet> {
    let events = store.query(&EventFilter {
        company: Some(wo.company.clone()),
        aggregate_type: Some("wo".into()),
        aggregate_id: Some(wo.id.0.clone()),
        ..Default::default()
    })?;

    let mut mat_map: BTreeMap<PartId, (Decimal, Decimal, Decimal, Decimal)> = BTreeMap::new();
    let mut kitted_event_count: usize = 0;
    let mut wo_outside_event_count: usize = 0;
    let mut remnant_credit_cost = Decimal::ZERO;
    let mut outside_processing_cost = Decimal::ZERO;
    let mut wip_at_subcontractor = Decimal::ZERO;
    let mut qty_remake = Decimal::ZERO;
    let mut replacement_requirements: Vec<ReplacementMaterialRequirement> = Vec::new();
    let mut event_quoted_revenue = Decimal::ZERO;
    let mut event_quoted_cost: Option<Decimal> = None;
    let mut event_quoted_breakdown: Option<QuotedCostBreakdown> = None;
    let mut tooling_cost = Decimal::ZERO;

    for ev in &events {
        if ev.company != wo.company || ev.aggregate_id != wo.id.as_str() {
            continue;
        }
        match ev.event_type.as_str() {
            "wo.kitted" => {
                if let Ok(p) = serde_json::from_value::<KittedEventView>(ev.payload.clone())
                    && p.work_order_id == wo.id
                {
                    kitted_event_count += 1;
                    for line in p.issued_lines {
                        let entry = mat_map.entry(line.part_id).or_insert((
                            Decimal::ZERO,
                            Decimal::ZERO,
                            Decimal::ZERO,
                            Decimal::ZERO,
                        ));
                        entry.0 = entry.0.saturating_add(line.qty);
                        entry.1 = entry.1.saturating_add(line.line_cost);
                    }
                }
            }
            "wo.remnant_returned" => {
                if let Ok(p) = serde_json::from_value::<RemnantReturnedEventView>(ev.payload.clone())
                    && p.record.work_order_id == wo.id
                {
                    let entry = mat_map.entry(p.record.part_id).or_insert((
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                    ));
                    entry.2 = entry.2.saturating_add(p.record.returned_qty.value);
                    entry.3 = entry.3.saturating_add(p.record.credit_value);
                    remnant_credit_cost = remnant_credit_cost.saturating_add(p.record.credit_value);
                }
            }
            "wo.outside_process_sent" => {
                if let Ok(p) = serde_json::from_value::<OutsideProcessEventView>(ev.payload.clone())
                    && p.record.work_order_id == wo.id
                {
                    wo_outside_event_count += 1;
                    wip_at_subcontractor = wip_at_subcontractor
                        .saturating_add(p.record.wip_transferred_to_subcontractor);
                }
            }
            "wo.outside_process_received" => {
                if let Ok(p) = serde_json::from_value::<OutsideProcessEventView>(ev.payload.clone())
                    && p.record.work_order_id == wo.id
                {
                    wo_outside_event_count += 1;
                    wip_at_subcontractor = wip_at_subcontractor
                        .saturating_sub(p.record.wip_returned_from_subcontractor)
                        .max(Decimal::ZERO);
                    outside_processing_cost =
                        outside_processing_cost.saturating_add(p.record.outside_service_cost);
                }
            }
            "wo.scrapped_with_remake" => {
                if let Ok(p) =
                    serde_json::from_value::<ScrappedWithRemakeEventView>(ev.payload.clone())
                    && p.record.work_order_id == wo.id
                {
                    qty_remake = qty_remake.saturating_add(p.record.qty_remake_added);
                    replacement_requirements.extend(p.record.replacement_requirements);
                }
            }
            "wo.quote_linked" => {
                if let Ok(p) = serde_json::from_value::<QuoteLinkedEventView>(ev.payload.clone())
                    && p.work_order_id == wo.id
                {
                    event_quoted_revenue = p.quoted_revenue;
                    event_quoted_cost = p.quoted_cost_total;
                    event_quoted_breakdown = p.quoted_breakdown;
                }
            }
            "wo.tooling_charged" => {
                if let Ok(p) = serde_json::from_value::<ToolingChargedEventView>(ev.payload.clone())
                    && p.work_order_id == wo.id
                {
                    tooling_cost = tooling_cost.saturating_add(p.amount);
                }
            }
            _ => {}
        }
    }

    // Bridge bar-stock remnant cuts & returns (`aggregate_type = "remnant"`, matched by `order_id`).
    let mut bridged_material_events: usize = 0;
    let remnant_events = store.query(&EventFilter {
        company: Some(wo.company.clone()),
        aggregate_type: Some("remnant".into()),
        ..Default::default()
    })?;
    for ev in &remnant_events {
        if ev.company != wo.company {
            continue;
        }
        match ev.event_type.as_str() {
            "stock.remnant_cut" => {
                if let Ok(p) = serde_json::from_value::<RemnantCutEventView>(ev.payload.clone())
                    && p.order_id == wo.id.as_str()
                {
                    bridged_material_events += 1;
                    let entry = mat_map.entry(p.part_id).or_insert((
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                    ));
                    entry.0 = entry.0.saturating_add(p.total_consumed_in);
                    entry.1 = entry.1.saturating_add(p.cut_value);
                }
            }
            "stock.remnant_returned" => {
                if let Ok(p) =
                    serde_json::from_value::<LedgerRemnantReturnedEventView>(ev.payload.clone())
                    && p.order_id == wo.id.as_str()
                {
                    bridged_material_events += 1;
                    let entry = mat_map.entry(p.part_id).or_insert((
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                    ));
                    entry.2 = entry.2.saturating_add(p.returned_length_in);
                    entry.3 = entry.3.saturating_add(p.credit_value);
                    remnant_credit_cost = remnant_credit_cost.saturating_add(p.credit_value);
                }
            }
            _ => {}
        }
    }

    // Bridge ledger stock movements (`stock.subcontract_issued` / `stock.subcontract_shipped` /
    // `stock.subcontract_received`, plus `stock.issued` 261 when `wo.kitted` wasn't used).
    let stock_events = store.query(&EventFilter {
        company: Some(wo.company.clone()),
        aggregate_type: Some("stock".into()),
        ..Default::default()
    })?;
    let reversed_stock_ids: BTreeSet<EventId> =
        stock_events.iter().filter_map(|e| e.reverses).collect();
    for ev in &stock_events {
        if ev.company != wo.company || reversed_stock_ids.contains(&ev.id) || ev.reverses.is_some() {
            continue;
        }
        match ev.event_type.as_str() {
            "stock.issued" if kitted_event_count == 0 && wo.wip_material_cost.is_zero() => {
                if let Ok(p) = serde_json::from_value::<StockMovementEventView>(ev.payload.clone())
                    && p.order_id.as_deref() == Some(wo.id.as_str())
                {
                    bridged_material_events += 1;
                    let entry = mat_map.entry(p.part_id).or_insert((
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                        Decimal::ZERO,
                    ));
                    entry.0 = entry.0.saturating_add(p.base_qty);
                    entry.1 = entry.1.saturating_add(p.total_value);
                }
            }
            "stock.subcontract_issued" | "stock.subcontract_shipped"
                if wo_outside_event_count == 0 =>
            {
                if let Ok(p) = serde_json::from_value::<StockMovementEventView>(ev.payload.clone())
                    && p.order_id.as_deref() == Some(wo.id.as_str())
                {
                    wip_at_subcontractor = wip_at_subcontractor.saturating_add(p.total_value);
                }
            }
            "stock.subcontract_received" if wo_outside_event_count == 0 => {
                if let Ok(p) = serde_json::from_value::<StockMovementEventView>(ev.payload.clone())
                    && p.order_id.as_deref() == Some(wo.id.as_str())
                {
                    let wip_returned: Decimal = p
                        .layer_deltas
                        .iter()
                        .filter(|d| d.value_delta < Decimal::ZERO)
                        .fold(Decimal::ZERO, |acc, d| acc.saturating_add(d.value_delta.abs()));
                    let dest_val: Decimal = p
                        .layer_deltas
                        .iter()
                        .filter(|d| d.value_delta > Decimal::ZERO)
                        .fold(Decimal::ZERO, |acc, d| acc.saturating_add(d.value_delta));
                    let service_fee = p.service_fee_total.unwrap_or_else(|| {
                        let base = if dest_val > Decimal::ZERO {
                            dest_val
                        } else {
                            p.total_value
                        };
                        base.saturating_sub(wip_returned).max(Decimal::ZERO)
                    });
                    wip_at_subcontractor = wip_at_subcontractor
                        .saturating_sub(wip_returned)
                        .max(Decimal::ZERO);
                    outside_processing_cost = outside_processing_cost.saturating_add(service_fee);
                }
            }
            _ => {}
        }
    }

    // Bridge non-stock PO WIP receipts (`procure.non_stock_received`) linked to this work order.
    let non_stock_events = store.query(&EventFilter {
        company: Some(wo.company.clone()),
        event_type: Some("procure.non_stock_received".into()),
        ..Default::default()
    })?;
    let reversed_ns_ids: BTreeSet<EventId> =
        non_stock_events.iter().filter_map(|e| e.reverses).collect();
    for ev in &non_stock_events {
        if ev.company != wo.company || reversed_ns_ids.contains(&ev.id) || ev.reverses.is_some() {
            continue;
        }
        let linked_wo = ev
            .payload
            .get("work_order_id")
            .or_else(|| ev.payload.get("linked_wo_id"))
            .and_then(|v| v.as_str())
            .map(str::trim);
        if linked_wo != Some(wo.id.as_str()) {
            continue;
        }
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
        if let Some(amt) = parse_decimal_value(
            ev.payload
                .get("functional_amount")
                .or_else(|| ev.payload.get("amount"))
                .or_else(|| ev.payload.get("total_cost")),
        ) && amt > Decimal::ZERO
        {
            outside_processing_cost = outside_processing_cost.saturating_add(amt);
        }
    }

    // Bridge GL 6410 (tooling / carbide inserts) journal postings referencing this work order.
    let journal_events = store.query(&EventFilter {
        company: Some(wo.company.clone()),
        aggregate_type: Some("journal".into()),
        ..Default::default()
    })?;
    for ev in &journal_events {
        if ev.company != wo.company
            || !matches!(ev.event_type.as_str(), "journal.posted" | "journal.reversed")
        {
            continue;
        }
        if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload.clone()) {
            let ref_matches = je.reference == wo.id.as_str();
            for line in &je.lines {
                if line.account.as_str() == "6410"
                    && (ref_matches || line.memo.contains(wo.id.as_str()))
                {
                    tooling_cost = tooling_cost
                        .saturating_add(line.debit)
                        .saturating_sub(line.credit);
                }
            }
        }
    }
    tooling_cost = round_ccy(tooling_cost.max(Decimal::ZERO), wo.currency);

    // Build per-component material lines (combine wo.kitted + bridged remnant/stock events;
    // fallback cleanly to WorkOrder reservations if neither event stream had issues).
    let (material_lines, gross_material_cost, actual_material_cost) = if kitted_event_count > 0
        || bridged_material_events > 0
    {
        let mut lines = Vec::with_capacity(mat_map.len());
        let mut gross_total = Decimal::ZERO;
        let mut net_total = Decimal::ZERO;
        for (part_id, (issued_qty, issued_cost, rem_qty, rem_cost)) in mat_map {
            let net = issued_cost.saturating_sub(rem_cost);
            gross_total = gross_total.saturating_add(issued_cost);
            net_total = net_total.saturating_add(net);
            lines.push(JobMaterialCostLine {
                part_id,
                gross_issued_qty: issued_qty,
                gross_material_cost: round_ccy(issued_cost, wo.currency),
                remnant_returned_qty: rem_qty,
                remnant_credit_cost: round_ccy(rem_cost, wo.currency),
                net_material_cost: round_ccy(net, wo.currency),
            });
        }
        (
            lines,
            round_ccy(gross_total, wo.currency),
            round_ccy(net_total, wo.currency),
        )
    } else {
        let mut lines = Vec::new();
        for r in &wo.reservations {
            if r.issued_qty > Decimal::ZERO {
                let issued_cost = round_ccy(r.issued_qty.saturating_mul(r.unit_standard_cost), wo.currency);
                let rem_entry = mat_map.get(&r.part_id);
                let rem_qty = rem_entry.map(|e| e.2).unwrap_or(Decimal::ZERO);
                let rem_cost = rem_entry.map(|e| e.3).unwrap_or(Decimal::ZERO);
                let net = issued_cost.saturating_sub(rem_cost);
                lines.push(JobMaterialCostLine {
                    part_id: r.part_id.clone(),
                    gross_issued_qty: r.issued_qty,
                    gross_material_cost: issued_cost,
                    remnant_returned_qty: rem_qty,
                    remnant_credit_cost: round_ccy(rem_cost, wo.currency),
                    net_material_cost: round_ccy(net, wo.currency),
                });
            }
        }
        let actual = round_ccy(wo.wip_material_cost, wo.currency);
        let gross = round_ccy(actual.saturating_add(remnant_credit_cost), wo.currency);
        (lines, gross, actual)
    };

    // Aggregate Setup vs. Run labor minutes & split actual labor cost cleanly without rounding drift.
    let mut actual_setup_minutes = Decimal::ZERO;
    let mut actual_run_minutes = Decimal::ZERO;
    let mut actual_labor_minutes = Decimal::ZERO;
    let mut actual_machine_minutes = Decimal::ZERO;
    let mut actual_setup_labor_cost = Decimal::ZERO;
    let mut actual_run_labor_cost = Decimal::ZERO;
    let mut actual_total_labor_cost = Decimal::ZERO;
    let mut actual_machine_overhead_cost = Decimal::ZERO;

    for c in &wo.confirmations {
        actual_setup_minutes = actual_setup_minutes.saturating_add(c.actual_setup_minutes);
        actual_run_minutes = actual_run_minutes.saturating_add(c.actual_run_minutes);
        actual_labor_minutes = actual_labor_minutes.saturating_add(c.actual_labor_minutes);
        actual_machine_minutes = actual_machine_minutes.saturating_add(c.actual_machine_minutes);
        actual_total_labor_cost = actual_total_labor_cost.saturating_add(c.labor_cost);
        actual_machine_overhead_cost = actual_machine_overhead_cost.saturating_add(c.machine_cost);

        if c.labor_cost > Decimal::ZERO {
            let phase_total = c.actual_setup_minutes.saturating_add(c.actual_run_minutes);
            let setup_share = if phase_total > Decimal::ZERO {
                round_ccy(
                    c.labor_cost.saturating_mul(c.actual_setup_minutes) / phase_total,
                    wo.currency,
                )
            } else {
                Decimal::ZERO
            };
            let run_share = c.labor_cost.saturating_sub(setup_share);
            actual_setup_labor_cost = actual_setup_labor_cost.saturating_add(setup_share);
            actual_run_labor_cost = actual_run_labor_cost.saturating_add(run_share);
        }
    }

    // Fallback if WorkOrder has WIP labor/machine balances populated directly without confirmation rows.
    if wo.confirmations.is_empty() {
        actual_total_labor_cost = wo.wip_labor_cost;
        actual_run_labor_cost = wo.wip_labor_cost;
        actual_machine_overhead_cost = wo.wip_machine_cost;
    }

    actual_setup_labor_cost = round_ccy(actual_setup_labor_cost, wo.currency);
    actual_run_labor_cost = round_ccy(actual_run_labor_cost, wo.currency);
    actual_total_labor_cost = round_ccy(actual_total_labor_cost, wo.currency);
    actual_machine_overhead_cost = round_ccy(actual_machine_overhead_cost, wo.currency);
    outside_processing_cost = round_ccy(outside_processing_cost, wo.currency);
    wip_at_subcontractor = round_ccy(wip_at_subcontractor, wo.currency);
    let scrap_cost = round_ccy(wo.wip_scrapped_cost, wo.currency);

    // Total actual job cost: net material + direct labor (setup + run) + machine overhead + outside processing + tooling.
    // Note: `scrap_cost` (5120) is a WIP reclassification of scrapped parts' accrued material/conversion cost
    // already included in consumed material + labor + machine, so it is reported separately without double-counting.
    let direct_plus_outside = actual_material_cost
        .checked_add(actual_total_labor_cost)
        .and_then(|v| v.checked_add(actual_machine_overhead_cost))
        .and_then(|v| v.checked_add(outside_processing_cost))
        .and_then(|v| v.checked_add(tooling_cost))
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "job costing sheet actual_total_cost overflow on work order '{}'",
                wo.id
            ))
        })?;
    let actual_total_cost = if direct_plus_outside.is_zero() && scrap_cost > Decimal::ZERO {
        scrap_cost
    } else {
        round_ccy(direct_plus_outside, wo.currency)
    };

    let good_units_basis = if wo.completed_qty > Decimal::ZERO {
        wo.completed_qty
    } else {
        wo.planned_qty.value
    };
    let actual_unit_cost = if good_units_basis > Decimal::ZERO {
        (actual_total_cost / good_units_basis)
            .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
            .normalize()
    } else {
        Decimal::ZERO
    };

    let quoted_revenue = round_ccy(
        quoted_revenue_override.unwrap_or(event_quoted_revenue),
        wo.currency,
    );
    let quoted_cost_total = round_ccy(
        quoted_cost_override
            .or(event_quoted_cost)
            .unwrap_or_else(|| wo.planned_qty.value.saturating_mul(wo.standard_unit_cost)),
        wo.currency,
    );
    let quoted_gross_margin = round_ccy(quoted_revenue.saturating_sub(quoted_cost_total), wo.currency);
    let quoted_gross_margin_pct = compute_margin_pct(quoted_revenue, quoted_cost_total);

    let actual_gross_margin = round_ccy(quoted_revenue.saturating_sub(actual_total_cost), wo.currency);
    let actual_gross_margin_pct = compute_margin_pct(quoted_revenue, actual_total_cost);

    let shop_minutes = actual_labor_minutes.max(actual_machine_minutes);
    let total_shop_hours = if shop_minutes > Decimal::ZERO {
        (shop_minutes / Decimal::from(60))
            .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
            .normalize()
    } else {
        Decimal::ZERO
    };
    let setup_hours = if actual_setup_minutes > Decimal::ZERO {
        (actual_setup_minutes / Decimal::from(60))
            .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
            .normalize()
    } else {
        Decimal::ZERO
    };
    let run_hours = if actual_run_minutes > Decimal::ZERO {
        (actual_run_minutes / Decimal::from(60))
            .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
            .normalize()
    } else {
        Decimal::ZERO
    };
    let unattended_spindle_minutes = actual_machine_minutes
        .saturating_sub(actual_labor_minutes)
        .max(Decimal::ZERO);
    let unattended_spindle_hours = if unattended_spindle_minutes > Decimal::ZERO {
        (unattended_spindle_minutes / Decimal::from(60))
            .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
            .normalize()
    } else {
        Decimal::ZERO
    };

    let breakdown = quoted_breakdown_override
        .cloned()
        .or(event_quoted_breakdown)
        .unwrap_or_else(|| {
            let planned_mat = wo
                .reservations
                .iter()
                .fold(Decimal::ZERO, |acc, r| acc.saturating_add(r.planned_cost()));
            let planned_mat_rounded = round_ccy(planned_mat, wo.currency);
            let remaining = quoted_cost_total
                .saturating_sub(planned_mat_rounded)
                .max(Decimal::ZERO);
            QuotedCostBreakdown {
                material: planned_mat_rounded,
                labor: remaining,
                machine_overhead: Decimal::ZERO,
                outside_process: Decimal::ZERO,
                scrap: Decimal::ZERO,
                tooling: Decimal::ZERO,
            }
        });

    let actual_labor_and_oh = actual_total_labor_cost.saturating_add(actual_machine_overhead_cost);
    let quoted_labor_and_oh = breakdown.labor.saturating_add(breakdown.machine_overhead);
    let element_variances = JobCostElementVariances {
        material: round_ccy(
            actual_material_cost.saturating_sub(breakdown.material),
            wo.currency,
        ),
        labor: round_ccy(
            actual_labor_and_oh.saturating_sub(quoted_labor_and_oh),
            wo.currency,
        ),
        outside_process: round_ccy(
            outside_processing_cost.saturating_sub(breakdown.outside_process),
            wo.currency,
        ),
        scrap: round_ccy(scrap_cost.saturating_sub(breakdown.scrap), wo.currency),
        tooling: round_ccy(tooling_cost.saturating_sub(breakdown.tooling), wo.currency),
        total: round_ccy(
            actual_total_cost.saturating_sub(quoted_cost_total),
            wo.currency,
        ),
    };

    let effective_shop_rate_per_hr = if quoted_revenue > Decimal::ZERO && total_shop_hours > Decimal::ZERO {
        let value_added = quoted_revenue
            .saturating_sub(actual_material_cost)
            .saturating_sub(outside_processing_cost);
        Some(
            (value_added / total_shop_hours)
                .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
        )
    } else {
        None
    };

    Ok(JobCostingSheet {
        work_order_id: wo.id.clone(),
        part_id: wo.part_id.clone(),
        currency: wo.currency,
        planned_qty: wo.planned_qty.value,
        completed_qty: wo.completed_qty,
        scrapped_qty: wo.scrapped_qty,
        qty_remake,
        good_units_basis,
        quoted_revenue,
        quoted_cost_total,
        quoted_gross_margin,
        quoted_gross_margin_pct,
        material_lines,
        gross_material_cost,
        remnant_credit_cost: round_ccy(remnant_credit_cost, wo.currency),
        actual_material_cost,
        actual_setup_minutes,
        actual_run_minutes,
        actual_labor_minutes,
        actual_machine_minutes,
        total_shop_hours,
        actual_setup_labor_cost,
        actual_run_labor_cost,
        actual_total_labor_cost,
        actual_machine_overhead_cost,
        outside_processing_cost,
        wip_at_subcontractor_balance: wip_at_subcontractor,
        scrap_cost,
        actual_total_cost,
        actual_unit_cost,
        actual_gross_margin,
        actual_gross_margin_pct,
        effective_shop_rate_per_hr,
        replacement_requirements,
        tooling_cost,
        unattended_spindle_hours,
        setup_hours,
        run_hours,
        element_variances,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CreateWorkOrderInput, OperationConfirmationInput, OpsEngine, Routing, RoutingId,
        RoutingOperation, WorkCenter, WorkCenterExtensions, WorkCenterId, WorkCenterKind,
        WorkOrderStatus,
    };
    use bomcad_erp_core::{
        Actor, BusinessCalendar, CompanyCode, EventEnvelope, FiscalPeriod, InMemoryEventStore,
        JournalLine, PlantId, Qty, Revision, Unit,
    };
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().unwrap()
    }

    #[test]
    fn costing_sheet_bridges_remnant_cut_subcontract_tooling_and_unattended_spindle() {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("owen");
        let co = CompanyCode::new("US01");
        let pl = PlantId::new("P-US01");

        let mut engine = OpsEngine::new("test");
        engine
            .register_work_center(WorkCenter::new(
                WorkCenterId::new("VF-2SS"),
                pl.clone(),
                "Haas VF-2SS",
                WorkCenterKind::Cnc,
                480,
                dec("50.00"),
                dec("80.00"),
                BusinessCalendar::standard_mon_fri("US-STD"),
            ))
            .unwrap();
        engine
            .register_work_center_extensions(
                "VF-2SS",
                WorkCenterExtensions::new()
                    .with_alternate_wc("VF-3")
                    .with_machine_count(2)
                    .with_shifts_per_day(2)
                    .with_setup_rate_per_hr(dec("90.00")),
            )
            .unwrap();
        assert_eq!(
            engine
                .work_center_extensions("VF-2SS")
                .unwrap()
                .effective_daily_capacity_minutes(480),
            1920
        );

        engine
            .register_routing(Routing {
                id: RoutingId::new("RTG-BRKT"),
                plant: pl.clone(),
                part_id: PartId::new("BRKT-7075"),
                revision: Revision::new("A"),
                operations: vec![RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("VF-2SS"),
                    description: "3-Axis CNC Mill".into(),
                    setup_minutes: dec("60"),
                    run_minutes_per_unit: dec("18"),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                }],
            })
            .unwrap();

        let wo_id = WorkOrderId::new("WO-OWEN-42");
        engine
            .create_work_order(
                &store,
                &admin,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: co.clone(),
                    plant: pl.clone(),
                    part_id: PartId::new("BRKT-7075"),
                    revision: Revision::new("A"),
                    planned_qty: Qty::new(dec("10"), Unit::Ea),
                    routing_id: RoutingId::new("RTG-BRKT"),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(dec("120.00")),
                    planned_start: d(2026, 4, 1),
                    planned_due: d(2026, 4, 10),
                    git_commit: None,
                    reservations: vec![],
                },
            )
            .unwrap();
        engine
            .release_work_order(&store, &admin, &wo_id, d(2026, 4, 1))
            .unwrap();

        // Reschedule WO and verify event + replay.
        let resched = engine
            .reschedule_work_order(
                &store,
                &admin,
                &wo_id,
                d(2026, 4, 2),
                d(2026, 4, 12),
                "Customer expedite buffer",
            )
            .unwrap();
        assert_eq!(resched.order.planned_due, d(2026, 4, 12));

        // Place ECO Stop-Work Hold and verify confirmation is blocked until released.
        engine
            .place_eco_hold(
                &store,
                &admin,
                &wo_id,
                "ECO-2026-019",
                "Pocket depth changed -0.5mm",
                d(2026, 4, 2),
                true,
            )
            .unwrap();
        assert!(
            engine
                .confirm_operation(
                    &store,
                    &admin,
                    &wo_id,
                    OperationConfirmationInput {
                        seq: 10,
                        actual_setup_minutes: dec("60"),
                        actual_run_minutes: dec("60"),
                        actual_labor_minutes: dec("60"),
                        actual_machine_minutes: dec("60"),
                        good_qty: dec("4"),
                        scrap_qty: Decimal::ZERO,
                        scrap_reason: None,
                        scrap_category: None,
                        scrap_reason_code: None,
                        confirmed_at: d(2026, 4, 3),
                    },
                )
                .is_err()
        );
        engine
            .release_eco_hold(&store, &admin, &wo_id, d(2026, 4, 3))
            .unwrap();

        // Confirm Op 10 (final op) in 2 partial batches (4 + 6 = 10 cumulative completed_qty):
        // Batch 1: 60m setup (@ $90/hr = $90) + 30m attended run (@ $50/hr = $25) = $115 labor,
        //          150m spindle (60m unattended!) @ $80/hr = $200 machine overhead.
        let c1 = engine
            .confirm_operation(
                &store,
                &admin,
                &wo_id,
                OperationConfirmationInput {
                    seq: 10,
                    actual_setup_minutes: dec("60"),
                    actual_run_minutes: dec("150"),
                    actual_labor_minutes: dec("90"),
                    actual_machine_minutes: dec("150"),
                    good_qty: dec("4"),
                    scrap_qty: Decimal::ZERO,
                    scrap_reason: None,
                    scrap_category: None,
                    scrap_reason_code: None,
                    confirmed_at: d(2026, 4, 4),
                },
            )
            .unwrap();
        assert_eq!(c1.order.completed_qty, dec("4"));
        assert_eq!(c1.order.wip_labor_cost, dec("115.00"));
        assert_eq!(c1.order.wip_machine_cost, dec("200.00"));

        let c2 = engine
            .confirm_operation(
                &store,
                &admin,
                &wo_id,
                OperationConfirmationInput {
                    seq: 10,
                    actual_setup_minutes: Decimal::ZERO,
                    actual_run_minutes: dec("90"),
                    actual_labor_minutes: dec("30"),
                    actual_machine_minutes: dec("90"),
                    good_qty: dec("6"),
                    scrap_qty: Decimal::ZERO,
                    scrap_reason: None,
                    scrap_category: None,
                    scrap_reason_code: None,
                    confirmed_at: d(2026, 4, 5),
                },
            )
            .unwrap();
        assert_eq!(c2.order.completed_qty, dec("10"));

        // Inject stock.remnant_cut (NO wo.kitted!), stock.subcontract_issued/received (NO wo.outside_process_*!),
        // and GL 6410 carbide tooling journal directly into EventStore.
        let rem_cut_ev = EventEnvelope::new(
            co.clone(),
            Some(pl.clone()),
            "owen",
            "test",
            "remnant",
            "REM-7075-01",
            "stock.remnant_cut",
            serde_json::json!({
                "remnant_id": "REM-7075-01",
                "part_id": "BAR-7075-3IN",
                "order_id": "WO-OWEN-42",
                "total_consumed_in": "45.0",
                "cut_value": "225.00"
            }),
        );
        let sub_ship_ev = EventEnvelope::new(
            co.clone(),
            Some(pl.clone()),
            "owen",
            "test",
            "stock",
            "SUB-541",
            "stock.subcontract_issued",
            serde_json::json!({
                "part_id": "BRKT-7075",
                "order_id": "WO-OWEN-42",
                "base_qty": "10",
                "total_value": "500.00",
                "layer_deltas": [{"value_delta": "500.00"}]
            }),
        );
        let sub_recv_ev = EventEnvelope::new(
            co.clone(),
            Some(pl.clone()),
            "owen",
            "test",
            "stock",
            "SUB-101",
            "stock.subcontract_received",
            serde_json::json!({
                "part_id": "BRKT-7075",
                "order_id": "WO-OWEN-42",
                "base_qty": "10",
                "total_value": "680.00",
                "layer_deltas": [
                    {"value_delta": "-500.00"},
                    {"value_delta": "680.00"}
                ]
            }),
        );
        let tooling_je = JournalEntry {
            id: "JE-TOOL-42".into(),
            company: co.clone(),
            posting_date: d(2026, 4, 5),
            document_date: d(2026, 4, 5),
            period: FiscalPeriod::from_date(d(2026, 4, 5)),
            reference: "WO-OWEN-42".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: "owen".into(),
            lines: vec![
                JournalLine::debit("6410", dec("65.00"), Currency::USD, "3/8 carbide endmill WO-OWEN-42"),
                JournalLine::credit("2100", dec("65.00"), Currency::USD, "AP carbide supplier"),
            ],
        };
        let tool_ev = EventEnvelope::new(
            co.clone(),
            Some(pl.clone()),
            "owen",
            "test",
            "journal",
            &tooling_je.id,
            "journal.posted",
            serde_json::to_value(&tooling_je).unwrap(),
        );
        store
            .append(&[rem_cut_ev, sub_ship_ev, sub_recv_ev, tool_ev])
            .unwrap();

        let breakdown = QuotedCostBreakdown {
            material: dec("200.00"),
            labor: dec("130.00"),
            machine_overhead: dec("300.00"),
            outside_process: dec("150.00"),
            scrap: Decimal::ZERO,
            tooling: dec("50.00"),
        };
        let wo_snap = engine.work_order(&wo_id).unwrap();
        let sheet = compute_job_costing_sheet_with_breakdown(
            wo_snap,
            &store,
            Some(dec("1800.00")),
            Some(breakdown.total()),
            Some(&breakdown),
        )
        .unwrap();

        assert_eq!(sheet.actual_material_cost, dec("225.00"));
        assert_eq!(sheet.outside_processing_cost, dec("180.00"));
        assert_eq!(sheet.wip_at_subcontractor_balance, Decimal::ZERO);
        assert_eq!(sheet.tooling_cost, dec("65.00"));
        assert_eq!(sheet.setup_hours, dec("1"));
        assert_eq!(sheet.run_hours, dec("4"));
        // Machine 240 min - Labor 120 min = 120 min = 2 hrs unattended spindle!
        assert_eq!(sheet.unattended_spindle_hours, dec("2"));
        assert_eq!(sheet.element_variances.material, dec("25.00"));
        assert_eq!(sheet.element_variances.outside_process, dec("30.00"));
        assert_eq!(sheet.element_variances.tooling, dec("15.00"));

        // Verify cold-start replay parity + cancellation lifecycle on a second WO.
        let wo_cancel = WorkOrderId::new("WO-CANCEL-99");
        engine
            .create_work_order(
                &store,
                &admin,
                CreateWorkOrderInput {
                    id: wo_cancel.clone(),
                    company: co.clone(),
                    plant: pl,
                    part_id: PartId::new("BRKT-7075"),
                    revision: Revision::new("A"),
                    planned_qty: Qty::new(dec("5"), Unit::Ea),
                    routing_id: RoutingId::new("RTG-BRKT"),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(dec("120.00")),
                    planned_start: d(2026, 4, 1),
                    planned_due: d(2026, 4, 10),
                    git_commit: None,
                    reservations: vec![],
                },
            )
            .unwrap();
        let cancelled = engine
            .cancel_work_order(&store, &admin, &wo_cancel, d(2026, 4, 2), "Customer cancelled")
            .unwrap();
        assert_eq!(cancelled.order.status, WorkOrderStatus::Closed);
        assert!(engine.is_order_cancelled(&wo_cancel));

        let mut replayed = OpsEngine::new("replay");
        replayed.replay_orders_from_store(&store, Some(&co)).unwrap();
        assert_eq!(replayed.work_order(&wo_id), engine.work_order(&wo_id));
        assert_eq!(replayed.reschedule_history_for(&wo_id).len(), 1);
        assert!(replayed.is_order_cancelled(&wo_cancel));
    }

    #[test]
    fn non_stock_po_wip_receipt_included_in_costing_and_relieved_on_completion() {
        use crate::{CompleteOrderInput, ComponentReservation};
        use bomcad_erp_core::StorageLocation;

        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("buyer-ops");
        let co = CompanyCode::new("US01");
        let pl = PlantId::new("P100");

        let mut engine = OpsEngine::new("test");
        engine
            .register_work_center(WorkCenter::new(
                WorkCenterId::new("MILL-1"),
                pl.clone(),
                "CNC Mill",
                WorkCenterKind::Cnc,
                480,
                dec("50.00"),
                dec("80.00"),
                BusinessCalendar::standard_mon_fri("US-STD"),
            ))
            .unwrap();
        engine
            .register_routing(Routing {
                id: RoutingId::new("RTG-HSG"),
                plant: pl.clone(),
                part_id: PartId::new("HSG-100"),
                revision: Revision::new("A"),
                operations: vec![RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("MILL-1"),
                    description: "Finish Machine".into(),
                    setup_minutes: Decimal::ZERO,
                    run_minutes_per_unit: dec("6"),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                }],
            })
            .unwrap();

        let wo_id = WorkOrderId::new("WO-NS-WIP-1");
        engine
            .create_work_order(
                &store,
                &admin,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: co.clone(),
                    plant: pl.clone(),
                    part_id: PartId::new("HSG-100"),
                    revision: Revision::new("A"),
                    planned_qty: Qty::new(dec("10"), Unit::Ea),
                    routing_id: RoutingId::new("RTG-HSG"),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(dec("60.00")),
                    planned_start: d(2026, 4, 1),
                    planned_due: d(2026, 4, 10),
                    git_commit: None,
                    reservations: vec![ComponentReservation {
                        part_id: PartId::new("RAW-ALU"),
                        required_qty: Qty::new(dec("10"), Unit::Ea),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: dec("10.00"),
                        storage_location: StorageLocation::new("MAIN"),
                        backflush: false,
                    }],
                },
            )
            .unwrap();
        engine
            .release_work_order(&store, &admin, &wo_id, d(2026, 4, 1))
            .unwrap();
        let kit_out = engine
            .issue_kit(&store, &admin, &wo_id, d(2026, 4, 2), None)
            .unwrap();
        let op_out = engine
            .confirm_operation(
                &store,
                &admin,
                &wo_id,
                OperationConfirmationInput {
                    seq: 10,
                    actual_setup_minutes: Decimal::ZERO,
                    actual_run_minutes: dec("60"),
                    actual_labor_minutes: dec("60"),
                    actual_machine_minutes: dec("60"),
                    good_qty: dec("10"),
                    scrap_qty: Decimal::ZERO,
                    scrap_reason: None,
                    scrap_category: None,
                    scrap_reason_code: None,
                    confirmed_at: d(2026, 4, 3),
                },
            )
            .unwrap();

        // Append a WO-linked non-stock PO WIP receipt (DR 1310) and a direct-expensed
        // receipt (DR 5020) to verify only WIP receipts enter GL 1310 relief and costing.
        let ns_wip_ev = EventEnvelope::new(
            co.clone(),
            Some(pl.clone()),
            "buyer-ops",
            "procure",
            "procure_non_stock_pr",
            "PR-HT-1",
            "procure.non_stock_received",
            serde_json::json!({
                "po_id": "PO-HT-1",
                "pr_id": "PR-HT-1",
                "gr_id": "GR-HT-1",
                "line_no": 1,
                "part_id": "SVC-HEAT-TREAT",
                "description": "Vacuum heat treat",
                "work_order_id": "WO-NS-WIP-1",
                "expense_account": "1310",
                "qty_received": "10",
                "unit_price": "22.00",
                "amount": "220.00",
                "currency": "USD",
                "receipt_date": "2026-04-04",
                "received_by": "buyer-ops"
            }),
        );
        let ns_direct_ev = EventEnvelope::new(
            co.clone(),
            Some(pl.clone()),
            "buyer-ops",
            "procure",
            "procure_non_stock_pr",
            "PR-DIR-1",
            "procure.non_stock_received",
            serde_json::json!({
                "po_id": "PO-DIR-1",
                "gr_id": "GR-DIR-1",
                "line_no": 1,
                "part_id": "SVC-FREIGHT",
                "work_order_id": "WO-NS-WIP-1",
                "expense_account": "5020",
                "amount": "75.00",
                "currency": "USD"
            }),
        );
        store.append(&[ns_wip_ev, ns_direct_ev]).unwrap();

        let mut replayed = OpsEngine::new("replay-before-complete");
        replayed.replay_orders_from_store(&store, Some(&co)).unwrap();
        assert_eq!(replayed.non_stock_wip_cost(&wo_id), dec("220.00"));
        assert_eq!(replayed.actual_outside_cost(&wo_id), dec("220.00"));
        assert_eq!(
            replayed.work_order(&wo_id).unwrap().wip_functional_balance,
            dec("450.00")
        );
        assert_eq!(replayed.current_wip_balance(&wo_id), dec("450.00"));

        let sheet =
            compute_job_costing_sheet(replayed.work_order(&wo_id).unwrap(), &store).unwrap();
        assert_eq!(sheet.actual_material_cost, dec("100.00"));
        assert_eq!(sheet.actual_total_labor_cost, dec("50.00"));
        assert_eq!(sheet.actual_machine_overhead_cost, dec("80.00"));
        assert_eq!(sheet.outside_processing_cost, dec("220.00"));
        assert_eq!(sheet.actual_total_cost, dec("450.00"));

        let cmp_out = replayed
            .complete_order(
                &store,
                &admin,
                &wo_id,
                CompleteOrderInput {
                    good_qty: dec("10"),
                    completion_date: d(2026, 4, 5),
                    backflush_remaining: false,
                },
            )
            .unwrap();
        assert_eq!(cmp_out.order.wip_functional_balance, Decimal::ZERO);
        assert_eq!(replayed.current_wip_balance(&wo_id), Decimal::ZERO);

        // Sum GL 1310 debits (kit 100 + op 130 + non-stock PO 220 = 450) minus completion credit.
        let mut wip_dr = dec("220.00");
        let mut wip_cr = Decimal::ZERO;
        for je in kit_out
            .journal_entries
            .iter()
            .chain(op_out.journal_entries.iter())
            .chain(cmp_out.journal_entries.iter())
        {
            for line in &je.lines {
                if line.account.as_str() == accounts::INVENTORY_WIP {
                    wip_dr += line.functional_debit;
                    wip_cr += line.functional_credit;
                }
            }
        }
        assert_eq!(wip_dr, dec("450.00"));
        assert_eq!(wip_cr, dec("450.00"));
        assert_eq!(wip_dr - wip_cr, Decimal::ZERO);

        let closed = replayed
            .close_order(&store, &admin, &wo_id, d(2026, 4, 6))
            .unwrap();
        assert_eq!(closed.order.status, WorkOrderStatus::Closed);

        let mut after_close = OpsEngine::new("replay-after-close");
        after_close
            .replay_orders_from_store(&store, Some(&co))
            .unwrap();
        assert_eq!(after_close.work_order(&wo_id), replayed.work_order(&wo_id));
        assert_eq!(
            after_close.work_order(&wo_id).unwrap().wip_functional_balance,
            Decimal::ZERO
        );
        assert_eq!(after_close.current_wip_balance(&wo_id), Decimal::ZERO);
        assert_eq!(after_close.non_stock_wip_cost(&wo_id), dec("220.00"));
    }
}
