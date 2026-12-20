//! General ledger and cost accounting in the universal journal.
//!
//! Provides:
//! - [`gl`]: Industrial [`ChartOfAccounts`], Universal Journal posting & reversal, and fiscal period
//!   lifecycle with [`Checkpoint`](bomcad_erp_core::Checkpoint) snapshots.
//! - [`subledger`]: AP & AR invoice/payment/receipt subledgers, open-item tracking, aging reports,
//!   and automatic Realized FX Gain/Loss (`6100`).
//! - [`fx`]: Period-end foreign-currency balance revaluation (`6110`) with optional next-period
//!   auto-reversal and period-average FX rate calculation.
//! - [`costing`]: Multi-level BOM + routing Standard Cost Rollup (`CK11N`/`CK40N`) and inventory
//!   standard-cost revaluation variance posting.
//! - [`payroll`]: Payroll journal-import boundary across cost centers into `5300` + liability/cash.
//! - [`statements`]: Trial Balance, Income Statement, Balance Sheet, Cash Flow Statement, and WBS
//!   Project Margin.
//! - [`consolidation`]: Multi-entity IAS 21 / ASC 830 group consolidation with CTA (`3200`) and
//!   automated intercompany AR/AP & Revenue/COGS eliminations + unmatched residual flagging.

#![cfg_attr(not(test), deny(clippy::float_arithmetic, clippy::unwrap_used))]

pub mod consolidation;
pub mod costing;
pub mod fx;
pub mod gl;
pub mod payroll;
pub mod sap_hana;
pub mod statements;
pub mod subledger;

pub use consolidation::*;
pub use costing::*;
pub use fx::*;
pub use gl::*;
pub use payroll::*;
pub use statements::*;
pub use subledger::*;
