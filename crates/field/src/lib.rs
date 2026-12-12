//! As-Built 3D Field Digital Twin & 20-Year ECO-Aware Spare Parts Engine for BOMCAD Horizon 4.
//!
//! Provides:
//! - [`asset`]: [`InstalledAsset`] freezing shipped `SerialNo`, `CustomerId`, site location,
//!   warranty dates, recursive multi-level [`AsBuiltComponent`] BOM (with lots, serials, firmware,
//!   calibration certs, and 3D solid name bindings), immutable `git_commit` + 3D assembly snapshot
//!   path, QA/FAT [`TestCertificate`]s, and deterministic `EventStore` service history replay.
//! - [`supersession`]: [`SupersessionMap`] with multi-hop ECO chain resolution, cycle detection,
//!   cumulative [`Interchangeability::AdapterKitRequired`] kit tracking (including kit-on-kit
//!   supersessions), and `NonInterchangeable` engineering-review gates.
//! - [`spares`]: [`resolve_spare_from_3d_pick`] mapping a clicked 3D solid name from
//!   `<bomcad-viewer>` or Bomcad for Mac on a 10+ year-old asset to its current buyable replacement
//!   and required adapter kit, emitting a priced [`SparePartsQuote`] (`SPARE_PARTS_REVENUE` `4200`),
//!   canonical `TaxInvoice`, balanced AR/Revenue `JournalEntry`, and persisted service history.

pub mod asset;
pub mod spares;
pub mod supersession;

pub use asset::{
    AsBuiltComponent, AssetStatus, InstalledAsset, PartReplacementInput, RegisterAssetInput,
    ServiceAction, ServiceRecord, SiteLocation, TestCertificate, normalize_pick_selector,
};
pub use spares::{
    SpareCatalog, SpareCatalogPrice, SpareLineRole, SparePartsQuote, SparePickResolution,
    SpareQuoteLine, preview_spare_from_3d_pick, resolve_spare_from_3d_pick,
    resolve_spare_from_3d_pick_with_fx,
};
pub use supersession::{
    Interchangeability, RequiredAdapterKit, SupersessionMap, SupersessionResolution,
    SupersessionRule,
};
