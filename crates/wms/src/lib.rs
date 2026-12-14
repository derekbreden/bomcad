//! BOMCAD Warehouse Management System (`bomcad-wms`).
//!
//! Provides:
//! - [`bin`]: Warehouse topology ([`WarehouseZone`], [`AbcClass`], [`BinLocation`],
//!   [`BinStockSlot`], [`BinOccupancy`], [`WarehouseTopology`], natural pick-path sorting)
//! - [`putaway`]: Deterministic directed putaway scoring engine ([`PutawayPolicy`],
//!   [`PutawayRequest`], [`PutawaySuggestion`], [`suggest_putaway_bin`])
//! - [`wave`]: Multi-order wave planning ([`PickWave`], [`WaveStatus`], [`AllocationStrategy`],
//!   [`PickTask`]) with strict FIFO / FEFO allocation and aisle/rack/level pick-path sorting
//!   ([`plan_wave_picks`])
//! - [`pack`]: Handling units / license plates ([`HandlingUnit`], [`CartonSpec`],
//!   [`CartonDimensionsCm`]), real GS1 [`Sscc18`] Mod-10 check digits, multi-carton
//!   [`plan_cartonization`], and [`ShipmentManifest`] emission
//! - [`scanner`]: Mobile / tablet barcode scanner engine ([`parse_barcode`] for GS1-128,
//!   `BOMCAD:BIN:...`, `BOMCAD:LOT:...`, `LPN:...`), RBAC-protected [`ScanSession`] &
//!   [`ScanCommand`] emitting canonical `wms.*` events into [`bomcad_erp_core::EventStore`], and
//!   deterministic [`WmsProjection::replay`] proving 100% bin-level stock conservation.

pub mod bin;
pub mod error;
pub mod pack;
pub mod putaway;
pub mod scanner;
pub mod service;
pub mod wave;

pub use bin::{
    AbcClass, BinLocation, BinOccupancy, BinSlotKey, BinStockSlot, NaturalToken, PickPathKey,
    WarehouseTopology, WarehouseZone, natural_key,
};
pub use error::{WmsError, WmsResult};
pub use pack::{
    CartonDimensionsCm, CartonSpec, CartonizeLine, HandlingUnit, HandlingUnitItem,
    HandlingUnitKind, HandlingUnitStatus, ManifestHandlingUnit, ShipmentManifest, Sscc18,
    build_shipment_manifest, compute_gs1_mod10_check_digit, plan_cartonization, validate_gs1_mod10,
};
pub use putaway::{
    CapacityStrategy, PutawayCandidate, PutawayPolicy, PutawayRequest, PutawayScoreBreakdown,
    PutawaySuggestion, RejectedBin, RejectionReason, suggest_putaway_bin,
};
pub use scanner::{
    BarcodePayload, BinConservationReport, CycleCountInput, CycleCountRecord, CycleCountedPayload,
    Gs1Data, HuCreatedPayload, HuPackedPayload, HuShippedPayload, LedgerBinReconciliation,
    PackToHandlingUnitInput, PackedStageSlice, PickConfirmedPayload, PickedStageEntry,
    PutawayConfirmationInput, PutawayConfirmedPayload, PutawayLotMetadata, ScanCommand,
    ScanOutcome, ScanSession, StockConservationLine, WMS_AGGREGATE_TYPE, WaveCreatedPayload,
    WaveReleasedPayload, WmsProjection, events, parse_barcode,
};
pub use wave::{
    AllocationStrategy, PickTask, PickTaskStatus, PickWave, WaveDemandLine, WaveDemandSource,
    WaveStatus, plan_wave_picks,
};
