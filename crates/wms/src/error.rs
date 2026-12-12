use bomcad_erp_core::{BinId, ErpError, LotId, PartId, PlantId};
use rust_decimal::Decimal;
use thiserror::Error;

use crate::putaway::RejectedBin;

/// Domain errors returned by `bomcad-wms`.
#[derive(Debug, Error)]
pub enum WmsError {
    #[error("validation error: {0}")]
    Validation(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("duplicate bin '{bin_id}' or barcode '{barcode}' in plant '{plant}'")]
    DuplicateBin {
        plant: PlantId,
        bin_id: BinId,
        barcode: String,
    },

    #[error("unknown bin barcode '{0}'")]
    UnknownBinBarcode(String),

    #[error("invalid barcode '{raw}': {reason}")]
    InvalidBarcode { raw: String, reason: String },

    #[error("invalid SSCC-18 '{raw}': {reason}")]
    InvalidSscc18 { raw: String, reason: String },

    #[error("hazmat storage not allowed for part '{part_id}' in plant '{plant}': {reason}")]
    HazmatNotAllowed {
        part_id: PartId,
        plant: PlantId,
        reason: String,
    },

    #[error("no eligible putaway bin for part '{part_id}': {reason}")]
    NoEligiblePutawayBin {
        part_id: PartId,
        reason: String,
        rejected: Vec<RejectedBin>,
    },

    #[error("bin '{bin_id}' capacity exceeded: {dimension} required {required}, remaining {remaining}")]
    BinCapacityExceeded {
        bin_id: BinId,
        dimension: String,
        required: Decimal,
        remaining: Decimal,
    },

    #[error("insufficient allocatable stock for part '{part_id}' ({bucket}): requested {requested}, available {available}")]
    InsufficientAllocatableStock {
        part_id: PartId,
        bucket: String,
        requested: Decimal,
        available: Decimal,
    },

    #[error("insufficient bin stock in '{bin_id}' for part '{part_id}': requested {requested}, on hand {on_hand}")]
    InsufficientBinStock {
        bin_id: BinId,
        part_id: PartId,
        requested: Decimal,
        on_hand: Decimal,
    },

    #[error("insufficient picked staging stock for part '{part_id}': requested {requested}, staged {staged}")]
    InsufficientPickedStock {
        part_id: PartId,
        requested: Decimal,
        staged: Decimal,
    },

    #[error("wrong bin scanned for task '{task_id}': expected bin '{expected_bin_id}' ({expected_barcode}), scanned '{scanned}'")]
    WrongBinBarcode {
        task_id: String,
        expected_bin_id: BinId,
        expected_barcode: String,
        scanned: String,
    },

    #[error("wrong lot scanned for task '{task_id}': expected {expected_lot:?}, scanned {scanned_lot:?}")]
    WrongLotScanned {
        task_id: String,
        expected_lot: Option<LotId>,
        scanned_lot: Option<LotId>,
    },

    #[error("handling unit '{lpn}' weight limit exceeded: current gross {current_gross_kg} kg + added {added_kg} kg > max {max_gross_kg} kg")]
    CartonWeightLimitExceeded {
        lpn: String,
        current_gross_kg: Decimal,
        added_kg: Decimal,
        max_gross_kg: Decimal,
    },

    #[error("invalid wave '{wave_id}' state transition from {from} to {to}")]
    InvalidWaveState {
        wave_id: String,
        from: String,
        to: String,
    },

    #[error("invalid handling unit '{lpn}' state: {reason}")]
    InvalidHandlingUnitState { lpn: String, reason: String },

    #[error(transparent)]
    Erp(#[from] ErpError),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

impl From<WmsError> for ErpError {
    fn from(err: WmsError) -> Self {
        match err {
            WmsError::Erp(e) => e,
            WmsError::NotFound(msg) => ErpError::NotFound(msg),
            WmsError::Serialization(e) => ErpError::Serialization(e),
            other => ErpError::Validation(other.to_string()),
        }
    }
}

pub type WmsResult<T> = Result<T, WmsError>;
