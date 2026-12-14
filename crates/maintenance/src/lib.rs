//! Plant Maintenance (SAP PM) engine wired directly into `bomcad-ops` Work Centers
//! and `bomcad-mrp` Finite-Capacity APS scheduling.
//!
//! Covers:
//! - [`equipment`]: [`Equipment`] master records, status lifecycle, and monotonic runtime/cycle
//!   meter tracking ([`MeterReading`]).
//! - [`pm_plan`]: Dual- and multi-trigger Preventive Maintenance plans ([`PmPlan`], [`PmTrigger`])
//!   supporting calendar intervals, runtime hours, cycle counts, and `CombinedFirstDue` evaluation
//!   with checklists and required spare parts.
//! - [`order`]: [`MaintenanceOrder`] execution (`Scheduled`, `InProgress`, `WaitingParts`,
//!   `Completed`, `Cancelled`), spare-part reservations & consumption, technician labor booking,
//!   and balanced GL absorption (`DR 5210 Machine Overhead / CR 1300 Inventory + CR 5200 Labor`).
//! - [`aps_bridge`]: [`WorkCenterOutage`] export, [`apply_outages_to_aps_config`], and
//!   [`simulate_breakdown_ctp_impact`] calling real `bomcad_mrp::schedule_finite_capacity`.
//! - [`registry`]: Event-sourced [`MaintenanceRegistry`] persisting `pm.*` events into any
//!   `EventStore` backend (`InMemoryEventStore`, `JsonlSqliteStore`, etc.) with deterministic
//!   [`MaintenanceRegistry::replay`].

pub mod aps_bridge;
pub mod equipment;
pub mod order;
pub mod pm_plan;
pub mod registry;
pub mod service;

pub use aps_bridge::{
    apply_outages_to_aps_config, simulate_breakdown_ctp_impact, BreakdownCtpImpact,
    DelayedProductionOrder, WorkCenterOutage,
};
pub use equipment::{
    Equipment, EquipmentCategory, EquipmentCriticality, EquipmentId, EquipmentStatus, MeterReading,
};
pub use order::{
    CompleteMaintenanceOrderInput, CreateMaintenanceOrderInput, IssuedSpareRecord,
    MaintenanceLaborEntry, MaintenanceLaborInput, MaintenanceOrder, MaintenanceOrderId,
    MaintenanceOrderKind, MaintenanceOrderStatus, ReportBreakdownInput, SparePartIssueInput,
    SparePartReservation,
};
pub use pm_plan::{ChecklistTask, PmDueEvaluation, PmPlan, PmPlanId, PmTrigger, PmTriggerReason};
pub use registry::{
    active_work_center_outages, active_work_center_outages_for_work_centers, EquipmentOutcome,
    MaintenanceOrderOutcome, MaintenanceRegistry, MeterReadingOutcome, PmEvaluationOutcome,
    PmPlanOutcome,
};
