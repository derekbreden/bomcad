//! Shop-floor operations: work centers, routings, production orders, kitting, backflushing,
//! operation confirmations, scrap accounting, and balanced WIP/Labor/Overhead/Variance postings.

pub mod costing;
pub mod engine;
pub mod routing;
pub mod service;
pub mod work_center;
pub mod work_order;

pub use costing::{
    compute_job_costing_sheet, compute_job_costing_sheet_with_breakdown,
    compute_job_costing_sheet_with_quote, JobCostElementVariances, JobCostingSheet,
    JobMaterialCostLine, QuotedCostBreakdown,
};
pub use engine::{
    CompleteOrderInput, CreateWorkOrderInput, OpsEngine, ScrapRemakeOutcome, WorkOrderOutcome,
};
pub use routing::{
    Routing, RoutingId, RoutingOperation, SubcontractOperation, SubcontractRoutingOperation,
};
pub use work_center::{WorkCenter, WorkCenterExtensions, WorkCenterId, WorkCenterKind};
pub use work_order::{
    ComponentReservation, KitIssueLine, OperationConfirmation, OperationConfirmationInput,
    OrderTimeSummary, OutsideProcessReceiptInput, OutsideProcessRecord, OutsideProcessSendInput,
    RemnantReturnInput, RemnantReturnRecord, ReplacementMaterialInput,
    ReplacementMaterialRequirement, ScrapAndRemakeInput, ScrapRemakeRecord, WorkOrder,
    WorkOrderCancellation, WorkOrderEcoHold, WorkOrderId, WorkOrderRemakeSummary,
    WorkOrderRescheduleRecord, WorkOrderStatus,
};
