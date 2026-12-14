//! Sales & Distribution (SAP SD) and Multi-Plant ATP/CTP Engine for BOMCAD Horizon 4.
//!
//! Provides:
//! - [`master`]: [`CustomerMaster`], tiered [`PriceList`] with volume breaks & margin-floor
//!   discount rules, and event-sourced [`SalesMasterCatalog`].
//! - [`atp`]: Multi-plant [`evaluate_atp_ctp`] evaluating local unrestricted stock (from
//!   [`bomcad_ledger::StockLedger`]), cross-plant intercompany STO transfer lanes (`US-01`,
//!   `DE-01` -> `MX-01`) with transit & customs lead times, scheduled receipts, AND finite
//!   work-center capacity CTP via [`bomcad_mrp`] & [`bomcad_ops`].
//! - [`order`]: End-to-end `SalesQuote -> SalesOrder -> allocate_sales_order -> ship_sales_order`
//!   (serialized SAP `601` delivery + COGS `5000`) `-> invoice_sales_order` (canonical `TaxInvoice`
//!   + `bomcad-finance` AR posting + `so.*` event persistence).

pub mod atp;
pub mod job_quote;
pub mod master;
pub mod order;
pub mod orders_service;
pub mod sap_sd;
pub mod workbench;

pub use atp::{
    AllocationLeg, AtpQuery, FulfillmentLegKind, FulfillmentPath, GlobalAtpNetwork,
    PlantInventorySnapshot, PromiseResult, TransferLane, evaluate_atp_ctp,
};
pub use job_quote::{
    AwardedJobSalesOrder, JobOrderAwardContext, JobOrderLineAccount, JobOrderLineKind,
    JobQuoteCostModel, JobQuoteCostModelV2, OutsideProcessStep, QtyBreakQuoteMatrix,
    QtyBreakQuoteMatrixV2, QtyBreakTier, QtyBreakTierV2, award_qty_break_to_sales_order,
    award_qty_break_to_sales_order_with_context, evaluate_qty_break_matrix,
    evaluate_qty_break_matrix_v2,
};
pub use master::{
    CustomerMaster, CustomerTier, DiscountRule, PriceList, PriceListEntry, PricingBreakdown,
    SalesMasterCatalog, VolumeTier,
};
pub use order::{
    QuoteLineRequest, QuoteStatus, SalesInvoiceOutcome, SalesInvoiceRequest, SalesOrder,
    SalesOrderLine, SalesOrderStatus, SalesQuote, SalesQuoteLine, Shipment, ShipmentLine,
    ShipmentLineInput, ShipmentRequest, allocate_sales_order, invoice_sales_order,
    ship_sales_order,
};
