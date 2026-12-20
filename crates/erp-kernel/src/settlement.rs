//! Bill credit-note settlement and customer deposit conservation.

#[cfg(verus_only)]
use vstd::prelude::*;

/// Failure when applying a credit or replaying customer deposits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum SettlementError {
    NonPositive,
    ExceedsCredit,
    ExceedsTarget,
    DepositOverspent,
}

/// Proof-carrying result of applying a credit against an open bill or invoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct CreditApplication {
    credit_remaining: u128,
    target_remaining: u128,
}

impl CreditApplication {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self.spec_credit_remaining()
    ))]
    pub fn credit_remaining(&self) -> u128 {
        self.credit_remaining
    }

    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self.spec_target_remaining()
    ))]
    pub fn target_remaining(&self) -> u128 {
        self.target_remaining
    }
}

/// Customer deposit recognition lifecycle state.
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

/// Proof-carrying result of applying or recognizing one customer deposit amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct DepositAllocation {
    recognized_total: u128,
    deposit_remaining: u128,
    invoice_remaining: u128,
    status: DepositStatus,
}

impl DepositAllocation {
    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_recognized_total()))]
    pub fn recognized_total(&self) -> u128 {
        self.recognized_total
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_deposit_remaining()))]
    pub fn deposit_remaining(&self) -> u128 {
        self.deposit_remaining
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_invoice_remaining()))]
    pub fn invoice_remaining(&self) -> u128 {
        self.invoice_remaining
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_status()))]
    pub fn status(&self) -> DepositStatus {
        self.status
    }
}

/// Decision for a customer deposit application or recognition request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub enum DepositDecision {
    Apply(DepositAllocation),
    Repeat,
    DuplicateId,
    NonPositive,
    ExceedsDeposit,
    ExceedsInvoice,
}

/// Proof-carrying replayed state of a customer deposit across all active recognitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct DepositReplay {
    recognized: u128,
    remaining: u128,
    status: DepositStatus,
}

impl DepositReplay {
    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_recognized()))]
    pub fn recognized(&self) -> u128 {
        self.recognized
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_remaining()))]
    pub fn remaining(&self) -> u128 {
        self.remaining
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.spec_status()))]
    pub fn status(&self) -> DepositStatus {
        self.status
    }
}

#[cfg(verus_only)]
verus! {
    impl CreditApplication {
        pub closed spec fn spec_credit_remaining(&self) -> u128 { self.credit_remaining }
        pub closed spec fn spec_target_remaining(&self) -> u128 { self.target_remaining }
    }

    impl DepositAllocation {
        pub closed spec fn spec_recognized_total(&self) -> u128 { self.recognized_total }
        pub closed spec fn spec_deposit_remaining(&self) -> u128 { self.deposit_remaining }
        pub closed spec fn spec_invoice_remaining(&self) -> u128 { self.invoice_remaining }
        pub closed spec fn spec_status(&self) -> DepositStatus { self.status }
    }

    impl DepositReplay {
        pub closed spec fn spec_recognized(&self) -> u128 { self.recognized }
        pub closed spec fn spec_remaining(&self) -> u128 { self.remaining }
        pub closed spec fn spec_status(&self) -> DepositStatus { self.status }
    }

    pub open spec fn sum_u128(values: Seq<u128>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { sum_u128(values, n - 1) + values[n - 1] }
    }

    pub closed spec fn spec_allocate_deposit(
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
                        alloc.spec_deposit_remaining() == 0
                        && alloc.spec_status() == DepositStatus::Recognized
                        && spec_allocate_deposit(
                            original,
                            alloc.spec_recognized_total(),
                            alloc.spec_deposit_remaining(),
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
}

/// Apply one credit amount against an open bill or invoice in minor units, preserving net debt.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(settled) => {
                amount > 0
                && amount <= credit_available
                && amount <= target_due
                && settled.spec_credit_remaining() + amount == credit_available
                && settled.spec_target_remaining() + amount == target_due
                && settled.spec_target_remaining() - settled.spec_credit_remaining()
                    == target_due - credit_available
            }
            Err(SettlementError::NonPositive) => amount == 0,
            Err(SettlementError::ExceedsCredit) => amount > 0 && amount > credit_available,
            Err(SettlementError::ExceedsTarget) =>
                amount > 0 && amount <= credit_available && amount > target_due,
            Err(SettlementError::DepositOverspent) => false,
        }
))]
pub fn apply_credit(
    credit_available: u128,
    target_due: u128,
    amount: u128,
) -> Result<CreditApplication, SettlementError> {
    if amount == 0 {
        return Err(SettlementError::NonPositive);
    }
    if amount > credit_available {
        return Err(SettlementError::ExceedsCredit);
    }
    if amount > target_due {
        return Err(SettlementError::ExceedsTarget);
    }
    Ok(CreditApplication {
        credit_remaining: credit_available - amount,
        target_remaining: target_due - amount,
    })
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
                && alloc.spec_recognized_total() == recognized + amount
                && alloc.spec_recognized_total() + alloc.spec_deposit_remaining() == original
                && (alloc.spec_deposit_remaining() == 0) == (alloc.spec_status() == DepositStatus::Recognized)
                && (alloc.spec_deposit_remaining() > 0)
                    == (alloc.spec_status() == DepositStatus::PartiallyRecognized)
                && match invoice_due {
                    Some(due) => amount <= due && alloc.spec_invoice_remaining() + amount == due,
                    None => alloc.spec_invoice_remaining() == 0,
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
            Ok(replay) => {
                let total = sum_u128(amounts@, amounts@.len() as int);
                total <= original
                && replay.spec_recognized() == total
                && replay.spec_recognized() + replay.spec_remaining() == original
                && (replay.spec_recognized() == 0 ==> replay.spec_status() == DepositStatus::Open)
                && (replay.spec_recognized() > 0 && replay.spec_remaining() == 0
                    ==> replay.spec_status() == DepositStatus::Recognized)
                && (replay.spec_recognized() > 0 && replay.spec_remaining() > 0
                    ==> replay.spec_status() == DepositStatus::PartiallyRecognized)
            }
            Err(SettlementError::DepositOverspent) =>
                sum_u128(amounts@, amounts@.len() as int) > original,
            Err(_) => false,
        }
))]
pub fn replay_recognitions(
    original: u128,
    amounts: &[u128],
) -> Result<DepositReplay, SettlementError> {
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
            #[cfg(verus_only)]
            proof! {
                sum_u128_prefix(amounts@, i as int + 1);
            }
            return Err(SettlementError::DepositOverspent);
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
    Ok(DepositReplay {
        recognized,
        remaining,
        status,
    })
}

#[cfg(verus_only)]
verus! {
    proof fn sum_u128_prefix(values: Seq<u128>, n: int)
        requires
            0 <= n <= values.len(),
        ensures
            sum_u128(values, n) <= sum_u128(values, values.len() as int),
        decreases values.len() - n
    {
        if n < values.len() {
            sum_u128_prefix(values, n + 1);
        }
    }
}
