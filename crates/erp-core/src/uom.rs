use std::fmt;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::{ErpError, ErpResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Count,
    Length,
    Mass,
    Volume,
    Area,
    Time,
    Current,
    Voltage,
    Power,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    // Count
    Ea,
    Pair,
    Set,
    Pack,
    Roll,
    // Length (base: mm)
    Mm,
    Cm,
    M,
    Km,
    In,
    Ft,
    Yd,
    // Mass (base: g)
    Mg,
    G,
    Kg,
    Lb,
    Oz,
    // Volume (base: ml)
    Mm3,
    Cm3,
    Ml,
    L,
    M3,
    Gal,
    // Area (base: mm2)
    Mm2,
    Cm2,
    M2,
    Ft2,
    // Time (base: sec)
    Sec,
    Min,
    Hr,
    Day,
    // Electrical
    Amp,
    Volt,
    Watt,
    Kw,
}

impl Unit {
    pub fn dimension(self) -> Dimension {
        match self {
            Self::Ea | Self::Pair | Self::Set | Self::Pack | Self::Roll => Dimension::Count,
            Self::Mm | Self::Cm | Self::M | Self::Km | Self::In | Self::Ft | Self::Yd => Dimension::Length,
            Self::Mg | Self::G | Self::Kg | Self::Lb | Self::Oz => Dimension::Mass,
            Self::Mm3 | Self::Cm3 | Self::Ml | Self::L | Self::M3 | Self::Gal => Dimension::Volume,
            Self::Mm2 | Self::Cm2 | Self::M2 | Self::Ft2 => Dimension::Area,
            Self::Sec | Self::Min | Self::Hr | Self::Day => Dimension::Time,
            Self::Amp => Dimension::Current,
            Self::Volt => Dimension::Voltage,
            Self::Watt | Self::Kw => Dimension::Power,
        }
    }

    /// Conversion factor to the canonical base unit of its [`Dimension`].
    /// Count sub-units (Pair=2 Ea) convert where universal; Pack/Roll/Set are 1:1 unless overridden per part.
    pub fn to_base_factor(self) -> Decimal {
        match self {
            Self::Ea | Self::Set | Self::Pack | Self::Roll => Decimal::ONE,
            Self::Pair => Decimal::from(2),
            // Length base = mm
            Self::Mm => Decimal::ONE,
            Self::Cm => Decimal::from(10),
            Self::M => Decimal::from(1_000),
            Self::Km => Decimal::from(1_000_000),
            Self::In => Decimal::new(254, 1),    // 25.4 mm
            Self::Ft => Decimal::new(3048, 1),   // 304.8 mm
            Self::Yd => Decimal::new(9144, 1),   // 914.4 mm
            // Mass base = g
            Self::Mg => Decimal::new(1, 3),      // 0.001 g
            Self::G => Decimal::ONE,
            Self::Kg => Decimal::from(1_000),
            Self::Lb => Decimal::new(45359237, 5),       // 453.59237 g
            Self::Oz => Decimal::new(28349523125, 9),    // 28.349523125 g (exact 453.59237 / 16)
            // Volume base = ml (= cm3)
            Self::Mm3 => Decimal::new(1, 3),
            Self::Cm3 | Self::Ml => Decimal::ONE,
            Self::L => Decimal::from(1_000),
            Self::M3 => Decimal::from(1_000_000),
            Self::Gal => Decimal::new(37854118, 4), // 3785.4118 ml
            // Area base = mm2
            Self::Mm2 => Decimal::ONE,
            Self::Cm2 => Decimal::from(100),
            Self::M2 => Decimal::from(1_000_000),
            Self::Ft2 => Decimal::new(9290304, 2), // 92903.04 mm2
            // Time base = sec
            Self::Sec => Decimal::ONE,
            Self::Min => Decimal::from(60),
            Self::Hr => Decimal::from(3_600),
            Self::Day => Decimal::from(86_400),
            // Electrical
            Self::Amp | Self::Volt | Self::Watt => Decimal::ONE,
            Self::Kw => Decimal::from(1_000),
        }
    }

    /// Standard UN/CEFACT Recommendation 20 code (required by EN 16931 / XRechnung and SAT CFDI 4.0 `ClaveUnidad`).
    pub fn un_cefact_code(self) -> &'static str {
        match self {
            Self::Ea => "H87",
            Self::Pair => "PR",
            Self::Set => "SET",
            Self::Pack => "PK",
            Self::Roll => "RO",
            Self::Mm => "MMT",
            Self::Cm => "CMT",
            Self::M => "MTR",
            Self::Km => "KMT",
            Self::In => "INH",
            Self::Ft => "FOT",
            Self::Yd => "YRD",
            Self::Mg => "MGM",
            Self::G => "GRM",
            Self::Kg => "KGM",
            Self::Lb => "LBR",
            Self::Oz => "ONZ",
            Self::Mm3 => "MMQ",
            Self::Cm3 => "CMQ",
            Self::Ml => "MLT",
            Self::L => "LTR",
            Self::M3 => "MTQ",
            Self::Gal => "GLL",
            Self::Mm2 => "MMK",
            Self::Cm2 => "CMK",
            Self::M2 => "MTK",
            Self::Ft2 => "FTK",
            Self::Sec => "SEC",
            Self::Min => "MIN",
            Self::Hr => "HUR",
            Self::Day => "DAY",
            Self::Amp => "AMP",
            Self::Volt => "VLT",
            Self::Watt => "WTT",
            Self::Kw => "KWT",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Ea => "ea",
            Self::Pair => "pair",
            Self::Set => "set",
            Self::Pack => "pack",
            Self::Roll => "roll",
            Self::Mm => "mm",
            Self::Cm => "cm",
            Self::M => "m",
            Self::Km => "km",
            Self::In => "in",
            Self::Ft => "ft",
            Self::Yd => "yd",
            Self::Mg => "mg",
            Self::G => "g",
            Self::Kg => "kg",
            Self::Lb => "lb",
            Self::Oz => "oz",
            Self::Mm3 => "mm3",
            Self::Cm3 => "cm3",
            Self::Ml => "ml",
            Self::L => "L",
            Self::M3 => "m3",
            Self::Gal => "gal",
            Self::Mm2 => "mm2",
            Self::Cm2 => "cm2",
            Self::M2 => "m2",
            Self::Ft2 => "ft2",
            Self::Sec => "s",
            Self::Min => "min",
            Self::Hr => "hr",
            Self::Day => "day",
            Self::Amp => "A",
            Self::Volt => "V",
            Self::Watt => "W",
            Self::Kw => "kW",
        }
    }

    /// Parses common engineering, SAP (ST/PC/KG/M), and UN/CEFACT (H87/KGM/MTR/HUR) unit strings.
    pub fn parse(s: &str) -> ErpResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ea" | "each" | "pc" | "pcs" | "pce" | "st" | "stk" | "piece" | "pieces" | "h87"
            | "c62" | "unit" | "units" => Ok(Self::Ea),
            "pair" | "pr" | "pairs" => Ok(Self::Pair),
            "set" | "sets" | "kit" | "kits" => Ok(Self::Set),
            "pack" | "pk" | "pkg" | "box" | "bx" => Ok(Self::Pack),
            "roll" | "ro" | "spool" | "reel" => Ok(Self::Roll),
            "mm" | "mmt" | "millimeter" | "millimeters" => Ok(Self::Mm),
            "cm" | "cmt" => Ok(Self::Cm),
            "m" | "mtr" | "meter" | "meters" | "metre" | "metres" => Ok(Self::M),
            "km" | "kmt" => Ok(Self::Km),
            "in" | "inh" | "inch" | "inches" => Ok(Self::In),
            "ft" | "fot" | "foot" | "feet" => Ok(Self::Ft),
            "yd" | "yds" | "yrd" | "yard" | "yards" => Ok(Self::Yd),
            "mg" | "mgm" => Ok(Self::Mg),
            "g" | "gm" | "grm" | "gram" | "grams" => Ok(Self::G),
            "kg" | "kgm" | "kilogram" | "kilograms" => Ok(Self::Kg),
            "lb" | "lbs" | "lbr" | "pound" | "pounds" => Ok(Self::Lb),
            "oz" | "onz" => Ok(Self::Oz),
            "mm3" | "mmq" | "mm³" => Ok(Self::Mm3),
            "cm3" | "cmq" | "cc" => Ok(Self::Cm3),
            "ml" | "mlt" => Ok(Self::Ml),
            "l" | "ltr" | "liter" | "litre" => Ok(Self::L),
            "m3" | "mtq" | "m³" => Ok(Self::M3),
            "gal" | "gll" | "gallon" => Ok(Self::Gal),
            "mm2" | "mmk" | "mm²" => Ok(Self::Mm2),
            "cm2" | "cmk" => Ok(Self::Cm2),
            "m2" | "mtk" | "m²" => Ok(Self::M2),
            "ft2" | "ftk" | "sqft" => Ok(Self::Ft2),
            "s" | "sec" | "second" | "seconds" => Ok(Self::Sec),
            "min" | "mins" | "minute" | "minutes" => Ok(Self::Min),
            "h" | "hr" | "hrs" | "hur" | "hour" | "hours" => Ok(Self::Hr),
            "d" | "day" | "days" => Ok(Self::Day),
            "a" | "amp" | "amps" => Ok(Self::Amp),
            "v" | "vlt" | "volt" | "volts" => Ok(Self::Volt),
            "w" | "wtt" | "watt" | "watts" => Ok(Self::Watt),
            "kw" | "kwt" => Ok(Self::Kw),
            _ => Err(ErpError::UnknownUnit(s.to_string())),
        }
    }
}

impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl FromStr for Unit {
    type Err = ErpError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Dimension-safe fixed-point quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Qty {
    #[serde(with = "rust_decimal::serde::str")]
    pub value: Decimal,
    pub unit: Unit,
}

impl Qty {
    pub fn new(value: Decimal, unit: Unit) -> Self {
        Self { value, unit }
    }

    pub fn each(count: i64) -> Self {
        Self {
            value: Decimal::from(count),
            unit: Unit::Ea,
        }
    }

    pub fn zero(unit: Unit) -> Self {
        Self {
            value: Decimal::ZERO,
            unit,
        }
    }

    pub fn convert_to(self, target: Unit) -> ErpResult<Self> {
        if self.unit == target {
            return Ok(self);
        }
        let d_from = self.unit.dimension();
        let d_to = target.dimension();
        if d_from != d_to {
            return Err(ErpError::DimensionMismatch {
                from: d_from,
                to: d_to,
            });
        }
        // Disallow ambiguous Pack/Roll/Set -> Ea conversions without an explicit per-part factor.
        if matches!(self.unit, Unit::Pack | Unit::Roll | Unit::Set)
            || matches!(target, Unit::Pack | Unit::Roll | Unit::Set)
        {
            return Err(ErpError::Validation(format!(
                "conversion between {} and {} requires an explicit part pack/roll factor",
                self.unit, target
            )));
        }
        let in_base = self
            .value
            .checked_mul(self.unit.to_base_factor())
            .ok_or_else(|| ErpError::Validation("quantity conversion overflow".into()))?;
        let converted = in_base
            .checked_div(target.to_base_factor())
            .ok_or_else(|| ErpError::Validation("quantity conversion overflow".into()))?
            .normalize();
        Ok(Self {
            value: converted,
            unit: target,
        })
    }

    pub fn checked_add(self, other: Self) -> ErpResult<Self> {
        let converted = other.convert_to(self.unit)?;
        let value = self
            .value
            .checked_add(converted.value)
            .ok_or_else(|| ErpError::Validation("quantity overflow in checked_add".into()))?;
        Ok(Self {
            value,
            unit: self.unit,
        })
    }

    pub fn checked_sub(self, other: Self) -> ErpResult<Self> {
        let converted = other.convert_to(self.unit)?;
        let value = self
            .value
            .checked_sub(converted.value)
            .ok_or_else(|| ErpError::Validation("quantity overflow in checked_sub".into()))?;
        Ok(Self {
            value,
            unit: self.unit,
        })
    }

    pub fn scale(self, factor: Decimal) -> Self {
        Self {
            value: self.value * factor,
            unit: self.unit,
        }
    }

    pub fn is_zero(&self) -> bool {
        self.value.is_zero()
    }
}

impl fmt::Display for Qty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.value.normalize(), self.unit)
    }
}
