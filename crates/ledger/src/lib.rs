//! Double-entry inventory movements and valuation (MATDOC and ACDOCA).
//!
//! Provides:
//! - 7-dimensional [`StockKey`] and SAP special stock buckets ([`StockBucket`]: Unrestricted,
//!   Project Q-Stock `1330`, Quarantine `1340`, In-Transit `1390`, Blocked)
//! - Exact fixed-point inventory valuation ([`ValuationMethod`]: FIFO cost layers, Moving Average,
//!   and Standard Cost with Purchase Price Variance `5100`, Manufacturing Usage Variance `5110`,
//!   and Scrap/Cycle-Count Variance `5120`)
//! - Full SAP MATDOC movement vocabulary ([`MovementType`]: 101, 261, 101-WO, 311, 301, 641,
//!   101-STO, 601, 551, 701/702, 322, 321, Reserve, Unreserve, Reversal)
//! - Atomic event + Universal Journal posting ([`LedgerService::post_movement`],
//!   [`LedgerService::reverse_movement`]) with RBAC enforcement (`Permission::PostStock`) and
//!   UoM conversion via `Qty::convert_to`
//! - Deterministic replay projection ([`StockLedger::project`]) proving exact `0.00` subledger-to-GL
//!   reconciliation across `1300`+`1310`+`1320`+`1330`+`1340`+`1390`, plus full forward/backward
//!   lot and serial genealogy ([`StockLedger::trace_lot`], [`StockLedger::trace_serial`]).

#![cfg_attr(not(test), deny(clippy::float_arithmetic, clippy::unwrap_used))]

pub mod inventory_service;
pub mod projection;
pub mod remnants;
pub mod service;
pub mod types;
mod work_order_wip;

pub use projection::*;
pub use remnants::*;
pub use service::*;
pub use types::*;
