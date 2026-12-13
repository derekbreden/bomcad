//! SAP R/3 & S/4HANA importer/exporter, SAP Business One (B1) regional-island federator,
//! and automated 6-category shadow-diff anomaly detector for BOMCAD Horizon 4.
//!
//! Modules:
//! - [`s4`]: Strongly-typed CSV & JSON parsers/writers for SAP R/3 & S/4HANA tables
//!   (`MARA`, `MARC`, `MARD`, `MBEW`, `STKO`/`STPO`, `PLKO`/`PLPO`, `EKKO`/`EKPO`, `AFKO`,
//!   `VBAK`/`VBAP`, `MB51`, `ACDOCA`, and `LOVC` → AVC migration).
//! - [`b1`]: Strongly-typed CSV & JSON parsers/writers for SAP Business One regional-island tables
//!   (`OITM`, `OITT`/`ITT1`, `OCRD`, `ORDR`/`RDR1`, `OPOR`/`POR1`, `OJDT`/`JDT1`, `OITW`,
//!   `OIGN`/`OIGE`).
//! - [`audit`]: Automated shadow-diff anomaly detector catching Dirty Master Data, Drifted &
//!   Broken BOMs, CAD ↔ ERP Drift, B1 ↔ S/4 Intercompany Re-Keying Breaks, GR/IR &
//!   Inventory-to-GL Breaks, and Blind Regional B1 ATP Gaps with exact [`RescueTransferPlan`]s.
//! - [`federate`]: Multi-entity federation into a single canonical BOMCAD [`EventStore`] +
//!   [`UnifiedEntityGraph`] and S/4HANA CSV round-trip exporter ([`export_to_sap_s4_csv`]).

pub mod audit;
pub mod b1;
pub mod error;
pub mod federate;
pub mod hana;
pub mod ltmc;
pub mod s4;
mod serde_helpers;

pub use audit::*;
pub use b1::*;
pub use error::{SapBridgeError, SapBridgeResult};
pub use federate::*;
pub use ltmc::*;
pub use s4::*;
