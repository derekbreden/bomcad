//! Check void lifecycle decision and atomic posting batch ordering.

#[cfg(verus_only)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum CheckStatus {
    Issued,
    Cleared,
    Voided,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub enum VoidDecision {
    Post,
    Repeat,
    AlreadyVoided,
    Cleared,
    BeforeIssue,
}

/// Proof-carrying ordered event batch for an atomic check void.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct VoidPostingBatch<T> {
    events: Vec<T>,
}

impl<T> VoidPostingBatch<T> {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result@ == self.spec_events()
    ))]
    pub fn into_vec(self) -> Vec<T> {
        self.events
    }
}

#[cfg(verus_only)]
verus! {
    impl<T> VoidPostingBatch<T> {
        pub closed spec fn spec_events(&self) -> Seq<T> {
            self.events@
        }
    }
}

#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        (result == VoidDecision::Post) == (status == CheckStatus::Issued && on_or_after_issue),
        (result == VoidDecision::Repeat) == (status == CheckStatus::Voided && same_void),
        (result == VoidDecision::AlreadyVoided) == (status == CheckStatus::Voided && !same_void),
        (result == VoidDecision::Cleared) == (status == CheckStatus::Cleared),
        (result == VoidDecision::BeforeIssue) == (status == CheckStatus::Issued && !on_or_after_issue),
))]
pub fn decide_void(status: CheckStatus, on_or_after_issue: bool, same_void: bool) -> VoidDecision {
    match status {
        CheckStatus::Voided if same_void => VoidDecision::Repeat,
        CheckStatus::Voided => VoidDecision::AlreadyVoided,
        CheckStatus::Cleared => VoidDecision::Cleared,
        CheckStatus::Issued if on_or_after_issue => VoidDecision::Post,
        CheckStatus::Issued => VoidDecision::BeforeIssue,
    }
}

#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.spec_events().len() == payments@.len() + 2,
        result.spec_events()[0] == reversal,
        result.spec_events().last() == check,
        forall|i: int| 0 <= i < payments@.len()
            ==> #[trigger] result.spec_events()[i + 1] == payments@[i],
))]
pub fn void_batch<T>(reversal: T, mut payments: Vec<T>, check: T) -> VoidPostingBatch<T> {
    payments.insert(0, reversal);
    payments.push(check);
    VoidPostingBatch { events: payments }
}
