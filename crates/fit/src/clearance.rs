use std::cmp::Ordering;

#[cfg(verus_only)]
use super::{spec_box_gap, spec_classify_clearance, spec_interval_gap};
#[cfg(verus_only)]
use vstd::prelude::*;

/// The verdict for how two parts meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(verus_only), derive(serde::Serialize))]
#[cfg_attr(not(verus_only), serde(rename_all = "snake_case"))]
#[cfg_attr(verus_only, verus_verify)]
pub enum State {
    /// The least clearance lies in the range meant, and the travel meant is free.
    Fits,
    /// Less clearance (or more interference) than meant.
    Tight,
    /// More clearance (or less interference) than meant.
    Loose,
    /// The parts cut into each other where the range meant does not allow it, or `a` cuts into
    /// something within the travel meant.
    Cuts,
    /// Could not be measured; `reasons` says why.
    Unmeasured,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Fits => "fits",
            State::Tight => "tight",
            State::Loose => "loose",
            State::Cuts => "cuts",
            State::Unmeasured => "unmeasured",
        }
    }
}

/// Classify a measured clearance against the required range `[lo, hi]` using exact orderings.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        (result == State::Unmeasured) == !signed,
        (result == State::Cuts)
            == (signed && least_vs_zero == Ordering::Less && lo_vs_zero != Ordering::Less),
        (result == State::Tight)
            == (signed
                && !(least_vs_zero == Ordering::Less && lo_vs_zero != Ordering::Less)
                && least_vs_lo == Ordering::Less),
        (result == State::Loose)
            == (signed
                && !(least_vs_zero == Ordering::Less && lo_vs_zero != Ordering::Less)
                && least_vs_lo != Ordering::Less
                && least_vs_hi == Ordering::Greater),
        (result == State::Fits)
            == (signed
                && !(least_vs_zero == Ordering::Less && lo_vs_zero != Ordering::Less)
                && least_vs_lo != Ordering::Less
                && least_vs_hi != Ordering::Greater),
))]
pub fn decide_state(
    signed: bool,
    least_vs_zero: Ordering,
    lo_vs_zero: Ordering,
    least_vs_lo: Ordering,
    least_vs_hi: Ordering,
) -> State {
    if !signed {
        State::Unmeasured
    } else if matches!(least_vs_zero, Ordering::Less) && !matches!(lo_vs_zero, Ordering::Less) {
        State::Cuts
    } else if matches!(least_vs_lo, Ordering::Less) {
        State::Tight
    } else if matches!(least_vs_hi, Ordering::Greater) {
        State::Loose
    } else {
        State::Fits
    }
}

/// Apply a blocked travel finding to an existing clearance verdict.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        (travel_blocked && matches!(state, State::Fits | State::Tight | State::Loose))
            ==> result == State::Cuts,
        (!travel_blocked || matches!(state, State::Cuts | State::Unmeasured))
            ==> result == state,
        state == State::Cuts ==> result == State::Cuts,
        state == State::Unmeasured ==> result == State::Unmeasured,
))]
pub fn apply_travel(state: State, travel_blocked: bool) -> State {
    if travel_blocked && matches!(state, State::Fits | State::Tight | State::Loose) {
        State::Cuts
    } else {
        state
    }
}

/// Whether two closed 1D intervals `[a_lo, a_hi]` and `[b_lo, b_hi]` are strictly separated,
/// given the comparisons `(a_lo vs b_hi)` and `(b_lo vs a_hi)`.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result == (a_lo_vs_b_hi == Ordering::Greater || b_lo_vs_a_hi == Ordering::Greater),
        result == (b_lo_vs_a_hi == Ordering::Greater || a_lo_vs_b_hi == Ordering::Greater),
))]
pub fn intervals_disjoint(a_lo_vs_b_hi: Ordering, b_lo_vs_a_hi: Ordering) -> bool {
    matches!(a_lo_vs_b_hi, Ordering::Greater) || matches!(b_lo_vs_a_hi, Ordering::Greater)
}

/// Exact separation between two closed 1D intervals `[a_lo, a_hi]` and `[b_lo, b_hi]`
/// in integer units (for example, nanometres or micrometres). Zero iff they touch or overlap.
#[cfg_attr(verus_only, verus_spec(result =>
    requires
        a_lo <= a_hi,
        b_lo <= b_hi,
    ensures
        result as int == spec_interval_gap(a_lo as int, a_hi as int, b_lo as int, b_hi as int),
        result as int == spec_interval_gap(b_lo as int, b_hi as int, a_lo as int, a_hi as int),
        (result == 0) == (a_lo <= b_hi && b_lo <= a_hi),
))]
pub fn interval_gap(a_lo: i64, a_hi: i64, b_lo: i64, b_hi: i64) -> u128 {
    if a_hi < b_lo {
        ((b_lo as i128) - (a_hi as i128)) as u128
    } else if b_hi < a_lo {
        ((a_lo as i128) - (b_hi as i128)) as u128
    } else {
        0
    }
}

/// Exact Chebyshev (L-infinity) separation between two 3D axis-aligned boxes in integer units.
/// Zero iff the two boxes intersect on all three axes.
#[cfg_attr(verus_only, verus_spec(result =>
    requires
        a_lo[0] <= a_hi[0] && a_lo[1] <= a_hi[1] && a_lo[2] <= a_hi[2],
        b_lo[0] <= b_hi[0] && b_lo[1] <= b_hi[1] && b_lo[2] <= b_hi[2],
    ensures
        result as int == spec_box_gap(
            a_lo[0] as int, a_hi[0] as int, a_lo[1] as int, a_hi[1] as int, a_lo[2] as int, a_hi[2] as int,
            b_lo[0] as int, b_hi[0] as int, b_lo[1] as int, b_hi[1] as int, b_lo[2] as int, b_hi[2] as int,
        ),
        result as int >= spec_interval_gap(a_lo[0] as int, a_hi[0] as int, b_lo[0] as int, b_hi[0] as int),
        result as int >= spec_interval_gap(a_lo[1] as int, a_hi[1] as int, b_lo[1] as int, b_hi[1] as int),
        result as int >= spec_interval_gap(a_lo[2] as int, a_hi[2] as int, b_lo[2] as int, b_hi[2] as int),
        (result == 0)
            == (a_lo[0] <= b_hi[0] && b_lo[0] <= a_hi[0]
                && a_lo[1] <= b_hi[1] && b_lo[1] <= a_hi[1]
                && a_lo[2] <= b_hi[2] && b_lo[2] <= a_hi[2]),
))]
pub fn box_chebyshev_gap(a_lo: [i64; 3], a_hi: [i64; 3], b_lo: [i64; 3], b_hi: [i64; 3]) -> u128 {
    let gx = interval_gap(a_lo[0], a_hi[0], b_lo[0], b_hi[0]);
    let gy = interval_gap(a_lo[1], a_hi[1], b_lo[1], b_hi[1]);
    let gz = interval_gap(a_lo[2], a_hi[2], b_lo[2], b_hi[2]);
    let mxy = if gx >= gy { gx } else { gy };
    if mxy >= gz { mxy } else { gz }
}

#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        (result == Ordering::Less) == (a < b),
        (result == Ordering::Equal) == (a == b),
        (result == Ordering::Greater) == (a > b),
))]
fn cmp_i64(a: i64, b: i64) -> Ordering {
    if a < b {
        Ordering::Less
    } else if a > b {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// Classify a signed integer clearance against `[lo, hi]` (with `hi = None` for an open upper bound).
#[cfg_attr(verus_only, verus_spec(result =>
    requires
        match hi {
            Some(h) => lo <= h,
            None => true,
        },
    ensures
        result == spec_classify_clearance(
            gap as int,
            lo as int,
            match hi {
                Some(h) => Some(h as int),
                None => None,
            },
            signed,
        ),
))]
pub fn classify_clearance(gap: i64, lo: i64, hi: Option<i64>, signed: bool) -> State {
    let least_vs_hi = match hi {
        Some(h) => cmp_i64(gap, h),
        None => Ordering::Less,
    };
    decide_state(
        signed,
        cmp_i64(gap, 0),
        cmp_i64(lo, 0),
        cmp_i64(gap, lo),
        least_vs_hi,
    )
}
