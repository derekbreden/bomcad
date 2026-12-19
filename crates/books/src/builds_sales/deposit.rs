#[cfg(verus_only)]
use super::{spec_allocate_deposit, sum_u128};
#[cfg(verus_only)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum DepositStatus {
    Open,
    PartiallyRecognized,
    Recognized,
}

impl DepositStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::PartiallyRecognized => "partially_recognized",
            Self::Recognized => "recognized",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct DepositAllocation {
    pub recognized_total: u128,
    pub deposit_remaining: u128,
    pub invoice_remaining: u128,
    pub status: DepositStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum DepositDecision {
    Apply(DepositAllocation),
    Repeat,
    DuplicateId,
    NonPositive,
    ExceedsDeposit,
    ExceedsInvoice,
}

/// The spendable advance on a date is bounded by both the as-of balance and latest balance.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result <= as_of_remaining,
        result <= latest_remaining,
        result == as_of_remaining || result == latest_remaining,
))]
pub fn available_balance(as_of_remaining: u128, latest_remaining: u128) -> u128 {
    if as_of_remaining <= latest_remaining {
        as_of_remaining
    } else {
        latest_remaining
    }
}

/// Decide and compute one customer deposit recognition or invoice application in minor units.
#[cfg_attr(verus_only, verus_spec(result =>
    requires
        recognized <= original,
        available <= original - recognized,
    ensures
        result == spec_allocate_deposit(
            original,
            recognized,
            available,
            invoice_due,
            amount,
            already_recorded,
            same_request,
        ),
        match result {
            DepositDecision::Apply(alloc) => {
                amount > 0
                && !already_recorded
                && amount <= available
                && alloc.recognized_total == recognized + amount
                && alloc.recognized_total + alloc.deposit_remaining == original
                && (alloc.deposit_remaining == 0) == (alloc.status == DepositStatus::Recognized)
                && (alloc.deposit_remaining > 0)
                    == (alloc.status == DepositStatus::PartiallyRecognized)
                && match invoice_due {
                    Some(due) => amount <= due && alloc.invoice_remaining + amount == due,
                    None => alloc.invoice_remaining == 0,
                }
            }
            DepositDecision::Repeat => amount > 0 && already_recorded && same_request,
            DepositDecision::DuplicateId => amount > 0 && already_recorded && !same_request,
            DepositDecision::NonPositive => amount == 0,
            DepositDecision::ExceedsDeposit =>
                amount > 0 && !already_recorded && amount > available,
            DepositDecision::ExceedsInvoice =>
                amount > 0
                && !already_recorded
                && amount <= available
                && match invoice_due {
                    Some(due) => amount > due,
                    None => false,
                },
        }
))]
pub fn allocate_deposit(
    original: u128,
    recognized: u128,
    available: u128,
    invoice_due: Option<u128>,
    amount: u128,
    already_recorded: bool,
    same_request: bool,
) -> DepositDecision {
    if amount == 0 {
        return DepositDecision::NonPositive;
    }
    if already_recorded {
        return if same_request {
            DepositDecision::Repeat
        } else {
            DepositDecision::DuplicateId
        };
    }
    if amount > available {
        return DepositDecision::ExceedsDeposit;
    }
    let invoice_remaining = match invoice_due {
        Some(due) => {
            if amount > due {
                return DepositDecision::ExceedsInvoice;
            }
            due - amount
        }
        None => 0,
    };
    let recognized_total = recognized + amount;
    let deposit_remaining = original - recognized_total;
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

/// Replay a deposit's active recognitions in minor units, rejecting any overspend.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Some((recognized, remaining, status)) => {
                let total = sum_u128(amounts@, amounts@.len() as int);
                total <= original
                && recognized == total
                && recognized + remaining == original
                && (recognized == 0 ==> status == DepositStatus::Open)
                && (recognized > 0 && remaining == 0 ==> status == DepositStatus::Recognized)
                && (recognized > 0 && remaining > 0
                    ==> status == DepositStatus::PartiallyRecognized)
            }
            None => true,
        }
))]
pub fn replay_recognitions(
    original: u128,
    amounts: &[u128],
) -> Option<(u128, u128, DepositStatus)> {
    let mut recognized = 0u128;
    let mut i = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            i <= amounts.len(),
            recognized <= original,
            recognized == sum_u128(amounts@, i as int),
        decreases amounts.len() - i,
    ))]
    while i < amounts.len() {
        let amt = amounts[i];
        if amt > original - recognized {
            return None;
        }
        recognized += amt;
        i += 1;
    }
    let remaining = original - recognized;
    let status = if recognized == 0 {
        DepositStatus::Open
    } else if remaining == 0 {
        DepositStatus::Recognized
    } else {
        DepositStatus::PartiallyRecognized
    };
    Some((recognized, remaining, status))
}
