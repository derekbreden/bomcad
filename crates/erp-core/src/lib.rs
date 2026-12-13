//! Foundational ERP domain primitives shared across every BOMCAD ERP crate.
//!
//! Covers:
//! - Exact fixed-point [`Money`], [`UnitCost`], [`Currency`], and [`FxTable`]
//! - Dimensional [`Qty`] and [`Unit`] conversions with UN/CEFACT codes
//! - Multi-entity organization IDs ([`CompanyCode`], [`PlantId`], [`WbsId`], etc.)
//! - Role-based access control ([`Actor`], [`Role`], [`Permission`], [`Authorizer`])
//! - Business calendars & fiscal periods ([`BusinessCalendar`], [`FiscalPeriod`])
//! - Append-only versioned [`EventEnvelope`], deterministic [`UpcasterRegistry`], and pluggable
//!   [`EventStore`] backends:
//!   - [`JsonlSqliteStore`] (Tier 1 solo/maker: conflict-free sharded Git JSONL + local SQLite WAL index)
//!   - [`SqliteWalServerStore`] (Tier 2–4 embedded ACID factory server store)
//!   - [`PostgresEventStoreSpec`] (Tier 3–4 Postgres DDL + SQL contract)
//!   - [`InMemoryEventStore`] (branchable what-if simulations)
//! - Canonical [`JournalEntry`], [`DimensionTags`], [`TaxInvoice`], [`CompliancePack`], and
//!   [`EInvoiceTransport`] contracts.
//! - Frozen cross-domain Wave 2 contracts ([`BusinessProfile`], [`WorkspaceArea`],
//!   [`CompanyBranding`], [`StockBucketKind`], [`JournalPoster`], [`StockMovementService`],
//!   [`DocumentRenderer`], [`ProposalRecord`], [`DeepLink`]).

pub mod accounting;
pub mod calendar;
pub mod contracts;
pub mod error;
pub mod event;
pub mod money;
pub mod org;
pub mod rbac;
pub mod store;
pub mod uom;

pub use accounting::*;
pub use calendar::*;
pub use contracts::*;
pub use error::{ErpError, ErpResult};
pub use event::*;
pub use money::*;
pub use org::*;
pub use rbac::*;
pub use store::*;
pub use uom::*;
