//! Pure integer-unit choke point for operation confirmation, partial downstream transfer,
//! and scrap-remake conservation across a routing's operation sequence.

#[cfg(not(verus_only))]
use std::fmt;

#[cfg(not(verus_only))]
use bomcad_erp_core::ErpError;
#[cfg(not(verus_only))]
use rust_decimal::Decimal;
#[cfg(verus_only)]
use super::{spec_chain_valid, spec_input_avail, spec_is_final_flush, spec_slot_valid};
#[cfg(verus_only)]
use vstd::prelude::*;

/// Fixed-point quantity scale (4 decimal places, matching Bomcad quantity precision).
pub const OP_FLOW_SCALE: u64 = 10_000;

/// Validation failures returned by pure operation-flow transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum OpFlowError {
    ZeroQuantity,
    NegativeQuantity,
    ExceedsInputAvailable {
        seq: u32,
        requested: u64,
        available: u64,
    },
    ExceedsConfirmedGood {
        seq: u32,
        requested: u64,
        releasable: u64,
    },
    GateClosed {
        seq: u32,
    },
    BelowMinSendAhead {
        seq: u32,
        requested: u64,
        min_send_ahead: u64,
        releasable: u64,
    },
    ArithmeticOverflow,
    UnknownOperation {
        seq: u32,
    },
}

#[cfg(not(verus_only))]
impl fmt::Display for OpFlowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::ZeroQuantity => f.write_str("Enter a quantity greater than zero."),
            Self::NegativeQuantity => f.write_str("Quantity cannot be negative."),
            Self::ExceedsInputAvailable {
                seq,
                requested,
                available,
            } => write!(
                f,
                "Step {seq} has {} available to confirm, which is less than {}.",
                unscale_qty(available),
                unscale_qty(requested)
            ),
            Self::ExceedsConfirmedGood {
                seq,
                requested,
                releasable,
            } => write!(
                f,
                "Step {seq} has {} confirmed good units ready to transfer, which is less than {}.",
                unscale_qty(releasable),
                unscale_qty(requested)
            ),
            Self::GateClosed { seq } => write!(
                f,
                "Step {seq} is held by quality inspection and cannot transfer units downstream."
            ),
            Self::BelowMinSendAhead {
                seq,
                requested,
                min_send_ahead,
                releasable,
            } => write!(
                f,
                "Step {seq} requires a send-ahead batch of at least {} (requested {}, ready {}).",
                unscale_qty(min_send_ahead),
                unscale_qty(requested),
                unscale_qty(releasable)
            ),
            Self::ArithmeticOverflow => f.write_str("Operation flow quantity arithmetic overflow."),
            Self::UnknownOperation { seq } => {
                write!(f, "Routing step {seq} does not exist on this work order.")
            }
        }
    }
}

#[cfg(not(verus_only))]
impl std::error::Error for OpFlowError {}

#[cfg(not(verus_only))]
impl From<OpFlowError> for ErpError {
    fn from(err: OpFlowError) -> Self {
        match err {
            OpFlowError::UnknownOperation { .. } => ErpError::NotFound(err.to_string()),
            other => ErpError::Validation(other.to_string()),
        }
    }
}

/// Scaled-integer flow accounting state for a single routing operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct OpFlowSlot {
    pub seq: u32,
    pub min_send_ahead: u64,
    pub confirmed_good: u64,
    pub confirmed_scrap: u64,
    pub released_to_next: u64,
    pub gate_open: bool,
}

impl OpFlowSlot {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures
            result.is_some() == (self.confirmed_good + self.confirmed_scrap <= u64::MAX),
            result.is_some() ==> result.unwrap() == self.confirmed_good + self.confirmed_scrap,
    ))]
    pub fn confirmed_total(&self) -> Option<u64> {
        self.confirmed_good.checked_add(self.confirmed_scrap)
    }

    #[cfg_attr(verus_only, verus_spec(result =>
        ensures
            self.released_to_next <= self.confirmed_good
                ==> result == self.confirmed_good - self.released_to_next,
            self.released_to_next > self.confirmed_good ==> result == 0,
    ))]
    pub fn unreleased_good(&self) -> u64 {
        self.confirmed_good.saturating_sub(self.released_to_next)
    }
}

/// Input supply available to operation `index`: `lot_supply` for op 0, and
/// `slots[index - 1].released_to_next` for every downstream op `index > 0`.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.is_some() == (index < slots@.len()),
        index < slots@.len() ==> result.unwrap() == spec_input_avail(lot_supply, slots@, index as int),
))]
pub fn input_available(lot_supply: u64, slots: &[OpFlowSlot], index: usize) -> Option<u64> {
    if index >= slots.len() {
        return None;
    }
    if index == 0 {
        Some(lot_supply)
    } else {
        Some(slots[index - 1].released_to_next)
    }
}

/// Checks single-slot conservation invariants against `input_avail`.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result == spec_slot_valid(slot, input_avail),
))]
pub fn slot_invariants_hold(slot: OpFlowSlot, input_avail: u64) -> bool {
    match slot.confirmed_good.checked_add(slot.confirmed_scrap) {
        Some(total) => total <= input_avail && slot.released_to_next <= slot.confirmed_good,
        None => false,
    }
}

/// Checks conservation invariants across the entire routing chain.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result == spec_chain_valid(lot_supply, slots@),
))]
pub fn flow_invariants_hold(lot_supply: u64, slots: &[OpFlowSlot]) -> bool {
    let mut i = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            i <= slots.len(),
            forall|k: int| 0 <= k < i ==>
                spec_slot_valid(#[trigger] slots@[k], spec_input_avail(lot_supply, slots@, k)),
        decreases slots.len() - i,
    ))]
    while i < slots.len() {
        let avail = if i == 0 {
            lot_supply
        } else {
            slots[i - 1].released_to_next
        };
        if !slot_invariants_hold(slots[i], avail) {
            return false;
        }
        i += 1;
    }
    true
}

/// Confirms `good` and `scrap` units on `slot`, enforcing
/// `confirmed_good + confirmed_scrap <= input_avail` and `released_to_next <= confirmed_good`.
/// When `auto_release` is true and `slot.gate_open` is true, confirmed `good` units are
/// released immediately to the downstream operation.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(next) => {
                next.seq == slot.seq
                && next.min_send_ahead == slot.min_send_ahead
                && next.gate_open == slot.gate_open
                && next.confirmed_good == slot.confirmed_good + good
                && next.confirmed_scrap == slot.confirmed_scrap + scrap
                && next.confirmed_good + next.confirmed_scrap <= input_avail
                && next.released_to_next <= next.confirmed_good
                && ((auto_release && slot.gate_open)
                    ==> next.released_to_next == slot.released_to_next + good)
                && (!(auto_release && slot.gate_open)
                    ==> next.released_to_next == slot.released_to_next)
                && spec_slot_valid(next, input_avail)
            }
            Err(OpFlowError::ExceedsInputAvailable { .. }) =>
                slot.confirmed_good + slot.confirmed_scrap + good + scrap > input_avail,
            Err(OpFlowError::ExceedsConfirmedGood { .. }) =>
                slot.released_to_next > slot.confirmed_good,
            Err(OpFlowError::ArithmeticOverflow) =>
                slot.confirmed_good + slot.confirmed_scrap > u64::MAX
                || good + scrap > u64::MAX
                || slot.confirmed_good + slot.confirmed_scrap + good + scrap > u64::MAX
                || (auto_release && slot.gate_open && slot.released_to_next + good > u64::MAX),
            Err(_) => false,
        }
))]
pub fn apply_confirm(
    slot: OpFlowSlot,
    input_avail: u64,
    good: u64,
    scrap: u64,
    auto_release: bool,
) -> Result<OpFlowSlot, OpFlowError> {
    let prior_total = slot
        .confirmed_good
        .checked_add(slot.confirmed_scrap)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    let delta = good
        .checked_add(scrap)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    let next_total = prior_total
        .checked_add(delta)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    if next_total > input_avail {
        return Err(OpFlowError::ExceedsInputAvailable {
            seq: slot.seq,
            requested: delta,
            available: input_avail.saturating_sub(prior_total),
        });
    }
    let next_good = slot
        .confirmed_good
        .checked_add(good)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    let next_scrap = slot
        .confirmed_scrap
        .checked_add(scrap)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    let next_released = if auto_release && slot.gate_open {
        let rel = slot
            .released_to_next
            .checked_add(good)
            .ok_or(OpFlowError::ArithmeticOverflow)?;
        if rel > next_good {
            return Err(OpFlowError::ExceedsConfirmedGood {
                seq: slot.seq,
                requested: good,
                releasable: next_good.saturating_sub(slot.released_to_next),
            });
        }
        rel
    } else {
        if slot.released_to_next > next_good {
            return Err(OpFlowError::ExceedsConfirmedGood {
                seq: slot.seq,
                requested: 0,
                releasable: 0,
            });
        }
        slot.released_to_next
    };

    Ok(OpFlowSlot {
        seq: slot.seq,
        min_send_ahead: slot.min_send_ahead,
        confirmed_good: next_good,
        confirmed_scrap: next_scrap,
        released_to_next: next_released,
        gate_open: slot.gate_open,
    })
}

/// Transfers `transfer_qty` confirmed good units from `slot` to the next operation.
/// Requires `slot.gate_open`, `transfer_qty <= confirmed_good - released_to_next`, and
/// `transfer_qty >= min_send_ahead` unless flushing the final good remainder of a finished
/// or short lot that cannot accumulate another full send-ahead batch.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(next) => {
                transfer_qty > 0
                && slot.gate_open
                && next.seq == slot.seq
                && next.min_send_ahead == slot.min_send_ahead
                && next.gate_open == slot.gate_open
                && next.confirmed_good == slot.confirmed_good
                && next.confirmed_scrap == slot.confirmed_scrap
                && next.released_to_next == slot.released_to_next + transfer_qty
                && next.released_to_next <= next.confirmed_good
                && (slot.min_send_ahead == 0
                    || transfer_qty >= slot.min_send_ahead
                    || spec_is_final_flush(slot, input_avail, transfer_qty))
                && (spec_slot_valid(slot, input_avail) ==> spec_slot_valid(next, input_avail))
            }
            Err(OpFlowError::ZeroQuantity) => transfer_qty == 0,
            Err(OpFlowError::GateClosed { .. }) => transfer_qty > 0 && !slot.gate_open,
            Err(OpFlowError::ExceedsConfirmedGood { .. }) =>
                transfer_qty > 0
                && slot.gate_open
                && (slot.released_to_next > slot.confirmed_good
                    || transfer_qty > slot.confirmed_good - slot.released_to_next),
            Err(OpFlowError::BelowMinSendAhead { .. }) =>
                transfer_qty > 0
                && slot.gate_open
                && slot.released_to_next <= slot.confirmed_good
                && transfer_qty <= slot.confirmed_good - slot.released_to_next
                && slot.min_send_ahead > 0
                && transfer_qty < slot.min_send_ahead
                && !spec_is_final_flush(slot, input_avail, transfer_qty),
            Err(OpFlowError::ArithmeticOverflow) =>
                slot.confirmed_good + slot.confirmed_scrap > u64::MAX,
            Err(_) => false,
        }
))]
pub fn apply_transfer(
    slot: OpFlowSlot,
    input_avail: u64,
    transfer_qty: u64,
) -> Result<OpFlowSlot, OpFlowError> {
    if transfer_qty == 0 {
        return Err(OpFlowError::ZeroQuantity);
    }
    if !slot.gate_open {
        return Err(OpFlowError::GateClosed { seq: slot.seq });
    }
    if slot.released_to_next > slot.confirmed_good {
        return Err(OpFlowError::ExceedsConfirmedGood {
            seq: slot.seq,
            requested: transfer_qty,
            releasable: 0,
        });
    }
    let releasable = slot.confirmed_good - slot.released_to_next;
    if transfer_qty > releasable {
        return Err(OpFlowError::ExceedsConfirmedGood {
            seq: slot.seq,
            requested: transfer_qty,
            releasable,
        });
    }
    let confirmed_total = slot
        .confirmed_good
        .checked_add(slot.confirmed_scrap)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    let remaining_unconfirmed = input_avail.saturating_sub(confirmed_total);
    let max_possible_releasable = releasable.saturating_add(remaining_unconfirmed);
    let is_final_remainder_flush = transfer_qty == releasable
        && (remaining_unconfirmed == 0 || max_possible_releasable < slot.min_send_ahead);
    if slot.min_send_ahead > 0 && transfer_qty < slot.min_send_ahead && !is_final_remainder_flush {
        return Err(OpFlowError::BelowMinSendAhead {
            seq: slot.seq,
            requested: transfer_qty,
            min_send_ahead: slot.min_send_ahead,
            releasable,
        });
    }
    let next_released = slot
        .released_to_next
        .checked_add(transfer_qty)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    Ok(OpFlowSlot {
        seq: slot.seq,
        min_send_ahead: slot.min_send_ahead,
        confirmed_good: slot.confirmed_good,
        confirmed_scrap: slot.confirmed_scrap,
        released_to_next: next_released,
        gate_open: slot.gate_open,
    })
}

/// Expands gross lot supply at operation 0 when scrap is scheduled for remake so replacement
/// units flow cleanly through every operation without violating conservation.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(next) => remake_qty > 0 && next == lot_supply + remake_qty,
            Err(OpFlowError::ZeroQuantity) => remake_qty == 0,
            Err(OpFlowError::ArithmeticOverflow) =>
                remake_qty > 0 && lot_supply + remake_qty > u64::MAX,
            Err(_) => false,
        }
))]
pub fn apply_remake(lot_supply: u64, remake_qty: u64) -> Result<u64, OpFlowError> {
    if remake_qty == 0 {
        return Err(OpFlowError::ZeroQuantity);
    }
    lot_supply
        .checked_add(remake_qty)
        .ok_or(OpFlowError::ArithmeticOverflow)
}

/// Converts a non-negative `Decimal` quantity into `OP_FLOW_SCALE` (4dp) integer units.
#[cfg(not(verus_only))]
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
#[cfg(not(verus_only))]
pub fn unscale_qty(units: u64) -> Decimal {
    Decimal::from_i128_with_scale(units as i128, 4).normalize()
}

#[cfg(all(test, not(verus_only)))]
mod tests {
    use super::*;

    fn u(whole: u64) -> u64 {
        whole * OP_FLOW_SCALE
    }

    fn slot(seq: u32, min_send_ahead: u64) -> OpFlowSlot {
        OpFlowSlot {
            seq,
            min_send_ahead,
            confirmed_good: 0,
            confirmed_scrap: 0,
            released_to_next: 0,
            gate_open: true,
        }
    }

    #[test]
    fn confirm_and_partial_transfer_preserve_invariants_across_chain() {
        let lot = u(10);
        let mut s10 = slot(10, u(4));
        let mut s20 = slot(20, 0);

        // Confirm 6 good at op 10 without auto-release: op 20 still has 0 available.
        s10 = apply_confirm(s10, lot, u(6), 0, false).unwrap();
        assert_eq!(s10.confirmed_good, u(6));
        assert_eq!(s10.released_to_next, 0);
        assert!(matches!(
            apply_confirm(s20, s10.released_to_next, u(1), 0, false),
            Err(OpFlowError::ExceedsInputAvailable { seq: 20, .. })
        ));

        // Transferring below min_send_ahead (2 < 4) while more lot units remain is rejected.
        assert!(matches!(
            apply_transfer(s10, lot, u(2)),
            Err(OpFlowError::BelowMinSendAhead { seq: 10, .. })
        ));

        // Transferring 4 succeeds and unlocks exactly 4 units for op 20.
        s10 = apply_transfer(s10, lot, u(4)).unwrap();
        assert_eq!(s10.released_to_next, u(4));
        s20 = apply_confirm(s20, s10.released_to_next, u(4), 0, false).unwrap();
        assert!(matches!(
            apply_confirm(s20, s10.released_to_next, u(1), 0, false),
            Err(OpFlowError::ExceedsInputAvailable { seq: 20, .. })
        ));

        // Confirm remaining 3 good + 1 scrap at op 10 (total 10 == lot supply).
        s10 = apply_confirm(s10, lot, u(3), u(1), false).unwrap();
        assert_eq!(s10.unreleased_good(), u(5));

        // Transfer 4 more, leaving final good remainder of 1 (< min_send_ahead 4).
        s10 = apply_transfer(s10, lot, u(4)).unwrap();
        assert_eq!(s10.unreleased_good(), u(1));

        // Final remainder flush of 1 succeeds without deadlock because remaining_unconfirmed == 0.
        s10 = apply_transfer(s10, lot, u(1)).unwrap();
        assert_eq!(s10.released_to_next, u(9));
        assert!(flow_invariants_hold(lot, &[s10, s20]));
    }

    #[test]
    fn closed_gate_blocks_transfer_and_short_lot_flushes_cleanly() {
        let short_lot = u(3);
        let mut s10 = slot(10, u(5));
        s10.gate_open = false;
        s10 = apply_confirm(s10, short_lot, u(3), 0, false).unwrap();

        assert!(matches!(
            apply_transfer(s10, short_lot, u(3)),
            Err(OpFlowError::GateClosed { seq: 10 })
        ));

        // Opening the QA gate lets the 3-unit short lot flush even though min_send_ahead is 5.
        s10.gate_open = true;
        s10 = apply_transfer(s10, short_lot, u(3)).unwrap();
        assert_eq!(s10.released_to_next, u(3));
    }

    #[test]
    fn remake_expands_supply_preserving_conservation() {
        let mut lot = u(10);
        let mut s10 = slot(10, 0);
        s10 = apply_confirm(s10, lot, u(9), u(1), true).unwrap();
        assert!(matches!(
            apply_confirm(s10, lot, u(1), 0, true),
            Err(OpFlowError::ExceedsInputAvailable { .. })
        ));

        lot = apply_remake(lot, u(1)).unwrap();
        s10 = apply_confirm(s10, lot, u(1), 0, true).unwrap();
        assert_eq!(s10.confirmed_good, u(10));
        assert_eq!(s10.released_to_next, u(10));
        assert!(flow_invariants_hold(lot, &[s10]));
    }

    #[test]
    fn scale_roundtrip_and_overflow_checks() {
        assert_eq!(scale_qty(Decimal::new(25, 1)).unwrap(), 25_000);
        assert_eq!(unscale_qty(25_000), Decimal::new(25, 1));
        assert!(matches!(
            scale_qty(Decimal::from(-1)),
            Err(OpFlowError::NegativeQuantity)
        ));
        assert!(matches!(
            apply_remake(u64::MAX, 1),
            Err(OpFlowError::ArithmeticOverflow)
        ));
    }
}
