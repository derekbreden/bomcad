use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpResult, EventStore, InMemoryEventStore, PartId};
use bomcad_ops::WorkCenterId;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::aps::{schedule_finite_capacity, ApsConfig, ApsSchedule};
use crate::bom::BomEdge;
use crate::engine::run_mrp;
use crate::model::{
    IndependentDemand, MrpException, MrpExceptionKind, MrpInput, MrpOutput,
};

/// Structural BOM mutation applied inside a [`WhatIfScenario`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BomChangeDelta {
    AddEdge(BomEdge),
    RemoveEdge {
        parent: PartId,
        child: PartId,
    },
    UpdateQty {
        parent: PartId,
        child: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        new_qty_per: Decimal,
    },
    SubstituteComponent {
        parent: PartId,
        old_child: PartId,
        new_child: PartId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        qty_per: Option<Decimal>,
    },
}

/// Atomic simulation delta applied to a cloned baseline [`MrpInput`] / [`ApsConfig`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhatIfDelta {
    AddRushOrder(IndependentDemand),
    SupplierLeadTimeSpike {
        part_id: PartId,
        extra_lead_days: u32,
    },
    SetLeadTime {
        part_id: PartId,
        lead_days: u32,
    },
    BomChange(BomChangeDelta),
    WorkCenterOutage {
        work_center_id: WorkCenterId,
        start_date: NaiveDate,
        end_date: NaiveDate,
        reduced_capacity_minutes: u32,
    },
    AdjustInitialStock {
        part_id: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        delta_qty: Decimal,
    },
    CancelScheduledReceipt {
        receipt_id: String,
    },
}

/// Root independent order whose feasible delivery date slipped in the what-if scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayedRootOrder {
    pub root_demand_id: String,
    pub part_id: PartId,
    pub requested_due_date: NaiveDate,
    pub baseline_feasible_date: NaiveDate,
    pub scenario_feasible_date: NaiveDate,
    pub additional_delay_days: i64,
    pub cause: String,
}

/// Work-center capacity impact comparison between baseline and what-if scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapacityBottleneckDelta {
    pub work_center_id: WorkCenterId,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_peak_load_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scenario_peak_load_pct: Decimal,
    pub baseline_overloaded_days: usize,
    pub scenario_overloaded_days: usize,
    pub additional_overloaded_days: i64,
}

/// Structured diff comparing baseline vs. what-if scenario MRP + APS outcomes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpDiff {
    pub new_shortages: Vec<MrpException>,
    pub resolved_shortages: Vec<MrpException>,
    pub delayed_root_orders: Vec<DelayedRootOrder>,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_total_spend: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scenario_total_spend: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub delta_spend: Decimal,
    pub capacity_bottlenecks: Vec<CapacityBottleneckDelta>,
    pub planned_order_count_delta: i64,
}

/// Complete execution result of a [`WhatIfScenario`].
pub struct WhatIfResult {
    pub scenario_name: String,
    pub baseline_mrp: MrpOutput,
    pub scenario_mrp: MrpOutput,
    pub baseline_aps: Option<ApsSchedule>,
    pub scenario_aps: Option<ApsSchedule>,
    pub diff: MrpDiff,
    /// Optional isolated event-store fork when created via `run_with_store_fork`.
    pub forked_store: Option<InMemoryEventStore>,
}

impl std::fmt::Debug for WhatIfResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhatIfResult")
            .field("scenario_name", &self.scenario_name)
            .field("baseline_mrp", &self.baseline_mrp)
            .field("scenario_mrp", &self.scenario_mrp)
            .field("baseline_aps", &self.baseline_aps)
            .field("scenario_aps", &self.scenario_aps)
            .field("diff", &self.diff)
            .field("has_forked_store", &self.forked_store.is_some())
            .finish()
    }
}

/// Branchable What-If Simulation cloning a baseline [`MrpInput`] + optional [`ApsConfig`],
/// applying deltas, running MRP + finite-capacity APS on both baseline and scenario,
/// and producing an actionable [`MrpDiff`].
#[derive(Debug, Clone)]
pub struct WhatIfScenario {
    pub name: String,
    pub baseline_mrp: MrpInput,
    pub baseline_aps: Option<ApsConfig>,
    pub deltas: Vec<WhatIfDelta>,
}

impl WhatIfScenario {
    pub fn new(name: impl Into<String>, baseline_mrp: MrpInput) -> Self {
        Self {
            name: name.into(),
            baseline_mrp,
            baseline_aps: None,
            deltas: Vec::new(),
        }
    }

    pub fn with_aps(mut self, aps_config: ApsConfig) -> Self {
        self.baseline_aps = Some(aps_config);
        self
    }

    pub fn apply(mut self, delta: WhatIfDelta) -> Self {
        self.deltas.push(delta);
        self
    }

    pub fn add_rush_order(self, demand: IndependentDemand) -> Self {
        self.apply(WhatIfDelta::AddRushOrder(demand))
    }

    pub fn spike_lead_time(self, part_id: impl Into<PartId>, extra_lead_days: u32) -> Self {
        self.apply(WhatIfDelta::SupplierLeadTimeSpike {
            part_id: part_id.into(),
            extra_lead_days,
        })
    }

    pub fn change_bom(self, change: BomChangeDelta) -> Self {
        self.apply(WhatIfDelta::BomChange(change))
    }

    pub fn add_work_center_outage(
        self,
        work_center_id: impl Into<WorkCenterId>,
        start_date: NaiveDate,
        end_date: NaiveDate,
        reduced_capacity_minutes: u32,
    ) -> Self {
        self.apply(WhatIfDelta::WorkCenterOutage {
            work_center_id: work_center_id.into(),
            start_date,
            end_date,
            reduced_capacity_minutes,
        })
    }

    /// Forks a new child scenario inheriting all deltas accumulated so far.
    pub fn branch(&self, new_name: impl Into<String>) -> Self {
        let mut cloned = self.clone();
        cloned.name = new_name.into();
        cloned
    }

    /// Builds the mutated `(MrpInput, Option<ApsConfig>)` without mutating the baseline.
    pub fn materialize(&self) -> (MrpInput, Option<ApsConfig>) {
        let mut mrp = self.baseline_mrp.clone();
        let mut aps = self.baseline_aps.clone();

        for delta in &self.deltas {
            match delta {
                WhatIfDelta::AddRushOrder(dem) => {
                    mrp.independent_demands.push(dem.clone());
                }
                WhatIfDelta::SupplierLeadTimeSpike {
                    part_id,
                    extra_lead_days,
                } => {
                    for p in &mut mrp.parts {
                        if &p.part_id == part_id {
                            p.lead_days = p.lead_days.saturating_add(*extra_lead_days);
                        }
                    }
                }
                WhatIfDelta::SetLeadTime { part_id, lead_days } => {
                    for p in &mut mrp.parts {
                        if &p.part_id == part_id {
                            p.lead_days = *lead_days;
                        }
                    }
                }
                WhatIfDelta::BomChange(change) => match change {
                    BomChangeDelta::AddEdge(edge) => mrp.bom_edges.push(edge.clone()),
                    BomChangeDelta::RemoveEdge { parent, child } => {
                        mrp.bom_edges
                            .retain(|e| !(&e.parent == parent && &e.child == child));
                    }
                    BomChangeDelta::UpdateQty {
                        parent,
                        child,
                        new_qty_per,
                    } => {
                        for e in &mut mrp.bom_edges {
                            if &e.parent == parent && &e.child == child {
                                e.qty_per = *new_qty_per;
                            }
                        }
                    }
                    BomChangeDelta::SubstituteComponent {
                        parent,
                        old_child,
                        new_child,
                        qty_per,
                    } => {
                        for e in &mut mrp.bom_edges {
                            if &e.parent == parent && &e.child == old_child {
                                e.child = new_child.clone();
                                if let Some(q) = qty_per {
                                    e.qty_per = *q;
                                }
                            }
                        }
                    }
                },
                WhatIfDelta::WorkCenterOutage {
                    work_center_id,
                    start_date,
                    end_date,
                    reduced_capacity_minutes,
                } => {
                    if let Some(cfg) = &mut aps {
                        cfg.set_outage(
                            work_center_id.clone(),
                            *start_date,
                            *end_date,
                            *reduced_capacity_minutes,
                        );
                    }
                }
                WhatIfDelta::AdjustInitialStock { part_id, delta_qty } => {
                    let cur = mrp
                        .initial_stock
                        .entry(part_id.clone())
                        .or_insert(Decimal::ZERO);
                    *cur = (*cur + *delta_qty).max(Decimal::ZERO);
                }
                WhatIfDelta::CancelScheduledReceipt { receipt_id } => {
                    mrp.scheduled_receipts.retain(|r| &r.id != receipt_id);
                }
            }
        }

        (mrp, aps)
    }

    /// Runs baseline vs. scenario MRP + optional APS and computes the structured [`MrpDiff`].
    pub fn run(&self) -> ErpResult<WhatIfResult> {
        self.run_internal(None)
    }

    /// Runs the scenario while also forking an isolated read-only-base [`InMemoryEventStore`].
    pub fn run_with_store_fork(&self, source_store: &dyn EventStore) -> ErpResult<WhatIfResult> {
        let forked = InMemoryEventStore::fork_from(source_store)?;
        self.run_internal(Some(forked))
    }

    fn run_internal(&self, forked_store: Option<InMemoryEventStore>) -> ErpResult<WhatIfResult> {
        let baseline_mrp = run_mrp(&self.baseline_mrp)?;
        let (scenario_input, scenario_aps_cfg) = self.materialize();
        let scenario_mrp = run_mrp(&scenario_input)?;

        let baseline_aps = match &self.baseline_aps {
            Some(cfg) => Some(schedule_finite_capacity(
                self.baseline_mrp.planning_date,
                cfg,
                &baseline_mrp.planned_orders,
                &baseline_mrp.pegging_links,
            )?),
            None => None,
        };
        let scenario_aps = match &scenario_aps_cfg {
            Some(cfg) => Some(schedule_finite_capacity(
                scenario_input.planning_date,
                cfg,
                &scenario_mrp.planned_orders,
                &scenario_mrp.pegging_links,
            )?),
            None => None,
        };

        let diff = compute_diff(
            &self.baseline_mrp,
            &scenario_input,
            &baseline_mrp,
            &scenario_mrp,
            baseline_aps.as_ref(),
            scenario_aps.as_ref(),
        );

        Ok(WhatIfResult {
            scenario_name: self.name.clone(),
            baseline_mrp,
            scenario_mrp,
            baseline_aps,
            scenario_aps,
            diff,
            forked_store,
        })
    }
}

fn is_shortage_like(kind: MrpExceptionKind) -> bool {
    matches!(
        kind,
        MrpExceptionKind::Shortage | MrpExceptionKind::PastDue | MrpExceptionKind::SafetyStockBreach
    )
}

fn exception_key(e: &MrpException) -> (PartId, MrpExceptionKind, NaiveDate, Decimal) {
    (e.part_id.clone(), e.kind, e.date, e.qty)
}

fn compute_diff(
    baseline_input: &MrpInput,
    scenario_input: &MrpInput,
    base_mrp: &MrpOutput,
    scen_mrp: &MrpOutput,
    base_aps: Option<&ApsSchedule>,
    scen_aps: Option<&ApsSchedule>,
) -> MrpDiff {
    let base_short_keys: BTreeSet<_> = base_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind))
        .map(exception_key)
        .collect();
    let scen_short_keys: BTreeSet<_> = scen_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind))
        .map(exception_key)
        .collect();

    let new_shortages: Vec<MrpException> = scen_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind) && !base_short_keys.contains(&exception_key(e)))
        .cloned()
        .collect();

    let resolved_shortages: Vec<MrpException> = base_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind) && !scen_short_keys.contains(&exception_key(e)))
        .cloned()
        .collect();

    // Compute feasible completion date for every root independent demand in baseline vs scenario
    // combining BOTH MRP lead-time pegging delays AND APS finite-capacity CTP slips!
    let base_root_dates = root_feasible_dates(baseline_input, base_mrp, base_aps);
    let scen_root_dates = root_feasible_dates(scenario_input, scen_mrp, scen_aps);

    let mut delayed_root_orders = Vec::new();
    for dem in &scenario_input.independent_demands {
        let base_dt = base_root_dates
            .get(&dem.id)
            .map(|(dt, _)| *dt)
            .unwrap_or(dem.due_date);
        let (scen_dt, cause) = scen_root_dates
            .get(&dem.id)
            .cloned()
            .unwrap_or_else(|| (dem.due_date, "On time".into()));

        if scen_dt > base_dt || (scen_dt > dem.due_date && !base_root_dates.contains_key(&dem.id)) {
            let add_delay = (scen_dt - base_dt).num_days().max(0);
            delayed_root_orders.push(DelayedRootOrder {
                root_demand_id: dem.id.clone(),
                part_id: dem.part_id.clone(),
                requested_due_date: dem.due_date,
                baseline_feasible_date: base_dt,
                scenario_feasible_date: scen_dt,
                additional_delay_days: add_delay,
                cause,
            });
        }
    }

    // Capacity bottleneck comparison across all work centers.
    let mut capacity_bottlenecks = Vec::new();
    if let (Some(b_aps), Some(s_aps)) = (base_aps, scen_aps) {
        let mut all_wcs: BTreeSet<WorkCenterId> = BTreeSet::new();
        all_wcs.extend(b_aps.work_center_loads.keys().cloned());
        all_wcs.extend(s_aps.work_center_loads.keys().cloned());
        for wc_id in all_wcs {
            let b_peak = b_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.peak_unconstrained_load_pct)
                .unwrap_or(Decimal::ZERO);
            let s_peak = s_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.peak_unconstrained_load_pct)
                .unwrap_or(Decimal::ZERO);
            let b_ov = b_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.overloaded_days)
                .unwrap_or(0);
            let s_ov = s_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.overloaded_days)
                .unwrap_or(0);
            if s_ov > b_ov || s_peak > b_peak || s_ov > 0 {
                capacity_bottlenecks.push(CapacityBottleneckDelta {
                    work_center_id: wc_id,
                    baseline_peak_load_pct: b_peak,
                    scenario_peak_load_pct: s_peak,
                    baseline_overloaded_days: b_ov,
                    scenario_overloaded_days: s_ov,
                    additional_overloaded_days: (s_ov as i64) - (b_ov as i64),
                });
            }
        }
    }

    let delta_spend = scen_mrp.total_planned_spend - base_mrp.total_planned_spend;
    let planned_order_count_delta =
        (scen_mrp.planned_orders.len() as i64) - (base_mrp.planned_orders.len() as i64);

    MrpDiff {
        new_shortages,
        resolved_shortages,
        delayed_root_orders,
        baseline_total_spend: base_mrp.total_planned_spend,
        scenario_total_spend: scen_mrp.total_planned_spend,
        delta_spend,
        capacity_bottlenecks,
        planned_order_count_delta,
    }
}

/// Computes the earliest feasible delivery date for each root demand by combining:
/// - Material lead-time shortages on any pegged planned order at ANY BOM level
/// - Finite-capacity APS CTP completion dates on any pegged make order
fn root_feasible_dates(
    input: &MrpInput,
    mrp: &MrpOutput,
    aps: Option<&ApsSchedule>,
) -> BTreeMap<String, (NaiveDate, String)> {
    let mut plo_by_id: BTreeMap<&str, &crate::model::PlannedOrder> = BTreeMap::new();
    for plo in &mrp.planned_orders {
        plo_by_id.insert(plo.id.as_str(), plo);
    }

    let mut result: BTreeMap<String, (NaiveDate, String)> = BTreeMap::new();
    for dem in &input.independent_demands {
        let mut feasible = dem.due_date;
        let mut cause = "On time".to_string();

        for link in mrp.pegging_for_root_demand(&dem.id) {
            if let Some(plo) = plo_by_id.get(link.planned_order_id.as_str()) {
                // Material lead-time slip: if a pegged order's start < planning_date,
                // it shifts downstream delivery by `working_days_between(start_date, planning_date)`.
                if plo.start_date < input.planning_date {
                    let slip_wd = input
                        .calendar
                        .working_days_between(plo.start_date, input.planning_date);
                    let pushed = input.calendar.add_working_days(dem.due_date, slip_wd);
                    if pushed > feasible {
                        feasible = pushed;
                        cause = format!(
                            "Material shortage on '{}' ({}, start {} < {})",
                            plo.part_id, plo.id, plo.start_date, input.planning_date
                        );
                    }
                }

                // APS finite-capacity slip on any pegged Make order!
                if let Some(sched) = aps {
                    if let Some(ctp) = sched.order_ctps.get(&plo.id) {
                        if ctp.ctp_date > plo.due_date {
                            let cap_slip = (ctp.ctp_date - plo.due_date).num_days();
                            let pushed = if link.level == 0 {
                                ctp.ctp_date
                            } else {
                                dem.due_date + chrono::Duration::days(cap_slip)
                            };
                            if pushed > feasible {
                                feasible = pushed;
                                cause = format!(
                                    "Capacity bottleneck on {:?} delaying '{}' ({}) to {}",
                                    ctp.bottleneck_work_center, plo.part_id, plo.id, ctp.ctp_date
                                );
                            }
                        }
                    }
                }
            }
        }

        result.insert(dem.id.clone(), (feasible, cause));
    }
    result
}
