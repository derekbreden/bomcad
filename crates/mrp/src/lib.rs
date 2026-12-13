//! High-performance multi-plant time-phased SAP PP MRP II (`MD04` / `MD07`),
//! combined BOM + STO (`SOBSL=40`) Low-Level Code explosion, discrete lot sizing,
//! multi-level pegging, closed-loop finite-capacity APS scheduling, live-store What-If
//! simulation, and a `rayon`-parallel batch & multi-plant engine.

pub mod aps;
pub mod bom;
pub mod engine;
pub mod fast_engine;
pub mod md07;
pub mod model;
pub mod sap_extensions;
pub mod what_if;

pub use aps::{
    run_closed_loop_mrp_aps, schedule_finite_capacity, ApsConfig, ApsSchedule, CapacityException,
    CapacityExceptionKind, ClosedLoopPlan, DailyOpAllocation, MaterialWaitConstraint, OrderCtp,
    PmBreakdownOutage, ScheduledOperation, WorkCenterDayLoad, WorkCenterLoadSummary,
};
pub use bom::{BomEdge, CompactBom, MultiPlantBom, MultiPlantDagEdge, MultiPlantEdgeKind, PlantBomEdge};
pub use engine::{
    apply_lot_sizing, apply_lot_sizing_lots, filter_mrp_output_by_plant, run_mrp, run_mrp_v2,
};
pub use fast_engine::{
    run_fast_multiplant_mrp, run_fast_multiplant_mrp_v2, FastBomEdge, FastBucketEvent,
    FastLotSizing, FastMrpEngine, FastMrpResult, FastPart, FastPlannedOrder, MILLI_SCALE,
};
pub use md07::{build_md07_cockpit, sap_exception_group_for, Md07ActionPriority, Md07Cockpit, Md07Row};
pub use model::{
    DemandSource, DependentReservation, DiscontinuationTransfer, ForecastConsumption,
    IndependentDemand, LotSizingRule, MakeOrBuy, MakeOrBuyV2, Md04ElementKind, Md04List, Md04Row,
    MrpException, MrpExceptionKind, MrpInput, MrpOutput, MrpPart, MrpPartProfile, MrpPartV2,
    MrpType, MrpV2Input, PeggingLink, PlannedOrder, PlannedOrderKind, PlanningSegment,
    PlanningStrategy, PlantPartKey, RescheduledReceipt, RootPegChain, ScheduledReceipt,
    SubcontractPlannedOrder, SupplySource, DEFAULT_RESCHEDULING_HORIZON_DAYS,
};
pub use what_if::{
    hydrate_mrp_input_from_store, hydrate_scenario_from_store, BomChangeDelta,
    CapacityBottleneckDelta, DelayedRootOrder, MrpDiff, StoreHydration, WhatIfDelta, WhatIfResult,
    WhatIfScenario,
};
