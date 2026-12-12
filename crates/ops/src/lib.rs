//! Shop-floor operations: work centers, routings, production orders, kitting, backflushing,
//! operation confirmations, scrap accounting, and balanced WIP/Labor/Overhead/Variance postings.

pub mod engine;
pub mod routing;
pub mod work_center;
pub mod work_order;

pub use engine::{CompleteOrderInput, CreateWorkOrderInput, OpsEngine, WorkOrderOutcome};
pub use routing::{Routing, RoutingId, RoutingOperation};
pub use work_center::{WorkCenter, WorkCenterId, WorkCenterKind};
pub use work_order::{
    ComponentReservation, KitIssueLine, OperationConfirmation, OperationConfirmationInput,
    OrderTimeSummary, WorkOrder, WorkOrderId, WorkOrderStatus,
};
