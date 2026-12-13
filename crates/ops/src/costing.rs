//! Quoted-vs-Actual Job Costing Sheet aggregation over live [`WorkOrder`] and [`EventStore`] state.

use std::collections::BTreeMap;

use bomcad_erp_core::{Currency, ErpError, ErpResult, EventFilter, EventStore, PartId};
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
}

fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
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
    let events = store.query(&EventFilter {
        company: Some(wo.company.clone()),
        aggregate_type: Some("wo".into()),
        aggregate_id: Some(wo.id.0.clone()),
        ..Default::default()
    })?;

    let mut mat_map: BTreeMap<PartId, (Decimal, Decimal, Decimal, Decimal)> = BTreeMap::new();
    let mut kitted_event_count: usize = 0;
    let mut remnant_credit_cost = Decimal::ZERO;
    let mut outside_processing_cost = Decimal::ZERO;
    let mut wip_at_subcontractor = Decimal::ZERO;
    let mut qty_remake = Decimal::ZERO;
    let mut replacement_requirements: Vec<ReplacementMaterialRequirement> = Vec::new();
    let mut event_quoted_revenue = Decimal::ZERO;
    let mut event_quoted_cost: Option<Decimal> = None;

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
                    wip_at_subcontractor = wip_at_subcontractor
                        .saturating_add(p.record.wip_transferred_to_subcontractor);
                }
            }
            "wo.outside_process_received" => {
                if let Ok(p) = serde_json::from_value::<OutsideProcessEventView>(ev.payload.clone())
                    && p.record.work_order_id == wo.id
                {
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
                }
            }
            _ => {}
        }
    }

    // Build per-component material lines (fallback cleanly to WorkOrder reservations if store had no wo.kitted events).
    let (material_lines, gross_material_cost, actual_material_cost) = if kitted_event_count > 0 {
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

    // Total actual job cost: net material + direct labor (setup + run) + machine overhead + outside processing.
    // Note: `scrap_cost` (5120) is a WIP reclassification of scrapped parts' accrued material/conversion cost
    // already included in consumed material + labor + machine, so it is reported separately without double-counting.
    let direct_plus_outside = actual_material_cost
        .checked_add(actual_total_labor_cost)
        .and_then(|v| v.checked_add(actual_machine_overhead_cost))
        .and_then(|v| v.checked_add(outside_processing_cost))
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
    })
}
