//! High-performance time-phased MRP (`MD04`), Low-Level Code (LLC) BOM explosion,
//! multi-level pegging, finite-capacity APS scheduling, branchable What-If simulation,
//! and a 100,000-SKU / 1,000,000-BOM-line `rayon`-parallel batch engine.

pub mod aps;
pub mod bom;
pub mod engine;
pub mod fast_engine;
pub mod model;
pub mod what_if;

pub use aps::{
    schedule_finite_capacity, ApsConfig, ApsSchedule, CapacityException, CapacityExceptionKind,
    DailyOpAllocation, OrderCtp, ScheduledOperation, WorkCenterDayLoad, WorkCenterLoadSummary,
};
pub use bom::{BomEdge, CompactBom};
pub use engine::{apply_lot_sizing, run_mrp};
pub use fast_engine::{
    FastBomEdge, FastBucketEvent, FastLotSizing, FastMrpEngine, FastMrpResult, FastPart,
    FastPlannedOrder, MILLI_SCALE,
};
pub use model::{
    DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, Md04ElementKind, Md04List, Md04Row,
    MrpException, MrpExceptionKind, MrpInput, MrpOutput, MrpPart, PeggingLink, PlannedOrder,
    PlannedOrderKind, RootPegChain, ScheduledReceipt, SupplySource,
};
pub use what_if::{
    BomChangeDelta, CapacityBottleneckDelta, DelayedRootOrder, MrpDiff, WhatIfDelta, WhatIfResult,
    WhatIfScenario,
};
