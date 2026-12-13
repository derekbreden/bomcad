use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{ErpError, ErpResult};

/// Validated 3-letter ISO-4217 currency code.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Currency([u8; 3]);

impl Currency {
    pub const USD: Self = Self(*b"USD");
    pub const EUR: Self = Self(*b"EUR");
    pub const MXN: Self = Self(*b"MXN");
    pub const GBP: Self = Self(*b"GBP");
    pub const CAD: Self = Self(*b"CAD");
    pub const CNY: Self = Self(*b"CNY");
    pub const JPY: Self = Self(*b"JPY");
    pub const CHF: Self = Self(*b"CHF");

    pub fn new(code: &str) -> ErpResult<Self> {
        let trimmed = code.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() != 3 || !bytes.iter().all(|b| b.is_ascii_alphabetic()) {
            return Err(ErpError::InvalidCurrency(code.to_string()));
        }
        Ok(Self([
            bytes[0].to_ascii_uppercase(),
            bytes[1].to_ascii_uppercase(),
            bytes[2].to_ascii_uppercase(),
        ]))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("XXX")
    }

    /// Standard ISO-4217 minor-unit decimal places.
    pub fn minor_units(&self) -> u32 {
        match &self.0 {
            b"JPY" | b"KRW" | b"VND" | b"CLP" | b"HUF" | b"TWD" | b"IDR" | b"ISK" | b"PYG"
            | b"UGX" | b"RWF" | b"XOF" | b"XAF" | b"XPF" => 0,
            b"BHD" | b"KWD" | b"OMR" | b"JOD" | b"TND" | b"LYD" | b"IQD" => 3,
            _ => 2,
        }
    }
}

/// SAP `TCURX` currency decimal scaling factor for converting internal 2-decimal `CURR`
/// amounts into real currency units:
/// - `currdec <= 2`: `10^(2 - currdec)` (e.g. `0 -> 100` for `JPY`, `1 -> 10`, `2 -> 1`)
/// - `currdec > 2`: `10^-(currdec - 2)` (e.g. `3 -> 0.1` for `KWD`/`BHD`, `4 -> 0.01`)
pub fn tcurx_scale_factor(currdec: u8) -> Decimal {
    match currdec {
        0 => Decimal::from(100),
        1 => Decimal::from(10),
        2 => Decimal::ONE,
        d => Decimal::new(1, u32::from(d - 2).min(28)),
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Currency({})", self.as_str())
    }
}

impl FromStr for Currency {
    type Err = ErpError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl Serialize for Currency {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Currency {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::new(&s).map_err(serde::de::Error::custom)
    }
}

/// Exact fixed-point monetary amount tagged with its ISO-4217 currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
}

impl Money {
    pub fn new(amount: Decimal, currency: Currency) -> Self {
        Self { amount, currency }
    }

    pub fn zero(currency: Currency) -> Self {
        Self {
            amount: Decimal::ZERO,
            currency,
        }
    }

    pub fn from_minor(minor: i64, currency: Currency) -> Self {
        Self {
            amount: Decimal::new(minor, currency.minor_units()),
            currency,
        }
    }

    pub fn rounded(self) -> Self {
        Self {
            amount: self.amount.round_dp_with_strategy(
                self.currency.minor_units(),
                RoundingStrategy::MidpointNearestEven,
            ),
            currency: self.currency,
        }
    }

    pub fn checked_add(self, other: Self) -> ErpResult<Self> {
        if self.currency != other.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: self.currency,
                actual: other.currency,
            });
        }
        let amount = self
            .amount
            .checked_add(other.amount)
            .ok_or_else(|| ErpError::Validation("monetary overflow in checked_add".into()))?;
        Ok(Self {
            amount,
            currency: self.currency,
        })
    }

    pub fn checked_sub(self, other: Self) -> ErpResult<Self> {
        if self.currency != other.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: self.currency,
                actual: other.currency,
            });
        }
        let amount = self
            .amount
            .checked_sub(other.amount)
            .ok_or_else(|| ErpError::Validation("monetary overflow in checked_sub".into()))?;
        Ok(Self {
            amount,
            currency: self.currency,
        })
    }

    pub fn mul(self, factor: Decimal) -> Self {
        Self {
            amount: self.amount * factor,
            currency: self.currency,
        }
    }

    pub fn neg(self) -> Self {
        Self {
            amount: -self.amount,
            currency: self.currency,
        }
    }

    pub fn abs(self) -> Self {
        Self {
            amount: self.amount.abs(),
            currency: self.currency,
        }
    }

    pub fn is_zero(&self) -> bool {
        self.amount.is_zero()
    }

    pub fn is_positive(&self) -> bool {
        self.amount > Decimal::ZERO
    }

    pub fn is_negative(&self) -> bool {
        self.amount < Decimal::ZERO
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = self.rounded();
        write!(
            f,
            "{:.prec$} {}",
            r.amount,
            r.currency,
            prec = r.currency.minor_units() as usize
        )
    }
}

/// High-precision fixed-point unit cost preserving up to 6 decimal places (e.g. `$1.333333/in`
/// for 12-ft bar stock) tagged with its ISO-4217 currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitCost {
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
}

impl UnitCost {
    /// Maximum fractional decimal places preserved by [`UnitCost`].
    pub const MAX_SCALE: u32 = 6;

    /// Constructs a [`UnitCost`] preserving up to 6 decimal places via banker's rounding
    /// (`MidpointNearestEven`).
    pub fn new(amount: Decimal, currency: Currency) -> Self {
        Self {
            amount: amount.round_dp_with_strategy(
                Self::MAX_SCALE,
                RoundingStrategy::MidpointNearestEven,
            ),
            currency,
        }
    }

    pub fn zero(currency: Currency) -> Self {
        Self {
            amount: Decimal::ZERO,
            currency,
        }
    }

    pub fn from_money(money: Money) -> Self {
        Self::new(money.amount, money.currency)
    }

    /// Computes a 6-decimal-place [`UnitCost`] from an extended `total` and strictly positive `qty`.
    pub fn from_total_and_qty(
        total: Decimal,
        qty: Decimal,
        currency: Currency,
    ) -> ErpResult<Self> {
        if qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "unit cost quantity must be positive, got {qty}"
            )));
        }
        let raw = total.checked_div(qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "unit cost overflow dividing total {total} by quantity {qty}"
            ))
        })?;
        Ok(Self::new(raw, currency))
    }

    pub fn amount(self) -> Decimal {
        self.amount
    }

    pub fn currency(self) -> Currency {
        self.currency
    }

    pub fn is_zero(&self) -> bool {
        self.amount.is_zero()
    }

    /// Computes exact `qty * unit_cost` rounded to currency minor units via `MidpointNearestEven`.
    pub fn extended_money(self, qty: Decimal) -> Money {
        Money::new(self.amount * qty, self.currency).rounded()
    }

    /// Overflow-checked variant of [`UnitCost::extended_money`].
    pub fn try_extended_money(self, qty: Decimal) -> ErpResult<Money> {
        let extended = self.amount.checked_mul(qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "unit cost overflow multiplying {} {} by quantity {qty}",
                self.amount, self.currency
            ))
        })?;
        Ok(Money::new(extended, self.currency).rounded())
    }

    /// Returns `billed_total - extended_money(qty).amount` rounded to currency minor units via
    /// `MidpointNearestEven`, giving the minor-unit rounding variance against a billed total.
    pub fn rounding_delta(self, qty: Decimal, billed_total: Decimal) -> Decimal {
        let dp = self.currency.minor_units();
        let billed = billed_total.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        billed - self.extended_money(qty).amount
    }
}

impl fmt::Display for UnitCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.amount, self.currency)
    }
}

/// Dated exchange rate: `1 from = rate * to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxRate {
    pub from: Currency,
    pub to: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    pub as_of: NaiveDate,
    pub source: String,
}

/// Date-effective multi-currency FX table supporting direct, inverse, and pivot triangulation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FxTable {
    rates: BTreeMap<(Currency, Currency, NaiveDate), FxRate>,
}

impl FxTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, rate: FxRate) -> ErpResult<()> {
        if rate.rate <= Decimal::ZERO {
            return Err(ErpError::Validation("FX rate must be positive".into()));
        }
        self.rates
            .insert((rate.from, rate.to, rate.as_of), rate);
        Ok(())
    }

    pub fn add_rate(
        &mut self,
        from: Currency,
        to: Currency,
        rate: Decimal,
        as_of: NaiveDate,
        source: impl Into<String>,
    ) -> ErpResult<()> {
        self.insert(FxRate {
            from,
            to,
            rate,
            as_of,
            source: source.into(),
        })
    }

    fn direct_rate_dated(
        &self,
        from: Currency,
        to: Currency,
        on: NaiveDate,
    ) -> Option<(NaiveDate, Decimal)> {
        self.rates
            .range((from, to, NaiveDate::MIN)..=(from, to, on))
            .next_back()
            .map(|((_, _, d), r)| (*d, r.rate))
    }

    fn normalize_computed_rate(
        raw: Decimal,
        from: Currency,
        to: Currency,
    ) -> ErpResult<Decimal> {
        if raw <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "computed FX rate {from}->{to} underflows to zero"
            )));
        }
        // Keep 12 dp for normal rates, falling back to full normalized Decimal precision
        // so very small positive inverse/triangulated rates never underflow to zero.
        let rounded = raw.round_dp(12).normalize();
        if rounded > Decimal::ZERO {
            Ok(rounded)
        } else {
            Ok(raw.normalize())
        }
    }

    fn direct_or_inverse(
        &self,
        from: Currency,
        to: Currency,
        on: NaiveDate,
    ) -> Option<ErpResult<Decimal>> {
        if from == to {
            return Some(Ok(Decimal::ONE));
        }
        let direct = self.direct_rate_dated(from, to, on);
        let inverse = self.direct_rate_dated(to, from, on);
        let invert = |inv: Decimal| -> ErpResult<Decimal> {
            let raw = Decimal::ONE.checked_div(inv).ok_or_else(|| {
                ErpError::Validation(format!(
                    "inverse FX rate {from}->{to} failed Decimal division for rate {inv}"
                ))
            })?;
            Self::normalize_computed_rate(raw, from, to)
        };
        match (direct, inverse) {
            (Some((d_date, d_rate)), Some((i_date, i_rate))) => {
                if i_date > d_date {
                    Some(invert(i_rate))
                } else {
                    Some(Ok(d_rate))
                }
            }
            (Some((_, d_rate)), None) => Some(Ok(d_rate)),
            (None, Some((_, i_rate))) => Some(invert(i_rate)),
            (None, None) => None,
        }
    }

    /// Returns sorted distinct effective dates strictly within `(from, to]` where any rate in the
    /// table changes, enabling O(K) interval-weighted average FX calculations without day loops.
    pub fn change_dates(&self, from: NaiveDate, to: NaiveDate) -> Vec<NaiveDate> {
        let mut dates: Vec<NaiveDate> = self
            .rates
            .keys()
            .map(|(_, _, d)| *d)
            .filter(|&d| d > from && d <= to)
            .collect();
        dates.sort_unstable();
        dates.dedup();
        dates
    }

    /// Look up conversion factor `1 from = factor * to` on or before `on`.
    /// Tries direct, inverse, then USD/EUR triangulation.
    pub fn rate(&self, from: Currency, to: Currency, on: NaiveDate) -> ErpResult<Decimal> {
        if from == to {
            return Ok(Decimal::ONE);
        }
        if let Some(r) = self.direct_or_inverse(from, to, on) {
            return r;
        }
        for pivot in [Currency::USD, Currency::EUR] {
            if pivot == from || pivot == to {
                continue;
            }
            if let (Some(a_res), Some(b_res)) = (
                self.direct_or_inverse(from, pivot, on),
                self.direct_or_inverse(pivot, to, on),
            ) {
                let a = a_res?;
                let b = b_res?;
                let prod = a.checked_mul(b).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "triangulated FX rate {from}->{pivot}->{to} overflowed Decimal precision"
                    ))
                })?;
                return Self::normalize_computed_rate(prod, from, to);
            }
        }
        Err(ErpError::MissingFxRate {
            from,
            to,
            as_of: on.to_string(),
        })
    }

    pub fn convert(&self, money: Money, to: Currency, on: NaiveDate) -> ErpResult<Money> {
        if money.currency == to {
            return Ok(money);
        }
        let factor = self.rate(money.currency, to, on)?;
        let amount = money.amount.checked_mul(factor).ok_or_else(|| {
            ErpError::Validation(format!(
                "FX conversion of {money} to {to} overflowed Decimal precision"
            ))
        })?;
        Ok(Money::new(amount, to).rounded())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_cost_bar_stock_six_decimal_reconciliation() {
        // 12-ft bar stock = 144 inches billed at $192.00 => $1.333333/in.
        let billed_total = Decimal::new(19_200, 2);
        let qty = Decimal::from(144);

        let unit_cost = UnitCost::from_total_and_qty(billed_total, qty, Currency::USD).unwrap();
        assert_eq!(unit_cost.amount, Decimal::new(1_333_333, 6));
        assert_eq!(unit_cost.amount(), Decimal::new(1_333_333, 6));
        assert_eq!(unit_cost.currency(), Currency::USD);
        assert_eq!(unit_cost.to_string(), "1.333333 USD");

        let extended = unit_cost.extended_money(qty);
        assert_eq!(extended, Money::from_minor(19_200, Currency::USD));
        assert_eq!(extended.to_string(), "192.00 USD");

        let delta = unit_cost.rounding_delta(qty, billed_total);
        assert_eq!(delta, Decimal::new(0, 2));
        assert_eq!(delta, Decimal::ZERO);

        // JSON serialization preserves all 6 decimal places as an exact string.
        let encoded = serde_json::to_string(&unit_cost).unwrap();
        assert!(encoded.contains("\"1.333333\""));
        let decoded: UnitCost = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, unit_cost);
    }

    #[test]
    fn unit_cost_rounding_delta_midpoint_and_validation() {
        assert!(UnitCost::from_total_and_qty(Decimal::from(100), Decimal::ZERO, Currency::USD).is_err());
        assert!(
            UnitCost::from_total_and_qty(Decimal::from(100), Decimal::from(-1), Currency::USD)
                .is_err()
        );

        // Banker's rounding (MidpointNearestEven) at the 6th decimal place.
        let odd_mid = UnitCost::new(Decimal::new(12_345_675, 7), Currency::USD);
        assert_eq!(odd_mid.amount, Decimal::new(1_234_568, 6));
        let even_mid = UnitCost::new(Decimal::new(12_345_665, 7), Currency::USD);
        assert_eq!(even_mid.amount, Decimal::new(1_234_566, 6));

        // 2-dp truncation ($1.33/in * 144 in = $191.52) leaves a $0.48 rounding delta.
        let coarse = UnitCost::new(Decimal::new(133, 2), Currency::USD);
        assert_eq!(
            coarse.extended_money(Decimal::from(144)),
            Money::from_minor(19_152, Currency::USD)
        );
        assert_eq!(
            coarse.rounding_delta(Decimal::from(144), Decimal::new(19_200, 2)),
            Decimal::new(48, 2)
        );

        // Zero-decimal currency (JPY) reconciles cleanly too.
        let jpy_cost = UnitCost::from_total_and_qty(Decimal::from(1000), Decimal::from(3), Currency::JPY)
            .unwrap();
        assert_eq!(jpy_cost.amount, Decimal::new(333_333_333, 6));
        assert_eq!(
            jpy_cost.extended_money(Decimal::from(3)),
            Money::new(Decimal::from(1000), Currency::JPY)
        );
        assert_eq!(
            jpy_cost.rounding_delta(Decimal::from(3), Decimal::from(1000)),
            Decimal::ZERO
        );

        // Checked extended_money catches numeric overflow cleanly.
        assert!(
            UnitCost::new(Decimal::MAX, Currency::USD)
                .try_extended_money(Decimal::from(2))
                .is_err()
        );
    }

    #[test]
    fn currency_minor_units_and_tcurx_scale_factor() {
        for zero_dp in [
            "JPY", "KRW", "VND", "CLP", "HUF", "TWD", "IDR", "ISK", "PYG", "UGX", "RWF", "XOF",
            "XAF", "XPF",
        ] {
            let c = Currency::new(zero_dp).unwrap();
            assert_eq!(c.minor_units(), 0, "expected 0 minor units for {zero_dp}");
        }
        for three_dp in ["BHD", "KWD", "OMR", "JOD", "TND", "LYD", "IQD"] {
            let c = Currency::new(three_dp).unwrap();
            assert_eq!(c.minor_units(), 3, "expected 3 minor units for {three_dp}");
        }
        for two_dp in ["USD", "EUR", "GBP", "CHF", "MXN", "CAD", "CNY"] {
            let c = Currency::new(two_dp).unwrap();
            assert_eq!(c.minor_units(), 2, "expected 2 minor units for {two_dp}");
        }

        assert_eq!(tcurx_scale_factor(0), Decimal::from(100));
        assert_eq!(tcurx_scale_factor(1), Decimal::from(10));
        assert_eq!(tcurx_scale_factor(2), Decimal::ONE);
        assert_eq!(tcurx_scale_factor(3), Decimal::new(1, 1));
        assert_eq!(tcurx_scale_factor(4), Decimal::new(1, 2));

        // Raw SAP HANA JPY amount stored with 2 implied decimals (6170.00 -> 617,000 JPY).
        let raw_jpy = Decimal::new(617_000, 2);
        assert_eq!(
            (raw_jpy * tcurx_scale_factor(0)).normalize(),
            Decimal::from(617_000)
        );
        // Raw SAP HANA KWD amount stored with 2 implied decimals (12.34 -> 1.234 KWD).
        let raw_kwd = Decimal::new(1_234, 2);
        assert_eq!(
            (raw_kwd * tcurx_scale_factor(3)).normalize(),
            Decimal::new(1_234, 3)
        );
    }
}
