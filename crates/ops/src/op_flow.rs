//! Adapter connecting `bomcad-ops` decimal quantities to `bomcad_erp_kernel::op_flow`.

use bomcad_erp_core::ErpError;
pub use bomcad_erp_kernel::op_flow::{
    ConfirmedOpSlot, ExpandedLotSupply, OpFlowError, OpFlowSlot, TransferredOpSlot, apply_confirm,
    apply_remake, apply_transfer, input_available,
};
use rust_decimal::Decimal;

/// Fixed-point quantity scale (4 decimal places, matching Bomcad quantity precision).
pub const OP_FLOW_SCALE: u64 = 10_000;

/// Converts a kernel [`OpFlowError`] into a user-facing [`ErpError`].
pub fn op_flow_error(err: OpFlowError) -> ErpError {
    match err {
        OpFlowError::ZeroQuantity => {
            ErpError::Validation("Enter a quantity greater than zero.".into())
        }
        OpFlowError::NegativeQuantity => {
            ErpError::Validation("Quantity cannot be negative.".into())
        }
        OpFlowError::ExceedsInputAvailable {
            seq,
            requested,
            available,
        } => ErpError::Validation(format!(
            "Step {seq} has {} available to confirm, which is less than {}.",
            unscale_qty(available),
            unscale_qty(requested)
        )),
        OpFlowError::ExceedsConfirmedGood {
            seq,
            requested,
            releasable,
        } => ErpError::Validation(format!(
            "Step {seq} has {} confirmed good units ready to transfer, which is less than {}.",
            unscale_qty(releasable),
            unscale_qty(requested)
        )),
        OpFlowError::HoldActive { seq } => ErpError::Validation(format!(
            "Step {seq} is held by quality inspection and cannot transfer units downstream."
        )),
        OpFlowError::BelowMinSendAhead {
            seq,
            requested,
            min_send_ahead,
            releasable,
        } => ErpError::Validation(format!(
            "Step {seq} requires a send-ahead batch of at least {} (requested {}, ready {}).",
            unscale_qty(min_send_ahead),
            unscale_qty(requested),
            unscale_qty(releasable)
        )),
        OpFlowError::ArithmeticOverflow => {
            ErpError::Validation("Operation flow quantity arithmetic overflow.".into())
        }
        OpFlowError::UnknownOperation { seq } => {
            ErpError::NotFound(format!("Routing step {seq} does not exist on this work order."))
        }
    }
}

/// Converts a non-negative `Decimal` quantity into `OP_FLOW_SCALE` (4dp) integer units.
pub fn scale_qty(qty: Decimal) -> Result<u64, OpFlowError> {
    if qty < Decimal::ZERO {
        return Err(OpFlowError::NegativeQuantity);
    }
    let scaled = qty
        .checked_mul(Decimal::from(OP_FLOW_SCALE))
        .ok_or(OpFlowError::ArithmeticOverflow)?
        .round_dp(0);
    scaled
        .trunc()
        .to_string()
        .parse::<u64>()
        .map_err(|_| OpFlowError::ArithmeticOverflow)
}

/// Converts `OP_FLOW_SCALE` (4dp) integer units back to a normalized `Decimal`.
pub fn unscale_qty(units: u64) -> Decimal {
    Decimal::from_i128_with_scale(units as i128, 4).normalize()
}
