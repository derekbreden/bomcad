//! VoltTrack Motion Systems — 3-Plant Global Industrial OEM Digital Twin & Full 12-Month
//! Fiscal-Year Chaos Simulator (`US01` Omaha USD S/4, `DE01` Weil am Rhein EUR S/4,
//! `MX01` Monterrey MXN SAP Business One).
//!
//! Generates a complete, 100% real, reconciled BOMCAD Horizon 4 enterprise workspace:
//! - Watertight parametric 3D `.mesh` assemblies (`cad/*.mesh`), `bomcad.toml`, and `parts.json`
//! - Full 12-month ACID `SqliteWalServerStore` (`server.sqlite`) with zero-variance subledger-to-GL
//!   and multi-currency USD consolidated statements + automatic intercompany eliminations
//! - Real `xmllint` + `jsonschema` + OpenSSL validated 7-country compliance packages (`compliance/*`)
//! - Real printable PDFs & PDF/A-3b Hybrid Factur-X invoice (`docs/*.pdf`)
//! - Real WMS (`wms.*`), 3D MES (`mes.*`), Plant Maintenance (`pm.*`), and EDI X12 / SAP IDoc (`wire/*`)
//! - Real SAP S/4HANA + SAP Business One CSV extracts & 6-category shadow anomaly audit (`sap/*`)
//! - Canonical operational snapshots (`state/erp_state.json` & `state/phase2_state.json`)

pub mod cad;
pub mod compliance_gen;
pub mod docs_gen;
pub mod phase2_gen;
pub mod sap;
pub mod sim;
pub mod types;
pub mod v2_seed;

pub use docs_gen::GeneratedPdfDoc;
pub use phase2_gen::{
    GeneratedWireFile, MaintenancePhase2Snapshot, MesDispatchedItemView, MesPhase2Snapshot,
    MesStationOverlayRecord, Phase2StateSnapshot, WirePhase2Snapshot, WmsPhase2Snapshot,
};
pub use sim::run_simulation;
pub use types::{
    ComplianceRecord, EcoMeshPair, EntityCloseSummary, ErpStateSnapshot, FieldPickSummary,
    FiscalYearSummary, SimulationConfig, SimulationReport,
};
pub use v2_seed::{
    PlantStockBucketTotals, VOLTTRACK_V2_BREAKDOWN_ORDER_ID, VoltTrackV2EntityCounts,
    VoltTrackV2HydratedMrp, VoltTrackV2SeedConfig, VoltTrackV2SeedSummary,
    hydrate_volttrack_v2_mrp, seed_volttrack_v2_into_db, seed_volttrack_v2_tenant,
};
