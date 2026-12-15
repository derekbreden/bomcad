//! VoltTrack Motion Systems models a year at plants in Omaha, Weil am Rhein and Monterrey.
//!
//! [run_simulation] produces the fiscal close, CAD models, trading documents and event
//! history. [seed_volttrack_tenant] builds a company a team can open and plan from.

pub mod cad;
pub mod compliance_gen;
pub mod docs_gen;
pub mod live_seed;
pub mod operations;
pub mod sap;
pub mod sim;
pub mod types;

pub use docs_gen::GeneratedPdfDoc;
pub use live_seed::{
    PlantStockBucketTotals, VOLTTRACK_BREAKDOWN_ORDER_ID, VoltTrackEntityCounts,
    VoltTrackHydratedMrp, VoltTrackSeedConfig, VoltTrackSeedSummary, hydrate_volttrack_mrp,
    seed_volttrack_into_db, seed_volttrack_tenant,
};
pub use operations::{
    GeneratedWireFile, MaintenanceSnapshot, MesDispatchedItemView, MesSnapshot,
    MesStationOverlayRecord, OperationsSnapshot, WireSnapshot, WmsSnapshot,
};
pub use sim::run_simulation;
pub use types::{
    ComplianceRecord, EcoMeshPair, EntityCloseSummary, ErpStateSnapshot, FieldPickSummary,
    FiscalYearSummary, SimulationConfig, SimulationReport,
};
