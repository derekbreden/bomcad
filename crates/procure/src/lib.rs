//! Procurement, Sourcing, Landed Cost, 3-Way Match, and read-only `homesodamachine` reconciliation.
//!
//! Built on [`bomcad_erp_core`] with exact fixed-point `Decimal` arithmetic, RBAC enforcement,
//! event-sourced persistence via [`bomcad_erp_core::EventStore`], and balanced Universal Journal
//! entries using canonical account codes (`1300`, `1330`, `2100`, `2110`, `5100`).

pub mod homesodamachine;
pub mod landed;
pub mod match3;
pub mod po;
pub mod sourcing;

pub use homesodamachine::{reconcile_homesodamachine, HsmReconciliationReport};
pub use landed::{
    allocate_landed_cost, allocate_landed_costs, AllocatedLineCost, AllocationBasis,
    BatchLandedCostSummary, LandedCostAllocationResult, LandedCostCharge,
    LandedCostPostingContext, LandedCostTargetLine, LandedCostType,
};
pub use match3::{
    match_and_post_vendor_invoice, three_way_match, LineMatchDetail, MatchBlockReason,
    MatchTolerance, ThreeWayMatchResult, VendorInvoice, VendorInvoiceLine,
};
pub use po::{
    convert_rfq_to_po, GoodsReceipt, GoodsReceiptLine, GoodsReceiptLineInput, GoodsReceiptRequest,
    PoLine, PoStatus, PreparedGoodsReceipt, PurchaseOrder, QuotedLineEval, RankedQuote, Rfq,
    RfqComparison, RfqLine, RfqStatus, VendorQuote, VendorQuoteLine,
};
pub use sourcing::{
    best_source_for, rank_sources_for, PriceBreak, PurchasingInfoRecord, SourceOption,
    SourcingCatalog, Vendor,
};
