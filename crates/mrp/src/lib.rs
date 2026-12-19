//! High-performance multi-plant time-phased SAP PP MRP II (`MD04` / `MD07`),
//! combined BOM + STO (`SOBSL=40`) Low-Level Code explosion, discrete lot sizing,
//! multi-level pegging, closed-loop finite-capacity APS scheduling, live-store What-If
//! simulation, and a `rayon`-parallel batch & multi-plant engine.

mod allocation;
pub mod aps;
mod aps_overlap;
pub mod bom;
pub mod engine;
pub mod fast_engine;
pub mod md07;
pub mod model;
mod plant;
pub use plant::scrap_fraction;
pub mod sap_extensions;
pub mod what_if;

pub use aps::{
    run_closed_loop_mrp_aps, schedule_finite_capacity, ApsConfig, ApsSchedule, CapacityException,
    CapacityExceptionKind, ClosedLoopPlan, DailyOpAllocation, MaterialWaitConstraint, OrderCtp,
    PmBreakdownOutage, ScheduledOperation, WorkCenterDayLoad, WorkCenterLoadSummary,
};
pub use bom::{BomEdge, CompactBom, MultiPlantBom, MultiPlantDagEdge, MultiPlantEdgeKind, PlantBomEdge};
pub use engine::{
    apply_lot_sizing, apply_lot_sizing_lots, apply_lot_sizing_policy, apply_lot_sizing_policy_lots,
    filter_mrp_output_by_plant, round_up_to_multiple, run_mrp, run_mrp_v2,
    trace_supply_to_root_demands,
};
pub use fast_engine::{
    run_fast_multiplant_mrp, run_fast_multiplant_mrp_v2, FastBomEdge, FastBucketEvent,
    FastLotSizing, FastMrpEngine, FastMrpResult, FastPart, FastPlannedOrder, MILLI_SCALE,
};
pub use md07::{build_md07_cockpit, sap_exception_group_for, Md07ActionPriority, Md07Cockpit, Md07Row};
pub use model::{
    BatchExpiryExclusion, ByProductPlannedReceipt, DemandSource, DependentReservation,
    DiscontinuationTransfer, ForecastConsumption, IndependentDemand, LotSizingPolicy,
    LotSizingRule, MakeOrBuy, MakeOrBuyV2, Md04ElementKind, Md04List, Md04Row, MrpException,
    MrpExceptionKind, MrpInput, MrpOutput, MrpPart, MrpPartProfile, MrpPartV2, MrpType, MrpV2Input,
    PeggingLink, PlannedOrder, PlannedOrderKind, PlanningSegment, PlanningStrategy, PlantPartKey,
    ReservationSource, RescheduledReceipt, RootPegChain, ScheduledReceipt, SubcontractPlannedOrder, SupplyPeggingLink,
    SupplyRef, SupplySource, DEFAULT_RESCHEDULING_HORIZON_DAYS,
};
pub use sap_extensions::{filter_valid_batches_with_mhdrz, is_batch_valid_on_with_mhdrz};
pub use what_if::{
    apply_what_if_deltas_v2, hydrate_mrp_input_from_store, hydrate_scenario_from_store,
    run_what_if_v2_diff, run_what_if_v2_diff_with_aps, BomChangeDelta, CapacityBottleneckDelta,
    DelayedRootOrder, MrpDiff, StoreHydration, WhatIfDelta, WhatIfResult, WhatIfScenario,
};
