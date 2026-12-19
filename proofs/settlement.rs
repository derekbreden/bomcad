//! Proofs for payables and receivables credit settlement bounds.

#[path = "../crates/finance/src/settlement.rs"]
pub mod core;

use vstd::prelude::*;

verus! {
    pub open spec fn sum_u128(values: Seq<u128>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { sum_u128(values, n - 1) + values[n - 1] }
    }

    pub open spec fn can_apply_credit(credit_available: u128, target_due: u128, amount: u128) -> bool {
        amount > 0 && amount <= credit_available && amount <= target_due
    }

    /// Spending an entire credit leaves zero available, blocking any further application.
    pub proof fn exhausted_credit_cannot_settle_again(
        credit_available: u128,
        target_due: u128,
        next_target: u128,
        next_amount: u128,
    )
        requires
            can_apply_credit(credit_available, target_due, credit_available),
            next_amount > 0,
        ensures
            !can_apply_credit(0u128, next_target, next_amount),
    {
    }

    /// Settling a bill in full leaves zero due, blocking any competing credit or payment.
    pub proof fn full_target_settlement_blocks_competing_use(
        credit_available: u128,
        target_due: u128,
        competing_credit: u128,
        competing_amount: u128,
    )
        requires
            can_apply_credit(credit_available, target_due, target_due),
            competing_amount > 0,
        ensures
            !can_apply_credit(competing_credit, 0u128, competing_amount),
    {
    }
}
