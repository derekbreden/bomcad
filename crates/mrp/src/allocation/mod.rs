//! Weighted planning quantities. Whole units use largest remainder, with input
//! order breaking ties. Fractional demand uses millionths, rounded to nearest
//! even, with any finer precision retained in the adjustment.
//! The proof in `contract.rs` and this module both use `reconcile.rs`.

mod reconcile;

use bomcad_erp_core::{ErpError, ErpResult};
use num_bigint::BigUint;
use num_integer::Integer;
use rust_decimal::Decimal;

use reconcile::reconcile;

const FRACTIONAL_PLACES: u32 = 6;

pub(crate) fn split_qty_by_weights(total: Decimal, weights: &[Decimal]) -> ErpResult<Vec<Decimal>> {
    Weights::new(weights)?.split(total)
}

/// A common denominator keeps comparisons exact even for weights with different
/// scales and intermediate products larger than a Decimal.
pub(crate) struct Weights {
    parts: Vec<BigUint>,
    sum: BigUint,
}

impl Weights {
    pub(crate) fn new(weights: &[Decimal]) -> ErpResult<Self> {
        let scale = weights.iter().map(Decimal::scale).max().unwrap_or(0);
        let mut parts = Vec::with_capacity(weights.len());
        for weight in weights {
            if *weight < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "allocation weight/probability cannot be negative, got {weight}"
                )));
            }
            let mantissa = BigUint::from(weight.mantissa().unsigned_abs());
            parts.push(mantissa * 10u128.pow(scale - weight.scale()));
        }
        let mut sum = parts.iter().sum();
        if sum == BigUint::ZERO {
            // An alternative group without probabilities uses the first priority.
            let first = parts.first_mut().ok_or_else(|| {
                ErpError::Validation("cannot split a requirement without recipients".into())
            })?;
            *first = BigUint::from(1u32);
            sum = first.clone();
        }
        Ok(Self { parts, sum })
    }

    pub(crate) fn percentage(&self, index: usize) -> ErpResult<Decimal> {
        let hundredths = nearest_even(&self.parts[index] * 10_000u32, &self.sum)?;
        decimal(hundredths, 2)
    }

    pub(crate) fn split(&self, total: Decimal) -> ErpResult<Vec<Decimal>> {
        let mut shares = vec![Decimal::ZERO; self.parts.len()];
        if total <= Decimal::ZERO {
            return Ok(shares);
        }
        let total = total.normalize();
        let whole = total.scale() == 0;
        let scale = if whole {
            0
        } else {
            total.scale().max(FRACTIONAL_PLACES)
        };
        // One tick is a millionth for fractional demand. Keep a smaller unit
        // when needed to express the original requirement exactly.
        let units = total.mantissa().unsigned_abs() * 10u128.pow(scale - total.scale());
        let tick = 10u128.pow(scale.saturating_sub(FRACTIONAL_PLACES));
        let divisor = &self.sum * tick;
        let mut ranked = Vec::with_capacity(self.parts.len());
        for (index, weight) in self.parts.iter().enumerate() {
            if *weight == BigUint::ZERO {
                continue;
            }
            let numerator = weight * units;
            if whole {
                let (base, remainder) = numerator.div_rem(&divisor);
                ranked.push((
                    index,
                    u128::try_from(base).map_err(|_| overflow())?,
                    remainder,
                ));
            } else {
                let base = nearest_even(numerator, &divisor)?
                    .checked_mul(tick)
                    .ok_or_else(overflow)?;
                ranked.push((index, base, BigUint::ZERO));
            }
        }
        if whole {
            ranked.sort_by(|(_, _, a), (_, _, b)| b.cmp(a));
        }
        let lines: Vec<_> = ranked.iter().map(|&(_, base, _)| base).collect();
        let quantities = reconcile(units, &lines, whole).ok_or_else(overflow)?;
        for ((index, _, _), amount) in ranked.into_iter().zip(quantities) {
            shares[index] = decimal(amount, scale)?;
        }
        Ok(shares)
    }
}

fn nearest_even(numerator: BigUint, divisor: &BigUint) -> ErpResult<u128> {
    let (base, remainder) = numerator.div_rem(divisor);
    let twice = remainder * 2u32;
    let up = twice > *divisor || (twice == *divisor && base.is_odd());
    u128::try_from(base + u32::from(up)).map_err(|_| overflow())
}

fn decimal(mut amount: u128, mut scale: u32) -> ErpResult<Decimal> {
    while scale > 0 && amount.is_multiple_of(10) {
        amount /= 10;
        scale -= 1;
    }
    let mantissa = i128::try_from(amount).map_err(|_| overflow())?;
    Decimal::try_from_i128_with_scale(mantissa, scale).map_err(|_| overflow())
}

fn overflow() -> ErpError {
    ErpError::Validation("quantity cannot be allocated at the required precision".into())
}
