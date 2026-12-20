//! Exact proportional allocation and cumulative banker's rounding.

use std::cmp::Ordering;

#[cfg(verus_only)]
use vstd::prelude::*;

/// Proof-carrying shares whose sum equals the requested total.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct AllocatedShares {
    shares: Vec<u128>,
}

impl AllocatedShares {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result@ == self.spec_shares()
    ))]
    pub fn into_vec(self) -> Vec<u128> {
        self.shares
    }
}

/// Proof-carrying cumulative layer shares whose running sums match rounded totals.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct CumulativeShares {
    shares: Vec<u128>,
}

impl CumulativeShares {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result@ == self.spec_shares()
    ))]
    pub fn into_vec(self) -> Vec<u128> {
        self.shares
    }
}

#[cfg(verus_only)]
verus! {
    impl AllocatedShares {
        pub closed spec fn spec_shares(&self) -> Seq<u128> {
            self.shares@
        }
    }

    impl CumulativeShares {
        pub closed spec fn spec_shares(&self) -> Seq<u128> {
            self.shares@
        }
    }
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

/// Whole units arrive in descending remainder order; fractional shares arrive in
/// priority order so the earliest lines absorb any adjustment down to zero.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.is_some() == fits(total, lines@, whole),
        result.is_some() ==> balanced(total, lines@, whole, result.unwrap().spec_shares()),
))]
pub fn reconcile(total: u128, lines: &[u128], whole: bool) -> Option<AllocatedShares> {
    if lines.is_empty() {
        return None;
    }
    let mut allocated = 0u128;
    let mut i = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            i <= lines.len(),
            allocated == sum(lines@, i as int),
        decreases lines.len() - i,
    ))]
    while i < lines.len() {
        #[cfg(verus_only)]
        proof! { prefix(lines@, i + 1); }
        if lines[i] > u128::MAX - allocated {
            return None;
        }
        allocated += lines[i];
        i += 1;
    }
    if whole && (allocated > total || total - allocated >= lines.len() as u128) {
        return None;
    }

    let mut result = Vec::with_capacity(lines.len());
    let mut due = total;
    let mut reserved = allocated;
    let mut j = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            j <= lines.len(),
            result@.len() == j,
            allocated == sum(lines@, lines@.len() as int),
            reserved + sum(lines@, j as int) == allocated,
            due + sum(result@, j as int) == total,
            whole ==> reserved <= due,
            whole ==> due - reserved == if total - allocated > j { total - allocated - j } else { 0int },
            whole ==> forall|k: int| 0 <= k < j ==>
                #[trigger] result@[k] == lines@[k] + if k < total - allocated { 1int } else { 0int },
            !whole ==> sum(result@, j as int) == adjusted(lines@, total - allocated, j as int),
            !whole ==> forall|k: int| 0 <= k < j ==>
                #[trigger] result@[k] == adjusted(lines@, total - allocated, k + 1)
                    - adjusted(lines@, total - allocated, k),
        decreases lines.len() - j,
    ))]
    while j < lines.len() {
        let base = lines[j];
        #[cfg(verus_only)]
        proof! { prefix(lines@, j + 1); }
        reserved -= base;
        let available = due.saturating_sub(reserved);
        let share = if whole && available > base {
            base + 1
        } else {
            available
        };
        #[cfg(verus_only)]
        proof! { extend(result@, j as int, share); }
        result.push(share);
        due -= share;
        j += 1;
    }
    Some(AllocatedShares { shares: result })
}

#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.is_none() == (rounded(base, half) > u128::MAX),
        result.is_some() ==> result.unwrap() == rounded(base, half),
        result.is_some() && half == Ordering::Equal ==> result.unwrap() % 2 == 0,
))]
pub fn nearest_even(base: u128, half: Ordering) -> Option<u128> {
    match (half, base % 2) {
        (Ordering::Less, _) | (Ordering::Equal, 0) => Some(base),
        _ => base.checked_add(1),
    }
}

/// Each input describes the exact amount through that layer as a floor
/// and a comparison of the fractional part with half a minor unit.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.is_some() == valid_totals(total, lines@),
        result.is_some() ==> cumulative_shares(total, lines@, result.unwrap().spec_shares()),
))]
pub fn cumulative(total: u128, lines: &[(u128, Ordering)]) -> Option<CumulativeShares> {
    let mut shares = Vec::with_capacity(lines.len());
    let mut previous = 0u128;
    let mut i = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            i <= lines.len(),
            shares@.len() == i,
            previous == running(lines@, i as int),
            forall|k: int| 0 < k <= i ==>
                #[trigger] in_order(total, lines@, k),
            forall|k: int| 0 <= k <= i ==>
                #[trigger] sum(shares@, k) == running(lines@, k),
        decreases lines.len() - i,
    ))]
    while i < lines.len() {
        let (base, half) = lines[i];
        #[cfg(verus_only)]
        proof! {
            assert(running(lines@, i + 1) == rounded(base, half));
            assert(in_order(total, lines@, i + 1) == (previous <= rounded(base, half) <= total));
        }
        let next = nearest_even(base, half)?;
        if next < previous || next > total {
            return None;
        }
        let share = next - previous;
        #[cfg(verus_only)]
        proof! {
            assert forall|k: int| 0 <= k <= i implies
                #[trigger] sum(shares@.push(share), k) == running(lines@, k)
                by { extend(shares@, k, share); }
            extend(shares@, i as int, share);
            assert(sum(shares@.push(share), i + 1) == next);
        }
        shares.push(share);
        previous = next;
        i += 1;
    }
    if previous == total {
        Some(CumulativeShares { shares })
    } else {
        None
    }
}
