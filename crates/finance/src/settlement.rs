#[cfg(verus_only)]
use super::sum_u128;
#[cfg(verus_only)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum CreditError {
    NonPositive,
    ExceedsCredit,
    ExceedsTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct CreditSettlement {
    pub credit_remaining: u128,
    pub target_remaining: u128,
}

/// Apply one credit amount against an open bill or invoice in minor units.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(settled) => {
                amount > 0
                && amount <= credit_available
                && amount <= target_due
                && settled.credit_remaining + amount == credit_available
                && settled.target_remaining + amount == target_due
                && settled.target_remaining - settled.credit_remaining
                    == target_due - credit_available
            }
            Err(CreditError::NonPositive) => amount == 0,
            Err(CreditError::ExceedsCredit) => amount > 0 && amount > credit_available,
            Err(CreditError::ExceedsTarget) =>
                amount > 0 && amount <= credit_available && amount > target_due,
        }
))]
pub fn apply_credit(
    credit_available: u128,
    target_due: u128,
    amount: u128,
) -> Result<CreditSettlement, CreditError> {
    if amount == 0 {
        return Err(CreditError::NonPositive);
    }
    if amount > credit_available {
        return Err(CreditError::ExceedsCredit);
    }
    if amount > target_due {
        return Err(CreditError::ExceedsTarget);
    }
    Ok(CreditSettlement {
        credit_remaining: credit_available - amount,
        target_remaining: target_due - amount,
    })
}

/// Apply a sequence of credit amounts in minor units, preserving both balances and net debt.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(settled) => {
                let total = sum_u128(amounts@, amounts@.len() as int);
                total <= credit_face
                && total <= target_face
                && settled.credit_remaining + total == credit_face
                && settled.target_remaining + total == target_face
                && settled.target_remaining - settled.credit_remaining
                    == target_face - credit_face
                && forall|i: int| 0 <= i < amounts@.len() ==> amounts@[i] > 0
            }
            Err(_) => true,
        }
))]
pub fn apply_credit_sequence(
    credit_face: u128,
    target_face: u128,
    amounts: &[u128],
) -> Result<CreditSettlement, CreditError> {
    let mut credit_remaining = credit_face;
    let mut target_remaining = target_face;
    let mut i = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            i <= amounts.len(),
            credit_remaining + sum_u128(amounts@, i as int) == credit_face,
            target_remaining + sum_u128(amounts@, i as int) == target_face,
            forall|k: int| 0 <= k < i ==> amounts@[k] > 0,
        decreases amounts.len() - i,
    ))]
    while i < amounts.len() {
        let settled = apply_credit(credit_remaining, target_remaining, amounts[i])?;
        credit_remaining = settled.credit_remaining;
        target_remaining = settled.target_remaining;
        i += 1;
    }
    Ok(CreditSettlement {
        credit_remaining,
        target_remaining,
    })
}

/// Settle a bill or invoice balance with cash in minor units.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(remaining) => {
                amount > 0
                && amount <= target_due
                && remaining + amount == target_due
            }
            Err(CreditError::NonPositive) => amount == 0,
            Err(CreditError::ExceedsTarget) => amount > 0 && amount > target_due,
            Err(CreditError::ExceedsCredit) => false,
        }
))]
pub fn settle_payment(target_due: u128, amount: u128) -> Result<u128, CreditError> {
    if amount == 0 {
        return Err(CreditError::NonPositive);
    }
    if amount > target_due {
        return Err(CreditError::ExceedsTarget);
    }
    Ok(target_due - amount)
}
