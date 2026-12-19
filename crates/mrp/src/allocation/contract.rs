//! Run from this directory with Verus 0.2026.12.13.c2ee748.
//! `verus --crate-type=lib --edition=2024 --no-cheating contract.rs`
//!
//! The planner supplies exact floors ranked by remainder for whole units, or
//! nearest-even quantities in priority order for fractional demand. Decimal
//! conversion, division, sorting and vendor eligibility are tested through the
//! planning API. Verus checks the same reconciliation function Cargo builds.
#![feature(proc_macro_hygiene)]

mod reconcile;
pub use reconcile::reconcile;

use vstd::prelude::*;

verus! {
    pub open spec fn sum(lines: Seq<u128>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { sum(lines, n - 1) + lines[n - 1] }
    }

    pub proof fn prefix(lines: Seq<u128>, n: int)
        requires 0 <= n <= lines.len()
        ensures sum(lines, n) <= sum(lines, lines.len() as int)
        decreases lines.len() - n
    {
        if n < lines.len() { prefix(lines, n + 1); }
    }

    pub proof fn extend(lines: Seq<u128>, n: int, share: u128)
        requires 0 <= n <= lines.len()
        ensures sum(lines.push(share), n) == sum(lines, n)
        decreases n
    {
        if n > 0 { extend(lines, n - 1, share); }
    }

    pub open spec fn fits(total: u128, lines: Seq<u128>, whole: bool) -> bool {
        let amount = sum(lines, lines.len() as int);
        lines.len() > 0 && amount <= u128::MAX
            && (!whole || amount <= total < amount + lines.len())
    }

    // Exact quotas with a common denominator always meet the whole-unit
    // contract. Each discarded fraction is strictly less than one unit.
    pub open spec fn numerator_sum(values: Seq<int>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { numerator_sum(values, n - 1) + values[n - 1] }
    }

    proof fn floor_bounds(lines: Seq<u128>, values: Seq<int>, d: int, n: int)
        requires
            d > 0, 0 < n <= lines.len(), lines.len() == values.len(),
            forall|i: int| 0 <= i < n ==> lines[i] * d <= #[trigger] values[i] < lines[i] * d + d,
        ensures
            sum(lines, n) * d <= numerator_sum(values, n) < (sum(lines, n) + n) * d,
        decreases n
    {
        use vstd::arithmetic::mul::lemma_mul_is_distributive_add_other_way as distribute;
        if n > 1 { floor_bounds(lines, values, d, n - 1); }
        let prior = sum(lines, n - 1);
        let last = lines[n - 1] as int;
        distribute(d, prior, last);
        distribute(d, prior + n - 1, last + 1);
        distribute(d, last, 1);
        if n == 1 {
            assert(prior == 0);
            assert(numerator_sum(values, 0) == 0);
        }
    }

    pub proof fn whole_quotas_fit(total: u128, lines: Seq<u128>, values: Seq<int>, d: int)
        requires
            d > 0, lines.len() > 0, lines.len() == values.len(),
            numerator_sum(values, values.len() as int) == total * d,
            forall|i: int| 0 <= i < lines.len() ==> lines[i] * d <= #[trigger] values[i] < lines[i] * d + d,
        ensures fits(total, lines, true)
    {
        use vstd::arithmetic::mul::*;
        let n = lines.len() as int;
        floor_bounds(lines, values, d, n);
        lemma_mul_inequality_converse(sum(lines, n), total as int, d);
        lemma_mul_strict_inequality_converse(total as int, sum(lines, n) + n, d);
    }

    // The earliest eligible lines absorb the adjustment without going below zero.
    pub open spec fn adjusted(lines: Seq<u128>, extra: int, n: int) -> int {
        let quantity = sum(lines, n) + extra;
        if n == 0 || quantity < 0 { 0 } else { quantity }
    }

    pub open spec fn balanced(total: u128, lines: Seq<u128>, whole: bool, result: Seq<u128>) -> bool {
        let extra = total - sum(lines, lines.len() as int);
        &&& result.len() == lines.len()
        &&& sum(result, result.len() as int) == total
        &&& whole ==> forall|i: int| 0 <= i < lines.len() ==>
            #[trigger] result[i] == lines[i] + if i < extra { 1int } else { 0int }
        &&& !whole ==> forall|i: int| 0 <= i < lines.len() ==>
            #[trigger] result[i] == adjusted(lines, extra, i + 1) - adjusted(lines, extra, i)
    }
}
