use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpResult, PartId};
use bomcad_mrp::{
    schedule_finite_capacity, ApsConfig, ApsSchedule, CapacityException, CapacityExceptionKind,
    PeggingLink, PlannedOrder, WhatIfDelta,
};
use bomcad_ops::{WorkCenter, WorkCenterId};
use chrono::{Duration, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::equipment::EquipmentId;
use crate::order::{MaintenanceOrderId, MaintenanceOrderKind};

/// Maintenance-driven capacity reduction or outage on a shop-floor [`WorkCenter`],
/// directly consumable by `bomcad_mrp::ApsConfig` and `bomcad_mrp::WhatIfDelta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCenterOutage {
    pub order_id: MaintenanceOrderId,
    pub equipment_id: EquipmentId,
    pub work_center_id: WorkCenterId,
    pub kind: MaintenanceOrderKind,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    /// Planned or estimated maintenance downtime in minutes.
    pub downtime_minutes: u32,
    /// Fraction of the work center's daily capacity represented by this asset (`(0, 1]`).
    #[serde(with = "rust_decimal::serde::str")]
    pub capacity_share: Decimal,
    /// Daily remaining capacity override in minutes (`0` = complete outage).
    pub reduced_capacity_minutes: u32,
    pub reason: String,
}

impl WorkCenterOutage {
    /// Converts this maintenance outage directly into a `bomcad_mrp::WhatIfDelta::WorkCenterOutage`.
    pub fn to_what_if_delta(&self) -> WhatIfDelta {
        WhatIfDelta::WorkCenterOutage {
            work_center_id: self.work_center_id.clone(),
            start_date: self.start_date,
            end_date: self.end_date,
            reduced_capacity_minutes: self.reduced_capacity_minutes,
        }
    }

    /// Computes the exact capacity minutes lost on each affected working day of `wc`.
    ///
    /// - Active `Breakdown` orders remove the machine's full daily share across every working day
    ///   in `[start_date, end_date]` (i.e. `0` remaining minutes for a single-machine work center).
    /// - Scheduled `Preventive` and `Calibration` orders deduct `downtime_minutes` sequentially
    ///   across the working days in `[start_date, end_date]`.
    pub fn daily_lost_minutes_for_work_center(&self, wc: &WorkCenter) -> BTreeMap<NaiveDate, u32> {
        let mut lost = BTreeMap::new();
        if self.start_date > self.end_date || wc.daily_capacity_minutes == 0 {
            return lost;
        }

        let machine_daily_cap = machine_daily_capacity(wc.daily_capacity_minutes, self.capacity_share);
        if machine_daily_cap == 0 {
            return lost;
        }

        match self.kind {
            MaintenanceOrderKind::Breakdown => {
                let mut d = self.start_date;
                while d <= self.end_date {
                    if wc.is_working_day(d) {
                        lost.insert(d, machine_daily_cap);
                    }
                    match d.checked_add_signed(Duration::days(1)) {
                        Some(next) => d = next,
                        None => break,
                    }
                }
            }
            MaintenanceOrderKind::Preventive | MaintenanceOrderKind::Calibration => {
                let mut remaining = self.downtime_minutes;
                if remaining == 0 {
                    return lost;
                }
                let mut d = self.start_date;
                while d <= self.end_date && remaining > 0 {
                    if wc.is_working_day(d) {
                        let take = remaining.min(machine_daily_cap);
                        if take > 0 {
                            lost.insert(d, take);
                            remaining -= take;
                        }
                    }
                    match d.checked_add_signed(Duration::days(1)) {
                        Some(next) => d = next,
                        None => break,
                    }
                }
            }
        }

        lost
    }
}

pub(crate) fn machine_daily_capacity(daily_capacity_minutes: u32, share: Decimal) -> u32 {
    if daily_capacity_minutes == 0 || share <= Decimal::ZERO {
        return 0;
    }
    let raw = (Decimal::from(daily_capacity_minutes) * share)
        .round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven);
    raw.to_string()
        .parse::<u32>()
        .unwrap_or(daily_capacity_minutes)
        .min(daily_capacity_minutes)
}

/// Applies maintenance [`WorkCenterOutage`]s directly to a `bomcad_mrp::ApsConfig`'s
/// `capacity_overrides`, accurately combining overlapping outages on the same work center.
///
/// Returns the map of `(WorkCenterId, NaiveDate) -> effective_capacity_minutes` overrides written.
pub fn apply_outages_to_aps_config(
    aps_config: &mut ApsConfig,
    outages: &[WorkCenterOutage],
) -> BTreeMap<(WorkCenterId, NaiveDate), u32> {
    let wc_map: BTreeMap<WorkCenterId, WorkCenter> = aps_config
        .work_centers
        .iter()
        .map(|wc| (wc.id.clone(), wc.clone()))
        .collect();

    let mut lost_by_wc_day: BTreeMap<(WorkCenterId, NaiveDate), u32> = BTreeMap::new();
    for outage in outages {
        let Some(wc) = wc_map.get(&outage.work_center_id) else {
            continue;
        };
        for (date, lost_min) in outage.daily_lost_minutes_for_work_center(wc) {
            let entry = lost_by_wc_day
                .entry((outage.work_center_id.clone(), date))
                .or_insert(0);
            *entry = entry.saturating_add(lost_min);
        }
    }

    let mut applied = BTreeMap::new();
    for ((wc_id, date), lost_min) in lost_by_wc_day {
        let Some(wc) = wc_map.get(&wc_id) else {
            continue;
        };
        let base_cap = aps_config
            .capacity_overrides
            .get(&(wc_id.clone(), date))
            .copied()
            .unwrap_or_else(|| {
                if wc.is_working_day(date) {
                    wc.daily_capacity_minutes
                } else {
                    0
                }
            });
        let reduced = base_cap.saturating_sub(lost_min);
        aps_config
            .capacity_overrides
            .insert((wc_id.clone(), date), reduced);
        applied.insert((wc_id, date), reduced);
    }

    applied
}

/// Production order (firm `WorkOrder` or MRP `PlannedOrder`) whose finite-capacity CTP date
/// slipped due to active maintenance/breakdown outages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayedProductionOrder {
    pub order_id: String,
    pub is_firm_work_order: bool,
    pub part_id: PartId,
    pub requested_due_date: NaiveDate,
    pub baseline_ctp_date: NaiveDate,
    pub revised_ctp_date: NaiveDate,
    /// Calendar days slipped beyond the baseline finite-capacity CTP (`revised - baseline`).
    pub slip_days: i64,
    /// Total calendar days late past `requested_due_date` after outages.
    pub revised_delay_days: i64,
    pub was_on_time: bool,
    pub still_on_time: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_work_center: Option<WorkCenterId>,
    /// Maintenance orders (breakdowns / PMs) on affected direct or upstream work centers.
    pub causing_maintenance_orders: Vec<MaintenanceOrderId>,
}

/// Complete before/after finite-capacity APS impact analysis for active maintenance outages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakdownCtpImpact {
    pub planning_date: NaiveDate,
    pub applied_outages: Vec<WorkCenterOutage>,
    pub applied_capacity_overrides: BTreeMap<(WorkCenterId, NaiveDate), u32>,
    pub baseline_schedule: ApsSchedule,
    pub impacted_schedule: ApsSchedule,
    pub delayed_orders: Vec<DelayedProductionOrder>,
    pub outage_exceptions: Vec<CapacityException>,
    pub max_slip_days: i64,
    pub newly_late_orders: usize,
}

/// Runs REAL `bomcad_mrp::schedule_finite_capacity` on both the baseline [`ApsConfig`] and
/// an outage-adjusted clone to report exact delayed production orders and revised CTP dates.
pub fn simulate_breakdown_ctp_impact(
    planning_date: NaiveDate,
    baseline_aps_config: &ApsConfig,
    planned_orders: &[PlannedOrder],
    pegging_links: &[PeggingLink],
    outages: &[WorkCenterOutage],
) -> ErpResult<BreakdownCtpImpact> {
    let baseline_schedule = schedule_finite_capacity(
        planning_date,
        baseline_aps_config,
        planned_orders,
        pegging_links,
    )?;

    let mut impacted_cfg = baseline_aps_config.clone();
    let applied_capacity_overrides = apply_outages_to_aps_config(&mut impacted_cfg, outages);

    let impacted_schedule = schedule_finite_capacity(
        planning_date,
        &impacted_cfg,
        planned_orders,
        pegging_links,
    )?;

    // Map each work center to the maintenance orders causing outages on it.
    let mut mo_by_wc: BTreeMap<WorkCenterId, BTreeSet<MaintenanceOrderId>> = BTreeMap::new();
    for o in outages {
        mo_by_wc
            .entry(o.work_center_id.clone())
            .or_default()
            .insert(o.order_id.clone());
    }

    // Map each order_id to the work centers it traverses in the impacted schedule.
    let mut wcs_by_order: BTreeMap<String, BTreeSet<WorkCenterId>> = BTreeMap::new();
    for op in &impacted_schedule.operations {
        wcs_by_order
            .entry(op.order_id.clone())
            .or_default()
            .insert(op.work_center_id.clone());
    }

    // Build parent -> child planned-order graph so parent assemblies delayed by a child's
    // machine breakdown trace cleanly back to the root maintenance order.
    let mut children_by_parent: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for link in pegging_links {
        if let Some(parent_id) = &link.parent_planned_order_id {
            children_by_parent
                .entry(parent_id.clone())
                .or_default()
                .push(link.planned_order_id.clone());
        }
    }

    let mut delayed_orders = Vec::new();
    let mut max_slip_days = 0i64;
    let mut newly_late_orders = 0usize;

    for (order_id, rev_ctp) in &impacted_schedule.order_ctps {
        let Some(base_ctp) = baseline_schedule.order_ctps.get(order_id) else {
            continue;
        };
        let slip_days = (rev_ctp.ctp_date - base_ctp.ctp_date).num_days();
        if slip_days <= 0 {
            continue;
        }
        if slip_days > max_slip_days {
            max_slip_days = slip_days;
        }
        if base_ctp.on_time && !rev_ctp.on_time {
            newly_late_orders += 1;
        }

        let causing = collect_causing_maintenance_orders(
            order_id,
            &wcs_by_order,
            &children_by_parent,
            &mo_by_wc,
        );

        delayed_orders.push(DelayedProductionOrder {
            order_id: order_id.clone(),
            is_firm_work_order: rev_ctp.is_firm_work_order,
            part_id: rev_ctp.part_id.clone(),
            requested_due_date: rev_ctp.requested_due_date,
            baseline_ctp_date: base_ctp.ctp_date,
            revised_ctp_date: rev_ctp.ctp_date,
            slip_days,
            revised_delay_days: rev_ctp.delay_days,
            was_on_time: base_ctp.on_time,
            still_on_time: rev_ctp.on_time,
            bottleneck_work_center: rev_ctp.bottleneck_work_center.clone(),
            causing_maintenance_orders: causing,
        });
    }

    // Collect OutageImpact exceptions and any newly created LateCompletion / Overload exceptions.
    let base_ex_keys: BTreeSet<(CapacityExceptionKind, Option<WorkCenterId>, Option<String>, NaiveDate)> =
        baseline_schedule
            .exceptions
            .iter()
            .map(|e| (e.kind, e.work_center_id.clone(), e.order_id.clone(), e.date))
            .collect();

    let outage_exceptions: Vec<CapacityException> = impacted_schedule
        .exceptions
        .iter()
        .filter(|e| {
            matches!(e.kind, CapacityExceptionKind::OutageImpact)
                || !base_ex_keys.contains(&(
                    e.kind,
                    e.work_center_id.clone(),
                    e.order_id.clone(),
                    e.date,
                ))
        })
        .cloned()
        .collect();

    Ok(BreakdownCtpImpact {
        planning_date,
        applied_outages: outages.to_vec(),
        applied_capacity_overrides,
        baseline_schedule,
        impacted_schedule,
        delayed_orders,
        outage_exceptions,
        max_slip_days,
        newly_late_orders,
    })
}

fn collect_causing_maintenance_orders(
    order_id: &str,
    wcs_by_order: &BTreeMap<String, BTreeSet<WorkCenterId>>,
    children_by_parent: &BTreeMap<String, Vec<String>>,
    mo_by_wc: &BTreeMap<WorkCenterId, BTreeSet<MaintenanceOrderId>>,
) -> Vec<MaintenanceOrderId> {
    let mut visited = BTreeSet::new();
    let mut stack = vec![order_id.to_string()];
    let mut result = BTreeSet::new();

    while let Some(cur) = stack.pop() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        if let Some(wcs) = wcs_by_order.get(&cur) {
            for wc in wcs {
                if let Some(mos) = mo_by_wc.get(wc) {
                    result.extend(mos.iter().cloned());
                }
            }
        }
        if let Some(children) = children_by_parent.get(&cur) {
            for c in children {
                stack.push(c.clone());
            }
        }
    }

    result.into_iter().collect()
}
