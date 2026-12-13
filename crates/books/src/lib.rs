//! Small-business Books engine and portable per-customer private SQLite company vaults.
//!
//! Every financial entry posts through [`bomcad_finance::FinanceEngine`] and every stock/build/
//! shipment posts through [`bomcad_ledger::LedgerService`] into one isolated `server.sqlite`
//! workspace (`<vault>/vault.json`, `<vault>/server.sqlite`, `<vault>/attachments/`).

pub mod accounts;
pub mod assets_loans;
pub mod banking;
pub mod builds_sales;
pub mod checks;
pub mod crm_service;
pub mod dispatch;
pub mod export_zip;
pub mod pdf;
pub mod purchasing;
pub mod receipts;
pub mod reports;
pub mod tax_payroll;
pub mod types;
pub mod vault;

pub use accounts::*;
pub use assets_loans::*;
pub use banking::*;
pub use builds_sales::*;
pub use checks::*;
pub use crm_service::*;
pub use dispatch::dispatch_json;
pub use export_zip::*;
pub use pdf::{
    InvoiceLineTraceMeta, InvoiceRenderOptions, company_branding_from_workspace,
    is_live_payment_url, render_domestic_invoice_pdf, render_domestic_invoice_pdf_with_options,
};
pub use purchasing::*;
pub use receipts::*;
pub use reports::*;
pub use tax_payroll::*;
pub use types::*;
pub use vault::*;
