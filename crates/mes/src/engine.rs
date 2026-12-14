//! Unified event-sourced 3D Shop-Floor Manufacturing Execution System ([`MesEngine`]).
//!
//! Coordinates kiosk stations, priority dispatch queues, live labor/machine timers, real
//! `bomcad-fit` 3D step clearance overlays, barcode serial/lot genealogy, in-process QA
//! NCR/quarantine gates, MRB unlocks, frozen [`bomcad_field::AsBuiltComponent`] handoff,
//! and deterministic replay from any [`EventStore`] (including [`bomcad_erp_core::JsonlSqliteStore`]).

use std::collections::BTreeMap;
use std::sync::Mutex;

use bomcad_erp_core::{
    Actor, Checkpoint, CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventId,
    EventStore, LotId, PartId, PlantId, Qty, Revision, SerialNo,
};
use bomcad_field::AsBuiltComponent;
use bomcad_ops::{OpsEngine, Routing, RoutingId, WorkCenterId, WorkOrder, WorkOrderId, WorkOrderStatus};
use bomcad_quality::{Disposition, InspectionVerdict, NcrId, QualityEngine};
use bomcad_scene::Scene;
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::execution::{
    ClockAction, CompleteOperationInput, CompleteOperationWithWipOutcome, CompleteSetupInput,
    ExecutionKey, MAX_MACHINE_RATIO, OperationExecution, OperationExecutionOutcome,
    OperationExecutionStatus, PauseOperationInput, PauseSegment, ResumeOperationInput,
    StartOperationInput, StartRunInput, StartSetupInput, StartUnattendedSpindleInput,
    StepClearanceOverlay, TimerInterval, TimerPhase, compute_efficiency_pct,
    compute_step_3d_clearance_overlay, millis_to_minutes, require_mes_permission,
};
use crate::genealogy::{
    ChildLotOrSerial, ComponentScanMetadata, GenealogyBindOutcome, GenealogyBoundPayload,
    GenealogyLink, GenealogyRegistry,
};
use crate::in_process_qa::{
    MrbUnlockOutcome, OperationGate, QuarantineMovementIntent, StationMeasurementInput,
    StationQaOutcome, evaluate_mrb_disposition_gate, evaluate_station_measurement,
};
use crate::station::{
    DispatchQueue, MesStation, QueueItemStatus, StationId, StationQueueItem,
};

/// Input parameters for finalizing a serialized production unit and exporting its frozen
/// [`AsBuiltComponent`] tree for handoff to the As-Built Field Digital Twin (`bomcad-field`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteUnitHandoffInput {
    pub work_order_id: WorkOrderId,
    pub parent_serial: SerialNo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_lot_id: Option<LotId>,
    pub root_node_id: String,
    pub root_solid_names: Vec<String>,
    pub assembly_description: String,
    pub completed_at: DateTime<Utc>,
}

/// Frozen shop-floor build record & [`AsBuiltComponent`] birth certificate ready for
/// `bomcad_field::InstalledAsset::register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletedUnitHandoff {
    pub work_order_id: WorkOrderId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub parent_serial: SerialNo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_lot_id: Option<LotId>,
    pub part_id: PartId,
    pub revision: Revision,
    pub as_built_root: AsBuiltComponent,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_actual_machine_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_target_minutes: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub overall_efficiency_pct: Option<Decimal>,
    pub completed_steps: Vec<u32>,
    pub passed_inspection_ids: Vec<String>,
    pub resolved_ncr_ids: Vec<NcrId>,
    pub completed_at: DateTime<Utc>,
    pub completed_by: String,
}

/// Result returned by [`MesEngine::complete_unit_and_export_as_built`].
#[derive(Debug, Clone)]
pub struct CompletedUnitHandoffOutcome {
    pub handoff: CompletedUnitHandoff,
    pub events: Vec<EventEnvelope>,
}

// ============================================================================
// Event Payloads (`mes.*`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StationRegisteredPayload {
    station: MesStation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StationLoginPayload {
    station_id: StationId,
    operator_id: String,
    logged_in_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StationLogoutPayload {
    station_id: StationId,
    operator_id: String,
    logged_out_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkOrderRegisteredPayload {
    order: WorkOrder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    routing: Option<Routing>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkDispatchedPayload {
    station_id: StationId,
    item: StationQueueItem,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OperationStartedPayload {
    execution: OperationExecution,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SetupCompletedPayload {
    key: ExecutionKey,
    station_id: StationId,
    completed_at: DateTime<Utc>,
    setup_elapsed_secs: u64,
    #[serde(with = "rust_decimal::serde::str")]
    actual_setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    actual_machine_minutes: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PhaseTransitionPayload {
    key: ExecutionKey,
    station_id: StationId,
    operator_id: String,
    phase: TimerPhase,
    started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    setup_completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OperationPausedPayload {
    key: ExecutionKey,
    station_id: StationId,
    paused_at: DateTime<Utc>,
    reason: String,
    #[serde(with = "rust_decimal::serde::str")]
    actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    actual_machine_minutes: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OperationResumedPayload {
    key: ExecutionKey,
    station_id: StationId,
    operator_id: String,
    resumed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OperationCompletedPayload {
    execution: OperationExecution,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QaPassedPayload {
    key: ExecutionKey,
    station_id: StationId,
    inspection_record_id: String,
    gate: OperationGate,
    measured_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QaFailedNcrLockedPayload {
    key: ExecutionKey,
    station_id: StationId,
    inspection_record_id: String,
    ncr_id: NcrId,
    gate: OperationGate,
    quarantine_intent: QuarantineMovementIntent,
    measured_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_execution: Option<OperationExecution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pre_lock_status: Option<OperationExecutionStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StationOccupancyPayload {
    station_id: StationId,
    work_order_id: WorkOrderId,
    routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_serial: Option<SerialNo>,
}

fn plant_stream_id(company: &CompanyCode, plant: &PlantId) -> String {
    format!("mes_plant:{company}:{plant}")
}

/// Non-mutating staging wrapper around an [`EventStore`] used by
/// [`MesEngine::record_station_measurement`] so `qm.inspection_recorded` and `ncr.opened`
/// are captured without mutating the backing store and committed atomically in the same
/// `append_expected` batch as the `mes.*` QA gate/occupancy events.
struct StagingEventStore<'a> {
    backing: &'a dyn EventStore,
    staged: Mutex<Vec<EventEnvelope>>,
}

impl<'a> StagingEventStore<'a> {
    fn new(backing: &'a dyn EventStore) -> Self {
        Self {
            backing,
            staged: Mutex::new(Vec::new()),
        }
    }

    fn into_staged(self) -> ErpResult<Vec<EventEnvelope>> {
        self.staged
            .into_inner()
            .map_err(|e| ErpError::Storage(e.to_string()))
    }
}

impl EventStore for StagingEventStore<'_> {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        let mut g = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        g.extend(events.iter().cloned());
        Ok(events.to_vec())
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        let mut out = self.backing.query(filter)?;
        let g = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        for ev in g.iter() {
            if filter.matches(ev) {
                out.push(ev.clone());
            }
        }
        Ok(out)
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        if let Some(ev) = self.backing.get(id)? {
            return Ok(Some(ev));
        }
        let g = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        Ok(g.iter().find(|e| e.id == id).cloned())
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        self.backing.latest_seq()
    }

    fn save_checkpoint(&self, _cp: &Checkpoint) -> ErpResult<()> {
        Err(ErpError::Storage(
            "StagingEventStore does not support save_checkpoint".into(),
        ))
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.backing.latest_checkpoint(company)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MrbGateDecisionPayload {
    key: ExecutionKey,
    ncr_id: NcrId,
    disposition: Disposition,
    gate: OperationGate,
    unlocked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AsBuiltFrozenPayload {
    handoff: CompletedUnitHandoff,
}

/// Borrowed view over tenant-scoped frozen As-Built handoff records preserving `.iter()` / `.values()`
/// ergonomics for multi-tenant callers.
#[derive(Debug, Clone, Copy)]
pub struct FrozenAsBuiltView<'a> {
    entries: &'a BTreeMap<(CompanyCode, PlantId, SerialNo), CompletedUnitHandoff>,
}

impl<'a> FrozenAsBuiltView<'a> {
    pub fn iter(&self) -> impl Iterator<Item = (&'a SerialNo, &'a CompletedUnitHandoff)> {
        self.entries.iter().map(|((_, _, sn), h)| (sn, h))
    }

    pub fn values(&self) -> impl Iterator<Item = &'a CompletedUnitHandoff> {
        self.entries.values()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Shop-Floor 3D Manufacturing Execution System Engine.
#[derive(Debug, Default)]
pub struct MesEngine {
    pub writer_id: String,
    stations: BTreeMap<StationId, MesStation>,
    work_orders: BTreeMap<WorkOrderId, WorkOrder>,
    routings: BTreeMap<(CompanyCode, PlantId, RoutingId), Routing>,
    dispatch_queue: DispatchQueue,
    executions: BTreeMap<ExecutionKey, OperationExecution>,
    gates: BTreeMap<ExecutionKey, OperationGate>,
    gate_owners: BTreeMap<ExecutionKey, (CompanyCode, PlantId)>,
    pre_lock_statuses: BTreeMap<ExecutionKey, OperationExecutionStatus>,
    quarantine_intents: Vec<QuarantineMovementIntent>,
    genealogy: GenealogyRegistry,
    frozen_as_built: BTreeMap<(CompanyCode, PlantId, SerialNo), CompletedUnitHandoff>,
    ncr_seq: u64,
    last_event_ts: Option<DateTime<Utc>>,
    stream_versions: BTreeMap<String, u64>,
}

impl MesEngine {
    pub fn new(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            ..Self::default()
        }
    }

    /// Generates a strictly monotonic event timestamp so SQLite queries ordered by
    /// `(occurred_at, id, seq)` always replay events in exact causal order.
    fn next_event_ts(&mut self) -> DateTime<Utc> {
        let now = Utc::now();
        let ts = match self.last_event_ts {
            Some(prev) if now <= prev => prev + Duration::microseconds(1),
            _ => now,
        };
        self.last_event_ts = Some(ts);
        ts
    }

    #[allow(clippy::too_many_arguments)]
    fn make_envelope(
        &mut self,
        company: CompanyCode,
        plant: PlantId,
        actor_id: &str,
        aggregate_id: &str,
        event_type: &str,
        payload: serde_json::Value,
        git_commit: Option<String>,
    ) -> EventEnvelope {
        let ts = self.next_event_ts();
        let mut ev = EventEnvelope::new(
            company,
            Some(plant),
            actor_id,
            self.writer_id.clone(),
            "mes",
            aggregate_id,
            event_type,
            payload,
        )
        .with_occurred_at(ts);
        if let Some(sha) = git_commit {
            ev = ev.with_git_commit(sha);
        }
        ev
    }

    fn append_mes_expected(
        &mut self,
        store: &dyn EventStore,
        aggregate_id: &str,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let expected = self.stream_versions.get(aggregate_id).copied().unwrap_or(0);
        let appended = store.append_expected("mes", aggregate_id, expected, events)?;
        for ev in &appended {
            if ev.aggregate_type == "mes" {
                *self
                    .stream_versions
                    .entry(ev.aggregate_id.clone())
                    .or_insert(0) += 1;
            }
        }
        Ok(appended)
    }

    // ========================================================================
    // Read Accessors
    // ========================================================================

    pub fn station(&self, id: &StationId) -> Option<&MesStation> {
        self.stations.get(id)
    }

    pub fn stations(&self) -> &BTreeMap<StationId, MesStation> {
        &self.stations
    }

    pub fn work_order(&self, id: &WorkOrderId) -> Option<&WorkOrder> {
        self.work_orders.get(id)
    }

    pub fn routing(&self, id: &RoutingId) -> Option<&Routing> {
        self.routings
            .iter()
            .find(|((_, _, rid), _)| rid == id)
            .map(|(_, r)| r)
    }

    pub fn routing_for(
        &self,
        company: &CompanyCode,
        plant: &PlantId,
        id: &RoutingId,
    ) -> Option<&Routing> {
        self.routings
            .get(&(company.clone(), plant.clone(), id.clone()))
    }

    pub fn dispatch_queue(&self) -> &DispatchQueue {
        &self.dispatch_queue
    }

    /// Returns ordered queue items for `station_id`, automatically excluding any work order whose
    /// status is [`WorkOrderStatus::Completed`] or [`WorkOrderStatus::Closed`].
    pub fn queue_for_station(&self, station_id: &StationId) -> Vec<&StationQueueItem> {
        self.dispatch_queue
            .ordered_for_station_excluding_closed(station_id, &self.work_orders)
    }

    /// Returns only open (non-completed) dispatchable items for `station_id`, strictly excluding
    /// [`WorkOrderStatus::Completed`] and [`WorkOrderStatus::Closed`] work orders.
    pub fn open_queue_for_station(&self, station_id: &StationId) -> Vec<&StationQueueItem> {
        self.dispatch_queue
            .open_for_station(station_id, &self.work_orders)
    }

    /// Returns only open (non-completed) dispatchable items for `work_center_id`, strictly
    /// excluding [`WorkOrderStatus::Completed`] and [`WorkOrderStatus::Closed`] work orders.
    pub fn open_queue_for_work_center(
        &self,
        work_center_id: &WorkCenterId,
    ) -> Vec<(&StationId, &StationQueueItem)> {
        self.dispatch_queue
            .open_for_work_center_with_orders(work_center_id, &self.work_orders)
    }

    /// Picks the highest-priority `Queued` item waiting at `station_id` whose parent work order
    /// is still open (never `Completed` or `Closed`).
    pub fn next_ready_for_station(&self, station_id: &StationId) -> Option<&StationQueueItem> {
        self.dispatch_queue
            .next_ready_for_station_with_orders(station_id, &self.work_orders)
    }

    /// Synchronizes an external [`WorkOrderStatus`] transition (such as `Completed` or `Closed`
    /// from [`OpsEngine`]) into MES so closed/completed orders never remain open in dispatch queues.
    pub fn sync_work_order_status(&mut self, work_order_id: &WorkOrderId, status: WorkOrderStatus) {
        if let Some(wo) = self.work_orders.get_mut(work_order_id) {
            wo.status = status;
        }
        if matches!(status, WorkOrderStatus::Completed | WorkOrderStatus::Closed) {
            self.dispatch_queue.mark_work_order_closed(work_order_id);
        }
    }

    pub fn execution(&self, key: &ExecutionKey) -> Option<&OperationExecution> {
        self.executions.get(key)
    }

    pub fn executions(&self) -> &BTreeMap<ExecutionKey, OperationExecution> {
        &self.executions
    }

    pub fn operation_gate(&self, key: &ExecutionKey) -> Option<&OperationGate> {
        self.gates.get(key)
    }

    pub fn gates(&self) -> &BTreeMap<ExecutionKey, OperationGate> {
        &self.gates
    }

    pub fn quarantine_intents(&self) -> &[QuarantineMovementIntent] {
        &self.quarantine_intents
    }

    pub fn genealogy(&self) -> &GenealogyRegistry {
        &self.genealogy
    }

    pub fn genealogy_links_for_parent(&self, parent_serial: &SerialNo) -> Vec<GenealogyLink> {
        self.genealogy.links_for_parent(parent_serial)
    }

    pub fn genealogy_links_for_parent_in(
        &self,
        company: &CompanyCode,
        plant: &PlantId,
        parent_serial: &SerialNo,
    ) -> &[GenealogyLink] {
        self.genealogy
            .links_for_parent_in(company, plant, parent_serial)
    }

    pub fn frozen_as_built(&self, parent_serial: &SerialNo) -> Option<&CompletedUnitHandoff> {
        self.frozen_as_built
            .iter()
            .find(|((_, _, sn), _)| sn == parent_serial)
            .map(|(_, h)| h)
    }

    pub fn frozen_as_built_for(
        &self,
        company: &CompanyCode,
        plant: &PlantId,
        parent_serial: &SerialNo,
    ) -> Option<&CompletedUnitHandoff> {
        self.frozen_as_built
            .get(&(company.clone(), plant.clone(), parent_serial.clone()))
    }

    pub fn all_frozen_as_built(&self) -> FrozenAsBuiltView<'_> {
        FrozenAsBuiltView {
            entries: &self.frozen_as_built,
        }
    }

    pub fn all_frozen_as_built_scoped(
        &self,
    ) -> &BTreeMap<(CompanyCode, PlantId, SerialNo), CompletedUnitHandoff> {
        &self.frozen_as_built
    }

    // ========================================================================
    // 1. Station Registration, Login / Logout & Dispatch Queue
    // ========================================================================

    /// Registers a shop-floor MES station kiosk and appends `mes.station_registered`.
    pub fn register_station(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        station: MesStation,
    ) -> ErpResult<EventEnvelope> {
        station.validate()?;
        require_mes_permission(actor, &station.company, &station.plant)?;
        if self.stations.contains_key(&station.station_id) {
            return Err(ErpError::Validation(format!(
                "MES station '{}' is already registered",
                station.station_id
            )));
        }

        let plant_stream = plant_stream_id(&station.company, &station.plant);
        let ev = self.make_envelope(
            station.company.clone(),
            station.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.station_registered",
            serde_json::to_value(StationRegisteredPayload {
                station: station.clone(),
            })?,
            None,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev])?;
        self.stations.insert(station.station_id.clone(), station);
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("mes.station_registered not appended".into()))
    }

    /// Ensures `wo_id` is not already owned by a different `(company, plant)` across
    /// `work_orders`, `executions`, `dispatch_queue`, or `gates`.
    fn ensure_work_order_tenant_ownership(
        &self,
        wo_id: &WorkOrderId,
        company: &CompanyCode,
        plant: &PlantId,
        context: &str,
    ) -> ErpResult<()> {
        if let Some(existing) = self.work_orders.get(wo_id)
            && (&existing.company != company || &existing.plant != plant)
        {
            return Err(ErpError::Validation(format!(
                "work order '{wo_id}' is already registered to {}/{}; cannot {context} under {company}/{plant}",
                existing.company, existing.plant
            )));
        }
        if let Some(ex) = self.executions.values().find(|ex| {
            &ex.work_order_id == wo_id && (&ex.company != company || &ex.plant != plant)
        }) {
            return Err(ErpError::Validation(format!(
                "work order '{wo_id}' already has execution step {} owned by {}/{}; cannot {context} under {company}/{plant}",
                ex.routing_step_seq, ex.company, ex.plant
            )));
        }
        for (st_id, st) in &self.stations {
            if (&st.company != company || &st.plant != plant)
                && self
                    .dispatch_queue
                    .ordered_for_station(st_id)
                    .iter()
                    .any(|item| &item.work_order_id == wo_id)
            {
                return Err(ErpError::Validation(format!(
                    "work order '{wo_id}' is already dispatched to station '{st_id}' in {}/{}; cannot {context} under {company}/{plant}",
                    st.company, st.plant
                )));
            }
        }
        for k in self.gates.keys() {
            if &k.work_order_id == wo_id
                && let Some((gc, gp)) = self.gate_owners.get(k)
                && (gc != company || gp != plant)
            {
                return Err(ErpError::Validation(format!(
                    "work order '{wo_id}' already has a QA gate owned by {gc}/{gp}; cannot {context} under {company}/{plant}",
                )));
            }
        }
        Ok(())
    }

    /// Registers a released `WorkOrder` (and optional `Routing`) into the MES execution context
    /// so BOM genealogy checks, routing targets, and QA NCR costs stay self-contained across replays.
    pub fn register_work_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order: WorkOrder,
        routing: Option<Routing>,
    ) -> ErpResult<EventEnvelope> {
        require_mes_permission(actor, &order.company, &order.plant)?;
        self.ensure_work_order_tenant_ownership(
            &order.id,
            &order.company,
            &order.plant,
            "register work order",
        )?;
        if let Some(ref rtg) = routing {
            rtg.validate()?;
            if rtg.id != order.routing_id {
                return Err(ErpError::Validation(format!(
                    "routing '{}' does not match work order '{}' routing '{}'",
                    rtg.id, order.id, order.routing_id
                )));
            }
        }

        let plant_stream = plant_stream_id(&order.company, &order.plant);
        let ev = self.make_envelope(
            order.company.clone(),
            order.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.work_order_registered",
            serde_json::to_value(WorkOrderRegisteredPayload {
                order: order.clone(),
                routing: routing.clone(),
            })?,
            order.git_commit.clone(),
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev])?;
        if let Some(rtg) = routing {
            self.routings.insert(
                (order.company.clone(), order.plant.clone(), rtg.id.clone()),
                rtg,
            );
        }
        if matches!(
            order.status,
            WorkOrderStatus::Completed | WorkOrderStatus::Closed
        ) {
            self.dispatch_queue.mark_work_order_closed(&order.id);
        }
        self.work_orders.insert(order.id.clone(), order);
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("mes.work_order_registered not appended".into()))
    }

    /// Logs an authorized operator into a shop-floor kiosk station (`mes.station_logged_in`).
    pub fn station_login(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        station_id: &StationId,
        logged_in_at: DateTime<Utc>,
    ) -> ErpResult<EventEnvelope> {
        let station = self.stations.get(station_id).ok_or_else(|| {
            ErpError::NotFound(format!("MES station '{station_id}' not found"))
        })?;
        require_mes_permission(actor, &station.company, &station.plant)?;
        let company = station.company.clone();
        let plant = station.plant.clone();

        let plant_stream = plant_stream_id(&company, &plant);
        let ev = self.make_envelope(
            company,
            plant,
            &actor.id,
            &plant_stream,
            "mes.station_logged_in",
            serde_json::to_value(StationLoginPayload {
                station_id: station_id.clone(),
                operator_id: actor.id.clone(),
                logged_in_at,
            })?,
            None,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev])?;
        if let Some(st) = self.stations.get_mut(station_id) {
            st.active_operator = Some(actor.id.clone());
        }
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("mes.station_logged_in not appended".into()))
    }

    /// Logs the active operator out of a shop-floor station once no operation is actively running.
    pub fn station_logout(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        station_id: &StationId,
        logged_out_at: DateTime<Utc>,
    ) -> ErpResult<EventEnvelope> {
        let station = self.stations.get(station_id).ok_or_else(|| {
            ErpError::NotFound(format!("MES station '{station_id}' not found"))
        })?;
        require_mes_permission(actor, &station.company, &station.plant)?;
        let has_running = self.executions.values().any(|ex| {
            &ex.station_id == station_id && ex.status == OperationExecutionStatus::Running
        });
        if has_running {
            return Err(ErpError::Validation(format!(
                "cannot log out of station '{station_id}' while an operation timer is Running; pause or complete first"
            )));
        }
        let company = station.company.clone();
        let plant = station.plant.clone();

        let plant_stream = plant_stream_id(&company, &plant);
        let ev = self.make_envelope(
            company,
            plant,
            &actor.id,
            &plant_stream,
            "mes.station_logged_out",
            serde_json::to_value(StationLogoutPayload {
                station_id: station_id.clone(),
                operator_id: actor.id.clone(),
                logged_out_at,
            })?,
            None,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev])?;
        if let Some(st) = self.stations.get_mut(station_id) {
            st.active_operator = None;
            st.active_work_order = None;
            st.active_operation_seq = None;
        }
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("mes.station_logged_out not appended".into()))
    }

    /// Dispatches a routing operation with its 3D `.mesh` reference, highlight solids, and
    /// `bomcad-fit` clearance overlay targets to `station_id` (`mes.work_dispatched`).
    pub fn dispatch_to_station(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        station_id: &StationId,
        item: StationQueueItem,
    ) -> ErpResult<EventEnvelope> {
        let station = self.stations.get(station_id).ok_or_else(|| {
            ErpError::NotFound(format!("MES station '{station_id}' not found"))
        })?;
        require_mes_permission(actor, &station.company, &station.plant)?;
        if let Some(order) = self.work_orders.get(&item.work_order_id) {
            require_mes_permission(actor, &order.company, &order.plant)?;
            if matches!(
                order.status,
                WorkOrderStatus::Completed | WorkOrderStatus::Closed
            ) {
                return Err(ErpError::Validation(format!(
                    "cannot dispatch work order '{}' in terminal status {:?}",
                    order.id, order.status
                )));
            }
        }
        self.ensure_work_order_tenant_ownership(
            &item.work_order_id,
            &station.company,
            &station.plant,
            "dispatch work order",
        )?;
        item.validate()?;
        if item.work_center_id != station.work_center_id {
            return Err(ErpError::Validation(format!(
                "queue item {} op {} targets work center '{}', but station '{}' belongs to '{}'",
                item.work_order_id,
                item.routing_step_seq,
                item.work_center_id,
                station.station_id,
                station.work_center_id
            )));
        }
        let company = station.company.clone();
        let plant = station.plant.clone();
        let git_commit = self
            .work_orders
            .get(&item.work_order_id)
            .and_then(|wo| wo.git_commit.clone());

        let plant_stream = plant_stream_id(&company, &plant);
        let ev = self.make_envelope(
            company,
            plant,
            &actor.id,
            &plant_stream,
            "mes.work_dispatched",
            serde_json::to_value(WorkDispatchedPayload {
                station_id: station_id.clone(),
                item: item.clone(),
            })?,
            git_commit,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev])?;
        self.dispatch_queue.enqueue(station_id, item)?;
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("mes.work_dispatched not appended".into()))
    }

    // ========================================================================
    // 2. Operation Execution, Live Labor Timer & 3D Fit Clearance Overlay
    // ========================================================================

    /// Checks whether any QA NCR lock or permanent MRB rejection blocks `(wo_id, parent_serial)`
    /// at or upstream of `step_seq`.
    fn ensure_not_blocked_by_ncr(
        &self,
        wo_id: &WorkOrderId,
        parent_serial: Option<&SerialNo>,
        step_seq: Option<u32>,
    ) -> ErpResult<()> {
        for (k, gate) in &self.gates {
            if &k.work_order_id != wo_id {
                continue;
            }
            let serial_matches = match (parent_serial, &k.parent_serial) {
                (Some(sn), Some(gsn)) => sn == gsn,
                (_, None) => true,
                (None, Some(_)) => false,
            };
            if !serial_matches {
                continue;
            }
            if let Some(seq) = step_seq
                && k.routing_step_seq > seq
            {
                continue;
            }
            match gate {
                OperationGate::BlockedByNcr(ncr_id) => {
                    return Err(ErpError::Validation(format!(
                        "operation blocked by open NCR '{ncr_id}' on work order '{wo_id}' step {} (serial {:?}); QA MRB disposition required",
                        k.routing_step_seq,
                        k.parent_serial.as_ref().map(|s| s.as_str())
                    )));
                }
                OperationGate::RejectedByMrb {
                    ncr_id,
                    disposition,
                } => {
                    return Err(ErpError::Validation(format!(
                        "operation permanently blocked by MRB {:?} disposition on NCR '{ncr_id}' for work order '{wo_id}' step {}",
                        disposition, k.routing_step_seq
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Starts a shop-floor routing operation in explicit [`TimerPhase::Run`] (`mes.operation_started`).
    ///
    /// To track separate Setup vs. Run actuals, call [`Self::start_setup`] -> [`Self::complete_setup`]
    /// -> [`Self::start_run`] (or [`Self::execute_clock_action`]).
    pub fn start_operation(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: StartOperationInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        self.start_operation_in_phase(
            store,
            actor,
            input,
            TimerPhase::Run,
            "mes.operation_started",
        )
    }

    /// Starts explicit Setup phase clocking (`TimerPhase::Setup`) for a routing operation
    /// (`mes.setup_started`).
    pub fn start_setup(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: StartSetupInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        self.start_operation_in_phase(
            store,
            actor,
            StartOperationInput {
                station_id: input.station_id,
                work_order_id: input.work_order_id,
                routing_step_seq: input.routing_step_seq,
                parent_serial: input.parent_serial,
                started_at: input.started_at,
                machine_ratio: input.machine_ratio,
            },
            TimerPhase::Setup,
            "mes.setup_started",
        )
    }

    /// Internal shared starter supporting explicit `TimerPhase::Setup` or `TimerPhase::Run`.
    fn start_operation_in_phase(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: StartOperationInput,
        phase: TimerPhase,
        event_type: &str,
    ) -> ErpResult<OperationExecutionOutcome> {
        let station = self.stations.get(&input.station_id).ok_or_else(|| {
            ErpError::NotFound(format!("MES station '{}' not found", input.station_id))
        })?;
        require_mes_permission(actor, &station.company, &station.plant)?;
        if let Some(order) = self.work_orders.get(&input.work_order_id) {
            require_mes_permission(actor, &order.company, &order.plant)?;
            if matches!(
                order.status,
                WorkOrderStatus::Completed | WorkOrderStatus::Closed
            ) {
                return Err(ErpError::Validation(format!(
                    "cannot start operation on work order '{}' in terminal status {:?}",
                    order.id, order.status
                )));
            }
        }
        self.ensure_work_order_tenant_ownership(
            &input.work_order_id,
            &station.company,
            &station.plant,
            "start operation",
        )?;
        if !station.is_logged_in() {
            return Err(ErpError::Validation(format!(
                "station '{}' requires an active operator login before starting operations",
                station.station_id
            )));
        }
        let station_has_running = self.executions.values().any(|ex| {
            ex.station_id == input.station_id && ex.status == OperationExecutionStatus::Running
        });
        if station_has_running {
            return Err(ErpError::Validation(format!(
                "station '{}' already has a Running operation; pause or complete it first",
                input.station_id
            )));
        }

        self.ensure_not_blocked_by_ncr(
            &input.work_order_id,
            input.parent_serial.as_ref(),
            Some(input.routing_step_seq),
        )?;

        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );
        if let Some(existing) = self.executions.get(&key) {
            return Err(ErpError::Validation(format!(
                "operation {} step {} (serial {:?}) already exists in status {:?}; use resume_operation or start_run",
                existing.work_order_id,
                existing.routing_step_seq,
                existing.parent_serial.as_ref().map(|s| s.as_str()),
                existing.status
            )));
        }

        let machine_ratio = input.machine_ratio.unwrap_or(Decimal::ONE);
        if machine_ratio < Decimal::ZERO || machine_ratio > MAX_MACHINE_RATIO {
            return Err(ErpError::Validation(format!(
                "machine_ratio must be between 0 and {MAX_MACHINE_RATIO}, got {machine_ratio}"
            )));
        }

        // Resolve qty & routing target minutes from dispatched queue item (or registered WO + routing).
        let (qty, setup_target, run_target, wc_id) = if let Some(q) = self.dispatch_queue.get(
            &input.station_id,
            &input.work_order_id,
            input.routing_step_seq,
        ) {
            (
                q.qty,
                q.setup_target_minutes,
                q.run_target_minutes,
                q.work_center_id.clone(),
            )
        } else {
            let order = self.work_orders.get(&input.work_order_id).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "work order '{}' is neither dispatched to '{}' nor registered in MES",
                    input.work_order_id, input.station_id
                ))
            })?;
            let routing = self
                .routings
                .get(&(
                    order.company.clone(),
                    order.plant.clone(),
                    order.routing_id.clone(),
                ))
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "routing '{}' for work order '{}' not found",
                        order.routing_id, order.id
                    ))
                })?;
            let op = routing.operation(input.routing_step_seq).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "routing '{}' has no operation seq {}",
                    routing.id, input.routing_step_seq
                ))
            })?;
            if op.work_center_id != station.work_center_id {
                return Err(ErpError::Validation(format!(
                    "operation seq {} belongs to work center '{}', not station '{}' ('{}')",
                    op.seq, op.work_center_id, station.station_id, station.work_center_id
                )));
            }
            let run_target = op
                .run_minutes_per_unit
                .checked_mul(order.planned_qty.value)
                .ok_or_else(|| {
                    ErpError::Validation("run_target_minutes decimal overflow".into())
                })?;
            (
                order.planned_qty,
                op.setup_minutes,
                run_target,
                op.work_center_id.clone(),
            )
        };

        let existing_gate = self.gates.get(&key).cloned().unwrap_or_default();
        let company = station.company.clone();
        let plant = station.plant.clone();
        let git_commit = self
            .work_orders
            .get(&input.work_order_id)
            .and_then(|wo| wo.git_commit.clone());

        let execution = OperationExecution {
            work_order_id: input.work_order_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            station_id: input.station_id.clone(),
            work_center_id: wc_id,
            routing_step_seq: input.routing_step_seq,
            parent_serial: input.parent_serial.clone(),
            operator_id: actor.id.clone(),
            qty,
            setup_target_minutes: setup_target,
            run_target_minutes: run_target,
            machine_ratio,
            status: OperationExecutionStatus::Running,
            active_phase: phase,
            started_at: input.started_at,
            setup_completed_at: None,
            completed_at: None,
            intervals: vec![TimerInterval {
                started_at: input.started_at,
                ended_at: None,
                operator_id: actor.id.clone(),
                pause_reason: None,
                phase,
            }],
            pauses: Vec::new(),
            setup_elapsed_secs: 0,
            run_elapsed_secs: 0,
            unattended_elapsed_secs: 0,
            actual_setup_minutes: Decimal::ZERO,
            actual_run_minutes: Decimal::ZERO,
            actual_labor_minutes: Decimal::ZERO,
            actual_machine_minutes: Decimal::ZERO,
            labor_efficiency_pct: None,
            machine_efficiency_pct: None,
            good_qty: Decimal::ZERO,
            scrap_qty: Decimal::ZERO,
            gate: existing_gate,
        };

        let plant_stream = plant_stream_id(&company, &plant);
        let ev = self.make_envelope(
            company.clone(),
            plant.clone(),
            &actor.id,
            &plant_stream,
            event_type,
            serde_json::to_value(OperationStartedPayload {
                execution: execution.clone(),
            })?,
            git_commit.clone(),
        );
        let station_ev = self.make_envelope(
            company,
            plant,
            &actor.id,
            &plant_stream,
            "mes.station_occupancy_claimed",
            serde_json::to_value(StationOccupancyPayload {
                station_id: input.station_id.clone(),
                work_order_id: input.work_order_id.clone(),
                routing_step_seq: input.routing_step_seq,
                parent_serial: input.parent_serial.clone(),
            })?,
            git_commit,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev, station_ev])?;

        if let Some(st) = self.stations.get_mut(&input.station_id) {
            st.active_work_order = Some(input.work_order_id.clone());
            st.active_operation_seq = Some(input.routing_step_seq);
        }
        self.dispatch_queue.set_status(
            &input.station_id,
            &input.work_order_id,
            input.routing_step_seq,
            QueueItemStatus::InProgress,
        );
        self.executions.insert(key, execution.clone());

        Ok(OperationExecutionOutcome {
            execution,
            events: appended,
        })
    }

    /// Completes the active Setup phase (`TimerPhase::Setup`), finalizing `setup_elapsed_secs` and
    /// `actual_setup_minutes` and leaving the operation paused ready for [`Self::start_run`]
    /// (`mes.setup_completed`).
    pub fn complete_setup(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: CompleteSetupInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );
        let current = self.executions.get(&key).ok_or_else(|| {
            ErpError::NotFound(format!(
                "operation execution {} step {} not found",
                input.work_order_id, input.routing_step_seq
            ))
        })?;
        require_mes_permission(actor, &current.company, &current.plant)?;
        if current.status != OperationExecutionStatus::Running {
            return Err(ErpError::Validation(format!(
                "operation {} step {} must be Running in Setup phase to complete_setup, got {:?}",
                current.work_order_id, current.routing_step_seq, current.status
            )));
        }
        if current.active_phase != TimerPhase::Setup {
            return Err(ErpError::Validation(format!(
                "operation {} step {} is in phase {:?}, not Setup",
                current.work_order_id, current.routing_step_seq, current.active_phase
            )));
        }

        let mut updated = current.clone();
        let active = updated.intervals.last_mut().ok_or_else(|| {
            ErpError::Validation("running setup operation has no active timer interval".into())
        })?;
        if input.completed_at < active.started_at {
            return Err(ErpError::Validation(format!(
                "setup completed_at ({}) cannot precede interval started_at ({})",
                input.completed_at, active.started_at
            )));
        }
        active.ended_at = Some(input.completed_at);
        updated.setup_completed_at = Some(input.completed_at);
        updated.status = OperationExecutionStatus::Paused;
        updated.pauses.push(PauseSegment {
            paused_at: input.completed_at,
            resumed_at: None,
            reason: "Setup completed; awaiting Run start".into(),
        });
        updated.sync_phase_counters(None)?;

        let git_commit = self
            .work_orders
            .get(&updated.work_order_id)
            .and_then(|wo| wo.git_commit.clone());
        let plant_stream = plant_stream_id(&updated.company, &updated.plant);
        let ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.setup_completed",
            serde_json::to_value(SetupCompletedPayload {
                key: key.clone(),
                station_id: updated.station_id.clone(),
                completed_at: input.completed_at,
                setup_elapsed_secs: updated.setup_elapsed_secs,
                actual_setup_minutes: updated.actual_setup_minutes,
                actual_labor_minutes: updated.actual_labor_minutes,
                actual_machine_minutes: updated.actual_machine_minutes,
            })?,
            git_commit.clone(),
        );
        let station_ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.station_occupancy_released",
            serde_json::to_value(StationOccupancyPayload {
                station_id: updated.station_id.clone(),
                work_order_id: updated.work_order_id.clone(),
                routing_step_seq: updated.routing_step_seq,
                parent_serial: updated.parent_serial.clone(),
            })?,
            git_commit,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev, station_ev])?;

        if let Some(st) = self.stations.get_mut(&updated.station_id)
            && st.active_work_order.as_ref() == Some(&updated.work_order_id)
            && st.active_operation_seq == Some(updated.routing_step_seq)
        {
            st.active_work_order = None;
            st.active_operation_seq = None;
        }
        self.dispatch_queue.set_status(
            &updated.station_id,
            &updated.work_order_id,
            updated.routing_step_seq,
            QueueItemStatus::Paused,
        );
        self.executions.insert(key, updated.clone());

        Ok(OperationExecutionOutcome {
            execution: updated,
            events: appended,
        })
    }

    /// Starts explicit Run phase clocking (`TimerPhase::Run`).
    ///
    /// - If the operation already exists (e.g., after [`Self::complete_setup`], paused, or currently
    ///   in `Setup` / `UnattendedSpindle`), closes the prior interval/pause and opens a `Run`
    ///   interval (`mes.run_started`).
    /// - If no execution exists yet, creates one directly in `TimerPhase::Run` (`mes.operation_started`).
    pub fn start_run(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: StartRunInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );
        if !self.executions.contains_key(&key) {
            return self.start_operation_in_phase(
                store,
                actor,
                StartOperationInput {
                    station_id: input.station_id,
                    work_order_id: input.work_order_id,
                    routing_step_seq: input.routing_step_seq,
                    parent_serial: input.parent_serial,
                    started_at: input.started_at,
                    machine_ratio: input.machine_ratio,
                },
                TimerPhase::Run,
                "mes.operation_started",
            );
        }
        self.transition_phase(
            store,
            actor,
            key,
            TimerPhase::Run,
            input.started_at,
            "mes.run_started",
        )
    }

    /// Switches an active or paused operation into [`TimerPhase::UnattendedSpindle`] (lights-out
    /// machine cycle accumulating `unattended_elapsed_secs` and machine overhead without operator
    /// direct labor hours; emits `mes.unattended_spindle_started`).
    pub fn start_unattended_spindle(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: StartUnattendedSpindleInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );
        self.transition_phase(
            store,
            actor,
            key,
            TimerPhase::UnattendedSpindle,
            input.started_at,
            "mes.unattended_spindle_started",
        )
    }

    /// Unified dispatcher for explicit shop-floor clock actions (`StartSetup`, `CompleteSetup`,
    /// `StartRun`, `StartUnattendedSpindle`, `Pause`, `Resume`, `CompleteOperation`).
    pub fn execute_clock_action(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        action: ClockAction,
    ) -> ErpResult<OperationExecutionOutcome> {
        match action {
            ClockAction::StartSetup(i) => self.start_setup(store, actor, i),
            ClockAction::CompleteSetup(i) => self.complete_setup(store, actor, i),
            ClockAction::StartRun(i) => self.start_run(store, actor, i),
            ClockAction::StartUnattendedSpindle(i) => self.start_unattended_spindle(store, actor, i),
            ClockAction::Pause(i) => self.pause_operation(store, actor, i),
            ClockAction::Resume(i) => self.resume_operation(store, actor, i),
            ClockAction::CompleteOperation(i) => self.complete_operation(store, actor, i),
        }
    }

    fn transition_phase(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        key: ExecutionKey,
        target_phase: TimerPhase,
        started_at: DateTime<Utc>,
        event_type: &str,
    ) -> ErpResult<OperationExecutionOutcome> {
        let current = self.executions.get(&key).ok_or_else(|| {
            ErpError::NotFound(format!(
                "operation execution {} step {} not found",
                key.work_order_id, key.routing_step_seq
            ))
        })?;
        require_mes_permission(actor, &current.company, &current.plant)?;
        if let Some(order) = self.work_orders.get(&key.work_order_id)
            && matches!(
                order.status,
                WorkOrderStatus::Completed | WorkOrderStatus::Closed
            )
        {
            return Err(ErpError::Validation(format!(
                "cannot transition phase on work order '{}' in terminal status {:?}",
                order.id, order.status
            )));
        }
        self.ensure_not_blocked_by_ncr(
            &key.work_order_id,
            key.parent_serial.as_ref(),
            Some(key.routing_step_seq),
        )?;
        if current.completed_at.is_some()
            || !matches!(
                current.status,
                OperationExecutionStatus::Running | OperationExecutionStatus::Paused
            )
        {
            return Err(ErpError::Validation(format!(
                "operation {} step {} cannot enter {:?} in status {:?}",
                current.work_order_id, current.routing_step_seq, target_phase, current.status
            )));
        }
        let station = self.stations.get(&current.station_id).ok_or_else(|| {
            ErpError::NotFound(format!("MES station '{}' not found", current.station_id))
        })?;
        if !station.is_logged_in() {
            return Err(ErpError::Validation(format!(
                "station '{}' requires an active operator login",
                station.station_id
            )));
        }
        let other_running = self.executions.iter().any(|(k, ex)| {
            k != &key
                && ex.station_id == current.station_id
                && ex.status == OperationExecutionStatus::Running
        });
        if other_running {
            return Err(ErpError::Validation(format!(
                "station '{}' already has another Running operation",
                current.station_id
            )));
        }

        let was_paused = current.status == OperationExecutionStatus::Paused;
        let mut updated = current.clone();
        if updated.status == OperationExecutionStatus::Running {
            let active = updated.intervals.last_mut().ok_or_else(|| {
                ErpError::Validation("running operation has no active timer interval".into())
            })?;
            if started_at < active.started_at {
                return Err(ErpError::Validation(format!(
                    "phase transition timestamp ({started_at}) precedes current interval started_at ({})",
                    active.started_at
                )));
            }
            active.ended_at = Some(started_at);
            if active.phase == TimerPhase::Setup && updated.setup_completed_at.is_none() {
                updated.setup_completed_at = Some(started_at);
            }
        } else if let Some(last_pause) = updated.pauses.last_mut()
            && last_pause.resumed_at.is_none()
        {
            if started_at < last_pause.paused_at {
                return Err(ErpError::Validation(format!(
                    "phase transition timestamp ({started_at}) precedes paused_at ({})",
                    last_pause.paused_at
                )));
            }
            last_pause.resumed_at = Some(started_at);
        }

        updated.intervals.push(TimerInterval {
            started_at,
            ended_at: None,
            operator_id: actor.id.clone(),
            pause_reason: None,
            phase: target_phase,
        });
        updated.active_phase = target_phase;
        updated.status = OperationExecutionStatus::Running;
        updated.operator_id = actor.id.clone();
        updated.sync_phase_counters(Some(started_at))?;

        let git_commit = self
            .work_orders
            .get(&updated.work_order_id)
            .and_then(|wo| wo.git_commit.clone());
        let plant_stream = plant_stream_id(&updated.company, &updated.plant);
        let ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            event_type,
            serde_json::to_value(PhaseTransitionPayload {
                key: key.clone(),
                station_id: updated.station_id.clone(),
                operator_id: actor.id.clone(),
                phase: target_phase,
                started_at,
                setup_completed_at: updated.setup_completed_at,
            })?,
            git_commit.clone(),
        );
        let mut batch = vec![ev];
        if was_paused {
            batch.push(self.make_envelope(
                updated.company.clone(),
                updated.plant.clone(),
                &actor.id,
                &plant_stream,
                "mes.station_occupancy_claimed",
                serde_json::to_value(StationOccupancyPayload {
                    station_id: updated.station_id.clone(),
                    work_order_id: updated.work_order_id.clone(),
                    routing_step_seq: updated.routing_step_seq,
                    parent_serial: updated.parent_serial.clone(),
                })?,
                git_commit,
            ));
        }
        let appended = self.append_mes_expected(store, &plant_stream, &batch)?;

        if let Some(st) = self.stations.get_mut(&updated.station_id) {
            st.active_work_order = Some(updated.work_order_id.clone());
            st.active_operation_seq = Some(updated.routing_step_seq);
        }
        self.dispatch_queue.set_status(
            &updated.station_id,
            &updated.work_order_id,
            updated.routing_step_seq,
            QueueItemStatus::InProgress,
        );
        self.executions.insert(key, updated.clone());

        Ok(OperationExecutionOutcome {
            execution: updated,
            events: appended,
        })
    }

    /// Pauses a running operation's live labor timer (`mes.operation_paused`).
    pub fn pause_operation(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: PauseOperationInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );
        let current = self.executions.get(&key).ok_or_else(|| {
            ErpError::NotFound(format!(
                "operation execution {} step {} not found",
                input.work_order_id, input.routing_step_seq
            ))
        })?;
        require_mes_permission(actor, &current.company, &current.plant)?;
        if current.status != OperationExecutionStatus::Running {
            return Err(ErpError::Validation(format!(
                "operation {} step {} must be Running to pause, got {:?}",
                current.work_order_id, current.routing_step_seq, current.status
            )));
        }
        if input.reason.trim().is_empty() {
            return Err(ErpError::Validation("pause reason must not be empty".into()));
        }

        let mut updated = current.clone();
        let active = updated.intervals.last_mut().ok_or_else(|| {
            ErpError::Validation("running operation has no active timer interval".into())
        })?;
        if input.paused_at < active.started_at {
            return Err(ErpError::Validation(format!(
                "paused_at ({}) cannot precede interval started_at ({})",
                input.paused_at, active.started_at
            )));
        }
        active.ended_at = Some(input.paused_at);
        active.pause_reason = Some(input.reason.clone());
        updated.pauses.push(PauseSegment {
            paused_at: input.paused_at,
            resumed_at: None,
            reason: input.reason.clone(),
        });
        updated.status = OperationExecutionStatus::Paused;
        updated.sync_phase_counters(None)?;

        let git_commit = self
            .work_orders
            .get(&updated.work_order_id)
            .and_then(|wo| wo.git_commit.clone());

        let plant_stream = plant_stream_id(&updated.company, &updated.plant);
        let ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.operation_paused",
            serde_json::to_value(OperationPausedPayload {
                key: key.clone(),
                station_id: updated.station_id.clone(),
                paused_at: input.paused_at,
                reason: input.reason,
                actual_labor_minutes: updated.actual_labor_minutes,
                actual_machine_minutes: updated.actual_machine_minutes,
            })?,
            git_commit.clone(),
        );
        let station_ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.station_occupancy_released",
            serde_json::to_value(StationOccupancyPayload {
                station_id: updated.station_id.clone(),
                work_order_id: updated.work_order_id.clone(),
                routing_step_seq: updated.routing_step_seq,
                parent_serial: updated.parent_serial.clone(),
            })?,
            git_commit,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev, station_ev])?;

        if let Some(st) = self.stations.get_mut(&updated.station_id)
            && st.active_work_order.as_ref() == Some(&updated.work_order_id)
            && st.active_operation_seq == Some(updated.routing_step_seq)
        {
            st.active_work_order = None;
            st.active_operation_seq = None;
        }
        self.dispatch_queue.set_status(
            &updated.station_id,
            &updated.work_order_id,
            updated.routing_step_seq,
            QueueItemStatus::Paused,
        );
        self.executions.insert(key, updated.clone());

        Ok(OperationExecutionOutcome {
            execution: updated,
            events: appended,
        })
    }

    /// Resumes a paused operation's live labor timer (`mes.operation_resumed`).
    pub fn resume_operation(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: ResumeOperationInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );
        let current = self.executions.get(&key).ok_or_else(|| {
            ErpError::NotFound(format!(
                "operation execution {} step {} not found",
                input.work_order_id, input.routing_step_seq
            ))
        })?;
        require_mes_permission(actor, &current.company, &current.plant)?;
        self.ensure_not_blocked_by_ncr(
            &input.work_order_id,
            input.parent_serial.as_ref(),
            Some(input.routing_step_seq),
        )?;
        if current.completed_at.is_some() {
            return Err(ErpError::Validation(format!(
                "operation {} step {} was already completed at {:?} and cannot be resumed",
                current.work_order_id, current.routing_step_seq, current.completed_at
            )));
        }
        if current.status != OperationExecutionStatus::Paused {
            return Err(ErpError::Validation(format!(
                "operation {} step {} must be Paused to resume, got {:?}",
                current.work_order_id, current.routing_step_seq, current.status
            )));
        }

        let station = self.stations.get(&current.station_id).ok_or_else(|| {
            ErpError::NotFound(format!("MES station '{}' not found", current.station_id))
        })?;
        if !station.is_logged_in() {
            return Err(ErpError::Validation(format!(
                "station '{}' requires an active operator login to resume",
                station.station_id
            )));
        }
        let station_has_running = self.executions.values().any(|ex| {
            ex.station_id == current.station_id && ex.status == OperationExecutionStatus::Running
        });
        if station_has_running {
            return Err(ErpError::Validation(format!(
                "station '{}' already has another Running operation",
                current.station_id
            )));
        }

        let mut updated = current.clone();
        if let Some(last_pause) = updated.pauses.last_mut() {
            if input.resumed_at < last_pause.paused_at {
                return Err(ErpError::Validation(format!(
                    "resumed_at ({}) cannot precede paused_at ({})",
                    input.resumed_at, last_pause.paused_at
                )));
            }
            last_pause.resumed_at = Some(input.resumed_at);
        }
        updated.intervals.push(TimerInterval {
            started_at: input.resumed_at,
            ended_at: None,
            operator_id: actor.id.clone(),
            pause_reason: None,
            phase: updated.active_phase,
        });
        updated.status = OperationExecutionStatus::Running;
        updated.operator_id = actor.id.clone();

        let git_commit = self
            .work_orders
            .get(&updated.work_order_id)
            .and_then(|wo| wo.git_commit.clone());

        let plant_stream = plant_stream_id(&updated.company, &updated.plant);
        let ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.operation_resumed",
            serde_json::to_value(OperationResumedPayload {
                key: key.clone(),
                station_id: updated.station_id.clone(),
                operator_id: actor.id.clone(),
                resumed_at: input.resumed_at,
            })?,
            git_commit.clone(),
        );
        let station_ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.station_occupancy_claimed",
            serde_json::to_value(StationOccupancyPayload {
                station_id: updated.station_id.clone(),
                work_order_id: updated.work_order_id.clone(),
                routing_step_seq: updated.routing_step_seq,
                parent_serial: updated.parent_serial.clone(),
            })?,
            git_commit,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev, station_ev])?;

        if let Some(st) = self.stations.get_mut(&updated.station_id) {
            st.active_work_order = Some(updated.work_order_id.clone());
            st.active_operation_seq = Some(updated.routing_step_seq);
        }
        self.dispatch_queue.set_status(
            &updated.station_id,
            &updated.work_order_id,
            updated.routing_step_seq,
            QueueItemStatus::InProgress,
        );
        self.executions.insert(key, updated.clone());

        Ok(OperationExecutionOutcome {
            execution: updated,
            events: appended,
        })
    }

    /// Completes an operation, closing any live interval, computing actual setup/run/labor/machine
    /// minutes and efficiency % against routing targets, and appending `mes.operation_completed`.
    pub fn complete_operation(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: CompleteOperationInput,
    ) -> ErpResult<OperationExecutionOutcome> {
        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );
        let current = self.executions.get(&key).ok_or_else(|| {
            ErpError::NotFound(format!(
                "operation execution {} step {} not found",
                input.work_order_id, input.routing_step_seq
            ))
        })?;
        require_mes_permission(actor, &current.company, &current.plant)?;
        self.ensure_not_blocked_by_ncr(
            &input.work_order_id,
            input.parent_serial.as_ref(),
            Some(input.routing_step_seq),
        )?;
        if current.completed_at.is_some() {
            return Err(ErpError::Validation(format!(
                "operation {} step {} was already completed at {:?}",
                current.work_order_id, current.routing_step_seq, current.completed_at
            )));
        }
        if !matches!(
            current.status,
            OperationExecutionStatus::Running | OperationExecutionStatus::Paused
        ) {
            return Err(ErpError::Validation(format!(
                "operation {} step {} cannot be completed in status {:?}",
                current.work_order_id, current.routing_step_seq, current.status
            )));
        }
        if input.good_qty < Decimal::ZERO || input.scrap_qty < Decimal::ZERO {
            return Err(ErpError::Validation(
                "good_qty and scrap_qty must be non-negative".into(),
            ));
        }
        input.good_qty.checked_add(input.scrap_qty).ok_or_else(|| {
            ErpError::Validation("good_qty + scrap_qty decimal overflow".into())
        })?;

        let mut updated = current.clone();
        match updated.status {
            OperationExecutionStatus::Running => {
                let active = updated.intervals.last_mut().ok_or_else(|| {
                    ErpError::Validation("running operation has no active timer interval".into())
                })?;
                if input.completed_at < active.started_at {
                    return Err(ErpError::Validation(format!(
                        "completed_at ({}) cannot precede interval started_at ({})",
                        input.completed_at, active.started_at
                    )));
                }
                active.ended_at = Some(input.completed_at);
            }
            OperationExecutionStatus::Paused => {
                if let Some(last_pause) = updated.pauses.last_mut()
                    && last_pause.resumed_at.is_none()
                {
                    if input.completed_at < last_pause.paused_at {
                        return Err(ErpError::Validation(format!(
                            "completed_at ({}) cannot precede paused_at ({})",
                            input.completed_at, last_pause.paused_at
                        )));
                    }
                    last_pause.resumed_at = Some(input.completed_at);
                }
            }
            _ => {}
        }

        let setup_ms = updated.elapsed_phase_millis(TimerPhase::Setup, None)?;
        let run_ms = updated.elapsed_phase_millis(TimerPhase::Run, None)?;
        let unattended_ms = updated.elapsed_phase_millis(TimerPhase::UnattendedSpindle, None)?;
        let labor_ms = setup_ms.checked_add(run_ms).ok_or_else(|| {
            ErpError::Validation("elapsed labor timer duration overflow".into())
        })?;
        let actual_labor = millis_to_minutes(labor_ms);
        let measured_setup = millis_to_minutes(setup_ms);
        let measured_run = millis_to_minutes(run_ms);
        let (actual_setup, actual_run) = match input.actual_setup_minutes_override {
            Some(s) => {
                if s < Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "actual_setup_minutes_override cannot be negative".into(),
                    ));
                }
                let clamped = s.min(actual_labor);
                (clamped, (actual_labor - clamped).max(Decimal::ZERO))
            }
            None => (measured_setup, measured_run),
        };
        let actual_machine = match input.actual_machine_minutes_override {
            Some(m) => {
                if m < Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "actual_machine_minutes_override cannot be negative".into(),
                    ));
                }
                m
            }
            None => updated.compute_machine_minutes_from_phases(None)?,
        };

        let target_total = updated.target_total_minutes();
        updated.setup_elapsed_secs = (setup_ms / 1_000) as u64;
        updated.run_elapsed_secs = (run_ms / 1_000) as u64;
        updated.unattended_elapsed_secs = (unattended_ms / 1_000) as u64;
        updated.actual_setup_minutes = actual_setup;
        updated.actual_run_minutes = actual_run;
        updated.actual_labor_minutes = actual_labor;
        updated.actual_machine_minutes = actual_machine;
        updated.labor_efficiency_pct = compute_efficiency_pct(target_total, actual_labor);
        updated.machine_efficiency_pct = compute_efficiency_pct(target_total, actual_machine);
        updated.good_qty = input.good_qty;
        updated.scrap_qty = input.scrap_qty;
        updated.completed_at = Some(input.completed_at);
        updated.status = OperationExecutionStatus::Completed;

        let git_commit = self
            .work_orders
            .get(&updated.work_order_id)
            .and_then(|wo| wo.git_commit.clone());

        let plant_stream = plant_stream_id(&updated.company, &updated.plant);
        let ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.operation_completed",
            serde_json::to_value(OperationCompletedPayload {
                execution: updated.clone(),
            })?,
            git_commit.clone(),
        );
        let station_ev = self.make_envelope(
            updated.company.clone(),
            updated.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.station_occupancy_released",
            serde_json::to_value(StationOccupancyPayload {
                station_id: updated.station_id.clone(),
                work_order_id: updated.work_order_id.clone(),
                routing_step_seq: updated.routing_step_seq,
                parent_serial: updated.parent_serial.clone(),
            })?,
            git_commit,
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev, station_ev])?;

        if let Some(st) = self.stations.get_mut(&updated.station_id)
            && st.active_work_order.as_ref() == Some(&updated.work_order_id)
            && st.active_operation_seq == Some(updated.routing_step_seq)
        {
            st.active_work_order = None;
            st.active_operation_seq = None;
        }
        self.dispatch_queue.set_status(
            &updated.station_id,
            &updated.work_order_id,
            updated.routing_step_seq,
            QueueItemStatus::Completed,
        );
        self.executions.insert(key, updated.clone());

        Ok(OperationExecutionOutcome {
            execution: updated,
            events: appended,
        })
    }

    /// Completes an MES operation AND immediately bridges into `bomcad_ops::OpsEngine::confirm_operation`
    /// so Direct Labor (`5200`) and Machine Overhead (`5210`) (plus any Scrap `5120`) are absorbed
    /// into WIP (`1310`) as balanced journal entries and persisted `wo.operation_confirmed` events
    /// in the live `EventStore`.
    pub fn complete_operation_with_wip_posting(
        &mut self,
        store: &dyn EventStore,
        ops: &mut OpsEngine,
        actor: &Actor,
        input: CompleteOperationInput,
        scrap_reason: Option<String>,
    ) -> ErpResult<CompleteOperationWithWipOutcome> {
        // Pre-validate OpsEngine readiness before mutating MES so we never complete MES on a
        // closed/missing work order or missing routing step.
        let wo = ops.work_order(&input.work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!(
                "work order '{}' not found in OpsEngine for WIP posting",
                input.work_order_id
            ))
        })?;
        if !matches!(
            wo.status,
            WorkOrderStatus::Released | WorkOrderStatus::Kitted | WorkOrderStatus::InProgress
        ) {
            return Err(ErpError::Validation(format!(
                "work order '{}' cannot post WIP confirmation in status {:?}",
                wo.id, wo.status
            )));
        }
        let rtg = ops.routing(&wo.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found in OpsEngine", wo.routing_id))
        })?;
        let op = rtg.operation(input.routing_step_seq).ok_or_else(|| {
            ErpError::NotFound(format!(
                "operation seq {} not found on routing '{}'",
                input.routing_step_seq, rtg.id
            ))
        })?;
        if ops.work_center(&op.work_center_id).is_none() {
            return Err(ErpError::NotFound(format!(
                "work center '{}' not found in OpsEngine",
                op.work_center_id
            )));
        }

        let wo_id = input.work_order_id.clone();
        let confirmed_date = input.completed_at.date_naive();
        let mes_outcome = self.complete_operation(store, actor, input)?;
        let confirm_input = mes_outcome
            .execution
            .to_ops_confirmation_input(confirmed_date, scrap_reason);
        let ops_outcome = ops.confirm_operation(store, actor, &wo_id, confirm_input)?;

        // Keep MES cached work order synchronized with latest OpsEngine WIP & status.
        self.work_orders
            .insert(ops_outcome.order.id.clone(), ops_outcome.order.clone());

        Ok(CompleteOperationWithWipOutcome {
            execution: mes_outcome.execution,
            work_order: ops_outcome.order,
            journal_entries: ops_outcome.journal_entries,
            mes_events: mes_outcome.events,
            ops_events: ops_outcome.events,
        })
    }

    /// Computes live REAL `bomcad-fit` 3D step clearance overlay for a dispatched station step.
    pub fn compute_station_step_overlay(
        &self,
        station_id: &StationId,
        work_order_id: &WorkOrderId,
        routing_step_seq: u32,
        scene: &Scene,
    ) -> ErpResult<StepClearanceOverlay> {
        let item = self
            .dispatch_queue
            .get(station_id, work_order_id, routing_step_seq)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "queue item {} step {} not dispatched to station '{}'",
                    work_order_id, routing_step_seq, station_id
                ))
            })?;
        compute_step_3d_clearance_overlay(scene, &item.fit_overlay_targets)
    }

    // ========================================================================
    // 3. Barcode Serial / Lot Genealogy Capture
    // ========================================================================

    /// Validates a scanned component against the work order BOM, prevents duplicate serial
    /// double-binding across parent units, and persists `mes.genealogy_bound`.
    #[allow(clippy::too_many_arguments)]
    pub fn bind_component_scan(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        wo_id: &WorkOrderId,
        parent_serial: &SerialNo,
        component_part: &PartId,
        child_lot_or_serial: ChildLotOrSerial,
        qty: Qty,
        solid_name: impl Into<String>,
    ) -> ErpResult<GenealogyBindOutcome> {
        self.bind_component_scan_with_meta(
            store,
            actor,
            wo_id,
            parent_serial,
            component_part,
            child_lot_or_serial,
            qty,
            solid_name,
            ComponentScanMetadata::default(),
        )
    }

    /// Extended barcode genealogy capture supporting optional revision, description, firmware,
    /// calibration certificate, and wear-part metadata for As-Built Field Digital Twin export.
    #[allow(clippy::too_many_arguments)]
    pub fn bind_component_scan_with_meta(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        wo_id: &WorkOrderId,
        parent_serial: &SerialNo,
        component_part: &PartId,
        child_lot_or_serial: ChildLotOrSerial,
        qty: Qty,
        solid_name: impl Into<String>,
        meta: ComponentScanMetadata,
    ) -> ErpResult<GenealogyBindOutcome> {
        let order = self
            .work_orders
            .get(wo_id)
            .cloned()
            .ok_or_else(|| ErpError::NotFound(format!("work order '{wo_id}' not registered in MES")))?;
        require_mes_permission(actor, &order.company, &order.plant)?;
        let freeze_key = (
            order.company.clone(),
            order.plant.clone(),
            parent_serial.clone(),
        );
        if self.frozen_as_built.contains_key(&freeze_key) {
            return Err(ErpError::Validation(format!(
                "as-built birth certificate for parent serial '{}' is already frozen; cannot bind additional component '{}'",
                parent_serial, component_part
            )));
        }
        self.ensure_not_blocked_by_ncr(wo_id, Some(parent_serial), meta.routing_step_seq)?;
        let ts = self.next_event_ts();
        let plant_stream = plant_stream_id(&order.company, &order.plant);
        let expected_plant_version = self
            .stream_versions
            .get(&plant_stream)
            .copied()
            .unwrap_or(0);
        let outcome = self.genealogy.bind_component_scan_with_expected(
            store,
            actor,
            &order,
            parent_serial,
            component_part,
            child_lot_or_serial,
            qty,
            solid_name,
            meta,
            &self.writer_id,
            Some(ts),
            Some((&plant_stream, expected_plant_version)),
        )?;
        for ev in &outcome.events {
            if ev.aggregate_type == "mes" {
                *self
                    .stream_versions
                    .entry(ev.aggregate_id.clone())
                    .or_insert(0) += 1;
            }
        }
        Ok(outcome)
    }

    // ========================================================================
    // 4. In-Process QA & Instant NCR / Quarantine Gate
    // ========================================================================

    /// Evaluates live shop-floor measurements against a registered `InspectionPlan`.
    /// - On **Pass**: unlocks the next operation step and appends `mes.qa_passed`.
    /// - On **Fail**: automatically opens a `bomcad_quality::Ncr`, locks the parent serial/operation
    ///   (`OperationGate::BlockedByNcr(ncr_id)`), pauses any running timer, generates a SAP `322`
    ///   [`QuarantineMovementIntent`], and appends `mes.qa_failed_ncr_locked`.
    pub fn record_station_measurement(
        &mut self,
        store: &dyn EventStore,
        quality: &mut QualityEngine,
        actor: &Actor,
        input: StationMeasurementInput,
    ) -> ErpResult<StationQaOutcome> {
        let station = self.stations.get(&input.station_id).cloned().ok_or_else(|| {
            ErpError::NotFound(format!(
                "MES station '{}' not found",
                input.station_id
            ))
        })?;
        let order = self
            .work_orders
            .get(&input.work_order_id)
            .cloned()
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "work order '{}' not registered in MES",
                    input.work_order_id
                ))
            })?;
        bomcad_erp_core::Authorizer::check_any(
            actor,
            &[
                bomcad_erp_core::Permission::ManageQuality,
                bomcad_erp_core::Permission::ReleaseProduction,
                bomcad_erp_core::Permission::PostStock,
            ],
            &order.company,
            Some(&order.plant),
        )?;
        bomcad_erp_core::Authorizer::check_any(
            actor,
            &[
                bomcad_erp_core::Permission::ManageQuality,
                bomcad_erp_core::Permission::ReleaseProduction,
                bomcad_erp_core::Permission::PostStock,
            ],
            &station.company,
            Some(&station.plant),
        )?;
        if order.company != station.company || order.plant != station.plant {
            return Err(ErpError::Validation(format!(
                "work order '{}' ({}/{}) does not match MES station '{}' ({}/{})",
                order.id,
                order.company,
                order.plant,
                station.station_id,
                station.company,
                station.plant
            )));
        }

        let key = ExecutionKey::new(
            input.work_order_id.clone(),
            input.parent_serial.clone(),
            input.routing_step_seq,
        );

        // Enforce QA/MRB gate integrity BEFORE evaluating or persisting any new measurement:
        // an open WO-level or prior-step BlockedByNcr / RejectedByMrb gate cannot be bypassed
        // via a downstream step or serialized key.
        self.ensure_not_blocked_by_ncr(
            &input.work_order_id,
            input.parent_serial.as_ref(),
            Some(input.routing_step_seq),
        )?;

        let resolved_next_step = input.next_step_seq.or_else(|| {
            self.routings
                .get(&(
                    order.company.clone(),
                    order.plant.clone(),
                    order.routing_id.clone(),
                ))
                .and_then(|rtg| {
                    rtg.operations
                        .iter()
                        .find(|op| op.seq > input.routing_step_seq)
                        .map(|op| op.seq)
                })
        });

        let next_seq = self.ncr_seq + 1;
        let auto_ncr_id = NcrId::new(format!(
            "NCR-MES-{}-OP{}-{:03}",
            order.id, input.routing_step_seq, next_seq
        ));

        // Guard duplicates against live in-memory `quality` and stage `qm.inspection_recorded` /
        // `ncr.opened` against a non-mutating `StagingEventStore` + isolated `QualityEngine` so
        // NOTHING is persisted to `store` or mutated in `quality` unless the single atomic
        // plant-stream `append_expected` succeeds.
        if quality.inspection(&input.inspection_id).is_some() {
            return Err(ErpError::Validation(format!(
                "inspection record '{}' already exists",
                input.inspection_id
            )));
        }
        let effective_ncr_id = input
            .ncr_id_override
            .clone()
            .unwrap_or_else(|| auto_ncr_id.clone());
        if quality.ncr(&effective_ncr_id).is_some() {
            return Err(ErpError::Validation(format!(
                "NCR '{}' already exists",
                effective_ncr_id
            )));
        }
        let plan = quality.plan(&input.plan_id).cloned().ok_or_else(|| {
            ErpError::NotFound(format!("inspection plan '{}' not found", input.plan_id))
        })?;
        let mut staging_quality = QualityEngine::new(quality.writer_id.clone());
        staging_quality.register_plan(plan)?;
        staging_quality.replay_from_store(store, None)?;
        let staging_store = StagingEventStore::new(store);

        let mut outcome = evaluate_station_measurement(
            &staging_store,
            &mut staging_quality,
            actor,
            &order,
            &input,
            resolved_next_step,
            auto_ncr_id,
        )?;
        let staged_qm_events = staging_store.into_staged()?;

        let plant_stream = plant_stream_id(&order.company, &order.plant);
        match outcome.verdict {
            InspectionVerdict::Pass => {
                let ev = self.make_envelope(
                    order.company.clone(),
                    order.plant.clone(),
                    &actor.id,
                    &plant_stream,
                    "mes.qa_passed",
                    serde_json::to_value(QaPassedPayload {
                        key: key.clone(),
                        station_id: input.station_id,
                        inspection_record_id: outcome.inspection.id.clone(),
                        gate: outcome.gate.clone(),
                        measured_at: input.measured_at,
                    })?,
                    input.git_commit.or(order.git_commit),
                );
                let mut batch = staged_qm_events;
                batch.push(ev);
                let appended = self.append_mes_expected(store, &plant_stream, &batch)?;
                quality.replay_from_store(store, None)?;
                self.gates.insert(key.clone(), outcome.gate.clone());
                self.gate_owners
                    .insert(key.clone(), (order.company.clone(), order.plant.clone()));
                if let Some(ex) = self.executions.get_mut(&key) {
                    ex.gate = outcome.gate.clone();
                }
                outcome.events = appended;
            }
            InspectionVerdict::Fail => {
                let ncr_id = outcome
                    .ncr
                    .as_ref()
                    .map(|n| n.id.clone())
                    .ok_or_else(|| ErpError::Storage("failed QA outcome missing NCR".into()))?;
                let intent = outcome.quarantine_intent.clone().ok_or_else(|| {
                    ErpError::Storage("failed QA outcome missing quarantine intent".into())
                })?;

                let pre_lock_status = self.executions.get(&key).map(|ex| ex.status);
                let updated_exec = if let Some(mut ex) = self.executions.get(&key).cloned() {
                    if ex.status == OperationExecutionStatus::Running {
                        if let Some(active) = ex.intervals.last_mut() {
                            let pause_at = if input.measured_at >= active.started_at {
                                input.measured_at
                            } else {
                                active.started_at
                            };
                            active.ended_at = Some(pause_at);
                            active.pause_reason = Some(format!("Auto-locked by {ncr_id}"));
                            ex.pauses.push(PauseSegment {
                                paused_at: pause_at,
                                resumed_at: None,
                                reason: format!("Auto-locked by {ncr_id}"),
                            });
                        }
                        ex.sync_phase_counters(None)?;
                    }
                    ex.status = OperationExecutionStatus::BlockedByNcr;
                    ex.gate = outcome.gate.clone();
                    Some(ex)
                } else {
                    None
                };

                let git_commit = input.git_commit.or(order.git_commit);
                let ev = self.make_envelope(
                    order.company.clone(),
                    order.plant.clone(),
                    &actor.id,
                    &plant_stream,
                    "mes.qa_failed_ncr_locked",
                    serde_json::to_value(QaFailedNcrLockedPayload {
                        key: key.clone(),
                        station_id: input.station_id.clone(),
                        inspection_record_id: outcome.inspection.id.clone(),
                        ncr_id,
                        gate: outcome.gate.clone(),
                        quarantine_intent: intent.clone(),
                        measured_at: input.measured_at,
                        updated_execution: updated_exec.clone(),
                        pre_lock_status,
                    })?,
                    git_commit.clone(),
                );
                let station_ev = self.make_envelope(
                    order.company.clone(),
                    order.plant.clone(),
                    &actor.id,
                    &plant_stream,
                    "mes.station_occupancy_released",
                    serde_json::to_value(StationOccupancyPayload {
                        station_id: input.station_id.clone(),
                        work_order_id: input.work_order_id.clone(),
                        routing_step_seq: input.routing_step_seq,
                        parent_serial: input.parent_serial.clone(),
                    })?,
                    git_commit,
                );
                let mut batch = staged_qm_events;
                batch.push(ev);
                batch.push(station_ev);
                let appended = self.append_mes_expected(store, &plant_stream, &batch)?;
                quality.replay_from_store(store, None)?;

                self.ncr_seq = next_seq;
                self.gates.insert(key.clone(), outcome.gate.clone());
                self.gate_owners
                    .insert(key.clone(), (order.company.clone(), order.plant.clone()));
                if let Some(prev) = pre_lock_status {
                    self.pre_lock_statuses.insert(key.clone(), prev);
                }
                if let Some(exec) = updated_exec {
                    self.executions.insert(key, exec);
                }
                if let Some(st) = self.stations.get_mut(&input.station_id)
                    && st.active_work_order.as_ref() == Some(&input.work_order_id)
                    && st.active_operation_seq == Some(input.routing_step_seq)
                {
                    st.active_work_order = None;
                    st.active_operation_seq = None;
                }
                self.dispatch_queue.set_status(
                    &input.station_id,
                    &input.work_order_id,
                    input.routing_step_seq,
                    QueueItemStatus::BlockedByQa,
                );
                self.quarantine_intents.push(intent);
                outcome.events = appended;
            }
        }

        Ok(outcome)
    }

    /// Evaluates a QA MRB disposition recorded on `ncr_id` in `quality` and unlocks the
    /// blocked operation gate for `UseAsIs`/`Rework` (or permanently rejects for `Scrap`/`ReturnToVendor`).
    #[allow(clippy::too_many_arguments)]
    pub fn unlock_after_mrb_disposition(
        &mut self,
        store: &dyn EventStore,
        quality: &QualityEngine,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        routing_step_seq: u32,
        parent_serial: Option<&SerialNo>,
        ncr_id: &NcrId,
        unlocked_at: DateTime<Utc>,
    ) -> ErpResult<MrbUnlockOutcome> {
        let order = self.work_orders.get(work_order_id).cloned().ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not registered in MES"))
        })?;
        bomcad_erp_core::Authorizer::check_any(
            actor,
            &[
                bomcad_erp_core::Permission::ManageQuality,
                bomcad_erp_core::Permission::ApproveEco,
                bomcad_erp_core::Permission::Admin,
            ],
            &order.company,
            Some(&order.plant),
        )?;

        let key = ExecutionKey::new(
            work_order_id.clone(),
            parent_serial.cloned(),
            routing_step_seq,
        );
        match self.gates.get(&key) {
            Some(OperationGate::BlockedByNcr(active_ncr)) if active_ncr == ncr_id => {}
            Some(other) => {
                return Err(ErpError::Validation(format!(
                    "operation {} step {} is not blocked by NCR '{}' (current gate: {:?})",
                    work_order_id, routing_step_seq, ncr_id, other
                )));
            }
            None => {
                return Err(ErpError::NotFound(format!(
                    "no QA gate recorded for work order '{}' step {}",
                    work_order_id, routing_step_seq
                )));
            }
        }

        let (disposition, new_gate) = evaluate_mrb_disposition_gate(quality, ncr_id)?;
        let event_type = match new_gate {
            OperationGate::UnlockedByMrb { .. } => "mes.mrb_gate_unlocked",
            _ => "mes.mrb_gate_rejected",
        };

        let plant_stream = plant_stream_id(&order.company, &order.plant);
        let ev = self.make_envelope(
            order.company.clone(),
            order.plant.clone(),
            &actor.id,
            &plant_stream,
            event_type,
            serde_json::to_value(MrbGateDecisionPayload {
                key: key.clone(),
                ncr_id: ncr_id.clone(),
                disposition,
                gate: new_gate.clone(),
                unlocked_at,
            })?,
            order.git_commit.clone(),
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev])?;
        self.gate_owners
            .insert(key.clone(), (order.company.clone(), order.plant.clone()));
        self.apply_mrb_gate_decision(key, new_gate.clone());

        Ok(MrbUnlockOutcome {
            ncr_id: ncr_id.clone(),
            disposition,
            gate: new_gate,
            events: appended,
        })
    }

    fn apply_mrb_gate_decision(&mut self, key: ExecutionKey, new_gate: OperationGate) {
        self.gates.insert(key.clone(), new_gate.clone());
        let pre_lock_status = self.pre_lock_statuses.remove(&key);
        if let Some(ex) = self.executions.get_mut(&key) {
            ex.gate = new_gate.clone();
            if matches!(new_gate, OperationGate::UnlockedByMrb { .. })
                && ex.status == OperationExecutionStatus::BlockedByNcr
            {
                let was_completed = pre_lock_status == Some(OperationExecutionStatus::Completed)
                    || ex.completed_at.is_some();
                if was_completed {
                    ex.status = OperationExecutionStatus::Completed;
                    self.dispatch_queue.set_status(
                        &ex.station_id,
                        &ex.work_order_id,
                        ex.routing_step_seq,
                        QueueItemStatus::Completed,
                    );
                } else {
                    ex.status = OperationExecutionStatus::Paused;
                    self.dispatch_queue.set_status(
                        &ex.station_id,
                        &ex.work_order_id,
                        ex.routing_step_seq,
                        QueueItemStatus::Paused,
                    );
                }
            }
        }
    }

    // ========================================================================
    // 5. Order Completion & Frozen As-Built Digital Twin Export
    // ========================================================================

    /// Verifies every executed step for `(work_order_id, parent_serial)` is completed with no
    /// open NCR locks, freezes the recursive [`bomcad_field::AsBuiltComponent`] tree, and emits
    /// `mes.as_built_frozen`.
    pub fn complete_unit_and_export_as_built(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: CompleteUnitHandoffInput,
    ) -> ErpResult<CompletedUnitHandoffOutcome> {
        let order = self
            .work_orders
            .get(&input.work_order_id)
            .cloned()
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "work order '{}' not registered in MES",
                    input.work_order_id
                ))
            })?;
        require_mes_permission(actor, &order.company, &order.plant)?;
        let freeze_key = (
            order.company.clone(),
            order.plant.clone(),
            input.parent_serial.clone(),
        );
        if self.frozen_as_built.contains_key(&freeze_key) {
            return Err(ErpError::Validation(format!(
                "as-built birth certificate for parent serial '{}' is already frozen and cannot be overwritten",
                input.parent_serial
            )));
        }
        self.ensure_not_blocked_by_ncr(&input.work_order_id, Some(&input.parent_serial), None)?;

        let unit_execs: Vec<&OperationExecution> = self
            .executions
            .values()
            .filter(|ex| {
                ex.work_order_id == input.work_order_id
                    && ex.company == order.company
                    && ex.plant == order.plant
                    && (ex.parent_serial.as_ref() == Some(&input.parent_serial)
                        || ex.parent_serial.is_none())
            })
            .collect();

        if unit_execs.is_empty() {
            return Err(ErpError::Validation(format!(
                "cannot export As-Built tree for '{}' on '{}': no executed operations recorded",
                input.parent_serial, input.work_order_id
            )));
        }

        for ex in &unit_execs {
            if ex.status != OperationExecutionStatus::Completed {
                return Err(ErpError::Validation(format!(
                    "cannot complete As-Built export for '{}': step {} is still {:?}",
                    input.parent_serial, ex.routing_step_seq, ex.status
                )));
            }
        }

        let as_built_root = self.genealogy.build_as_built_tree(
            &order.company,
            &order.plant,
            input.root_node_id,
            input.root_solid_names,
            order.part_id.clone(),
            order.revision.clone(),
            input.assembly_description,
            &input.parent_serial,
            input.parent_lot_id.clone(),
        )?;

        let mut total_labor = Decimal::ZERO;
        let mut total_machine = Decimal::ZERO;
        let mut total_target = Decimal::ZERO;
        let mut completed_steps = Vec::new();

        for ex in &unit_execs {
            total_labor = total_labor
                .checked_add(ex.actual_labor_minutes)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "total_actual_labor_minutes decimal overflow for '{}'",
                        input.parent_serial
                    ))
                })?;
            total_machine = total_machine
                .checked_add(ex.actual_machine_minutes)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "total_actual_machine_minutes decimal overflow for '{}'",
                        input.parent_serial
                    ))
                })?;
            let step_target = ex
                .setup_target_minutes
                .checked_add(ex.run_target_minutes)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "step {} target_total_minutes decimal overflow for '{}'",
                        ex.routing_step_seq, input.parent_serial
                    ))
                })?;
            total_target = total_target.checked_add(step_target).ok_or_else(|| {
                ErpError::Validation(format!(
                    "total_target_minutes decimal overflow for '{}'",
                    input.parent_serial
                ))
            })?;
            completed_steps.push(ex.routing_step_seq);
        }
        completed_steps.sort_unstable();
        completed_steps.dedup();

        let mut passed_inspection_ids = Vec::new();
        let mut resolved_ncr_ids = Vec::new();
        for (k, gate) in &self.gates {
            if k.work_order_id != input.work_order_id {
                continue;
            }
            let gate_matches_tenant = self
                .gate_owners
                .get(k)
                .is_some_and(|(c, p)| c == &order.company && p == &order.plant)
                || self
                    .executions
                    .get(k)
                    .is_some_and(|ex| ex.company == order.company && ex.plant == order.plant);
            if !gate_matches_tenant {
                continue;
            }
            if k.parent_serial.as_ref() != Some(&input.parent_serial) && k.parent_serial.is_some() {
                continue;
            }
            match gate {
                OperationGate::Unlocked {
                    inspection_record_id,
                    ..
                } => passed_inspection_ids.push(inspection_record_id.clone()),
                OperationGate::UnlockedByMrb { ncr_id, .. } => {
                    resolved_ncr_ids.push(ncr_id.clone());
                }
                _ => {}
            }
        }

        let handoff = CompletedUnitHandoff {
            work_order_id: order.id.clone(),
            company: order.company.clone(),
            plant: order.plant.clone(),
            parent_serial: input.parent_serial.clone(),
            parent_lot_id: input.parent_lot_id,
            part_id: order.part_id.clone(),
            revision: order.revision.clone(),
            as_built_root,
            total_actual_labor_minutes: total_labor,
            total_actual_machine_minutes: total_machine,
            total_target_minutes: total_target,
            overall_efficiency_pct: compute_efficiency_pct(total_target, total_labor),
            completed_steps,
            passed_inspection_ids,
            resolved_ncr_ids,
            completed_at: input.completed_at,
            completed_by: actor.id.clone(),
        };

        let plant_stream = plant_stream_id(&order.company, &order.plant);
        let ev = self.make_envelope(
            order.company.clone(),
            order.plant.clone(),
            &actor.id,
            &plant_stream,
            "mes.as_built_frozen",
            serde_json::to_value(AsBuiltFrozenPayload {
                handoff: handoff.clone(),
            })?,
            order.git_commit.clone(),
        );
        let appended = self.append_mes_expected(store, &plant_stream, &[ev])?;
        self.frozen_as_built.insert(freeze_key, handoff.clone());

        Ok(CompletedUnitHandoffOutcome {
            handoff,
            events: appended,
        })
    }

    // ========================================================================
    // 6. Deterministic Event Replay (`JsonlSqliteStore` / `InMemoryEventStore`)
    // ========================================================================

    /// Rebuilds the complete MES runtime state deterministically by replaying every `mes.*`
    /// event from `store`. Returns the number of MES events replayed.
    pub fn replay_from_store(
        &mut self,
        store: &dyn EventStore,
        company: Option<&CompanyCode>,
    ) -> ErpResult<usize> {
        let events = store.query(&EventFilter {
            company: company.cloned(),
            aggregate_type: Some("mes".to_string()),
            ..Default::default()
        })?;

        self.stations.clear();
        self.work_orders.clear();
        self.routings.clear();
        self.dispatch_queue.clear();
        self.executions.clear();
        self.gates.clear();
        self.gate_owners.clear();
        self.pre_lock_statuses.clear();
        self.quarantine_intents.clear();
        self.genealogy.clear();
        self.frozen_as_built.clear();
        self.ncr_seq = 0;
        self.last_event_ts = None;
        self.stream_versions.clear();

        for ev in &events {
            *self
                .stream_versions
                .entry(ev.aggregate_id.clone())
                .or_insert(0) += 1;
            self.last_event_ts = Some(match self.last_event_ts {
                Some(prev) if prev > ev.occurred_at => prev,
                _ => ev.occurred_at,
            });
            match ev.event_type.as_str() {
                "mes.station_registered" => {
                    let p: StationRegisteredPayload = serde_json::from_value(ev.payload.clone())?;
                    if p.station.company != ev.company
                        || ev.plant.as_ref() != Some(&p.station.plant)
                        || self.stations.contains_key(&p.station.station_id)
                    {
                        continue;
                    }
                    self.stations.insert(p.station.station_id.clone(), p.station);
                }
                "mes.station_logged_in" => {
                    let p: StationLoginPayload = serde_json::from_value(ev.payload.clone())?;
                    if let Some(st) = self.stations.get_mut(&p.station_id)
                        && st.company == ev.company
                        && ev.plant.as_ref() == Some(&st.plant)
                    {
                        st.active_operator = Some(p.operator_id);
                    }
                }
                "mes.station_logged_out" => {
                    let p: StationLogoutPayload = serde_json::from_value(ev.payload.clone())?;
                    let has_running = self.executions.values().any(|ex| {
                        ex.station_id == p.station_id
                            && ex.status == OperationExecutionStatus::Running
                    });
                    if !has_running
                        && let Some(st) = self.stations.get_mut(&p.station_id)
                        && st.company == ev.company
                        && ev.plant.as_ref() == Some(&st.plant)
                    {
                        st.active_operator = None;
                        st.active_work_order = None;
                        st.active_operation_seq = None;
                    }
                }
                "mes.work_order_registered" => {
                    let p: WorkOrderRegisteredPayload =
                        serde_json::from_value(ev.payload.clone())?;
                    if p.order.company != ev.company || ev.plant.as_ref() != Some(&p.order.plant) {
                        continue;
                    }
                    if self
                        .ensure_work_order_tenant_ownership(
                            &p.order.id,
                            &p.order.company,
                            &p.order.plant,
                            "replay work order registration",
                        )
                        .is_err()
                    {
                        continue;
                    }
                    if let Some(rtg) = p.routing {
                        self.routings.insert(
                            (
                                p.order.company.clone(),
                                p.order.plant.clone(),
                                rtg.id.clone(),
                            ),
                            rtg,
                        );
                    }
                    if matches!(
                        p.order.status,
                        WorkOrderStatus::Completed | WorkOrderStatus::Closed
                    ) {
                        self.dispatch_queue.mark_work_order_closed(&p.order.id);
                    }
                    self.work_orders.insert(p.order.id.clone(), p.order);
                }
                "mes.work_dispatched" => {
                    let p: WorkDispatchedPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let station_ok = self.stations.get(&p.station_id).is_some_and(|st| {
                        st.company == ev.company
                            && st.plant == *plant
                            && st.work_center_id == p.item.work_center_id
                    });
                    if !station_ok
                        || self
                            .ensure_work_order_tenant_ownership(
                                &p.item.work_order_id,
                                &ev.company,
                                plant,
                                "replay work dispatch",
                            )
                            .is_err()
                    {
                        continue;
                    }
                    self.dispatch_queue.enqueue(&p.station_id, p.item)?;
                }
                "mes.operation_started" | "mes.setup_started" => {
                    let p: OperationStartedPayload = serde_json::from_value(ev.payload.clone())?;
                    let key = p.execution.key();
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    if p.execution.company != ev.company || p.execution.plant != *plant {
                        continue;
                    }
                    let station_ok =
                        self.stations.get(&p.execution.station_id).is_some_and(|st| {
                            st.company == ev.company && st.plant == *plant
                        });
                    if !station_ok
                        || self
                            .ensure_work_order_tenant_ownership(
                                &key.work_order_id,
                                &ev.company,
                                plant,
                                "replay operation start",
                            )
                            .is_err()
                    {
                        continue;
                    }
                    let blocked = self
                        .ensure_not_blocked_by_ncr(
                            &key.work_order_id,
                            key.parent_serial.as_ref(),
                            Some(key.routing_step_seq),
                        )
                        .is_err();
                    let station_busy = self.executions.values().any(|ex| {
                        ex.station_id == p.execution.station_id
                            && ex.status == OperationExecutionStatus::Running
                    });
                    if !blocked && !station_busy && !self.executions.contains_key(&key) {
                        if let Some(st) = self.stations.get_mut(&p.execution.station_id) {
                            st.active_work_order = Some(p.execution.work_order_id.clone());
                            st.active_operation_seq = Some(p.execution.routing_step_seq);
                        }
                        self.dispatch_queue.set_status(
                            &p.execution.station_id,
                            &p.execution.work_order_id,
                            p.execution.routing_step_seq,
                            QueueItemStatus::InProgress,
                        );
                        self.executions.insert(key, p.execution);
                    }
                }
                "mes.setup_completed" => {
                    let p: SetupCompletedPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let station_ok = self.stations.get(&p.station_id).is_some_and(|st| {
                        st.company == ev.company && st.plant == *plant
                    });
                    let can_complete_setup = station_ok
                        && self.executions.get(&p.key).is_some_and(|ex| {
                            ex.company == ev.company
                                && ex.plant == *plant
                                && ex.station_id == p.station_id
                                && ex.status == OperationExecutionStatus::Running
                                && ex.active_phase == TimerPhase::Setup
                                && ex.intervals.last().is_some_and(|active| {
                                    active.ended_at.is_none()
                                        && p.completed_at >= active.started_at
                                })
                        });
                    if !can_complete_setup {
                        continue;
                    }
                    if let Some(ex) = self.executions.get_mut(&p.key) {
                        if let Some(active) = ex.intervals.last_mut() {
                            active.ended_at = Some(p.completed_at);
                        }
                        ex.setup_completed_at = Some(p.completed_at);
                        ex.status = OperationExecutionStatus::Paused;
                        ex.pauses.push(PauseSegment {
                            paused_at: p.completed_at,
                            resumed_at: None,
                            reason: "Setup completed; awaiting Run start".into(),
                        });
                        let _ = ex.sync_phase_counters(None);
                        ex.setup_elapsed_secs = p.setup_elapsed_secs;
                        ex.actual_setup_minutes = p.actual_setup_minutes;
                        ex.actual_labor_minutes = p.actual_labor_minutes;
                        ex.actual_machine_minutes = p.actual_machine_minutes;
                    }
                    if let Some(st) = self.stations.get_mut(&p.station_id)
                        && st.active_work_order.as_ref() == Some(&p.key.work_order_id)
                        && st.active_operation_seq == Some(p.key.routing_step_seq)
                    {
                        st.active_work_order = None;
                        st.active_operation_seq = None;
                    }
                    self.dispatch_queue.set_status(
                        &p.station_id,
                        &p.key.work_order_id,
                        p.key.routing_step_seq,
                        QueueItemStatus::Paused,
                    );
                }
                "mes.run_started" | "mes.unattended_spindle_started" => {
                    let p: PhaseTransitionPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let station_ok = self.stations.get(&p.station_id).is_some_and(|st| {
                        st.company == ev.company && st.plant == *plant
                    });
                    let can_transition = station_ok
                        && self.executions.get(&p.key).is_some_and(|ex| {
                            ex.company == ev.company
                                && ex.plant == *plant
                                && ex.station_id == p.station_id
                                && ex.completed_at.is_none()
                                && matches!(
                                    ex.status,
                                    OperationExecutionStatus::Running
                                        | OperationExecutionStatus::Paused
                                )
                        });
                    if !can_transition {
                        continue;
                    }
                    let blocked = self.executions.iter().any(|(k, ex)| {
                        k != &p.key
                            && ex.station_id == p.station_id
                            && ex.status == OperationExecutionStatus::Running
                    }) || self
                        .ensure_not_blocked_by_ncr(
                            &p.key.work_order_id,
                            p.key.parent_serial.as_ref(),
                            Some(p.key.routing_step_seq),
                        )
                        .is_err();
                    if !blocked {
                        if let Some(ex) = self.executions.get_mut(&p.key) {
                            if ex.status == OperationExecutionStatus::Running {
                                if let Some(active) = ex.intervals.last_mut() {
                                    active.ended_at = Some(p.started_at);
                                }
                            } else if let Some(last_pause) = ex.pauses.last_mut()
                                && last_pause.resumed_at.is_none()
                            {
                                last_pause.resumed_at = Some(p.started_at);
                            }
                            if p.setup_completed_at.is_some() {
                                ex.setup_completed_at = p.setup_completed_at;
                            }
                            ex.intervals.push(TimerInterval {
                                started_at: p.started_at,
                                ended_at: None,
                                operator_id: p.operator_id.clone(),
                                pause_reason: None,
                                phase: p.phase,
                            });
                            ex.active_phase = p.phase;
                            ex.status = OperationExecutionStatus::Running;
                            ex.operator_id = p.operator_id;
                            let _ = ex.sync_phase_counters(Some(p.started_at));
                        }
                        if let Some(st) = self.stations.get_mut(&p.station_id) {
                            st.active_work_order = Some(p.key.work_order_id.clone());
                            st.active_operation_seq = Some(p.key.routing_step_seq);
                        }
                        self.dispatch_queue.set_status(
                            &p.station_id,
                            &p.key.work_order_id,
                            p.key.routing_step_seq,
                            QueueItemStatus::InProgress,
                        );
                    }
                }
                "mes.operation_paused" => {
                    let p: OperationPausedPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let order_ok = self.work_orders.get(&p.key.work_order_id).is_none_or(|wo| {
                        wo.company == ev.company && wo.plant == *plant
                    });
                    let station_ok = self.stations.get(&p.station_id).is_some_and(|st| {
                        st.company == ev.company && st.plant == *plant
                    });
                    let can_pause = !p.reason.trim().is_empty()
                        && p.actual_labor_minutes >= Decimal::ZERO
                        && p.actual_machine_minutes >= Decimal::ZERO
                        && self.executions.get(&p.key).is_some_and(|ex| {
                            ex.company == ev.company
                                && ex.plant == *plant
                                && ex.station_id == p.station_id
                                && ex.status == OperationExecutionStatus::Running
                                && ex.intervals.last().is_some_and(|active| {
                                    active.ended_at.is_none() && p.paused_at >= active.started_at
                                })
                        });
                    if !order_ok || !station_ok || !can_pause {
                        continue;
                    }
                    if let Some(ex) = self.executions.get_mut(&p.key) {
                        if let Some(active) = ex.intervals.last_mut() {
                            active.ended_at = Some(p.paused_at);
                            active.pause_reason = Some(p.reason.clone());
                        }
                        ex.pauses.push(PauseSegment {
                            paused_at: p.paused_at,
                            resumed_at: None,
                            reason: p.reason,
                        });
                        ex.status = OperationExecutionStatus::Paused;
                        let _ = ex.sync_phase_counters(None);
                        ex.actual_labor_minutes = p.actual_labor_minutes;
                        ex.actual_machine_minutes = p.actual_machine_minutes;
                    }
                    if let Some(st) = self.stations.get_mut(&p.station_id)
                        && st.active_work_order.as_ref() == Some(&p.key.work_order_id)
                        && st.active_operation_seq == Some(p.key.routing_step_seq)
                    {
                        st.active_work_order = None;
                        st.active_operation_seq = None;
                    }
                    self.dispatch_queue.set_status(
                        &p.station_id,
                        &p.key.work_order_id,
                        p.key.routing_step_seq,
                        QueueItemStatus::Paused,
                    );
                }
                "mes.operation_resumed" => {
                    let p: OperationResumedPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let order_ok = self.work_orders.get(&p.key.work_order_id).is_none_or(|wo| {
                        wo.company == ev.company && wo.plant == *plant
                    });
                    let station_ok = self.stations.get(&p.station_id).is_some_and(|st| {
                        st.company == ev.company && st.plant == *plant
                    });
                    let can_resume = self.executions.get(&p.key).is_some_and(|ex| {
                        ex.company == ev.company
                            && ex.plant == *plant
                            && ex.station_id == p.station_id
                            && ex.completed_at.is_none()
                            && ex.status == OperationExecutionStatus::Paused
                            && ex
                                .pauses
                                .last()
                                .is_none_or(|last_pause| p.resumed_at >= last_pause.paused_at)
                    });
                    if !order_ok || !station_ok || !can_resume {
                        continue;
                    }
                    // Never allow a replayed `mes.operation_resumed` to bypass an active NCR lock,
                    // permanent MRB rejection, already-completed execution, or busy station.
                    let blocked = self.executions.values().any(|ex| {
                        ex.station_id == p.station_id
                            && ex.status == OperationExecutionStatus::Running
                    }) || self
                        .ensure_not_blocked_by_ncr(
                            &p.key.work_order_id,
                            p.key.parent_serial.as_ref(),
                            Some(p.key.routing_step_seq),
                        )
                        .is_err();
                    if !blocked {
                        if let Some(ex) = self.executions.get_mut(&p.key) {
                            if let Some(last_pause) = ex.pauses.last_mut() {
                                last_pause.resumed_at = Some(p.resumed_at);
                            }
                            let phase = ex.active_phase;
                            ex.intervals.push(TimerInterval {
                                started_at: p.resumed_at,
                                ended_at: None,
                                operator_id: p.operator_id.clone(),
                                pause_reason: None,
                                phase,
                            });
                            ex.status = OperationExecutionStatus::Running;
                            ex.operator_id = p.operator_id;
                        }
                        if let Some(st) = self.stations.get_mut(&p.station_id) {
                            st.active_work_order = Some(p.key.work_order_id.clone());
                            st.active_operation_seq = Some(p.key.routing_step_seq);
                        }
                        self.dispatch_queue.set_status(
                            &p.station_id,
                            &p.key.work_order_id,
                            p.key.routing_step_seq,
                            QueueItemStatus::InProgress,
                        );
                    }
                }
                "mes.operation_completed" => {
                    let p: OperationCompletedPayload = serde_json::from_value(ev.payload.clone())?;
                    let key = p.execution.key();
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    if p.execution.company != ev.company || p.execution.plant != *plant {
                        continue;
                    }
                    let order_ok = self.work_orders.get(&key.work_order_id).is_none_or(|wo| {
                        wo.company == ev.company && wo.plant == *plant
                    });
                    let station_ok =
                        self.stations.get(&p.execution.station_id).is_some_and(|st| {
                            st.company == ev.company && st.plant == *plant
                        });
                    if !order_ok || !station_ok {
                        continue;
                    }
                    // Require an existing Running or Paused execution with matching tenant & station,
                    // valid completed payload fields/intervals, and no active NCR / MRB rejection.
                    let payload_valid = p.execution.status == OperationExecutionStatus::Completed
                        && p.execution
                            .completed_at
                            .is_some_and(|c| c >= p.execution.started_at)
                        && p.execution.good_qty >= Decimal::ZERO
                        && p.execution.scrap_qty >= Decimal::ZERO
                        && p.execution
                            .good_qty
                            .checked_add(p.execution.scrap_qty)
                            .is_some()
                        && p.execution.actual_setup_minutes >= Decimal::ZERO
                        && p.execution.actual_run_minutes >= Decimal::ZERO
                        && p.execution.actual_labor_minutes >= Decimal::ZERO
                        && p.execution.actual_machine_minutes >= Decimal::ZERO
                        && !p.execution.intervals.is_empty()
                        && p.execution.intervals.iter().all(|i| i.ended_at.is_some())
                        && p.execution.elapsed_active_minutes(None).is_ok()
                        && p.execution.elapsed_paused_minutes(None).is_ok();
                    let can_complete = payload_valid
                        && self.executions.get(&key).is_some_and(|ex| {
                            ex.company == ev.company
                                && ex.plant == *plant
                                && ex.station_id == p.execution.station_id
                                && ex.completed_at.is_none()
                                && matches!(
                                    ex.status,
                                    OperationExecutionStatus::Running
                                        | OperationExecutionStatus::Paused
                                )
                        })
                        && self
                            .ensure_not_blocked_by_ncr(
                                &key.work_order_id,
                                key.parent_serial.as_ref(),
                                Some(key.routing_step_seq),
                            )
                            .is_ok();
                    if can_complete {
                        if let Some(st) = self.stations.get_mut(&p.execution.station_id)
                            && st.active_work_order.as_ref() == Some(&p.execution.work_order_id)
                            && st.active_operation_seq == Some(p.execution.routing_step_seq)
                        {
                            st.active_work_order = None;
                            st.active_operation_seq = None;
                        }
                        self.dispatch_queue.set_status(
                            &p.execution.station_id,
                            &p.execution.work_order_id,
                            p.execution.routing_step_seq,
                            QueueItemStatus::Completed,
                        );
                        let mut exec = p.execution;
                        if let Some(current_gate) = self.gates.get(&key) {
                            exec.gate = current_gate.clone();
                        }
                        self.executions.insert(key, exec);
                    }
                }
                "mes.genealogy_bound" => {
                    let p: GenealogyBoundPayload = serde_json::from_value(ev.payload.clone())?;
                    if p.link.company != ev.company || ev.plant.as_ref() != Some(&p.link.plant) {
                        continue;
                    }
                    let order_ok = self.work_orders.get(&p.link.work_order_id).is_some_and(|wo| {
                        wo.company == ev.company && ev.plant.as_ref() == Some(&wo.plant)
                    });
                    let ncr_ok = self
                        .ensure_not_blocked_by_ncr(
                            &p.link.work_order_id,
                            Some(&p.link.parent_serial),
                            p.link.routing_step_seq,
                        )
                        .is_ok();
                    let freeze_key = (
                        p.link.company.clone(),
                        p.link.plant.clone(),
                        p.link.parent_serial.clone(),
                    );
                    if !order_ok || !ncr_ok || self.frozen_as_built.contains_key(&freeze_key) {
                        continue;
                    }
                    self.genealogy.apply_replayed_link(p.link);
                }
                "mes.qa_passed" => {
                    let p: QaPassedPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let order_ok = self.work_orders.get(&p.key.work_order_id).is_some_and(|wo| {
                        wo.company == ev.company && wo.plant == *plant
                    });
                    let station_ok = self.stations.get(&p.station_id).is_some_and(|st| {
                        st.company == ev.company && st.plant == *plant
                    });
                    if !order_ok
                        || !station_ok
                        || !matches!(p.gate, OperationGate::Unlocked { .. })
                    {
                        continue;
                    }
                    // Never allow a replayed `mes.qa_passed` event to bypass an active WO-level,
                    // upstream-step, or same-step NCR lock or permanent MRB rejection.
                    let ncr_ok = self
                        .ensure_not_blocked_by_ncr(
                            &p.key.work_order_id,
                            p.key.parent_serial.as_ref(),
                            Some(p.key.routing_step_seq),
                        )
                        .is_ok();
                    let locked_or_rejected = matches!(
                        self.gates.get(&p.key),
                        Some(
                            OperationGate::BlockedByNcr(_)
                                | OperationGate::RejectedByMrb { .. }
                        )
                    );
                    if ncr_ok && !locked_or_rejected {
                        self.gates.insert(p.key.clone(), p.gate.clone());
                        self.gate_owners
                            .insert(p.key.clone(), (ev.company.clone(), plant.clone()));
                        if let Some(ex) = self.executions.get_mut(&p.key)
                            && ex.company == ev.company
                            && ex.plant == *plant
                        {
                            ex.gate = p.gate;
                        }
                    }
                }
                "mes.qa_failed_ncr_locked" => {
                    let p: QaFailedNcrLockedPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let order_ok = self.work_orders.get(&p.key.work_order_id).is_some_and(|wo| {
                        wo.company == ev.company && wo.plant == *plant
                    });
                    let station_ok = self.stations.get(&p.station_id).is_some_and(|st| {
                        st.company == ev.company && st.plant == *plant
                    });
                    if !order_ok
                        || !station_ok
                        || p.gate != OperationGate::BlockedByNcr(p.ncr_id.clone())
                    {
                        continue;
                    }
                    if self
                        .ensure_not_blocked_by_ncr(
                            &p.key.work_order_id,
                            p.key.parent_serial.as_ref(),
                            Some(p.key.routing_step_seq),
                        )
                        .is_err()
                        || matches!(
                            self.gates.get(&p.key),
                            Some(
                                OperationGate::BlockedByNcr(_)
                                    | OperationGate::RejectedByMrb { .. }
                            )
                        )
                    {
                        continue;
                    }
                    if let Some(ref exec) = p.updated_execution {
                        let existing_matches = self.executions.get(&p.key).is_some_and(|cur| {
                            cur.company == ev.company && cur.plant == *plant
                        });
                        if !existing_matches
                            || exec.company != ev.company
                            || exec.plant != *plant
                            || exec.key() != p.key
                            || exec.status != OperationExecutionStatus::BlockedByNcr
                            || exec.gate != p.gate
                        {
                            continue;
                        }
                    }
                    self.ncr_seq += 1;
                    self.gates.insert(p.key.clone(), p.gate.clone());
                    self.gate_owners
                        .insert(p.key.clone(), (ev.company.clone(), plant.clone()));
                    let prev_status = p
                        .pre_lock_status
                        .or_else(|| self.executions.get(&p.key).map(|ex| ex.status));
                    if let Some(prev) = prev_status {
                        self.pre_lock_statuses.insert(p.key.clone(), prev);
                    }
                    if let Some(exec) = p.updated_execution {
                        self.executions.insert(p.key.clone(), exec);
                    } else if let Some(ex) = self.executions.get_mut(&p.key)
                        && ex.company == ev.company
                        && ex.plant == *plant
                    {
                        ex.status = OperationExecutionStatus::BlockedByNcr;
                        ex.gate = p.gate;
                    }
                    if let Some(st) = self.stations.get_mut(&p.station_id)
                        && st.active_work_order.as_ref() == Some(&p.key.work_order_id)
                        && st.active_operation_seq == Some(p.key.routing_step_seq)
                    {
                        st.active_work_order = None;
                        st.active_operation_seq = None;
                    }
                    self.dispatch_queue.set_status(
                        &p.station_id,
                        &p.key.work_order_id,
                        p.key.routing_step_seq,
                        QueueItemStatus::BlockedByQa,
                    );
                    self.quarantine_intents.push(p.quarantine_intent);
                }
                "mes.mrb_gate_unlocked" | "mes.mrb_gate_rejected" => {
                    let p: MrbGateDecisionPayload = serde_json::from_value(ev.payload.clone())?;
                    let Some(plant) = ev.plant.as_ref() else {
                        continue;
                    };
                    let order_ok = self.work_orders.get(&p.key.work_order_id).is_some_and(|wo| {
                        wo.company == ev.company && wo.plant == *plant
                    });
                    let gate_matches_active_ncr = matches!(
                        self.gates.get(&p.key),
                        Some(OperationGate::BlockedByNcr(active)) if active == &p.ncr_id
                    );
                    let payload_gate_valid = match ev.event_type.as_str() {
                        "mes.mrb_gate_unlocked" => matches!(
                            &p.gate,
                            OperationGate::UnlockedByMrb { ncr_id, .. } if ncr_id == &p.ncr_id
                        ),
                        "mes.mrb_gate_rejected" => matches!(
                            &p.gate,
                            OperationGate::RejectedByMrb { ncr_id, .. } if ncr_id == &p.ncr_id
                        ),
                        _ => false,
                    };
                    if !order_ok || !gate_matches_active_ncr || !payload_gate_valid {
                        continue;
                    }
                    self.gate_owners
                        .insert(p.key.clone(), (ev.company.clone(), plant.clone()));
                    self.apply_mrb_gate_decision(p.key, p.gate);
                }
                "mes.as_built_frozen" => {
                    let p: AsBuiltFrozenPayload = serde_json::from_value(ev.payload.clone())?;
                    if p.handoff.company != ev.company
                        || ev.plant.as_ref() != Some(&p.handoff.plant)
                    {
                        continue;
                    }
                    let order_ok = self
                        .work_orders
                        .get(&p.handoff.work_order_id)
                        .is_some_and(|wo| {
                            wo.company == ev.company && ev.plant.as_ref() == Some(&wo.plant)
                        });
                    let ncr_ok = self
                        .ensure_not_blocked_by_ncr(
                            &p.handoff.work_order_id,
                            Some(&p.handoff.parent_serial),
                            None,
                        )
                        .is_ok();
                    let unit_execs: Vec<&OperationExecution> = self
                        .executions
                        .values()
                        .filter(|ex| {
                            ex.work_order_id == p.handoff.work_order_id
                                && ex.company == ev.company
                                && ex.plant == p.handoff.plant
                                && (ex.parent_serial.as_ref() == Some(&p.handoff.parent_serial)
                                    || ex.parent_serial.is_none())
                        })
                        .collect();
                    let execs_ok = !unit_execs.is_empty()
                        && unit_execs
                            .iter()
                            .all(|ex| ex.status == OperationExecutionStatus::Completed);
                    if !order_ok || !ncr_ok || !execs_ok {
                        continue;
                    }
                    let freeze_key = (
                        p.handoff.company.clone(),
                        p.handoff.plant.clone(),
                        p.handoff.parent_serial.clone(),
                    );
                    self.frozen_as_built.entry(freeze_key).or_insert(p.handoff);
                }
                _ => {}
            }
        }

        // Sync terminal `wo.completed` and `wo.closed` lifecycle transitions from `store` so
        // completed/closed WorkOrders never linger as open dispatchable operations after replay.
        let wo_events = store.query(&EventFilter {
            company: company.cloned(),
            aggregate_type: Some("wo".to_string()),
            ..Default::default()
        })?;
        for wev in &wo_events {
            let new_status = match wev.event_type.as_str() {
                "wo.completed" => Some(WorkOrderStatus::Completed),
                "wo.closed" => Some(WorkOrderStatus::Closed),
                _ => None,
            };
            if let Some(status) = new_status {
                let wo_id = WorkOrderId::new(wev.aggregate_id.clone());
                if let Some(wo) = self.work_orders.get_mut(&wo_id)
                    && wo.company == wev.company
                    && wev.plant.as_ref() == Some(&wo.plant)
                {
                    wo.status = status;
                    self.dispatch_queue.mark_work_order_closed(&wo_id);
                }
            }
        }

        Ok(events.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DispatchPriority;
    use bomcad_erp_core::{Currency, InMemoryEventStore, Role, StorageLocation, Unit};
    use bomcad_ops::{ComponentReservation, WorkCenterId, WorkOrderStatus};
    use chrono::NaiveDate;

    fn mes_actor(id: &str, company: &str, plant: &str) -> Actor {
        Actor {
            id: id.into(),
            display_name: id.into(),
            roles: vec![Role::ShopFloorOperator],
            allowed_companies: vec![CompanyCode::new(company)],
            allowed_plants: vec![PlantId::new(plant)],
        }
    }

    fn sample_wo(id: &str, company: &str, plant: &str) -> WorkOrder {
        WorkOrder {
            id: WorkOrderId::new(id),
            company: CompanyCode::new(company),
            plant: PlantId::new(plant),
            part_id: PartId::new("ASM-1"),
            revision: Revision::new("A"),
            routing_id: RoutingId::new("RTG-1"),
            status: WorkOrderStatus::Released,
            planned_qty: Qty::new(Decimal::ONE, Unit::Ea),
            completed_qty: Decimal::ZERO,
            scrapped_qty: Decimal::ZERO,
            planned_start: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            planned_due: NaiveDate::from_ymd_opt(2026, 4, 5).unwrap(),
            actual_start: None,
            actual_finish: None,
            wbs_id: None,
            git_commit: None,
            reservations: vec![ComponentReservation {
                part_id: PartId::new("COMP-A"),
                storage_location: StorageLocation::new("RAW1"),
                required_qty: Qty::new(Decimal::from(2), Unit::Ea),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: Decimal::from(10),
                backflush: false,
            }],
            confirmations: Vec::new(),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Decimal::from(50),
            wip_material_cost: Decimal::ZERO,
            wip_labor_cost: Decimal::ZERO,
            wip_machine_cost: Decimal::ZERO,
            wip_scrapped_cost: Decimal::ZERO,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        }
    }

    fn sample_queue_item(wo_id: &str, wc_id: &str) -> StationQueueItem {
        StationQueueItem {
            work_order_id: WorkOrderId::new(wo_id),
            routing_step_seq: 10,
            work_center_id: WorkCenterId::new(wc_id),
            part_id: PartId::new("ASM-1"),
            revision: Revision::new("A"),
            operation_description: "Assemble".into(),
            qty: Qty::new(Decimal::ONE, Unit::Ea),
            setup_target_minutes: Decimal::from(5),
            run_target_minutes: Decimal::from(15),
            priority: DispatchPriority::Normal,
            due_date: NaiveDate::from_ymd_opt(2026, 4, 5).unwrap(),
            scene_mesh_filename: Some("asm.mesh".into()),
            highlight_solids: vec!["housing".into()],
            fit_overlay_targets: Vec::new(),
            linked_guide: None,
            status: QueueItemStatus::Queued,
        }
    }

    #[test]
    fn rt4_p1_03_unregistered_wo_operations_survive_replay_and_cross_tenant_wo_hijack_blocked() {
        let store = InMemoryEventStore::new();
        let mut engine = MesEngine::new("mes-test");
        let admin = Actor::system_admin("admin");
        let us_op = mes_actor("us-op", "US01", "US-01");
        let de_op = mes_actor("de-op", "DE01", "DE-01");

        let st_us = StationId::new("ST-US-1");
        let st_de = StationId::new("ST-DE-1");
        engine
            .register_station(
                &store,
                &us_op,
                MesStation::new(
                    st_us.clone(),
                    "US01",
                    "US-01",
                    WorkCenterId::new("WC-1"),
                    "US Bench",
                    true,
                ),
            )
            .unwrap();
        engine
            .register_station(
                &store,
                &de_op,
                MesStation::new(
                    st_de.clone(),
                    "DE01",
                    "DE-01",
                    WorkCenterId::new("WC-1"),
                    "DE Bench",
                    true,
                ),
            )
            .unwrap();

        let t0 = Utc::now();
        engine.station_login(&store, &us_op, &st_us, t0).unwrap();

        // 1. Dispatched operation WITHOUT register_work_order must survive full replay!
        let unreg_wo = WorkOrderId::new("WO-UNREG-1");
        engine
            .dispatch_to_station(&store, &us_op, &st_us, sample_queue_item("WO-UNREG-1", "WC-1"))
            .unwrap();
        engine
            .start_operation(
                &store,
                &us_op,
                StartOperationInput {
                    station_id: st_us.clone(),
                    work_order_id: unreg_wo.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    started_at: t0 + Duration::minutes(1),
                    machine_ratio: None,
                },
            )
            .unwrap();
        engine
            .pause_operation(
                &store,
                &us_op,
                PauseOperationInput {
                    work_order_id: unreg_wo.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    paused_at: t0 + Duration::minutes(6),
                    reason: "tooling check".into(),
                },
            )
            .unwrap();
        engine
            .resume_operation(
                &store,
                &us_op,
                ResumeOperationInput {
                    work_order_id: unreg_wo.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    resumed_at: t0 + Duration::minutes(8),
                },
            )
            .unwrap();
        engine
            .complete_operation(
                &store,
                &us_op,
                CompleteOperationInput {
                    work_order_id: unreg_wo.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    completed_at: t0 + Duration::minutes(18),
                    good_qty: Decimal::ONE,
                    scrap_qty: Decimal::ZERO,
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: None,
                },
            )
            .unwrap();

        let mut replayed = MesEngine::new("mes-replay");
        replayed.replay_from_store(&store, None).unwrap();
        let key = ExecutionKey::new(unreg_wo.clone(), None, 10);
        let ex = replayed
            .execution(&key)
            .expect("unregistered-WO operation must be preserved across replay");
        assert_eq!(ex.status, OperationExecutionStatus::Completed);
        assert_eq!(ex.pauses.len(), 1);
        assert_eq!(ex.intervals.len(), 2);

        // 2. Existing-WO ownership enforced in live register_work_order AND dispatch_to_station!
        engine
            .register_work_order(&store, &us_op, sample_wo("WO-OWNED-US", "US01", "US-01"), None)
            .unwrap();
        let hijack_reg = engine.register_work_order(
            &store,
            &de_op,
            sample_wo("WO-OWNED-US", "DE01", "DE-01"),
            None,
        );
        assert!(
            matches!(hijack_reg, Err(ErpError::Validation(_))),
            "cross-company register_work_order hijack must fail, got {hijack_reg:?}"
        );
        let hijack_dispatch = engine.dispatch_to_station(
            &store,
            &admin,
            &st_de,
            sample_queue_item("WO-OWNED-US", "WC-1"),
        );
        assert!(
            matches!(hijack_dispatch, Err(ErpError::Validation(_))),
            "cross-company dispatch_to_station must fail, got {hijack_dispatch:?}"
        );
    }

    #[test]
    fn rt4_p1_03_frozen_as_built_rejects_post_freeze_genealogy_and_re_export() {
        let store = InMemoryEventStore::new();
        let mut engine = MesEngine::new("mes-freeze-test");
        let op = mes_actor("us-op", "US01", "US-01");
        let st_id = StationId::new("ST-US-1");
        let wo_id = WorkOrderId::new("WO-FRZ-1");
        let parent_sn = SerialNo::new("SN-FRZ-001");

        engine
            .register_station(
                &store,
                &op,
                MesStation::new(
                    st_id.clone(),
                    "US01",
                    "US-01",
                    WorkCenterId::new("WC-1"),
                    "US Bench",
                    true,
                ),
            )
            .unwrap();
        engine
            .register_work_order(&store, &op, sample_wo("WO-FRZ-1", "US01", "US-01"), None)
            .unwrap();
        let t0 = Utc::now();
        engine.station_login(&store, &op, &st_id, t0).unwrap();
        engine
            .dispatch_to_station(&store, &op, &st_id, sample_queue_item("WO-FRZ-1", "WC-1"))
            .unwrap();
        engine
            .start_operation(
                &store,
                &op,
                StartOperationInput {
                    station_id: st_id.clone(),
                    work_order_id: wo_id.clone(),
                    routing_step_seq: 10,
                    parent_serial: Some(parent_sn.clone()),
                    started_at: t0 + Duration::minutes(1),
                    machine_ratio: None,
                },
            )
            .unwrap();
        engine
            .bind_component_scan(
                &store,
                &op,
                &wo_id,
                &parent_sn,
                &PartId::new("COMP-A"),
                ChildLotOrSerial::Serial {
                    serial_no: SerialNo::new("CHILD-SN-1"),
                },
                Qty::new(Decimal::ONE, Unit::Ea),
                "comp_a_1",
            )
            .unwrap();
        engine
            .complete_operation(
                &store,
                &op,
                CompleteOperationInput {
                    work_order_id: wo_id.clone(),
                    routing_step_seq: 10,
                    parent_serial: Some(parent_sn.clone()),
                    completed_at: t0 + Duration::minutes(15),
                    good_qty: Decimal::ONE,
                    scrap_qty: Decimal::ZERO,
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: None,
                },
            )
            .unwrap();

        let handoff_input = CompleteUnitHandoffInput {
            work_order_id: wo_id.clone(),
            parent_serial: parent_sn.clone(),
            parent_lot_id: None,
            root_node_id: "root".into(),
            root_solid_names: vec!["housing".into()],
            assembly_description: "Test Assembly".into(),
            completed_at: t0 + Duration::minutes(20),
        };
        engine
            .complete_unit_and_export_as_built(&store, &op, handoff_input.clone())
            .unwrap();

        // Post-freeze component binding MUST be rejected!
        let post_bind = engine.bind_component_scan(
            &store,
            &op,
            &wo_id,
            &parent_sn,
            &PartId::new("COMP-A"),
            ChildLotOrSerial::Serial {
                serial_no: SerialNo::new("CHILD-SN-2"),
            },
            Qty::new(Decimal::ONE, Unit::Ea),
            "comp_a_2",
        );
        assert!(
            matches!(post_bind, Err(ErpError::Validation(ref msg)) if msg.contains("already frozen")),
            "expected frozen error on post-freeze bind, got {post_bind:?}"
        );

        // Re-exporting / overwriting an already-frozen parent_serial MUST be rejected!
        let re_export = engine.complete_unit_and_export_as_built(&store, &op, handoff_input);
        assert!(
            matches!(re_export, Err(ErpError::Validation(ref msg)) if msg.contains("already frozen")),
            "expected frozen error on duplicate export, got {re_export:?}"
        );
    }

    #[test]
    fn rt4_p2_p1_02_unregistered_wo_cross_tenant_hijack_and_replay_guard_alignment() {
        let store = InMemoryEventStore::new();
        let mut engine = MesEngine::new("mes-p2-test");
        let us_op = mes_actor("us-op", "US01", "US-01");
        let de_op = mes_actor("de-op", "DE01", "DE-01");
        let admin = Actor::system_admin("admin");

        let st_us = StationId::new("ST-US-1");
        let st_de = StationId::new("ST-DE-1");
        engine
            .register_station(
                &store,
                &us_op,
                MesStation::new(
                    st_us.clone(),
                    "US01",
                    "US-01",
                    WorkCenterId::new("WC-1"),
                    "US Bench",
                    true,
                ),
            )
            .unwrap();
        engine
            .register_station(
                &store,
                &de_op,
                MesStation::new(
                    st_de.clone(),
                    "DE01",
                    "DE-01",
                    WorkCenterId::new("WC-1"),
                    "DE Bench",
                    true,
                ),
            )
            .unwrap();

        let t0 = Utc::now();
        engine.station_login(&store, &us_op, &st_us, t0).unwrap();
        engine.station_login(&store, &de_op, &st_de, t0).unwrap();

        // 1. Tenant A dispatches & completes an UNREGISTERED WO (never called register_work_order).
        let unreg_wo = WorkOrderId::new("WO-UNREG-HIJACK");
        engine
            .dispatch_to_station(
                &store,
                &us_op,
                &st_us,
                sample_queue_item("WO-UNREG-HIJACK", "WC-1"),
            )
            .unwrap();
        engine
            .start_operation(
                &store,
                &us_op,
                StartOperationInput {
                    station_id: st_us.clone(),
                    work_order_id: unreg_wo.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    started_at: t0 + Duration::minutes(1),
                    machine_ratio: None,
                },
            )
            .unwrap();
        engine
            .complete_operation(
                &store,
                &us_op,
                CompleteOperationInput {
                    work_order_id: unreg_wo.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    completed_at: t0 + Duration::minutes(10),
                    good_qty: Decimal::ONE,
                    scrap_qty: Decimal::ZERO,
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: None,
                },
            )
            .unwrap();

        // Tenant B MUST NOT be able to register, dispatch, or start Tenant A's unregistered WO!
        let hijack_reg = engine.register_work_order(
            &store,
            &de_op,
            sample_wo("WO-UNREG-HIJACK", "DE01", "DE-01"),
            None,
        );
        assert!(
            matches!(hijack_reg, Err(ErpError::Validation(_))),
            "cross-tenant register_work_order on unregistered WO must fail, got {hijack_reg:?}"
        );
        let hijack_dispatch = engine.dispatch_to_station(
            &store,
            &admin,
            &st_de,
            sample_queue_item("WO-UNREG-HIJACK", "WC-1"),
        );
        assert!(
            matches!(hijack_dispatch, Err(ErpError::Validation(_))),
            "cross-tenant dispatch_to_station on unregistered WO must fail, got {hijack_dispatch:?}"
        );
        let hijack_start = engine.start_operation(
            &store,
            &de_op,
            StartOperationInput {
                station_id: st_de.clone(),
                work_order_id: unreg_wo.clone(),
                routing_step_seq: 20,
                parent_serial: None,
                started_at: t0 + Duration::minutes(11),
                machine_ratio: None,
            },
        );
        assert!(
            matches!(hijack_start, Err(ErpError::Validation(_))),
            "cross-tenant start_operation on unregistered WO must fail, got {hijack_start:?}"
        );

        // Even a dispatch-only (unstarted) unregistered WO in Tenant A blocks Tenant B takeover!
        engine
            .dispatch_to_station(
                &store,
                &us_op,
                &st_us,
                sample_queue_item("WO-DISP-ONLY", "WC-1"),
            )
            .unwrap();
        assert!(matches!(
            engine.register_work_order(
                &store,
                &de_op,
                sample_wo("WO-DISP-ONLY", "DE01", "DE-01"),
                None,
            ),
            Err(ErpError::Validation(_))
        ));

        // 2. Replay guard alignment:
        //    Register WO-RPL-1 under US01/US-01 and complete step 10.
        let wo_rpl = WorkOrderId::new("WO-RPL-1");
        let wo_rpl_obj = sample_wo("WO-RPL-1", "US01", "US-01");
        engine
            .register_work_order(&store, &us_op, wo_rpl_obj.clone(), None)
            .unwrap();
        engine
            .dispatch_to_station(&store, &us_op, &st_us, sample_queue_item("WO-RPL-1", "WC-1"))
            .unwrap();
        engine
            .start_operation(
                &store,
                &us_op,
                StartOperationInput {
                    station_id: st_us.clone(),
                    work_order_id: wo_rpl.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    started_at: t0 + Duration::minutes(12),
                    machine_ratio: None,
                },
            )
            .unwrap();
        let completed_out = engine
            .complete_operation(
                &store,
                &us_op,
                CompleteOperationInput {
                    work_order_id: wo_rpl.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    completed_at: t0 + Duration::minutes(20),
                    good_qty: Decimal::ONE,
                    scrap_qty: Decimal::ZERO,
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: None,
                },
            )
            .unwrap();

        let plant_stream = plant_stream_id(&CompanyCode::new("US01"), &PlantId::new("US-01"));
        let mut poison_ts = t0 + Duration::minutes(25);
        let mut next_poison = |event_type: &str, payload: serde_json::Value| {
            poison_ts += Duration::seconds(1);
            EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                "poison-writer",
                "poison-writer",
                "mes",
                &plant_stream,
                event_type,
                payload,
            )
            .with_occurred_at(poison_ts)
        };

        // 2a. Duplicate mes.station_registered must NOT overwrite existing ST-US-1!
        let dup_station_ev = next_poison(
            "mes.station_registered",
            serde_json::to_value(StationRegisteredPayload {
                station: MesStation::new(
                    st_us.clone(),
                    "US01",
                    "US-01",
                    WorkCenterId::new("WC-1"),
                    "HIJACKED STATION NAME",
                    false,
                ),
            })
            .unwrap(),
        );

        // 2b. mes.operation_paused on Completed step 10 must NOT revert Completed -> Paused!
        let key10 = ExecutionKey::new(wo_rpl.clone(), None, 10);
        let revert_pause_ev = next_poison(
            "mes.operation_paused",
            serde_json::to_value(OperationPausedPayload {
                key: key10.clone(),
                station_id: st_us.clone(),
                paused_at: t0 + Duration::minutes(26),
                reason: "poison revert".into(),
                actual_labor_minutes: Decimal::ONE,
                actual_machine_minutes: Decimal::ONE,
            })
            .unwrap(),
        );

        // 2c. mes.operation_completed for a non-existent step 99 must be ignored!
        let mut phantom_exec = completed_out.execution.clone();
        phantom_exec.routing_step_seq = 99;
        let phantom_complete_ev = next_poison(
            "mes.operation_completed",
            serde_json::to_value(OperationCompletedPayload {
                execution: phantom_exec,
            })
            .unwrap(),
        );

        // 2d. Lock step 20 with BlockedByNcr(NCR-1), permanently reject via RejectedByMrb,
        //     then attempt to unlock RejectedByMrb via mes.mrb_gate_unlocked, downgrade via
        //     mes.qa_failed_ncr_locked, pass downstream step 30 via mes.qa_passed, and bind
        //     genealogy via mes.genealogy_bound!
        let key20 = ExecutionKey::new(wo_rpl.clone(), None, 20);
        let ncr1 = NcrId::new("NCR-SCRAP-1");
        let dummy_intent = QuarantineMovementIntent {
            sap_movement_code: "322".into(),
            movement_type: bomcad_ledger::MovementType::MoveToQuarantine,
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            storage_location: StorageLocation::new("RAW1"),
            part_id: PartId::new("ASM-1"),
            revision: Revision::new("A"),
            qty: Qty::new(Decimal::ONE, Unit::Ea),
            lot_id: None,
            serial_no: None,
            work_order_id: wo_rpl.clone(),
            routing_step_seq: 20,
            ncr_id: ncr1.clone(),
            reason: "out of tolerance".into(),
            posting_date: NaiveDate::from_ymd_opt(2026, 4, 2).unwrap(),
            movement_request: bomcad_ledger::MovementRequest::move_to_quarantine(
                CompanyCode::new("US01"),
                PlantId::new("US-01"),
                StorageLocation::new("RAW1"),
                PartId::new("ASM-1"),
                Qty::new(Decimal::ONE, Unit::Ea),
                NaiveDate::from_ymd_opt(2026, 4, 2).unwrap(),
                "NCR-SCRAP-1",
            ),
        };
        let qa_fail_ev = next_poison(
            "mes.qa_failed_ncr_locked",
            serde_json::to_value(QaFailedNcrLockedPayload {
                key: key20.clone(),
                station_id: st_us.clone(),
                inspection_record_id: "INSP-FAIL-1".into(),
                ncr_id: ncr1.clone(),
                gate: OperationGate::BlockedByNcr(ncr1.clone()),
                quarantine_intent: dummy_intent.clone(),
                measured_at: t0 + Duration::minutes(27),
                updated_execution: None,
                pre_lock_status: None,
            })
            .unwrap(),
        );
        let mrb_reject_ev = next_poison(
            "mes.mrb_gate_rejected",
            serde_json::to_value(MrbGateDecisionPayload {
                key: key20.clone(),
                ncr_id: ncr1.clone(),
                disposition: Disposition::Scrap,
                gate: OperationGate::RejectedByMrb {
                    ncr_id: ncr1.clone(),
                    disposition: Disposition::Scrap,
                },
                unlocked_at: t0 + Duration::minutes(28),
            })
            .unwrap(),
        );
        let poison_unlock_ev = next_poison(
            "mes.mrb_gate_unlocked",
            serde_json::to_value(MrbGateDecisionPayload {
                key: key20.clone(),
                ncr_id: ncr1.clone(),
                disposition: Disposition::UseAsIs,
                gate: OperationGate::UnlockedByMrb {
                    ncr_id: ncr1.clone(),
                    disposition: Disposition::UseAsIs,
                    decided_by: "attacker".into(),
                    rework_routing_id: None,
                },
                unlocked_at: t0 + Duration::minutes(29),
            })
            .unwrap(),
        );
        let ncr2 = NcrId::new("NCR-DOWNGRADE-2");
        let poison_downgrade_ev = next_poison(
            "mes.qa_failed_ncr_locked",
            serde_json::to_value(QaFailedNcrLockedPayload {
                key: key20.clone(),
                station_id: st_us.clone(),
                inspection_record_id: "INSP-FAIL-2".into(),
                ncr_id: ncr2.clone(),
                gate: OperationGate::BlockedByNcr(ncr2.clone()),
                quarantine_intent: dummy_intent,
                measured_at: t0 + Duration::minutes(30),
                updated_execution: None,
                pre_lock_status: None,
            })
            .unwrap(),
        );
        let key30 = ExecutionKey::new(wo_rpl.clone(), Some(SerialNo::new("SN-RPL-1")), 30);
        let poison_qa_pass_ev = next_poison(
            "mes.qa_passed",
            serde_json::to_value(QaPassedPayload {
                key: key30.clone(),
                station_id: st_us.clone(),
                inspection_record_id: "INSP-BYPASS-30".into(),
                gate: OperationGate::Unlocked {
                    inspection_record_id: "INSP-BYPASS-30".into(),
                    unlocked_next_step_seq: None,
                },
                measured_at: t0 + Duration::minutes(31),
            })
            .unwrap(),
        );
        let poison_genealogy_ev = next_poison(
            "mes.genealogy_bound",
            serde_json::to_value(GenealogyBoundPayload {
                link: GenealogyLink {
                    work_order_id: wo_rpl.clone(),
                    company: CompanyCode::new("US01"),
                    plant: PlantId::new("US-01"),
                    parent_serial: SerialNo::new("SN-RPL-1"),
                    component_part: PartId::new("COMP-A"),
                    component_revision: Revision::new("A"),
                    component_description: "Comp A".into(),
                    child_lot_or_serial: ChildLotOrSerial::serial("SN-POISON-CHILD"),
                    qty: Qty::new(Decimal::ONE, Unit::Ea),
                    solid_name: "comp_a".into(),
                    station_id: Some(st_us.clone()),
                    routing_step_seq: Some(30),
                    firmware_version: None,
                    calibration_cert: None,
                    is_wear_part: false,
                    recommended_service_hours: None,
                    bound_by: "attacker".into(),
                    bound_at: t0 + Duration::minutes(32),
                },
            })
            .unwrap(),
        );

        store
            .append(&[
                dup_station_ev,
                revert_pause_ev,
                phantom_complete_ev,
                qa_fail_ev,
                mrb_reject_ev,
                poison_unlock_ev,
                poison_downgrade_ev,
                poison_qa_pass_ev,
                poison_genealogy_ev,
            ])
            .unwrap();

        let mut replayed = MesEngine::new("mes-replay-guard");
        replayed.replay_from_store(&store, None).unwrap();

        // Duplicate station_registered was rejected.
        let st = replayed.station(&st_us).unwrap();
        assert_eq!(st.display_name, "US Bench");
        assert_eq!(st.active_operator.as_deref(), Some("us-op"));

        // Completed -> Paused revert was rejected.
        let ex10 = replayed.execution(&key10).unwrap();
        assert_eq!(
            ex10.status,
            OperationExecutionStatus::Completed,
            "replay must NEVER revert Completed execution back to Paused"
        );

        // Phantom operation_completed without prior execution was rejected.
        assert!(
            replayed
                .execution(&ExecutionKey::new(wo_rpl.clone(), None, 99))
                .is_none(),
            "replay must reject mes.operation_completed for non-existent execution"
        );

        // RejectedByMrb was NEVER unlocked or downgraded back to BlockedByNcr!
        assert_eq!(
            replayed.operation_gate(&key20),
            Some(&OperationGate::RejectedByMrb {
                ncr_id: ncr1,
                disposition: Disposition::Scrap,
            }),
            "replay must NEVER unlock or downgrade RejectedByMrb"
        );

        // Downstream step 30 qa_passed & genealogy_bound blocked by upstream WO-level RejectedByMrb!
        assert!(
            replayed.operation_gate(&key30).is_none(),
            "replay must reject mes.qa_passed when upstream WO-level NCR/MRB blocks it"
        );
        assert!(
            replayed
                .genealogy_links_for_parent(&SerialNo::new("SN-RPL-1"))
                .is_empty(),
            "replay must reject mes.genealogy_bound when blocked by NCR/MRB"
        );
    }
}
