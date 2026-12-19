//! 3D Shop-Floor Manufacturing Execution System (MES) for BOMCAD.
//!
//! Provides:
//! - Shop-floor kiosk stations & priority dispatch queues linked to 3D `.mesh` scenes,
//!   step highlight solids, and `bomcad-fit` clearance targets ([`station`])
//! - Live start/pause/resume/complete labor & machine timer execution with efficiency tracking,
//!   RBAC enforcement, and real `bomcad-fit` 3D step clearance overlays ([`execution`])
//! - Barcode serial & lot genealogy capture with BOM verification, duplicate-serial prevention,
//!   and frozen [`bomcad_field::AsBuiltComponent`] tree handoff ([`genealogy`])
//! - In-process QA tolerance evaluation against [`bomcad_quality::InspectionPlan`] with automatic
//!   [`bomcad_quality::Ncr`] creation, [`OperationGate::BlockedByNcr`] locking, SAP `322`
//!   quarantine movement intents, and QA MRB disposition unlocks ([`in_process_qa`])
//! - Unified event-sourced [`MesEngine`] with deterministic `mes.*` event replay ([`engine`]).

pub mod engine;
pub mod execution;
pub mod external_erp;
pub mod genealogy;
pub mod in_process_qa;
pub mod oee;
pub mod service;
pub mod station;

pub use engine::{
    CompleteUnitHandoffInput, CompletedUnitHandoff, CompletedUnitHandoffOutcome, FrozenAsBuiltView,
    MesEngine,
};
pub use execution::{
    ClearanceOverlayItem, ClearanceTrafficLight, ClockAction, CompleteOperationInput,
    CompleteOperationWithWipOutcome, CompleteSetupInput, ExecutionKey, FitOverlayState,
    MAX_MACHINE_RATIO, OperationExecution, OperationExecutionOutcome, OperationExecutionStatus,
    PauseOperationInput, PauseSegment, ResumeOperationInput, StartOperationInput, StartRunInput,
    StartSetupInput, StartUnattendedSpindleInput, StepClearanceOverlay, TimerInterval, TimerPhase,
    compute_step_3d_clearance_overlay, compute_step_3d_clearance_overlay_prepared,
    require_mes_permission,
};
pub use external_erp::{
    ExternalOutboxEntry, MachineEventRecordedPayload, OutboxAckPayload, OutboxDeliveryStatus,
    OutboxEventKind, load_machine_events, project_external_outbox,
};
pub use genealogy::{
    ChildLotOrSerial, ComponentScanMetadata, GenealogyBindOutcome, GenealogyLink,
    GenealogyRegistry, SerialBindingOwner,
};
pub use in_process_qa::{
    MrbUnlockOutcome, OperationGate, QuarantineMovementIntent, StationMeasurementInput,
    StationQaOutcome, caliper_measurement_mm, hipot_measurement_volts, torque_measurement_nm,
};
pub use oee::{
    CategoryParetoRow, DowntimeCategory, MachineEventRecord, MachineEventState, OeeQueryFilter,
    OeeReport, ReasonCatalog, ReasonCatalogEntry, ScrapCategory, SixBigLoss, SixBigLossRow,
    WorkCenterOeeRow, compute_oee_report,
};
pub use station::{
    DispatchPriority, DispatchQueue, MesStation, QueueItemStatus, QueueKey, StationId,
    StationQueueItem, StepFitSpec,
};
