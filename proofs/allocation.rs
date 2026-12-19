//! Proofs for indivisible units, fractional shares and cumulative cost layers.

#[path = "../crates/erp-core/src/allocation/reconcile.rs"]
pub mod reconcile;

use std::cmp::Ordering;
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

    pub open spec fn line_error(base: u128, share: u128, remainder: int, d: int) -> int {
        (share - base) * d - remainder
    }

    // For any pair of ranked lines, their rounding errors differ by at
    // most one unit. The full unit is possible only on a tie.
    pub proof fn receipt_error_spread(
        total: u128, lines: Seq<u128>, shares: Seq<u128>, i: int, j: int, ri: int, rj: int, d: int,
    )
        requires
            balanced(total, lines, true, shares),
            0 <= i <= j < lines.len(), 0 <= rj <= ri < d,
        ensures
            ({
                let gap = line_error(lines[i], shares[i], ri, d) - line_error(lines[j], shares[j], rj, d);
                -d < gap <= d && (gap == d ==> ri == rj)
            }),
    {
        let extra = total - sum(lines, lines.len() as int);
        assert(shares[i] - lines[i] == if i < extra { 1int } else { 0int });
        assert(shares[j] - lines[j] == if j < extra { 1int } else { 0int });
    }

    // The comparison is between twice the exact remainder and the divisor.
    pub open spec fn rounded(base: u128, half: Ordering) -> int {
        match half {
            Ordering::Less => base as int,
            Ordering::Greater => base + 1,
            Ordering::Equal => base + (base % 2) as int,
        }
    }

    pub open spec fn running(lines: Seq<(u128, Ordering)>, n: int) -> int {
        if n == 0 { 0 } else { rounded(lines[n - 1].0, lines[n - 1].1) }
    }

    pub open spec fn in_order(total: u128, lines: Seq<(u128, Ordering)>, n: int) -> bool {
        running(lines, n - 1) <= running(lines, n) <= total
    }

    pub open spec fn valid_totals(total: u128, lines: Seq<(u128, Ordering)>) -> bool {
        &&& running(lines, lines.len() as int) == total
        &&& forall|i: int| 0 < i <= lines.len() ==>
            #[trigger] in_order(total, lines, i)
    }

    pub open spec fn cumulative_shares(total: u128, lines: Seq<(u128, Ordering)>, shares: Seq<u128>) -> bool {
        &&& shares.len() == lines.len()
        &&& sum(shares, shares.len() as int) == total
        &&& forall|i: int| 0 <= i <= lines.len() ==> #[trigger] sum(shares, i) == running(lines, i)
    }

    // For an exact cost n/d through layer k, the accumulated charge is
    // within half a minor unit. Only even totals can hit either boundary.
    pub proof fn layer_error_bound(
        total: u128, lines: Seq<(u128, Ordering)>, shares: Seq<u128>, k: int, n: int, d: int,
    )
        requires
            cumulative_shares(total, lines, shares),
            0 < k <= lines.len(), d > 0,
            0 <= n - lines[k - 1].0 * d < d,
            match lines[k - 1].1 {
                Ordering::Less => 2 * (n - lines[k - 1].0 * d) < d,
                Ordering::Equal => 2 * (n - lines[k - 1].0 * d) == d,
                Ordering::Greater => 2 * (n - lines[k - 1].0 * d) > d,
            },
        ensures
            -d <= 2 * (sum(shares, k) * d - n) <= d,
            sum(shares, k) % 2 != 0 ==> -d < 2 * (sum(shares, k) * d - n) < d,
    {
        let (base, half) = lines[k - 1];
        assert(sum(shares, k) == rounded(base, half));
        vstd::arithmetic::mul::lemma_mul_is_distributive_add_other_way(d, base as int, 1);
    }
}
