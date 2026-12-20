//! Small-business Books: a company's checkbook, bills, invoices, banking, assets, tax and
//! reports, kept in its workspace.
//!
//! Every financial entry posts through [`bomcad_finance::FinanceEngine`] and every stock movement
//! through [`bomcad_ledger::LedgerService`] into the workspace's store ([`BooksWorkspace`]).

#![cfg_attr(not(test), deny(clippy::float_arithmetic, clippy::unwrap_used))]

pub mod accounts;
pub mod ag_domain;
pub mod assets_loans;
pub mod banking;
pub mod builds_sales;
mod cash_plan;
pub mod checks;
pub mod crm_service;
pub mod dispatch;
pub mod export_zip;
pub mod finance_service;
pub mod pdf;
pub mod purchasing;
pub mod receipts;
pub mod reports;
pub mod tax_payroll;
pub mod types;
pub mod verify;
mod verify_digest;
pub mod workspace;

pub use accounts::*;
pub use ag_domain::*;
pub use assets_loans::*;
pub use banking::*;
pub use builds_sales::*;
pub use checks::*;
pub use crm_service::*;
pub use dispatch::{dispatch_json, is_read_only_books_op};
pub use export_zip::*;
pub use pdf::{company_branding_from_workspace, is_live_payment_url, render_domestic_invoice_pdf};
pub use purchasing::*;
pub use receipts::*;
pub use reports::*;
pub use tax_payroll::*;
pub use types::*;
pub use verify::*;
pub use workspace::*;

#[cfg(test)]
mod accounting;

#[cfg(test)]
#[path = "../../../proofs/model.rs"]
mod model;
