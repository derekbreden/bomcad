#![feature(proc_macro_hygiene)]

pub mod allocation;

#[path = "../crates/books/src/checks/lifecycle.rs"]
pub mod checks;
