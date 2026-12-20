//! Shop-floor operation confirmation, partial transfer, scrap-remake conservation,
//! and overlapped transfer-batch sizing.

#[cfg(verus_only)]
use vstd::prelude::*;

/// Validation failures returned by operation-flow transitions.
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
    HoldActive {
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

/// Scaled-integer flow accounting state for a single routing operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct OpFlowSlot {
    pub seq: u32,
    pub min_send_ahead: u64,
    pub confirmed_good: u64,
    pub confirmed_scrap: u64,
    pub released_to_next: u64,
    pub inspection_open: bool,
}

/// Proof-carrying slot produced by a verified operation confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct ConfirmedOpSlot {
    slot: OpFlowSlot,
    auto_released_qty: u64,
}

impl ConfirmedOpSlot {
    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_slot()))]
    pub fn slot(&self) -> OpFlowSlot {
        self.slot
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_auto_released_qty()))]
    pub fn auto_released_qty(&self) -> u64 {
        self.auto_released_qty
    }
}

/// Proof-carrying slot produced by a verified downstream unit transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct TransferredOpSlot {
    slot: OpFlowSlot,
    transferred_qty: u64,
}

impl TransferredOpSlot {
    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_slot()))]
    pub fn slot(&self) -> OpFlowSlot {
        self.slot
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_transferred_qty()))]
    pub fn transferred_qty(&self) -> u64 {
        self.transferred_qty
    }
}

/// Proof-carrying expanded gross lot supply after scheduling a remake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct ExpandedLotSupply {
    lot_supply: u64,
}

impl ExpandedLotSupply {
    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_lot_supply()))]
    pub fn lot_supply(&self) -> u64 {
        self.lot_supply
    }
}

/// Proof-carrying head and tail duration partition for an overlapped APS operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct OverlapSplit {
    head_minutes: u128,
    tail_minutes: u128,
}

impl OverlapSplit {
    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_head_minutes()))]
    pub fn head_minutes(&self) -> u128 {
        self.head_minutes
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_tail_minutes()))]
    pub fn tail_minutes(&self) -> u128 {
        self.tail_minutes
    }
}

#[cfg(verus_only)]
verus! {
    impl ConfirmedOpSlot {
        pub closed spec fn spec_slot(&self) -> OpFlowSlot { self.slot }
        pub closed spec fn spec_auto_released_qty(&self) -> u64 { self.auto_released_qty }
    }

    impl TransferredOpSlot {
        pub closed spec fn spec_slot(&self) -> OpFlowSlot { self.slot }
        pub closed spec fn spec_transferred_qty(&self) -> u64 { self.transferred_qty }
    }

    impl ExpandedLotSupply {
        pub closed spec fn spec_lot_supply(&self) -> u64 { self.lot_supply }
    }

    impl OverlapSplit {
        pub closed spec fn spec_head_minutes(&self) -> u128 { self.head_minutes }
        pub closed spec fn spec_tail_minutes(&self) -> u128 { self.tail_minutes }
    }
    pub open spec fn spec_slot_valid(slot: OpFlowSlot, input_avail: u64) -> bool {
        slot.confirmed_good + slot.confirmed_scrap <= input_avail
            && slot.released_to_next <= slot.confirmed_good
    }

    pub open spec fn spec_input_avail(lot_supply: u64, slots: Seq<OpFlowSlot>, index: int) -> u64 {
        if index <= 0 {
            lot_supply
        } else {
            slots[index - 1].released_to_next
        }
    }

    pub open spec fn spec_chain_valid(lot_supply: u64, slots: Seq<OpFlowSlot>) -> bool {
        forall|k: int| 0 <= k < slots.len() ==>
            spec_slot_valid(#[trigger] slots[k], spec_input_avail(lot_supply, slots, k))
    }

    pub open spec fn spec_sat_add_u64(a: int, b: int) -> int {
        if a + b > u64::MAX { u64::MAX as int } else { a + b }
    }

    pub open spec fn spec_is_final_flush(
        slot: OpFlowSlot,
        input_avail: u64,
        transfer_qty: u64,
    ) -> bool {
        let releasable = (slot.confirmed_good - slot.released_to_next) as int;
        let confirmed_total = (slot.confirmed_good + slot.confirmed_scrap) as int;
        let remaining_unconfirmed = if input_avail as int >= confirmed_total {
            input_avail as int - confirmed_total
        } else {
            0
        };
        let max_possible = spec_sat_add_u64(releasable, remaining_unconfirmed);
        transfer_qty as int == releasable
            && (remaining_unconfirmed == 0 || max_possible < slot.min_send_ahead as int)
    }

    pub open spec fn spec_total_scrap(slots: Seq<OpFlowSlot>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { spec_total_scrap(slots, n - 1) + slots[n - 1].confirmed_scrap }
    }

    pub open spec fn spec_in_process(lot_supply: u64, slots: Seq<OpFlowSlot>, n: int) -> int
        decreases n
    {
        if n <= 0 {
            0
        } else {
            let s = slots[n - 1];
            let avail = spec_input_avail(lot_supply, slots, n - 1) as int;
            spec_in_process(lot_supply, slots, n - 1)
                + (avail - (s.confirmed_good as int + s.confirmed_scrap as int))
        }
    }

    pub open spec fn spec_awaiting_transfer(slots: Seq<OpFlowSlot>, n: int) -> int
        decreases n
    {
        if n <= 0 {
            0
        } else {
            let s = slots[n - 1];
            spec_awaiting_transfer(slots, n - 1)
                + (s.confirmed_good as int - s.released_to_next as int)
        }
    }

    pub open spec fn spec_finished_output(lot_supply: u64, slots: Seq<OpFlowSlot>, n: int) -> int {
        if n <= 0 {
            lot_supply as int
        } else {
            slots[n - 1].released_to_next as int
        }
    }

    pub proof fn remake_preserves_chain_invariants(
        lot_supply: u64,
        remake_qty: u64,
        slots: Seq<OpFlowSlot>,
    )
        requires
            spec_chain_valid(lot_supply, slots),
            lot_supply + remake_qty <= u64::MAX,
        ensures
            spec_chain_valid((lot_supply + remake_qty) as u64, slots),
    {
        assert forall|k: int| 0 <= k < slots.len() implies
            spec_slot_valid(#[trigger] slots[k], spec_input_avail((lot_supply + remake_qty) as u64, slots, k))
        by {
            assert(spec_slot_valid(slots[k], spec_input_avail(lot_supply, slots, k)));
        }
    }

    pub proof fn chain_partition_conserves(
        lot_supply: u64,
        slots: Seq<OpFlowSlot>,
        n: int,
    )
        requires
            0 <= n <= slots.len(),
            spec_chain_valid(lot_supply, slots),
        ensures
            spec_finished_output(lot_supply, slots, n)
                + spec_total_scrap(slots, n)
                + spec_in_process(lot_supply, slots, n)
                + spec_awaiting_transfer(slots, n)
                == lot_supply as int,
        decreases n
    {
        if n > 0 {
            chain_partition_conserves(lot_supply, slots, n - 1);
            assert(spec_slot_valid(slots[n - 1], spec_input_avail(lot_supply, slots, n - 1)));
        }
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

/// Confirms `good` and `scrap` units on `slot`, enforcing
/// `confirmed_good + confirmed_scrap <= input_avail` and `released_to_next <= confirmed_good`.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(confirmed) => {
                let next = confirmed.spec_slot();
                next.seq == slot.seq
                && next.min_send_ahead == slot.min_send_ahead
                && next.inspection_open == slot.inspection_open
                && next.confirmed_good == slot.confirmed_good + good
                && next.confirmed_scrap == slot.confirmed_scrap + scrap
                && next.confirmed_good + next.confirmed_scrap <= input_avail
                && next.released_to_next <= next.confirmed_good
                && ((auto_release && slot.inspection_open)
                    ==> (next.released_to_next == slot.released_to_next + good
                        && confirmed.spec_auto_released_qty() == good))
                && (!(auto_release && slot.inspection_open)
                    ==> (next.released_to_next == slot.released_to_next
                        && confirmed.spec_auto_released_qty() == 0))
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
                || (auto_release && slot.inspection_open && slot.released_to_next + good > u64::MAX),
            Err(_) => false,
        }
))]
pub fn apply_confirm(
    slot: OpFlowSlot,
    input_avail: u64,
    good: u64,
    scrap: u64,
    auto_release: bool,
) -> Result<ConfirmedOpSlot, OpFlowError> {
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
    let (next_released, auto_released_qty) = if auto_release && slot.inspection_open {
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
        (rel, good)
    } else {
        if slot.released_to_next > next_good {
            return Err(OpFlowError::ExceedsConfirmedGood {
                seq: slot.seq,
                requested: 0,
                releasable: 0,
            });
        }
        (slot.released_to_next, 0)
    };

    Ok(ConfirmedOpSlot {
        slot: OpFlowSlot {
            seq: slot.seq,
            min_send_ahead: slot.min_send_ahead,
            confirmed_good: next_good,
            confirmed_scrap: next_scrap,
            released_to_next: next_released,
            inspection_open: slot.inspection_open,
        },
        auto_released_qty,
    })
}

/// Transfers `transfer_qty` confirmed good units from `slot` to the next operation.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(transferred) => {
                let next = transferred.spec_slot();
                transfer_qty > 0
                && transferred.spec_transferred_qty() == transfer_qty
                && slot.inspection_open
                && next.seq == slot.seq
                && next.min_send_ahead == slot.min_send_ahead
                && next.inspection_open == slot.inspection_open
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
            Err(OpFlowError::HoldActive { .. }) => transfer_qty > 0 && !slot.inspection_open,
            Err(OpFlowError::ExceedsConfirmedGood { .. }) =>
                transfer_qty > 0
                && slot.inspection_open
                && (slot.released_to_next > slot.confirmed_good
                    || transfer_qty > slot.confirmed_good - slot.released_to_next),
            Err(OpFlowError::BelowMinSendAhead { .. }) =>
                transfer_qty > 0
                && slot.inspection_open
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
) -> Result<TransferredOpSlot, OpFlowError> {
    if transfer_qty == 0 {
        return Err(OpFlowError::ZeroQuantity);
    }
    if !slot.inspection_open {
        return Err(OpFlowError::HoldActive { seq: slot.seq });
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
    Ok(TransferredOpSlot {
        slot: OpFlowSlot {
            seq: slot.seq,
            min_send_ahead: slot.min_send_ahead,
            confirmed_good: slot.confirmed_good,
            confirmed_scrap: slot.confirmed_scrap,
            released_to_next: next_released,
            inspection_open: slot.inspection_open,
        },
        transferred_qty: transfer_qty,
    })
}

/// Expands gross lot supply at operation 0 when scrap is scheduled for remake.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(expanded) => remake_qty > 0 && expanded.spec_lot_supply() == lot_supply + remake_qty,
            Err(OpFlowError::ZeroQuantity) => remake_qty == 0,
            Err(OpFlowError::ArithmeticOverflow) =>
                remake_qty > 0 && lot_supply + remake_qty > u64::MAX,
            Err(_) => false,
        }
))]
pub fn apply_remake(lot_supply: u64, remake_qty: u64) -> Result<ExpandedLotSupply, OpFlowError> {
    if remake_qty == 0 {
        return Err(OpFlowError::ZeroQuantity);
    }
    let next = lot_supply
        .checked_add(remake_qty)
        .ok_or(OpFlowError::ArithmeticOverflow)?;
    Ok(ExpandedLotSupply { lot_supply: next })
}

/// Computes the final transfer batch size in `(0, min(job_qty, batch)]` for overlapped scheduling.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        (job_qty == 0 || batch == 0) ==> result == 0,
        (job_qty > 0 && batch > 0) ==> (
            0 < result
            && result <= batch
            && result <= job_qty
            && (job_qty % batch == 0 ==> result == batch)
            && (job_qty % batch != 0 ==> result == job_qty % batch)
        ),
))]
pub fn last_batch_qty(job_qty: u128, batch: u128) -> u128 {
    if job_qty == 0 || batch == 0 {
        return 0;
    }
    let rem = job_qty % batch;
    if rem == 0 {
        #[cfg(verus_only)]
        proof! {
            use vstd::arithmetic::div_mod::*;
            lemma_fundamental_div_mod(job_qty as int, batch as int);
            let q = (job_qty as int) / (batch as int);
            if q <= 0 {
                assert((batch as int) * q <= 0) by (nonlinear_arith)
                    requires batch > 0, q <= 0;
            }
            assert(batch <= job_qty) by (nonlinear_arith)
                requires job_qty as int == (batch as int) * q, q >= 1, batch > 0;
        }
        batch
    } else {
        #[cfg(verus_only)]
        proof! {
            use vstd::arithmetic::div_mod::*;
            lemma_mod_bound(job_qty as int, batch as int);
            lemma_fundamental_div_mod(job_qty as int, batch as int);
            let q = (job_qty as int) / (batch as int);
            assert(q >= 0) by {
                lemma_div_pos_is_pos(job_qty as int, batch as int);
            };
            assert((batch as int) * q >= 0) by (nonlinear_arith)
                requires batch > 0, q >= 0;
        }
        rem
    }
}

/// Partitions an overlapped operation's `active_minutes` into `head + tail == active_minutes`
/// where `tail` is the non-overtake final-batch tail bounded by `active_minutes`.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.spec_head_minutes() + result.spec_tail_minutes() == active_minutes,
        result.spec_tail_minutes() <= active_minutes,
        result.spec_tail_minutes() <= raw_tail_minutes,
        raw_tail_minutes <= active_minutes ==> result.spec_tail_minutes() == raw_tail_minutes,
))]
pub fn split_overlap_minutes(active_minutes: u128, raw_tail_minutes: u128) -> OverlapSplit {
    let tail_minutes = if raw_tail_minutes <= active_minutes {
        raw_tail_minutes
    } else {
        active_minutes
    };
    let head_minutes = active_minutes - tail_minutes;
    OverlapSplit {
        head_minutes,
        tail_minutes,
    }
}
