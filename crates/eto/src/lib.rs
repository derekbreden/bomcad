//! Engineer-to-Order Project Systems (SAP PS / WBS) for Bomcad.
//!
//! Provides:
//! - [`project`]: [`EtoProject`] and hierarchical [`WbsElement`] tree (`Engineering`,
//!   `LongLeadProcurement`, `Fabrication`, `FactoryAcceptanceTest`, `Commissioning`) with
//!   deterministic `EventStore` replay (`wbs.*`).
//! - [`bom`]: [`ProgressiveBom`] with maturity stages (`DraftEngineering`, `ProvisionalLongLead`,
//!   `EngineeredFrozen`, `Superseded`), [`release_provisional_procurement`] into WBS-tagged POs,
//!   [`receive_q_stock_from_po`] into project-dedicated Q-Stock (`1330`), and
//!   [`freeze_progressive_bom`] pinned to a Git commit SHA.
//! - [`earned_value`]: ANSI/EIA-748 [`earned_value`] (`EV`, `PV`, `AC`, `CPI`, `SPI`, `EAC`,
//!   `margin_pct`) and [`bill_milestone`] generating canonical `TaxInvoice` + balanced
//!   `DR AR (1200) / CR ETO_PROJECT_REVENUE (4100)` or `DEFERRED_REVENUE` (`2400`) postings.
//! - [`service`]: Tenant-scoped ETO project listing, creation, and WBS progress/BOM freeze actions.

pub mod bom;
pub mod earned_value;
pub mod project;
pub mod service;

pub use bom::{
    BomFreezeResult, BomLineMaturity, BomLineSupersession, ProgressiveBom, ProgressiveBomLine,
    ProvisionalReleaseResult, ProvisionalRequisition, QStockReceiptInput, QStockReceiptOutcome,
    freeze_progressive_bom, receive_q_stock_from_po, release_frozen_procurement,
    release_provisional_procurement,
};
pub use earned_value::{
    BillingMilestone, EarnedValueMetrics, MilestoneBillingInput, MilestoneBillingOutcome,
    MilestoneStatus, RevenueRecognitionMode, WbsEarnedValue, bill_milestone, earned_value,
    release_deferred_revenue,
};
pub use project::{
    CreateEtoProjectInput, EtoProject, ProjectStatus, WbsElement, WbsPhase, WbsStatus,
    empty_progressive_bom,
};
