//! BOMCAD Enterprise Wire Protocols (`bomcad-wire`):
//!
//! - [`x12`]: ANSI X12 EDI parser & serializer with strict 106-character `ISA` header /
//!   `GS`/`ST`/`SE`/`GE`/`IEA` envelope verification, supporting `850` (Purchase Order <->
//!   [`bomcad_procure::PurchaseOrder`]), `855` (PO Acknowledgment), `856` (Advance Ship Notice
//!   with hierarchical `HL` `S -> O -> P (SSCC-18) -> I`), and `810` (Invoice <-> canonical
//!   [`bomcad_erp_core::TaxInvoice`]).
//! - [`idoc`]: SAP IDoc dual-format (pipe-structured flat-file AND PI/PO XML) parser & serializer
//!   with authentic `EDI_DC40` control records for `MATMAS05`, `BOMMAT04`, `ORDERS05`, and
//!   `INVOIC02` (-> [`bomcad_erp_core::TaxInvoice`]).
//! - [`odata`]: SAP S/4HANA OData v4 EDMX `$metadata`, recursive-descent `$filter`/`$orderby`/
//!   `$top`/`$skip`/`$select`/`$count`/`$expand` query engine, and mountable Axum router
//!   ([`odata_router`]) across all 5 core S/4HANA APIs.

pub mod error;
pub mod idoc;
pub mod live_odata;
pub mod ltmc;
pub mod odata;
pub mod x12;

pub use error::{WireError, WireResult};
pub use idoc::*;
pub use live_odata::{
    LiveODataProvider, TenantDbODataProvider, dispatch_live_odata, live_odata_router,
};
pub use ltmc::{cutover_sap_to_master, cutover_sap_to_master_with_options};
pub use odata::*;
pub use x12::*;
