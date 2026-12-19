//! Proofs for customer invoice deposit allocation and non-double-application.

#[path = "../crates/books/src/builds_sales/deposit.rs"]
pub mod core;

use core::{DepositAllocation, DepositDecision, DepositStatus};
use vstd::prelude::*;

verus! {
    pub open spec fn sum_u128(values: Seq<u128>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { sum_u128(values, n - 1) + values[n - 1] }
    }

    pub open spec fn spec_allocate_deposit(
        original: u128,
        recognized: u128,
        available: u128,
        invoice_due: Option<u128>,
        amount: u128,
        already_recorded: bool,
        same_request: bool,
    ) -> DepositDecision {
        if amount == 0 {
            DepositDecision::NonPositive
        } else if already_recorded {
            if same_request {
                DepositDecision::Repeat
            } else {
                DepositDecision::DuplicateId
            }
        } else if amount > available {
            DepositDecision::ExceedsDeposit
        } else {
            match invoice_due {
                Some(due) if amount > due => DepositDecision::ExceedsInvoice,
                _ => {
                    let recognized_total = (recognized + amount) as u128;
                    let deposit_remaining = (original - recognized_total) as u128;
                    let invoice_remaining = match invoice_due {
                        Some(due) => (due - amount) as u128,
                        None => 0u128,
                    };
                    let status = if deposit_remaining == 0 {
                        DepositStatus::Recognized
                    } else {
                        DepositStatus::PartiallyRecognized
                    };
                    DepositDecision::Apply(DepositAllocation {
                        recognized_total,
                        deposit_remaining,
                        invoice_remaining,
                        status,
                    })
                }
            }
        }
    }

    /// Spending the full remaining deposit exhausts it for any subsequent invoice or recognition.
    pub proof fn full_deposit_exhausts_for_subsequent_use(
        original: u128,
        recognized: u128,
        invoice_due: Option<u128>,
        next_invoice: Option<u128>,
        next_amount: u128,
    )
        requires
            recognized < original,
            next_amount > 0,
            match invoice_due {
                Some(due) => original - recognized <= due,
                None => true,
            },
        ensures
            ({
                let full = (original - recognized) as u128;
                let first = spec_allocate_deposit(
                    original, recognized, full, invoice_due, full, false, false,
                );
                match first {
                    DepositDecision::Apply(alloc) => {
                        alloc.deposit_remaining == 0
                        && alloc.status == DepositStatus::Recognized
                        && spec_allocate_deposit(
                            original,
                            alloc.recognized_total,
                            alloc.deposit_remaining,
                            next_invoice,
                            next_amount,
                            false,
                            false,
                        ) == DepositDecision::ExceedsDeposit
                    }
                    _ => false,
                }
            }),
    {
    }

    /// Replaying the same recognition ID returns Repeat and never deducts twice.
    pub proof fn repeated_recognition_id_never_double_applies(
        original: u128,
        recognized: u128,
        available: u128,
        invoice_due: Option<u128>,
        amount: u128,
        same_request: bool,
    )
        requires
            amount > 0,
        ensures
            match spec_allocate_deposit(
                original, recognized, available, invoice_due, amount, true, same_request,
            ) {
                DepositDecision::Repeat => same_request,
                DepositDecision::DuplicateId => !same_request,
                _ => false,
            },
    {
    }
}
