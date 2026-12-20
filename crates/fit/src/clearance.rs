use std::cmp::Ordering;

/// The verdict for how two parts meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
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
pub fn apply_travel(state: State, travel_blocked: bool) -> State {
    if travel_blocked && matches!(state, State::Fits | State::Tight | State::Loose) {
        State::Cuts
    } else {
        state
    }
}

/// Whether two closed 1D intervals `[a_lo, a_hi]` and `[b_lo, b_hi]` are strictly separated,
/// given the comparisons `(a_lo vs b_hi)` and `(b_lo vs a_hi)`.
pub fn intervals_disjoint(a_lo_vs_b_hi: Ordering, b_lo_vs_a_hi: Ordering) -> bool {
    matches!(a_lo_vs_b_hi, Ordering::Greater) || matches!(b_lo_vs_a_hi, Ordering::Greater)
}
