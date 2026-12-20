//! Zero-dependency, Verus-verified ERP laws for Bomcad.
//!
//! Every module in this crate operates on exact integer minor units and exports
//! proof-carrying types whose fields can only be constructed by verified
//! functions. Outer crates handle decimals, currencies, storage, and workflows,
//! then pass through these choke points before persisting state.

#![forbid(unsafe_code)]
#![cfg_attr(all(not(test), not(verus_only)), deny(clippy::float_arithmetic, clippy::unwrap_used))]
#![cfg_attr(verus_only, feature(proc_macro_hygiene))]

pub mod allocation;
pub mod checks;
pub mod consolidation;
pub mod fifo;
pub mod journal;
pub mod op_flow;
pub mod period;
pub mod reservation;
pub mod settlement;
pub mod tax_payroll;
