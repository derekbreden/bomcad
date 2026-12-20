//! Proportional allocations with exact decimal weights. The rounding policy
//! belongs to the caller. The integer contracts live in `bomcad-erp-kernel`.

use std::cmp::Ordering;

use bomcad_erp_kernel::allocation::{cumulative, nearest_even, reconcile};
use num_bigint::BigUint;
use num_integer::Integer;
use rust_decimal::Decimal;

use crate::{ErpError, ErpResult, Money};

const QUANTITY_PLACES: u32 = 6;

/// A common denominator keeps comparisons exact even when the weights have
/// different scales or intermediate products exceed Decimal's precision.
pub struct Weights {
    parts: Vec<BigUint>,
    sum: BigUint,
}

impl Weights {
    pub fn new(weights: &[Decimal]) -> ErpResult<Self> {
        let scale = weights.iter().map(Decimal::scale).max().unwrap_or(0);
        let mut parts = Vec::with_capacity(weights.len());
        for weight in weights {
            if *weight < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "allocation weight cannot be negative, got {weight}"
                )));
            }
            let mantissa = BigUint::from(weight.mantissa().unsigned_abs());
            parts.push(mantissa * 10u128.pow(scale - weight.scale()));
        }
        let sum = parts.iter().sum();
        if sum == BigUint::ZERO {
            return Err(ErpError::Validation(
                "allocation needs a positive weight".into(),
            ));
        }
        Ok(Self { parts, sum })
    }

    pub fn percentage(&self, index: usize) -> ErpResult<Decimal> {
        let weight = self
            .parts
            .get(index)
            .ok_or_else(|| ErpError::Validation("allocation line is out of range".into()))?;
        let hundredths = rounded_ratio(weight * 10_000u32, &self.sum)?;
        Ok(decimal(hundredths, 2)?.normalize())
    }

    /// Whole quantities use largest remainder in input priority order.
    /// Fractional quantities round to millionths, keeping any finer precision
    /// in the adjustment to the earliest eligible lines.
    pub fn split_quantity(&self, total: Decimal) -> ErpResult<Vec<Decimal>> {
        if total <= Decimal::ZERO {
            return Ok(vec![Decimal::ZERO; self.parts.len()]);
        }
        let total = total.normalize();
        if total.scale() == 0 {
            return self
                .largest_remainder(total.mantissa().unsigned_abs(), 0, |_, _| Ordering::Equal);
        }

        let scale = total.scale().max(QUANTITY_PLACES);
        let units = total.mantissa().unsigned_abs() * 10u128.pow(scale - total.scale());
        let tick = 10u128.pow(scale - QUANTITY_PLACES);
        let divisor = &self.sum * tick;
        let mut lines = Vec::with_capacity(self.parts.len());
        for weight in self.parts.iter().filter(|w| **w != BigUint::ZERO) {
            let rounded = rounded_ratio(weight * units, &divisor)?;
            lines.push(rounded.checked_mul(tick).ok_or_else(overflow)?);
        }
        let amounts = reconcile(units, &lines, false)
            .ok_or_else(overflow)?
            .into_vec();
        let mut shares = vec![Decimal::ZERO; self.parts.len()];
        let eligible = self
            .parts
            .iter()
            .enumerate()
            .filter(|(_, w)| **w != BigUint::ZERO);
        for ((index, _), amount) in eligible.zip(amounts) {
            shares[index] = decimal(amount, scale)?.normalize();
        }
        Ok(shares)
    }

    /// Split a charge into currency minor units. The caller orders tied
    /// remainders by comparing the two original line indices.
    pub fn by_remainder(
        &self,
        total: Money,
        tie: impl Fn(usize, usize) -> Ordering,
    ) -> ErpResult<Vec<Decimal>> {
        let (units, scale) = minor_units(total)?;
        // Receipt postings require the full charge to fit at currency precision.
        if units > Decimal::MAX.mantissa().unsigned_abs() {
            return Err(overflow());
        }
        self.largest_remainder(units, scale, tie)
    }

    fn largest_remainder(
        &self,
        units: u128,
        scale: u32,
        tie: impl Fn(usize, usize) -> Ordering,
    ) -> ErpResult<Vec<Decimal>> {
        let mut ranked = Vec::with_capacity(self.parts.len());
        for (index, weight) in self.parts.iter().enumerate() {
            if *weight != BigUint::ZERO {
                let (base, remainder) = (weight * units).div_rem(&self.sum);
                ranked.push((
                    index,
                    u128::try_from(base).map_err(|_| overflow())?,
                    remainder,
                ));
            }
        }
        ranked.sort_by(|(i, _, a), (j, _, b)| b.cmp(a).then_with(|| tie(*i, *j)));
        let lines: Vec<_> = ranked.iter().map(|&(_, base, _)| base).collect();
        let amounts = reconcile(units, &lines, true)
            .ok_or_else(overflow)?
            .into_vec();
        let mut shares = vec![Decimal::ZERO; self.parts.len()];
        for ((index, _, _), amount) in ranked.into_iter().zip(amounts) {
            shares[index] = decimal(amount, scale)?;
        }
        Ok(shares)
    }

    /// Round each running cost to an even minor unit at exact midpoints.
    pub fn by_running_total(&self, total: Money) -> ErpResult<Vec<Decimal>> {
        let (units, scale) = minor_units(total)?;
        let mut through = BigUint::ZERO;
        let mut lines = Vec::with_capacity(self.parts.len());
        for weight in &self.parts {
            through += weight;
            lines.push(quotient(&through * units, &self.sum)?);
        }
        cumulative(units, &lines)
            .ok_or_else(overflow)?
            .into_vec()
            .into_iter()
            .map(|amount| decimal(amount, scale))
            .collect()
    }
}

fn minor_units(total: Money) -> ErpResult<(u128, u32)> {
    if total.is_negative() {
        return Err(ErpError::Validation(
            "cannot allocate a negative charge".into(),
        ));
    }
    let scale = total.currency.minor_units();
    let amount = total.rounded().amount.normalize();
    let units = amount.mantissa().unsigned_abs() * 10u128.pow(scale - amount.scale());
    Ok((units, scale))
}

fn quotient(numerator: BigUint, divisor: &BigUint) -> ErpResult<(u128, Ordering)> {
    let (base, remainder) = numerator.div_rem(divisor);
    let half = (remainder * 2u32).cmp(divisor);
    Ok((u128::try_from(base).map_err(|_| overflow())?, half))
}

fn rounded_ratio(numerator: BigUint, divisor: &BigUint) -> ErpResult<u128> {
    let (base, half) = quotient(numerator, divisor)?;
    nearest_even(base, half).ok_or_else(overflow)
}

fn decimal(mut amount: u128, mut scale: u32) -> ErpResult<Decimal> {
    while amount > Decimal::MAX.mantissa().unsigned_abs() && scale > 0 && amount.is_multiple_of(10)
    {
        amount /= 10;
        scale -= 1;
    }
    let mantissa = i128::try_from(amount).map_err(|_| overflow())?;
    Decimal::try_from_i128_with_scale(mantissa, scale).map_err(|_| overflow())
}

fn overflow() -> ErpError {
    ErpError::Validation("allocation cannot be represented at the required precision".into())
}
