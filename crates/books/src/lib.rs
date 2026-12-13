//! Small-business Books engine and portable per-customer private SQLite company vaults.
//!
//! Every financial entry posts through [`bomcad_finance::FinanceEngine`] and every stock/build/
//! shipment posts through [`bomcad_ledger::LedgerService`] into one isolated `server.sqlite`
//! workspace (`<vault>/vault.json`, `<vault>/server.sqlite`, `<vault>/attachments/`).

pub mod accounts;
pub mod banking;
pub mod builds_sales;
pub mod dispatch;
pub mod pdf;
pub mod purchasing;
pub mod receipts;
pub mod reports;
pub mod tax_payroll;
pub mod types;
pub mod vault;

pub use accounts::*;
pub use banking::*;
pub use builds_sales::*;
pub use dispatch::dispatch_json;
pub use pdf::render_domestic_invoice_pdf;
pub use purchasing::*;
pub use receipts::*;
pub use reports::*;
pub use tax_payroll::*;
pub use types::*;
pub use vault::*;
