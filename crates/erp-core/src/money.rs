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
            b"JPY" | b"KRW" | b"VND" | b"CLP" => 0,
            b"BHD" | b"KWD" | b"OMR" | b"JOD" => 3,
            _ => 2,
        }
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
        Ok(Self {
            amount: self.amount + other.amount,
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
        Ok(Self {
            amount: self.amount - other.amount,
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

    fn direct_rate(&self, from: Currency, to: Currency, on: NaiveDate) -> Option<Decimal> {
        self.rates
            .range((from, to, NaiveDate::MIN)..=(from, to, on))
            .next_back()
            .map(|(_, r)| r.rate)
    }

    fn direct_or_inverse(&self, from: Currency, to: Currency, on: NaiveDate) -> Option<Decimal> {
        if from == to {
            return Some(Decimal::ONE);
        }
        if let Some(r) = self.direct_rate(from, to, on) {
            return Some(r);
        }
        self.direct_rate(to, from, on)
            .map(|inv| (Decimal::ONE / inv).round_dp(8))
    }

    /// Look up conversion factor `1 from = factor * to` on or before `on`.
    /// Tries direct, inverse, then USD/EUR triangulation.
    pub fn rate(&self, from: Currency, to: Currency, on: NaiveDate) -> ErpResult<Decimal> {
        if from == to {
            return Ok(Decimal::ONE);
        }
        if let Some(r) = self.direct_or_inverse(from, to, on) {
            return Ok(r);
        }
        for pivot in [Currency::USD, Currency::EUR] {
            if pivot == from || pivot == to {
                continue;
            }
            if let (Some(a), Some(b)) = (
                self.direct_or_inverse(from, pivot, on),
                self.direct_or_inverse(pivot, to, on),
            ) {
                return Ok((a * b).round_dp(8));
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
        Ok(Money::new(money.amount * factor, to).rounded())
    }
}
