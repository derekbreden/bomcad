//! Shop-floor MES kiosk stations, dispatch queues, step-specific 3D highlight solid lists,
//! and `bomcad-fit` clearance overlay targets.

use std::collections::BTreeMap;
use std::fmt;

use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, PartId, PlantId, Qty, Revision};
use bomcad_fit::{Kind as FitKind, Meant};
use bomcad_ops::{RoutingOperation, WorkCenterId, WorkOrder, WorkOrderId, WorkOrderStatus};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Unique identifier for a physical shop-floor MES station / kiosk (e.g., `STN-ASSY-01`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StationId(pub String);

impl StationId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for StationId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for StationId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for StationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Shop-floor MES kiosk or operator terminal bound to a [`WorkCenterId`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MesStation {
    pub station_id: StationId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub work_center_id: WorkCenterId,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_operator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_work_order: Option<WorkOrderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_operation_seq: Option<u32>,
    pub touch_kiosk_mode: bool,
}

impl MesStation {
    pub fn new(
        station_id: impl Into<StationId>,
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        work_center_id: impl Into<WorkCenterId>,
        display_name: impl Into<String>,
        touch_kiosk_mode: bool,
    ) -> Self {
        Self {
            station_id: station_id.into(),
            company: company.into(),
            plant: plant.into(),
            work_center_id: work_center_id.into(),
            display_name: display_name.into(),
            active_operator: None,
            active_work_order: None,
            active_operation_seq: None,
            touch_kiosk_mode,
        }
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.station_id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("station_id must not be empty".into()));
        }
        if self.company.as_str().trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "station '{}' company must not be empty",
                self.station_id
            )));
        }
        if self.plant.as_str().trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "station '{}' plant must not be empty",
                self.station_id
            )));
        }
        if self.work_center_id.as_str().trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "station '{}' work_center_id must not be empty",
                self.station_id
            )));
        }
        if self.display_name.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "station '{}' display_name must not be empty",
                self.station_id
            )));
        }
        Ok(())
    }

    pub fn is_logged_in(&self) -> bool {
        self.active_operator.is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.active_work_order.is_some()
    }
}

/// Dispatch priority governing queue ordering on a shop-floor station.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DispatchPriority {
    Critical = 0,
    Urgent = 1,
    High = 2,
    #[default]
    Normal = 3,
    Low = 4,
}

impl DispatchPriority {
    pub fn rank(self) -> u8 {
        self as u8
    }
}

/// Live queue lifecycle state of a dispatched routing operation on a station.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueueItemStatus {
    #[default]
    Queued,
    InProgress,
    Paused,
    BlockedByQa,
    Completed,
}

/// Step-specific `bomcad-fit` clearance overlay specification linking mating 3D solids
/// to their design fit intent (`Fixed` / `Sliding` / `Press` / `Clear`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepFitSpec {
    pub fit_id: String,
    pub label: String,
    /// Solid selectors (names or `#index`) for side `a` (the moving / installed part).
    pub moving_solids: Vec<String>,
    /// Solid selectors (names or `#index`) for side `b` (the mating housing / bore / seat).
    pub mating_solids: Vec<String>,
    /// Optional obstacle solid selectors checked when `required_travel_mm` is set.
    #[serde(default)]
    pub surrounding_solids: Vec<String>,
    pub kind: FitKind,
    /// Optional explicit clearance range `[min_mm, max_mm]`; `None` uses `kind.gap()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_gap_mm: Option<[f64; 2]>,
    /// Optional explicit pull/assembly vector `[x, y, z]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_direction: Option<[f64; 3]>,
    /// Optional minimum free assembly travel along pull direction, in mm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_travel_mm: Option<f64>,
    /// Optional guard band (mm) around tolerance boundaries that triggers `Amber` warning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amber_margin_mm: Option<f64>,
}

impl StepFitSpec {
    pub fn new(
        fit_id: impl Into<String>,
        label: impl Into<String>,
        moving_solids: Vec<String>,
        mating_solids: Vec<String>,
        kind: FitKind,
    ) -> Self {
        Self {
            fit_id: fit_id.into(),
            label: label.into(),
            moving_solids,
            mating_solids,
            surrounding_solids: Vec::new(),
            kind,
            target_gap_mm: None,
            pull_direction: None,
            required_travel_mm: None,
            amber_margin_mm: None,
        }
    }

    pub fn with_target_gap(mut self, min_mm: f64, max_mm: f64) -> Self {
        self.target_gap_mm = Some([min_mm, max_mm]);
        self
    }

    pub fn with_pull_direction(mut self, dir: [f64; 3]) -> Self {
        self.pull_direction = Some(dir);
        self
    }

    pub fn with_required_travel(mut self, travel_mm: f64) -> Self {
        self.required_travel_mm = Some(travel_mm);
        self
    }

    pub fn with_surroundings(mut self, solids: Vec<String>) -> Self {
        self.surrounding_solids = solids;
        self
    }

    pub fn with_amber_margin(mut self, margin_mm: f64) -> Self {
        self.amber_margin_mm = Some(margin_mm);
        self
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.fit_id.trim().is_empty() {
            return Err(ErpError::Validation("step fit_id must not be empty".into()));
        }
        if self.moving_solids.is_empty() || self.mating_solids.is_empty() {
            return Err(ErpError::Validation(format!(
                "step fit '{}' must specify at least one moving_solid and one mating_solid",
                self.fit_id
            )));
        }
        if let Some([lo, hi]) = self.target_gap_mm
            && (!lo.is_finite() || hi.is_nan() || lo > hi)
        {
            return Err(ErpError::Validation(format!(
                "step fit '{}' has invalid target_gap_mm [{lo}, {hi}]",
                self.fit_id
            )));
        }
        if let Some(m) = self.amber_margin_mm
            && (!m.is_finite() || m < 0.0)
        {
            return Err(ErpError::Validation(format!(
                "step fit '{}' amber_margin_mm must be finite and non-negative",
                self.fit_id
            )));
        }
        Ok(())
    }

    pub fn to_meant(&self) -> Meant {
        Meant {
            kind: self.kind,
            gap: self.target_gap_mm,
            pull: self.pull_direction,
            travel: self.required_travel_mm,
        }
    }
}

/// Single dispatched routing operation in a station's work queue, linked directly to its
/// 3D `.mesh` scene, highlighted assembly solids, and `bomcad-fit` clearance overlay targets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StationQueueItem {
    pub work_order_id: WorkOrderId,
    pub part_id: PartId,
    pub revision: Revision,
    pub qty: Qty,
    pub priority: DispatchPriority,
    pub due_date: NaiveDate,
    pub routing_step_seq: u32,
    pub operation_description: String,
    pub work_center_id: WorkCenterId,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_target_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_target_minutes: Decimal,
    /// Linked 3D assembly `.mesh` filename rendered on the shop-floor kiosk tablet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_mesh_filename: Option<String>,
    /// Exact 3D solid names highlighted for this routing step.
    #[serde(default)]
    pub highlight_solids: Vec<String>,
    /// Step-specific `bomcad-fit` clearance overlay targets evaluated live on the tablet.
    #[serde(default)]
    pub fit_overlay_targets: Vec<StepFitSpec>,
    /// Optional work instruction / print plate / CNC program link from [`RoutingOperation`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_guide: Option<String>,
    pub status: QueueItemStatus,
}

impl StationQueueItem {
    /// Builds a [`StationQueueItem`] directly from a [`WorkOrder`] and [`RoutingOperation`],
    /// computing total run target minutes (`run_minutes_per_unit * planned_qty`).
    #[allow(clippy::too_many_arguments)]
    pub fn from_work_order_step(
        order: &WorkOrder,
        op: &RoutingOperation,
        priority: DispatchPriority,
        scene_mesh_filename: Option<String>,
        highlight_solids: Vec<String>,
        fit_overlay_targets: Vec<StepFitSpec>,
    ) -> Self {
        Self {
            work_order_id: order.id.clone(),
            part_id: order.part_id.clone(),
            revision: order.revision.clone(),
            qty: order.planned_qty,
            priority,
            due_date: order.planned_due,
            routing_step_seq: op.seq,
            operation_description: op.description.clone(),
            work_center_id: op.work_center_id.clone(),
            setup_target_minutes: op.setup_minutes,
            run_target_minutes: op.run_minutes_per_unit * order.planned_qty.value,
            scene_mesh_filename,
            highlight_solids,
            fit_overlay_targets,
            linked_guide: op.linked_plate_or_guide.clone(),
            status: QueueItemStatus::Queued,
        }
    }

    pub fn total_target_minutes(&self) -> Decimal {
        self.setup_target_minutes + self.run_target_minutes
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.work_order_id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("queue item work_order_id must not be empty".into()));
        }
        if self.qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "queue item {} op {} qty must be positive",
                self.work_order_id, self.routing_step_seq
            )));
        }
        if self.setup_target_minutes < Decimal::ZERO || self.run_target_minutes < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "queue item {} op {} target minutes cannot be negative",
                self.work_order_id, self.routing_step_seq
            )));
        }
        if let Some(mesh) = &self.scene_mesh_filename
            && mesh.trim().is_empty()
        {
            return Err(ErpError::Validation(
                "scene_mesh_filename must not be blank when specified".into(),
            ));
        }
        for spec in &self.fit_overlay_targets {
            spec.validate()?;
        }
        Ok(())
    }
}

/// Composite lookup key for a dispatched queue item on a station.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct QueueKey {
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
}

impl QueueKey {
    pub fn new(
        station_id: impl Into<StationId>,
        work_order_id: impl Into<WorkOrderId>,
        routing_step_seq: u32,
    ) -> Self {
        Self {
            station_id: station_id.into(),
            work_order_id: work_order_id.into(),
            routing_step_seq,
        }
    }
}

/// Deterministic shop-floor dispatch queue indexed by station, work order, and step sequence.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DispatchQueue {
    items: BTreeMap<QueueKey, StationQueueItem>,
}

impl DispatchQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&mut self, station_id: &StationId, item: StationQueueItem) -> ErpResult<()> {
        item.validate()?;
        let key = QueueKey::new(station_id.clone(), item.work_order_id.clone(), item.routing_step_seq);
        self.items.insert(key, item);
        Ok(())
    }

    pub fn get(
        &self,
        station_id: &StationId,
        work_order_id: &WorkOrderId,
        routing_step_seq: u32,
    ) -> Option<&StationQueueItem> {
        self.items.get(&QueueKey::new(
            station_id.clone(),
            work_order_id.clone(),
            routing_step_seq,
        ))
    }

    pub fn get_mut(
        &mut self,
        station_id: &StationId,
        work_order_id: &WorkOrderId,
        routing_step_seq: u32,
    ) -> Option<&mut StationQueueItem> {
        self.items.get_mut(&QueueKey::new(
            station_id.clone(),
            work_order_id.clone(),
            routing_step_seq,
        ))
    }

    pub fn set_status(
        &mut self,
        station_id: &StationId,
        work_order_id: &WorkOrderId,
        routing_step_seq: u32,
        status: QueueItemStatus,
    ) {
        if let Some(item) = self.get_mut(station_id, work_order_id, routing_step_seq) {
            item.status = status;
        }
    }

    /// Returns all queue items for `station_id` ordered deterministically by:
    /// 1. `priority` (Critical -> Low),
    /// 2. earliest `due_date`,
    /// 3. `work_order_id`,
    /// 4. `routing_step_seq`.
    pub fn ordered_for_station(&self, station_id: &StationId) -> Vec<&StationQueueItem> {
        let mut list: Vec<&StationQueueItem> = self
            .items
            .iter()
            .filter(|(k, _)| &k.station_id == station_id)
            .map(|(_, v)| v)
            .collect();
        list.sort_by(|a, b| {
            a.priority
                .rank()
                .cmp(&b.priority.rank())
                .then_with(|| a.due_date.cmp(&b.due_date))
                .then_with(|| a.work_order_id.cmp(&b.work_order_id))
                .then_with(|| a.routing_step_seq.cmp(&b.routing_step_seq))
        });
        list
    }

    /// Returns all non-completed queue items for a work center in dispatch priority order.
    pub fn open_for_work_center(&self, work_center_id: &WorkCenterId) -> Vec<(&StationId, &StationQueueItem)> {
        let mut list: Vec<(&StationId, &StationQueueItem)> = self
            .items
            .iter()
            .filter(|(_, v)| &v.work_center_id == work_center_id && v.status != QueueItemStatus::Completed)
            .map(|(k, v)| (&k.station_id, v))
            .collect();
        list.sort_by(|(_, a), (_, b)| {
            a.priority
                .rank()
                .cmp(&b.priority.rank())
                .then_with(|| a.due_date.cmp(&b.due_date))
                .then_with(|| a.work_order_id.cmp(&b.work_order_id))
                .then_with(|| a.routing_step_seq.cmp(&b.routing_step_seq))
        });
        list
    }

    /// Picks the highest-priority `Queued` item waiting at `station_id`.
    pub fn next_ready_for_station(&self, station_id: &StationId) -> Option<&StationQueueItem> {
        self.ordered_for_station(station_id)
            .into_iter()
            .find(|item| item.status == QueueItemStatus::Queued)
    }

    /// Returns all queue items for `station_id` excluding items whose work order is
    /// [`WorkOrderStatus::Completed`] or [`WorkOrderStatus::Closed`].
    pub fn ordered_for_station_excluding_closed(
        &self,
        station_id: &StationId,
        work_orders: &BTreeMap<WorkOrderId, WorkOrder>,
    ) -> Vec<&StationQueueItem> {
        self.ordered_for_station(station_id)
            .into_iter()
            .filter(|item| !is_work_order_terminal(work_orders, &item.work_order_id))
            .collect()
    }

    /// Returns only open (non-completed) dispatchable items for `station_id` whose parent
    /// [`WorkOrder`] is NOT `Completed` or `Closed`.
    pub fn open_for_station(
        &self,
        station_id: &StationId,
        work_orders: &BTreeMap<WorkOrderId, WorkOrder>,
    ) -> Vec<&StationQueueItem> {
        self.ordered_for_station(station_id)
            .into_iter()
            .filter(|item| {
                item.status != QueueItemStatus::Completed
                    && !is_work_order_terminal(work_orders, &item.work_order_id)
            })
            .collect()
    }

    /// Returns all open (non-completed) dispatchable items for `work_center_id` whose parent
    /// [`WorkOrder`] is NOT `Completed` or `Closed`.
    pub fn open_for_work_center_with_orders(
        &self,
        work_center_id: &WorkCenterId,
        work_orders: &BTreeMap<WorkOrderId, WorkOrder>,
    ) -> Vec<(&StationId, &StationQueueItem)> {
        self.open_for_work_center(work_center_id)
            .into_iter()
            .filter(|(_, item)| !is_work_order_terminal(work_orders, &item.work_order_id))
            .collect()
    }

    /// Picks the highest-priority `Queued` item waiting at `station_id` whose parent
    /// [`WorkOrder`] is NOT `Completed` or `Closed`.
    pub fn next_ready_for_station_with_orders(
        &self,
        station_id: &StationId,
        work_orders: &BTreeMap<WorkOrderId, WorkOrder>,
    ) -> Option<&StationQueueItem> {
        self.open_for_station(station_id, work_orders)
            .into_iter()
            .find(|item| item.status == QueueItemStatus::Queued)
    }

    /// Marks all queued/active items for `work_order_id` as [`QueueItemStatus::Completed`] when
    /// the work order transitions to `Completed` or `Closed`.
    pub fn mark_work_order_closed(&mut self, work_order_id: &WorkOrderId) {
        for item in self.items.values_mut() {
            if &item.work_order_id == work_order_id {
                item.status = QueueItemStatus::Completed;
            }
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

fn is_work_order_terminal(
    work_orders: &BTreeMap<WorkOrderId, WorkOrder>,
    work_order_id: &WorkOrderId,
) -> bool {
    work_orders.get(work_order_id).is_some_and(|wo| {
        matches!(
            wo.status,
            WorkOrderStatus::Completed | WorkOrderStatus::Closed
        )
    })
}
