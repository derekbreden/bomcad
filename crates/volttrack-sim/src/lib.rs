//! VoltTrack Motion Systems — 3-Plant Global Industrial OEM Digital Twin & Full 12-Month
//! Fiscal-Year Chaos Simulator (`US01` Omaha USD S/4, `DE01` Weil am Rhein EUR S/4,
//! `MX01` Monterrey MXN SAP Business One).
//!
//! Generates a complete, 100% real, reconciled BOMCAD Horizon 4 enterprise workspace:
//! - Watertight parametric 3D `.mesh` assemblies (`cad/*.mesh`), `bomcad.toml`, and `parts.json`
//! - Full 12-month ACID `SqliteWalServerStore` (`server.sqlite`) with zero-variance subledger-to-GL
//!   and multi-currency USD consolidated statements + automatic intercompany eliminations
//! - Real `xmllint` + OpenSSL CSD validated compliance packages (`compliance/*`)
//! - Real SAP S/4HANA + SAP Business One CSV extracts & 6-category shadow anomaly audit (`sap/*`)
//! - Canonical operational state snapshot (`state/erp_state.json`) matching `SERVER-API-CONTRACT.md` §3

pub mod cad;
pub mod compliance_gen;
pub mod sap;
pub mod sim;
pub mod types;

pub use sim::run_simulation;
pub use types::{
    ComplianceRecord, EcoMeshPair, EntityCloseSummary, ErpStateSnapshot, FieldPickSummary,
    FiscalYearSummary, SimulationConfig, SimulationReport,
};
