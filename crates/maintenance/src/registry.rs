use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventId, EventStore, JournalEntry, PartId, Permission, PlantId, StorageLocation,
};
use bomcad_mrp::{ApsConfig, PeggingLink, PlannedOrder};
use bomcad_ops::{WorkCenter, WorkCenterId};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::aps_bridge::{
    machine_daily_capacity, simulate_breakdown_ctp_impact as run_breakdown_simulation,
    BreakdownCtpImpact, WorkCenterOutage,
};
use crate::equipment::{Equipment, EquipmentId, EquipmentStatus, MeterReading};
use crate::order::{
    round_money, validate_labor_input, CompleteMaintenanceOrderInput, CreateMaintenanceOrderInput,
    IssuedSpareRecord, MaintenanceLaborEntry, MaintenanceLaborInput, MaintenanceOrder,
    MaintenanceOrderId, MaintenanceOrderKind, MaintenanceOrderStatus, ReportBreakdownInput,
    SparePartIssueInput, SparePartReservation,
};
use crate::pm_plan::{PmDueEvaluation, PmPlan, PmPlanId};

const PM_AGGREGATE_TYPE: &str = "pm";
const DEFAULT_SHIFT_MINUTES: u32 = 480;

// ============================================================================
// Outcome structs
// ============================================================================

#[derive(Debug, Clone)]
pub struct EquipmentOutcome {
    pub equipment: Equipment,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone)]
pub struct PmPlanOutcome {
    pub plan: PmPlan,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone)]
pub struct MeterReadingOutcome {
    pub equipment: Equipment,
    pub reading: MeterReading,
    pub spawned_orders: Vec<MaintenanceOrder>,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone)]
pub struct PmEvaluationOutcome {
    pub evaluations: Vec<PmDueEvaluation>,
    pub spawned_orders: Vec<MaintenanceOrder>,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone)]
pub struct MaintenanceOrderOutcome {
    pub order: MaintenanceOrder,
    pub equipment: Equipment,
    pub journal_entry: Option<JournalEntry>,
    pub events: Vec<EventEnvelope>,
}

// ============================================================================
// Versioned `pm.*` Event Payloads
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EquipmentRegisteredPayload {
    equipment: Equipment,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EquipmentDecommissionedPayload {
    equipment_id: EquipmentId,
    date: NaiveDate,
    reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MeterRecordedPayload {
    reading: MeterReading,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanRegisteredPayload {
    plan: PmPlan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanUpdatedPayload {
    plan: PmPlan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrderCreatedPayload {
    order: MaintenanceOrder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BreakdownReportedPayload {
    order: MaintenanceOrder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BreakdownResolvedPayload {
    order_id: MaintenanceOrderId,
    equipment_id: EquipmentId,
    work_center_id: WorkCenterId,
    resolved_date: NaiveDate,
    actual_downtime_minutes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_cause: Option<String>,
    resolution: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrderStartedPayload {
    order_id: MaintenanceOrderId,
    start_date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrderWaitingPartsPayload {
    order_id: MaintenanceOrderId,
    date: NaiveDate,
    reason: String,
    additional_spares: Vec<SparePartReservation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SparesIssuedPayload {
    order_id: MaintenanceOrderId,
    lines: Vec<IssuedSpareRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LaborBookedPayload {
    order_id: MaintenanceOrderId,
    entry: MaintenanceLaborEntry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanBaselineUpdate {
    plan_id: PmPlanId,
    completed_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    completed_hours: Decimal,
    completed_cycles: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrderCompletedPayload {
    order_id: MaintenanceOrderId,
    completion_date: NaiveDate,
    actual_downtime_minutes: u32,
    completed_checklist_steps: Vec<(u32, Option<String>)>,
    final_spare_issues: Vec<IssuedSpareRecord>,
    final_labor_entries: Vec<MaintenanceLaborEntry>,
    root_cause: Option<String>,
    plan_baseline_update: Option<PlanBaselineUpdate>,
    journal_entry: Option<JournalEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrderCancelledPayload {
    order_id: MaintenanceOrderId,
    cancel_date: NaiveDate,
    reason: String,
}

// ============================================================================
// Event-Sourced Plant Maintenance Registry
// ============================================================================

/// Event-sourced Plant Maintenance (SAP PM) engine for a single [`PlantId`].
///
/// Manages equipment master records, monotonic runtime/cycle meters, dual-trigger PM plans,
/// maintenance work orders (preventive, calibration, breakdown), spare-parts reservations,
/// balanced GL cost absorption (`DR 5210 / CR 1300 + CR 5200`), and live outage bridging into
/// `bomcad-mrp` Finite-Capacity APS.
#[derive(Debug, Clone)]
pub struct MaintenanceRegistry {
    pub plant: PlantId,
    pub writer_id: String,
    pub default_currency: Currency,
    pub default_spares_location: StorageLocation,
    equipment: BTreeMap<EquipmentId, Equipment>,
    meter_readings: BTreeMap<EquipmentId, Vec<MeterReading>>,
    plans: BTreeMap<PmPlanId, PmPlan>,
    orders: BTreeMap<MaintenanceOrderId, MaintenanceOrder>,
    journals: BTreeMap<String, JournalEntry>,
    spare_unit_costs: BTreeMap<PartId, Decimal>,
    reading_seq: u64,
    order_seq: u64,
    journal_seq: u64,
    last_event_ts: Option<DateTime<Utc>>,
    stream_version: u64,
}

impl MaintenanceRegistry {
    pub fn new(plant: impl Into<PlantId>, writer_id: impl Into<String>) -> Self {
        Self {
            plant: plant.into(),
            writer_id: writer_id.into(),
            default_currency: Currency::USD,
            default_spares_location: StorageLocation::new("SPARES"),
            equipment: BTreeMap::new(),
            meter_readings: BTreeMap::new(),
            plans: BTreeMap::new(),
            orders: BTreeMap::new(),
            journals: BTreeMap::new(),
            spare_unit_costs: BTreeMap::new(),
            reading_seq: 0,
            order_seq: 0,
            journal_seq: 0,
            last_event_ts: None,
            stream_version: 0,
        }
    }

    pub fn with_default_currency(mut self, currency: Currency) -> Self {
        self.default_currency = currency;
        self
    }

    pub fn with_default_spares_location(mut self, loc: impl Into<StorageLocation>) -> Self {
        self.default_spares_location = loc.into();
        self
    }

    pub fn with_writer_id(mut self, writer_id: impl Into<String>) -> Self {
        self.writer_id = writer_id.into();
        self
    }

    /// Registers a standard unit cost for a spare part SKU so auto-spawned PM orders carry accurate
    /// reservation unit costs immediately. Negative unit costs are rejected (ignored).
    pub fn set_spare_unit_cost(&mut self, part_id: impl Into<PartId>, unit_cost: Decimal) {
        if unit_cost < Decimal::ZERO {
            return;
        }
        self.spare_unit_costs.insert(part_id.into(), unit_cost);
    }

    /// Validated variant of [`Self::set_spare_unit_cost`] returning `Err(ErpError::Validation)`
    /// if `unit_cost` is negative.
    pub fn try_set_spare_unit_cost(
        &mut self,
        part_id: impl Into<PartId>,
        unit_cost: Decimal,
    ) -> ErpResult<()> {
        if unit_cost < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "spare unit_cost cannot be negative, got {unit_cost}"
            )));
        }
        self.spare_unit_costs.insert(part_id.into(), unit_cost);
        Ok(())
    }

    pub fn equipment(&self, id: &EquipmentId) -> Option<&Equipment> {
        self.equipment.get(id)
    }

    pub fn all_equipment(&self) -> &BTreeMap<EquipmentId, Equipment> {
        &self.equipment
    }

    pub fn equipment_for_work_center(&self, wc_id: &WorkCenterId) -> Vec<&Equipment> {
        self.equipment
            .values()
            .filter(|e| &e.work_center_id == wc_id)
            .collect()
    }

    pub fn meter_readings(&self, id: &EquipmentId) -> &[MeterReading] {
        self.meter_readings
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn pm_plan(&self, id: &PmPlanId) -> Option<&PmPlan> {
        self.plans.get(id)
    }

    pub fn pm_plans(&self) -> &BTreeMap<PmPlanId, PmPlan> {
        &self.plans
    }

    pub fn plans_for_equipment(&self, equipment_id: &EquipmentId) -> Vec<&PmPlan> {
        self.plans
            .values()
            .filter(|p| &p.equipment_id == equipment_id)
            .collect()
    }

    pub fn order(&self, id: &MaintenanceOrderId) -> Option<&MaintenanceOrder> {
        self.orders.get(id)
    }

    pub fn orders(&self) -> &BTreeMap<MaintenanceOrderId, MaintenanceOrder> {
        &self.orders
    }

    pub fn open_orders(&self) -> Vec<&MaintenanceOrder> {
        self.orders.values().filter(|o| o.status.is_open()).collect()
    }

    pub fn open_orders_for_equipment(&self, equipment_id: &EquipmentId) -> Vec<&MaintenanceOrder> {
        self.orders
            .values()
            .filter(|o| &o.equipment_id == equipment_id && o.status.is_open())
            .collect()
    }

    pub fn journal(&self, id: &str) -> Option<&JournalEntry> {
        self.journals.get(id)
    }

    pub fn journals(&self) -> &BTreeMap<String, JournalEntry> {
        &self.journals
    }

    /// Deterministically rebuilds the entire plant maintenance registry by replaying all `pm.*`
    /// events for `plant` from `store`.
    pub fn replay(store: &dyn EventStore, plant: &PlantId) -> ErpResult<Self> {
        let mut reg = Self::new(plant.clone(), "pm-replay");
        reg.refresh_from_store(store, true)?;
        Ok(reg)
    }

    fn plant_stream_id(&self) -> String {
        format!("plant:{}", self.plant)
    }

    fn refresh_from_store(
        &mut self,
        store: &dyn EventStore,
        adopt_writer_id: bool,
    ) -> ErpResult<()> {
        let events = store.query(&EventFilter {
            plant: Some(self.plant.clone()),
            aggregate_type: Some(PM_AGGREGATE_TYPE.into()),
            ..Default::default()
        })?;

        self.equipment.clear();
        self.meter_readings.clear();
        self.plans.clear();
        self.orders.clear();
        self.journals.clear();
        self.reading_seq = 0;
        self.order_seq = 0;
        self.journal_seq = 0;
        self.last_event_ts = None;
        self.stream_version = 0;

        let stream_id = self.plant_stream_id();
        for ev in &events {
            if adopt_writer_id {
                self.writer_id = ev.writer_id.clone();
            }
            self.last_event_ts = Some(match self.last_event_ts {
                Some(prev) if prev > ev.occurred_at => prev,
                _ => ev.occurred_at,
            });
            if ev.aggregate_id == stream_id {
                self.stream_version += 1;
            }
            self.apply_event(ev)?;
        }
        Ok(())
    }

    fn append_plant_events_expected(
        &mut self,
        store: &dyn EventStore,
        batch: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let stream_id = self.plant_stream_id();
        let appended =
            store.append_expected(PM_AGGREGATE_TYPE, &stream_id, self.stream_version, batch)?;
        for e in &appended {
            if e.aggregate_type == PM_AGGREGATE_TYPE && e.aggregate_id == stream_id {
                self.stream_version += 1;
            }
            self.last_event_ts = Some(match self.last_event_ts {
                Some(prev) if prev > e.occurred_at => prev,
                _ => e.occurred_at,
            });
            self.apply_event(e)?;
        }
        Ok(appended)
    }

    fn with_occ_retry<T, F>(&mut self, store: &dyn EventStore, mut f: F) -> ErpResult<T>
    where
        F: FnMut(&mut Self) -> ErpResult<T>,
    {
        const MAX_OCC_RETRIES: usize = 32;
        for attempt in 0..MAX_OCC_RETRIES {
            match f(self) {
                Ok(outcome) => return Ok(outcome),
                Err(ErpError::ConcurrencyConflict { .. }) if attempt + 1 < MAX_OCC_RETRIES => {
                    self.refresh_from_store(store, false)?;
                    std::thread::yield_now();
                }
                Err(err) => return Err(err),
            }
        }
        unreachable!("MAX_OCC_RETRIES loop always returns on final attempt")
    }

    // ------------------------------------------------------------------------
    // Equipment Master & Meter Operations
    // ------------------------------------------------------------------------

    /// Registers a new piece of equipment and appends `pm.equipment_registered`.
    pub fn register_equipment(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        equipment: Equipment,
    ) -> ErpResult<EquipmentOutcome> {
        self.with_occ_retry(store, |reg| {
            if equipment.plant != reg.plant {
                return Err(ErpError::Validation(format!(
                    "equipment '{}' belongs to plant '{}', expected '{}'",
                    equipment.equipment_id, equipment.plant, reg.plant
                )));
            }
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &equipment.company,
                Some(&equipment.plant),
            )?;
            equipment.validate()?;
            if reg.equipment.contains_key(&equipment.equipment_id) {
                return Err(ErpError::Validation(format!(
                    "equipment '{}' is already registered",
                    equipment.equipment_id
                )));
            }

            let ev = reg.build_event(
                &equipment.company,
                actor,
                "pm.equipment_registered",
                serde_json::to_value(EquipmentRegisteredPayload {
                    equipment: equipment.clone(),
                })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            let stored = reg.equipment[&equipment.equipment_id].clone();
            Ok(EquipmentOutcome {
                equipment: stored,
                events: appended,
            })
        })
    }

    /// Decommissions an equipment asset (fails if open maintenance orders still exist).
    pub fn decommission_equipment(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        equipment_id: &EquipmentId,
        date: NaiveDate,
        reason: impl Into<String>,
    ) -> ErpResult<EquipmentOutcome> {
        let reason = reason.into();
        if reason.trim().is_empty() {
            return Err(ErpError::Validation(
                "decommission reason must not be empty".into(),
            ));
        }

        self.with_occ_retry(store, |reg| {
            let eq = reg.equipment.get(equipment_id).ok_or_else(|| {
                ErpError::NotFound(format!("equipment '{equipment_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &eq.company,
                Some(&eq.plant),
            )?;
            if eq.status == EquipmentStatus::Decommissioned {
                return Err(ErpError::Validation(format!(
                    "equipment '{equipment_id}' is already decommissioned"
                )));
            }
            if !reg.open_orders_for_equipment(equipment_id).is_empty() {
                return Err(ErpError::Validation(format!(
                    "cannot decommission equipment '{equipment_id}' while open maintenance orders exist"
                )));
            }

            let company = eq.company.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.equipment_decommissioned",
                serde_json::to_value(EquipmentDecommissionedPayload {
                    equipment_id: equipment_id.clone(),
                    date,
                    reason: reason.clone(),
                })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;
            Ok(EquipmentOutcome {
                equipment: reg.equipment[equipment_id].clone(),
                events: appended,
            })
        })
    }

    /// Registers a preventive maintenance / calibration plan attached to an equipment asset,
    /// appending `pm.plan_registered`.
    pub fn register_pm_plan(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        plan: PmPlan,
    ) -> ErpResult<PmPlanOutcome> {
        self.with_occ_retry(store, |reg| {
            let eq = reg.equipment.get(&plan.equipment_id).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "equipment '{}' referenced by PM plan '{}' not found",
                    plan.equipment_id, plan.plan_id
                ))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &eq.company,
                Some(&eq.plant),
            )?;
            plan.validate()?;
            if reg.plans.contains_key(&plan.plan_id) {
                return Err(ErpError::Validation(format!(
                    "PM plan '{}' is already registered",
                    plan.plan_id
                )));
            }

            let company = eq.company.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.plan_registered",
                serde_json::to_value(PlanRegisteredPayload { plan: plan.clone() })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            Ok(PmPlanOutcome {
                plan: reg.plans[&plan.plan_id].clone(),
                events: appended,
            })
        })
    }

    /// Updates an existing PM plan (e.g., interval tuning or activating/deactivating).
    pub fn update_pm_plan(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        plan: PmPlan,
    ) -> ErpResult<PmPlanOutcome> {
        self.with_occ_retry(store, |reg| {
            let existing_plan = reg.plans.get(&plan.plan_id).ok_or_else(|| {
                ErpError::NotFound(format!("PM plan '{}' not found", plan.plan_id))
            })?;
            let old_eq = reg
                .equipment
                .get(&existing_plan.equipment_id)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "equipment '{}' referenced by PM plan '{}' not found",
                        existing_plan.equipment_id, existing_plan.plan_id
                    ))
                })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &old_eq.company,
                Some(&old_eq.plant),
            )?;
            let new_eq = reg.equipment.get(&plan.equipment_id).ok_or_else(|| {
                ErpError::NotFound(format!("equipment '{}' not found", plan.equipment_id))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &new_eq.company,
                Some(&new_eq.plant),
            )?;
            plan.validate()?;

            let company = new_eq.company.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.plan_updated",
                serde_json::to_value(PlanUpdatedPayload { plan: plan.clone() })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;
            Ok(PmPlanOutcome {
                plan: reg.plans[&plan.plan_id].clone(),
                events: appended,
            })
        })
    }

    /// Records a monotonic runtime-hour & cycle-count meter delta on `equipment_id`,
    /// persists `pm.meter_recorded`, and evaluates all attached [`PmPlan`]s on `reading_date`
    /// to automatically spawn due [`MaintenanceOrder`]s and reserve spare parts.
    pub fn record_meter_reading(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        equipment_id: &EquipmentId,
        delta_hours: Decimal,
        delta_cycles: u64,
        reading_date: NaiveDate,
    ) -> ErpResult<MeterReadingOutcome> {
        self.with_occ_retry(store, |reg| {
            reg.record_meter_reading_once(
                store,
                actor,
                equipment_id,
                delta_hours,
                delta_cycles,
                reading_date,
            )
        })
    }

    fn record_meter_reading_once(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        equipment_id: &EquipmentId,
        delta_hours: Decimal,
        delta_cycles: u64,
        reading_date: NaiveDate,
    ) -> ErpResult<MeterReadingOutcome> {
        let eq = self.equipment.get(equipment_id).ok_or_else(|| {
            ErpError::NotFound(format!("equipment '{equipment_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &eq.company,
            Some(&eq.plant),
        )?;

        let (cumulative_hours, cumulative_cycles) =
            eq.validate_meter_delta(delta_hours, delta_cycles, reading_date)?;

        let reading_id = format!("MTR-{}-{:04}", equipment_id, self.reading_seq + 1);
        let reading = MeterReading {
            reading_id,
            equipment_id: equipment_id.clone(),
            reading_date,
            delta_hours,
            delta_cycles,
            cumulative_hours,
            cumulative_cycles,
            recorded_by: actor.id.clone(),
            notes: None,
        };

        let mut updated_eq = eq.clone();
        updated_eq.runtime_hours = cumulative_hours;
        updated_eq.cycle_count = cumulative_cycles;
        updated_eq.last_meter_date = Some(reading_date);

        let company = updated_eq.company.clone();
        let meter_ev = self.build_event(
            &company,
            actor,
            "pm.meter_recorded",
            serde_json::to_value(MeterRecordedPayload {
                reading: reading.clone(),
            })?,
            None,
        );
        let meter_ev_id = meter_ev.id;

        let mut batch = vec![meter_ev];
        let mut spawned_orders = Vec::new();
        let mut next_ord_seq = self.order_seq;
        let mut batch_allocated: BTreeSet<MaintenanceOrderId> = BTreeSet::new();

        let attached_plans: Vec<PmPlan> = self
            .plans
            .values()
            .filter(|p| &p.equipment_id == equipment_id)
            .cloned()
            .collect();

        for plan in attached_plans {
            if self.has_open_order_for_plan(&plan.plan_id) {
                continue;
            }
            if let Some(eval) = plan.evaluate_due(&updated_eq, reading_date) {
                let prefix = match plan.order_kind {
                    MaintenanceOrderKind::Calibration => "CAL",
                    _ => "PM",
                };
                let order_id =
                    self.allocate_next_order_id(prefix, &mut next_ord_seq, &mut batch_allocated);
                let order = self.build_pm_order_from_plan(
                    order_id,
                    &updated_eq,
                    &plan,
                    &eval,
                    actor,
                    reading_date,
                );
                let ord_ev = self.build_event(
                    &company,
                    actor,
                    "pm.order_created",
                    serde_json::to_value(OrderCreatedPayload {
                        order: order.clone(),
                    })?,
                    Some(meter_ev_id),
                );
                spawned_orders.push(order);
                batch.push(ord_ev);
            }
        }

        let appended = self.append_plant_events_expected(store, &batch)?;

        Ok(MeterReadingOutcome {
            equipment: self.equipment[equipment_id].clone(),
            reading,
            spawned_orders,
            events: appended,
        })
    }

    /// Convenience wrapper that accepts absolute cumulative meter totals, enforcing strict
    /// monotonicity (`new_total_hours >= current`, `new_total_cycles >= current`).
    pub fn record_absolute_meter_reading(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        equipment_id: &EquipmentId,
        cumulative_hours: Decimal,
        cumulative_cycles: u64,
        reading_date: NaiveDate,
    ) -> ErpResult<MeterReadingOutcome> {
        self.with_occ_retry(store, |reg| {
            let eq = reg.equipment.get(equipment_id).ok_or_else(|| {
                ErpError::NotFound(format!("equipment '{equipment_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &eq.company,
                Some(&eq.plant),
            )?;
            if cumulative_hours < eq.runtime_hours {
                return Err(ErpError::Validation(format!(
                    "monotonic meter violation on '{}': cumulative_hours ({}) < current ({})",
                    equipment_id, cumulative_hours, eq.runtime_hours
                )));
            }
            if cumulative_cycles < eq.cycle_count {
                return Err(ErpError::Validation(format!(
                    "monotonic meter violation on '{}': cumulative_cycles ({}) < current ({})",
                    equipment_id, cumulative_cycles, eq.cycle_count
                )));
            }
            let delta_hours = cumulative_hours
                .checked_sub(eq.runtime_hours)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "runtime_hours delta overflow on equipment '{equipment_id}'"
                    ))
                })?;
            let delta_cycles = cumulative_cycles - eq.cycle_count;
            reg.record_meter_reading_once(
                store,
                actor,
                equipment_id,
                delta_hours,
                delta_cycles,
                reading_date,
            )
        })
    }

    // ------------------------------------------------------------------------
    // Dual-Trigger PM Evaluation
    // ------------------------------------------------------------------------

    /// Read-only preview of every active [`PmPlan`] currently due as of `as_of`
    /// (excluding plans that already have an open maintenance work order).
    pub fn preview_due_pm_plans(&self, as_of: NaiveDate) -> Vec<PmDueEvaluation> {
        let mut due = Vec::new();
        for plan in self.plans.values() {
            if self.has_open_order_for_plan(&plan.plan_id) {
                continue;
            }
            if let Some(eq) = self.equipment.get(&plan.equipment_id)
                && let Some(eval) = plan.evaluate_due(eq, as_of)
            {
                due.push(eval);
            }
        }
        due
    }

    /// Evaluates all active [`PmPlan`]s as of `as_of`, automatically spawning and persisting
    /// `Scheduled` [`MaintenanceOrder`]s (with checklist tasks & spare reservations) for every
    /// newly due plan.
    pub fn evaluate_due_pm_orders(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        as_of: NaiveDate,
    ) -> ErpResult<PmEvaluationOutcome> {
        self.with_occ_retry(store, |reg| {
            let evaluations: Vec<PmDueEvaluation> = reg
                .preview_due_pm_plans(as_of)
                .into_iter()
                .filter(|eval| {
                    reg.equipment
                        .get(&eval.equipment_id)
                        .is_some_and(|eq| actor.can_access_scope(&eq.company, Some(&eq.plant)))
                })
                .collect();
            if evaluations.is_empty() {
                return Ok(PmEvaluationOutcome {
                    evaluations,
                    spawned_orders: Vec::new(),
                    events: Vec::new(),
                });
            }

            let mut batch = Vec::with_capacity(evaluations.len());
            let mut spawned_orders = Vec::with_capacity(evaluations.len());
            let mut next_ord_seq = reg.order_seq;
            let mut batch_allocated: BTreeSet<MaintenanceOrderId> = BTreeSet::new();

            for eval in &evaluations {
                let eq = reg.equipment[&eval.equipment_id].clone();
                Authorizer::check(
                    actor,
                    Permission::ReleaseProduction,
                    &eq.company,
                    Some(&eq.plant),
                )?;
                let plan = reg.plans[&eval.plan_id].clone();
                let prefix = match plan.order_kind {
                    MaintenanceOrderKind::Calibration => "CAL",
                    _ => "PM",
                };
                let order_id =
                    reg.allocate_next_order_id(prefix, &mut next_ord_seq, &mut batch_allocated);
                let order =
                    reg.build_pm_order_from_plan(order_id, &eq, &plan, eval, actor, as_of);
                let ev = reg.build_event(
                    &eq.company,
                    actor,
                    "pm.order_created",
                    serde_json::to_value(OrderCreatedPayload {
                        order: order.clone(),
                    })?,
                    None,
                );
                spawned_orders.push(order);
                batch.push(ev);
            }

            let appended = reg.append_plant_events_expected(store, &batch)?;

            Ok(PmEvaluationOutcome {
                evaluations,
                spawned_orders,
                events: appended,
            })
        })
    }

    // ------------------------------------------------------------------------
    // Maintenance Work Orders & Breakdown Reporting
    // ------------------------------------------------------------------------

    /// Manually creates a `Scheduled` `Preventive` or `Calibration` maintenance work order.
    pub fn create_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: CreateMaintenanceOrderInput,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        if matches!(input.kind, MaintenanceOrderKind::Breakdown) {
            return Err(ErpError::Validation(
                "use report_breakdown() for Breakdown maintenance orders".into(),
            ));
        }
        if input.scheduled_end < input.scheduled_start {
            return Err(ErpError::Validation(format!(
                "scheduled_end ({}) precedes scheduled_start ({})",
                input.scheduled_end, input.scheduled_start
            )));
        }
        if input.description.trim().is_empty() {
            return Err(ErpError::Validation(
                "maintenance order description must not be empty".into(),
            ));
        }
        for res in &input.spare_reservations {
            if res.reserved_qty <= Decimal::ZERO
                || res.unit_cost < Decimal::ZERO
                || res.issued_qty != Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "invalid spare reservation for '{}'",
                    res.part_id
                )));
            }
        }

        self.with_occ_retry(store, |reg| {
            let eq = reg.equipment.get(&input.equipment_id).ok_or_else(|| {
                ErpError::NotFound(format!("equipment '{}' not found", input.equipment_id))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &eq.company,
                Some(&eq.plant),
            )?;
            if eq.status == EquipmentStatus::Decommissioned {
                return Err(ErpError::Validation(format!(
                    "cannot create maintenance order on decommissioned equipment '{}'",
                    eq.equipment_id
                )));
            }

            let prefix = match input.kind {
                MaintenanceOrderKind::Calibration => "CAL",
                _ => "PM",
            };
            let order_id = match input.order_id.clone() {
                Some(explicit) => explicit,
                None => {
                    let mut seq = reg.order_seq;
                    let mut batch_allocated = BTreeSet::new();
                    reg.allocate_next_order_id(prefix, &mut seq, &mut batch_allocated)
                }
            };
            if reg.orders.contains_key(&order_id) {
                return Err(ErpError::Validation(format!(
                    "maintenance order '{order_id}' already exists"
                )));
            }

            let order = MaintenanceOrder {
                order_id: order_id.clone(),
                company: eq.company.clone(),
                plant: eq.plant.clone(),
                equipment_id: eq.equipment_id.clone(),
                work_center_id: eq.work_center_id.clone(),
                kind: input.kind,
                status: MaintenanceOrderStatus::Scheduled,
                description: input.description.clone(),
                source_plan_id: None,
                trigger_reasons: Vec::new(),
                technician_cost_center: input.technician_cost_center.clone(),
                currency: input.currency,
                checklist: input.checklist.clone(),
                estimated_downtime_minutes: input.estimated_downtime_minutes,
                scheduled_start: input.scheduled_start,
                scheduled_end: input.scheduled_end,
                actual_start: None,
                actual_end: None,
                actual_downtime_minutes: 0,
                spare_reservations: input.spare_reservations.clone(),
                issued_spares: Vec::new(),
                labor_entries: Vec::new(),
                total_parts_cost: Decimal::ZERO,
                total_labor_cost: Decimal::ZERO,
                total_maintenance_cost: Decimal::ZERO,
                failure_mode: None,
                root_cause: None,
                posted_journal_ids: Vec::new(),
                created_by: actor.id.clone(),
                created_on: input.created_on,
            };

            let company = eq.company.clone();
            let eq_id = eq.equipment_id.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.order_created",
                serde_json::to_value(OrderCreatedPayload { order })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[&order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry: None,
                events: appended,
            })
        })
    }

    /// Reports an unplanned machine breakdown: immediately transitions equipment to
    /// `BreakdownDown`, spawns an active `Breakdown` [`MaintenanceOrder`] (exportable directly as a
    /// `WorkCenterOutage` to `bomcad-mrp` APS), and appends `pm.breakdown_reported`.
    pub fn report_breakdown(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: ReportBreakdownInput,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        if input.estimated_repair_end < input.reported_date {
            return Err(ErpError::Validation(format!(
                "estimated_repair_end ({}) precedes reported_date ({})",
                input.estimated_repair_end, input.reported_date
            )));
        }
        if input.failure_mode.trim().is_empty() {
            return Err(ErpError::Validation(
                "breakdown failure_mode must not be empty".into(),
            ));
        }
        if input.description.trim().is_empty() {
            return Err(ErpError::Validation(
                "breakdown description must not be empty".into(),
            ));
        }
        for res in &input.spare_reservations {
            if res.reserved_qty <= Decimal::ZERO
                || res.unit_cost < Decimal::ZERO
                || res.issued_qty != Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "invalid spare reservation for '{}'",
                    res.part_id
                )));
            }
        }

        self.with_occ_retry(store, |reg| {
            let eq = reg.equipment.get(&input.equipment_id).ok_or_else(|| {
                ErpError::NotFound(format!("equipment '{}' not found", input.equipment_id))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &eq.company,
                Some(&eq.plant),
            )?;
            if eq.status == EquipmentStatus::Decommissioned {
                return Err(ErpError::Validation(format!(
                    "cannot report breakdown on decommissioned equipment '{}'",
                    eq.equipment_id
                )));
            }

            let order_id = match input.order_id.clone() {
                Some(explicit) => explicit,
                None => {
                    let mut seq = reg.order_seq;
                    let mut batch_allocated = BTreeSet::new();
                    reg.allocate_next_order_id("BRK", &mut seq, &mut batch_allocated)
                }
            };
            if reg.orders.contains_key(&order_id) {
                return Err(ErpError::Validation(format!(
                    "maintenance order '{order_id}' already exists"
                )));
            }

            let initial_status = if input.waiting_for_parts {
                MaintenanceOrderStatus::WaitingParts
            } else {
                MaintenanceOrderStatus::InProgress
            };

            let order = MaintenanceOrder {
                order_id: order_id.clone(),
                company: eq.company.clone(),
                plant: eq.plant.clone(),
                equipment_id: eq.equipment_id.clone(),
                work_center_id: eq.work_center_id.clone(),
                kind: MaintenanceOrderKind::Breakdown,
                status: initial_status,
                description: input.description.clone(),
                source_plan_id: None,
                trigger_reasons: Vec::new(),
                technician_cost_center: input.technician_cost_center.clone(),
                currency: input.currency,
                checklist: Vec::new(),
                estimated_downtime_minutes: input.estimated_downtime_minutes,
                scheduled_start: input.reported_date,
                scheduled_end: input.estimated_repair_end,
                actual_start: Some(input.reported_date),
                actual_end: None,
                actual_downtime_minutes: 0,
                spare_reservations: input.spare_reservations.clone(),
                issued_spares: Vec::new(),
                labor_entries: Vec::new(),
                total_parts_cost: Decimal::ZERO,
                total_labor_cost: Decimal::ZERO,
                total_maintenance_cost: Decimal::ZERO,
                failure_mode: Some(input.failure_mode.clone()),
                root_cause: None,
                posted_journal_ids: Vec::new(),
                created_by: actor.id.clone(),
                created_on: input.reported_date,
            };

            let company = eq.company.clone();
            let eq_id = eq.equipment_id.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.breakdown_reported",
                serde_json::to_value(BreakdownReportedPayload { order })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[&order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry: None,
                events: appended,
            })
        })
    }

    /// Starts (or resumes from `WaitingParts`) a maintenance order (`pm.order_started`).
    pub fn start_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order_id: &MaintenanceOrderId,
        start_date: NaiveDate,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        self.with_occ_retry(store, |reg| {
            let order = reg.orders.get(order_id).ok_or_else(|| {
                ErpError::NotFound(format!("maintenance order '{order_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &order.company,
                Some(&order.plant),
            )?;
            if !matches!(
                order.status,
                MaintenanceOrderStatus::Scheduled | MaintenanceOrderStatus::WaitingParts
            ) {
                return Err(ErpError::Validation(format!(
                    "maintenance order '{order_id}' cannot transition to InProgress from {:?}",
                    order.status
                )));
            }

            let company = order.company.clone();
            let eq_id = order.equipment_id.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.order_started",
                serde_json::to_value(OrderStartedPayload {
                    order_id: order_id.clone(),
                    start_date,
                })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry: None,
                events: appended,
            })
        })
    }

    /// Places an open order into `WaitingParts` and optionally reserves additional spares.
    pub fn mark_waiting_parts(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order_id: &MaintenanceOrderId,
        date: NaiveDate,
        reason: impl Into<String>,
        additional_spares: Vec<SparePartReservation>,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        let reason = reason.into();
        for res in &additional_spares {
            if res.reserved_qty <= Decimal::ZERO
                || res.unit_cost < Decimal::ZERO
                || res.issued_qty != Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "invalid spare reservation for '{}'",
                    res.part_id
                )));
            }
        }

        self.with_occ_retry(store, |reg| {
            let order = reg.orders.get(order_id).ok_or_else(|| {
                ErpError::NotFound(format!("maintenance order '{order_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &order.company,
                Some(&order.plant),
            )?;
            if !order.status.is_open() {
                return Err(ErpError::Validation(format!(
                    "cannot mark terminal maintenance order '{order_id}' ({:?}) as WaitingParts",
                    order.status
                )));
            }

            // Pre-validate cumulative spare reservation sums before persisting any event.
            let mut projected = order.clone();
            apply_additional_spares_to_order(&mut projected, &additional_spares)?;

            let company = order.company.clone();
            let eq_id = order.equipment_id.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.order_waiting_parts",
                serde_json::to_value(OrderWaitingPartsPayload {
                    order_id: order_id.clone(),
                    date,
                    reason: reason.clone(),
                    additional_spares: additional_spares.clone(),
                })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry: None,
                events: appended,
            })
        })
    }

    /// Issues spare parts from stock to an open maintenance order (`pm.spares_issued`).
    pub fn issue_spares(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order_id: &MaintenanceOrderId,
        issue_date: NaiveDate,
        lines: Vec<SparePartIssueInput>,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        if lines.is_empty() {
            return Err(ErpError::Validation(
                "issue_spares requires at least one line".into(),
            ));
        }

        self.with_occ_retry(store, |reg| {
            let order = reg.orders.get(order_id).ok_or_else(|| {
                ErpError::NotFound(format!("maintenance order '{order_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::PostStock,
                &order.company,
                Some(&order.plant),
            )?;
            if !order.status.is_open() {
                return Err(ErpError::Validation(format!(
                    "cannot issue spares to terminal maintenance order '{order_id}' ({:?})",
                    order.status
                )));
            }

            let records = reg.resolve_spare_issues(order, issue_date, &lines)?;
            // Pre-validate cumulative issued_qty and cost sums before persisting any event.
            let mut projected = order.clone();
            apply_spare_issues_to_order(&mut projected, &records)?;
            projected.recompute_costs()?;

            let company = order.company.clone();
            let eq_id = order.equipment_id.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.spares_issued",
                serde_json::to_value(SparesIssuedPayload {
                    order_id: order_id.clone(),
                    lines: records,
                })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry: None,
                events: appended,
            })
        })
    }

    /// Records technician labor hours on an open maintenance order (`pm.labor_booked`).
    pub fn book_labor(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order_id: &MaintenanceOrderId,
        input: MaintenanceLaborInput,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        self.with_occ_retry(store, |reg| {
            let order = reg.orders.get(order_id).ok_or_else(|| {
                ErpError::NotFound(format!("maintenance order '{order_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &order.company,
                Some(&order.plant),
            )?;
            if !order.status.is_open() {
                return Err(ErpError::Validation(format!(
                    "cannot book labor on terminal maintenance order '{order_id}' ({:?})",
                    order.status
                )));
            }
            let entry = validate_labor_input(&input, order.currency)?;
            // Pre-validate cumulative labor hours and cost sums before persisting any event.
            let mut projected = order.clone();
            projected.labor_entries.push(entry.clone());
            projected.checked_total_labor_hours()?;
            projected.recompute_costs()?;

            let company = order.company.clone();
            let eq_id = order.equipment_id.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.labor_booked",
                serde_json::to_value(LaborBookedPayload {
                    order_id: order_id.clone(),
                    entry,
                })?,
                None,
            );
            let appended = reg.append_plant_events_expected(store, &[ev])?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry: None,
                events: appended,
            })
        })
    }

    /// Completes a maintenance order: records final spares/labor, posts a balanced
    /// `JournalEntry` (`DR 5210 Machine Overhead / CR 1300 Inventory + CR 5200 Direct Labor`),
    /// updates attached PM plan baseline counters, restores equipment availability to
    /// `Operational` (when no other breakdown/PM remains active), and appends `pm.order_completed`.
    pub fn complete_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order_id: &MaintenanceOrderId,
        input: CompleteMaintenanceOrderInput,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        self.with_occ_retry(store, |reg| {
            let order = reg.orders.get(order_id).ok_or_else(|| {
                ErpError::NotFound(format!("maintenance order '{order_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::PostStock,
                &order.company,
                Some(&order.plant),
            )?;
            if !order.status.is_open() {
                return Err(ErpError::Validation(format!(
                    "maintenance order '{order_id}' is already {:?}",
                    order.status
                )));
            }
            let earliest_date = order.actual_start.unwrap_or(order.scheduled_start);
            if input.completion_date < earliest_date {
                return Err(ErpError::Validation(format!(
                    "completion_date ({}) precedes order start ({}) on '{}'",
                    input.completion_date, earliest_date, order_id
                )));
            }

            let mut projected = order.clone();

            // 1. Apply explicit completion spare issues.
            let mut final_spare_issues = reg.resolve_spare_issues(
                &projected,
                input.completion_date,
                &input.spare_issues,
            )?;
            apply_spare_issues_to_order(&mut projected, &final_spare_issues)?;

            // 2. Optionally auto-issue any remaining unissued reserved quantities.
            if input.auto_issue_reserved_spares {
                let mut auto_lines = Vec::new();
                for res in &projected.spare_reservations {
                    let rem = res.remaining_reserved_qty();
                    if rem > Decimal::ZERO {
                        auto_lines.push(SparePartIssueInput {
                            part_id: res.part_id.clone(),
                            qty: rem,
                            unit_cost: Some(res.unit_cost),
                            storage_location: Some(res.storage_location.clone()),
                        });
                    }
                }
                if !auto_lines.is_empty() {
                    let auto_records = reg.resolve_spare_issues(
                        &projected,
                        input.completion_date,
                        &auto_lines,
                    )?;
                    apply_spare_issues_to_order(&mut projected, &auto_records)?;
                    final_spare_issues.extend(auto_records);
                }
            }

            // 3. Apply final labor entries.
            let mut final_labor_entries = Vec::with_capacity(input.labor_entries.len());
            for li in &input.labor_entries {
                let entry = validate_labor_input(li, projected.currency)?;
                projected.labor_entries.push(entry.clone());
                final_labor_entries.push(entry);
            }

            projected.checked_total_labor_hours()?;
            projected.recompute_costs()?;

            // 4. Construct balanced GL JournalEntry (`DR 5210 / CR 1300 + CR 5200`) linked to event ID.
            let ev_id = EventId::now();
            let mut journal_entry = if projected.total_maintenance_cost > Decimal::ZERO {
                let je_id = format!("JE-PM-{}-{:04}", order_id, reg.journal_seq + 1);
                let mut je = projected.build_cost_journal(
                    je_id,
                    input.completion_date,
                    &actor.id,
                    input.overhead_account.as_deref(),
                    input.inventory_account.as_deref(),
                    input.labor_account.as_deref(),
                )?;
                if let Some(j) = &mut je {
                    j.source_event_id = Some(ev_id);
                }
                je
            } else {
                None
            };
            if let Some(j) = &mut journal_entry {
                j.validate_balanced()?;
            }

            // 5. Reset source PM plan baseline to current completion date & equipment meters.
            let eq = &reg.equipment[&projected.equipment_id];
            let plan_baseline_update =
                projected
                    .source_plan_id
                    .as_ref()
                    .map(|pid| PlanBaselineUpdate {
                        plan_id: pid.clone(),
                        completed_date: input.completion_date,
                        completed_hours: eq.runtime_hours,
                        completed_cycles: eq.cycle_count,
                    });

            let company = projected.company.clone();
            let eq_id = projected.equipment_id.clone();
            let is_breakdown = projected.kind == MaintenanceOrderKind::Breakdown;
            let wc_id = projected.work_center_id.clone();

            let mut ev = reg.build_event(
                &company,
                actor,
                "pm.order_completed",
                serde_json::to_value(OrderCompletedPayload {
                    order_id: order_id.clone(),
                    completion_date: input.completion_date,
                    actual_downtime_minutes: input.actual_downtime_minutes,
                    completed_checklist_steps: input.completed_checklist_steps.clone(),
                    final_spare_issues,
                    final_labor_entries,
                    root_cause: input.root_cause.clone(),
                    plan_baseline_update,
                    journal_entry: journal_entry.clone(),
                })?,
                None,
            );
            ev.id = ev_id;

            let mut batch = vec![ev];
            if is_breakdown {
                batch.push(reg.build_event(
                    &company,
                    actor,
                    "pm.breakdown_resolved",
                    serde_json::to_value(BreakdownResolvedPayload {
                        order_id: order_id.clone(),
                        equipment_id: eq_id.clone(),
                        work_center_id: wc_id,
                        resolved_date: input.completion_date,
                        actual_downtime_minutes: input.actual_downtime_minutes,
                        root_cause: input.root_cause.clone(),
                        resolution: "Completed".into(),
                    })?,
                    None,
                ));
            }

            let appended = reg.append_plant_events_expected(store, &batch)?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry,
                events: appended,
            })
        })
    }

    /// Resolves an active machine breakdown, restoring equipment availability (when no other
    /// breakdown/PM remains active) and persisting canonical `pm.order_completed` +
    /// `pm.breakdown_resolved` events in `store`.
    pub fn resolve_breakdown(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order_id: &MaintenanceOrderId,
        resolved_date: NaiveDate,
        actual_downtime_minutes: u32,
        root_cause: Option<String>,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        let order = self.orders.get(order_id).ok_or_else(|| {
            ErpError::NotFound(format!("maintenance order '{order_id}' not found"))
        })?;
        if order.kind != MaintenanceOrderKind::Breakdown {
            return Err(ErpError::Validation(format!(
                "maintenance order '{order_id}' is {:?}, not a Breakdown order",
                order.kind
            )));
        }
        self.complete_order(
            store,
            actor,
            order_id,
            CompleteMaintenanceOrderInput {
                completion_date: resolved_date,
                actual_downtime_minutes,
                completed_checklist_steps: Vec::new(),
                spare_issues: Vec::new(),
                auto_issue_reserved_spares: false,
                labor_entries: Vec::new(),
                root_cause,
                overhead_account: None,
                inventory_account: None,
                labor_account: None,
            },
        )
    }

    /// Cancels an open maintenance order (`pm.order_cancelled`, plus `pm.breakdown_resolved` for
    /// breakdown orders) and restores equipment availability when no other breakdown or in-progress
    /// PM remains active.
    pub fn cancel_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order_id: &MaintenanceOrderId,
        cancel_date: NaiveDate,
        reason: impl Into<String>,
    ) -> ErpResult<MaintenanceOrderOutcome> {
        let reason = reason.into();
        if reason.trim().is_empty() {
            return Err(ErpError::Validation(
                "cancellation reason must not be empty".into(),
            ));
        }

        self.with_occ_retry(store, |reg| {
            let order = reg.orders.get(order_id).ok_or_else(|| {
                ErpError::NotFound(format!("maintenance order '{order_id}' not found"))
            })?;
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &order.company,
                Some(&order.plant),
            )?;
            if !order.status.is_open() {
                return Err(ErpError::Validation(format!(
                    "cannot cancel maintenance order '{order_id}' in state {:?}",
                    order.status
                )));
            }

            let company = order.company.clone();
            let eq_id = order.equipment_id.clone();
            let is_breakdown = order.kind == MaintenanceOrderKind::Breakdown;
            let wc_id = order.work_center_id.clone();
            let ev = reg.build_event(
                &company,
                actor,
                "pm.order_cancelled",
                serde_json::to_value(OrderCancelledPayload {
                    order_id: order_id.clone(),
                    cancel_date,
                    reason: reason.clone(),
                })?,
                None,
            );
            let mut batch = vec![ev];
            if is_breakdown {
                batch.push(reg.build_event(
                    &company,
                    actor,
                    "pm.breakdown_resolved",
                    serde_json::to_value(BreakdownResolvedPayload {
                        order_id: order_id.clone(),
                        equipment_id: eq_id.clone(),
                        work_center_id: wc_id,
                        resolved_date: cancel_date,
                        actual_downtime_minutes: 0,
                        root_cause: None,
                        resolution: format!("Cancelled: {reason}"),
                    })?,
                    None,
                ));
            }
            let appended = reg.append_plant_events_expected(store, &batch)?;

            Ok(MaintenanceOrderOutcome {
                order: reg.orders[order_id].clone(),
                equipment: reg.equipment[&eq_id].clone(),
                journal_entry: None,
                events: appended,
            })
        })
    }

    // ------------------------------------------------------------------------
    // APS Outage Bridge & Finite-Capacity Impact Simulation
    // ------------------------------------------------------------------------

    /// Exports all active `Breakdown` and scheduled/active `Preventive` & `Calibration`
    /// downtime windows overlapping `[horizon_from, horizon_to]` as [`WorkCenterOutage`]s
    /// consumable directly by `bomcad-mrp` APS.
    pub fn export_aps_outages(
        &self,
        horizon_from: NaiveDate,
        horizon_to: NaiveDate,
    ) -> Vec<WorkCenterOutage> {
        self.export_aps_outages_internal(None, horizon_from, horizon_to)
    }

    /// Variant of [`export_aps_outages`] that also computes exact work-center-calibrated
    /// `reduced_capacity_minutes` using the supplied `WorkCenter` definitions.
    pub fn export_aps_outages_for_work_centers(
        &self,
        work_centers: &[WorkCenter],
        horizon_from: NaiveDate,
        horizon_to: NaiveDate,
    ) -> Vec<WorkCenterOutage> {
        let map: BTreeMap<WorkCenterId, &WorkCenter> =
            work_centers.iter().map(|wc| (wc.id.clone(), wc)).collect();
        self.export_aps_outages_internal(Some(&map), horizon_from, horizon_to)
    }

    /// Exports all active outages for `company` (optional filter) as of `as_of`:
    /// - Every unresolved `Breakdown` remains active until `pm.breakdown_resolved` / completion
    ///   (extending `end_date` to `as_of` if repair has overrun `estimated_repair_end`).
    /// - Open `Preventive` / `Calibration` orders remain active while `scheduled_end >= as_of`.
    pub fn active_outages_as_of(
        &self,
        company: Option<&CompanyCode>,
        as_of: NaiveDate,
        work_centers: Option<&[WorkCenter]>,
    ) -> Vec<WorkCenterOutage> {
        let wc_map: Option<BTreeMap<WorkCenterId, &WorkCenter>> = work_centers.map(|wcs| {
            wcs.iter().map(|wc| (wc.id.clone(), wc)).collect()
        });
        let mut outages = Vec::new();
        for order in self.orders.values() {
            if let Some(co) = company
                && &order.company != co
            {
                continue;
            }
            if !order.status.is_open() {
                continue;
            }
            let (start, end) = match order.kind {
                MaintenanceOrderKind::Breakdown => {
                    let end = if order.scheduled_start <= as_of {
                        order.scheduled_end.max(as_of)
                    } else {
                        order.scheduled_end
                    };
                    (order.scheduled_start, end)
                }
                MaintenanceOrderKind::Preventive | MaintenanceOrderKind::Calibration => {
                    if order.scheduled_end < as_of {
                        continue;
                    }
                    (order.scheduled_start, order.scheduled_end)
                }
            };
            let share = self
                .equipment
                .get(&order.equipment_id)
                .map(|e| e.work_center_capacity_share)
                .unwrap_or(Decimal::ONE);
            let nominal_cap = wc_map
                .as_ref()
                .and_then(|m| m.get(&order.work_center_id))
                .map(|wc| wc.daily_capacity_minutes)
                .unwrap_or(DEFAULT_SHIFT_MINUTES);
            let machine_cap = machine_daily_capacity(nominal_cap, share);
            let reduced_capacity_minutes = match order.kind {
                MaintenanceOrderKind::Breakdown => nominal_cap.saturating_sub(machine_cap),
                MaintenanceOrderKind::Preventive | MaintenanceOrderKind::Calibration => {
                    let lost_day1 = order.estimated_downtime_minutes.min(machine_cap);
                    nominal_cap.saturating_sub(lost_day1)
                }
            };
            let reason = match &order.failure_mode {
                Some(fm) => format!("Breakdown ({}): {}", fm, order.description),
                None => format!("{:?}: {}", order.kind, order.description),
            };
            outages.push(WorkCenterOutage {
                order_id: order.order_id.clone(),
                equipment_id: order.equipment_id.clone(),
                work_center_id: order.work_center_id.clone(),
                kind: order.kind,
                start_date: start,
                end_date: end,
                downtime_minutes: order.estimated_downtime_minutes,
                capacity_share: share,
                reduced_capacity_minutes,
                reason,
            });
        }
        outages.sort_by(|a, b| {
            a.work_center_id
                .cmp(&b.work_center_id)
                .then_with(|| a.start_date.cmp(&b.start_date))
                .then_with(|| a.order_id.cmp(&b.order_id))
        });
        outages
    }

    fn export_aps_outages_internal(
        &self,
        wc_map: Option<&BTreeMap<WorkCenterId, &WorkCenter>>,
        horizon_from: NaiveDate,
        horizon_to: NaiveDate,
    ) -> Vec<WorkCenterOutage> {
        if horizon_from > horizon_to {
            return Vec::new();
        }
        let mut outages = Vec::new();
        for order in self.orders.values() {
            if !order.status.is_open() {
                continue;
            }
            let start = order.scheduled_start.max(horizon_from);
            let end = order.scheduled_end.min(horizon_to);
            if start > end {
                continue;
            }
            let share = self
                .equipment
                .get(&order.equipment_id)
                .map(|e| e.work_center_capacity_share)
                .unwrap_or(Decimal::ONE);
            let nominal_cap = wc_map
                .and_then(|m| m.get(&order.work_center_id))
                .map(|wc| wc.daily_capacity_minutes)
                .unwrap_or(DEFAULT_SHIFT_MINUTES);
            let machine_cap = machine_daily_capacity(nominal_cap, share);

            let reduced_capacity_minutes = match order.kind {
                MaintenanceOrderKind::Breakdown => nominal_cap.saturating_sub(machine_cap),
                MaintenanceOrderKind::Preventive | MaintenanceOrderKind::Calibration => {
                    let lost_day1 = order.estimated_downtime_minutes.min(machine_cap);
                    nominal_cap.saturating_sub(lost_day1)
                }
            };

            let reason = match &order.failure_mode {
                Some(fm) => format!("Breakdown ({}): {}", fm, order.description),
                None => format!("{:?}: {}", order.kind, order.description),
            };

            outages.push(WorkCenterOutage {
                order_id: order.order_id.clone(),
                equipment_id: order.equipment_id.clone(),
                work_center_id: order.work_center_id.clone(),
                kind: order.kind,
                start_date: start,
                end_date: end,
                downtime_minutes: order.estimated_downtime_minutes,
                capacity_share: share,
                reduced_capacity_minutes,
                reason,
            });
        }
        outages
    }

    /// Exports active breakdown & scheduled PM outages across `[horizon_from, horizon_to]` and
    /// calls REAL `bomcad_mrp::schedule_finite_capacity` to compute exact delayed production
    /// orders and revised finite-capacity CTP dates.
    pub fn simulate_breakdown_ctp_impact(
        &self,
        planning_date: NaiveDate,
        baseline_aps_config: &ApsConfig,
        planned_orders: &[PlannedOrder],
        pegging_links: &[PeggingLink],
        horizon_from: NaiveDate,
        horizon_to: NaiveDate,
    ) -> ErpResult<BreakdownCtpImpact> {
        let outages = self.export_aps_outages_for_work_centers(
            &baseline_aps_config.work_centers,
            horizon_from,
            horizon_to,
        );
        run_breakdown_simulation(
            planning_date,
            baseline_aps_config,
            planned_orders,
            pegging_links,
            &outages,
        )
    }

    // ------------------------------------------------------------------------
    // Internal Helpers & Deterministic Event Fold
    // ------------------------------------------------------------------------

    fn next_timestamp(&mut self) -> DateTime<Utc> {
        let now = Utc::now();
        let ts = match self.last_event_ts {
            Some(prev) if now <= prev => prev + Duration::microseconds(1),
            _ => now,
        };
        self.last_event_ts = Some(ts);
        ts
    }

    fn build_event(
        &mut self,
        company: &CompanyCode,
        actor: &Actor,
        event_type: &str,
        payload: serde_json::Value,
        causation_id: Option<EventId>,
    ) -> EventEnvelope {
        let ts = self.next_timestamp();
        let stream_id = self.plant_stream_id();
        let mut ev = EventEnvelope::new(
            company.clone(),
            Some(self.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            PM_AGGREGATE_TYPE,
            stream_id,
            event_type,
            payload,
        )
        .with_occurred_at(ts);
        ev.recorded_at = ts;
        ev.causation_id = causation_id;
        ev
    }

    fn has_open_order_for_plan(&self, plan_id: &PmPlanId) -> bool {
        self.orders
            .values()
            .any(|o| o.source_plan_id.as_ref() == Some(plan_id) && o.status.is_open())
    }

    fn allocate_next_order_id(
        &self,
        prefix: &str,
        next_ord_seq: &mut u64,
        batch_allocated: &mut BTreeSet<MaintenanceOrderId>,
    ) -> MaintenanceOrderId {
        loop {
            *next_ord_seq += 1;
            let candidate_id = MaintenanceOrderId::new(format!("MO-{prefix}-{:04}", *next_ord_seq));
            if !self.orders.contains_key(&candidate_id)
                && batch_allocated.insert(candidate_id.clone())
            {
                return candidate_id;
            }
        }
    }

    fn build_pm_order_from_plan(
        &self,
        order_id: MaintenanceOrderId,
        eq: &Equipment,
        plan: &PmPlan,
        eval: &PmDueEvaluation,
        actor: &Actor,
        created_on: NaiveDate,
    ) -> MaintenanceOrder {
        let scheduled_start = eval.recommended_start_date;
        let span_days = plan
            .estimated_downtime_minutes
            .div_ceil(DEFAULT_SHIFT_MINUTES)
            .max(1);
        let scheduled_end = scheduled_start
            .checked_add_signed(Duration::days(i64::from(span_days) - 1))
            .unwrap_or(NaiveDate::MAX);

        let spare_reservations: Vec<SparePartReservation> = plan
            .required_spares
            .iter()
            .map(|(part_id, qty)| {
                let unit_cost = self
                    .spare_unit_costs
                    .get(part_id)
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                SparePartReservation::new(
                    part_id.clone(),
                    *qty,
                    unit_cost,
                    self.default_spares_location.clone(),
                )
            })
            .collect();

        MaintenanceOrder {
            order_id,
            company: eq.company.clone(),
            plant: eq.plant.clone(),
            equipment_id: eq.equipment_id.clone(),
            work_center_id: eq.work_center_id.clone(),
            kind: plan.order_kind,
            status: MaintenanceOrderStatus::Scheduled,
            description: format!("{} ({})", plan.name, plan.plan_id),
            source_plan_id: Some(plan.plan_id.clone()),
            trigger_reasons: eval.reasons.clone(),
            technician_cost_center: plan.technician_cost_center.clone(),
            currency: self.default_currency,
            checklist: plan.checklist_tasks.clone(),
            estimated_downtime_minutes: plan.estimated_downtime_minutes,
            scheduled_start,
            scheduled_end,
            actual_start: None,
            actual_end: None,
            actual_downtime_minutes: 0,
            spare_reservations,
            issued_spares: Vec::new(),
            labor_entries: Vec::new(),
            total_parts_cost: Decimal::ZERO,
            total_labor_cost: Decimal::ZERO,
            total_maintenance_cost: Decimal::ZERO,
            failure_mode: None,
            root_cause: None,
            posted_journal_ids: Vec::new(),
            created_by: actor.id.clone(),
            created_on,
        }
    }

    fn resolve_spare_issues(
        &self,
        order: &MaintenanceOrder,
        issue_date: NaiveDate,
        inputs: &[SparePartIssueInput],
    ) -> ErpResult<Vec<IssuedSpareRecord>> {
        let mut records = Vec::with_capacity(inputs.len());
        for line in inputs {
            if line.qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "spare issue qty for '{}' must be positive, got {}",
                    line.part_id, line.qty
                )));
            }
            let existing_res = order
                .spare_reservations
                .iter()
                .find(|r| r.part_id == line.part_id);
            let unit_cost = line
                .unit_cost
                .or_else(|| existing_res.map(|r| r.unit_cost))
                .or_else(|| self.spare_unit_costs.get(&line.part_id).copied())
                .unwrap_or(Decimal::ZERO);
            if unit_cost < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "spare unit_cost for '{}' cannot be negative",
                    line.part_id
                )));
            }
            let storage_location = line
                .storage_location
                .clone()
                .or_else(|| existing_res.map(|r| r.storage_location.clone()))
                .unwrap_or_else(|| self.default_spares_location.clone());
            let raw_line_cost = line.qty.checked_mul(unit_cost).ok_or_else(|| {
                ErpError::Validation(format!(
                    "spare line cost decimal overflow for '{}' ({} * {})",
                    line.part_id, line.qty, unit_cost
                ))
            })?;
            let line_cost = round_money(raw_line_cost, order.currency);
            records.push(IssuedSpareRecord {
                part_id: line.part_id.clone(),
                qty: line.qty,
                unit_cost,
                line_cost,
                storage_location,
                issued_on: issue_date,
            });
        }
        Ok(records)
    }

    fn recompute_equipment_status(&mut self, equipment_id: &EquipmentId) {
        let Some(eq) = self.equipment.get(equipment_id) else {
            return;
        };
        if eq.status == EquipmentStatus::Decommissioned {
            return;
        }
        let has_active_breakdown = self.orders.values().any(|o| {
            &o.equipment_id == equipment_id
                && o.kind == MaintenanceOrderKind::Breakdown
                && o.status.is_open()
        });
        let has_in_progress_pm = self.orders.values().any(|o| {
            &o.equipment_id == equipment_id
                && matches!(
                    o.kind,
                    MaintenanceOrderKind::Preventive | MaintenanceOrderKind::Calibration
                )
                && o.status == MaintenanceOrderStatus::InProgress
        });

        let next_status = if has_active_breakdown {
            EquipmentStatus::BreakdownDown
        } else if has_in_progress_pm {
            EquipmentStatus::ScheduledPm
        } else {
            EquipmentStatus::Operational
        };

        if let Some(eq_mut) = self.equipment.get_mut(equipment_id) {
            eq_mut.status = next_status;
        }
    }

    /// Pure deterministic state transition fold shared by both live writes and `replay`.
    fn apply_event(&mut self, ev: &EventEnvelope) -> ErpResult<()> {
        match ev.event_type.as_str() {
            "pm.equipment_registered" => {
                let p: EquipmentRegisteredPayload = serde_json::from_value(ev.payload.clone())?;
                if p.equipment.company != ev.company || p.equipment.plant != self.plant {
                    return Err(ErpError::Validation(format!(
                        "pm.equipment_registered tenant {}/{} does not match event {}/{}",
                        p.equipment.company, p.equipment.plant, ev.company, self.plant
                    )));
                }
                if let Some(existing) = self.equipment.get(&p.equipment.equipment_id)
                    && existing.company != p.equipment.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant overwrite rejected for equipment '{}' (owned by '{}', event by '{}')",
                        p.equipment.equipment_id, existing.company, p.equipment.company
                    )));
                }
                self.equipment
                    .insert(p.equipment.equipment_id.clone(), p.equipment);
            }
            "pm.equipment_decommissioned" => {
                let p: EquipmentDecommissionedPayload =
                    serde_json::from_value(ev.payload.clone())?;
                if let Some(eq) = self.equipment.get_mut(&p.equipment_id) {
                    if eq.company != ev.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.equipment_decommissioned rejected for '{}' (owned by '{}', event by '{}')",
                            p.equipment_id, eq.company, ev.company
                        )));
                    }
                    eq.status = EquipmentStatus::Decommissioned;
                }
            }
            "pm.meter_recorded" => {
                let mut p: MeterRecordedPayload = serde_json::from_value(ev.payload.clone())?;
                if p.reading.delta_hours < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "negative delta_hours ({}) rejected on pm.meter_recorded for '{}'",
                        p.reading.delta_hours, p.reading.equipment_id
                    )));
                }
                self.reading_seq += 1;
                if let Some(eq) = self.equipment.get_mut(&p.reading.equipment_id) {
                    if eq.company != ev.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.meter_recorded rejected for '{}' (owned by '{}', event by '{}')",
                            eq.equipment_id, eq.company, ev.company
                        )));
                    }
                    eq.runtime_hours = eq
                        .runtime_hours
                        .checked_add(p.reading.delta_hours)
                        .ok_or_else(|| {
                            ErpError::Validation(format!(
                                "runtime_hours overflow on equipment '{}'",
                                eq.equipment_id
                            ))
                        })?;
                    eq.cycle_count = eq.cycle_count.saturating_add(p.reading.delta_cycles);
                    eq.last_meter_date = Some(match eq.last_meter_date {
                        Some(prev) if prev > p.reading.reading_date => prev,
                        _ => p.reading.reading_date,
                    });
                    p.reading.cumulative_hours = eq.runtime_hours;
                    p.reading.cumulative_cycles = eq.cycle_count;
                }
                self.meter_readings
                    .entry(p.reading.equipment_id.clone())
                    .or_default()
                    .push(p.reading);
            }
            "pm.plan_registered" => {
                let p: PlanRegisteredPayload = serde_json::from_value(ev.payload.clone())?;
                if let Some(eq) = self.equipment.get(&p.plan.equipment_id)
                    && eq.company != ev.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant pm.plan_registered rejected for plan '{}' on equipment '{}' (owned by '{}', event by '{}')",
                        p.plan.plan_id, eq.equipment_id, eq.company, ev.company
                    )));
                }
                self.plans.insert(p.plan.plan_id.clone(), p.plan);
            }
            "pm.plan_updated" => {
                let p: PlanUpdatedPayload = serde_json::from_value(ev.payload.clone())?;
                if let Some(old_plan) = self.plans.get(&p.plan.plan_id)
                    && let Some(old_eq) = self.equipment.get(&old_plan.equipment_id)
                    && old_eq.company != ev.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant pm.plan_updated rejected for plan '{}' (owned by '{}', event by '{}')",
                        p.plan.plan_id, old_eq.company, ev.company
                    )));
                }
                if let Some(eq) = self.equipment.get(&p.plan.equipment_id)
                    && eq.company != ev.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant pm.plan_updated target equipment '{}' (owned by '{}', event by '{}')",
                        eq.equipment_id, eq.company, ev.company
                    )));
                }
                self.plans.insert(p.plan.plan_id.clone(), p.plan);
            }
            "pm.order_created" => {
                let p: OrderCreatedPayload = serde_json::from_value(ev.payload.clone())?;
                if p.order.company != ev.company || p.order.plant != self.plant {
                    return Err(ErpError::Validation(format!(
                        "pm.order_created tenant {}/{} does not match event {}/{}",
                        p.order.company, p.order.plant, ev.company, self.plant
                    )));
                }
                if let Some(eq) = self.equipment.get(&p.order.equipment_id)
                    && eq.company != ev.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant pm.order_created for equipment '{}' (owned by '{}', event by '{}')",
                        eq.equipment_id, eq.company, ev.company
                    )));
                }
                if let Some(existing) = self.orders.get(&p.order.order_id)
                    && existing.company != ev.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant overwrite rejected for maintenance order '{}' (owned by '{}', event by '{}')",
                        p.order.order_id, existing.company, ev.company
                    )));
                }
                self.order_seq += 1;
                let eq_id = p.order.equipment_id.clone();
                if !self.orders.contains_key(&p.order.order_id) {
                    self.orders.insert(p.order.order_id.clone(), p.order);
                }
                self.recompute_equipment_status(&eq_id);
            }
            "pm.breakdown_reported" => {
                let p: BreakdownReportedPayload = serde_json::from_value(ev.payload.clone())?;
                if p.order.company != ev.company || p.order.plant != self.plant {
                    return Err(ErpError::Validation(format!(
                        "pm.breakdown_reported tenant {}/{} does not match event {}/{}",
                        p.order.company, p.order.plant, ev.company, self.plant
                    )));
                }
                if let Some(eq) = self.equipment.get(&p.order.equipment_id)
                    && eq.company != ev.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant pm.breakdown_reported for equipment '{}' (owned by '{}', event by '{}')",
                        eq.equipment_id, eq.company, ev.company
                    )));
                }
                if let Some(existing) = self.orders.get(&p.order.order_id)
                    && existing.company != ev.company
                {
                    return Err(ErpError::Validation(format!(
                        "cross-tenant overwrite rejected for maintenance order '{}' (owned by '{}', event by '{}')",
                        p.order.order_id, existing.company, ev.company
                    )));
                }
                self.order_seq += 1;
                let eq_id = p.order.equipment_id.clone();
                if !self.orders.contains_key(&p.order.order_id) {
                    self.orders.insert(p.order.order_id.clone(), p.order);
                }
                self.recompute_equipment_status(&eq_id);
            }
            "pm.order_started" => {
                let p: OrderStartedPayload = serde_json::from_value(ev.payload.clone())?;
                let eq_id = if let Some(o) = self.orders.get_mut(&p.order_id) {
                    if ev.company != o.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.order_started rejected for '{}' (owned by '{}', event by '{}')",
                            o.order_id, o.company, ev.company
                        )));
                    }
                    if o.status.is_terminal() {
                        return Err(ErpError::Validation(format!(
                            "cannot apply pm.order_started to terminal maintenance order '{}' ({:?})",
                            o.order_id, o.status
                        )));
                    }
                    o.status = MaintenanceOrderStatus::InProgress;
                    if o.actual_start.is_none() {
                        o.actual_start = Some(p.start_date);
                    }
                    Some(o.equipment_id.clone())
                } else {
                    None
                };
                if let Some(id) = eq_id {
                    self.recompute_equipment_status(&id);
                }
            }
            "pm.order_waiting_parts" => {
                let p: OrderWaitingPartsPayload = serde_json::from_value(ev.payload.clone())?;
                for res in &p.additional_spares {
                    if res.reserved_qty <= Decimal::ZERO
                        || res.unit_cost < Decimal::ZERO
                        || res.issued_qty != Decimal::ZERO
                    {
                        return Err(ErpError::Validation(format!(
                            "invalid spare reservation for '{}' on pm.order_waiting_parts",
                            res.part_id
                        )));
                    }
                }
                let eq_id = if let Some(o) = self.orders.get_mut(&p.order_id) {
                    if ev.company != o.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.order_waiting_parts rejected for '{}' (owned by '{}', event by '{}')",
                            o.order_id, o.company, ev.company
                        )));
                    }
                    if o.status.is_terminal() {
                        return Err(ErpError::Validation(format!(
                            "cannot apply pm.order_waiting_parts to terminal maintenance order '{}' ({:?})",
                            o.order_id, o.status
                        )));
                    }
                    apply_additional_spares_to_order(o, &p.additional_spares)?;
                    o.status = MaintenanceOrderStatus::WaitingParts;
                    Some(o.equipment_id.clone())
                } else {
                    None
                };
                if let Some(id) = eq_id {
                    self.recompute_equipment_status(&id);
                }
            }
            "pm.spares_issued" => {
                let p: SparesIssuedPayload = serde_json::from_value(ev.payload.clone())?;
                if let Some(o) = self.orders.get_mut(&p.order_id) {
                    if ev.company != o.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.spares_issued rejected for '{}' (owned by '{}', event by '{}')",
                            o.order_id, o.company, ev.company
                        )));
                    }
                    if o.status.is_terminal() {
                        return Err(ErpError::Validation(format!(
                            "cannot apply pm.spares_issued to terminal maintenance order '{}' ({:?})",
                            o.order_id, o.status
                        )));
                    }
                    apply_spare_issues_to_order(o, &p.lines)?;
                    o.recompute_costs()?;
                }
            }
            "pm.labor_booked" => {
                let p: LaborBookedPayload = serde_json::from_value(ev.payload.clone())?;
                if let Some(o) = self.orders.get_mut(&p.order_id) {
                    if ev.company != o.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.labor_booked rejected for '{}' (owned by '{}', event by '{}')",
                            o.order_id, o.company, ev.company
                        )));
                    }
                    if o.status.is_terminal() {
                        return Err(ErpError::Validation(format!(
                            "cannot apply pm.labor_booked to terminal maintenance order '{}' ({:?})",
                            o.order_id, o.status
                        )));
                    }
                    o.labor_entries.push(p.entry);
                    o.checked_total_labor_hours()?;
                    o.recompute_costs()?;
                }
            }
            "pm.order_completed" => {
                let p: OrderCompletedPayload = serde_json::from_value(ev.payload.clone())?;
                let eq_id = if let Some(o) = self.orders.get_mut(&p.order_id) {
                    if ev.company != o.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.order_completed rejected for '{}' (owned by '{}', event by '{}')",
                            o.order_id, o.company, ev.company
                        )));
                    }
                    if o.status.is_terminal() {
                        return Err(ErpError::Validation(format!(
                            "cannot apply pm.order_completed to terminal maintenance order '{}' ({:?})",
                            o.order_id, o.status
                        )));
                    }
                    if o.actual_start.is_none() {
                        o.actual_start = Some(o.scheduled_start);
                    }
                    o.actual_end = Some(p.completion_date);
                    o.actual_downtime_minutes = p.actual_downtime_minutes;
                    o.status = MaintenanceOrderStatus::Completed;
                    if let Some(rc) = p.root_cause {
                        o.root_cause = Some(rc);
                    }
                    for (step, note) in p.completed_checklist_steps {
                        if let Some(task) = o.checklist.iter_mut().find(|t| t.step == step) {
                            task.completed = true;
                            if note.is_some() {
                                task.measurement_note = note;
                            }
                        }
                    }
                    apply_spare_issues_to_order(o, &p.final_spare_issues)?;
                    o.labor_entries.extend(p.final_labor_entries);
                    o.checked_total_labor_hours()?;
                    o.recompute_costs()?;
                    if let Some(je) = &p.journal_entry {
                        o.posted_journal_ids.push(je.id.clone());
                    }
                    Some(o.equipment_id.clone())
                } else {
                    None
                };

                if let Some(je) = p.journal_entry {
                    self.journal_seq += 1;
                    self.journals.insert(je.id.clone(), je);
                }

                if let Some(upd) = p.plan_baseline_update
                    && let Some(plan) = self.plans.get(&upd.plan_id)
                    && let Some(eq) = self.equipment.get(&plan.equipment_id)
                {
                    if eq.company != ev.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant plan baseline update rejected for plan '{}' (owned by '{}', event by '{}')",
                            upd.plan_id, eq.company, ev.company
                        )));
                    }
                    if let Some(plan_mut) = self.plans.get_mut(&upd.plan_id) {
                        plan_mut.last_completed_date = upd.completed_date;
                        plan_mut.last_completed_hours = upd.completed_hours;
                        plan_mut.last_completed_cycles = upd.completed_cycles;
                    }
                }

                if let Some(id) = eq_id {
                    self.recompute_equipment_status(&id);
                }
            }
            "pm.breakdown_resolved" => {
                let p: BreakdownResolvedPayload = serde_json::from_value(ev.payload.clone())?;
                let eq_id = if let Some(o) = self.orders.get_mut(&p.order_id) {
                    if ev.company != o.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.breakdown_resolved rejected for '{}' (owned by '{}', event by '{}')",
                            o.order_id, o.company, ev.company
                        )));
                    }
                    if !o.status.is_terminal() {
                        if o.actual_start.is_none() {
                            o.actual_start = Some(o.scheduled_start);
                        }
                        o.actual_end = Some(p.resolved_date);
                        o.actual_downtime_minutes = p.actual_downtime_minutes;
                        o.status = MaintenanceOrderStatus::Completed;
                        if let Some(rc) = p.root_cause {
                            o.root_cause = Some(rc);
                        }
                        Some(o.equipment_id.clone())
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(id) = eq_id {
                    self.recompute_equipment_status(&id);
                }
            }
            "pm.order_cancelled" => {
                let p: OrderCancelledPayload = serde_json::from_value(ev.payload.clone())?;
                let eq_id = if let Some(o) = self.orders.get_mut(&p.order_id) {
                    if ev.company != o.company {
                        return Err(ErpError::Validation(format!(
                            "cross-tenant pm.order_cancelled rejected for '{}' (owned by '{}', event by '{}')",
                            o.order_id, o.company, ev.company
                        )));
                    }
                    if o.status.is_terminal() {
                        return Err(ErpError::Validation(format!(
                            "cannot apply pm.order_cancelled to terminal maintenance order '{}' ({:?})",
                            o.order_id, o.status
                        )));
                    }
                    o.status = MaintenanceOrderStatus::Cancelled;
                    Some(o.equipment_id.clone())
                } else {
                    None
                };
                if let Some(id) = eq_id {
                    self.recompute_equipment_status(&id);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn apply_additional_spares_to_order(
    order: &mut MaintenanceOrder,
    additional_spares: &[SparePartReservation],
) -> ErpResult<()> {
    for res in additional_spares {
        if let Some(existing) = order
            .spare_reservations
            .iter_mut()
            .find(|r| r.part_id == res.part_id)
        {
            existing.reserved_qty =
                existing.reserved_qty.checked_add(res.reserved_qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "reserved_qty decimal overflow for spare '{}' on maintenance order '{}'",
                        res.part_id, order.order_id
                    ))
                })?;
            if res.unit_cost > Decimal::ZERO {
                existing.unit_cost = res.unit_cost;
            }
        } else {
            order.spare_reservations.push(res.clone());
        }
    }
    Ok(())
}

fn apply_spare_issues_to_order(
    order: &mut MaintenanceOrder,
    lines: &[IssuedSpareRecord],
) -> ErpResult<()> {
    for rec in lines {
        if let Some(res) = order
            .spare_reservations
            .iter_mut()
            .find(|r| r.part_id == rec.part_id)
        {
            res.issued_qty = res.issued_qty.checked_add(rec.qty).ok_or_else(|| {
                ErpError::Validation(format!(
                    "issued_qty decimal overflow for spare '{}' on maintenance order '{}'",
                    rec.part_id, order.order_id
                ))
            })?;
        }
        order.issued_spares.push(rec.clone());
    }
    Ok(())
}

/// Reads all persistent `pm.*` events (`pm.breakdown_reported`, `pm.breakdown_resolved`,
/// `pm.order_created`, `pm.order_completed`, `pm.order_cancelled`, etc.) for `company` directly
/// from `store` across all plants and server reloads, returning every live [`WorkCenterOutage`]
/// active as of `as_of` for `MD04` and finite-capacity `APS`.
pub fn active_work_center_outages(
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
) -> ErpResult<Vec<WorkCenterOutage>> {
    active_work_center_outages_for_work_centers(store, company, as_of, None)
}

/// Work-center-calibrated variant of [`active_work_center_outages`] that resolves exact
/// `reduced_capacity_minutes` against `work_centers` when provided.
pub fn active_work_center_outages_for_work_centers(
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    work_centers: Option<&[WorkCenter]>,
) -> ErpResult<Vec<WorkCenterOutage>> {
    let events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(PM_AGGREGATE_TYPE.into()),
        ..Default::default()
    })?;

    let mut by_plant: BTreeMap<PlantId, Vec<&EventEnvelope>> = BTreeMap::new();
    for ev in &events {
        if &ev.company != company {
            continue;
        }
        let Some(plant) = ev.plant.clone() else {
            continue;
        };
        by_plant.entry(plant).or_default().push(ev);
    }

    let mut outages = Vec::new();
    for (plant, plant_events) in by_plant {
        let mut reg = MaintenanceRegistry::new(plant, "pm-outage-query");
        for ev in plant_events {
            reg.apply_event(ev)?;
        }
        outages.extend(reg.active_outages_as_of(Some(company), as_of, work_centers));
    }

    outages.sort_by(|a, b| {
        a.work_center_id
            .cmp(&b.work_center_id)
            .then_with(|| a.start_date.cmp(&b.start_date))
            .then_with(|| a.order_id.cmp(&b.order_id))
    });
    Ok(outages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equipment::{EquipmentCategory, EquipmentCriticality};
    use crate::pm_plan::{ChecklistTask, PmTrigger};
    use bomcad_erp_core::{CostCenter, InMemoryEventStore, Role, SerialNo};

    fn scoped_planner(id: &str, company: &str, plant: &str) -> Actor {
        Actor {
            id: id.into(),
            display_name: id.into(),
            roles: vec![Role::Planner],
            allowed_companies: vec![CompanyCode::new(company)],
            allowed_plants: vec![PlantId::new(plant)],
        }
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn rt4_p1_05_auto_pm_order_ids_skip_collisions_and_update_pm_plan_checks_both_equipments() {
        let store = InMemoryEventStore::new();
        let plant = PlantId::new("SHARED-01");
        let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-test");
        let admin = Actor::system_admin("admin");
        let us_planner = scoped_planner("us-planner", "US01", "SHARED-01");
        let de_planner = scoped_planner("de-planner", "DE01", "SHARED-01");

        let eq_us = Equipment::new(
            "EQ-US-1",
            "US01",
            "SHARED-01",
            WorkCenterId::new("WC-US"),
            "US CNC Mill",
            EquipmentCategory::CncMill,
            SerialNo::new("SN-US-1"),
            "Haas",
            d(2026, 1, 1),
            EquipmentCriticality::Critical,
        );
        let eq_de = Equipment::new(
            "EQ-DE-1",
            "DE01",
            "SHARED-01",
            WorkCenterId::new("WC-DE"),
            "DE CNC Mill",
            EquipmentCategory::CncMill,
            SerialNo::new("SN-DE-1"),
            "DMG",
            d(2026, 1, 1),
            EquipmentCriticality::Standard,
        );
        reg.register_equipment(&store, &admin, eq_us).unwrap();
        reg.register_equipment(&store, &admin, eq_de).unwrap();

        // Pre-occupy MO-PM-0002 manually so naive order_seq + 1 would collide!
        reg.create_order(
            &store,
            &us_planner,
            CreateMaintenanceOrderInput {
                order_id: Some(MaintenanceOrderId::new("MO-PM-0002")),
                equipment_id: EquipmentId::new("EQ-US-1"),
                kind: MaintenanceOrderKind::Preventive,
                description: "Manual pre-occupied PM order".into(),
                technician_cost_center: CostCenter::new("CC-MAINT"),
                currency: Currency::USD,
                checklist: vec![ChecklistTask::new(1, "Inspect spindle", true)],
                estimated_downtime_minutes: 60,
                scheduled_start: d(2026, 2, 1),
                scheduled_end: d(2026, 2, 1),
                spare_reservations: Vec::new(),
                created_on: d(2026, 1, 15),
            },
        )
        .unwrap();

        // Register 2 PM plans that will BOTH fire on the same meter reading!
        let plan_a = PmPlan::new(
            "PM-US-A",
            "EQ-US-1",
            "100h Inspection A",
            PmTrigger::RuntimeHoursInterval(Decimal::from(100)),
            vec![ChecklistTask::new(1, "Check oil", false)],
            60,
            Vec::new(),
            "CC-MAINT",
            d(2026, 1, 1),
        );
        let plan_b = PmPlan::new(
            "PM-US-B",
            "EQ-US-1",
            "100h Inspection B",
            PmTrigger::RuntimeHoursInterval(Decimal::from(100)),
            vec![ChecklistTask::new(1, "Check coolant", false)],
            60,
            Vec::new(),
            "CC-MAINT",
            d(2026, 1, 1),
        );
        reg.register_pm_plan(&store, &us_planner, plan_a.clone())
            .unwrap();
        reg.register_pm_plan(&store, &us_planner, plan_b).unwrap();

        let meter_out = reg
            .record_meter_reading(
                &store,
                &us_planner,
                &EquipmentId::new("EQ-US-1"),
                Decimal::from(120),
                0,
                d(2026, 2, 10),
            )
            .expect("meter reading spawning 2 PM orders must skip existing MO-PM-0002");

        assert_eq!(meter_out.spawned_orders.len(), 2);
        let spawned_ids: BTreeSet<String> = meter_out
            .spawned_orders
            .iter()
            .map(|o| o.order_id.as_str().to_string())
            .collect();
        assert_eq!(spawned_ids.len(), 2, "spawned IDs must be unique: {spawned_ids:?}");
        assert!(
            !spawned_ids.contains("MO-PM-0002"),
            "must skip pre-existing MO-PM-0002: {spawned_ids:?}"
        );
        for oid in &spawned_ids {
            assert!(
                reg.order(&MaintenanceOrderId::new(oid)).is_some(),
                "spawned order {oid} must exist in live registry"
            );
        }

        // Replay must match live registry with all 3 orders intact.
        let replayed = MaintenanceRegistry::replay(&store, &plant).unwrap();
        assert_eq!(replayed.orders().len(), 3);

        // Dual RBAC on update_pm_plan:
        // 1) DE01 planner MUST be rejected trying to reassign US01's PM-US-A onto DE01's EQ-DE-1!
        let mut hijack_to_de = plan_a.clone();
        hijack_to_de.equipment_id = EquipmentId::new("EQ-DE-1");
        let err_de = reg.update_pm_plan(&store, &de_planner, hijack_to_de.clone());
        assert!(
            matches!(err_de, Err(ErpError::Unauthorized { .. })),
            "DE01 actor must be forbidden from hijacking US01 plan, got {err_de:?}"
        );
        // 2) US01 planner MUST be rejected trying to reassign US01's PM-US-A onto DE01's EQ-DE-1!
        let err_us = reg.update_pm_plan(&store, &us_planner, hijack_to_de);
        assert!(
            matches!(err_us, Err(ErpError::Unauthorized { .. })),
            "US01 actor must be forbidden from pointing plan at DE01 equipment, got {err_us:?}"
        );
        // 3) US01 planner updating US01's own plan on EQ-US-1 still succeeds.
        let mut legitimate = plan_a;
        legitimate.estimated_downtime_minutes = 90;
        let ok = reg.update_pm_plan(&store, &us_planner, legitimate).unwrap();
        assert_eq!(ok.plan.estimated_downtime_minutes, 90);
    }

    #[test]
    fn rt4_p2_p1_03_decimal_max_overflow_rejected_before_persist_and_replay_stays_healthy() {
        let store = InMemoryEventStore::new();
        let plant = PlantId::new("US-01");
        let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-ovf-test");
        let admin = Actor::system_admin("admin");

        let eq = Equipment::new(
            "EQ-OVF-1",
            "US01",
            "US-01",
            WorkCenterId::new("WC-OVF"),
            "CNC Mill",
            EquipmentCategory::CncMill,
            SerialNo::new("SN-OVF-1"),
            "Okuma",
            d(2026, 1, 1),
            EquipmentCriticality::Critical,
        );
        reg.register_equipment(&store, &admin, eq).unwrap();

        let order_id = MaintenanceOrderId::new("MO-OVF-1");
        reg.create_order(
            &store,
            &admin,
            CreateMaintenanceOrderInput {
                order_id: Some(order_id.clone()),
                equipment_id: EquipmentId::new("EQ-OVF-1"),
                kind: MaintenanceOrderKind::Preventive,
                description: "Decimal overflow guard test".into(),
                technician_cost_center: CostCenter::new("CC-MAINT"),
                currency: Currency::USD,
                scheduled_start: d(2026, 2, 1),
                scheduled_end: d(2026, 2, 2),
                estimated_downtime_minutes: 60,
                checklist: Vec::new(),
                spare_reservations: vec![SparePartReservation::new(
                    "SP-BEARING",
                    Decimal::MAX,
                    Decimal::ONE,
                    "SPARES",
                )],
                created_on: d(2026, 1, 20),
            },
        )
        .unwrap();

        let count_events = || {
            store
                .query(&EventFilter {
                    plant: Some(plant.clone()),
                    aggregate_type: Some(PM_AGGREGATE_TYPE.into()),
                    ..Default::default()
                })
                .unwrap()
                .len()
        };

        // 1. mark_waiting_parts adding +1 to reserved_qty = Decimal::MAX must fail BEFORE persist!
        let before_reserve = count_events();
        let err_res = reg.mark_waiting_parts(
            &store,
            &admin,
            &order_id,
            d(2026, 2, 1),
            "need 1 more bearing",
            vec![SparePartReservation::new(
                "SP-BEARING",
                Decimal::ONE,
                Decimal::ONE,
                "SPARES",
            )],
        );
        assert!(
            matches!(err_res, Err(ErpError::Validation(_))),
            "Decimal::MAX + 1 reserve must return Validation error, got {err_res:?}"
        );
        assert_eq!(
            count_events(),
            before_reserve,
            "overflowing reserve must not persist a poison event"
        );

        // 2. issue_spares with Decimal::MAX * 2 must fail BEFORE persist!
        let err_mul = reg.issue_spares(
            &store,
            &admin,
            &order_id,
            d(2026, 2, 1),
            vec![SparePartIssueInput {
                part_id: PartId::new("SP-BEARING"),
                qty: Decimal::MAX,
                unit_cost: Some(Decimal::from(2)),
                storage_location: None,
            }],
        );
        assert!(matches!(err_mul, Err(ErpError::Validation(_))));
        assert_eq!(count_events(), before_reserve);

        // 3. Issue Decimal::MAX * 1 (valid), then +1 must fail on cumulative issued_qty / parts_cost BEFORE persist!
        reg.issue_spares(
            &store,
            &admin,
            &order_id,
            d(2026, 2, 1),
            vec![SparePartIssueInput {
                part_id: PartId::new("SP-BEARING"),
                qty: Decimal::MAX,
                unit_cost: Some(Decimal::ONE),
                storage_location: None,
            }],
        )
        .unwrap();
        let after_max_issue = count_events();
        assert_eq!(after_max_issue, before_reserve + 1);

        let err_issue_add = reg.issue_spares(
            &store,
            &admin,
            &order_id,
            d(2026, 2, 1),
            vec![SparePartIssueInput {
                part_id: PartId::new("SP-BEARING"),
                qty: Decimal::ONE,
                unit_cost: Some(Decimal::ONE),
                storage_location: None,
            }],
        );
        assert!(
            matches!(err_issue_add, Err(ErpError::Validation(_))),
            "Decimal::MAX + 1 spare issue must return Validation error, got {err_issue_add:?}"
        );
        assert_eq!(
            count_events(),
            after_max_issue,
            "overflowing spare issue must not persist a poison event"
        );

        // 4. book_labor with Decimal::MAX * 2 (mul overflow) AND with 1 * 1 (total_parts + labor overflow) must fail BEFORE persist!
        let err_labor_mul = reg.book_labor(
            &store,
            &admin,
            &order_id,
            MaintenanceLaborInput {
                technician_id: "tech-1".into(),
                work_date: d(2026, 2, 1),
                hours: Decimal::MAX,
                hourly_rate: Decimal::from(2),
                notes: None,
            },
        );
        assert!(matches!(err_labor_mul, Err(ErpError::Validation(_))));
        assert_eq!(count_events(), after_max_issue);

        let err_labor_total = reg.book_labor(
            &store,
            &admin,
            &order_id,
            MaintenanceLaborInput {
                technician_id: "tech-1".into(),
                work_date: d(2026, 2, 1),
                hours: Decimal::ONE,
                hourly_rate: Decimal::ONE,
                notes: None,
            },
        );
        assert!(
            matches!(err_labor_total, Err(ErpError::Validation(_))),
            "parts(MAX) + labor(1) must fail BEFORE persist, got {err_labor_total:?}"
        );
        assert_eq!(
            count_events(),
            after_max_issue,
            "overflowing labor booking must not persist a poison event"
        );

        // 5. Cumulative labor hours Decimal::MAX + 1 (at rate 0) must also fail BEFORE persist!
        let order_id2 = MaintenanceOrderId::new("MO-OVF-2");
        reg.create_order(
            &store,
            &admin,
            CreateMaintenanceOrderInput {
                order_id: Some(order_id2.clone()),
                equipment_id: EquipmentId::new("EQ-OVF-1"),
                kind: MaintenanceOrderKind::Preventive,
                description: "Labor hours overflow guard".into(),
                technician_cost_center: CostCenter::new("CC-MAINT"),
                currency: Currency::USD,
                scheduled_start: d(2026, 2, 1),
                scheduled_end: d(2026, 2, 2),
                estimated_downtime_minutes: 60,
                checklist: Vec::new(),
                spare_reservations: Vec::new(),
                created_on: d(2026, 1, 20),
            },
        )
        .unwrap();
        reg.book_labor(
            &store,
            &admin,
            &order_id2,
            MaintenanceLaborInput {
                technician_id: "tech-1".into(),
                work_date: d(2026, 2, 1),
                hours: Decimal::MAX,
                hourly_rate: Decimal::ZERO,
                notes: None,
            },
        )
        .unwrap();
        let before_hrs_ovf = count_events();
        let err_hrs = reg.book_labor(
            &store,
            &admin,
            &order_id2,
            MaintenanceLaborInput {
                technician_id: "tech-1".into(),
                work_date: d(2026, 2, 1),
                hours: Decimal::ONE,
                hourly_rate: Decimal::ZERO,
                notes: None,
            },
        );
        assert!(matches!(err_hrs, Err(ErpError::Validation(_))));
        assert_eq!(count_events(), before_hrs_ovf);

        // 6. Full MaintenanceRegistry::replay MUST succeed cleanly (never bricked!).
        let replayed = MaintenanceRegistry::replay(&store, &plant)
            .expect("replay must succeed without bricking after rejected overflow attempts");
        assert_eq!(replayed.order(&order_id).unwrap().total_parts_cost, Decimal::MAX);
        assert_eq!(replayed.order(&order_id2).unwrap().total_labor_hours(), Decimal::MAX);
    }
}
