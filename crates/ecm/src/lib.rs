//! Revisioned Engineering Change Management (ECM) and the 3D + ERP ECO Blast-Radius Engine
//! for BOMCAD Horizon 4.
//!
//! Provides:
//! - [`revisions`]: Versioned [`PartRevision`] master records, date & natural-serial effectivity
//!   resolution, and multi-hop supersession chain resolution with adapter-kit reporting.
//! - [`eco`]: Full Engineering Change Order lifecycle (`Draft -> Analyzed -> PendingApproval ->
//!   Approved -> Implemented | Rejected`), RBAC (`Permission::ApproveEco`), optional ETO [`WbsId`]
//!   linkage, and event-sourced persistence (`eco.drafted`, `eco.analyzed`, `eco.approved`,
//!   `eco.implemented`).
//! - [`blast_radius`]: Automated 3D CAD ([`bomcad_compare::compare`]) + exact BOM diff + live
//!   [`bomcad_ledger::StockLedger`] / [`bomcad_procure::PurchaseOrder`] / [`bomcad_ops::WorkOrder`]
//!   blast-radius analyzer with exact fixed-point `Decimal` financial impact and executable
//!   disposition actions.

pub mod blast_radius;
pub mod eco;
pub mod revisions;

pub use blast_radius::{
    AffectedPoLine, AffectedStockItem, AffectedWorkOrder, BlastRadiusInput, BlastRadiusOptions,
    BlastRadiusReport, BomDiffKind, BomDiffSummary, BomLineDiff, DispositionAction,
    FinancialImpact, GeometryDelta, ImpactSource, PoDisposition, StockDisposition, WipDisposition,
    compare_geometry, compute_blast_radius, compute_bom_diff,
};
pub use eco::{
    DraftEcoInput, EcmEngine, Eco, EcoId, EcoImplementationResult, EcoOutcome, EcoReason,
    EcoStatus, SceneRef,
};
pub use revisions::{
    ChainInterchangeability, Interchangeability, PartRevision, RevisionBomLine, RevisionRegistry,
    RevisionStatus, SupersessionHop, SupersessionResolution, compare_serial,
};
