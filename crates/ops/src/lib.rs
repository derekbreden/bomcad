//! Shop-floor operations: work centers, routings, production orders, kitting, backflushing,
//! operation confirmations, scrap accounting, and balanced WIP/Labor/Overhead/Variance postings.

pub mod costing;
pub mod engine;
pub mod op_flow;
pub mod routing;
pub mod service;
mod transfer_ops;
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
pub use op_flow::{
    ConfirmedOpSlot, ExpandedLotSupply, OP_FLOW_SCALE, OpFlowError, OpFlowSlot, TransferredOpSlot,
    apply_confirm, apply_remake, apply_transfer, input_available, op_flow_error, scale_qty,
    unscale_qty,
};
pub use routing::{
    Routing, RoutingId, RoutingOperation, SubcontractOperation, SubcontractRoutingOperation,
};
pub use service::op_snapshots::WorkOrderOperationSnapshot;
pub use work_center::{WorkCenter, WorkCenterExtensions, WorkCenterId, WorkCenterKind};
pub use work_order::{
    ComponentReservation, ExecutionOwnership, KitIssueLine, OperationConfirmation,
    OperationConfirmationInput, OperationTransfer, OperationTransferInput, OrderTimeSummary,
    OutsideProcessReceiptInput, OutsideProcessRecord, OutsideProcessSendInput, RemnantReturnInput,
    RemnantReturnRecord, ReplacementMaterialInput, ReplacementMaterialRequirement,
    ScrapAndRemakeInput, ScrapCategory, ScrapRemakeRecord, WorkOrder, WorkOrderCancellation,
    WorkOrderEcoHold, WorkOrderId, WorkOrderRemakeSummary, WorkOrderRescheduleRecord,
    WorkOrderStatus,
};
