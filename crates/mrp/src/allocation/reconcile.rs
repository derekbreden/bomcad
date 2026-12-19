#[cfg(verus_only)]
use super::{adjusted, balanced, extend, fits, prefix, sum};
#[cfg(verus_only)]
use vstd::prelude::*;

/// Whole units arrive in descending remainder order. Fractional shares arrive in
/// priority order, so the first lines absorb any adjustment down to zero.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        result.is_some() == fits(total, lines@, whole),
        result.is_some() ==> balanced(total, lines@, whole, result.unwrap()@),
))]
pub fn reconcile(total: u128, lines: &[u128], whole: bool) -> Option<Vec<u128>> {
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
    Some(result)
}
