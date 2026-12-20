//! Arbitrary-length FIFO inventory layer depletion with exact quantity and value conservation.

use std::cmp::Ordering;

use crate::allocation::nearest_even;

#[cfg(verus_only)]
use vstd::prelude::*;

/// Open inventory cost layer in integer quantity and minor-unit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct FifoLayer {
    pub qty: u128,
    pub value: u128,
}

/// Verified per-layer consumption result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct FifoSlice {
    pub layer_index: usize,
    pub taken_qty: u128,
    pub taken_value: u128,
    pub remaining_qty: u128,
    pub remaining_value: u128,
}

/// Failure when depleting FIFO inventory layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum FifoError {
    ZeroQuantity,
    InvalidLayer { index: usize },
    InsufficientStock { shortfall: u128 },
    ArithmeticOverflow,
}

/// Proof-carrying FIFO depletion plan conserving total quantity and value across all layers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct FifoDepletion {
    slices: Vec<FifoSlice>,
    total_qty: u128,
    total_value: u128,
}

impl FifoDepletion {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result@ == self.spec_slices()
    ))]
    pub fn into_slices(self) -> Vec<FifoSlice> {
        self.slices
    }

    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self.spec_total_qty()
    ))]
    pub fn total_qty(&self) -> u128 {
        self.total_qty
    }

    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self.spec_total_value()
    ))]
    pub fn total_value(&self) -> u128 {
        self.total_value
    }
}

#[cfg(verus_only)]
verus! {
    impl FifoDepletion {
        pub closed spec fn spec_slices(&self) -> Seq<FifoSlice> {
            self.slices@
        }

        pub closed spec fn spec_total_qty(&self) -> u128 {
            self.total_qty
        }

        pub closed spec fn spec_total_value(&self) -> u128 {
            self.total_value
        }
    }
    pub open spec fn layers_qty(layers: Seq<FifoLayer>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { layers_qty(layers, n - 1) + layers[n - 1].qty }
    }

    pub open spec fn layers_value(layers: Seq<FifoLayer>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { layers_value(layers, n - 1) + layers[n - 1].value }
    }

    pub open spec fn slices_taken_qty(slices: Seq<FifoSlice>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { slices_taken_qty(slices, n - 1) + slices[n - 1].taken_qty }
    }

    pub open spec fn slices_taken_value(slices: Seq<FifoSlice>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { slices_taken_value(slices, n - 1) + slices[n - 1].taken_value }
    }

    pub open spec fn slices_rem_qty(slices: Seq<FifoSlice>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { slices_rem_qty(slices, n - 1) + slices[n - 1].remaining_qty }
    }

    pub open spec fn slices_rem_value(slices: Seq<FifoSlice>, n: int) -> int
        decreases n
    {
        if n <= 0 { 0 } else { slices_rem_value(slices, n - 1) + slices[n - 1].remaining_value }
    }

    proof fn slices_extend(slices: Seq<FifoSlice>, s: FifoSlice)
        ensures
            slices_taken_qty(slices.push(s), slices.len() as int) == slices_taken_qty(slices, slices.len() as int),
            slices_taken_value(slices.push(s), slices.len() as int) == slices_taken_value(slices, slices.len() as int),
            slices_rem_qty(slices.push(s), slices.len() as int) == slices_rem_qty(slices, slices.len() as int),
            slices_rem_value(slices.push(s), slices.len() as int) == slices_rem_value(slices, slices.len() as int),
    {
        slices_extend_prefix(slices, s, slices.len() as int);
    }

    proof fn slices_extend_prefix(slices: Seq<FifoSlice>, s: FifoSlice, n: int)
        requires
            0 <= n <= slices.len(),
        ensures
            slices_taken_qty(slices.push(s), n) == slices_taken_qty(slices, n),
            slices_taken_value(slices.push(s), n) == slices_taken_value(slices, n),
            slices_rem_qty(slices.push(s), n) == slices_rem_qty(slices, n),
            slices_rem_value(slices.push(s), n) == slices_rem_value(slices, n),
        decreases n
    {
        if n > 0 {
            slices_extend_prefix(slices, s, n - 1);
        }
    }

    proof fn slices_rem_qty_zero(slices: Seq<FifoSlice>, n: int)
        requires
            0 <= n <= slices.len(),
            forall|k: int| 0 <= k < n ==> slices[k].remaining_qty == 0,
        ensures
            slices_rem_qty(slices, n) == 0,
        decreases n
    {
        if n > 0 {
            slices_rem_qty_zero(slices, n - 1);
        }
    }

    proof fn partial_ratio_within_value(value: u128, take: u128, qty: u128)
        requires
            0 < take < qty,
        ensures
            (value as int * take as int) / (qty as int) <= value as int,
            value > 0 ==> (value as int * take as int) / (qty as int) < value as int,
    {
        use vstd::arithmetic::div_mod::*;
        use vstd::arithmetic::mul::*;
        let v = value as int;
        let t = take as int;
        let q = qty as int;
        if value == 0 {
            assert(v * t == 0);
            lemma_div_basics(q);
        } else {
            lemma_mul_strict_inequality(t, q, v);
            lemma_mul_is_commutative(t, v);
            lemma_mul_is_commutative(q, v);
            lemma_fundamental_div_mod(v * t, q);
            let quot = (v * t) / q;
            let rem = (v * t) % q;
            lemma_mod_bound(v * t, q);
            if quot >= v {
                lemma_mul_inequality(v, quot, q);
                lemma_mul_is_commutative(v, q);
                lemma_mul_is_commutative(quot, q);
                assert(q * quot + rem >= v * q);
            }
        }
    }
}

/// Computes `round_nearest_even(value * take / qty)` for `0 < take < qty`, bounded by `value`.
#[cfg_attr(verus_only, verus_spec(result =>
    requires
        0 < take < qty,
    ensures
        match result {
            Ok(v) => v <= value,
            Err(FifoError::ArithmeticOverflow) => true,
            Err(_) => false,
        }
))]
fn proportional_value(value: u128, take: u128, qty: u128) -> Result<u128, FifoError> {
    if value == 0 {
        return Ok(0);
    }
    let numer = value
        .checked_mul(take)
        .ok_or(FifoError::ArithmeticOverflow)?;
    let base = numer / qty;
    let rem = numer % qty;
    let twice_rem = rem
        .checked_mul(2)
        .ok_or(FifoError::ArithmeticOverflow)?;
    let half = if twice_rem < qty {
        Ordering::Less
    } else if twice_rem > qty {
        Ordering::Greater
    } else {
        Ordering::Equal
    };
    #[cfg(verus_only)]
    proof! {
        partial_ratio_within_value(value, take, qty);
        assert(base < value);
    }
    let rounded = nearest_even(base, half).ok_or(FifoError::ArithmeticOverflow)?;
    Ok(rounded)
}

/// Deplete `request_qty` strictly oldest-first across `layers`, conserving both
/// total quantity and total value with zero residual value on exhausted layers.
#[cfg_attr(verus_only, verus_spec(result =>
    ensures
        match result {
            Ok(dep) => {
                let s_seq = dep.spec_slices();
                request_qty > 0
                && dep.spec_total_qty() == request_qty
                && s_seq.len() == layers@.len()
                && slices_taken_qty(s_seq, s_seq.len() as int) == request_qty as int
                && slices_taken_value(s_seq, s_seq.len() as int) == dep.spec_total_value() as int
                && slices_taken_qty(s_seq, s_seq.len() as int)
                    + slices_rem_qty(s_seq, s_seq.len() as int)
                    == layers_qty(layers@, layers@.len() as int)
                && slices_taken_value(s_seq, s_seq.len() as int)
                    + slices_rem_value(s_seq, s_seq.len() as int)
                    == layers_value(layers@, layers@.len() as int)
                && forall|k: int| 0 <= k < s_seq.len() ==> {
                    let s = #[trigger] s_seq[k];
                    s.layer_index == k
                    && s.taken_qty + s.remaining_qty == layers@[k].qty
                    && s.taken_value + s.remaining_value == layers@[k].value
                    && (s.remaining_qty == 0 ==> s.remaining_value == 0)
                }
                && forall|a: int, b: int| 0 <= a < b < s_seq.len()
                    ==> (s_seq[b].taken_qty > 0 ==> s_seq[a].remaining_qty == 0)
            }
            Err(FifoError::ZeroQuantity) => request_qty == 0,
            Err(FifoError::InvalidLayer { index }) =>
                request_qty > 0
                && index < layers@.len()
                && layers@[index as int].qty == 0
                && layers@[index as int].value > 0,
            Err(FifoError::InsufficientStock { shortfall }) =>
                request_qty > 0
                && shortfall > 0
                && layers_qty(layers@, layers@.len() as int) + shortfall as int == request_qty as int,
            Err(FifoError::ArithmeticOverflow) => request_qty > 0,
        }
))]
pub fn deplete(layers: &[FifoLayer], request_qty: u128) -> Result<FifoDepletion, FifoError> {
    if request_qty == 0 {
        return Err(FifoError::ZeroQuantity);
    }

    let mut slices: Vec<FifoSlice> = Vec::with_capacity(layers.len());
    let mut remaining = request_qty;
    let mut total_value = 0u128;
    let mut i = 0usize;

    #[cfg_attr(verus_only, verus_spec(
        invariant
            request_qty > 0,
            i <= layers.len(),
            slices@.len() == i,
            remaining <= request_qty,
            slices_taken_qty(slices@, i as int) + remaining as int == request_qty as int,
            slices_taken_value(slices@, i as int) == total_value as int,
            slices_taken_qty(slices@, i as int) + slices_rem_qty(slices@, i as int)
                == layers_qty(layers@, i as int),
            slices_taken_value(slices@, i as int) + slices_rem_value(slices@, i as int)
                == layers_value(layers@, i as int),
            forall|k: int| 0 <= k < i ==> {
                let s = #[trigger] slices@[k];
                s.layer_index == k
                && s.taken_qty + s.remaining_qty == layers@[k].qty
                && s.taken_value + s.remaining_value == layers@[k].value
                && (s.remaining_qty == 0 ==> s.remaining_value == 0)
            },
            remaining > 0 ==> forall|k: int| 0 <= k < i ==> slices@[k].remaining_qty == 0,
            forall|a: int, b: int| 0 <= a < b < i
                ==> (slices@[b].taken_qty > 0 ==> slices@[a].remaining_qty == 0),
        decreases layers.len() - i,
    ))]
    while i < layers.len() {
        let layer = layers[i];
        if layer.qty == 0 && layer.value > 0 {
            return Err(FifoError::InvalidLayer { index: i });
        }
        let (taken_qty, taken_value) = if remaining == 0 || layer.qty == 0 {
            (0u128, 0u128)
        } else if remaining >= layer.qty {
            (layer.qty, layer.value)
        } else {
            let v = proportional_value(layer.value, remaining, layer.qty)?;
            (remaining, v)
        };

        let next_total_value = total_value
            .checked_add(taken_value)
            .ok_or(FifoError::ArithmeticOverflow)?;
        let rem_qty = layer.qty - taken_qty;
        let rem_value = if rem_qty == 0 { 0u128 } else { layer.value - taken_value };
        let slice = FifoSlice {
            layer_index: i,
            taken_qty,
            taken_value,
            remaining_qty: rem_qty,
            remaining_value: rem_value,
        };

        #[cfg(verus_only)]
        proof! {
            slices_extend(slices@, slice);
        }

        slices.push(slice);
        remaining -= taken_qty;
        total_value = next_total_value;
        i += 1;
    }

    if remaining > 0 {
        #[cfg(verus_only)]
        proof! {
            slices_rem_qty_zero(slices@, slices@.len() as int);
        }
        return Err(FifoError::InsufficientStock {
            shortfall: remaining,
        });
    }

    Ok(FifoDepletion {
        slices,
        total_qty: request_qty,
        total_value,
    })
}
