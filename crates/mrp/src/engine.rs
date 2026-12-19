use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{BusinessCalendar, ErpError, ErpResult, PartId, PlantId};
use chrono::{Datelike, Duration, NaiveDate};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::allocation::split_qty_by_weights;
use crate::bom::{MultiPlantBom, MultiPlantDagEdge, MultiPlantEdgeKind};
use crate::model::{
    BatchExpiryExclusion, ByProductPlannedReceipt, DemandSource, DiscontinuationTransfer,
    ForecastConsumption, LotSizingPolicy, LotSizingRule, MakeOrBuyV2, Md04ElementKind, Md04List,
    Md04Row, MrpException, MrpExceptionKind, MrpInput, MrpOutput, MrpPartV2, MrpType, MrpV2Input,
    PeggingLink, PlannedOrder, PlannedOrderKind, PlanningSegment, PlanningStrategy, PlantPartKey,
    RescheduledReceipt, RootPegChain, ScheduledReceipt, SubcontractPlannedOrder, SupplyPeggingLink,
    SupplyRef, SupplySource,
};
use crate::sap_extensions::{
    AltItemGroupAllocation, AltItemMemberAllocation, BatchExpiryRecord, DateEffectiveBomEdge,
    QuotaAllocationResult, QuotaArrangement, SourceListEntry, allocate_by_quota_and_source_list_on,
};

const MAX_DISCRETE_LOTS_PER_BUCKET: usize = 10_000;

#[derive(Debug, Clone)]
pub(crate) struct DemandSlot {
    pub date: NaiveDate,
    pub qty: Decimal,
    pub reference_id: String,
    pub is_independent: bool,
    pub is_reservation: bool,
    pub is_by_product_supply: bool,
    pub source: DemandSource,
    pub parent_planned_order_id: Option<String>,
    pub parent_part_id: Option<PartId>,
    pub root_demand_id: String,
    pub root_source: DemandSource,
    pub root_part_id: PartId,
    pub root_due_date: NaiveDate,
    pub level: u32,
}

#[derive(Debug, Clone)]
enum SupplySlot {
    InitialStock { remaining: Decimal },
    ScheduledReceipt { id: String, remaining: Decimal },
    PlannedOrder { id: String, remaining: Decimal },
}

#[derive(Debug, Clone)]
struct TrackedReceipt {
    receipt: ScheduledReceipt,
    effective_due_date: NaiveDate,
    pulled_forward: bool,
}

#[derive(Debug, Clone)]
struct TrackedFirmedOrder {
    order: PlannedOrder,
    effective_due_date: NaiveDate,
    pulled_forward: bool,
    credited_for_netting: bool,
}

/// Applies the part's [`LotSizingRule`] to a net requirement at `bucket_date`, returning
/// the total combined lot quantity (backwards-compatible v1 signature).
pub fn apply_lot_sizing(
    rule: LotSizingRule,
    net_req: Decimal,
    bucket_date: NaiveDate,
    future_net_changes: &[(NaiveDate, Decimal)],
    calendar: &BusinessCalendar,
) -> ErpResult<Decimal> {
    if net_req <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    match rule {
        LotSizingRule::LotForLot => Ok(net_req),
        LotSizingRule::FixedOrderQty(foq) => {
            if foq <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "FixedOrderQty must be strictly positive".into(),
                ));
            }
            let mult = net_req
                .checked_div(foq)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "numeric overflow computing FixedOrderQty multiple".into(),
                    )
                })?
                .ceil();
            mult.checked_mul(foq).ok_or_else(|| {
                ErpError::Validation("numeric overflow computing FixedOrderQty order qty".into())
            })
        }
        LotSizingRule::PackMultiple(pack) => {
            if pack <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "PackMultiple must be strictly positive".into(),
                ));
            }
            let mult = net_req
                .checked_div(pack)
                .ok_or_else(|| {
                    ErpError::Validation("numeric overflow computing PackMultiple multiple".into())
                })?
                .ceil();
            mult.checked_mul(pack).ok_or_else(|| {
                ErpError::Validation("numeric overflow computing PackMultiple order qty".into())
            })
        }
        LotSizingRule::PeriodOfSupply(days) => {
            if days <= 1 {
                return Ok(net_req);
            }
            let window_end = calendar.add_working_days(bucket_date, (days as i64) - 1);
            let mut running = Decimal::ZERO;
            let mut extra_needed = Decimal::ZERO;
            for &(d, net_delta) in future_net_changes {
                if d <= bucket_date {
                    continue;
                }
                if d > window_end {
                    break;
                }
                running = running.checked_add(net_delta).ok_or_else(|| {
                    ErpError::Validation(
                        "numeric overflow computing PeriodOfSupply running balance".into(),
                    )
                })?;
                if running < -extra_needed {
                    extra_needed = -running;
                }
            }
            net_req.checked_add(extra_needed).ok_or_else(|| {
                ErpError::Validation(
                    "numeric overflow computing PeriodOfSupply order qty".into(),
                )
            })
        }
    }
}

/// Applies SAP lot sizing with discrete order splitting for `FixedOrderQty` (`FX`),
/// minimum lot size (`BSTMI`), and maximum lot size (`BSTMA`).
///
/// Unlike `PackMultiple` (which emits one rounded batch), `FixedOrderQty(fx)` emits
/// `ceil(net_req / fx)` discrete `fx`-sized planned orders. Any rule with `max_lot_size`
/// splits large requirements into discrete lots of at most `max_lot_size`.
pub fn apply_lot_sizing_lots(
    rule: LotSizingRule,
    net_req: Decimal,
    bucket_date: NaiveDate,
    future_net_changes: &[(NaiveDate, Decimal)],
    calendar: &BusinessCalendar,
    min_lot_size: Option<Decimal>,
    max_lot_size: Option<Decimal>,
) -> ErpResult<Vec<Decimal>> {
    if net_req <= Decimal::ZERO {
        return Ok(Vec::new());
    }
    if let Some(min_l) = min_lot_size {
        if min_l <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "min_lot_size (BSTMI) must be strictly positive, got {min_l}"
            )));
        }
    }
    if let Some(max_l) = max_lot_size {
        if max_l <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "max_lot_size (BSTMA) must be strictly positive, got {max_l}"
            )));
        }
    }
    if let (Some(min_l), Some(max_l)) = (min_lot_size, max_lot_size) {
        if min_l > max_l {
            return Err(ErpError::Validation(format!(
                "min_lot_size ({min_l}) cannot exceed max_lot_size ({max_l})"
            )));
        }
    }

    match rule {
        LotSizingRule::FixedOrderQty(foq) => {
            if foq <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "FixedOrderQty must be strictly positive".into(),
                ));
            }
            let effective_fx = match (min_lot_size, max_lot_size) {
                (Some(min_l), Some(max_l)) => foq.max(min_l).min(max_l),
                (Some(min_l), None) => foq.max(min_l),
                (None, Some(max_l)) => foq.min(max_l),
                (None, None) => foq,
            };
            let count_dec = net_req
                .checked_div(effective_fx)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "numeric overflow computing FixedOrderQty lot count".into(),
                    )
                })?
                .ceil();
            let count = count_dec.to_usize().ok_or_else(|| {
                ErpError::Validation(format!(
                    "FixedOrderQty lot count ({count_dec}) exceeds platform usize"
                ))
            })?;
            if count > MAX_DISCRETE_LOTS_PER_BUCKET {
                return Err(ErpError::Validation(format!(
                    "FixedOrderQty split produced {count} lots, exceeding safety cap {MAX_DISCRETE_LOTS_PER_BUCKET}"
                )));
            }
            Ok(vec![effective_fx; count.max(1)])
        }
        other => {
            let mut total =
                apply_lot_sizing(other, net_req, bucket_date, future_net_changes, calendar)?;
            if let Some(min_l) = min_lot_size {
                if total < min_l {
                    total = match other {
                        LotSizingRule::PackMultiple(pack) if pack > Decimal::ZERO => {
                            let mult = min_l
                                .checked_div(pack)
                                .ok_or_else(|| {
                                    ErpError::Validation(
                                        "numeric overflow rounding min_lot_size to PackMultiple"
                                            .into(),
                                    )
                                })?
                                .ceil();
                            mult.checked_mul(pack).ok_or_else(|| {
                                ErpError::Validation(
                                    "numeric overflow computing PackMultiple min lot".into(),
                                )
                            })?
                        }
                        _ => min_l,
                    };
                }
            }
            if let Some(max_l) = max_lot_size {
                if total > max_l {
                    let count_dec = total
                        .checked_div(max_l)
                        .ok_or_else(|| {
                            ErpError::Validation(
                                "numeric overflow computing max_lot_size split count".into(),
                            )
                        })?
                        .ceil();
                    let count = count_dec.to_usize().ok_or_else(|| {
                        ErpError::Validation(format!(
                            "max_lot_size split count ({count_dec}) exceeds platform usize"
                        ))
                    })?;
                    if count > MAX_DISCRETE_LOTS_PER_BUCKET {
                        return Err(ErpError::Validation(format!(
                            "max_lot_size split produced {count} lots, exceeding safety cap {MAX_DISCRETE_LOTS_PER_BUCKET}"
                        )));
                    }
                    let mut lots = Vec::with_capacity(count);
                    let mut rem = total;
                    while rem > Decimal::ZERO {
                        if rem >= max_l {
                            lots.push(max_l);
                            rem = rem.checked_sub(max_l).ok_or_else(|| {
                                ErpError::Validation(
                                    "numeric overflow splitting max_lot_size".into(),
                                )
                            })?;
                        } else {
                            let mut last = rem;
                            if let Some(min_l) = min_lot_size {
                                if last < min_l {
                                    last = min_l;
                                }
                            }
                            if let LotSizingRule::PackMultiple(pack) = other {
                                if pack > Decimal::ZERO && last % pack != Decimal::ZERO {
                                    let mult = last
                                        .checked_div(pack)
                                        .ok_or_else(|| {
                                            ErpError::Validation(
                                                "numeric overflow rounding remainder lot to PackMultiple"
                                                    .into(),
                                            )
                                        })?
                                        .ceil();
                                    last = mult.checked_mul(pack).ok_or_else(|| {
                                        ErpError::Validation(
                                            "numeric overflow computing remainder PackMultiple lot"
                                                .into(),
                                        )
                                    })?;
                                }
                            }
                            lots.push(last);
                            rem = Decimal::ZERO;
                        }
                    }
                    return Ok(lots);
                }
            }
            Ok(vec![total])
        }
    }
}

/// Rounds positive `qty` up to the nearest integer multiple of `rounding_value` (`MARC-BSTRF`).
pub fn round_up_to_multiple(qty: Decimal, rounding_value: Decimal) -> ErpResult<Decimal> {
    if qty <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    if rounding_value <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "rounding_value (BSTRF) must be strictly positive, got {rounding_value}"
        )));
    }
    if qty % rounding_value == Decimal::ZERO {
        return Ok(qty);
    }
    let mult = qty
        .checked_div(rounding_value)
        .ok_or_else(|| {
            ErpError::Validation("numeric overflow dividing qty by rounding_value (BSTRF)".into())
        })?
        .ceil();
    mult.checked_mul(rounding_value).ok_or_else(|| {
        ErpError::Validation("numeric overflow multiplying rounded BSTRF multiple".into())
    })
}

fn iso_week_end(date: NaiveDate) -> NaiveDate {
    let days_to_sunday = 6_i64 - i64::from(date.weekday().num_days_from_monday());
    date.checked_add_signed(Duration::days(days_to_sunday))
        .unwrap_or(date)
}

fn calendar_month_end(date: NaiveDate) -> NaiveDate {
    let (next_year, next_month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .and_then(|first| first.pred_opt())
        .unwrap_or(date)
}

fn collect_window_extra_deficit(
    bucket_date: NaiveDate,
    window_end: NaiveDate,
    future_net_changes: &[(NaiveDate, Decimal)],
) -> ErpResult<Decimal> {
    let mut running = Decimal::ZERO;
    let mut extra_needed = Decimal::ZERO;
    for &(d, net_delta) in future_net_changes {
        if d <= bucket_date {
            continue;
        }
        if d > window_end {
            break;
        }
        running = running.checked_add(net_delta).ok_or_else(|| {
            ErpError::Validation("numeric overflow computing bucket-window running balance".into())
        })?;
        if running < -extra_needed {
            extra_needed = -running;
        }
    }
    Ok(extra_needed)
}

/// Applies an extended SAP [`LotSizingPolicy`] (`EX`, `FX`, `PackMultiple`, `PeriodOfSupply`,
/// `HB` Replenish-to-Max, calendar-aligned `WB` WeeklyBucket, calendar-aligned `MB` MonthlyBucket)
/// to a net requirement at `bucket_date`.
pub fn apply_lot_sizing_policy(
    policy: LotSizingPolicy,
    net_req: Decimal,
    bucket_date: NaiveDate,
    future_net_changes: &[(NaiveDate, Decimal)],
    calendar: &BusinessCalendar,
    current_projected: Decimal,
) -> ErpResult<Decimal> {
    if net_req <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    match policy {
        LotSizingPolicy::LotForLot => Ok(net_req),
        LotSizingPolicy::FixedOrderQty(foq) => apply_lot_sizing(
            LotSizingRule::FixedOrderQty(foq),
            net_req,
            bucket_date,
            future_net_changes,
            calendar,
        ),
        LotSizingPolicy::PackMultiple(pack) => apply_lot_sizing(
            LotSizingRule::PackMultiple(pack),
            net_req,
            bucket_date,
            future_net_changes,
            calendar,
        ),
        LotSizingPolicy::PeriodOfSupply(days) => apply_lot_sizing(
            LotSizingRule::PeriodOfSupply(days),
            net_req,
            bucket_date,
            future_net_changes,
            calendar,
        ),
        LotSizingPolicy::ReplenishToMax { max_stock_level } => {
            if max_stock_level <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "ReplenishToMax (HB) max_stock_level must be strictly positive, got {max_stock_level}"
                )));
            }
            let to_max = max_stock_level
                .checked_sub(current_projected)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "numeric overflow computing HB ReplenishToMax order quantity".into(),
                    )
                })?;
            Ok(to_max.max(net_req))
        }
        LotSizingPolicy::WeeklyBucket => {
            let week_end = iso_week_end(bucket_date);
            let extra = collect_window_extra_deficit(bucket_date, week_end, future_net_changes)?;
            net_req.checked_add(extra).ok_or_else(|| {
                ErpError::Validation("numeric overflow computing WeeklyBucket (WB) order qty".into())
            })
        }
        LotSizingPolicy::MonthlyBucket => {
            let month_end = calendar_month_end(bucket_date);
            let extra = collect_window_extra_deficit(bucket_date, month_end, future_net_changes)?;
            net_req.checked_add(extra).ok_or_else(|| {
                ErpError::Validation(
                    "numeric overflow computing MonthlyBucket (MB) order qty".into(),
                )
            })
        }
    }
}

/// Extended discrete lot-sizing engine applying [`LotSizingPolicy`] (`EX`/`FX`/`WB`/`MB`/`HB`),
/// `BSTMI` (`min_lot_size`), `BSTMA` (`max_lot_size`), AND universal `BSTRF` (`rounding_value`).
#[allow(clippy::too_many_arguments)]
pub fn apply_lot_sizing_policy_lots(
    policy: LotSizingPolicy,
    net_req: Decimal,
    bucket_date: NaiveDate,
    future_net_changes: &[(NaiveDate, Decimal)],
    calendar: &BusinessCalendar,
    current_projected: Decimal,
    min_lot_size: Option<Decimal>,
    max_lot_size: Option<Decimal>,
    rounding_value: Option<Decimal>,
) -> ErpResult<Vec<Decimal>> {
    if net_req <= Decimal::ZERO {
        return Ok(Vec::new());
    }
    if let Some(rv) = rounding_value {
        if rv <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "rounding_value (BSTRF) must be strictly positive, got {rv}"
            )));
        }
    }

    let mut lots = match policy {
        LotSizingPolicy::LotForLot => apply_lot_sizing_lots(
            LotSizingRule::LotForLot,
            net_req,
            bucket_date,
            future_net_changes,
            calendar,
            min_lot_size,
            max_lot_size,
        )?,
        LotSizingPolicy::FixedOrderQty(foq) => apply_lot_sizing_lots(
            LotSizingRule::FixedOrderQty(foq),
            net_req,
            bucket_date,
            future_net_changes,
            calendar,
            min_lot_size,
            max_lot_size,
        )?,
        LotSizingPolicy::PackMultiple(pack) => apply_lot_sizing_lots(
            LotSizingRule::PackMultiple(pack),
            net_req,
            bucket_date,
            future_net_changes,
            calendar,
            min_lot_size,
            max_lot_size,
        )?,
        LotSizingPolicy::PeriodOfSupply(days) => apply_lot_sizing_lots(
            LotSizingRule::PeriodOfSupply(days),
            net_req,
            bucket_date,
            future_net_changes,
            calendar,
            min_lot_size,
            max_lot_size,
        )?,
        LotSizingPolicy::ReplenishToMax { .. }
        | LotSizingPolicy::WeeklyBucket
        | LotSizingPolicy::MonthlyBucket => {
            let mut total = apply_lot_sizing_policy(
                policy,
                net_req,
                bucket_date,
                future_net_changes,
                calendar,
                current_projected,
            )?;
            if let Some(rv) = rounding_value {
                total = round_up_to_multiple(total, rv)?;
            }
            apply_lot_sizing_lots(
                LotSizingRule::LotForLot,
                total,
                bucket_date,
                &[],
                calendar,
                min_lot_size,
                max_lot_size,
            )?
        }
    };

    if let Some(rv) = rounding_value {
        for lot in &mut lots {
            *lot = round_up_to_multiple(*lot, rv)?;
        }
    }
    Ok(lots)
}

/// Multi-level recursive upward pegging trace from any supply document ID (`PO`, `WO`, `PR`,
/// `STO`, `PLO`, or `"ON_HAND"`) up to every impacted root Customer Sales Order / WBS / Forecast.
pub fn trace_supply_to_root_demands(plan: &MrpOutput, doc_id: &str) -> Vec<RootPegChain> {
    plan.trace_supply_to_root_demands(doc_id)
}

/// Executes full level-by-level time-phased multi-plant MRP (`MD04`) on a legacy [`MrpInput`].
///
/// Routes directly through the v2 multi-plant MRP II engine, delivering strict per-plant stock
/// isolation, STO `SOBSL=40` propagation, discrete `FX` lot splitting, deterministic stable
/// planned-order IDs, and iterative `OMDU` rescheduling with zero duplicate ordering.
pub fn run_mrp(input: &MrpInput) -> ErpResult<MrpOutput> {
    let v2 = input.to_v2();
    run_mrp_v2(&v2)
}

/// Executes full level-by-level time-phased multi-plant SAP PP MRP II on [`MrpV2Input`].
pub fn run_mrp_v2(input: &MrpV2Input) -> ErpResult<MrpOutput> {
    let plan = compile_multiplant_plan(input)?;
    let mut pending_demands = plan.initial_demands.clone();
    let mut node_outcomes: Vec<NodePlanOutcome> = Vec::with_capacity(plan.bom.idx_to_node.len());

    for level in 0..=plan.bom.max_llc {
        for &node_idx in plan.bom.nodes_at_level(level) {
            let (part_id, plant_id) = &plan.bom.idx_to_node[node_idx as usize];
            let incoming = take_node_demands(&mut pending_demands, part_id, plant_id);
            let outcome = plan_node_at_level(&plan, node_idx, level, incoming)?;
            for (target_key, dem) in &outcome.outgoing_demands {
                pending_demands
                    .entry(target_key.clone())
                    .or_default()
                    .push(dem.clone());
            }
            node_outcomes.push(outcome);
        }
    }

    assemble_mrp_output(&plan, node_outcomes)
}

/// Projects a single-plant view from a full global multi-plant [`MrpOutput`] without ever
/// stripping cross-plant BOM or STO edges prior to MRP explosion.
pub fn filter_mrp_output_by_plant(output: &MrpOutput, plant_id: &PlantId) -> MrpOutput {
    output.filter_by_plant(plant_id)
}

// ============================================================================
// Compiled Multi-Plant Plan & Pure Per-Node Planner (shared with rayon engine)
// ============================================================================

pub(crate) struct CompiledMrpPlan {
    pub planning_date: NaiveDate,
    pub calendar: BusinessCalendar,
    pub plant_calendars: BTreeMap<PlantId, BusinessCalendar>,
    pub rescheduling_horizon_days: u32,
    pub isolate_wbs_segments: bool,
    pub bom: MultiPlantBom,
    pub part_map: BTreeMap<(PartId, PlantId), MrpPartV2>,
    pub declared_plants_by_part: BTreeMap<PartId, Vec<PlantId>>,
    pub legacy_initial_stock: BTreeMap<PartId, Decimal>,
    pub plant_initial_stock: BTreeMap<(PartId, PlantId), Decimal>,
    pub plant_stock_declared_parts: BTreeSet<PartId>,
    pub segment_initial_stock: BTreeMap<PlantPartKey, Decimal>,
    pub receipts_by_key: BTreeMap<PlantPartKey, Vec<ScheduledReceipt>>,
    pub firmed_by_key: BTreeMap<PlantPartKey, Vec<PlannedOrder>>,
    pub initial_demands: BTreeMap<PlantPartKey, Vec<DemandSlot>>,
    pub transfer_targets: BTreeMap<(PartId, PlantId), (PlantId, u32)>,
    pub date_effective_bom_by_parent: BTreeMap<(PartId, PlantId), Vec<DateEffectiveBomEdge>>,
    pub batch_stock_by_node: BTreeMap<(PartId, PlantId), Vec<BatchExpiryRecord>>,
    pub source_list_by_node: BTreeMap<(PartId, PlantId), Vec<SourceListEntry>>,
    pub quota_by_node: BTreeMap<(PartId, PlantId), Vec<QuotaArrangement>>,
    pub subcontractor_stock: BTreeMap<(PartId, PlantId, String), Decimal>,
}

impl CompiledMrpPlan {
    pub fn calendar_for_plant(&self, plant: &PlantId) -> &BusinessCalendar {
        self.plant_calendars.get(plant).unwrap_or(&self.calendar)
    }
}

pub(crate) struct NodePlanOutcome {
    pub part_id: PartId,
    pub plant_id: PlantId,
    pub controller: Option<String>,
    pub planned_orders: Vec<PlannedOrder>,
    pub pegging_links: Vec<PeggingLink>,
    pub supply_pegging_links: Vec<SupplyPeggingLink>,
    pub exceptions: Vec<MrpException>,
    pub md04_lists: Vec<(PlantPartKey, Md04List)>,
    pub outgoing_demands: Vec<(PlantPartKey, DemandSlot)>,
    pub firmed_order_ids: Vec<String>,
    pub order_segments: Vec<(String, PlanningSegment)>,
    pub subcontract_orders: Vec<SubcontractPlannedOrder>,
    pub forecast_consumptions: Vec<ForecastConsumption>,
    pub discontinuation_transfers: Vec<DiscontinuationTransfer>,
    pub rescheduled_receipts: Vec<RescheduledReceipt>,
    pub by_product_receipts: Vec<ByProductPlannedReceipt>,
    pub alt_item_allocations: Vec<AltItemGroupAllocation>,
    pub vendor_sourcing_plans: Vec<(String, QuotaAllocationResult)>,
    pub planned_order_vendors: Vec<(String, String)>,
    pub blocked_sourcing_errors: Vec<String>,
    pub expired_batch_exclusions: Vec<BatchExpiryExclusion>,
    pub planned_spend: Decimal,
    pub had_negative_projected_stock: bool,
}

pub(crate) fn take_node_demands(
    pending: &mut BTreeMap<PlantPartKey, Vec<DemandSlot>>,
    part_id: &PartId,
    plant_id: &PlantId,
) -> BTreeMap<PlanningSegment, Vec<DemandSlot>> {
    let keys: Vec<PlantPartKey> = pending
        .keys()
        .filter(|k| &k.part_id == part_id && &k.plant_id == plant_id)
        .cloned()
        .collect();
    let mut out = BTreeMap::new();
    for k in keys {
        if let Some(v) = pending.remove(&k) {
            out.insert(k.segment, v);
        }
    }
    out
}

pub(crate) fn compile_multiplant_plan(input: &MrpV2Input) -> ErpResult<CompiledMrpPlan> {
    let mut part_map: BTreeMap<(PartId, PlantId), MrpPartV2> = BTreeMap::new();
    let mut declared_plants_by_part: BTreeMap<PartId, Vec<PlantId>> = BTreeMap::new();
    let mut known_plants: BTreeSet<PlantId> = BTreeSet::new();

    for p in &input.parts {
        if p.safety_stock < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "part '{}@{}' has negative safety_stock",
                p.part_id, p.plant
            )));
        }
        if p.assembly_scrap_pct < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "part '{}@{}' has negative assembly_scrap_pct ({})",
                p.part_id, p.plant, p.assembly_scrap_pct
            )));
        }
        if p.safety_time_days < 0 || p.gr_processing_days < 0 || p.planning_time_fence_days < 0 {
            return Err(ErpError::Validation(format!(
                "part '{}@{}' has negative scheduling days parameter",
                p.part_id, p.plant
            )));
        }
        if let MrpType::VbReorderPoint { reorder_point } = p.mrp_type {
            if reorder_point < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}@{}' has negative reorder_point ({reorder_point})",
                    p.part_id, p.plant
                )));
            }
        }
        if let PlanningStrategy::PlanningWithFinalAssembly40 {
            backward_days,
            forward_days,
        } = p.planning_strategy
        {
            if backward_days < 0 || forward_days < 0 {
                return Err(ErpError::Validation(format!(
                    "part '{}@{}' Strategy 40 consumption window days must be >= 0",
                    p.part_id, p.plant
                )));
            }
        }
        if let Some(min_l) = p.min_lot_size {
            if min_l <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}@{}' has non-positive min_lot_size ({min_l})",
                    p.part_id, p.plant
                )));
            }
        }
        if let Some(max_l) = p.max_lot_size {
            if max_l <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}@{}' has non-positive max_lot_size ({max_l})",
                    p.part_id, p.plant
                )));
            }
        }
        if let (Some(min_l), Some(max_l)) = (p.min_lot_size, p.max_lot_size) {
            if min_l > max_l {
                return Err(ErpError::Validation(format!(
                    "part '{}@{}' min_lot_size ({min_l}) exceeds max_lot_size ({max_l})",
                    p.part_id, p.plant
                )));
            }
        }
        if let Some(rv) = p.rounding_value {
            if rv <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}@{}' rounding_value (BSTRF) must be strictly positive, got {rv}",
                    p.part_id, p.plant
                )));
            }
        }
        if let Some(LotSizingPolicy::ReplenishToMax { max_stock_level }) = p.lot_sizing_policy {
            if max_stock_level <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}@{}' HB max_stock_level must be strictly positive, got {max_stock_level}",
                    p.part_id, p.plant
                )));
            }
        }

        let key = (p.part_id.clone(), p.plant.clone());
        part_map.insert(key, p.clone());
        known_plants.insert(p.plant.clone());
        let list = declared_plants_by_part
            .entry(p.part_id.clone())
            .or_default();
        if !list.contains(&p.plant) {
            list.push(p.plant.clone());
        }
    }

    // Collect all referenced (PartId, PlantId) nodes across stock, receipts, demands, firmed orders, reservations.
    let mut explicit_nodes: BTreeSet<(PartId, PlantId)> = part_map.keys().cloned().collect();
    let mut plant_stock_declared_parts: BTreeSet<PartId> = BTreeSet::new();
    for (part_id, plant_id) in input.plant_initial_stock.keys() {
        explicit_nodes.insert((part_id.clone(), plant_id.clone()));
        plant_stock_declared_parts.insert(part_id.clone());
        known_plants.insert(plant_id.clone());
    }
    for key in input.segment_initial_stock.keys() {
        explicit_nodes.insert((key.part_id.clone(), key.plant_id.clone()));
        known_plants.insert(key.plant_id.clone());
    }
    for r in &input.scheduled_receipts {
        if r.qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "scheduled receipt '{}' has non-positive qty",
                r.id
            )));
        }
        explicit_nodes.insert((r.part_id.clone(), r.plant.clone()));
        known_plants.insert(r.plant.clone());
    }
    for d in &input.independent_demands {
        if d.qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "independent demand '{}' has non-positive qty",
                d.id
            )));
        }
        explicit_nodes.insert((d.part_id.clone(), d.plant.clone()));
        known_plants.insert(d.plant.clone());
    }
    for f in &input.firmed_planned_orders {
        if f.qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "firmed planned order '{}' has non-positive qty",
                f.id
            )));
        }
        explicit_nodes.insert((f.part_id.clone(), f.plant.clone()));
        known_plants.insert(f.plant.clone());
    }
    for res in &input.wo_reservations {
        if res.open_qty < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "The quantity reserved for {} cannot be negative.",
                res.source.order_id()
            )));
        }
        if res.open_qty > Decimal::ZERO {
            explicit_nodes.insert((res.part_id.clone(), res.plant.clone()));
            known_plants.insert(res.plant.clone());
        }
    }
    for pe in &input.plant_bom_edges {
        if pe.qty_per.is_zero() {
            return Err(ErpError::Validation(format!(
                "plant BOM edge ({}) {} -> {} must have non-zero qty_per",
                pe.plant, pe.parent, pe.child
            )));
        }
        if pe.scrap_rate < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "plant BOM edge ({}) {} -> {} must have scrap_rate >= 0",
                pe.plant, pe.parent, pe.child
            )));
        }
        explicit_nodes.insert((pe.parent.clone(), pe.plant.clone()));
        explicit_nodes.insert((pe.child.clone(), pe.plant.clone()));
        known_plants.insert(pe.plant.clone());
    }

    let mut date_effective_bom_by_parent: BTreeMap<(PartId, PlantId), Vec<DateEffectiveBomEdge>> =
        BTreeMap::new();
    for de in &input.date_effective_bom {
        let _ = de.checked_effective_qty_per()?;
        explicit_nodes.insert((de.parent.clone(), de.plant.clone()));
        explicit_nodes.insert((de.child.clone(), de.plant.clone()));
        known_plants.insert(de.plant.clone());
        date_effective_bom_by_parent
            .entry((de.parent.clone(), de.plant.clone()))
            .or_default()
            .push(de.clone());
    }

    let mut batch_stock_by_node: BTreeMap<(PartId, PlantId), Vec<BatchExpiryRecord>> =
        BTreeMap::new();
    for b in &input.batch_stock {
        explicit_nodes.insert((b.part_id.clone(), b.plant.clone()));
        known_plants.insert(b.plant.clone());
        batch_stock_by_node
            .entry((b.part_id.clone(), b.plant.clone()))
            .or_default()
            .push(b.clone());
    }
    for list in batch_stock_by_node.values_mut() {
        // FEFO order: earliest vfdat first, non-expiring batches last, tie-break by batch_id.
        list.sort_by(|a, b| match (a.vfdat, b.vfdat) {
            (Some(da), Some(db)) => da.cmp(&db).then_with(|| a.batch_id.cmp(&b.batch_id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.batch_id.cmp(&b.batch_id),
        });
    }

    let mut source_list_by_node: BTreeMap<(PartId, PlantId), Vec<SourceListEntry>> =
        BTreeMap::new();
    for sl in &input.source_list {
        source_list_by_node
            .entry((sl.part_id.clone(), sl.plant.clone()))
            .or_default()
            .push(sl.clone());
    }

    let mut quota_by_node: BTreeMap<(PartId, PlantId), Vec<QuotaArrangement>> = BTreeMap::new();
    for qa in &input.quota_arrangements {
        quota_by_node
            .entry((qa.part_id.clone(), qa.plant.clone()))
            .or_default()
            .push(qa.clone());
    }

    let mut subcontractor_stock = input.subcontractor_stock.clone();
    for (k, &qty) in &input.segment_initial_stock {
        if let PlanningSegment::SubcontractorOStock { vendor_id } = &k.segment {
            if qty > Decimal::ZERO {
                *subcontractor_stock
                    .entry((k.part_id.clone(), k.plant_id.clone(), vendor_id.clone()))
                    .or_insert(Decimal::ZERO) += qty;
            }
        }
    }
    for (part_id, plant_id) in input.in_transit_stock.keys() {
        explicit_nodes.insert((part_id.clone(), plant_id.clone()));
        known_plants.insert(plant_id.clone());
    }

    // Build combined MultiPlantDagEdge list:
    //   1) Live date-effective BOM edges (`date_effective_bom`)
    //   2) Plant-specific BOM edges (`plant_bom_edges`)
    //   3) Plant-agnostic BOM edges (`bom_edges`) resolved per parent's plant(s)
    //   4) `SOBSL=40` STO Transfer edges `(part, dest_plant) -> (part, source_plant)`
    //   5) `DISKZ=1` Discontinuation edges `(part, plant) -> (followup_part, plant)`
    let mut dag_edges: Vec<MultiPlantDagEdge> = Vec::new();
    let mut plant_bom_parents: BTreeSet<(PartId, PlantId)> = BTreeSet::new();

    for de in &input.date_effective_bom {
        let eff = de.checked_effective_qty_per()?;
        plant_bom_parents.insert((de.parent.clone(), de.plant.clone()));
        dag_edges.push(MultiPlantDagEdge {
            from: (de.parent.clone(), de.plant.clone()),
            to: (de.child.clone(), de.plant.clone()),
            kind: MultiPlantEdgeKind::Bom,
            effective_qty_per: eff,
            fixed_qty: de.fixed_qty,
        });
    }

    for pe in &input.plant_bom_edges {
        let parent_key = (pe.parent.clone(), pe.plant.clone());
        if date_effective_bom_by_parent.contains_key(&parent_key) {
            continue;
        }
        let eff = pe.checked_effective_qty_per()?;
        plant_bom_parents.insert(parent_key);
        dag_edges.push(MultiPlantDagEdge {
            from: (pe.parent.clone(), pe.plant.clone()),
            to: (pe.child.clone(), pe.plant.clone()),
            kind: MultiPlantEdgeKind::Bom,
            effective_qty_per: eff,
            fixed_qty: pe.fixed_qty,
        });
    }

    // Validate all plant-agnostic BOM edges first (even if parent is undeclared!).
    for e in &input.bom_edges {
        if e.qty_per.is_zero() {
            return Err(ErpError::Validation(format!(
                "BOM edge {} -> {} must have non-zero qty_per, got {}",
                e.parent, e.child, e.qty_per
            )));
        }
        if e.scrap_rate < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "BOM edge {} -> {} must have scrap_rate >= 0, got {}",
                e.parent, e.child, e.scrap_rate
            )));
        }
        if e.parent == e.child {
            return Err(ErpError::Validation(format!(
                "BOM cycle detected: self-loop on part '{}'",
                e.parent
            )));
        }
        let _ = e.checked_effective_qty_per()?;
    }

    // Map each part to all plants where it already exists as an explicit node.
    let mut plants_for_part: BTreeMap<PartId, Vec<PlantId>> = BTreeMap::new();
    for (part_id, plant_id) in &explicit_nodes {
        plants_for_part
            .entry(part_id.clone())
            .or_default()
            .push(plant_id.clone());
    }

    // Determine the default plant for undeclared BOM-edge parts (e.g. cycle through undeclared part C).
    let fallback_plant = known_plants
        .iter()
        .next()
        .cloned()
        .unwrap_or_else(|| PlantId::new("DEFAULT"));

    // Expand plant-agnostic `bom_edges` to every plant owning `e.parent` (unless overridden by `plant_bom_edges`
    // or the parent is a `Transfer` node at that plant — a Transfer plant pulls the assembled part from
    // `source_plant` rather than exploding BOM components locally!).
    for e in &input.bom_edges {
        let eff = e.checked_effective_qty_per()?;
        let parent_plants: Vec<PlantId> = match plants_for_part.get(&e.parent) {
            Some(list) if !list.is_empty() => list.clone(),
            _ => vec![fallback_plant.clone()],
        };

        for p_plant in parent_plants {
            let parent_node = (e.parent.clone(), p_plant.clone());
            if plant_bom_parents.contains(&parent_node) {
                continue;
            }
            // A receiving plant of an STO (`Transfer`) does NOT explode the BOM locally;
            // the supplying `source_plant` (`Make`) explodes the BOM!
            if let Some(p_master) = part_map.get(&parent_node) {
                if matches!(p_master.make_or_buy, MakeOrBuyV2::Transfer { .. }) {
                    continue;
                }
            }
            // Resolve child's target plant:
            //  1) Same plant `p_plant` if `(child, p_plant)` is explicitly modeled
            //  2) Unique declared plant if `child` is declared in exactly ONE plant (legacy cross-plant BOM compatibility)
            //  3) Otherwise `p_plant` (so undeclared nodes stay in-plant for cycle detection)
            let child_plant = if explicit_nodes.contains(&(e.child.clone(), p_plant.clone())) {
                p_plant.clone()
            } else if let Some(decl_plants) = declared_plants_by_part.get(&e.child) {
                if decl_plants.len() == 1 {
                    decl_plants[0].clone()
                } else {
                    p_plant.clone()
                }
            } else {
                p_plant.clone()
            };
            explicit_nodes.insert(parent_node.clone());
            explicit_nodes.insert((e.child.clone(), child_plant.clone()));
            dag_edges.push(MultiPlantDagEdge {
                from: parent_node,
                to: (e.child.clone(), child_plant),
                kind: MultiPlantEdgeKind::Bom,
                effective_qty_per: eff,
                fixed_qty: e.fixed_qty,
            });
        }
    }

    // Add `SOBSL=40` cross-plant STO transfer edges into the combined BOM + STO DAG!
    let mut transfer_targets: BTreeMap<(PartId, PlantId), (PlantId, u32)> = BTreeMap::new();
    for ((part_id, dest_plant), p_master) in &part_map {
        if let MakeOrBuyV2::Transfer {
            source_plant,
            transit_days,
        } = &p_master.make_or_buy
        {
            if source_plant == dest_plant {
                return Err(ErpError::Validation(format!(
                    "STO transfer cycle detected: part '{}' cannot transfer from '{}' to itself",
                    part_id, dest_plant
                )));
            }
            let source_node = (part_id.clone(), source_plant.clone());
            // Propagate STO dependent demand whenever the source plant participates in the multi-plant model
            // (either `(part_id, source_plant)` exists explicitly OR `source_plant` is a known plant in `parts`).
            if explicit_nodes.contains(&source_node) || known_plants.contains(source_plant) {
                explicit_nodes.insert(source_node.clone());
                transfer_targets.insert(
                    (part_id.clone(), dest_plant.clone()),
                    (source_plant.clone(), *transit_days),
                );
                dag_edges.push(MultiPlantDagEdge {
                    from: (part_id.clone(), dest_plant.clone()),
                    to: source_node,
                    kind: MultiPlantEdgeKind::StockTransfer,
                    effective_qty_per: Decimal::ONE,
                    fixed_qty: false,
                });
            }
        }
    }

    // Add `DISKZ=1` material discontinuation follow-up edges into the combined DAG!
    for ((part_id, plant_id), p_master) in &part_map {
        if let (Some(_disc_date), Some(followup_id)) =
            (p_master.discontinuation_date, &p_master.followup_part)
        {
            let followup_node = (followup_id.clone(), plant_id.clone());
            explicit_nodes.insert(followup_node.clone());
            dag_edges.push(MultiPlantDagEdge {
                from: (part_id.clone(), plant_id.clone()),
                to: followup_node,
                kind: MultiPlantEdgeKind::Discontinuation,
                effective_qty_per: Decimal::ONE,
                fixed_qty: false,
            });
        }
    }

    let nodes_vec: Vec<(PartId, PlantId)> = explicit_nodes.into_iter().collect();
    let bom = MultiPlantBom::build(&nodes_vec, &dag_edges)?;

    // Index scheduled receipts strictly by `PlantPartKey`.
    let mut receipts_by_key: BTreeMap<PlantPartKey, Vec<ScheduledReceipt>> = BTreeMap::new();
    for r in &input.scheduled_receipts {
        let segment = input
            .receipt_segments
            .get(&r.id)
            .cloned()
            .unwrap_or(PlanningSegment::PlantUnrestricted);
        let key = PlantPartKey {
            part_id: r.part_id.clone(),
            plant_id: r.plant.clone(),
            segment,
        };
        receipts_by_key.entry(key).or_default().push(r.clone());
    }

    // Net `SOBSL=40` cross-plant `in_transit_stock` as incoming StockTransferOrder receipts
    // arriving at destination plant after transit lead time (or planning_date if non-transfer).
    for ((part_id, dest_plant), &transit_qty) in &input.in_transit_stock {
        if transit_qty <= Decimal::ZERO {
            continue;
        }
        let cal = input
            .plant_calendars
            .get(dest_plant)
            .unwrap_or(&input.calendar);
        let arrival_days = part_map
            .get(&(part_id.clone(), dest_plant.clone()))
            .map(|p| match p.make_or_buy {
                MakeOrBuyV2::Transfer { transit_days, .. } => i64::from(transit_days),
                _ => 0,
            })
            .unwrap_or(0);
        let due_date = if arrival_days > 0 {
            cal.add_working_days(input.planning_date, arrival_days)
        } else {
            input.planning_date
        };
        let key = PlantPartKey::unrestricted(part_id.clone(), dest_plant.clone());
        let transit_id = format!("IN-TRANSIT-{}-{}", dest_plant.0, part_id.0);
        let list = receipts_by_key.entry(key).or_default();
        if !list.iter().any(|r| r.id == transit_id) {
            list.push(ScheduledReceipt {
                id: transit_id,
                part_id: part_id.clone(),
                plant: dest_plant.clone(),
                source: SupplySource::StockTransferOrder,
                due_date,
                qty: transit_qty,
            });
        }
    }

    // Index firmed planned orders strictly by `PlantPartKey`.
    let mut firmed_by_key: BTreeMap<PlantPartKey, Vec<PlannedOrder>> = BTreeMap::new();
    for f in &input.firmed_planned_orders {
        let segment = input
            .firmed_order_segments
            .get(&f.id)
            .cloned()
            .unwrap_or(PlanningSegment::PlantUnrestricted);
        let key = PlantPartKey {
            part_id: f.part_id.clone(),
            plant_id: f.plant.clone(),
            segment,
        };
        firmed_by_key.entry(key).or_default().push(f.clone());
    }

    // Index independent demands & open `RESB` work-order reservations strictly by `PlantPartKey`.
    let mut initial_demands: BTreeMap<PlantPartKey, Vec<DemandSlot>> = BTreeMap::new();
    for d in &input.independent_demands {
        let strategy = part_map
            .get(&(d.part_id.clone(), d.plant.clone()))
            .map(|p| p.planning_strategy)
            .unwrap_or(PlanningStrategy::Mts10);
        let segment = if let Some(explicit) = input.demand_segments.get(&d.id) {
            explicit.clone()
        } else {
            resolve_independent_demand_segment(
                d,
                strategy,
                input.isolate_wbs_segments,
                &input.segment_initial_stock,
            )
        };
        let key = PlantPartKey {
            part_id: d.part_id.clone(),
            plant_id: d.plant.clone(),
            segment,
        };
        initial_demands.entry(key).or_default().push(DemandSlot {
            date: d.due_date,
            qty: d.qty,
            reference_id: d.id.clone(),
            is_independent: true,
            is_reservation: false,
            is_by_product_supply: false,
            source: d.source.clone(),
            parent_planned_order_id: None,
            parent_part_id: None,
            root_demand_id: d.id.clone(),
            root_source: d.source.clone(),
            root_part_id: d.part_id.clone(),
            root_due_date: d.due_date,
            level: 0,
        });
    }

    for res in &input.wo_reservations {
        if res.open_qty <= Decimal::ZERO {
            continue;
        }
        let key = PlantPartKey {
            part_id: res.part_id.clone(),
            plant_id: res.plant.clone(),
            segment: res.segment.clone(),
        };
        let root_source = match &res.segment {
            PlanningSegment::ProjectWbs(w) => DemandSource::Wbs(bomcad_erp_core::WbsId::new(w)),
            _ => DemandSource::SalesOrder,
        };
        initial_demands.entry(key).or_default().push(DemandSlot {
            date: res.required_date,
            qty: res.open_qty,
            reference_id: res.source.reference(),
            is_independent: false,
            is_reservation: true,
            is_by_product_supply: false,
            source: root_source.clone(),
            parent_planned_order_id: Some(res.source.order_id().to_owned()),
            parent_part_id: None,
            root_demand_id: res.source.order_id().to_owned(),
            root_source,
            root_part_id: res.part_id.clone(),
            root_due_date: res.required_date,
            level: 1,
        });
    }

    Ok(CompiledMrpPlan {
        planning_date: input.planning_date,
        calendar: input.calendar.clone(),
        plant_calendars: input.plant_calendars.clone(),
        rescheduling_horizon_days: input.rescheduling_horizon_days,
        isolate_wbs_segments: input.isolate_wbs_segments,
        bom,
        part_map,
        declared_plants_by_part,
        legacy_initial_stock: input.initial_stock.clone(),
        plant_initial_stock: input.plant_initial_stock.clone(),
        plant_stock_declared_parts,
        segment_initial_stock: input.segment_initial_stock.clone(),
        receipts_by_key,
        firmed_by_key,
        initial_demands,
        transfer_targets,
        date_effective_bom_by_parent,
        batch_stock_by_node,
        source_list_by_node,
        quota_by_node,
        subcontractor_stock,
    })
}

fn resolve_independent_demand_segment(
    d: &crate::model::IndependentDemand,
    strategy: PlanningStrategy,
    isolate_wbs_segments: bool,
    segment_initial_stock: &BTreeMap<PlantPartKey, Decimal>,
) -> PlanningSegment {
    match (&d.source, strategy) {
        (DemandSource::SalesOrder, PlanningStrategy::Mto20) => {
            PlanningSegment::SalesOrderMto(d.id.clone())
        }
        (DemandSource::Wbs(wbs), PlanningStrategy::Mto20) => {
            PlanningSegment::ProjectWbs(wbs.0.clone())
        }
        (DemandSource::Wbs(wbs), _) => {
            let wbs_key = PlantPartKey::project_wbs(d.part_id.clone(), d.plant.clone(), &wbs.0);
            if isolate_wbs_segments || segment_initial_stock.contains_key(&wbs_key) {
                PlanningSegment::ProjectWbs(wbs.0.clone())
            } else {
                PlanningSegment::PlantUnrestricted
            }
        }
        _ => PlanningSegment::PlantUnrestricted,
    }
}

fn resolve_initial_on_hand(plan: &CompiledMrpPlan, key: &PlantPartKey) -> Decimal {
    if let Some(&q) = plan.segment_initial_stock.get(key) {
        return q;
    }
    if !key.segment.is_unrestricted() {
        // Strict MTO / Project WBS Q-Stock isolation: NEVER borrows from PlantUnrestricted!
        return Decimal::ZERO;
    }
    if let Some(&q) = plan
        .plant_initial_stock
        .get(&(key.part_id.clone(), key.plant_id.clone()))
    {
        return q;
    }
    // If ANY plant explicitly declared `plant_initial_stock` for this part, NEVER fall back
    // to legacy `initial_stock` (eliminates cross-plant stock teleportation!).
    if plan.plant_stock_declared_parts.contains(&key.part_id) {
        return Decimal::ZERO;
    }
    // Legacy `initial_stock` fallback ONLY if a single plant owns the part (or only for the
    // first declared plant when multiple plants declare the same part without `plant_initial_stock`,
    // so stock is never duplicated across plants).
    match plan.declared_plants_by_part.get(&key.part_id) {
        Some(plants) if plants.len() > 1 => {
            if plants.first() == Some(&key.plant_id) {
                plan.legacy_initial_stock
                    .get(&key.part_id)
                    .copied()
                    .unwrap_or(Decimal::ZERO)
            } else {
                Decimal::ZERO
            }
        }
        _ => plan
            .legacy_initial_stock
            .get(&key.part_id)
            .copied()
            .unwrap_or(Decimal::ZERO),
    }
}

pub(crate) fn plan_node_at_level(
    plan: &CompiledMrpPlan,
    node_idx: u32,
    level: u32,
    mut incoming_by_segment: BTreeMap<PlanningSegment, Vec<DemandSlot>>,
) -> ErpResult<NodePlanOutcome> {
    let (part_id, plant_id) = plan.bom.idx_to_node[node_idx as usize].clone();
    let part = plan
        .part_map
        .get(&(part_id.clone(), plant_id.clone()))
        .cloned()
        .unwrap_or_else(|| MrpPartV2 {
            part_id: part_id.clone(),
            plant: plant_id.clone(),
            lead_days: 0,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuyV2::Buy,
            unit_cost: Decimal::ZERO,
            mrp_type: MrpType::Pd,
            mrp_controller: None,
            planning_strategy: PlanningStrategy::Mts10,
            min_lot_size: None,
            max_lot_size: None,
            safety_time_days: 0,
            gr_processing_days: 0,
            planning_time_fence_days: 0,
            assembly_scrap_pct: Decimal::ZERO,
            is_phantom: false,
            subcontract_vendor: None,
            discontinuation_date: None,
            followup_part: None,
            lot_sizing_policy: None,
            rounding_value: None,
            min_remaining_shelf_life_days: 0,
        });

    // Collect every active segment for `(part_id, plant_id)`.
    let mut segments: BTreeSet<PlanningSegment> = BTreeSet::new();
    segments.insert(PlanningSegment::PlantUnrestricted);
    for seg in incoming_by_segment.keys() {
        segments.insert(seg.clone());
    }
    for k in plan.segment_initial_stock.keys() {
        if k.part_id == part_id && k.plant_id == plant_id {
            segments.insert(k.segment.clone());
        }
    }
    for k in plan.receipts_by_key.keys() {
        if k.part_id == part_id && k.plant_id == plant_id {
            segments.insert(k.segment.clone());
        }
    }
    for k in plan.firmed_by_key.keys() {
        if k.part_id == part_id && k.plant_id == plant_id {
            segments.insert(k.segment.clone());
        }
    }

    let mut outcome = NodePlanOutcome {
        part_id: part_id.clone(),
        plant_id: plant_id.clone(),
        controller: part.mrp_controller.clone(),
        planned_orders: Vec::new(),
        pegging_links: Vec::new(),
        supply_pegging_links: Vec::new(),
        exceptions: Vec::new(),
        md04_lists: Vec::new(),
        outgoing_demands: Vec::new(),
        firmed_order_ids: Vec::new(),
        order_segments: Vec::new(),
        subcontract_orders: Vec::new(),
        forecast_consumptions: Vec::new(),
        discontinuation_transfers: Vec::new(),
        rescheduled_receipts: Vec::new(),
        by_product_receipts: Vec::new(),
        alt_item_allocations: Vec::new(),
        vendor_sourcing_plans: Vec::new(),
        planned_order_vendors: Vec::new(),
        blocked_sourcing_errors: Vec::new(),
        expired_batch_exclusions: Vec::new(),
        planned_spend: Decimal::ZERO,
        had_negative_projected_stock: false,
    };

    for segment in segments {
        let key = PlantPartKey {
            part_id: part_id.clone(),
            plant_id: plant_id.clone(),
            segment: segment.clone(),
        };
        let demands_in = incoming_by_segment.remove(&segment).unwrap_or_default();
        plan_single_segment(plan, node_idx, level, &part, &key, demands_in, &mut outcome)?;
    }

    if outcome.had_negative_projected_stock {
        outcome
            .exceptions
            .retain(|e| e.kind != MrpExceptionKind::Defer);
        outcome
            .rescheduled_receipts
            .retain(|r| r.action != MrpExceptionKind::Defer);
        for (_, md04) in &mut outcome.md04_lists {
            for row in &mut md04.rows {
                row.exception_kinds.retain(|k| *k != MrpExceptionKind::Defer);
            }
        }
    }

    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
fn plan_single_segment(
    plan: &CompiledMrpPlan,
    node_idx: u32,
    level: u32,
    part: &MrpPartV2,
    key: &PlantPartKey,
    incoming_slots: Vec<DemandSlot>,
    outcome: &mut NodePlanOutcome,
) -> ErpResult<()> {
    let cal = plan.calendar_for_plant(&part.plant);

    // Separate incoming planned by-product supply credits (SAP 531) from real demands.
    let mut demands: Vec<DemandSlot> = Vec::with_capacity(incoming_slots.len());
    let mut receipts = plan.receipts_by_key.get(key).cloned().unwrap_or_default();
    for slot in incoming_slots {
        if slot.is_by_product_supply {
            if slot.qty > Decimal::ZERO {
                receipts.push(ScheduledReceipt {
                    id: slot.reference_id,
                    part_id: part.part_id.clone(),
                    plant: part.plant.clone(),
                    source: SupplySource::ByProduct531,
                    due_date: slot.date,
                    qty: slot.qty,
                });
            }
        } else {
            demands.push(slot);
        }
    }
    receipts.sort_by(|a, b| a.due_date.cmp(&b.due_date).then_with(|| a.id.cmp(&b.id)));

    // Resolve initial on-hand and optional FEFO batch expiry pool (`VFDAT` + `MHDRZ`) on PlantUnrestricted.
    let mut fefo_batches: Vec<(String, Decimal, Option<NaiveDate>)> = Vec::new();
    let initial_on_hand = if key.segment.is_unrestricted()
        && let Some(batches) = plan
            .batch_stock_by_node
            .get(&(part.part_id.clone(), part.plant.clone()))
    {
        let mut usable_total = Decimal::ZERO;
        for b in batches {
            let qty = b.unrestricted_qty.max(Decimal::ZERO);
            if qty <= Decimal::ZERO {
                continue;
            }
            if let Some(vfdat) = b.vfdat {
                let rem_days = (vfdat - plan.planning_date).num_days();
                if rem_days < i64::from(part.min_remaining_shelf_life_days) {
                    outcome.expired_batch_exclusions.push(BatchExpiryExclusion {
                        part_id: part.part_id.clone(),
                        plant: part.plant.clone(),
                        batch_id: b.batch_id.clone(),
                        excluded_qty: qty,
                        vfdat,
                        demand_date: plan.planning_date,
                        min_remaining_shelf_life_days: part.min_remaining_shelf_life_days,
                    });
                    continue;
                }
            }
            usable_total = usable_total.checked_add(qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing usable batch stock for '{}'",
                    part.part_id
                ))
            })?;
            fefo_batches.push((b.batch_id.clone(), qty, b.vfdat));
        }
        usable_total
    } else {
        resolve_initial_on_hand(plan, key)
    };

    let mut firmed_orders = plan.firmed_by_key.get(key).cloned().unwrap_or_default();
    firmed_orders.sort_by(|a, b| a.due_date.cmp(&b.due_date).then_with(|| a.id.cmp(&b.id)));

    // Only safety stock on PlantUnrestricted segment; MTO/WBS segments have 0 safety stock.
    let seg_safety_stock = if key.segment.is_unrestricted() {
        part.safety_stock
    } else {
        Decimal::ZERO
    };

    // 1. Strategy 40 (`PlanningWithFinalAssembly40`): consume Forecast (PIR) against Sales Orders
    //    within `[so_date - backward_days, so_date + forward_days]` working days!
    if key.segment.is_unrestricted() {
        if let PlanningStrategy::PlanningWithFinalAssembly40 {
            backward_days,
            forward_days,
        } = part.planning_strategy
        {
            let consumptions = apply_strategy_40_consumption(
                &part.part_id,
                &part.plant,
                cal,
                backward_days,
                forward_days,
                &mut demands,
            )?;
            outcome.forecast_consumptions.extend(consumptions);
        }
    }

    demands.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| a.root_demand_id.cmp(&b.root_demand_id))
            .then_with(|| a.reference_id.cmp(&b.reference_id))
    });

    // 2. SAP `ND` (No Planning): emit visibility-only MD04 with zero newly generated orders.
    if matches!(part.mrp_type, MrpType::NdNoPlanning) {
        for f in &firmed_orders {
            outcome.firmed_order_ids.push(f.id.clone());
            outcome
                .order_segments
                .push((f.id.clone(), key.segment.clone()));
            outcome.planned_spend = outcome
                .planned_spend
                .checked_add(f.estimated_cost)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow summing firmed order cost for '{}'",
                        part.part_id
                    ))
                })?;
        }
        let md04 = build_md04_list(
            part,
            &key.segment,
            level,
            plan.planning_date,
            initial_on_hand,
            &receipts,
            &demands,
            &firmed_orders,
            &[],
        )?;
        outcome.md04_lists.push((key.clone(), md04));
        outcome.planned_orders.extend(firmed_orders);
        return Ok(());
    }

    // 3. SAP `SOBSL=50` Phantom Assembly Blow-Through:
    //    Consumes residual stock if any, emits ZERO planned orders for the phantom itself,
    //    and blows uncovered requirements straight through to BOM children on the SAME date!
    if part.is_phantom {
        let mut avail = initial_on_hand.max(Decimal::ZERO);
        for r in &receipts {
            avail = avail.checked_add(r.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing phantom receipts for '{}'",
                    part.part_id
                ))
            })?;
        }
        let children = &plan.bom.bom_children[node_idx as usize];
        let dated = plan
            .date_effective_bom_by_parent
            .get(&(part.part_id.clone(), part.plant.clone()));
        let mut fixed_orders = BTreeSet::new();
        for dem in &demands {
            let covered = avail.min(dem.qty);
            avail -= covered;
            let uncovered = dem.qty - covered;
            if uncovered > Decimal::ZERO {
                for (index, &(child_idx, eff_qty_per, fixed_qty)) in children.iter().enumerate() {
                    if dated
                        .and_then(|lines| lines.get(index))
                        .is_some_and(|line| !line.is_active_on(dem.date))
                    {
                        continue;
                    }
                    let order = dem
                        .parent_planned_order_id
                        .as_deref()
                        .unwrap_or(&dem.reference_id);
                    if fixed_qty && !fixed_orders.insert((order, index)) {
                        continue;
                    }
                    let (child_part, child_plant) = &plan.bom.idx_to_node[child_idx as usize];
                    let count = if fixed_qty { Decimal::ONE } else { uncovered };
                    let child_qty = count.checked_mul(eff_qty_per).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow blowing through phantom {} -> {}",
                            part.part_id, child_part
                        ))
                    })?;
                    if child_qty > Decimal::ZERO {
                        let child_seg = resolve_child_segment(
                            plan,
                            child_part,
                            child_plant,
                            &key.segment,
                        );
                        outcome.outgoing_demands.push((
                            PlantPartKey {
                                part_id: child_part.clone(),
                                plant_id: child_plant.clone(),
                                segment: child_seg,
                            },
                            DemandSlot {
                                date: dem.date,
                                qty: child_qty,
                                reference_id: dem.reference_id.clone(),
                                is_independent: false,
                                is_reservation: false,
                                is_by_product_supply: false,
                                source: dem.root_source.clone(),
                                parent_planned_order_id: dem.parent_planned_order_id.clone(),
                                parent_part_id: dem
                                    .parent_part_id
                                    .clone()
                                    .or_else(|| Some(part.part_id.clone())),
                                root_demand_id: dem.root_demand_id.clone(),
                                root_source: dem.root_source.clone(),
                                root_part_id: dem.root_part_id.clone(),
                                root_due_date: dem.root_due_date,
                                level: dem.level,
                            },
                        ));
                    }
                }
            }
        }
        let md04 = build_md04_list(
            part,
            &key.segment,
            level,
            plan.planning_date,
            initial_on_hand,
            &receipts,
            &demands,
            &[],
            &[],
        )?;
        outcome.md04_lists.push((key.clone(), md04));
        return Ok(());
    }

    let scrap_factor = Decimal::ONE
        .checked_add(part.assembly_scrap_pct)
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing assembly scrap factor for '{}'",
                part.part_id
            ))
        })?;
    let effective_lead_days = part.effective_lead_days();
    let effective_policy = part.effective_lot_sizing_policy();
    let fence_end = if part.planning_time_fence_days > 0 {
        Some(cal.add_working_days(plan.planning_date, part.planning_time_fence_days))
    } else {
        None
    };
    let first_post_fence_day = fence_end.map(|fe| cal.add_working_days(fe, 1));

    let mut part_exceptions: Vec<MrpException> = Vec::new();
    let mut part_planned_orders: Vec<PlannedOrder> = Vec::new();
    let mut used_order_ids: BTreeSet<String> = BTreeSet::new();
    let mut seq_by_due_date: BTreeMap<NaiveDate, u32> = BTreeMap::new();

    for f in &firmed_orders {
        used_order_ids.insert(f.id.clone());
        outcome.firmed_order_ids.push(f.id.clone());
        outcome
            .order_segments
            .push((f.id.clone(), key.segment.clone()));
        outcome.planned_spend = outcome
            .planned_spend
            .checked_add(f.estimated_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing firmed order cost for '{}'",
                    part.part_id
                ))
            })?;
        part_planned_orders.push(f.clone());
    }

    // Track receipts for iterative rescheduling (and effective due date in FIFO pegging).
    let mut tracked_receipts: Vec<TrackedReceipt> = receipts
        .iter()
        .cloned()
        .map(|r| TrackedReceipt {
            effective_due_date: r.due_date,
            receipt: r,
            pulled_forward: false,
        })
        .collect();

    let mut tracked_firmed: Vec<TrackedFirmedOrder> = firmed_orders
        .iter()
        .cloned()
        .map(|order| TrackedFirmedOrder {
            effective_due_date: order.due_date,
            order,
            pulled_forward: false,
            credited_for_netting: false,
        })
        .collect();

    let mut total_expired_batch_qty = Decimal::ZERO;

    // 4. SAP `VB` Manual Reorder Point Planning:
    if let MrpType::VbReorderPoint { reorder_point } = part.mrp_type {
        let mut available = initial_on_hand;
        for r in &receipts {
            available = available.checked_add(r.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing VB receipts for '{}'",
                    part.part_id
                ))
            })?;
        }
        for f in &firmed_orders {
            available = available.checked_add(f.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing VB firmed orders for '{}'",
                    part.part_id
                ))
            })?;
        }
        for d in &demands {
            if d.is_reservation {
                available = available.checked_sub(d.qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow subtracting VB reservations for '{}'",
                        part.part_id
                    ))
                })?;
            }
        }
        if initial_on_hand < seg_safety_stock {
            let init_def = seg_safety_stock.checked_sub(initial_on_hand).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow computing VB initial safety-stock deficit for '{}'",
                    part.part_id
                ))
            })?;
            part_exceptions.push(MrpException {
                part_id: part.part_id.clone(),
                kind: MrpExceptionKind::SafetyStockBreach,
                reference_id: "INITIAL_STOCK".into(),
                date: plan.planning_date,
                recommended_date: Some(cal.add_working_days(plan.planning_date, effective_lead_days)),
                qty: init_def,
                message: format!(
                    "Stock on hand ({}) is below safety stock ({})",
                    initial_on_hand.normalize(),
                    seg_safety_stock.normalize()
                ),
                plant: Some(part.plant.clone()),
                segment: key.segment.clone(),
                sap_exception_group: stock_exception_group(initial_on_hand),
            });
        }
        let target_level = reorder_point.max(seg_safety_stock);
        if available < target_level {
            let deficit = target_level.checked_sub(available).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow computing VB reorder deficit for '{}'",
                    part.part_id
                ))
            })?;
            let base_req = match effective_policy {
                LotSizingPolicy::ReplenishToMax { max_stock_level } => {
                    max_stock_level.checked_sub(available).unwrap_or(deficit).max(deficit)
                }
                _ => deficit,
            };
            let gross_req = base_req.checked_mul(scrap_factor).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow applying assembly scrap in VB for '{}'",
                    part.part_id
                ))
            })?;
            let lots = apply_lot_sizing_policy_lots(
                match effective_policy {
                    LotSizingPolicy::ReplenishToMax { .. } => LotSizingPolicy::LotForLot,
                    other => other,
                },
                gross_req,
                plan.planning_date,
                &[],
                cal,
                available,
                part.min_lot_size,
                part.max_lot_size,
                part.rounding_value,
            )?;
            let raw_due = cal.add_working_days(plan.planning_date, effective_lead_days);
            let actual_due = match (fence_end, first_post_fence_day) {
                (Some(fe), Some(post)) if raw_due <= fe => post,
                _ => raw_due,
            };
            let start_date = cal.sub_working_days(actual_due, effective_lead_days);
            let kind = planned_order_kind(&part.make_or_buy);
            for lot_qty in lots {
                emit_planned_order_with_sourcing(
                    plan,
                    part,
                    key,
                    level,
                    &kind,
                    lot_qty,
                    start_date,
                    actual_due,
                    false,
                    plan.planning_date,
                    actual_due,
                    effective_lead_days,
                    deficit,
                    &mut seq_by_due_date,
                    &mut used_order_ids,
                    &mut part_planned_orders,
                    &mut part_exceptions,
                    outcome,
                )?;
            }
        }
    } else {
        // 5. Standard SAP `PD` time-phased netting with iterative `OMDU` rescheduling,
        //    `FXHOR` planning time fence, `SHZET` safety time, `WEBAZ` GR processing,
        //    `AUSSS` assembly scrap, `DISKZ=1` discontinuation, and discrete `FX`/`BSTMA` splitting!

        // 5.1 Past-due checks on open scheduled receipts and demands.
        for r in &receipts {
            if r.due_date < plan.planning_date {
                part_exceptions.push(MrpException {
                    part_id: part.part_id.clone(),
                    kind: MrpExceptionKind::PastDue,
                    reference_id: r.id.clone(),
                    date: r.due_date,
                    recommended_date: Some(plan.planning_date),
                    qty: r.qty,
                    message: format!(
                        "Receipt '{}' was due {} and has not come in",
                        r.id, r.due_date
                    ),
                    plant: Some(part.plant.clone()),
                    segment: key.segment.clone(),
                    sap_exception_group: 3,
                });
            }
        }
        for d in &demands {
            if d.date < plan.planning_date {
                part_exceptions.push(MrpException {
                    part_id: part.part_id.clone(),
                    kind: MrpExceptionKind::PastDue,
                    reference_id: d.reference_id.clone(),
                    date: d.date,
                    recommended_date: Some(plan.planning_date),
                    qty: d.qty,
                    message: if d.is_reservation && d.reference_id == d.root_demand_id {
                        format!("Transfer {} was due to ship {}.", d.root_demand_id, d.date)
                    } else {
                        format!("{} still needs these parts from {}.", d.root_demand_id, d.date)
                    },
                    plant: Some(part.plant.clone()),
                    segment: key.segment.clone(),
                    sap_exception_group: 2,
                });
            }
        }

        // 5.2 Collect sorted distinct event dates & validate date-bucket sums for overflow.
        let mut dates: BTreeSet<NaiveDate> = BTreeSet::new();
        for r in &receipts {
            dates.insert(r.due_date);
        }
        for f in &firmed_orders {
            dates.insert(f.due_date);
        }
        for d in &demands {
            dates.insert(d.date);
        }
        if initial_on_hand < seg_safety_stock {
            dates.insert(plan.planning_date);
        }

        let mut receipts_by_date_check: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
        let mut firmed_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
        let mut demands_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
        for r in &receipts {
            let entry = receipts_by_date_check.entry(r.due_date).or_default();
            *entry = entry.checked_add(r.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing scheduled receipts for part '{}'",
                    part.part_id
                ))
            })?;
        }
        for f in &firmed_orders {
            let entry = firmed_by_date.entry(f.due_date).or_default();
            *entry = entry.checked_add(f.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing firmed orders for part '{}'",
                    part.part_id
                ))
            })?;
        }
        for d in &demands {
            let entry = demands_by_date.entry(d.date).or_default();
            *entry = entry.checked_add(d.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow summing demands for part '{}'",
                    part.part_id
                ))
            })?;
        }

        let mut bucket_net_changes: Vec<(NaiveDate, Decimal)> = Vec::with_capacity(dates.len());
        for &dt in &dates {
            let sup_r = receipts_by_date_check
                .get(&dt)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let sup_f = firmed_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
            let dem = demands_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
            let net = sup_r
                .checked_add(sup_f)
                .and_then(|v| v.checked_sub(dem))
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow computing net bucket delta for part '{}'",
                        part.part_id
                    ))
                })?;
            bucket_net_changes.push((dt, net));
        }

        // 5.3 Initial safety stock breach check.
        let mut ss_breach_dates: BTreeSet<NaiveDate> = BTreeSet::new();
        if initial_on_hand < seg_safety_stock {
            let initial_deficit = seg_safety_stock.checked_sub(initial_on_hand).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow computing initial safety-stock deficit for part '{}'",
                    part.part_id
                ))
            })?;
            ss_breach_dates.insert(plan.planning_date);
            part_exceptions.push(MrpException {
                part_id: part.part_id.clone(),
                kind: MrpExceptionKind::SafetyStockBreach,
                reference_id: "INITIAL_STOCK".into(),
                date: plan.planning_date,
                recommended_date: Some(cal.add_working_days(plan.planning_date, effective_lead_days)),
                qty: initial_deficit,
                message: format!(
                    "Stock on hand ({}) is below safety stock ({})",
                    initial_on_hand.normalize(),
                    seg_safety_stock.normalize()
                ),
                plant: Some(part.plant.clone()),
                segment: key.segment.clone(),
                sap_exception_group: stock_exception_group(initial_on_hand),
            });
        }

        // 5.4 Chronological netting + iterative `OMDU` expedite rescheduling + FEFO batch expiry.
        let mut had_negative_projected_stock = initial_on_hand < Decimal::ZERO;
        let mut firm_balance = initial_on_hand;
        for &(_, net) in &bucket_net_changes {
            if let Some(next_firm) = firm_balance.checked_add(net) {
                firm_balance = next_firm;
                if firm_balance < Decimal::ZERO {
                    had_negative_projected_stock = true;
                    break;
                }
            }
        }
        let mut projected = initial_on_hand;
        let mut deferred_fence_supply = Decimal::ZERO;
        let mut fence_supply_applied = false;
        let mut deferred_firmed_supply = Decimal::ZERO;
        let mut deferred_pulled_firmed: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
        let kind = planned_order_kind(&part.make_or_buy);

        for &dt in &dates {
            if let Some(post_day) = first_post_fence_day {
                if !fence_supply_applied && dt >= post_day && deferred_fence_supply > Decimal::ZERO
                {
                    projected = projected.checked_add(deferred_fence_supply).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow applying post-fence supply for '{}'",
                            part.part_id
                        ))
                    })?;
                    deferred_fence_supply = Decimal::ZERO;
                    fence_supply_applied = true;
                }
            }
            if !deferred_pulled_firmed.is_empty() {
                let matured_dates: Vec<NaiveDate> = deferred_pulled_firmed
                    .range(..=dt)
                    .map(|(&d, _)| d)
                    .collect();
                for arrived_dt in matured_dates {
                    if let Some(arrived_qty) = deferred_pulled_firmed.remove(&arrived_dt) {
                        projected = projected.checked_add(arrived_qty).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow applying expedited firmed supply for '{}'",
                                part.part_id
                            ))
                        })?;
                        deferred_firmed_supply = deferred_firmed_supply.saturating_sub(arrived_qty);
                    }
                }
            }

            // Expire any remaining FEFO batches whose `VFDAT` fails `dt + MHDRZ`.
            if !fefo_batches.is_empty() {
                for (batch_id, rem_qty, vfdat_opt) in &mut fefo_batches {
                    if *rem_qty <= Decimal::ZERO {
                        continue;
                    }
                    if let Some(vfdat) = *vfdat_opt {
                        let rem_days = (vfdat - dt).num_days();
                        if rem_days < i64::from(part.min_remaining_shelf_life_days) {
                            let expired = *rem_qty;
                            *rem_qty = Decimal::ZERO;
                            total_expired_batch_qty =
                                total_expired_batch_qty.saturating_add(expired);
                            projected = projected.checked_sub(expired).ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "numeric overflow deducting expired batch '{}' for '{}'",
                                    batch_id, part.part_id
                                ))
                            })?;
                            outcome.expired_batch_exclusions.push(BatchExpiryExclusion {
                                part_id: part.part_id.clone(),
                                plant: part.plant.clone(),
                                batch_id: batch_id.clone(),
                                excluded_qty: expired,
                                vfdat,
                                demand_date: dt,
                                min_remaining_shelf_life_days: part.min_remaining_shelf_life_days,
                            });
                        }
                    }
                }
            }

            // Sum receipts arriving on `dt` that were NOT already expedited earlier.
            let mut sup_r = Decimal::ZERO;
            for tr in &tracked_receipts {
                if !tr.pulled_forward && tr.receipt.due_date == dt {
                    sup_r = sup_r.checked_add(tr.receipt.qty).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow summing receipts on {} for '{}'",
                            dt, part.part_id
                        ))
                    })?;
                }
            }
            let mut sup_f = Decimal::ZERO;
            let mut arrived_credited_firmed = Decimal::ZERO;
            for tf in &tracked_firmed {
                if !tf.pulled_forward && tf.order.due_date == dt {
                    sup_f = sup_f.checked_add(tf.order.qty).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow summing firmed orders on {} for '{}'",
                            dt, part.part_id
                        ))
                    })?;
                    if tf.credited_for_netting {
                        arrived_credited_firmed = arrived_credited_firmed
                            .checked_add(tf.order.qty)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "numeric overflow settling credited firmed orders on {} for '{}'",
                                    dt, part.part_id
                                ))
                            })?;
                    }
                }
            }
            if arrived_credited_firmed > Decimal::ZERO {
                deferred_firmed_supply =
                    deferred_firmed_supply.saturating_sub(arrived_credited_firmed);
            }
            let dem = demands_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);

            // Consume FEFO batches first against demand on `dt`.
            if dem > Decimal::ZERO && !fefo_batches.is_empty() {
                let mut to_consume = dem;
                for (_, rem_qty, _) in &mut fefo_batches {
                    if to_consume <= Decimal::ZERO {
                        break;
                    }
                    if *rem_qty > Decimal::ZERO {
                        let take = to_consume.min(*rem_qty);
                        *rem_qty -= take;
                        to_consume -= take;
                    }
                }
            }

            projected = projected
                .checked_add(sup_r)
                .and_then(|v| v.checked_add(sup_f))
                .and_then(|v| v.checked_sub(dem))
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow updating projected stock for part '{}'",
                        part.part_id
                    ))
                })?;

            let effective_projected = projected
                .checked_add(deferred_fence_supply)
                .and_then(|v| v.checked_add(deferred_firmed_supply))
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow computing effective projected stock for '{}'",
                        part.part_id
                    ))
                })?;

            if projected < Decimal::ZERO || effective_projected < Decimal::ZERO {
                had_negative_projected_stock = true;
            }

            if effective_projected < seg_safety_stock {
                let initial_effective_projected = effective_projected;
                let initial_deficit =
                    seg_safety_stock.checked_sub(effective_projected).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow computing net requirement for part '{}'",
                            part.part_id
                        ))
                    })?;
                let mut deficit = initial_deficit;

                // Iterative `OMDU` Expedite: pull forward open scheduled receipts within
                // `rescheduling_horizon_days` to cover `deficit` and suppress duplicate PLOs!
                if plan.rescheduling_horizon_days > 0 {
                    let horizon_end =
                        cal.add_working_days(dt, plan.rescheduling_horizon_days as i64);
                    for tr in &mut tracked_receipts {
                        if deficit <= Decimal::ZERO {
                            break;
                        }
                        if tr.pulled_forward {
                            continue;
                        }
                        if tr.receipt.due_date > dt && tr.receipt.due_date <= horizon_end {
                            tr.pulled_forward = true;
                            tr.effective_due_date = dt;
                            let orig_dt = tr.receipt.due_date;
                            let r_qty = tr.receipt.qty;
                            if let Some((_, net_delta)) =
                                bucket_net_changes.iter_mut().find(|(d, _)| *d == orig_dt)
                            {
                                *net_delta = net_delta.saturating_sub(r_qty);
                            }
                            part_exceptions.push(MrpException {
                                part_id: part.part_id.clone(),
                                kind: MrpExceptionKind::Expedite,
                                reference_id: tr.receipt.id.clone(),
                                date: orig_dt,
                                recommended_date: Some(dt),
                                qty: r_qty,
                                message: format!(
                                    "Bring '{}' forward from {} to {} to cover a shortage",
                                    tr.receipt.id, orig_dt, dt
                                ),
                                plant: Some(part.plant.clone()),
                                segment: key.segment.clone(),
                                sap_exception_group: 4,
                            });
                            outcome.rescheduled_receipts.push(RescheduledReceipt {
                                receipt_id: tr.receipt.id.clone(),
                                part_id: part.part_id.clone(),
                                plant: part.plant.clone(),
                                segment: key.segment.clone(),
                                original_due_date: orig_dt,
                                recommended_date: Some(dt),
                                action: MrpExceptionKind::Expedite,
                                qty: r_qty,
                            });
                            projected = projected.checked_add(r_qty).ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "numeric overflow applying expedited receipt for '{}'",
                                    part.part_id
                                ))
                            })?;
                            let next_eff = projected
                                .checked_add(deferred_fence_supply)
                                .and_then(|v| v.checked_add(deferred_firmed_supply))
                                .ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "numeric overflow recomputing effective balance for '{}'",
                                        part.part_id
                                    ))
                                })?;
                            deficit = if next_eff < seg_safety_stock {
                                seg_safety_stock.checked_sub(next_eff).ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "numeric overflow recomputing remaining deficit for '{}'",
                                        part.part_id
                                    ))
                                })?
                            } else {
                                Decimal::ZERO
                            };
                        }
                    }
                }

                // Pull forward future firmed planned orders only when an earlier arrival date
                // is feasible within lead time; defer un-expeditable firmed supply so projected
                // stock and shortage exceptions reflect the actual stockout window.
                let mut firmed_covered_shortage = false;
                let mut unexpeditable_firmed_ref: Option<(String, NaiveDate)> = None;
                if deficit > Decimal::ZERO && !tracked_firmed.is_empty() {
                    let firmed_horizon_days = if plan.rescheduling_horizon_days > 0 {
                        i64::from(plan.rescheduling_horizon_days).max(effective_lead_days)
                    } else {
                        effective_lead_days.max(14)
                    };
                    let firmed_horizon_end = cal.add_working_days(dt, firmed_horizon_days);
                    let earliest_feasible =
                        cal.add_working_days(plan.planning_date, effective_lead_days);
                    let cur_balance_before_firmed = projected
                        .checked_add(deferred_fence_supply)
                        .and_then(|v| v.checked_add(deferred_firmed_supply))
                        .ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow computing balance before firmed netting for '{}'",
                                part.part_id
                            ))
                        })?;
                    let mut remaining_stockout = if cur_balance_before_firmed < Decimal::ZERO {
                        -cur_balance_before_firmed
                    } else {
                        Decimal::ZERO
                    };

                    for tf in &mut tracked_firmed {
                        if deficit <= Decimal::ZERO {
                            break;
                        }
                        if tf.pulled_forward || tf.credited_for_netting {
                            continue;
                        }
                        if tf.order.due_date > dt && tf.order.due_date <= firmed_horizon_end {
                            let orig_dt = tf.order.due_date;
                            let f_qty = tf.order.qty;
                            let rec_date = dt.max(earliest_feasible);
                            let can_expedite =
                                tf.order.start_date > plan.planning_date && rec_date < orig_dt;
                            if let Some((_, net_delta)) =
                                bucket_net_changes.iter_mut().find(|(d, _)| *d == orig_dt)
                            {
                                *net_delta = net_delta.saturating_sub(f_qty);
                            }

                            if can_expedite {
                                tf.pulled_forward = true;
                                tf.effective_due_date = rec_date;
                                part_exceptions.push(MrpException {
                                    part_id: part.part_id.clone(),
                                    kind: MrpExceptionKind::Expedite,
                                    reference_id: tf.order.id.clone(),
                                    date: orig_dt,
                                    recommended_date: Some(rec_date),
                                    qty: f_qty,
                                    message: format!(
                                        "Bring firmed order '{}' forward from {} to {} to cover a shortage",
                                        tf.order.id, orig_dt, rec_date
                                    ),
                                    plant: Some(part.plant.clone()),
                                    segment: key.segment.clone(),
                                    sap_exception_group: 4,
                                });
                                if rec_date <= dt {
                                    projected = projected.checked_add(f_qty).ok_or_else(|| {
                                        ErpError::Validation(format!(
                                            "numeric overflow applying firmed order supply for '{}'",
                                            part.part_id
                                        ))
                                    })?;
                                    remaining_stockout = remaining_stockout.saturating_sub(f_qty);
                                } else {
                                    deferred_firmed_supply = deferred_firmed_supply
                                        .checked_add(f_qty)
                                        .ok_or_else(|| {
                                            ErpError::Validation(format!(
                                                "numeric overflow deferring expedited firmed supply for '{}'",
                                                part.part_id
                                            ))
                                        })?;
                                    let entry = deferred_pulled_firmed.entry(rec_date).or_default();
                                    *entry = entry.checked_add(f_qty).ok_or_else(|| {
                                        ErpError::Validation(format!(
                                            "numeric overflow recording expedited firmed arrival for '{}'",
                                            part.part_id
                                        ))
                                    })?;
                                    if remaining_stockout > Decimal::ZERO {
                                        let covered = remaining_stockout.min(f_qty);
                                        remaining_stockout -= covered;
                                        firmed_covered_shortage = true;
                                        part_exceptions.push(MrpException {
                                            part_id: part.part_id.clone(),
                                            kind: MrpExceptionKind::Shortage,
                                            reference_id: tf.order.id.clone(),
                                            date: dt,
                                            recommended_date: Some(rec_date),
                                            qty: covered,
                                            message: format!(
                                                "'{}' is short on {}; firmed order '{}', brought forward, arrives {} at the earliest",
                                                part.part_id, dt, tf.order.id, rec_date
                                            ),
                                            plant: Some(part.plant.clone()),
                                            segment: key.segment.clone(),
                                            sap_exception_group: 7,
                                        });
                                    } else if unexpeditable_firmed_ref.is_none() {
                                        unexpeditable_firmed_ref =
                                            Some((tf.order.id.clone(), rec_date));
                                    }
                                }
                            } else {
                                tf.credited_for_netting = true;
                                deferred_firmed_supply =
                                    deferred_firmed_supply.checked_add(f_qty).ok_or_else(|| {
                                        ErpError::Validation(format!(
                                            "numeric overflow deferring firmed order supply for '{}'",
                                            part.part_id
                                        ))
                                    })?;
                                if remaining_stockout > Decimal::ZERO {
                                    let covered = remaining_stockout.min(f_qty);
                                    remaining_stockout -= covered;
                                    firmed_covered_shortage = true;
                                    part_exceptions.push(MrpException {
                                        part_id: part.part_id.clone(),
                                        kind: MrpExceptionKind::Shortage,
                                        reference_id: tf.order.id.clone(),
                                        date: dt,
                                        recommended_date: Some(orig_dt),
                                        qty: covered,
                                        message: format!(
                                            "'{}' is short on {}; firmed order '{}' cannot arrive before {}",
                                            part.part_id, dt, tf.order.id, orig_dt
                                        ),
                                        plant: Some(part.plant.clone()),
                                        segment: key.segment.clone(),
                                        sap_exception_group: 7,
                                    });
                                } else if unexpeditable_firmed_ref.is_none() {
                                    unexpeditable_firmed_ref = Some((tf.order.id.clone(), orig_dt));
                                }
                            }

                            let next_eff = projected
                                .checked_add(deferred_fence_supply)
                                .and_then(|v| v.checked_add(deferred_firmed_supply))
                                .ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "numeric overflow recomputing effective balance for '{}'",
                                        part.part_id
                                    ))
                                })?;
                            deficit = if next_eff < seg_safety_stock {
                                seg_safety_stock.checked_sub(next_eff).ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "numeric overflow recomputing remaining deficit for '{}'",
                                        part.part_id
                                    ))
                                })?
                            } else {
                                Decimal::ZERO
                            };
                        }
                    }
                }

                // If expediting open PO(s) or crediting firmed orders covered the deficit, skip emitting a new order.
                if deficit <= Decimal::ZERO {
                    if firmed_covered_shortage {
                        ss_breach_dates.insert(dt);
                    } else if seg_safety_stock > Decimal::ZERO
                        && !ss_breach_dates.contains(&dt)
                        && let Some((firmed_id, arrival_dt)) = unexpeditable_firmed_ref
                    {
                        ss_breach_dates.insert(dt);
                        part_exceptions.push(MrpException {
                            part_id: part.part_id.clone(),
                            kind: MrpExceptionKind::SafetyStockBreach,
                            reference_id: firmed_id.clone(),
                            date: dt,
                            recommended_date: Some(arrival_dt),
                            qty: initial_deficit,
                            message: format!(
                                "{}; firmed order '{firmed_id}' arrives {arrival_dt}",
                                low_stock_words(initial_effective_projected, seg_safety_stock, dt)
                            ),
                            plant: Some(part.plant.clone()),
                            segment: key.segment.clone(),
                            sap_exception_group: stock_exception_group(initial_effective_projected),
                        });
                    }
                    continue;
                }

                // Check SAP `DISKZ=1` Discontinuation: on/after `discontinuation_date`, redirect
                // remaining uncovered requirement to `followup_part`!
                if let (Some(disc_date), Some(followup_id)) =
                    (part.discontinuation_date, &part.followup_part)
                {
                    if dt >= disc_date {
                        let root_sample = demands.iter().find(|d| d.date == dt);
                        let (root_id, root_src, root_part, root_due, lvl) =
                            if let Some(d) = root_sample {
                                (
                                    d.root_demand_id.clone(),
                                    d.root_source.clone(),
                                    d.root_part_id.clone(),
                                    d.root_due_date,
                                    d.level,
                                )
                            } else {
                                (
                                    format!("DISC:{}:{}", part.part_id, dt),
                                    DemandSource::Forecast,
                                    part.part_id.clone(),
                                    dt,
                                    0,
                                )
                            };
                        outcome.outgoing_demands.push((
                            PlantPartKey {
                                part_id: followup_id.clone(),
                                plant_id: part.plant.clone(),
                                segment: key.segment.clone(),
                            },
                            DemandSlot {
                                date: dt,
                                qty: deficit,
                                reference_id: format!("DISC-FROM:{}", part.part_id),
                                is_independent: false,
                                is_reservation: false,
                                is_by_product_supply: false,
                                source: root_src.clone(),
                                parent_planned_order_id: None,
                                parent_part_id: Some(part.part_id.clone()),
                                root_demand_id: root_id,
                                root_source: root_src,
                                root_part_id: root_part,
                                root_due_date: root_due,
                                level: lvl,
                            },
                        ));
                        outcome
                            .discontinuation_transfers
                            .push(DiscontinuationTransfer {
                                discontinued_part_id: part.part_id.clone(),
                                followup_part_id: followup_id.clone(),
                                plant: part.plant.clone(),
                                segment: key.segment.clone(),
                                demand_date: dt,
                                transferred_qty: deficit,
                            });
                        projected = projected.checked_add(deficit).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow recording discontinuation transfer for '{}'",
                                part.part_id
                            ))
                        })?;
                        continue;
                    }
                }

                // Compute lot-sized order quantities respecting `AUSSS` assembly scrap,
                // `HB`/`WB`/`MB`/`EX`/`FX`/`BSTRF` rounding, `BSTMI` min lot, and `BSTMA` max lot!
                let cur_eff_projected = projected
                    .checked_add(deferred_fence_supply)
                    .and_then(|v| v.checked_add(deferred_firmed_supply))
                    .unwrap_or(effective_projected);
                let (lots, exact_good_match_total) = match effective_policy {
                    LotSizingPolicy::PeriodOfSupply(_)
                    | LotSizingPolicy::WeeklyBucket
                    | LotSizingPolicy::MonthlyBucket
                    | LotSizingPolicy::ReplenishToMax { .. } => {
                        let good_total = apply_lot_sizing_policy(
                            effective_policy,
                            deficit,
                            dt,
                            &bucket_net_changes,
                            cal,
                            cur_eff_projected,
                        )?;
                        let gross_total = good_total.checked_mul(scrap_factor).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow applying assembly scrap to lot-sizing policy for '{}'",
                                part.part_id
                            ))
                        })?;
                        let split = apply_lot_sizing_policy_lots(
                            LotSizingPolicy::LotForLot,
                            gross_total,
                            dt,
                            &[],
                            cal,
                            cur_eff_projected,
                            part.min_lot_size,
                            part.max_lot_size,
                            part.rounding_value,
                        )?;
                        (split, Some((gross_total, good_total)))
                    }
                    other => {
                        let gross_req = deficit.checked_mul(scrap_factor).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow applying assembly scrap for '{}'",
                                part.part_id
                            ))
                        })?;
                        let split = apply_lot_sizing_policy_lots(
                            other,
                            gross_req,
                            dt,
                            &bucket_net_changes,
                            cal,
                            cur_eff_projected,
                            part.min_lot_size,
                            part.max_lot_size,
                            part.rounding_value,
                        )?;
                        (split, Some((gross_req, deficit)))
                    }
                };

                // Apply `SHZET` Safety Time and `FXHOR` Planning Time Fence!
                let target_due = if part.safety_time_days > 0 {
                    cal.sub_working_days(dt, part.safety_time_days)
                } else {
                    dt
                };
                let (actual_due, fenced) = match (fence_end, first_post_fence_day) {
                    (Some(fe), Some(post)) if target_due <= fe => (post, true),
                    _ => (target_due, false),
                };
                let start_date = cal.sub_working_days(actual_due, effective_lead_days);

                let mut total_gross_emitted = Decimal::ZERO;
                for lot_qty in &lots {
                    total_gross_emitted =
                        total_gross_emitted.checked_add(*lot_qty).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow summing discrete lots for '{}'",
                                part.part_id
                            ))
                        })?;
                }

                let remaining_good_to_credit =
                    if part.assembly_scrap_pct.is_zero() {
                        total_gross_emitted
                    } else if let Some((expected_gross, exact_good)) = exact_good_match_total {
                        if total_gross_emitted == expected_gross {
                            exact_good
                        } else {
                            (total_gross_emitted / scrap_factor).round_dp(6)
                        }
                    } else {
                        (total_gross_emitted / scrap_factor).round_dp(6)
                    };

                let plo_start_idx = part_planned_orders.len();
                for lot_qty in lots {
                    emit_planned_order_with_sourcing(
                        plan,
                        part,
                        key,
                        level,
                        &kind,
                        lot_qty,
                        start_date,
                        actual_due,
                        fenced,
                        dt,
                        target_due,
                        effective_lead_days,
                        deficit,
                        &mut seq_by_due_date,
                        &mut used_order_ids,
                        &mut part_planned_orders,
                        &mut part_exceptions,
                        outcome,
                    )?;
                }

                let first_emitted_plo_id = part_planned_orders
                    .get(plo_start_idx)
                    .map(|o| o.id.clone());
                if seg_safety_stock > Decimal::ZERO && !ss_breach_dates.contains(&dt) {
                    ss_breach_dates.insert(dt);
                    match first_emitted_plo_id {
                        Some(plo_id) => {
                            if !fenced
                                && start_date >= plan.planning_date
                                && !firmed_covered_shortage
                            {
                                part_exceptions.push(MrpException {
                                    part_id: part.part_id.clone(),
                                    kind: MrpExceptionKind::SafetyStockBreach,
                                    reference_id: plo_id,
                                    date: dt,
                                    recommended_date: None,
                                    qty: initial_deficit,
                                    message: low_stock_words(
                                        initial_effective_projected,
                                        seg_safety_stock,
                                        dt,
                                    ),
                                    plant: Some(part.plant.clone()),
                                    segment: key.segment.clone(),
                                    sap_exception_group: stock_exception_group(initial_effective_projected),
                                });
                            }
                        }
                        None => {
                            part_exceptions.push(MrpException {
                                part_id: part.part_id.clone(),
                                kind: MrpExceptionKind::SafetyStockBreach,
                                reference_id: format!("BUCKET-{dt}"),
                                date: dt,
                                recommended_date: None,
                                qty: initial_deficit,
                                message: low_stock_words(
                                    initial_effective_projected,
                                    seg_safety_stock,
                                    dt,
                                ),
                                plant: Some(part.plant.clone()),
                                segment: key.segment.clone(),
                                sap_exception_group: stock_exception_group(initial_effective_projected),
                            });
                        }
                    }
                }

                if fenced {
                    deferred_fence_supply = deferred_fence_supply
                        .checked_add(remaining_good_to_credit)
                        .ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow updating deferred fence supply for '{}'",
                                part.part_id
                            ))
                        })?;
                } else {
                    projected = projected
                        .checked_add(remaining_good_to_credit)
                        .ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow updating projected stock after planned order for '{}'",
                                part.part_id
                            ))
                        })?;
                }
            }
        }

        if had_negative_projected_stock {
            outcome.had_negative_projected_stock = true;
        }

        // 5.5 Post-netting iterative Defer & Cancel rescheduling analysis for non-expedited receipts.
        analyze_defer_and_cancel(
            part,
            &key.segment,
            seg_safety_stock,
            initial_on_hand,
            plan.planning_date,
            &tracked_receipts,
            &tracked_firmed,
            &part_planned_orders,
            &demands,
            had_negative_projected_stock,
            &mut part_exceptions,
            &mut outcome.rescheduled_receipts,
        )?;
    }

    part_planned_orders.sort_by(|a, b| a.due_date.cmp(&b.due_date).then_with(|| a.id.cmp(&b.id)));

    // 6. FIFO supply-to-demand pegging (across InitialStock, ScheduledReceipts, and PlannedOrders).
    let pegging_initial_on_hand = if total_expired_batch_qty > Decimal::ZERO {
        (initial_on_hand - total_expired_batch_qty).max(Decimal::ZERO)
    } else {
        initial_on_hand
    };
    let (part_pegging, part_supply_pegging) = compute_fifo_pegging(
        &part.part_id,
        &part.plant,
        pegging_initial_on_hand,
        &tracked_receipts,
        &tracked_firmed,
        &part_planned_orders,
        &demands,
    )?;

    // 7. Downstream dependent demand explosion:
    //    (a) `Make` OR `SOBSL=30` (`subcontract_vendor.is_some()`): explode BOM children!
    //        - Supports live per-order date-effective BOM + `ALPGR`/`EWAHR` splits
    //        - Emits negative BOM edges (`qty_per < 0`) as `ByProduct531` planned supply receipts
    //        - Nets `SOBSL=30` vendor `O`-stock (`AtSubcontractor`) cleanly before component demand!
    //    (b) `SOBSL=40` (`MakeOrBuyV2::Transfer { source_plant, transit_days }`): propagate STO demand!
    let mut links_by_plo: BTreeMap<&str, Vec<&PeggingLink>> = BTreeMap::new();
    for l in &part_pegging {
        links_by_plo
            .entry(l.planned_order_id.as_str())
            .or_default()
            .push(l);
    }

    let explodes_bom =
        matches!(part.make_or_buy, MakeOrBuyV2::Make) || part.subcontract_vendor.is_some();
    let live_de_edges = plan
        .date_effective_bom_by_parent
        .get(&(part.part_id.clone(), part.plant.clone()));
    let children = &plan.bom.bom_children[node_idx as usize];

    // Pre-load available `SOBSL=30` vendor `O`-stock for this subcontract vendor so it nets
    // across planned orders cleanly without double-counting.
    let mut remaining_o_stock: BTreeMap<PartId, Decimal> = BTreeMap::new();
    if let Some(vendor) = &part.subcontract_vendor {
        for ((comp_part, pl, v), &qty) in &plan.subcontractor_stock {
            if pl == &part.plant && v == vendor && qty > Decimal::ZERO {
                *remaining_o_stock.entry(comp_part.clone()).or_insert(Decimal::ZERO) += qty;
            }
        }
    }

    if explodes_bom
        && (live_de_edges.is_some() || !children.is_empty())
        && !part_planned_orders.is_empty()
    {
        for plo in &part_planned_orders {
            let pegged_list = links_by_plo.get(plo.id.as_str()).cloned().unwrap_or_default();
            let mut total_pegged = Decimal::ZERO;
            for l in &pegged_list {
                total_pegged = total_pegged.checked_add(l.pegged_qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow summing pegged qty for planned order '{}'",
                        plo.id
                    ))
                })?;
            }
            let unpegged_surplus = plo
                .qty
                .checked_sub(total_pegged)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow computing unpegged surplus for planned order '{}'",
                        plo.id
                    ))
                })?
                .max(Decimal::ZERO);

            let mut subcon_components: Vec<(PartId, Decimal)> = Vec::new();

            if let Some(de_edges) = live_de_edges {
                explode_live_date_effective_for_order(
                    plan,
                    part,
                    key,
                    plo,
                    de_edges,
                    &pegged_list,
                    unpegged_surplus,
                    &mut remaining_o_stock,
                    &mut subcon_components,
                    outcome,
                )?;
            } else {
                for &(child_idx, eff_qty_per, fixed_qty) in children {
                    let (child_part_id, child_plant_id) = &plan.bom.idx_to_node[child_idx as usize];
                    let child_seg =
                        resolve_child_segment(plan, child_part_id, child_plant_id, &key.segment);
                    let target_key = PlantPartKey {
                        part_id: child_part_id.clone(),
                        plant_id: child_plant_id.clone(),
                        segment: child_seg.clone(),
                    };

                    // Co-product / by-product yield (`qty_per < 0`): emit planned 531 supply receipt!
                    if eff_qty_per < Decimal::ZERO {
                        let yield_qty = plo.qty.checked_mul(eff_qty_per.abs()).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow exploding by-product {} -> {}",
                                part.part_id, child_part_id
                            ))
                        })?;
                        if yield_qty > Decimal::ZERO {
                            let bp_id = format!("BP531-{}-{}", plo.id, child_part_id.0);
                            outcome.by_product_receipts.push(ByProductPlannedReceipt {
                                id: bp_id.clone(),
                                source_order_id: plo.id.clone(),
                                parent_part_id: part.part_id.clone(),
                                part_id: child_part_id.clone(),
                                plant: child_plant_id.clone(),
                                segment: child_seg,
                                due_date: plo.due_date,
                                qty: yield_qty,
                            });
                            outcome.outgoing_demands.push((
                                target_key,
                                DemandSlot {
                                    date: plo.due_date,
                                    qty: yield_qty,
                                    reference_id: bp_id,
                                    is_independent: false,
                                    is_reservation: false,
                                    is_by_product_supply: true,
                                    source: DemandSource::Forecast,
                                    parent_planned_order_id: Some(plo.id.clone()),
                                    parent_part_id: Some(part.part_id.clone()),
                                    root_demand_id: plo.id.clone(),
                                    root_source: DemandSource::Forecast,
                                    root_part_id: part.part_id.clone(),
                                    root_due_date: plo.due_date,
                                    level: 0,
                                },
                            ));
                        }
                        continue;
                    }

                    let count = if fixed_qty { Decimal::ONE } else { plo.qty };
                    let total_comp_for_plo = count.checked_mul(eff_qty_per).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow exploding BOM demand {} -> {}",
                            part.part_id, child_part_id
                        ))
                    })?;

                    // `SOBSL=30`: net vendor `O`-stock cleanly before emitting component demand!
                    let mut o_stock_credit = if part.subcontract_vendor.is_some() {
                        if let Some(avail_o) = remaining_o_stock.get_mut(child_part_id) {
                            let used = total_comp_for_plo.min(*avail_o);
                            *avail_o -= used;
                            used
                        } else {
                            Decimal::ZERO
                        }
                    } else {
                        Decimal::ZERO
                    };
                    let net_comp_for_plo = (total_comp_for_plo - o_stock_credit).max(Decimal::ZERO);
                    if part.subcontract_vendor.is_some() && net_comp_for_plo > Decimal::ZERO {
                        subcon_components.push((child_part_id.clone(), net_comp_for_plo));
                    }

                    let fixed_shares = if fixed_qty {
                        let mut weights: Vec<_> =
                            pegged_list.iter().map(|link| link.pegged_qty).collect();
                        if unpegged_surplus > Decimal::ZERO {
                            weights.push(unpegged_surplus);
                        }
                        split_qty_by_weights(total_comp_for_plo, &weights)?
                    } else {
                        Vec::new()
                    };
                    let requirement = |index: usize, units: Decimal| {
                        if fixed_qty {
                            return Ok(fixed_shares[index]);
                        }
                        units.checked_mul(eff_qty_per).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow exploding BOM demand {} -> {}",
                                part.part_id, child_part_id
                            ))
                        })
                    };
                    for (index, link) in pegged_list.iter().enumerate() {
                        let raw_child_qty = requirement(index, link.pegged_qty)?;
                        let cover = o_stock_credit.min(raw_child_qty);
                        o_stock_credit -= cover;
                        let child_qty = raw_child_qty - cover;
                        if child_qty > Decimal::ZERO {
                            outcome.outgoing_demands.push((
                                target_key.clone(),
                                DemandSlot {
                                    date: plo.start_date,
                                    qty: child_qty,
                                    reference_id: plo.id.clone(),
                                    is_independent: false,
                                    is_reservation: false,
                                    is_by_product_supply: false,
                                    source: link.root_source.clone(),
                                    parent_planned_order_id: Some(plo.id.clone()),
                                    parent_part_id: Some(part.part_id.clone()),
                                    root_demand_id: link.root_demand_id.clone(),
                                    root_source: link.root_source.clone(),
                                    root_part_id: link.root_part_id.clone(),
                                    root_due_date: link.root_due_date,
                                    level: link.level + 1,
                                },
                            ));
                        }
                    }

                    if unpegged_surplus > Decimal::ZERO {
                        let raw_child_qty = requirement(pegged_list.len(), unpegged_surplus)?;
                        let cover = o_stock_credit.min(raw_child_qty);
                        o_stock_credit -= cover;
                        let child_qty = raw_child_qty - cover;
                        if child_qty > Decimal::ZERO {
                            let (root_id, root_src, root_part, root_due, lvl) =
                                if let Some(first) = pegged_list.first() {
                                    (
                                        first.root_demand_id.clone(),
                                        first.root_source.clone(),
                                        first.root_part_id.clone(),
                                        first.root_due_date,
                                        first.level + 1,
                                    )
                                } else {
                                    (
                                        format!("SAFETY-STOCK:{}", plo.id),
                                        DemandSource::Forecast,
                                        part.part_id.clone(),
                                        plo.due_date,
                                        1,
                                    )
                                };
                            outcome.outgoing_demands.push((
                                target_key,
                                DemandSlot {
                                    date: plo.start_date,
                                    qty: child_qty,
                                    reference_id: plo.id.clone(),
                                    is_independent: false,
                                    is_reservation: false,
                                    is_by_product_supply: false,
                                    source: root_src.clone(),
                                    parent_planned_order_id: Some(plo.id.clone()),
                                    parent_part_id: Some(part.part_id.clone()),
                                    root_demand_id: root_id,
                                    root_source: root_src,
                                    root_part_id: root_part,
                                    root_due_date: root_due,
                                    level: lvl,
                                },
                            ));
                        }
                    }
                }
            }

            if let Some(vendor) = &part.subcontract_vendor {
                outcome.subcontract_orders.push(SubcontractPlannedOrder {
                    planned_order_id: plo.id.clone(),
                    part_id: part.part_id.clone(),
                    plant: part.plant.clone(),
                    segment: key.segment.clone(),
                    vendor_id: vendor.clone(),
                    start_date: plo.start_date,
                    due_date: plo.due_date,
                    qty: plo.qty,
                    component_requirements: subcon_components,
                });
            }
        }
    } else if let Some(vendor) = &part.subcontract_vendor {
        for plo in &part_planned_orders {
            outcome.subcontract_orders.push(SubcontractPlannedOrder {
                planned_order_id: plo.id.clone(),
                part_id: part.part_id.clone(),
                plant: part.plant.clone(),
                segment: key.segment.clone(),
                vendor_id: vendor.clone(),
                start_date: plo.start_date,
                due_date: plo.due_date,
                qty: plo.qty,
                component_requirements: Vec::new(),
            });
        }
    }

    // `SOBSL=40` STO cross-plant propagation: propagate dependent demand directly to
    // `(part_id, source_plant, segment)` offset backwards by `transit_days` (+ GR processing)!
    if let Some((source_plant, _transit_days)) =
        plan.transfer_targets
            .get(&(part.part_id.clone(), part.plant.clone()))
    {
        for plo in &part_planned_orders {
            let target_key = PlantPartKey {
                part_id: part.part_id.clone(),
                plant_id: source_plant.clone(),
                segment: key.segment.clone(),
            };
            let pegged_list = links_by_plo.get(plo.id.as_str()).cloned().unwrap_or_default();
            let mut total_pegged = Decimal::ZERO;
            for l in &pegged_list {
                total_pegged = total_pegged.checked_add(l.pegged_qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow summing STO pegged qty for '{}'",
                        plo.id
                    ))
                })?;
                if l.pegged_qty > Decimal::ZERO {
                    outcome.outgoing_demands.push((
                        target_key.clone(),
                        DemandSlot {
                            date: plo.start_date,
                            qty: l.pegged_qty,
                            reference_id: plo.id.clone(),
                            is_independent: false,
                            is_reservation: false,
                            is_by_product_supply: false,
                            source: l.root_source.clone(),
                            parent_planned_order_id: Some(plo.id.clone()),
                            parent_part_id: Some(part.part_id.clone()),
                            root_demand_id: l.root_demand_id.clone(),
                            root_source: l.root_source.clone(),
                            root_part_id: l.root_part_id.clone(),
                            root_due_date: l.root_due_date,
                            level: l.level + 1,
                        },
                    ));
                }
            }
            let unpegged = plo
                .qty
                .checked_sub(total_pegged)
                .unwrap_or(Decimal::ZERO)
                .max(Decimal::ZERO);
            if unpegged > Decimal::ZERO {
                let (root_id, root_src, root_part, root_due, lvl) =
                    if let Some(first) = pegged_list.first() {
                        (
                            first.root_demand_id.clone(),
                            first.root_source.clone(),
                            first.root_part_id.clone(),
                            first.root_due_date,
                            first.level + 1,
                        )
                    } else {
                        (
                            format!("STO-SAFETY:{}", plo.id),
                            DemandSource::Forecast,
                            part.part_id.clone(),
                            plo.due_date,
                            1,
                        )
                    };
                outcome.outgoing_demands.push((
                    target_key,
                    DemandSlot {
                        date: plo.start_date,
                        qty: unpegged,
                        reference_id: plo.id.clone(),
                        is_independent: false,
                        is_reservation: false,
                        is_by_product_supply: false,
                        source: root_src.clone(),
                        parent_planned_order_id: Some(plo.id.clone()),
                        parent_part_id: Some(part.part_id.clone()),
                        root_demand_id: root_id,
                        root_source: root_src,
                        root_part_id: root_part,
                        root_due_date: root_due,
                        level: lvl,
                    },
                ));
            }
        }
    }

    // 8. Build SAP MD04 Stock/Requirements List for this `(PartId, PlantId, PlanningSegment)`.
    let md04 = build_md04_list(
        part,
        &key.segment,
        level,
        plan.planning_date,
        initial_on_hand,
        &receipts,
        &demands,
        &part_planned_orders,
        &part_exceptions,
    )?;
    if md04.rows.iter().any(|r| r.available_qty < Decimal::ZERO) {
        outcome.had_negative_projected_stock = true;
    }
    outcome.md04_lists.push((key.clone(), md04));

    outcome.planned_orders.extend(part_planned_orders);
    outcome.pegging_links.extend(part_pegging);
    outcome.supply_pegging_links.extend(part_supply_pegging);
    outcome.exceptions.extend(part_exceptions);

    Ok(())
}

pub(crate) fn assemble_mrp_output(
    plan: &CompiledMrpPlan,
    outcomes: Vec<NodePlanOutcome>,
) -> ErpResult<MrpOutput> {
    let mut llc_by_part: BTreeMap<PartId, u32> = BTreeMap::new();
    let mut llc_by_key: BTreeMap<(PartId, PlantId), u32> = BTreeMap::new();
    for (idx, (part_id, plant_id)) in plan.bom.idx_to_node.iter().enumerate() {
        let l = plan.bom.llc[idx];
        llc_by_key.insert((part_id.clone(), plant_id.clone()), l);
        let entry = llc_by_part.entry(part_id.clone()).or_insert(0);
        if l > *entry {
            *entry = l;
        }
    }

    let mut all_planned_orders: Vec<PlannedOrder> = Vec::new();
    let mut all_pegging_links: Vec<PeggingLink> = Vec::new();
    let mut all_supply_pegging_links: Vec<SupplyPeggingLink> = Vec::new();
    let mut all_exceptions: Vec<MrpException> = Vec::new();
    let mut md04_by_key: BTreeMap<PlantPartKey, Md04List> = BTreeMap::new();
    let mut md04_legacy: BTreeMap<PartId, Md04List> = BTreeMap::new();
    let mut firmed_order_ids: BTreeSet<String> = BTreeSet::new();
    let mut order_segments: BTreeMap<String, PlanningSegment> = BTreeMap::new();
    let mut part_controllers: BTreeMap<(PartId, PlantId), String> = BTreeMap::new();
    let mut subcontract_orders: Vec<SubcontractPlannedOrder> = Vec::new();
    let mut forecast_consumptions: Vec<ForecastConsumption> = Vec::new();
    let mut discontinuation_transfers: Vec<DiscontinuationTransfer> = Vec::new();
    let mut rescheduled_receipts: Vec<RescheduledReceipt> = Vec::new();
    let mut by_product_receipts: Vec<ByProductPlannedReceipt> = Vec::new();
    let mut alt_item_allocations: Vec<AltItemGroupAllocation> = Vec::new();
    let mut vendor_sourcing_plans: BTreeMap<String, QuotaAllocationResult> = BTreeMap::new();
    let mut planned_order_vendors: BTreeMap<String, String> = BTreeMap::new();
    let mut blocked_sourcing_errors: Vec<String> = Vec::new();
    let mut expired_batch_exclusions: Vec<BatchExpiryExclusion> = Vec::new();
    let mut total_planned_spend = Decimal::ZERO;

    for out in outcomes {
        if let Some(ctrl) = out.controller {
            part_controllers.insert((out.part_id.clone(), out.plant_id.clone()), ctrl);
        }
        total_planned_spend = total_planned_spend
            .checked_add(out.planned_spend)
            .ok_or_else(|| {
                ErpError::Validation("numeric overflow accumulating total_planned_spend".into())
            })?;
        all_planned_orders.extend(out.planned_orders);
        all_pegging_links.extend(out.pegging_links);
        all_supply_pegging_links.extend(out.supply_pegging_links);
        all_exceptions.extend(out.exceptions);
        for id in out.firmed_order_ids {
            firmed_order_ids.insert(id);
        }
        for (id, seg) in out.order_segments {
            order_segments.insert(id, seg);
        }
        subcontract_orders.extend(out.subcontract_orders);
        forecast_consumptions.extend(out.forecast_consumptions);
        discontinuation_transfers.extend(out.discontinuation_transfers);
        rescheduled_receipts.extend(out.rescheduled_receipts);
        by_product_receipts.extend(out.by_product_receipts);
        alt_item_allocations.extend(out.alt_item_allocations);
        for (k, v) in out.vendor_sourcing_plans {
            vendor_sourcing_plans.insert(k, v);
        }
        for (k, v) in out.planned_order_vendors {
            planned_order_vendors.insert(k, v);
        }
        blocked_sourcing_errors.extend(out.blocked_sourcing_errors);
        expired_batch_exclusions.extend(out.expired_batch_exclusions);
        for (k, list) in out.md04_lists {
            if k.segment.is_unrestricted() && !md04_legacy.contains_key(&k.part_id) {
                md04_legacy.insert(k.part_id.clone(), list.clone());
            }
            md04_by_key.insert(k, list);
        }
    }

    // Ensure every part in `md04_by_key` has a legacy entry in `md04` even if only segmented.
    for (k, list) in &md04_by_key {
        md04_legacy
            .entry(k.part_id.clone())
            .or_insert_with(|| list.clone());
    }

    Ok(MrpOutput {
        planning_date: plan.planning_date,
        llc_by_part,
        planned_orders: all_planned_orders,
        pegging_links: all_pegging_links,
        exceptions: all_exceptions,
        md04: md04_legacy,
        total_planned_spend,
        md04_by_key,
        llc_by_key,
        firmed_order_ids,
        order_segments,
        part_controllers,
        subcontract_orders,
        forecast_consumptions,
        discontinuation_transfers,
        rescheduled_receipts,
        by_product_receipts,
        alt_item_allocations,
        vendor_sourcing_plans,
        planned_order_vendors,
        blocked_sourcing_errors,
        expired_batch_exclusions,
        supply_pegging_links: all_supply_pegging_links,
    })
}

/// Emits one or more [`PlannedOrder`]s for `lot_qty`, applying native SAP `EORD` source-list
/// (`FESKZ='X'` fixed / `NOTKZ='X'` blocked) and `EQUK`/`EQUP` quota splits when configured on
/// `Buy` materials.
#[allow(clippy::too_many_arguments)]
fn emit_planned_order_with_sourcing(
    plan: &CompiledMrpPlan,
    part: &MrpPartV2,
    key: &PlantPartKey,
    level: u32,
    kind: &PlannedOrderKind,
    lot_qty: Decimal,
    start_date: NaiveDate,
    actual_due: NaiveDate,
    fenced: bool,
    bucket_date: NaiveDate,
    target_due: NaiveDate,
    effective_lead_days: i64,
    deficit: Decimal,
    seq_by_due_date: &mut BTreeMap<NaiveDate, u32>,
    used_order_ids: &mut BTreeSet<String>,
    part_planned_orders: &mut Vec<PlannedOrder>,
    part_exceptions: &mut Vec<MrpException>,
    outcome: &mut NodePlanOutcome,
) -> ErpResult<()> {
    let cal = plan.calendar_for_plant(&part.plant);
    let node_key = (part.part_id.clone(), part.plant.clone());
    let has_sourcing = matches!(kind, PlannedOrderKind::Buy)
        && (plan.source_list_by_node.contains_key(&node_key)
            || plan.quota_by_node.contains_key(&node_key));

    let vendor_splits: Vec<(Decimal, Option<String>)> = if has_sourcing {
        let quotas = plan
            .quota_by_node
            .get(&node_key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let source_list = plan
            .source_list_by_node
            .get(&node_key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        match allocate_by_quota_and_source_list_on(lot_qty, quotas, source_list, Some(start_date)) {
            Ok(res) if !res.allocations.is_empty() => {
                let splits = res
                    .allocations
                    .iter()
                    .filter(|a| a.allocated_qty > Decimal::ZERO)
                    .map(|a| (a.allocated_qty, Some(a.vendor_id.clone())))
                    .collect();
                outcome.vendor_sourcing_plans.push((
                    format!("{}@{}", part.part_id.0, part.plant.0),
                    res,
                ));
                splits
            }
            Ok(_) => vec![(lot_qty, None)],
            Err(err) => {
                let msg = format!(
                    "EORD/EQUK sourcing blocked for '{}@{}' on {}: {err}",
                    part.part_id, part.plant, start_date
                );
                outcome.blocked_sourcing_errors.push(msg.clone());
                part_exceptions.push(MrpException {
                    part_id: part.part_id.clone(),
                    kind: MrpExceptionKind::Shortage,
                    reference_id: format!("EORD-BLOCK:{}:{}", part.part_id.0, start_date),
                    date: start_date,
                    recommended_date: None,
                    qty: lot_qty,
                    message: msg,
                    plant: Some(part.plant.clone()),
                    segment: key.segment.clone(),
                    sap_exception_group: 7,
                });
                vec![(lot_qty, None)]
            }
        }
    } else {
        vec![(lot_qty, None)]
    };

    for (qty_slice, vendor_opt) in vendor_splits {
        let plo_id = next_stable_plo_id(
            &part.plant,
            &part.part_id,
            &key.segment,
            actual_due,
            seq_by_due_date,
            used_order_ids,
        );
        let est_cost = qty_slice.checked_mul(part.unit_cost).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing estimated cost for part '{}' (qty={qty_slice}, unit_cost={})",
                part.part_id, part.unit_cost
            ))
        })?;
        outcome.planned_spend = outcome
            .planned_spend
            .checked_add(est_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow accumulating total_planned_spend at part '{}'",
                    part.part_id
                ))
            })?;

        if fenced {
            part_exceptions.push(MrpException {
                part_id: part.part_id.clone(),
                kind: MrpExceptionKind::Shortage,
                reference_id: plo_id.clone(),
                date: bucket_date,
                recommended_date: Some(actual_due),
                qty: qty_slice,
                message: format!(
                    "Planned order '{}' moved from {} to {}, outside the planning time fence",
                    plo_id, target_due, actual_due
                ),
                plant: Some(part.plant.clone()),
                segment: key.segment.clone(),
                sap_exception_group: 1,
            });
        } else if start_date < plan.planning_date {
            let earliest_arrival = cal.add_working_days(plan.planning_date, effective_lead_days);
            part_exceptions.push(MrpException {
                part_id: part.part_id.clone(),
                kind: MrpExceptionKind::PastDue,
                reference_id: plo_id.clone(),
                date: start_date,
                recommended_date: Some(plan.planning_date),
                qty: qty_slice,
                message: format!(
                    "Planned order '{}' should have started {}; the earliest start now is {}",
                    plo_id, start_date, plan.planning_date
                ),
                plant: Some(part.plant.clone()),
                segment: key.segment.clone(),
                sap_exception_group: 2,
            });
            part_exceptions.push(MrpException {
                part_id: part.part_id.clone(),
                kind: MrpExceptionKind::Shortage,
                reference_id: plo_id.clone(),
                date: actual_due,
                recommended_date: Some(earliest_arrival),
                qty: deficit.min(qty_slice),
                message: format!(
                    "'{}' is needed {}; with a {}-day lead time it can arrive {} at the earliest",
                    part.part_id, actual_due, effective_lead_days, earliest_arrival
                ),
                plant: Some(part.plant.clone()),
                segment: key.segment.clone(),
                sap_exception_group: 7,
            });
        }

        if let Some(vid) = vendor_opt {
            outcome.planned_order_vendors.push((plo_id.clone(), vid));
        }
        outcome
            .order_segments
            .push((plo_id.clone(), key.segment.clone()));
        part_planned_orders.push(PlannedOrder {
            id: plo_id,
            part_id: part.part_id.clone(),
            plant: part.plant.clone(),
            kind: kind.clone(),
            llc: level,
            start_date,
            due_date: actual_due,
            qty: qty_slice,
            estimated_cost: est_cost,
        });
    }
    Ok(())
}

/// Live per-order date-effective BOM explosion (`STPO.DATUV`/`DATUB`) evaluated against
/// `plo.start_date` with `ALPGR`/`EWAHR` probability splits, negative by-products (`531`),
/// and `SOBSL=30` vendor `O`-stock netting.
#[allow(clippy::too_many_arguments)]
fn explode_live_date_effective_for_order(
    plan: &CompiledMrpPlan,
    part: &MrpPartV2,
    key: &PlantPartKey,
    plo: &PlannedOrder,
    edges: &[DateEffectiveBomEdge],
    pegged_list: &[&PeggingLink],
    unpegged_surplus: Decimal,
    remaining_o_stock: &mut BTreeMap<PartId, Decimal>,
    subcon_components: &mut Vec<(PartId, Decimal)>,
    outcome: &mut NodePlanOutcome,
) -> ErpResult<()> {
    let active: Vec<&DateEffectiveBomEdge> = edges
        .iter()
        .filter(|e| e.is_active_on(plo.start_date))
        .collect();
    if active.is_empty() {
        return Ok(());
    }

    let mut regular: Vec<&DateEffectiveBomEdge> = Vec::new();
    let mut grouped: BTreeMap<String, Vec<&DateEffectiveBomEdge>> = BTreeMap::new();
    for e in active {
        if let Some(g) = e
            .alt_item_group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            grouped.entry(g.to_string()).or_default().push(e);
        } else {
            regular.push(e);
        }
    }

    // Helper closure to emit a single child component requirement (netting O-stock & preserving pegging).
    let mut emit_child_requirement = |child_part_id: &PartId,
                                      child_plant_id: &PlantId,
                                      total_qty: Decimal,
                                      is_by_product: bool|
     -> ErpResult<()> {
        let child_seg = resolve_child_segment(plan, child_part_id, child_plant_id, &key.segment);
        let target_key = PlantPartKey {
            part_id: child_part_id.clone(),
            plant_id: child_plant_id.clone(),
            segment: child_seg.clone(),
        };

        if is_by_product {
            let yield_qty = total_qty.abs();
            if yield_qty > Decimal::ZERO {
                let bp_id = format!("BP531-{}-{}", plo.id, child_part_id.0);
                outcome.by_product_receipts.push(ByProductPlannedReceipt {
                    id: bp_id.clone(),
                    source_order_id: plo.id.clone(),
                    parent_part_id: part.part_id.clone(),
                    part_id: child_part_id.clone(),
                    plant: child_plant_id.clone(),
                    segment: child_seg,
                    due_date: plo.due_date,
                    qty: yield_qty,
                });
                outcome.outgoing_demands.push((
                    target_key,
                    DemandSlot {
                        date: plo.due_date,
                        qty: yield_qty,
                        reference_id: bp_id,
                        is_independent: false,
                        is_reservation: false,
                        is_by_product_supply: true,
                        source: DemandSource::Forecast,
                        parent_planned_order_id: Some(plo.id.clone()),
                        parent_part_id: Some(part.part_id.clone()),
                        root_demand_id: plo.id.clone(),
                        root_source: DemandSource::Forecast,
                        root_part_id: part.part_id.clone(),
                        root_due_date: plo.due_date,
                        level: 0,
                    },
                ));
            }
            return Ok(());
        }

        if total_qty <= Decimal::ZERO {
            return Ok(());
        }

        // Net `SOBSL=30` vendor `O`-stock first.
        let o_credit = if part.subcontract_vendor.is_some() {
            if let Some(avail_o) = remaining_o_stock.get_mut(child_part_id) {
                let used = total_qty.min(*avail_o);
                *avail_o -= used;
                used
            } else {
                Decimal::ZERO
            }
        } else {
            Decimal::ZERO
        };
        let net_qty = (total_qty - o_credit).max(Decimal::ZERO);
        if part.subcontract_vendor.is_some() && net_qty > Decimal::ZERO {
            subcon_components.push((child_part_id.clone(), net_qty));
        }
        if net_qty <= Decimal::ZERO {
            return Ok(());
        }

        // Distribute `net_qty` proportionally across pegged parent links (preserving root traceability).
        if !pegged_list.is_empty() && plo.qty > Decimal::ZERO {
            let mut weights: Vec<Decimal> = pegged_list.iter().map(|l| l.pegged_qty).collect();
            if unpegged_surplus > Decimal::ZERO {
                weights.push(unpegged_surplus);
            }
            let shares = split_qty_by_weights(net_qty, &weights)?;
            for (idx, share) in shares.into_iter().enumerate() {
                if share <= Decimal::ZERO {
                    continue;
                }
                if let Some(link) = pegged_list.get(idx) {
                    outcome.outgoing_demands.push((
                        target_key.clone(),
                        DemandSlot {
                            date: plo.start_date,
                            qty: share,
                            reference_id: plo.id.clone(),
                            is_independent: false,
                            is_reservation: false,
                            is_by_product_supply: false,
                            source: link.root_source.clone(),
                            parent_planned_order_id: Some(plo.id.clone()),
                            parent_part_id: Some(part.part_id.clone()),
                            root_demand_id: link.root_demand_id.clone(),
                            root_source: link.root_source.clone(),
                            root_part_id: link.root_part_id.clone(),
                            root_due_date: link.root_due_date,
                            level: link.level + 1,
                        },
                    ));
                } else {
                    let first = pegged_list[0];
                    outcome.outgoing_demands.push((
                        target_key.clone(),
                        DemandSlot {
                            date: plo.start_date,
                            qty: share,
                            reference_id: plo.id.clone(),
                            is_independent: false,
                            is_reservation: false,
                            is_by_product_supply: false,
                            source: first.root_source.clone(),
                            parent_planned_order_id: Some(plo.id.clone()),
                            parent_part_id: Some(part.part_id.clone()),
                            root_demand_id: first.root_demand_id.clone(),
                            root_source: first.root_source.clone(),
                            root_part_id: first.root_part_id.clone(),
                            root_due_date: first.root_due_date,
                            level: first.level + 1,
                        },
                    ));
                }
            }
        } else {
            outcome.outgoing_demands.push((
                target_key,
                DemandSlot {
                    date: plo.start_date,
                    qty: net_qty,
                    reference_id: plo.id.clone(),
                    is_independent: false,
                    is_reservation: false,
                    is_by_product_supply: false,
                    source: DemandSource::Forecast,
                    parent_planned_order_id: Some(plo.id.clone()),
                    parent_part_id: Some(part.part_id.clone()),
                    root_demand_id: format!("SAFETY-STOCK:{}", plo.id),
                    root_source: DemandSource::Forecast,
                    root_part_id: part.part_id.clone(),
                    root_due_date: plo.due_date,
                    level: 1,
                },
            ));
        }
        Ok(())
    };

    for e in regular {
        let eff_per = e.checked_effective_qty_per()?;
        let count = if e.fixed_qty { Decimal::ONE } else { plo.qty };
        let total = count.checked_mul(eff_per).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow exploding date-effective BOM edge {} -> {}",
                e.parent, e.child
            ))
        })?;
        emit_child_requirement(&e.child, &e.plant, total, eff_per < Decimal::ZERO)?;
    }

    for (group_id, mut members) in grouped {
        members.sort_by(|a, b| {
            a.alt_priority
                .unwrap_or(u32::MAX)
                .cmp(&b.alt_priority.unwrap_or(u32::MAX))
                .then_with(|| a.item_no.cmp(&b.item_no))
                .then_with(|| a.child.cmp(&b.child))
        });
        let eff_list: Vec<Decimal> = members
            .iter()
            .map(|m| m.checked_effective_qty_per())
            .collect::<ErpResult<Vec<_>>>()?;
        let weights: Vec<Decimal> = members
            .iter()
            .map(|m| m.usage_prob_pct.unwrap_or(Decimal::ZERO))
            .collect();

        let all_same = eff_list.windows(2).all(|w| w[0] == w[1]);
        let (group_total, member_qtys) = if all_same {
            let target = plo.qty.checked_mul(eff_list[0]).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow exploding ALPGR '{group_id}' on '{}'",
                    part.part_id
                ))
            })?;
            let split = split_qty_by_weights(target, &weights)?;
            (target.normalize(), split)
        } else {
            let parent_shares = split_qty_by_weights(plo.qty, &weights)?;
            let mut qtys = Vec::with_capacity(members.len());
            let mut total = Decimal::ZERO;
            for (share, eff) in parent_shares.into_iter().zip(eff_list.iter()) {
                let q = share.checked_mul(*eff).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow exploding ALPGR '{group_id}' member on '{}'",
                        part.part_id
                    ))
                })?;
                total += q;
                qtys.push(q.normalize());
            }
            (total.normalize(), qtys)
        };

        let mut member_allocs = Vec::with_capacity(members.len());
        for (edge, allocated_qty) in members.iter().zip(member_qtys.into_iter()) {
            member_allocs.push(AltItemMemberAllocation {
                child: edge.child.clone(),
                priority: edge.alt_priority.unwrap_or(1),
                usage_prob_pct: edge.usage_prob_pct.unwrap_or(Decimal::ZERO),
                allocated_qty,
                eco_number: edge.eco_number.clone(),
            });
            if allocated_qty > Decimal::ZERO {
                emit_child_requirement(&edge.child, &edge.plant, allocated_qty, false)?;
            }
        }
        outcome.alt_item_allocations.push(AltItemGroupAllocation {
            plant: part.plant.clone(),
            parent: part.part_id.clone(),
            alt_item_group: group_id,
            demand_date: plo.start_date,
            total_required_qty: group_total,
            allocations: member_allocs,
        });
    }

    Ok(())
}

fn planned_order_kind(mob: &MakeOrBuyV2) -> PlannedOrderKind {
    match mob {
        MakeOrBuyV2::Make => PlannedOrderKind::Make,
        MakeOrBuyV2::Buy => PlannedOrderKind::Buy,
        MakeOrBuyV2::Transfer { source_plant, .. } => PlannedOrderKind::Transfer {
            source_plant: source_plant.clone(),
        },
    }
}

fn next_stable_plo_id(
    plant: &PlantId,
    part_id: &PartId,
    segment: &PlanningSegment,
    due_date: NaiveDate,
    seq_by_due_date: &mut BTreeMap<NaiveDate, u32>,
    used_ids: &mut BTreeSet<String>,
) -> String {
    let seq = seq_by_due_date.entry(due_date).or_insert(0);
    loop {
        *seq += 1;
        let candidate = match segment.id_slug() {
            Some(slug) => format!(
                "PLO-{}-{}-{}-{}-{:02}",
                plant.0, part_id.0, slug, due_date, *seq
            ),
            None => format!("PLO-{}-{}-{}-{:02}", plant.0, part_id.0, due_date, *seq),
        };
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn resolve_child_segment(
    plan: &CompiledMrpPlan,
    child_part: &PartId,
    child_plant: &PlantId,
    parent_segment: &PlanningSegment,
) -> PlanningSegment {
    if parent_segment.is_unrestricted() {
        return PlanningSegment::PlantUnrestricted;
    }
    let child_strategy = plan
        .part_map
        .get(&(child_part.clone(), child_plant.clone()))
        .map(|p| p.planning_strategy)
        .unwrap_or(PlanningStrategy::Mts10);
    let child_seg_key = PlantPartKey {
        part_id: child_part.clone(),
        plant_id: child_plant.clone(),
        segment: parent_segment.clone(),
    };
    if child_strategy == PlanningStrategy::Mto20
        || plan.segment_initial_stock.contains_key(&child_seg_key)
        || (matches!(parent_segment, PlanningSegment::ProjectWbs(_)) && plan.isolate_wbs_segments)
    {
        parent_segment.clone()
    } else {
        PlanningSegment::PlantUnrestricted
    }
}

/// SAP PP Strategy `40` (Planning with Final Assembly) PIR consumption:
/// Customer Sales Orders consume Forecast (`DemandSource::Forecast`) demands within
/// `[so_date - backward_days, so_date + forward_days]` working days — backward first (closest
/// to `so_date`), then forward (closest to `so_date`).
fn apply_strategy_40_consumption(
    part_id: &PartId,
    plant: &PlantId,
    calendar: &BusinessCalendar,
    backward_days: i64,
    forward_days: i64,
    demands: &mut Vec<DemandSlot>,
) -> ErpResult<Vec<ForecastConsumption>> {
    let mut forecasts: Vec<DemandSlot> = Vec::new();
    let mut customer_orders: Vec<DemandSlot> = Vec::new();
    let mut others: Vec<DemandSlot> = Vec::new();

    for d in demands.drain(..) {
        if d.is_independent && matches!(d.source, DemandSource::Forecast) {
            forecasts.push(d);
        } else if d.is_independent
            && matches!(d.source, DemandSource::SalesOrder | DemandSource::Wbs(_))
        {
            customer_orders.push(d);
        } else {
            others.push(d);
        }
    }

    if forecasts.is_empty() || customer_orders.is_empty() {
        demands.extend(forecasts);
        demands.extend(customer_orders);
        demands.extend(others);
        return Ok(Vec::new());
    }

    forecasts.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| a.reference_id.cmp(&b.reference_id))
    });
    customer_orders.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| a.reference_id.cmp(&b.reference_id))
    });

    let mut consumptions = Vec::new();

    for so in &customer_orders {
        let win_start = calendar.sub_working_days(so.date, backward_days);
        let win_end = calendar.add_working_days(so.date, forward_days);
        let mut to_consume = so.qty;

        // 1. Backward consumption first (closest forecast <= so.date walking backwards).
        for fc in forecasts.iter_mut().rev() {
            if to_consume <= Decimal::ZERO {
                break;
            }
            if fc.qty <= Decimal::ZERO {
                continue;
            }
            if fc.date >= win_start && fc.date <= so.date {
                let take = to_consume.min(fc.qty);
                fc.qty -= take;
                to_consume -= take;
                consumptions.push(ForecastConsumption {
                    part_id: part_id.clone(),
                    plant: plant.clone(),
                    sales_order_id: so.reference_id.clone(),
                    forecast_id: fc.reference_id.clone(),
                    consumed_qty: take,
                });
            }
        }

        // 2. Forward consumption second (closest forecast > so.date walking forwards).
        if to_consume > Decimal::ZERO && forward_days > 0 {
            for fc in forecasts.iter_mut() {
                if to_consume <= Decimal::ZERO {
                    break;
                }
                if fc.qty <= Decimal::ZERO {
                    continue;
                }
                if fc.date > so.date && fc.date <= win_end {
                    let take = to_consume.min(fc.qty);
                    fc.qty -= take;
                    to_consume -= take;
                    consumptions.push(ForecastConsumption {
                        part_id: part_id.clone(),
                        plant: plant.clone(),
                        sales_order_id: so.reference_id.clone(),
                        forecast_id: fc.reference_id.clone(),
                        consumed_qty: take,
                    });
                }
            }
        }
    }

    demands.extend(forecasts.into_iter().filter(|f| f.qty > Decimal::ZERO));
    demands.extend(customer_orders);
    demands.extend(others);

    Ok(consumptions)
}

/// Evaluates non-expedited open scheduled receipts against the post-netting supply/demand
/// trajectory to emit iterative SAP MD04 `Defer` (msg 15) and `Cancel` (msg 20) alerts without
/// masking redundant surplus receipts.
#[allow(clippy::too_many_arguments)]
fn analyze_defer_and_cancel(
    part: &MrpPartV2,
    segment: &PlanningSegment,
    safety_stock: Decimal,
    initial_on_hand: Decimal,
    planning_date: NaiveDate,
    tracked_receipts: &[TrackedReceipt],
    tracked_firmed: &[TrackedFirmedOrder],
    planned_orders: &[PlannedOrder],
    demands: &[DemandSlot],
    suppress_defer: bool,
    exceptions: &mut Vec<MrpException>,
    rescheduled_out: &mut Vec<RescheduledReceipt>,
) -> ErpResult<()> {
    if tracked_receipts.is_empty() {
        return Ok(());
    }

    let firmed_eff: BTreeMap<&str, NaiveDate> = tracked_firmed
        .iter()
        .filter(|tf| tf.pulled_forward)
        .map(|tf| (tf.order.id.as_str(), tf.effective_due_date))
        .collect();

    let mut dates: BTreeSet<NaiveDate> = BTreeSet::new();
    for tr in tracked_receipts {
        dates.insert(tr.effective_due_date);
        dates.insert(tr.receipt.due_date);
    }
    for plo in planned_orders {
        let eff_due = firmed_eff
            .get(plo.id.as_str())
            .copied()
            .unwrap_or(plo.due_date);
        dates.insert(eff_due);
    }
    for d in demands {
        dates.insert(d.date);
    }
    if initial_on_hand < safety_stock {
        dates.insert(planning_date);
    }

    let mut dem_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    for d in demands {
        let entry = dem_by_date.entry(d.date).or_default();
        *entry = entry.checked_add(d.qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow summing demands during defer/cancel analysis for '{}'",
                part.part_id
            ))
        })?;
    }

    let mut plo_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    for plo in planned_orders {
        let eff_due = firmed_eff
            .get(plo.id.as_str())
            .copied()
            .unwrap_or(plo.due_date);
        let entry = plo_by_date.entry(eff_due).or_default();
        *entry = entry.checked_add(plo.qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow summing planned orders during defer/cancel analysis for '{}'",
                part.part_id
            ))
        })?;
    }

    let mut cancelled_indices: BTreeSet<usize> = BTreeSet::new();

    // Evaluate latest-to-earliest so redundant surplus receipts are cleanly identified.
    for idx in (0..tracked_receipts.len()).rev() {
        let target = &tracked_receipts[idx];
        if target.pulled_forward || target.receipt.source == SupplySource::ByProduct531 {
            continue;
        }

        let mut sup_without: BTreeMap<NaiveDate, Decimal> = plo_by_date.clone();
        for (j, tr) in tracked_receipts.iter().enumerate() {
            if j != idx && !cancelled_indices.contains(&j) {
                let entry = sup_without.entry(tr.effective_due_date).or_default();
                *entry = entry.checked_add(tr.receipt.qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow summing receipts during defer/cancel analysis for '{}'",
                        part.part_id
                    ))
                })?;
            }
        }

        let mut avail = initial_on_hand;
        let mut first_need_date: Option<NaiveDate> = None;

        for &dt in &dates {
            let sup = sup_without.get(&dt).copied().unwrap_or(Decimal::ZERO);
            let dem = dem_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
            avail = avail
                .checked_add(sup)
                .and_then(|v| v.checked_sub(dem))
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow simulating available stock during defer/cancel for '{}'",
                        part.part_id
                    ))
                })?;
            if avail < safety_stock {
                first_need_date = Some(dt);
                break;
            }
        }

        match first_need_date {
            None => {
                cancelled_indices.insert(idx);
                exceptions.push(MrpException {
                    part_id: part.part_id.clone(),
                    kind: MrpExceptionKind::Cancel,
                    reference_id: target.receipt.id.clone(),
                    date: target.receipt.due_date,
                    recommended_date: None,
                    qty: target.receipt.qty,
                    message: format!(
                        "Receipt '{}' ({}) is not needed within the planning horizon; cancel it",
                        target.receipt.id,
                        target.receipt.qty.normalize()
                    ),
                    plant: Some(part.plant.clone()),
                    segment: segment.clone(),
                    sap_exception_group: 6,
                });
                rescheduled_out.push(RescheduledReceipt {
                    receipt_id: target.receipt.id.clone(),
                    part_id: part.part_id.clone(),
                    plant: part.plant.clone(),
                    segment: segment.clone(),
                    original_due_date: target.receipt.due_date,
                    recommended_date: None,
                    action: MrpExceptionKind::Cancel,
                    qty: target.receipt.qty,
                });
            }
            Some(need_date) if need_date > target.receipt.due_date => {
                if !suppress_defer {
                    exceptions.push(MrpException {
                        part_id: part.part_id.clone(),
                        kind: MrpExceptionKind::Defer,
                        reference_id: target.receipt.id.clone(),
                        date: target.receipt.due_date,
                        recommended_date: Some(need_date),
                        qty: target.receipt.qty,
                        message: format!(
                            "Push '{}' from {} to {}; it is not needed earlier",
                            target.receipt.id, target.receipt.due_date, need_date
                        ),
                        plant: Some(part.plant.clone()),
                        segment: segment.clone(),
                        sap_exception_group: 5,
                    });
                    rescheduled_out.push(RescheduledReceipt {
                        receipt_id: target.receipt.id.clone(),
                        part_id: part.part_id.clone(),
                        plant: part.plant.clone(),
                        segment: segment.clone(),
                        original_due_date: target.receipt.due_date,
                        recommended_date: Some(need_date),
                        action: MrpExceptionKind::Defer,
                        qty: target.receipt.qty,
                    });
                }
            }
            Some(_) => {}
        }
    }

    Ok(())
}

/// Chronological FIFO supply-to-demand pegging linking `InitialStock`, open `ScheduledReceipt`s
/// (PO/WO/PR/STO/ByProduct531), AND `PlannedOrder`s to the exact `DemandSlot`s (parent orders &
/// root Sales Orders/WBS/Forecasts) they satisfy.
fn compute_fifo_pegging(
    part_id: &PartId,
    plant: &PlantId,
    initial_on_hand: Decimal,
    receipts: &[TrackedReceipt],
    tracked_firmed: &[TrackedFirmedOrder],
    planned_orders: &[PlannedOrder],
    demands: &[DemandSlot],
) -> ErpResult<(Vec<PeggingLink>, Vec<SupplyPeggingLink>)> {
    if demands.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let firmed_eff: BTreeMap<&str, NaiveDate> = tracked_firmed
        .iter()
        .filter(|tf| tf.pulled_forward)
        .map(|tf| (tf.order.id.as_str(), tf.effective_due_date))
        .collect();

    let mut supplies: Vec<(NaiveDate, u8, SupplySlot)> = Vec::new();
    if initial_on_hand > Decimal::ZERO {
        supplies.push((
            NaiveDate::MIN,
            0,
            SupplySlot::InitialStock {
                remaining: initial_on_hand,
            },
        ));
    }
    for tr in receipts {
        supplies.push((
            tr.effective_due_date,
            1,
            SupplySlot::ScheduledReceipt {
                id: tr.receipt.id.clone(),
                remaining: tr.receipt.qty,
            },
        ));
    }
    for plo in planned_orders {
        let eff_due = firmed_eff
            .get(plo.id.as_str())
            .copied()
            .unwrap_or(plo.due_date);
        supplies.push((
            eff_due,
            2,
            SupplySlot::PlannedOrder {
                id: plo.id.clone(),
                remaining: plo.qty,
            },
        ));
    }
    supplies.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut raw_links: Vec<PeggingLink> = Vec::new();
    let mut raw_supply_links: Vec<SupplyPeggingLink> = Vec::new();
    let mut s_idx = 0usize;

    if initial_on_hand < Decimal::ZERO {
        let mut deficit = -initial_on_hand;
        while deficit > Decimal::ZERO && s_idx < supplies.len() {
            let depleted = match &mut supplies[s_idx].2 {
                SupplySlot::InitialStock { remaining }
                | SupplySlot::ScheduledReceipt { remaining, .. }
                | SupplySlot::PlannedOrder { remaining, .. } => {
                    if *remaining <= Decimal::ZERO {
                        true
                    } else {
                        let t = deficit.min(*remaining);
                        *remaining -= t;
                        deficit -= t;
                        *remaining <= Decimal::ZERO
                    }
                }
            };
            if depleted {
                s_idx += 1;
            }
        }
    }

    for dem in demands {
        let mut need = dem.qty;
        while need > Decimal::ZERO && s_idx < supplies.len() {
            let (take, supply_ref_opt, emit_legacy_plo_link, depleted) = match &mut supplies[s_idx].2
            {
                SupplySlot::InitialStock { remaining } => {
                    if *remaining <= Decimal::ZERO {
                        (Decimal::ZERO, None, false, true)
                    } else {
                        let t = need.min(*remaining);
                        *remaining -= t;
                        (t, Some(SupplyRef::OnHand), false, *remaining <= Decimal::ZERO)
                    }
                }
                SupplySlot::ScheduledReceipt { id, remaining } => {
                    if *remaining <= Decimal::ZERO {
                        (Decimal::ZERO, None, false, true)
                    } else {
                        let t = need.min(*remaining);
                        *remaining -= t;
                        (
                            t,
                            Some(SupplyRef::ScheduledReceipt(id.clone())),
                            true,
                            *remaining <= Decimal::ZERO,
                        )
                    }
                }
                SupplySlot::PlannedOrder { id, remaining } => {
                    if *remaining <= Decimal::ZERO {
                        (Decimal::ZERO, None, false, true)
                    } else {
                        let t = need.min(*remaining);
                        *remaining -= t;
                        (
                            t,
                            Some(SupplyRef::PlannedOrder(id.clone())),
                            true,
                            *remaining <= Decimal::ZERO,
                        )
                    }
                }
            };

            need -= take;
            if let Some(sref) = supply_ref_opt
                && take > Decimal::ZERO
            {
                let doc_id = sref.doc_id().to_string();
                raw_supply_links.push(SupplyPeggingLink {
                    supply_ref: sref,
                    supply_doc_id: doc_id.clone(),
                    part_id: part_id.clone(),
                    plant: plant.clone(),
                    parent_doc_id: dem.parent_planned_order_id.clone(),
                    parent_part_id: dem.parent_part_id.clone(),
                    root_demand_id: dem.root_demand_id.clone(),
                    root_source: dem.root_source.clone(),
                    root_part_id: dem.root_part_id.clone(),
                    root_due_date: dem.root_due_date,
                    level: dem.level,
                    pegged_qty: take,
                });
                if emit_legacy_plo_link {
                    raw_links.push(PeggingLink {
                        planned_order_id: doc_id,
                        part_id: part_id.clone(),
                        parent_planned_order_id: dem.parent_planned_order_id.clone(),
                        parent_part_id: dem.parent_part_id.clone(),
                        root_demand_id: dem.root_demand_id.clone(),
                        root_source: dem.root_source.clone(),
                        root_part_id: dem.root_part_id.clone(),
                        root_due_date: dem.root_due_date,
                        level: dem.level,
                        pegged_qty: take,
                    });
                }
            }
            if depleted {
                s_idx += 1;
            }
        }
    }

    let mut merged: Vec<PeggingLink> = Vec::new();
    for link in raw_links {
        if let Some(existing) = merged.iter_mut().find(|m| {
            m.planned_order_id == link.planned_order_id
                && m.parent_planned_order_id == link.parent_planned_order_id
                && m.root_demand_id == link.root_demand_id
                && m.level == link.level
        }) {
            existing.pegged_qty = existing
                .pegged_qty
                .checked_add(link.pegged_qty)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow merging pegging qty for planned order '{}'",
                        existing.planned_order_id
                    ))
                })?;
        } else {
            merged.push(link);
        }
    }

    let mut merged_supply: Vec<SupplyPeggingLink> = Vec::new();
    for link in raw_supply_links {
        if let Some(existing) = merged_supply.iter_mut().find(|m| {
            m.supply_ref == link.supply_ref
                && m.parent_doc_id == link.parent_doc_id
                && m.root_demand_id == link.root_demand_id
                && m.level == link.level
        }) {
            existing.pegged_qty = existing
                .pegged_qty
                .checked_add(link.pegged_qty)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow merging supply pegging qty for '{}'",
                        existing.supply_doc_id
                    ))
                })?;
        } else {
            merged_supply.push(link);
        }
    }

    Ok((merged, merged_supply))
}

#[allow(clippy::too_many_arguments)]
fn build_md04_list(
    part: &MrpPartV2,
    segment: &PlanningSegment,
    llc: u32,
    planning_date: NaiveDate,
    initial_on_hand: Decimal,
    receipts: &[ScheduledReceipt],
    demands: &[DemandSlot],
    planned_orders: &[PlannedOrder],
    exceptions: &[MrpException],
) -> ErpResult<Md04List> {
    let mut exc_by_ref: BTreeMap<&str, Vec<MrpExceptionKind>> = BTreeMap::new();
    for e in exceptions {
        let entry = exc_by_ref.entry(e.reference_id.as_str()).or_default();
        if !entry.contains(&e.kind) {
            entry.push(e.kind);
        }
    }

    struct RawEvent {
        date: NaiveDate,
        sort_rank: u8,
        kind: Md04ElementKind,
        reference_id: String,
        change_qty: Decimal,
    }

    let mut events: Vec<RawEvent> = Vec::new();
    for r in receipts {
        events.push(RawEvent {
            date: r.due_date,
            sort_rank: 1,
            kind: Md04ElementKind::ScheduledReceipt(r.source),
            reference_id: r.id.clone(),
            change_qty: r.qty,
        });
    }
    for d in demands {
        events.push(RawEvent {
            date: d.date,
            sort_rank: 2,
            kind: if d.is_independent {
                Md04ElementKind::IndependentDemand(d.source.clone())
            } else {
                Md04ElementKind::DependentDemand
            },
            reference_id: d.reference_id.clone(),
            change_qty: -d.qty,
        });
    }
    for plo in planned_orders {
        events.push(RawEvent {
            date: plo.due_date,
            sort_rank: 3,
            kind: Md04ElementKind::PlannedOrder(plo.kind.clone()),
            reference_id: plo.id.clone(),
            change_qty: plo.qty,
        });
    }

    events.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| a.sort_rank.cmp(&b.sort_rank))
            .then_with(|| a.reference_id.cmp(&b.reference_id))
    });

    let mut rows = Vec::with_capacity(events.len() + 1);
    let mut running = initial_on_hand;
    rows.push(Md04Row {
        date: planning_date,
        kind: Md04ElementKind::Stock,
        reference_id: "ON_HAND".into(),
        change_qty: initial_on_hand,
        available_qty: running,
        exception_kinds: exc_by_ref.get("INITIAL_STOCK").cloned().unwrap_or_default(),
    });

    for ev in events {
        running = running.checked_add(ev.change_qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow building MD04 running balance for part '{}'",
                part.part_id
            ))
        })?;
        let exc = exc_by_ref
            .get(ev.reference_id.as_str())
            .cloned()
            .unwrap_or_default();
        rows.push(Md04Row {
            date: ev.date,
            kind: ev.kind,
            reference_id: ev.reference_id,
            change_qty: ev.change_qty,
            available_qty: running,
            exception_kinds: exc,
        });
    }

    Ok(Md04List {
        part_id: part.part_id.clone(),
        plant: part.plant.clone(),
        llc,
        safety_stock: if segment.is_unrestricted() {
            part.safety_stock
        } else {
            Decimal::ZERO
        },
        rows,
        segment: segment.clone(),
        mrp_controller: part.mrp_controller.clone(),
    })
}


fn stock_exception_group(projected: Decimal) -> u8 {
    if projected < Decimal::ZERO { 7 } else { 8 }
}

fn low_stock_words(projected: Decimal, safety: Decimal, date: NaiveDate) -> String {
    if projected < Decimal::ZERO {
        format!(
            "Short {} on {date}, with safety stock of {}",
            (-projected).normalize(),
            safety.normalize()
        )
    } else {
        format!(
            "Stock falls to {} on {date}, below safety stock of {}",
            projected.normalize(),
            safety.normalize()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IndependentDemand, MakeOrBuy, MrpPart};

    fn ymd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
    }

    #[test]
    fn suppresses_contradictory_defer_when_projected_stock_goes_negative() {
        let input = MrpInput {
            planning_date: ymd(2026, 6, 1),
            calendar: BusinessCalendar::standard_mon_fri("STD"),
            parts: vec![
                MrpPart {
                    part_id: PartId::new("VALVE-SHORT"),
                    plant: PlantId::new("P100"),
                    lead_days: 4,
                    safety_stock: Decimal::from(10),
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Make,
                    unit_cost: Decimal::from(245),
                },
                MrpPart {
                    part_id: PartId::new("PART-DEFER-OK"),
                    plant: PlantId::new("P100"),
                    lead_days: 2,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Buy,
                    unit_cost: Decimal::from(10),
                },
            ],
            bom_edges: Vec::new(),
            initial_stock: BTreeMap::from([(PartId::new("VALVE-SHORT"), Decimal::from(14))]),
            scheduled_receipts: vec![
                // Arrives day 6 before day 14 demand of 30; net firm stock hits -4.
                ScheduledReceipt {
                    id: "WO-MH-3001".to_string(),
                    part_id: PartId::new("VALVE-SHORT"),
                    plant: PlantId::new("P100"),
                    source: SupplySource::WorkOrder,
                    due_date: ymd(2026, 6, 8),
                    qty: Decimal::from(12),
                },
                // Arrives early on a healthy part whose projected stock stays non-negative.
                ScheduledReceipt {
                    id: "PO-DEF-OK".to_string(),
                    part_id: PartId::new("PART-DEFER-OK"),
                    plant: PlantId::new("P100"),
                    source: SupplySource::PurchaseOrder,
                    due_date: ymd(2026, 6, 5),
                    qty: Decimal::from(10),
                },
            ],
            independent_demands: vec![
                IndependentDemand {
                    id: "SO-MH-8001".to_string(),
                    part_id: PartId::new("VALVE-SHORT"),
                    plant: PlantId::new("P100"),
                    source: DemandSource::SalesOrder,
                    due_date: ymd(2026, 6, 15),
                    qty: Decimal::from(30),
                },
                IndependentDemand {
                    id: "SO-DEF-OK".to_string(),
                    part_id: PartId::new("PART-DEFER-OK"),
                    plant: PlantId::new("P100"),
                    source: DemandSource::SalesOrder,
                    due_date: ymd(2026, 6, 18),
                    qty: Decimal::from(10),
                },
            ],
        };

        let out = run_mrp(&input).expect("run mrp");

        assert!(
            !out.exceptions.iter().any(|e| {
                e.part_id == PartId::new("VALVE-SHORT") && e.kind == MrpExceptionKind::Defer
            }),
            "part experiencing negative projected stock should not emit Defer: {:?}",
            out.exceptions
        );
        assert!(!out.rescheduled_receipts.iter().any(|r| {
            r.part_id == PartId::new("VALVE-SHORT") && r.action == MrpExceptionKind::Defer
        }));
        let valve_md04 = out.md04.get(&PartId::new("VALVE-SHORT")).expect("valve md04");
        assert!(!valve_md04
            .rows
            .iter()
            .any(|r| r.exception_kinds.contains(&MrpExceptionKind::Defer)));

        // Healthy part with early receipt and non-negative trajectory still emits Defer (group 5).
        assert!(out.exceptions.iter().any(|e| {
            e.part_id == PartId::new("PART-DEFER-OK")
                && e.kind == MrpExceptionKind::Defer
                && e.sap_exception_group == 5
        }));
    }

    #[test]
    fn rescheduled_firmed_order_covers_earlier_deficit_without_spawning_duplicate_plo() {
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let planning_date = ymd(2026, 12, 14);
        let firmed_due = ymd(2026, 12, 25);

        let firmed = PlannedOrder {
            id: "PLO-P100-MHC-BODY-01-2026-12-14-01".to_string(),
            part_id: PartId::new("MHC-BODY-01"),
            plant: PlantId::new("P100"),
            kind: PlannedOrderKind::Transfer {
                source_plant: PlantId::new("P200"),
            },
            llc: 0,
            start_date: planning_date,
            due_date: firmed_due,
            qty: Decimal::from(9),
            estimated_cost: Decimal::from(900),
        };

        let mut input = MrpV2Input::new(planning_date, cal)
            .with_part(MrpPartV2::new(
                "MHC-BODY-01",
                "P100",
                MakeOrBuyV2::Transfer {
                    source_plant: PlantId::new("P200"),
                    transit_days: 8,
                },
                8,
                Decimal::from(100),
            ))
            .with_part(MrpPartV2::new(
                "MHC-BODY-01",
                "P200",
                MakeOrBuyV2::Buy,
                5,
                Decimal::from(100),
            ))
            .with_firmed_planned_orders(vec![firmed.clone()]);
        input.independent_demands = vec![IndependentDemand {
            id: "WO-DEM-1".to_string(),
            part_id: PartId::new("MHC-BODY-01"),
            plant: PlantId::new("P100"),
            source: DemandSource::SalesOrder,
            due_date: planning_date,
            qty: Decimal::from(9),
        }];

        let out = run_mrp_v2(&input).expect("run mrp");
        let p100_orders: Vec<&PlannedOrder> = out
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("MHC-BODY-01") && o.plant == PlantId::new("P100"))
            .collect();
        assert_eq!(
            p100_orders.len(),
            1,
            "rescheduled firmed transfer should cover the deficit without duplicating: {p100_orders:?}"
        );
        assert_eq!(p100_orders[0].id, firmed.id);
        assert_eq!(p100_orders[0].qty, Decimal::from(9));
        assert_eq!(p100_orders[0].start_date, planning_date);
        assert_eq!(p100_orders[0].due_date, firmed_due);

        // No bogus Expedite alert on a firmed order already starting on planning_date.
        assert!(
            !out.exceptions
                .iter()
                .any(|e| e.reference_id == firmed.id && e.kind == MrpExceptionKind::Expedite),
            "firmed order already starting on planning_date should not emit Expedite: {:?}",
            out.exceptions
        );

        // Source plant P200 receives dependent STO demand only once (9 ea, not 18 ea).
        let p200_total: Decimal = out
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("MHC-BODY-01") && o.plant == PlantId::new("P200"))
            .map(|o| o.qty)
            .sum();
        assert_eq!(p200_total, Decimal::from(9));
    }

    #[test]
    fn partial_firmed_order_nets_remaining_deficit_and_future_slack_emits_expedite() {
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let planning_date = ymd(2026, 12, 14);

        let partial_firmed = PlannedOrder {
            id: "PLO-PARTIAL-01".to_string(),
            part_id: PartId::new("PART-PARTIAL"),
            plant: PlantId::new("P100"),
            kind: PlannedOrderKind::Buy,
            llc: 0,
            start_date: planning_date,
            due_date: ymd(2026, 12, 23),
            qty: Decimal::from(5),
            estimated_cost: Decimal::from(250),
        };
        let slack_firmed = PlannedOrder {
            id: "PLO-SLACK-01".to_string(),
            part_id: PartId::new("PART-SLACK"),
            plant: PlantId::new("P100"),
            kind: PlannedOrderKind::Buy,
            llc: 0,
            start_date: ymd(2027, 1, 4),
            due_date: ymd(2027, 1, 11),
            qty: Decimal::from(6),
            estimated_cost: Decimal::from(300),
        };

        let mut input = MrpV2Input::new(planning_date, cal)
            .with_part(MrpPartV2::new(
                "PART-PARTIAL",
                "P100",
                MakeOrBuyV2::Buy,
                5,
                Decimal::from(50),
            ))
            .with_part(MrpPartV2::new(
                "PART-SLACK",
                "P100",
                MakeOrBuyV2::Buy,
                5,
                Decimal::from(50),
            ))
            .with_firmed_planned_orders(vec![partial_firmed.clone(), slack_firmed.clone()]);
        input.independent_demands = vec![
            IndependentDemand {
                id: "SO-PARTIAL".to_string(),
                part_id: PartId::new("PART-PARTIAL"),
                plant: PlantId::new("P100"),
                source: DemandSource::SalesOrder,
                due_date: planning_date,
                qty: Decimal::from(9),
            },
            IndependentDemand {
                id: "SO-SLACK".to_string(),
                part_id: PartId::new("PART-SLACK"),
                plant: PlantId::new("P100"),
                source: DemandSource::SalesOrder,
                due_date: ymd(2026, 12, 23),
                qty: Decimal::from(6),
            },
        ];

        let out = run_mrp_v2(&input).expect("run mrp");

        let partial_orders: Vec<&PlannedOrder> = out
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("PART-PARTIAL"))
            .collect();
        assert_eq!(partial_orders.len(), 2, "{partial_orders:?}");
        let partial_total: Decimal = partial_orders.iter().map(|o| o.qty).sum();
        assert_eq!(partial_total, Decimal::from(9));

        let slack_orders: Vec<&PlannedOrder> = out
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("PART-SLACK"))
            .collect();
        assert_eq!(slack_orders.len(), 1, "{slack_orders:?}");
        assert_eq!(slack_orders[0].id, slack_firmed.id);
        assert!(
            out.exceptions.iter().any(|e| {
                e.reference_id == slack_firmed.id
                    && e.kind == MrpExceptionKind::Expedite
                    && e.recommended_date == Some(ymd(2026, 12, 23))
            }),
            "future firmed order with start slack should emit feasible Expedite: {:?}",
            out.exceptions
        );
    }

    #[test]
    fn unexpeditable_firmed_order_emits_shortage_when_safety_stock_is_zero() {
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let planning_date = ymd(2026, 12, 14);
        // Lead time 7 working days puts earliest feasible receipt at 2026-12-23, past orig due 2026-12-21.
        let orig_due = ymd(2026, 12, 21);

        let firmed = PlannedOrder {
            id: "PLO-FIRM-LOCKED-01".to_string(),
            part_id: PartId::new("SHAFT-LOCKED"),
            plant: PlantId::new("P100"),
            kind: PlannedOrderKind::Buy,
            llc: 0,
            start_date: ymd(2026, 12, 15),
            due_date: orig_due,
            qty: Decimal::from(10),
            estimated_cost: Decimal::from(500),
        };

        let mut input = MrpV2Input::new(planning_date, cal)
            .with_part(MrpPartV2::new(
                "SHAFT-LOCKED",
                "P100",
                MakeOrBuyV2::Buy,
                7,
                Decimal::from(50),
            ))
            .with_firmed_planned_orders(vec![firmed.clone()]);
        input.independent_demands = vec![IndependentDemand {
            id: "SO-LOCKED-1".to_string(),
            part_id: PartId::new("SHAFT-LOCKED"),
            plant: PlantId::new("P100"),
            source: DemandSource::SalesOrder,
            due_date: planning_date,
            qty: Decimal::from(10),
        }];

        let out = run_mrp_v2(&input).expect("run mrp");

        let orders: Vec<&PlannedOrder> = out
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("SHAFT-LOCKED"))
            .collect();
        assert_eq!(orders.len(), 1, "{orders:?}");
        assert_eq!(orders[0].id, firmed.id);

        assert!(
            !out.exceptions
                .iter()
                .any(|e| e.reference_id == firmed.id && e.kind == MrpExceptionKind::Expedite),
            "infeasible expedite should not emit Expedite: {:?}",
            out.exceptions
        );
        assert!(
            out.exceptions.iter().any(|e| {
                e.part_id == PartId::new("SHAFT-LOCKED")
                    && e.reference_id == firmed.id
                    && e.kind == MrpExceptionKind::Shortage
                    && e.date == planning_date
                    && e.recommended_date == Some(orig_due)
                    && e.qty == Decimal::from(10)
                    && e.sap_exception_group == 7
            }),
            "un-expeditable firmed order must surface line-down Shortage: {:?}",
            out.exceptions
        );

        let md04 = out
            .md04
            .get(&PartId::new("SHAFT-LOCKED"))
            .expect("md04 for SHAFT-LOCKED");
        assert!(
            md04.rows
                .iter()
                .any(|r| r.date == planning_date && r.available_qty == Decimal::from(-10)),
            "MD04 should reflect negative balance before firmed receipt arrives: {:?}",
            md04.rows
        );
    }

    #[test]
    fn expeditable_firmed_order_pulls_forward_and_emits_expedite() {
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let planning_date = ymd(2026, 12, 14);
        let demand_date = ymd(2026, 12, 23);
        let firmed_due = ymd(2027, 1, 8);

        let firmed = PlannedOrder {
            id: "PLO-FIRM-EXP-01".to_string(),
            part_id: PartId::new("ROTOR-EXP"),
            plant: PlantId::new("P100"),
            kind: PlannedOrderKind::Buy,
            llc: 0,
            start_date: ymd(2027, 1, 1),
            due_date: firmed_due,
            qty: Decimal::from(8),
            estimated_cost: Decimal::from(400),
        };

        let mut input = MrpV2Input::new(planning_date, cal)
            .with_part(MrpPartV2::new(
                "ROTOR-EXP",
                "P100",
                MakeOrBuyV2::Buy,
                5,
                Decimal::from(50),
            ))
            .with_firmed_planned_orders(vec![firmed.clone()]);
        input.independent_demands = vec![IndependentDemand {
            id: "SO-EXP-1".to_string(),
            part_id: PartId::new("ROTOR-EXP"),
            plant: PlantId::new("P100"),
            source: DemandSource::SalesOrder,
            due_date: demand_date,
            qty: Decimal::from(8),
        }];

        let out = run_mrp_v2(&input).expect("run mrp");

        let orders: Vec<&PlannedOrder> = out
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("ROTOR-EXP"))
            .collect();
        assert_eq!(orders.len(), 1, "{orders:?}");
        assert!(
            out.exceptions.iter().any(|e| {
                e.reference_id == firmed.id
                    && e.kind == MrpExceptionKind::Expedite
                    && e.date == firmed_due
                    && e.recommended_date == Some(demand_date)
            }),
            "feasible firmed pull-forward should emit Expedite: {:?}",
            out.exceptions
        );
        assert!(
            !out.exceptions
                .iter()
                .any(|e| e.part_id == PartId::new("ROTOR-EXP") && e.kind == MrpExceptionKind::Shortage),
            "on-time firmed expedite should not emit Shortage: {:?}",
            out.exceptions
        );
    }

    #[test]
    fn bucket_covered_by_generated_planned_order_omits_duplicate_bucket_alert() {
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let planning_date = ymd(2026, 12, 14);

        let mut input = MrpV2Input::new(planning_date, cal)
            .with_part(
                MrpPartV2::new("SPOOL-LATE", "P100", MakeOrBuyV2::Buy, 7, Decimal::from(92))
                    .with_safety_stock(Decimal::from(15)),
            )
            .with_part(
                MrpPartV2::new("SPOOL-ONTIME", "P100", MakeOrBuyV2::Buy, 2, Decimal::from(92))
                    .with_safety_stock(Decimal::from(15)),
            )
            .with_plant_stock("SPOOL-LATE", "P100", Decimal::from(18))
            .with_plant_stock("SPOOL-ONTIME", "P100", Decimal::from(18));

        input.independent_demands = vec![
            // Inside 7-day lead time: generates a past-due PLO carrying its own PastDue + Shortage.
            IndependentDemand {
                id: "SO-LATE".to_string(),
                part_id: PartId::new("SPOOL-LATE"),
                plant: PlantId::new("P100"),
                source: DemandSource::SalesOrder,
                due_date: ymd(2026, 12, 18),
                qty: Decimal::from(6),
            },
            // Outside 2-day lead time: generates an on-time PLO covering the safety-stock dip.
            IndependentDemand {
                id: "SO-ONTIME".to_string(),
                part_id: PartId::new("SPOOL-ONTIME"),
                plant: PlantId::new("P100"),
                source: DemandSource::SalesOrder,
                due_date: ymd(2026, 12, 24),
                qty: Decimal::from(6),
            },
        ];

        let out = run_mrp_v2(&input).expect("run mrp");

        let late_plo = out
            .planned_orders
            .iter()
            .find(|o| o.part_id == PartId::new("SPOOL-LATE"))
            .expect("generated PLO for SPOOL-LATE");
        let late_excs: Vec<&MrpException> = out
            .exceptions
            .iter()
            .filter(|e| e.part_id == PartId::new("SPOOL-LATE"))
            .collect();
        assert!(
            !late_excs.iter().any(|e| e.reference_id.starts_with("BUCKET-")),
            "generated PLO bucket must not emit duplicate BUCKET alert: {late_excs:?}"
        );
        assert!(
            !late_excs
                .iter()
                .any(|e| e.kind == MrpExceptionKind::SafetyStockBreach),
            "past-due PLO bucket already carries Shortage/PastDue without duplicate SafetyStockBreach: {late_excs:?}"
        );
        assert!(
            late_excs
                .iter()
                .any(|e| e.reference_id == late_plo.id && e.kind == MrpExceptionKind::Shortage),
            "expected Shortage linked to generated PLO '{}': {late_excs:?}",
            late_plo.id
        );

        let ontime_plo = out
            .planned_orders
            .iter()
            .find(|o| o.part_id == PartId::new("SPOOL-ONTIME"))
            .expect("generated PLO for SPOOL-ONTIME");
        let ontime_excs: Vec<&MrpException> = out
            .exceptions
            .iter()
            .filter(|e| e.part_id == PartId::new("SPOOL-ONTIME"))
            .collect();
        assert!(
            !ontime_excs
                .iter()
                .any(|e| e.reference_id.starts_with("BUCKET-")),
            "on-time generated PLO bucket must not emit BUCKET alert: {ontime_excs:?}"
        );
        assert!(
            ontime_excs.iter().any(|e| {
                e.reference_id == ontime_plo.id && e.kind == MrpExceptionKind::SafetyStockBreach
            }),
            "on-time safety-stock breach should reference generated PLO '{}': {ontime_excs:?}",
            ontime_plo.id
        );
    }
}
