//! Multi-currency double-entry journal balance and reversal conservation.

#[cfg(verus_only)]
use vstd::prelude::*;

/// One posting line's debit and credit in scaled minor units for a currency bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct JournalAmount {
    pub currency_id: u32,
    pub debit: u128,
    pub credit: u128,
}

/// Failure when verifying a journal entry's balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum JournalError {
    Empty,
    Overflow { currency_id: u32 },
    Unbalanced {
        currency_id: u32,
        debits: u128,
        credits: u128,
    },
}

/// Proof-carrying receipt for a balanced multi-currency journal entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct BalancedPosting {
    line_count: usize,
    currency_count: usize,
}

impl BalancedPosting {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self.spec_line_count()
    ))]
    pub fn line_count(&self) -> usize {
        self.line_count
    }

    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self.spec_currency_count()
    ))]
    pub fn currency_count(&self) -> usize {
        self.currency_count
    }
}

#[cfg(verus_only)]
verus! {
    impl BalancedPosting {
        pub closed spec fn spec_line_count(&self) -> usize {
            self.line_count
        }

        pub closed spec fn spec_currency_count(&self) -> usize {
            self.currency_count
        }
    }
    pub open spec fn sum_debits(lines: Seq<JournalAmount>, n: int, ccy: u32) -> int
        decreases n
    {
        if n <= 0 {
            0
        } else {
            sum_debits(lines, n - 1, ccy)
                + if lines[n - 1].currency_id == ccy { lines[n - 1].debit as int } else { 0int }
        }
    }

    pub open spec fn sum_credits(lines: Seq<JournalAmount>, n: int, ccy: u32) -> int
        decreases n
    {
        if n <= 0 {
            0
        } else {
            sum_credits(lines, n - 1, ccy)
                + if lines[n - 1].currency_id == ccy { lines[n - 1].credit as int } else { 0int }
        }
    }

    pub open spec fn has_currency(lines: Seq<JournalAmount>, n: int, ccy: u32) -> bool {
        exists|k: int| 0 <= k < n && lines[k].currency_id == ccy
    }

    pub open spec fn all_balanced(lines: Seq<JournalAmount>) -> bool {
        lines.len() > 0
            && forall|ccy: u32|
                sum_debits(lines, lines.len() as int, ccy)
                    == sum_credits(lines, lines.len() as int, ccy)
    }

    proof fn absent_currency_sums_zero(lines: Seq<JournalAmount>, n: int, ccy: u32)
        requires
            0 <= n <= lines.len(),
            !has_currency(lines, n, ccy),
        ensures
            sum_debits(lines, n, ccy) == 0,
            sum_credits(lines, n, ccy) == 0,
        decreases n
    {
        if n > 0 {
            assert(lines[n - 1].currency_id != ccy);
            absent_currency_sums_zero(lines, n - 1, ccy);
        }
    }

    pub open spec fn spec_reverse(lines: Seq<JournalAmount>) -> Seq<JournalAmount> {
        Seq::new(lines.len(), |i: int| JournalAmount {
            currency_id: lines[i].currency_id,
            debit: lines[i].credit,
            credit: lines[i].debit,
        })
    }

    pub proof fn reverse_swaps_totals(lines: Seq<JournalAmount>, n: int, ccy: u32)
        requires
            0 <= n <= lines.len(),
        ensures
            sum_debits(spec_reverse(lines), n, ccy) == sum_credits(lines, n, ccy),
            sum_credits(spec_reverse(lines), n, ccy) == sum_debits(lines, n, ccy),
        decreases n
    {
        if n > 0 {
            reverse_swaps_totals(lines, n - 1, ccy);
        }
    }

    pub proof fn reversal_preserves_balance(lines: Seq<JournalAmount>)
        requires
            all_balanced(lines),
        ensures
            all_balanced(spec_reverse(lines)),
    {
        assert forall|ccy: u32|
            sum_debits(spec_reverse(lines), spec_reverse(lines).len() as int, ccy)
                == sum_credits(spec_reverse(lines), spec_reverse(lines).len() as int, ccy)
        by {
            reverse_swaps_totals(lines, lines.len() as int, ccy);
        }
    }

    proof fn sum_append(a: Seq<JournalAmount>, b: Seq<JournalAmount>, n: int, ccy: u32)
        requires
            0 <= n <= b.len(),
        ensures
            sum_debits(a + b, a.len() as int + n, ccy)
                == sum_debits(a, a.len() as int, ccy) + sum_debits(b, n, ccy),
            sum_credits(a + b, a.len() as int + n, ccy)
                == sum_credits(a, a.len() as int, ccy) + sum_credits(b, n, ccy),
        decreases n
    {
        if n > 0 {
            sum_append(a, b, n - 1, ccy);
            assert((a + b)[a.len() as int + n - 1] == b[n - 1]);
        } else {
            let ab = a + b;
            assert forall|k: int| 0 <= k < a.len() implies ab[k] == a[k] by {}
            sum_prefix_eq(ab, a, a.len() as int, ccy);
        }
    }

    proof fn sum_prefix_eq(a: Seq<JournalAmount>, b: Seq<JournalAmount>, n: int, ccy: u32)
        requires
            0 <= n <= a.len(),
            n <= b.len(),
            forall|k: int| 0 <= k < n ==> a[k] == b[k],
        ensures
            sum_debits(a, n, ccy) == sum_debits(b, n, ccy),
            sum_credits(a, n, ccy) == sum_credits(b, n, ccy),
        decreases n
    {
        if n > 0 {
            sum_prefix_eq(a, b, n - 1, ccy);
        }
    }

    pub proof fn original_plus_reversal_nets_zero(lines: Seq<JournalAmount>)
        requires
            lines.len() > 0,
        ensures
            all_balanced(lines + spec_reverse(lines)),
    {
        let rev = spec_reverse(lines);
        assert forall|ccy: u32|
            sum_debits(lines + rev, (lines + rev).len() as int, ccy)
                == sum_credits(lines + rev, (lines + rev).len() as int, ccy)
        by {
            sum_append(lines, rev, rev.len() as int, ccy);
            reverse_swaps_totals(lines, lines.len() as int, ccy);
        }
    }
}

/// Verify that every currency bucket in `lines` balances with exact debit == credit
/// and without arithmetic overflow.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(posting) => {
                all_balanced(lines@)
                && posting.spec_line_count() == lines@.len()
                && posting.spec_currency_count() > 0
                && posting.spec_currency_count() <= lines@.len()
            }
            Err(JournalError::Empty) => lines@.len() == 0,
            Err(JournalError::Overflow { currency_id }) =>
                has_currency(lines@, lines@.len() as int, currency_id)
                && (sum_debits(lines@, lines@.len() as int, currency_id) > u128::MAX
                    || sum_credits(lines@, lines@.len() as int, currency_id) > u128::MAX),
            Err(JournalError::Unbalanced { currency_id, debits, credits }) =>
                debits as int == sum_debits(lines@, lines@.len() as int, currency_id)
                && credits as int == sum_credits(lines@, lines@.len() as int, currency_id)
                && debits != credits,
        }
))]
pub fn verify_balanced(lines: &[JournalAmount]) -> Result<BalancedPosting, JournalError> {
    if lines.is_empty() {
        return Err(JournalError::Empty);
    }

    let mut totals: Vec<(u32, u128, u128)> = Vec::new();
    let mut i = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            lines.len() > 0,
            i <= lines.len(),
            totals@.len() <= i,
            i > 0 ==> totals@.len() > 0,
            forall|a: int, b: int| 0 <= a < b < totals@.len() ==> totals@[a].0 != totals@[b].0,
            forall|t: int| 0 <= t < totals@.len() ==> {
                let (ccy, deb, cred) = #[trigger] totals@[t];
                has_currency(lines@, i as int, ccy)
                    && deb as int == sum_debits(lines@, i as int, ccy)
                    && cred as int == sum_credits(lines@, i as int, ccy)
            },
            forall|k: int| 0 <= k < i ==>
                exists|t: int| 0 <= t < totals@.len() && totals@[t].0 == (#[trigger] lines@[k]).currency_id,
        decreases lines.len() - i,
    ))]
    while i < lines.len() {
        let line = lines[i];
        let mut found: Option<usize> = None;
        let mut j = 0usize;
        #[cfg_attr(verus_only, verus_spec(
            invariant_except_break
                found.is_none(),
                j <= totals.len(),
                forall|t: int| 0 <= t < j ==> totals@[t].0 != line.currency_id,
            ensures
                found.is_none() ==> forall|t: int| 0 <= t < totals@.len() ==> totals@[t].0 != line.currency_id,
                found.is_some() ==> {
                    let pos = found.unwrap() as int;
                    0 <= pos < totals@.len() && totals@[pos].0 == line.currency_id
                },
            decreases totals.len() - j,
        ))]
        while j < totals.len() {
            if totals[j].0 == line.currency_id {
                found = Some(j);
                break;
            }
            j += 1;
        }

        match found {
            Some(pos) => {
                let (ccy, deb, cred) = totals[pos];
                let Some(next_deb) = deb.checked_add(line.debit) else {
                    #[cfg(verus_only)]
                    proof! {
                        sum_monotone(lines@, i as int + 1, lines@.len() as int, ccy);
                        assert(has_currency(lines@, lines@.len() as int, ccy)) by {
                            assert(lines@[i as int].currency_id == ccy);
                        };
                    }
                    return Err(JournalError::Overflow { currency_id: ccy });
                };
                let Some(next_cred) = cred.checked_add(line.credit) else {
                    #[cfg(verus_only)]
                    proof! {
                        sum_monotone(lines@, i as int + 1, lines@.len() as int, ccy);
                        assert(has_currency(lines@, lines@.len() as int, ccy)) by {
                            assert(lines@[i as int].currency_id == ccy);
                        };
                    }
                    return Err(JournalError::Overflow { currency_id: ccy });
                };
                #[cfg(verus_only)]
                proof_decl! { let ghost prev_totals = totals@; }
                totals[pos] = (ccy, next_deb, next_cred);
                #[cfg(verus_only)]
                proof! {
                    assert forall|t: int| 0 <= t < totals@.len() implies {
                        let (c2, d2, cr2) = #[trigger] totals@[t];
                        has_currency(lines@, i as int + 1, c2)
                            && d2 as int == sum_debits(lines@, i as int + 1, c2)
                            && cr2 as int == sum_credits(lines@, i as int + 1, c2)
                    } by {
                        if t == pos as int {
                            assert(lines@[i as int].currency_id == ccy);
                        } else {
                            let (c2, d2, cr2) = prev_totals[t];
                            assert(c2 != ccy);
                            let k = choose|k: int| 0 <= k < i && lines@[k].currency_id == c2;
                            assert(0 <= k < i + 1 && lines@[k].currency_id == c2);
                        }
                    }
                    assert forall|k: int| 0 <= k < i + 1 implies
                        exists|t: int| 0 <= t < totals@.len() && totals@[t].0 == (#[trigger] lines@[k]).currency_id
                    by {
                        if k == i {
                            assert(totals@[pos as int].0 == lines@[k].currency_id);
                        } else {
                            let t = choose|t: int| 0 <= t < prev_totals.len() && prev_totals[t].0 == lines@[k].currency_id;
                            assert(totals@[t].0 == lines@[k].currency_id);
                        }
                    }
                }
            }
            None => {
                #[cfg(verus_only)]
                proof_decl! { let ghost prev_totals = totals@; }
                #[cfg(verus_only)]
                proof! {
                    assert(!has_currency(lines@, i as int, line.currency_id)) by {
                        if has_currency(lines@, i as int, line.currency_id) {
                            let k = choose|k: int| 0 <= k < i && lines@[k].currency_id == line.currency_id;
                            let t = choose|t: int| 0 <= t < prev_totals.len() && prev_totals[t].0 == lines@[k].currency_id;
                            assert(prev_totals[t].0 != line.currency_id);
                        }
                    };
                    absent_currency_sums_zero(lines@, i as int, line.currency_id);
                }
                totals.push((line.currency_id, line.debit, line.credit));
                #[cfg(verus_only)]
                proof! {
                    assert forall|t: int| 0 <= t < totals@.len() implies {
                        let (c2, d2, cr2) = #[trigger] totals@[t];
                        has_currency(lines@, i as int + 1, c2)
                            && d2 as int == sum_debits(lines@, i as int + 1, c2)
                            && cr2 as int == sum_credits(lines@, i as int + 1, c2)
                    } by {
                        if t == prev_totals.len() as int {
                            assert(lines@[i as int].currency_id == line.currency_id);
                        } else {
                            let (c2, d2, cr2) = prev_totals[t];
                            assert(c2 != line.currency_id);
                            let k = choose|k: int| 0 <= k < i && lines@[k].currency_id == c2;
                            assert(0 <= k < i + 1 && lines@[k].currency_id == c2);
                        }
                    }
                    assert forall|k: int| 0 <= k < i + 1 implies
                        exists|t: int| 0 <= t < totals@.len() && totals@[t].0 == (#[trigger] lines@[k]).currency_id
                    by {
                        if k == i {
                            assert(totals@[prev_totals.len() as int].0 == lines@[k].currency_id);
                        } else {
                            let t = choose|t: int| 0 <= t < prev_totals.len() && prev_totals[t].0 == lines@[k].currency_id;
                            assert(totals@[t].0 == lines@[k].currency_id);
                        }
                    }
                }
            }
        }
        i += 1;
    }

    let mut m = 0usize;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            m <= totals.len(),
            forall|t: int| 0 <= t < totals@.len() ==> {
                let (ccy, deb, cred) = #[trigger] totals@[t];
                deb as int == sum_debits(lines@, lines@.len() as int, ccy)
                    && cred as int == sum_credits(lines@, lines@.len() as int, ccy)
            },
            forall|t: int| 0 <= t < m ==> totals@[t].1 == totals@[t].2,
        decreases totals.len() - m,
    ))]
    while m < totals.len() {
        let (ccy, deb, cred) = totals[m];
        if deb != cred {
            #[cfg(verus_only)]
            proof! {
                assert(totals@[m as int] == (ccy, deb, cred));
            }
            return Err(JournalError::Unbalanced {
                currency_id: ccy,
                debits: deb,
                credits: cred,
            });
        }
        m += 1;
    }

    #[cfg(verus_only)]
    proof! {
        assert forall|ccy: u32|
            sum_debits(lines@, lines@.len() as int, ccy)
                == sum_credits(lines@, lines@.len() as int, ccy)
        by {
            if has_currency(lines@, lines@.len() as int, ccy) {
                let k = choose|k: int| 0 <= k < lines@.len() && lines@[k].currency_id == ccy;
                let t = choose|t: int| 0 <= t < totals@.len() && totals@[t].0 == lines@[k].currency_id;
                assert(totals@[t].1 == totals@[t].2);
            } else {
                absent_currency_sums_zero(lines@, lines@.len() as int, ccy);
            }
        }
    }

    Ok(BalancedPosting {
        line_count: lines.len(),
        currency_count: totals.len(),
    })
}

#[cfg(verus_only)]
verus! {
    proof fn sum_monotone(lines: Seq<JournalAmount>, a: int, b: int, ccy: u32)
        requires
            0 <= a <= b <= lines.len(),
        ensures
            sum_debits(lines, a, ccy) <= sum_debits(lines, b, ccy),
            sum_credits(lines, a, ccy) <= sum_credits(lines, b, ccy),
        decreases b - a
    {
        if a < b {
            sum_monotone(lines, a, b - 1, ccy);
        }
    }
}
