//! External adapters, encrypted per-tenant credential vault, and migration importers.
//!
//! - [`vault`]: AES-256-GCM + HKDF-SHA256 encrypted per-tenant credential vault.
//! - [`migrate`]: QuickBooks Desktop `.IIF`/CSV/QBO & SAP `LTMC` importers with TB tie-out.
//! - [`adapters`]: Async HTTP adapters for Plaid/Teller, Stripe/Square/ACH NACHA,
//!   Avalara/TaxJar/Stripe Tax + Economic Nexus, Gusto/ADP + 1099 IRIS, Shopify/WooCommerce,
//!   EasyPost/ShipStation, Resend/Twilio, and live statutory e-invoice transports.

pub mod adapters;
pub mod migrate;
pub mod service;
pub mod vault;
