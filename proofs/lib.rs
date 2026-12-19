#![feature(proc_macro_hygiene)]

pub mod allocation;

#[path = "../crates/books/src/checks/lifecycle.rs"]
pub mod checks;

#[path = "../crates/finance/src/elimination.rs"]
pub mod elimination;

#[path = "../crates/erp-core/src/calendar/period.rs"]
pub mod period;
