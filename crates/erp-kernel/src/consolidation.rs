//! Reciprocal intercompany elimination offset with signed balance conservation.

#[cfg(verus_only)]
use vstd::prelude::*;

/// Proof-carrying elimination adjustment for a reciprocal intercompany balance pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct EliminationOffset {
    amount: i128,
}

impl EliminationOffset {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self.spec_amount()
    ))]
    pub fn amount(self) -> i128 {
        self.amount
    }
}

#[cfg(verus_only)]
verus! {
    impl EliminationOffset {
        pub closed spec fn spec_amount(&self) -> i128 {
            self.amount
        }
    }
    pub open spec fn spec_min(a: int, b: int) -> int {
        if a <= b { a } else { b }
    }

    pub open spec fn spec_max(a: int, b: int) -> int {
        if a >= b { a } else { b }
    }

    pub open spec fn spec_common(a: int, b: int) -> int {
        if a > 0 && b > 0 {
            spec_min(a, b)
        } else if a < 0 && b < 0 {
            spec_max(a, b)
        } else {
            0
        }
    }
}

/// Computes the signed intercompany elimination amount bounded by the smaller magnitude
/// of two same-sign reciprocal balances, preserving `(left - m) - (right - m) == left - right`.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.spec_amount() as int == spec_common(left as int, right as int),
        (left as int - result.spec_amount() as int) - (right as int - result.spec_amount() as int)
            == left as int - right as int,
        spec_min(0, left as int) <= result.spec_amount() as int <= spec_max(0, left as int),
        spec_min(0, right as int) <= result.spec_amount() as int <= spec_max(0, right as int),
        (left as int - result.spec_amount() as int == 0)
            || (right as int - result.spec_amount() as int == 0)
            || (left < 0 && right > 0)
            || (left > 0 && right < 0),
))]
pub fn reciprocal_offset(left: i128, right: i128) -> EliminationOffset {
    let amount = if left > 0 && right > 0 {
        if left <= right { left } else { right }
    } else if left < 0 && right < 0 {
        if left >= right { left } else { right }
    } else {
        0
    };
    EliminationOffset { amount }
}
