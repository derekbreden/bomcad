use std::cmp::Ordering::{self, Greater, Less};
#[cfg(verus_only)]
use vstd::prelude::*;

/// Each balance travels with its ordering relative to zero. The last
/// comparison orders the two balances without changing their precision.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.is_some() == (left.1 == right.1 && left.1 != Ordering::Equal),
        left.1 == Greater && right.1 == Greater ==>
            result == Some(if relative == Greater { right.0 } else { left.0 }),
        left.1 == Less && right.1 == Less ==>
            result == Some(if relative == Less { right.0 } else { left.0 }),
))]
pub fn reciprocal<T>(left: (T, Ordering), right: (T, Ordering), relative: Ordering) -> Option<T> {
    match (left.1, right.1, relative) {
        (Greater, Greater, Greater) | (Less, Less, Less) => Some(right.0),
        (Greater, Greater, _) | (Less, Less, _) => Some(left.0),
        _ => None,
    }
}
