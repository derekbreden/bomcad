use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpError, ErpResult, PartId};
use bomcad_ops::{Routing, WorkCenter, WorkCenterId, WorkOrder};
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use crate::model::{PeggingLink, PlannedOrder, PlannedOrderKind};

/// Configuration of shop-floor resources and open orders for Finite-Capacity APS scheduling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApsConfig {
    pub work_centers: Vec<WorkCenter>,
    pub routings: BTreeMap<PartId, Routing>,
    pub open_work_orders: Vec<WorkOrder>,
    /// Optional per-(work_center, date) daily capacity overrides in minutes (`0` = outage).
    #[serde(default)]
    pub capacity_overrides: BTreeMap<(WorkCenterId, NaiveDate), u32>,
}

impl ApsConfig {
    pub fn new(
        work_centers: Vec<WorkCenter>,
        routings: BTreeMap<PartId, Routing>,
        open_work_orders: Vec<WorkOrder>,
    ) -> Self {
        Self {
            work_centers,
            routings,
            open_work_orders,
            capacity_overrides: BTreeMap::new(),
        }
    }

    pub fn set_outage(
        &mut self,
        work_center_id: WorkCenterId,
        start_date: NaiveDate,
        end_date: NaiveDate,
        reduced_capacity_minutes: u32,
    ) {
        let mut d = start_date;
        while d <= end_date {
            self.capacity_overrides
                .insert((work_center_id.clone(), d), reduced_capacity_minutes);
            match d.checked_add_signed(Duration::days(1)) {
                Some(next) => d = next,
                None => break,
            }
        }
    }
}

/// Daily allocation slice of an operation on a work center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyOpAllocation {
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub minutes: Decimal,
}

/// Finite-capacity scheduled routing operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledOperation {
    pub order_id: String,
    pub is_firm_work_order: bool,
    pub part_id: PartId,
    pub seq: u32,
    pub work_center_id: WorkCenterId,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub active_minutes: Decimal,
    pub daily_allocations: Vec<DailyOpAllocation>,
}

/// Finite-feasible Capable-To-Promise (CTP) completion summary for a single order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCtp {
    pub order_id: String,
    pub is_firm_work_order: bool,
    pub part_id: PartId,
    pub requested_due_date: NaiveDate,
    pub finite_start_date: NaiveDate,
    pub ctp_date: NaiveDate,
    pub on_time: bool,
    /// Calendar days late beyond `requested_due_date` (0 if on time or early).
    pub delay_days: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_work_center: Option<WorkCenterId>,
}

/// Daily capacity bucket load summary for a work center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCenterDayLoad {
    pub date: NaiveDate,
    pub capacity_minutes: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub finite_loaded_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unconstrained_loaded_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub finite_load_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unconstrained_load_pct: Decimal,
    pub overloaded: bool,
}

/// Aggregated utilization and overload metrics for one work center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCenterLoadSummary {
    pub work_center_id: WorkCenterId,
    pub daily_buckets: Vec<WorkCenterDayLoad>,
    #[serde(with = "rust_decimal::serde::str")]
    pub peak_finite_load_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub peak_unconstrained_load_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub avg_finite_utilization_pct: Decimal,
    pub overloaded_days: usize,
}

/// APS capacity exception kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapacityExceptionKind {
    Overload,
    LateCompletion,
    OutageImpact,
    MissingRouting,
}

/// Actionable finite-capacity scheduling exception.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapacityException {
    pub kind: CapacityExceptionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_center_id: Option<WorkCenterId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub load_pct: Decimal,
    pub message: String,
}

/// Complete output of the Finite-Capacity APS scheduler.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApsSchedule {
    pub planning_date: NaiveDate,
    pub operations: Vec<ScheduledOperation>,
    pub order_ctps: BTreeMap<String, OrderCtp>,
    pub work_center_loads: BTreeMap<WorkCenterId, WorkCenterLoadSummary>,
    pub exceptions: Vec<CapacityException>,
}

struct SchedulableOrder {
    order_id: String,
    is_firm_work_order: bool,
    part_id: PartId,
    qty: Decimal,
    llc: u32,
    earliest_start: NaiveDate,
    requested_due: NaiveDate,
    confirmed_seqs: BTreeSet<u32>,
}

/// Schedules firm open `WorkOrder`s and MRP `PlannedOrder` (`Make`) operations across
/// `WorkCenter` daily capacity buckets, respecting multi-level child-before-parent
/// dependencies, computing load percentages, overload exceptions, and finite-feasible CTP dates.
pub fn schedule_finite_capacity(
    planning_date: NaiveDate,
    config: &ApsConfig,
    planned_orders: &[PlannedOrder],
    pegging_links: &[PeggingLink],
) -> ErpResult<ApsSchedule> {
    let mut wc_map: BTreeMap<WorkCenterId, &WorkCenter> = BTreeMap::new();
    for wc in &config.work_centers {
        wc.validate()?;
        wc_map.insert(wc.id.clone(), wc);
    }

    // Build parent_planned_order_id -> child planned_order_ids dependency graph for Make orders.
    let make_ids: BTreeSet<&str> = planned_orders
        .iter()
        .filter(|o| matches!(o.kind, PlannedOrderKind::Make))
        .map(|o| o.id.as_str())
        .collect();
    let mut children_by_parent: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for link in pegging_links {
        if let Some(parent_id) = &link.parent_planned_order_id {
            if make_ids.contains(parent_id.as_str()) && make_ids.contains(link.planned_order_id.as_str()) {
                children_by_parent
                    .entry(parent_id.clone())
                    .or_default()
                    .push(link.planned_order_id.clone());
            }
        }
    }

    // Collect firm work orders first, then planned make orders (deepest LLC first so subassemblies
    // receive finite CTP dates before their parent assemblies are scheduled).
    let mut firm_orders: Vec<SchedulableOrder> = config
        .open_work_orders
        .iter()
        .filter(|wo| wo.status.is_open_for_scheduling() && wo.remaining_qty_to_produce() > Decimal::ZERO)
        .map(|wo| {
            let mut confirmed_by_seq: BTreeMap<u32, Decimal> = BTreeMap::new();
            for c in &wo.confirmations {
                *confirmed_by_seq.entry(c.seq).or_insert(Decimal::ZERO) +=
                    c.good_qty + c.scrap_qty;
            }
            let confirmed_seqs: BTreeSet<u32> = confirmed_by_seq
                .into_iter()
                .filter(|(_, total)| *total >= wo.planned_qty.value)
                .map(|(seq, _)| seq)
                .collect();
            SchedulableOrder {
                order_id: wo.id.0.clone(),
                is_firm_work_order: true,
                part_id: wo.part_id.clone(),
                qty: wo.remaining_qty_to_produce(),
                llc: u32::MAX,
                earliest_start: wo.planned_start.max(planning_date),
                requested_due: wo.planned_due,
                confirmed_seqs,
            }
        })
        .collect();
    firm_orders.sort_by(|a, b| {
        a.requested_due
            .cmp(&b.requested_due)
            .then_with(|| a.order_id.cmp(&b.order_id))
    });

    let mut make_planned: Vec<SchedulableOrder> = planned_orders
        .iter()
        .filter(|plo| matches!(plo.kind, PlannedOrderKind::Make))
        .map(|plo| SchedulableOrder {
            order_id: plo.id.clone(),
            is_firm_work_order: false,
            part_id: plo.part_id.clone(),
            qty: plo.qty,
            llc: plo.llc,
            earliest_start: plo.start_date.max(planning_date),
            requested_due: plo.due_date,
            confirmed_seqs: BTreeSet::new(),
        })
        .collect();
    make_planned.sort_by(|a, b| {
        Reverse(a.llc)
            .cmp(&Reverse(b.llc))
            .then_with(|| a.requested_due.cmp(&b.requested_due))
            .then_with(|| a.order_id.cmp(&b.order_id))
    });

    let mut ordered_jobs = Vec::with_capacity(firm_orders.len() + make_planned.len());
    ordered_jobs.extend(firm_orders);
    ordered_jobs.extend(make_planned);

    let mut finite_loaded: BTreeMap<(WorkCenterId, NaiveDate), Decimal> = BTreeMap::new();
    let mut unconstrained_loaded: BTreeMap<(WorkCenterId, NaiveDate), Decimal> = BTreeMap::new();
    let mut active_dates_by_wc: BTreeMap<WorkCenterId, BTreeSet<NaiveDate>> = BTreeMap::new();
    for (wc_id, date) in config.capacity_overrides.keys() {
        active_dates_by_wc.entry(wc_id.clone()).or_default().insert(*date);
    }

    let mut scheduled_ops: Vec<ScheduledOperation> = Vec::new();
    let mut order_ctps: BTreeMap<String, OrderCtp> = BTreeMap::new();
    let mut exceptions: Vec<CapacityException> = Vec::new();

    for job in ordered_jobs {
        // Respect child Make order CTP dates BEFORE routing lookup so an unrouted intermediate
        // Make assembly still propagates child CTPs upward to parent assemblies.
        let mut earliest_start = job.earliest_start;
        if let Some(child_ids) = children_by_parent.get(&job.order_id) {
            for cid in child_ids {
                if let Some(child_ctp) = order_ctps.get(cid) {
                    if child_ctp.ctp_date > earliest_start {
                        earliest_start = child_ctp.ctp_date;
                    }
                }
            }
        }

        let Some(routing) = config.routings.get(&job.part_id) else {
            exceptions.push(CapacityException {
                kind: CapacityExceptionKind::MissingRouting,
                work_center_id: None,
                order_id: Some(job.order_id.clone()),
                date: job.requested_due,
                load_pct: Decimal::ZERO,
                message: format!(
                    "No routing configured for make part '{}' (order '{}')",
                    job.part_id, job.order_id
                ),
            });
            let ctp_date = job.requested_due.max(earliest_start);
            let on_time = ctp_date <= job.requested_due;
            let delay_days = (ctp_date - job.requested_due).num_days().max(0);
            if !on_time {
                exceptions.push(CapacityException {
                    kind: CapacityExceptionKind::LateCompletion,
                    work_center_id: None,
                    order_id: Some(job.order_id.clone()),
                    date: ctp_date,
                    load_pct: Decimal::ZERO,
                    message: format!(
                        "Order '{}' ({}) finishes {} ({}d late vs requested due {}; missing routing)",
                        job.order_id, job.part_id, ctp_date, delay_days, job.requested_due
                    ),
                });
            }
            order_ctps.insert(
                job.order_id.clone(),
                OrderCtp {
                    order_id: job.order_id,
                    is_firm_work_order: job.is_firm_work_order,
                    part_id: job.part_id,
                    requested_due_date: job.requested_due,
                    finite_start_date: earliest_start,
                    ctp_date,
                    on_time,
                    delay_days,
                    bottleneck_work_center: None,
                },
            );
            continue;
        };

        let mut cur_finite_date = earliest_start;
        let mut cur_finite_elapsed = Decimal::ZERO;
        let mut cur_unconstrained_date = job.earliest_start;
        let mut cur_unconstrained_elapsed = Decimal::ZERO;
        let mut first_op_start: Option<NaiveDate> = None;
        let mut last_op_end: Option<NaiveDate> = None;
        // Tuple: ((incremental_queue_delay_days, active_load_days, active_minutes), wc_id)
        let mut worst_delay_wc: Option<((i64, Decimal, Decimal), WorkCenterId)> = None;
        let mut outage_hit_wc: Option<(WorkCenterId, NaiveDate)> = None;
        // A single physical unit cannot execute faster than 24h (1,440 min) per calendar day;
        // multi-unit batches can use parallel machines up to `1,440 * qty` per day.
        let max_physical_order_day_min = Decimal::from(1_440)
            .checked_mul(job.qty.max(Decimal::ONE))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "order '{}' quantity ({}) overflows daily physical capacity minutes",
                    job.order_id, job.qty
                ))
            })?;

        for op in &routing.operations {
            if job.confirmed_seqs.contains(&op.seq) {
                continue;
            }
            let wc = wc_map.get(&op.work_center_id).copied().ok_or_else(|| {
                ErpError::NotFound(format!(
                    "work center '{}' referenced by routing '{}' op {} not found in APS config",
                    op.work_center_id, routing.id, op.seq
                ))
            })?;

            let active_min = op.checked_active_minutes(job.qty)?;
            let nominal_cap = Decimal::from(wc.daily_capacity_minutes);
            let nominal_order_cap = nominal_cap.min(max_physical_order_day_min);

            if active_min > Decimal::ZERO {
                if nominal_order_cap <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "work center '{}' has zero daily capacity for order '{}' op {}",
                        wc.id, job.order_id, op.seq
                    )));
                }
                let min_nominal_days = active_min.checked_div(nominal_order_cap).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "order '{}' op {} active duration ratio overflow",
                        job.order_id, op.seq
                    ))
                })?;
                if min_nominal_days > Decimal::from(3650) {
                    return Err(ErpError::Validation(format!(
                        "order '{}' op {} requires {} nominal working days on work center '{}', exceeding the 3650-day (10-year) APS horizon",
                        job.order_id,
                        op.seq,
                        min_nominal_days.ceil(),
                        wc.id
                    )));
                }
            }

            // 1. Unconstrained infinite-capacity load placement (reveals peak demand overloads).
            let mut u_date = next_working_or_override_day(
                wc,
                cur_unconstrained_date,
                &config.capacity_overrides,
            )?;
            let mut u_elapsed_today = if u_date == cur_unconstrained_date {
                cur_unconstrained_elapsed
            } else {
                Decimal::ZERO
            };
            let mut u_rem = active_min;
            let mut u_end_elapsed = u_elapsed_today;
            let mut u_search_days = 0u32;
            while u_rem > Decimal::ZERO {
                u_search_days += 1;
                if u_search_days > 3650 {
                    return Err(ErpError::Validation(format!(
                        "work center '{}' unconstrained loading exceeded 10-year (3650-day) APS horizon for order '{}'",
                        wc.id, job.order_id
                    )));
                }
                let rem_shift = (nominal_order_cap - u_elapsed_today).max(Decimal::ZERO);
                if rem_shift > Decimal::ZERO {
                    let take = u_rem.min(rem_shift);
                    let unc_slot = unconstrained_loaded
                        .entry((wc.id.clone(), u_date))
                        .or_default();
                    *unc_slot = unc_slot.checked_add(take).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "unconstrained load numeric overflow on work center '{}' date {}",
                            wc.id, u_date
                        ))
                    })?;
                    active_dates_by_wc.entry(wc.id.clone()).or_default().insert(u_date);
                    u_rem -= take;
                    u_end_elapsed = u_elapsed_today.checked_add(take).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "unconstrained elapsed minutes numeric overflow on work center '{}'",
                            wc.id
                        ))
                    })?;
                }
                if u_rem > Decimal::ZERO {
                    let next_day = checked_next_day(
                        u_date,
                        &format!("unconstrained load for order '{}' on '{}'", job.order_id, wc.id),
                    )?;
                    u_date =
                        next_working_or_override_day(wc, next_day, &config.capacity_overrides)?;
                    u_elapsed_today = Decimal::ZERO;
                }
            }
            let unconstrained_op_end = u_date;

            // 2. Finite-capacity forward loading into available daily buckets.
            let mut f_date = cur_finite_date;
            let mut f_rem = active_min;
            let mut op_start: Option<NaiveDate> = None;
            let mut op_end: Option<NaiveDate> = None;
            let mut op_end_elapsed = cur_finite_elapsed;
            let mut allocations: Vec<DailyOpAllocation> = Vec::new();
            let mut search_days = 0u32;

            if f_rem.is_zero() {
                let d = next_working_or_override_day(wc, f_date, &config.capacity_overrides)?;
                op_start = Some(d);
                op_end = Some(d);
                op_end_elapsed = if d == cur_finite_date {
                    cur_finite_elapsed
                } else {
                    Decimal::ZERO
                };
            }

            while f_rem > Decimal::ZERO {
                search_days += 1;
                if search_days > 3650 {
                    return Err(ErpError::Validation(format!(
                        "work center '{}' has no available finite capacity within 10 years for order '{}'",
                        wc.id, job.order_id
                    )));
                }
                let day_cap_u32 = effective_capacity_minutes(wc, f_date, &config.capacity_overrides);
                if day_cap_u32 == 0 {
                    // Check if this was a working day zeroed out by an outage override!
                    if wc.calendar.is_working_day(f_date)
                        && config
                            .capacity_overrides
                            .get(&(wc.id.clone(), f_date))
                            .copied()
                            == Some(0)
                    {
                        if outage_hit_wc.is_none() {
                            outage_hit_wc = Some((wc.id.clone(), f_date));
                        }
                    }
                    f_date = checked_next_day(
                        f_date,
                        &format!("finite load for order '{}' on '{}'", job.order_id, wc.id),
                    )?;
                    continue;
                }

                let day_cap = Decimal::from(day_cap_u32);
                let already = finite_loaded
                    .get(&(wc.id.clone(), f_date))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                let avail = (day_cap - already).max(Decimal::ZERO);
                let order_day_cap = day_cap.min(max_physical_order_day_min);
                let elapsed_today = if f_date == cur_finite_date {
                    cur_finite_elapsed
                } else {
                    Decimal::ZERO
                };
                let rem_order_shift = (order_day_cap - elapsed_today).max(Decimal::ZERO);
                let usable = avail.min(rem_order_shift);

                if usable > Decimal::ZERO {
                    let take = f_rem.min(usable);
                    let fin_slot = finite_loaded.entry((wc.id.clone(), f_date)).or_default();
                    *fin_slot = fin_slot.checked_add(take).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "finite load numeric overflow on work center '{}' date {}",
                            wc.id, f_date
                        ))
                    })?;
                    active_dates_by_wc.entry(wc.id.clone()).or_default().insert(f_date);
                    allocations.push(DailyOpAllocation {
                        date: f_date,
                        minutes: take,
                    });
                    if op_start.is_none() {
                        op_start = Some(f_date);
                    }
                    op_end = Some(f_date);
                    // On a single-station WC (day_cap <= order_day_cap), finish timestamp reflects
                    // any queued work ahead of this job on the same shift as well as elapsed_today.
                    let start_in_day = if day_cap <= order_day_cap {
                        elapsed_today.max(already)
                    } else {
                        elapsed_today
                    };
                    op_end_elapsed = (start_in_day + take).min(order_day_cap);
                    f_rem -= take;
                }
                if f_rem > Decimal::ZERO {
                    f_date = checked_next_day(
                        f_date,
                        &format!("finite load for order '{}' on '{}'", job.order_id, wc.id),
                    )?;
                }
            }

            let op_start = op_start.unwrap_or(cur_finite_date);
            let op_end = op_end.unwrap_or(cur_finite_date);
            if first_op_start.is_none() {
                first_op_start = Some(op_start);
            }
            last_op_end = Some(op_end);

            // Track incremental per-operation queueing delay (not cumulative upstream shift)
            // and break zero-slip ties by longest active work-center duration/load.
            // If the upstream op finished at/after this work center's shift window, advance the
            // nominal start baseline to the next calendar day so cross-shift clock handoff on an
            // empty work center is never miscounted as queueing wait.
            let nominal_base_date =
                if !nominal_order_cap.is_zero() && cur_finite_elapsed >= nominal_order_cap {
                    checked_next_day(
                        cur_finite_date,
                        &format!("nominal start for order '{}' on '{}'", job.order_id, wc.id),
                    )?
                } else {
                    cur_finite_date
                };
            let nominal_op_start =
                next_working_or_override_day(wc, nominal_base_date, &config.capacity_overrides)?;
            let start_wait_days = wc
                .calendar
                .working_days_between(nominal_op_start, op_start)
                .max(0);
            let actual_exec_span_days = if active_min.is_zero() {
                0i64
            } else {
                (wc.calendar.working_days_between(op_start, op_end).max(0) + 1)
                    .max(allocations.len() as i64)
            };
            let start_offset = if op_start == cur_finite_date
                && !nominal_order_cap.is_zero()
                && cur_finite_elapsed < nominal_order_cap
            {
                cur_finite_elapsed
            } else {
                Decimal::ZERO
            };
            let unconstrained_op_days = if active_min.is_zero() || nominal_order_cap.is_zero() {
                0i64
            } else {
                let span_min = start_offset.checked_add(active_min).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "order '{}' op {} span minutes numeric overflow",
                        job.order_id, op.seq
                    ))
                })?;
                span_min
                    .checked_div(nominal_order_cap)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "order '{}' op {} unconstrained days division overflow",
                            job.order_id, op.seq
                        ))
                    })?
                    .ceil()
                    .to_string()
                    .parse::<i64>()
                    .unwrap_or(1)
            };
            let op_queue_delay =
                (start_wait_days + actual_exec_span_days - unconstrained_op_days).max(0);
            let op_load_days = if !nominal_order_cap.is_zero() {
                active_min.checked_div(nominal_order_cap).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "order '{}' op {} load days division overflow",
                        job.order_id, op.seq
                    ))
                })?
            } else {
                Decimal::ZERO
            };
            let op_score = (op_queue_delay, op_load_days, active_min);
            match &worst_delay_wc {
                Some((best, _)) if op_score <= *best => {}
                _ => worst_delay_wc = Some((op_score, wc.id.clone())),
            }

            // Advance clock for subsequent operation consistently in both unconstrained
            // and finite timelines without flooring sub-day queue_minutes to zero, and
            // advance to the next working day whenever this operation finished at end-of-shift.
            let queue_days = if op.queue_minutes > Decimal::ZERO && wc.daily_capacity_minutes > 0 {
                let d_cap = Decimal::from(wc.daily_capacity_minutes);
                let ceil_days = (op.queue_minutes / d_cap).ceil();
                ceil_days.to_string().parse::<i64>().unwrap_or(1).max(1)
            } else {
                0
            };
            let end_day_cap = Decimal::from(effective_capacity_minutes(
                wc,
                op_end,
                &config.capacity_overrides,
            ))
            .min(max_physical_order_day_min);

            if queue_days > 0 {
                if queue_days > 3650 {
                    return Err(ErpError::Validation(format!(
                        "order '{}' op {} queue duration ({queue_days} days) exceeds 3650-day APS horizon",
                        job.order_id, op.seq
                    )));
                }
                cur_unconstrained_date = wc
                    .calendar
                    .add_working_days(unconstrained_op_end, queue_days);
                cur_unconstrained_elapsed = Decimal::ZERO;
                cur_finite_date = wc.calendar.add_working_days(op_end, queue_days);
                cur_finite_elapsed = Decimal::ZERO;
            } else {
                if !nominal_order_cap.is_zero() && u_end_elapsed >= nominal_order_cap {
                    cur_unconstrained_date = checked_next_day(
                        unconstrained_op_end,
                        &format!("unconstrained op handoff for order '{}' on '{}'", job.order_id, wc.id),
                    )?;
                    cur_unconstrained_elapsed = Decimal::ZERO;
                } else {
                    cur_unconstrained_date = unconstrained_op_end;
                    cur_unconstrained_elapsed = u_end_elapsed;
                }

                if !end_day_cap.is_zero() && op_end_elapsed >= end_day_cap {
                    cur_finite_date = checked_next_day(
                        op_end,
                        &format!("finite op handoff for order '{}' on '{}'", job.order_id, wc.id),
                    )?;
                    cur_finite_elapsed = Decimal::ZERO;
                } else {
                    cur_finite_date = op_end;
                    cur_finite_elapsed = op_end_elapsed;
                }
            }

            scheduled_ops.push(ScheduledOperation {
                order_id: job.order_id.clone(),
                is_firm_work_order: job.is_firm_work_order,
                part_id: job.part_id.clone(),
                seq: op.seq,
                work_center_id: wc.id.clone(),
                start_date: op_start,
                end_date: op_end,
                active_minutes: active_min,
                daily_allocations: allocations,
            });
        }

        let finite_start = first_op_start.unwrap_or(earliest_start);
        let ctp_date = last_op_end.unwrap_or(earliest_start);
        let delay_days = (ctp_date - job.requested_due).num_days().max(0);
        let on_time = ctp_date <= job.requested_due;
        let bottleneck = worst_delay_wc.map(|(_, wc_id)| wc_id);

        if let Some((outage_wc, outage_date)) = outage_hit_wc {
            exceptions.push(CapacityException {
                kind: CapacityExceptionKind::OutageImpact,
                work_center_id: Some(outage_wc.clone()),
                order_id: Some(job.order_id.clone()),
                date: outage_date,
                load_pct: Decimal::ZERO,
                message: format!(
                    "Order '{}' displaced by outage on '{}' starting {}",
                    job.order_id, outage_wc, outage_date
                ),
            });
        }

        if !on_time {
            exceptions.push(CapacityException {
                kind: CapacityExceptionKind::LateCompletion,
                work_center_id: bottleneck.clone(),
                order_id: Some(job.order_id.clone()),
                date: ctp_date,
                load_pct: Decimal::from(100),
                message: format!(
                    "Order '{}' ({}) finite CTP {} slips {} days past requested due {}",
                    job.order_id, job.part_id, ctp_date, delay_days, job.requested_due
                ),
            });
        }

        order_ctps.insert(
            job.order_id.clone(),
            OrderCtp {
                order_id: job.order_id,
                is_firm_work_order: job.is_firm_work_order,
                part_id: job.part_id,
                requested_due_date: job.requested_due,
                finite_start_date: finite_start,
                ctp_date,
                on_time,
                delay_days,
                bottleneck_work_center: bottleneck,
            },
        );
    }

    // Build WorkCenterLoadSummary & Overload exceptions across all active dates.
    let mut work_center_loads: BTreeMap<WorkCenterId, WorkCenterLoadSummary> = BTreeMap::new();
    let hundred = Decimal::from(100);

    for (wc_id, wc) in &wc_map {
        let dates = active_dates_by_wc.get(wc_id).cloned().unwrap_or_default();
        let mut buckets = Vec::with_capacity(dates.len());
        let mut peak_finite = Decimal::ZERO;
        let mut peak_unconstrained = Decimal::ZERO;
        let mut sum_finite_pct = Decimal::ZERO;
        let mut non_zero_cap_days = 0usize;
        let mut overloaded_days = 0usize;

        for dt in dates {
            let cap_u32 = effective_capacity_minutes(wc, dt, &config.capacity_overrides);
            let cap_dec = Decimal::from(cap_u32);
            let fin = finite_loaded
                .get(&(wc_id.clone(), dt))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let unc = unconstrained_loaded
                .get(&(wc_id.clone(), dt))
                .copied()
                .unwrap_or(Decimal::ZERO);

            let fin_pct = if cap_dec > Decimal::ZERO {
                let num = fin.checked_mul(hundred).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "finite load percentage numeric overflow on work center '{}' date {}",
                        wc_id, dt
                    ))
                })?;
                let ratio = num.checked_div(cap_dec).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "finite load percentage division overflow on work center '{}' date {}",
                        wc_id, dt
                    ))
                })?;
                round_pct(ratio)
            } else {
                Decimal::ZERO
            };
            let unc_pct = if cap_dec > Decimal::ZERO {
                let num = unc.checked_mul(hundred).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "unconstrained load percentage numeric overflow on work center '{}' date {}",
                        wc_id, dt
                    ))
                })?;
                let ratio = num.checked_div(cap_dec).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "unconstrained load percentage division overflow on work center '{}' date {}",
                        wc_id, dt
                    ))
                })?;
                round_pct(ratio)
            } else if unc > Decimal::ZERO {
                Decimal::from(999)
            } else {
                Decimal::ZERO
            };

            let overloaded = unc > cap_dec;
            if overloaded {
                overloaded_days += 1;
                exceptions.push(CapacityException {
                    kind: CapacityExceptionKind::Overload,
                    work_center_id: Some(wc_id.clone()),
                    order_id: None,
                    date: dt,
                    load_pct: unc_pct,
                    message: format!(
                        "Work center '{}' overloaded on {} ({} min requested vs {} min cap, {}%)",
                        wc_id, dt, unc, cap_u32, unc_pct
                    ),
                });
            }

            if fin_pct > peak_finite {
                peak_finite = fin_pct;
            }
            if unc_pct > peak_unconstrained {
                peak_unconstrained = unc_pct;
            }
            if cap_u32 > 0 {
                sum_finite_pct = sum_finite_pct.checked_add(fin_pct).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "utilization sum numeric overflow on work center '{}'",
                        wc_id
                    ))
                })?;
                non_zero_cap_days += 1;
            }

            buckets.push(WorkCenterDayLoad {
                date: dt,
                capacity_minutes: cap_u32,
                finite_loaded_minutes: fin,
                unconstrained_loaded_minutes: unc,
                finite_load_pct: fin_pct,
                unconstrained_load_pct: unc_pct,
                overloaded,
            });
        }

        let avg_finite = if non_zero_cap_days > 0 {
            round_pct(sum_finite_pct / Decimal::from(non_zero_cap_days as u64))
        } else {
            Decimal::ZERO
        };

        work_center_loads.insert(
            wc_id.clone(),
            WorkCenterLoadSummary {
                work_center_id: wc_id.clone(),
                daily_buckets: buckets,
                peak_finite_load_pct: peak_finite,
                peak_unconstrained_load_pct: peak_unconstrained,
                avg_finite_utilization_pct: avg_finite,
                overloaded_days,
            },
        );
    }

    Ok(ApsSchedule {
        planning_date,
        operations: scheduled_ops,
        order_ctps,
        work_center_loads,
        exceptions,
    })
}

fn effective_capacity_minutes(
    wc: &WorkCenter,
    date: NaiveDate,
    overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
) -> u32 {
    if let Some(&cap) = overrides.get(&(wc.id.clone(), date)) {
        return cap;
    }
    if wc.calendar.is_working_day(date) {
        wc.daily_capacity_minutes
    } else {
        0
    }
}

fn checked_next_day(date: NaiveDate, ctx: &str) -> ErpResult<NaiveDate> {
    date.checked_add_signed(Duration::days(1)).ok_or_else(|| {
        ErpError::Validation(format!("{ctx}: calendar date overflow beyond {date}"))
    })
}

fn next_working_or_override_day(
    wc: &WorkCenter,
    mut date: NaiveDate,
    overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
) -> ErpResult<NaiveDate> {
    for _ in 0..3650 {
        if wc.calendar.is_working_day(date)
            || overrides
                .get(&(wc.id.clone(), date))
                .copied()
                .unwrap_or(0)
                > 0
        {
            return Ok(date);
        }
        date = checked_next_day(
            date,
            &format!("work center '{}' next working day search", wc.id),
        )?;
    }
    Err(ErpError::Validation(format!(
        "work center '{}' has no working day or capacity override within 10 years starting {}",
        wc.id, date
    )))
}

fn round_pct(val: Decimal) -> Decimal {
    val.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}
