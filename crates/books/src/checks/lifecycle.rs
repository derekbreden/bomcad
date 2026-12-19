#[cfg(verus_only)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(verus_only), derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(not(verus_only), serde(rename_all = "snake_case"))]
#[cfg_attr(verus_only, verus_verify)]
pub enum CheckStatus {
    Issued,
    Cleared,
    Voided,
}

#[cfg_attr(verus_only, verus_verify)]
pub enum VoidDecision {
    Post,
    Repeat,
    AlreadyVoided,
    Cleared,
    BeforeIssue,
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
        result@.len() == payments@.len() + 2,
        result@[0] == reversal,
        result@.last() == check,
        forall|i: int| 0 <= i < payments@.len() ==> #[trigger] result@[i + 1] == payments@[i],
))]
pub fn void_batch<T>(reversal: T, mut payments: Vec<T>, check: T) -> Vec<T> {
    payments.insert(0, reversal);
    payments.push(check);
    payments
}
