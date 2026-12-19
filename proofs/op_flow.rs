//! Proofs for shop-floor operation confirmation, partial downstream transfer,
//! send-ahead release safety, and scrap-remake conservation.

#[path = "../crates/ops/src/op_flow.rs"]
pub mod core;

use core::OpFlowSlot;
use vstd::prelude::*;

verus! {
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

    pub open spec fn spec_sat_sub(a: u64, b: u64) -> int {
        if a >= b { a - b } else { 0 }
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

    /// Expanding lot supply for remake preserves every slot invariant across the routing chain.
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

    /// Exact unit conservation across any valid routing prefix of length `n`:
    /// finished output + total scrap + in-process + awaiting transfer == lot supply.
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

    /// A finished lot or short lot with positive unreleased good units can always flush
    /// its full remainder when the inspection hold is open, preventing deadlock.
    pub proof fn final_or_short_lot_remainder_flushes_without_deadlock(
        slot: OpFlowSlot,
        input_avail: u64,
    )
        requires
            spec_slot_valid(slot, input_avail),
            slot.gate_open,
            slot.confirmed_good > slot.released_to_next,
            (input_avail == slot.confirmed_good + slot.confirmed_scrap)
                || ((slot.confirmed_good - slot.released_to_next)
                    + (input_avail - (slot.confirmed_good + slot.confirmed_scrap))
                    < slot.min_send_ahead),
        ensures
            spec_is_final_flush(slot, input_avail, (slot.confirmed_good - slot.released_to_next) as u64),
    {
    }
}
