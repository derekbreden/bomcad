use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpError, ErpResult, PartId, PlantId};
use bomcad_ops::{Routing, WorkCenter, WorkCenterExtensions, WorkCenterId, WorkOrder};
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use crate::engine::run_mrp_v2;
use crate::model::{MrpOutput, MrpV2Input, PeggingLink, PlannedOrder, PlannedOrderKind};

fn default_capacity_share() -> Decimal {
    Decimal::ONE
}

/// Default finite-capacity APS order priority rank (`0 = Rush`, `1 = High`, `2 = Normal`, `3 = Low`).
pub fn default_priority_rank() -> u8 {
    bomcad_ops::work_order::default_priority_rank()
}

mod serde_plant_part_routings_map {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<(PlantId, PartId), Vec<Routing>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut nested: BTreeMap<&PlantId, BTreeMap<&PartId, &Vec<Routing>>> = BTreeMap::new();
        for ((plant, part), routings) in map {
            nested.entry(plant).or_default().insert(part, routings);
        }
        nested.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(PlantId, PartId), Vec<Routing>>, D::Error> {
        let nested = BTreeMap::<PlantId, BTreeMap<PartId, Vec<Routing>>>::deserialize(deserializer)?;
        let mut flat = BTreeMap::new();
        for (plant, by_part) in nested {
            for (part, routings) in by_part {
                flat.insert((plant.clone(), part), routings);
            }
        }
        Ok(flat)
    }
}

/// Persistent Plant Maintenance breakdown or scheduled outage applied to an [`ApsConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmBreakdownOutage {
    pub order_id: String,
    pub equipment_id: String,
    pub work_center_id: WorkCenterId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    /// Fraction of the work center's daily capacity represented by this asset (`(0, 1]`).
    #[serde(default = "default_capacity_share", with = "rust_decimal::serde::str")]
    pub capacity_share: Decimal,
    /// Optional explicit remaining daily capacity minutes override (`0` = complete outage).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduced_capacity_minutes: Option<u32>,
    #[serde(default)]
    pub is_breakdown: bool,
    #[serde(default)]
    pub reason: String,
}

/// Material earliest-arrival constraint that held back a dependent manufacturing order in APS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialWaitConstraint {
    pub order_id: String,
    pub blocking_part_id: PartId,
    pub blocking_order_id: String,
    pub required_start_date: NaiveDate,
    pub material_ready_date: NaiveDate,
    pub wait_days: i64,
}

/// Result of a closed-loop MRP II -> Finite-Capacity APS -> Firmed-Feedback MRP execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedLoopPlan {
    pub initial_mrp: MrpOutput,
    pub aps_schedule: ApsSchedule,
    pub aligned_mrp: MrpOutput,
}

/// Configuration of shop-floor resources and open orders for Finite-Capacity APS scheduling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApsConfig {
    pub work_centers: Vec<WorkCenter>,
    pub routings: BTreeMap<PartId, Routing>,
    pub open_work_orders: Vec<WorkOrder>,
    /// Optional per-(work_center, date) daily capacity overrides in minutes (`0` = outage).
    #[serde(default)]
    pub capacity_overrides: BTreeMap<(WorkCenterId, NaiveDate), u32>,
    /// Persistent Plant Maintenance breakdown/service outages enforced across scheduling runs.
    #[serde(default)]
    pub pm_outages: Vec<PmBreakdownOutage>,
    /// Optional earliest-arrival overrides keyed by planned-order ID or part ID string.
    #[serde(default)]
    pub component_arrival_overrides: BTreeMap<String, NaiveDate>,
    /// Optional explicit component arrival constraints keyed by manufacturing order ID.
    #[serde(default)]
    pub order_material_arrivals: BTreeMap<String, Vec<(PartId, NaiveDate)>>,
    /// Multi-plant per-`(PlantId, PartId)` routings (index 0 = primary, subsequent = alternates).
    /// Falls back cleanly to [`Self::routings`] when no entry exists for `(order.plant, order.part_id)`.
    #[serde(default, with = "serde_plant_part_routings_map")]
    pub plant_routings: BTreeMap<(PlantId, PartId), Vec<Routing>>,
    /// Side-map of R9-safe [`WorkCenterExtensions`] keyed by `WorkCenterId.0` (`alternate_wc_id`,
    /// `machine_count`, `shifts_per_day`, `setup_rate_per_hr`) enabling capacity scaling & overflow leveling.
    #[serde(default)]
    pub wc_extensions: BTreeMap<String, WorkCenterExtensions>,
    /// Side-map of R9-safe scheduling priority ranks keyed by order ID
    /// (`0 = Rush`, `1 = High`, `2 = Normal`, `3 = Low`; default `2`).
    #[serde(default)]
    pub order_priorities: BTreeMap<String, u8>,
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
            pm_outages: Vec::new(),
            component_arrival_overrides: BTreeMap::new(),
            order_material_arrivals: BTreeMap::new(),
            plant_routings: BTreeMap::new(),
            wc_extensions: BTreeMap::new(),
            order_priorities: BTreeMap::new(),
        }
    }

    /// Maps a work-order priority string (`"rush" | "high" | "normal" | "low"`) and `is_rush` flag
    /// into a sortable APS priority rank (`0 = Rush`, `1 = High`, `2 = Normal`, `3 = Low`).
    pub fn priority_rank_from_label(priority: &str, is_rush: bool) -> u8 {
        bomcad_ops::work_order::priority_rank_from_label(priority, is_rush)
    }

    /// Sets the finite-capacity scheduling priority rank (`0 = Rush`, `1 = High`, `2 = Normal`,
    /// `3 = Low`) for an order ID.
    pub fn set_order_priority(&mut self, order_id: impl Into<String>, priority_rank: u8) {
        self.order_priorities.insert(order_id.into(), priority_rank);
    }

    /// Builder variant of [`Self::set_order_priority`].
    pub fn with_order_priority(mut self, order_id: impl Into<String>, priority_rank: u8) -> Self {
        self.set_order_priority(order_id, priority_rank);
        self
    }

    /// Builder attaching multiple order priority ranks to this [`ApsConfig`].
    pub fn with_order_priorities(mut self, priorities: BTreeMap<String, u8>) -> Self {
        self.order_priorities.extend(priorities);
        self
    }

    /// Resolves the scheduling priority rank for `order_id`, defaulting to `2` (`Normal`).
    pub fn priority_rank_for(&self, order_id: &str) -> u8 {
        self.order_priorities
            .get(order_id)
            .copied()
            .unwrap_or_else(default_priority_rank)
    }

    /// Appends a primary or alternate [`Routing`] for `(plant, part_id)`.
    pub fn add_plant_routing(&mut self, plant: PlantId, part_id: PartId, routing: Routing) {
        self.plant_routings
            .entry((plant, part_id))
            .or_default()
            .push(routing);
    }

    /// Builder variant of [`Self::add_plant_routing`].
    pub fn with_plant_routing(mut self, plant: PlantId, part_id: PartId, routing: Routing) -> Self {
        self.add_plant_routing(plant, part_id, routing);
        self
    }

    /// Registers [`WorkCenterExtensions`] (alternate WC, machine count, shifts/day, setup rate)
    /// for a work center ID without altering [`WorkCenter`] struct fields (R9).
    pub fn set_wc_extensions(
        &mut self,
        wc_id: impl Into<String>,
        extensions: WorkCenterExtensions,
    ) {
        self.wc_extensions.insert(wc_id.into(), extensions);
    }

    /// Builder variant of [`Self::set_wc_extensions`].
    pub fn with_wc_extensions(
        mut self,
        wc_id: impl Into<String>,
        extensions: WorkCenterExtensions,
    ) -> Self {
        self.set_wc_extensions(wc_id, extensions);
        self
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

    /// Persists a PM breakdown/maintenance outage on this [`ApsConfig`] so every subsequent
    /// finite-capacity run respects the capacity loss without losing outage provenance.
    pub fn inject_pm_outage(&mut self, outage: PmBreakdownOutage) {
        if !self
            .pm_outages
            .iter()
            .any(|o| o.order_id == outage.order_id && o.work_center_id == outage.work_center_id)
        {
            self.pm_outages.push(outage);
        }
    }

    /// Builder attaching persistent PM breakdown outages to this [`ApsConfig`].
    pub fn with_pm_outages(mut self, outages: Vec<PmBreakdownOutage>) -> Self {
        for outage in outages {
            self.inject_pm_outage(outage);
        }
        self
    }

    /// Sets an explicit earliest-arrival date for a Buy/Transfer planned order ID or PartId.
    pub fn set_component_arrival(
        &mut self,
        order_or_part_id: impl Into<String>,
        arrival_date: NaiveDate,
    ) {
        self.component_arrival_overrides
            .insert(order_or_part_id.into(), arrival_date);
    }

    /// Attaches an explicit component material-ready constraint to a specific manufacturing order.
    pub fn add_order_material_constraint(
        &mut self,
        order_id: impl Into<String>,
        part_id: impl Into<PartId>,
        arrival_date: NaiveDate,
    ) {
        self.order_material_arrivals
            .entry(order_id.into())
            .or_default()
            .push((part_id.into(), arrival_date));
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
    /// Earliest date all pegged Make / Buy / Transfer child components are available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_ready_date: Option<NaiveDate>,
    /// Blocking component SKU if a Buy / Transfer / Make child delayed this order's start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_component: Option<PartId>,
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
    /// Buy / Transfer / explicit component earliest-arrival constraints that held back Make orders.
    #[serde(default)]
    pub material_wait_constraints: Vec<MaterialWaitConstraint>,
    /// Finite-scheduled `(finite_start_date, ctp_date)` per planned order ID for closed-loop MRP feedback.
    #[serde(default)]
    pub feedback_planned_dates: BTreeMap<String, (NaiveDate, NaiveDate)>,
}

impl ApsSchedule {
    /// Converts scheduled Make [`PlannedOrder`]s into updated finite-scheduled firmed orders
    /// (`start_date = finite_start_date`, `due_date = ctp_date`) ready to feed directly into
    /// [`MrpV2Input::firmed_planned_orders`] for closed-loop MRP II alignment.
    pub fn to_firmed_planned_orders(&self, original_planned_orders: &[PlannedOrder]) -> Vec<PlannedOrder> {
        let mut firmed = Vec::new();
        for plo in original_planned_orders {
            if let Some(&(fin_start, fin_due)) = self.feedback_planned_dates.get(&plo.id) {
                let mut updated = plo.clone();
                updated.start_date = fin_start;
                updated.due_date = fin_due;
                firmed.push(updated);
            }
        }
        firmed
    }
}

struct SchedulableOrder {
    order_id: String,
    is_firm_work_order: bool,
    plant: PlantId,
    part_id: PartId,
    qty: Decimal,
    llc: u32,
    priority_rank: u8,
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

    // Combine explicit `capacity_overrides` with persistent `pm_outages` cleanly (combining
    // overlapping multi-machine breakdowns on the same work center without double subtraction).
    let effective_overrides = build_effective_overrides(
        &wc_map,
        &config.capacity_overrides,
        &config.pm_outages,
        &config.wc_extensions,
    );

    // Build parent_planned_order_id -> child planned_order_ids dependency graph across ALL
    // Make, Buy, and Transfer (`SOBSL=40`) planned orders so Buy/Transfer arrivals constrain Make starts!
    let plo_by_id: BTreeMap<&str, &PlannedOrder> = planned_orders
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();
    let mut children_by_parent: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for link in pegging_links {
        if let Some(parent_id) = &link.parent_planned_order_id {
            if plo_by_id.contains_key(parent_id.as_str())
                && plo_by_id.contains_key(link.planned_order_id.as_str())
            {
                let entry = children_by_parent.entry(parent_id.clone()).or_default();
                if !entry.contains(&link.planned_order_id) {
                    entry.push(link.planned_order_id.clone());
                }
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
                plant: wo.plant.clone(),
                part_id: wo.part_id.clone(),
                qty: wo.remaining_qty_to_produce(),
                llc: u32::MAX,
                priority_rank: config.priority_rank_for(wo.id.as_str()),
                earliest_start: wo.planned_start.max(planning_date),
                requested_due: wo.planned_due,
                confirmed_seqs,
            }
        })
        .collect();
    firm_orders.sort_by(|a, b| {
        a.priority_rank
            .cmp(&b.priority_rank)
            .then_with(|| a.requested_due.cmp(&b.requested_due))
            .then_with(|| a.order_id.cmp(&b.order_id))
    });

    let mut make_planned: Vec<SchedulableOrder> = planned_orders
        .iter()
        .filter(|plo| matches!(plo.kind, PlannedOrderKind::Make))
        .map(|plo| SchedulableOrder {
            order_id: plo.id.clone(),
            is_firm_work_order: false,
            plant: plo.plant.clone(),
            part_id: plo.part_id.clone(),
            qty: plo.qty,
            llc: plo.llc,
            priority_rank: config.priority_rank_for(&plo.id),
            earliest_start: plo.start_date.max(planning_date),
            requested_due: plo.due_date,
            confirmed_seqs: BTreeSet::new(),
        })
        .collect();
    make_planned.sort_by(|a, b| {
        Reverse(a.llc)
            .cmp(&Reverse(b.llc))
            .then_with(|| a.priority_rank.cmp(&b.priority_rank))
            .then_with(|| a.requested_due.cmp(&b.requested_due))
            .then_with(|| a.order_id.cmp(&b.order_id))
    });

    let mut ordered_jobs = Vec::with_capacity(firm_orders.len() + make_planned.len());
    ordered_jobs.extend(firm_orders);
    ordered_jobs.extend(make_planned);

    let mut finite_loaded: BTreeMap<(WorkCenterId, NaiveDate), Decimal> = BTreeMap::new();
    let mut unconstrained_loaded: BTreeMap<(WorkCenterId, NaiveDate), Decimal> = BTreeMap::new();
    let mut active_dates_by_wc: BTreeMap<WorkCenterId, BTreeSet<NaiveDate>> = BTreeMap::new();
    for (wc_id, date) in effective_overrides.keys() {
        active_dates_by_wc.entry(wc_id.clone()).or_default().insert(*date);
    }

    let mut scheduled_ops: Vec<ScheduledOperation> = Vec::new();
    let mut order_ctps: BTreeMap<String, OrderCtp> = BTreeMap::new();
    let mut exceptions: Vec<CapacityException> = Vec::new();
    let mut material_wait_constraints: Vec<MaterialWaitConstraint> = Vec::new();
    let mut feedback_planned_dates: BTreeMap<String, (NaiveDate, NaiveDate)> = BTreeMap::new();

    for job in ordered_jobs {
        // Respect child Make CTP dates AND Buy / Transfer earliest-arrival constraints BEFORE
        // routing lookup so late purchased components, STO transfers, or unrouted subassemblies
        // hold back parent manufacturing orders realistically!
        let mut earliest_start = job.earliest_start;
        let mut material_ready_date: Option<NaiveDate> = None;
        let mut blocking_component: Option<PartId> = None;
        let mut best_blocking: Option<(NaiveDate, PartId, String)> = None;

        if let Some(child_ids) = children_by_parent.get(&job.order_id) {
            for cid in child_ids {
                if let Some((ready_dt, part_id, blocker_id)) = resolve_child_ready_date(
                    cid,
                    planning_date,
                    &plo_by_id,
                    &order_ctps,
                    &children_by_parent,
                    &config.component_arrival_overrides,
                    0,
                ) {
                    if ready_dt > earliest_start {
                        earliest_start = ready_dt;
                        best_blocking = Some((ready_dt, part_id, blocker_id));
                    } else if material_ready_date.is_none_or(|prev| ready_dt > prev) {
                        material_ready_date = Some(ready_dt);
                    }
                }
            }
        }

        if let Some(explicit_mats) = config.order_material_arrivals.get(&job.order_id) {
            for (part_id, arrival_dt) in explicit_mats {
                if *arrival_dt > earliest_start {
                    earliest_start = *arrival_dt;
                    best_blocking = Some((
                        *arrival_dt,
                        part_id.clone(),
                        format!("MAT:{}", part_id.0),
                    ));
                } else if material_ready_date.is_none_or(|prev| *arrival_dt > prev) {
                    material_ready_date = Some(*arrival_dt);
                }
            }
        }

        if let Some((ready_dt, block_part, block_order)) = best_blocking {
            material_ready_date = Some(ready_dt);
            blocking_component = Some(block_part.clone());
            let wait_days = (ready_dt - job.earliest_start).num_days().max(0);
            material_wait_constraints.push(MaterialWaitConstraint {
                order_id: job.order_id.clone(),
                blocking_part_id: block_part,
                blocking_order_id: block_order,
                required_start_date: job.earliest_start,
                material_ready_date: ready_dt,
                wait_days,
            });
        }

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

        // Multi-plant routing resolution: check `plant_routings[(plant, part_id)]` first
        // (evaluating primary & alternate routings to select the earliest finite completion),
        // falling back cleanly to legacy `config.routings[part_id]`.
        let routing_opt: Option<&Routing> =
            match config.plant_routings.get(&(job.plant.clone(), job.part_id.clone())) {
                Some(candidates) if !candidates.is_empty() => select_best_routing(
                    candidates,
                    &job,
                    earliest_start,
                    max_physical_order_day_min,
                    &wc_map,
                    &effective_overrides,
                    &config.wc_extensions,
                    &finite_loaded,
                )?,
                _ => config.routings.get(&job.part_id),
            };

        let Some(routing) = routing_opt else {
            exceptions.push(CapacityException {
                kind: CapacityExceptionKind::MissingRouting,
                work_center_id: None,
                order_id: Some(job.order_id.clone()),
                date: job.requested_due,
                load_pct: Decimal::ZERO,
                message: format!(
                    "'{}' has no routing, so order '{}' cannot be scheduled on work centers",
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
                        "Order '{}' ({}) finishes {}, {} after the requested {}, because the part has no routing",
                        job.order_id,
                        job.part_id,
                        ctp_date,
                        day_words(delay_days),
                        job.requested_due
                    ),
                });
            }
            if !job.is_firm_work_order {
                feedback_planned_dates.insert(job.order_id.clone(), (earliest_start, ctp_date));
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
                    material_ready_date,
                    blocking_component,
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

        for op in &routing.operations {
            if job.confirmed_seqs.contains(&op.seq) {
                continue;
            }
            let primary_wc = wc_map.get(&op.work_center_id).copied().ok_or_else(|| {
                ErpError::NotFound(format!(
                    "work center '{}' referenced by routing '{}' op {} not found in APS config",
                    op.work_center_id, routing.id, op.seq
                ))
            })?;

            let active_min = op.checked_active_minutes(job.qty)?;
            // Alternate work-center overflow leveling via `WorkCenterExtensions::alternate_wc_id`
            // when the primary work center hits a PM/capacity outage or congestion.
            let wc = select_best_work_center_for_op(
                primary_wc,
                active_min,
                cur_finite_date,
                cur_finite_elapsed,
                max_physical_order_day_min,
                &job.order_id,
                &wc_map,
                &effective_overrides,
                &config.wc_extensions,
                &finite_loaded,
            )?;
            let wc_base_cap = base_daily_cap(wc, &config.wc_extensions);
            let nominal_cap = Decimal::from(wc_base_cap);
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
                &effective_overrides,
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
                        next_working_or_override_day(wc, next_day, &effective_overrides)?;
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
                let d = next_working_or_override_day(wc, f_date, &effective_overrides)?;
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
                let day_cap_u32 = effective_capacity_minutes(
                    wc,
                    f_date,
                    &effective_overrides,
                    &config.wc_extensions,
                );
                if day_cap_u32 == 0 {
                    // Check if this was a working day zeroed out by an outage override!
                    if wc.calendar.is_working_day(f_date)
                        && effective_overrides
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
                next_working_or_override_day(wc, nominal_base_date, &effective_overrides)?;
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
            let queue_days = if op.queue_minutes > Decimal::ZERO && wc_base_cap > 0 {
                let d_cap = Decimal::from(wc_base_cap);
                let ceil_days = (op.queue_minutes / d_cap).ceil();
                ceil_days.to_string().parse::<i64>().unwrap_or(1).max(1)
            } else {
                0
            };
            let end_day_cap = Decimal::from(effective_capacity_minutes(
                wc,
                op_end,
                &effective_overrides,
                &config.wc_extensions,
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
                    "Order '{}' moves because work center '{}' is down from {}",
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
                    "Order '{}' ({}) can finish {} at the earliest, {} after the requested {}",
                    job.order_id,
                    job.part_id,
                    ctp_date,
                    day_words(delay_days),
                    job.requested_due
                ),
            });
        }

        if !job.is_firm_work_order {
            feedback_planned_dates.insert(job.order_id.clone(), (finite_start, ctp_date));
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
                material_ready_date,
                blocking_component,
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
            let cap_u32 =
                effective_capacity_minutes(wc, dt, &effective_overrides, &config.wc_extensions);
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
                        "Work center '{}' is overloaded on {}: {} minutes of work for {} minutes available ({}%)",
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
        material_wait_constraints,
        feedback_planned_dates,
    })
}

/// Runs closed-loop MRP II -> Finite-Capacity APS -> Firmed-Feedback MRP II alignment so
/// lower-level component procurement & STO transfers align with realistic finite-scheduled
/// shop-floor start dates.
pub fn run_closed_loop_mrp_aps(
    input: &MrpV2Input,
    aps_config: &ApsConfig,
) -> ErpResult<ClosedLoopPlan> {
    let initial_mrp = run_mrp_v2(input)?;
    let aps_schedule = schedule_finite_capacity(
        input.planning_date,
        aps_config,
        &initial_mrp.planned_orders,
        &initial_mrp.pegging_links,
    )?;

    let mut aligned_input = input.clone();
    let finite_firmed = aps_schedule.to_firmed_planned_orders(&initial_mrp.planned_orders);
    let mut existing_by_id: BTreeMap<String, usize> = aligned_input
        .firmed_planned_orders
        .iter()
        .enumerate()
        .map(|(i, o)| (o.id.clone(), i))
        .collect();
    for fo in finite_firmed {
        if let Some(seg) = initial_mrp.order_segments.get(&fo.id) {
            aligned_input
                .firmed_order_segments
                .insert(fo.id.clone(), seg.clone());
        }
        if let Some(&idx) = existing_by_id.get(&fo.id) {
            aligned_input.firmed_planned_orders[idx] = fo;
        } else {
            let idx = aligned_input.firmed_planned_orders.len();
            existing_by_id.insert(fo.id.clone(), idx);
            aligned_input.firmed_planned_orders.push(fo);
        }
    }

    let aligned_mrp = run_mrp_v2(&aligned_input)?;
    Ok(ClosedLoopPlan {
        initial_mrp,
        aps_schedule,
        aligned_mrp,
    })
}

fn base_daily_cap(
    wc: &WorkCenter,
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
) -> u32 {
    match wc_extensions.get(wc.id.0.as_str()) {
        Some(ext) => ext.effective_daily_capacity_minutes(wc.daily_capacity_minutes),
        None => wc.daily_capacity_minutes,
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate_op_finite_finish(
    wc: &WorkCenter,
    active_min: Decimal,
    cur_finite_date: NaiveDate,
    cur_finite_elapsed: Decimal,
    max_physical_order_day_min: Decimal,
    order_id: &str,
    effective_overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
    finite_loaded: &BTreeMap<(WorkCenterId, NaiveDate), Decimal>,
) -> ErpResult<(NaiveDate, Decimal, bool)> {
    if active_min.is_zero() {
        let d = next_working_or_override_day(wc, cur_finite_date, effective_overrides)?;
        let elapsed = if d == cur_finite_date {
            cur_finite_elapsed
        } else {
            Decimal::ZERO
        };
        return Ok((d, elapsed, false));
    }

    let mut f_date = cur_finite_date;
    let mut f_rem = active_min;
    let mut op_end = cur_finite_date;
    let mut op_end_elapsed = cur_finite_elapsed;
    let mut hit_outage = false;
    let mut search_days = 0u32;

    while f_rem > Decimal::ZERO {
        search_days += 1;
        if search_days > 3650 {
            return Err(ErpError::Validation(format!(
                "work center '{}' has no available finite capacity within 10 years for order '{}'",
                wc.id, order_id
            )));
        }
        let day_cap_u32 = effective_capacity_minutes(wc, f_date, effective_overrides, wc_extensions);
        if day_cap_u32 == 0 {
            if wc.calendar.is_working_day(f_date)
                && effective_overrides
                    .get(&(wc.id.clone(), f_date))
                    .copied()
                    == Some(0)
            {
                hit_outage = true;
            }
            f_date = checked_next_day(
                f_date,
                &format!("simulate finite load for order '{}' on '{}'", order_id, wc.id),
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
            op_end = f_date;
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
                &format!("simulate finite load for order '{}' on '{}'", order_id, wc.id),
            )?;
        }
    }

    Ok((op_end, op_end_elapsed, hit_outage))
}

#[allow(clippy::too_many_arguments)]
fn select_best_work_center_for_op<'a>(
    primary_wc: &'a WorkCenter,
    active_min: Decimal,
    cur_finite_date: NaiveDate,
    cur_finite_elapsed: Decimal,
    max_physical_order_day_min: Decimal,
    order_id: &str,
    wc_map: &BTreeMap<WorkCenterId, &'a WorkCenter>,
    effective_overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
    finite_loaded: &BTreeMap<(WorkCenterId, NaiveDate), Decimal>,
) -> ErpResult<&'a WorkCenter> {
    if active_min.is_zero() || wc_extensions.is_empty() {
        return Ok(primary_wc);
    }

    let mut alt_candidates: Vec<&'a WorkCenter> = Vec::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(primary_wc.id.0.clone());
    let mut cur_id = primary_wc.id.0.as_str();
    for _ in 0..8 {
        let Some(alt_id) = wc_extensions
            .get(cur_id)
            .and_then(|ext| ext.alternate_wc_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        if !visited.insert(alt_id.to_string()) {
            break;
        }
        if let Some(&alt_wc) = wc_map.get(&WorkCenterId::new(alt_id)) {
            alt_candidates.push(alt_wc);
            cur_id = alt_wc.id.0.as_str();
        } else {
            break;
        }
    }
    if alt_candidates.is_empty() {
        return Ok(primary_wc);
    }

    let (mut best_end, mut best_elapsed, mut best_outage) = simulate_op_finite_finish(
        primary_wc,
        active_min,
        cur_finite_date,
        cur_finite_elapsed,
        max_physical_order_day_min,
        order_id,
        effective_overrides,
        wc_extensions,
        finite_loaded,
    )?;
    let mut best_wc = primary_wc;

    for alt_wc in alt_candidates {
        let Ok((a_end, a_elapsed, a_outage)) = simulate_op_finite_finish(
            alt_wc,
            active_min,
            cur_finite_date,
            cur_finite_elapsed,
            max_physical_order_day_min,
            order_id,
            effective_overrides,
            wc_extensions,
            finite_loaded,
        ) else {
            continue;
        };
        let strictly_better = (best_outage && !a_outage)
            || ((a_outage == best_outage) && (a_end, a_elapsed) < (best_end, best_elapsed));
        if strictly_better {
            best_wc = alt_wc;
            best_end = a_end;
            best_elapsed = a_elapsed;
            best_outage = a_outage;
        }
    }

    Ok(best_wc)
}

#[allow(clippy::too_many_arguments)]
fn select_best_routing<'a>(
    candidates: &'a [Routing],
    job: &SchedulableOrder,
    earliest_start: NaiveDate,
    max_physical_order_day_min: Decimal,
    wc_map: &BTreeMap<WorkCenterId, &'a WorkCenter>,
    effective_overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
    finite_loaded: &BTreeMap<(WorkCenterId, NaiveDate), Decimal>,
) -> ErpResult<Option<&'a Routing>> {
    if candidates.is_empty() {
        return Ok(None);
    }
    if candidates.len() == 1 {
        return Ok(Some(&candidates[0]));
    }

    let mut best_routing: Option<&'a Routing> = None;
    let mut best_score: Option<(bool, NaiveDate, Decimal)> = None;

    for candidate in candidates {
        let mut sim_date = earliest_start;
        let mut sim_elapsed = Decimal::ZERO;
        let mut any_outage = false;
        let mut valid = true;

        for op in &candidate.operations {
            if job.confirmed_seqs.contains(&op.seq) {
                continue;
            }
            let Some(&primary_wc) = wc_map.get(&op.work_center_id) else {
                valid = false;
                break;
            };
            let Ok(active_min) = op.checked_active_minutes(job.qty) else {
                valid = false;
                break;
            };
            let Ok(wc) = select_best_work_center_for_op(
                primary_wc,
                active_min,
                sim_date,
                sim_elapsed,
                max_physical_order_day_min,
                &job.order_id,
                wc_map,
                effective_overrides,
                wc_extensions,
                finite_loaded,
            ) else {
                valid = false;
                break;
            };
            let Ok((op_end, op_end_elapsed, hit_outage)) = simulate_op_finite_finish(
                wc,
                active_min,
                sim_date,
                sim_elapsed,
                max_physical_order_day_min,
                &job.order_id,
                effective_overrides,
                wc_extensions,
                finite_loaded,
            ) else {
                valid = false;
                break;
            };
            any_outage |= hit_outage;
            let wc_base_cap = base_daily_cap(wc, wc_extensions);
            let queue_days = if op.queue_minutes > Decimal::ZERO && wc_base_cap > 0 {
                let ceil_days = (op.queue_minutes / Decimal::from(wc_base_cap)).ceil();
                ceil_days.to_string().parse::<i64>().unwrap_or(1).max(1)
            } else {
                0
            };
            let end_day_cap = Decimal::from(effective_capacity_minutes(
                wc,
                op_end,
                effective_overrides,
                wc_extensions,
            ))
            .min(max_physical_order_day_min);

            if queue_days > 0 {
                sim_date = wc.calendar.add_working_days(op_end, queue_days);
                sim_elapsed = Decimal::ZERO;
            } else if !end_day_cap.is_zero() && op_end_elapsed >= end_day_cap {
                sim_date = checked_next_day(
                    op_end,
                    &format!("simulate routing handoff for '{}'", job.order_id),
                )?;
                sim_elapsed = Decimal::ZERO;
            } else {
                sim_date = op_end;
                sim_elapsed = op_end_elapsed;
            }
        }

        if !valid {
            continue;
        }
        let score = (any_outage, sim_date, sim_elapsed);
        if best_score.is_none_or(|b| score < b) {
            best_score = Some(score);
            best_routing = Some(candidate);
        }
    }

    Ok(best_routing.or_else(|| candidates.first()))
}

fn build_effective_overrides(
    wc_map: &BTreeMap<WorkCenterId, &WorkCenter>,
    manual_overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
    pm_outages: &[PmBreakdownOutage],
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
) -> BTreeMap<(WorkCenterId, NaiveDate), u32> {
    if pm_outages.is_empty() {
        return manual_overrides.clone();
    }
    let mut combined = manual_overrides.clone();
    let mut lost_by_wc_day: BTreeMap<(WorkCenterId, NaiveDate), u32> = BTreeMap::new();
    let mut explicit_cap_by_wc_day: BTreeMap<(WorkCenterId, NaiveDate), u32> = BTreeMap::new();

    for outage in pm_outages {
        if outage.start_date > outage.end_date {
            continue;
        }
        let Some(wc) = wc_map.get(&outage.work_center_id) else {
            continue;
        };
        let wc_base = base_daily_cap(wc, wc_extensions);
        let mut d = outage.start_date;
        let mut guard = 0u32;
        while d <= outage.end_date && guard < 3650 {
            guard += 1;
            if wc.calendar.is_working_day(d) {
                if let Some(rem_cap) = outage.reduced_capacity_minutes {
                    let entry = explicit_cap_by_wc_day
                        .entry((outage.work_center_id.clone(), d))
                        .or_insert(rem_cap);
                    *entry = (*entry).min(rem_cap);
                } else {
                    let share = outage.capacity_share.max(Decimal::ZERO).min(Decimal::ONE);
                    let lost_dec = (Decimal::from(wc_base) * share)
                        .round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven);
                    let lost = lost_dec
                        .to_string()
                        .parse::<u32>()
                        .unwrap_or(wc_base)
                        .min(wc_base);
                    let entry = lost_by_wc_day
                        .entry((outage.work_center_id.clone(), d))
                        .or_insert(0);
                    *entry = entry.saturating_add(lost);
                }
            }
            match d.checked_add_signed(Duration::days(1)) {
                Some(next) => d = next,
                None => break,
            }
        }
    }

    let mut all_pm_keys: BTreeSet<(WorkCenterId, NaiveDate)> = BTreeSet::new();
    all_pm_keys.extend(lost_by_wc_day.keys().cloned());
    all_pm_keys.extend(explicit_cap_by_wc_day.keys().cloned());

    for (wc_id, dt) in all_pm_keys {
        let Some(wc) = wc_map.get(&wc_id) else {
            continue;
        };
        let wc_base = base_daily_cap(wc, wc_extensions);
        let base_cap = combined
            .get(&(wc_id.clone(), dt))
            .copied()
            .unwrap_or(wc_base);
        let after_lost = base_cap.saturating_sub(
            lost_by_wc_day
                .get(&(wc_id.clone(), dt))
                .copied()
                .unwrap_or(0),
        );
        let final_cap = match explicit_cap_by_wc_day.get(&(wc_id.clone(), dt)) {
            Some(&explicit) => after_lost.min(explicit),
            None => after_lost,
        };
        combined.insert((wc_id, dt), final_cap);
    }

    combined
}

/// Recursively resolves the earliest realistic material availability date of a child planned order
/// (`Make` finite CTP date, `Buy` earliest arrival after past-due lead-time shift, or `Transfer`
/// `SOBSL=40` arrival factoring in both transit time and source-plant child readiness!).
fn resolve_child_ready_date(
    child_id: &str,
    planning_date: NaiveDate,
    plo_by_id: &BTreeMap<&str, &PlannedOrder>,
    order_ctps: &BTreeMap<String, OrderCtp>,
    children_by_parent: &BTreeMap<String, Vec<String>>,
    arrival_overrides: &BTreeMap<String, NaiveDate>,
    depth: u32,
) -> Option<(NaiveDate, PartId, String)> {
    if depth > 64 {
        return None;
    }
    if let Some(ctp) = order_ctps.get(child_id) {
        return Some((ctp.ctp_date, ctp.part_id.clone(), ctp.order_id.clone()));
    }
    let plo = plo_by_id.get(child_id)?;
    let mut ready = if let Some(&ov) = arrival_overrides.get(&plo.id) {
        ov
    } else if let Some(&ov) = arrival_overrides.get(&plo.part_id.0) {
        ov
    } else if plo.start_date < planning_date {
        let lead_span = (plo.due_date - plo.start_date).num_days().max(0);
        planning_date
            .checked_add_signed(Duration::days(lead_span))
            .unwrap_or(plo.due_date)
            .max(plo.due_date)
    } else {
        plo.due_date
    };

    // For Transfer (STO) or Subcontract Buy orders that themselves depend on deeper child orders,
    // propagate child readiness + this order's lead/transit span!
    if let Some(grand_children) = children_by_parent.get(child_id) {
        let lead_span = (plo.due_date - plo.start_date).num_days().max(0);
        for gcid in grand_children {
            if let Some((gc_ready, _, _)) = resolve_child_ready_date(
                gcid,
                planning_date,
                plo_by_id,
                order_ctps,
                children_by_parent,
                arrival_overrides,
                depth + 1,
            ) {
                let candidate = gc_ready
                    .checked_add_signed(Duration::days(lead_span))
                    .unwrap_or(ready);
                if candidate > ready {
                    ready = candidate;
                }
            }
        }
    }

    Some((ready, plo.part_id.clone(), plo.id.clone()))
}

fn effective_capacity_minutes(
    wc: &WorkCenter,
    date: NaiveDate,
    overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
) -> u32 {
    if let Some(&cap) = overrides.get(&(wc.id.clone(), date)) {
        return cap;
    }
    if wc.calendar.is_working_day(date) {
        base_daily_cap(wc, wc_extensions)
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


fn day_words(days: i64) -> String {
    if days == 1 {
        "1 day".to_string()
    } else {
        format!("{days} days")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{BusinessCalendar, CompanyCode, Currency, Qty, Revision};
    use bomcad_ops::{RoutingId, RoutingOperation, WorkCenterKind, WorkOrderId, WorkOrderStatus};

    fn ymd(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).expect("valid test date")
    }

    fn make_firm_wo(
        id: &str,
        part_id: &str,
        start: NaiveDate,
        due: NaiveDate,
    ) -> WorkOrder {
        WorkOrder {
            id: WorkOrderId::new(id),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            part_id: PartId::new(part_id),
            revision: Revision::new("A"),
            planned_qty: Qty::each(8),
            completed_qty: Decimal::ZERO,
            scrapped_qty: Decimal::ZERO,
            status: WorkOrderStatus::Released,
            routing_id: RoutingId::new("RTG-MILL"),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Decimal::from(100),
            planned_start: start,
            planned_due: due,
            actual_start: None,
            actual_finish: None,
            git_commit: None,
            reservations: Vec::new(),
            confirmations: Vec::new(),
            wip_material_cost: Decimal::ZERO,
            wip_labor_cost: Decimal::ZERO,
            wip_machine_cost: Decimal::ZERO,
            wip_scrapped_cost: Decimal::ZERO,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        }
    }

    #[test]
    fn rush_work_order_with_later_due_date_preempts_normal_job_on_bottleneck_wc() {
        let planning_date = ymd(2026, 6, 1); // Monday
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let wc = WorkCenter::new(
            "WC-MILL-01",
            "US-01",
            "5-Axis Bottleneck Mill",
            WorkCenterKind::Cnc,
            480,
            Decimal::from(75),
            Decimal::from(110),
            cal,
        );
        // Each 8-unit WO consumes 480 min (1 full shift) on WC-MILL-01.
        let rtg = Routing {
            id: RoutingId::new("RTG-MILL"),
            part_id: PartId::new("BRACKET-TI"),
            revision: Revision::new("A"),
            plant: PlantId::new("US-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-MILL-01"),
                description: "CNC rough & finish".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(60),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        };

        // Normal job has EARLIER due date (Jun 2); Rush job has LATER due date (Jun 12).
        let wo_normal = make_firm_wo("WO-NORMAL", "BRACKET-TI", planning_date, ymd(2026, 6, 2));
        let wo_rush = make_firm_wo("WO-RUSH", "BRACKET-TI", planning_date, ymd(2026, 6, 12));

        let routings = BTreeMap::from([(PartId::new("BRACKET-TI"), rtg)]);

        // Baseline (equal default Normal priority): earlier due date runs first.
        let base_cfg = ApsConfig::new(
            vec![wc.clone()],
            routings.clone(),
            vec![wo_normal.clone(), wo_rush.clone()],
        );
        let base_sched = schedule_finite_capacity(planning_date, &base_cfg, &[], &[]).unwrap();
        assert_eq!(base_sched.order_ctps["WO-NORMAL"].finite_start_date, ymd(2026, 6, 1));
        assert_eq!(base_sched.order_ctps["WO-RUSH"].finite_start_date, ymd(2026, 6, 2));

        // With Rush priority (rank 0) vs Normal (rank 2): Rush preempts Normal onto Monday Jun 1!
        let rush_cfg = ApsConfig::new(vec![wc], routings, vec![wo_normal, wo_rush])
            .with_order_priority("WO-RUSH", ApsConfig::priority_rank_from_label("rush", true))
            .with_order_priority("WO-NORMAL", ApsConfig::priority_rank_from_label("normal", false));
        let rush_sched = schedule_finite_capacity(planning_date, &rush_cfg, &[], &[]).unwrap();
        let rush_ctp = &rush_sched.order_ctps["WO-RUSH"];
        let normal_ctp = &rush_sched.order_ctps["WO-NORMAL"];

        assert_eq!(rush_ctp.finite_start_date, ymd(2026, 6, 1));
        assert_eq!(rush_ctp.ctp_date, ymd(2026, 6, 1));
        assert_eq!(normal_ctp.finite_start_date, ymd(2026, 6, 2));
        assert_eq!(normal_ctp.ctp_date, ymd(2026, 6, 2));
        assert!(
            rush_ctp.finite_start_date < normal_ctp.finite_start_date
                && rush_ctp.ctp_date < normal_ctp.ctp_date,
            "Rush WO must preempt Normal WO on the bottleneck work center"
        );
    }
}
