//! Proofs for CAD clearance verdict soundness, interval gap non-negativity,
//! symmetry and monotonicity.

#[path = "../crates/fit/src/clearance.rs"]
pub mod core;

use core::State;
use vstd::prelude::*;

verus! {
    pub open spec fn spec_interval_gap(a_lo: int, a_hi: int, b_lo: int, b_hi: int) -> int {
        if a_hi < b_lo {
            b_lo - a_hi
        } else if b_hi < a_lo {
            a_lo - b_hi
        } else {
            0
        }
    }

    pub open spec fn spec_max3(x: int, y: int, z: int) -> int {
        let xy = if x >= y { x } else { y };
        if xy >= z { xy } else { z }
    }

    pub open spec fn spec_box_gap(
        ax0: int, ax1: int, ay0: int, ay1: int, az0: int, az1: int,
        bx0: int, bx1: int, by0: int, by1: int, bz0: int, bz1: int,
    ) -> int {
        spec_max3(
            spec_interval_gap(ax0, ax1, bx0, bx1),
            spec_interval_gap(ay0, ay1, by0, by1),
            spec_interval_gap(az0, az1, bz0, bz1),
        )
    }

    pub open spec fn spec_classify_clearance(
        gap: int,
        lo: int,
        hi: Option<int>,
        signed: bool,
    ) -> State {
        if !signed {
            State::Unmeasured
        } else if gap < 0 && lo >= 0 {
            State::Cuts
        } else if gap < lo {
            State::Tight
        } else if match hi {
            Some(h) => gap > h,
            None => false,
        } {
            State::Loose
        } else {
            State::Fits
        }
    }

    pub open spec fn state_rank(s: State) -> int {
        match s {
            State::Cuts => 0,
            State::Tight => 1,
            State::Fits => 2,
            State::Loose => 3,
            State::Unmeasured => -1,
        }
    }

    pub proof fn interval_gap_non_negative(a_lo: int, a_hi: int, b_lo: int, b_hi: int)
        requires
            a_lo <= a_hi,
            b_lo <= b_hi,
        ensures
            spec_interval_gap(a_lo, a_hi, b_lo, b_hi) >= 0,
    {
    }

    pub proof fn interval_gap_symmetric(a_lo: int, a_hi: int, b_lo: int, b_hi: int)
        requires
            a_lo <= a_hi,
            b_lo <= b_hi,
        ensures
            spec_interval_gap(a_lo, a_hi, b_lo, b_hi)
                == spec_interval_gap(b_lo, b_hi, a_lo, a_hi),
    {
    }

    pub proof fn interval_gap_zero_iff_overlap(a_lo: int, a_hi: int, b_lo: int, b_hi: int)
        requires
            a_lo <= a_hi,
            b_lo <= b_hi,
        ensures
            (spec_interval_gap(a_lo, a_hi, b_lo, b_hi) == 0)
                == (a_lo <= b_hi && b_lo <= a_hi),
    {
    }

    pub proof fn interval_gap_monotone_shrink(
        a_lo: int, a_hi: int, a_lo2: int, a_hi2: int, b_lo: int, b_hi: int,
    )
        requires
            a_lo <= a_lo2 <= a_hi2 <= a_hi,
            b_lo <= b_hi,
        ensures
            spec_interval_gap(a_lo2, a_hi2, b_lo, b_hi)
                >= spec_interval_gap(a_lo, a_hi, b_lo, b_hi),
    {
    }

    pub proof fn interval_gap_monotone_shift(
        a_lo: int, a_hi: int, b_lo: int, b_hi: int, delta: int,
    )
        requires
            a_lo <= a_hi,
            a_hi <= b_lo,
            b_lo <= b_hi,
            delta >= 0,
        ensures
            spec_interval_gap(a_lo, a_hi, b_lo + delta, b_hi + delta)
                == spec_interval_gap(a_lo, a_hi, b_lo, b_hi) + delta,
    {
    }

    pub proof fn box_gap_symmetric_and_non_negative(
        ax0: int, ax1: int, ay0: int, ay1: int, az0: int, az1: int,
        bx0: int, bx1: int, by0: int, by1: int, bz0: int, bz1: int,
    )
        requires
            ax0 <= ax1 && ay0 <= ay1 && az0 <= az1,
            bx0 <= bx1 && by0 <= by1 && bz0 <= bz1,
        ensures
            spec_box_gap(ax0, ax1, ay0, ay1, az0, az1, bx0, bx1, by0, by1, bz0, bz1) >= 0,
            spec_box_gap(ax0, ax1, ay0, ay1, az0, az1, bx0, bx1, by0, by1, bz0, bz1)
                == spec_box_gap(bx0, bx1, by0, by1, bz0, bz1, ax0, ax1, ay0, ay1, az0, az1),
    {
    }

    /// Increasing signed clearance moves the verdict monotonically along Cuts <= Tight <= Fits <= Loose.
    pub proof fn clearance_verdict_monotone(
        g1: int, g2: int, lo: int, hi: Option<int>,
    )
        requires
            g1 <= g2,
            match hi {
                Some(h) => lo <= h,
                None => true,
            },
        ensures
            state_rank(spec_classify_clearance(g1, lo, hi, true))
                <= state_rank(spec_classify_clearance(g2, lo, hi, true)),
    {
    }

    /// Any negative clearance on a non-interference fit (lo >= 0) is strictly classified as Cuts.
    pub proof fn negative_gap_cuts_when_clearance_required(
        gap: int, lo: int, hi: Option<int>,
    )
        requires
            gap < 0,
            lo >= 0,
            match hi {
                Some(h) => lo <= h,
                None => true,
            },
        ensures
            spec_classify_clearance(gap, lo, hi, true) == State::Cuts,
    {
    }
}
