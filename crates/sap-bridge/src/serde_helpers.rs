//! Shared CSV/JSON serde helpers for SAP R/3, S/4HANA, and Business One formats.
//!
//! Handles real SAP export quirks cleanly across both CSV and JSON:
//! - Exact fixed-point `Decimal` serialized as strings (`"12.50"`) and deserialized from strings
//!   or JSON numbers, with blank CSV fields handled cleanly for optional/defaulted numeric columns.
//! - SAP internal dates (`YYYYMMDD`, `00000000` = null) as well as ISO (`YYYY-MM-DD`) and slash
//!   (`YYYY/MM/DD`) date formats.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserializer, Serializer, de};

use crate::error::SapBridgeResult;

/// Parse an SAP date string in `YYYY-MM-DD`, `YYYYMMDD`, or `YYYY/MM/DD` format.
pub fn parse_sap_date_str(raw: &str) -> Result<NaiveDate, String> {
    let trimmed = raw.trim();
    for fmt_str in ["%Y-%m-%d", "%Y%m%d", "%Y/%m/%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(trimmed, fmt_str) {
            return Ok(d);
        }
    }
    Err(format!(
        "invalid SAP date '{trimmed}': expected YYYY-MM-DD, YYYYMMDD, or YYYY/MM/DD"
    ))
}

/// Returns `true` when an SAP date field represents an unset/null value (`""` or `"00000000"`).
fn is_sap_empty_date(raw: &str) -> bool {
    let t = raw.trim();
    t.is_empty() || t == "00000000" || t == "0000-00-00"
}

pub mod sap_date {
    use super::*;

    pub fn serialize<S: Serializer>(date: &NaiveDate, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&date.format("%Y-%m-%d").to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<NaiveDate, D::Error> {
        let s = String::deserialize(deserializer)?;
        parse_sap_date_str(&s).map_err(de::Error::custom)
    }

    use serde::Deserialize;
}

pub mod sap_opt_date {
    use super::*;
    use serde::Deserialize;

    pub fn serialize<S: Serializer>(
        date: &Option<NaiveDate>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match date {
            Some(d) => serializer.serialize_str(&d.format("%Y-%m-%d").to_string()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<NaiveDate>, D::Error> {
        let opt = Option::<String>::deserialize(deserializer)?;
        match opt {
            None => Ok(None),
            Some(s) if is_sap_empty_date(&s) => Ok(None),
            Some(s) => parse_sap_date_str(&s).map(Some).map_err(de::Error::custom),
        }
    }
}

struct FlexDecimalVisitor {
    empty_value: Option<Decimal>,
}

impl<'de> de::Visitor<'de> for FlexDecimalVisitor {
    type Value = Decimal;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a fixed-point decimal string or number")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        let t = v.trim();
        if t.is_empty() {
            if let Some(default_val) = self.empty_value {
                return Ok(default_val);
            }
            return Err(E::custom("empty decimal string"));
        }
        // Handle SAP trailing minus sign (e.g. "125.00-") found in SE16N/MB51 exports.
        if let Some(stripped) = t.strip_suffix('-') {
            let inner = stripped.trim();
            if inner.starts_with('-') || inner.starts_with('+') {
                return Err(E::custom(format!(
                    "invalid decimal '{t}': conflicting leading and trailing signs"
                )));
            }
            let parsed = Decimal::from_str(inner)
                .map_err(|e| E::custom(format!("invalid decimal '{t}': {e}")))?;
            return Ok(-parsed);
        }
        Decimal::from_str(t).map_err(|e| E::custom(format!("invalid decimal '{t}': {e}")))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Decimal::from(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Decimal::from(v))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Decimal::from_str(&v.to_string())
            .map_err(|e| E::custom(format!("invalid float decimal {v}: {e}")))
    }
}

pub mod sap_decimal {
    use super::*;

    pub fn serialize<S: Serializer>(val: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&val.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
        deserializer.deserialize_any(FlexDecimalVisitor { empty_value: None })
    }
}

pub mod sap_decimal_zero {
    use super::*;

    pub fn serialize<S: Serializer>(val: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&val.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
        deserializer.deserialize_any(FlexDecimalVisitor {
            empty_value: Some(Decimal::ZERO),
        })
    }
}

pub mod sap_decimal_one {
    use super::*;

    pub fn serialize<S: Serializer>(val: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&val.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
        deserializer.deserialize_any(FlexDecimalVisitor {
            empty_value: Some(Decimal::ONE),
        })
    }
}

pub mod sap_opt_decimal {
    use super::*;

    pub fn serialize<S: Serializer>(
        val: &Option<Decimal>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match val {
            Some(d) => serializer.serialize_str(&d.to_string()),
            None => serializer.serialize_none(),
        }
    }

    struct OptDecimalVisitor;

    impl<'de> de::Visitor<'de> for OptDecimalVisitor {
        type Value = Option<Decimal>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an optional decimal string or number")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_any(OptInnerVisitor)
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let t = v.trim();
            if t.is_empty() {
                return Ok(None);
            }
            FlexDecimalVisitor { empty_value: None }
                .visit_str(t)
                .map(Some)
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(Decimal::from(v)))
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(Decimal::from(v)))
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
            FlexDecimalVisitor { empty_value: None }
                .visit_f64(v)
                .map(Some)
        }
    }

    struct OptInnerVisitor;

    impl<'de> de::Visitor<'de> for OptInnerVisitor {
        type Value = Option<Decimal>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an optional decimal value")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let t = v.trim();
            if t.is_empty() {
                return Ok(None);
            }
            FlexDecimalVisitor { empty_value: None }
                .visit_str(t)
                .map(Some)
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(Decimal::from(v)))
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(Decimal::from(v)))
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
            FlexDecimalVisitor { empty_value: None }
                .visit_f64(v)
                .map(Some)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Decimal>, D::Error> {
        deserializer.deserialize_option(OptDecimalVisitor)
    }
}

pub mod sap_u32_zero {
    use super::*;

    pub fn serialize<S: Serializer>(val: &u32, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(*val)
    }

    struct U32Visitor;

    impl<'de> de::Visitor<'de> for U32Visitor {
        type Value = u32;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an unsigned integer or blank string")
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            u32::try_from(v).map_err(|_| E::custom(format!("u32 overflow: {v}")))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            u32::try_from(v).map_err(|_| E::custom(format!("negative u32: {v}")))
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let t = v.trim();
            if t.is_empty() {
                return Ok(0);
            }
            t.parse::<u32>()
                .map_err(|e| E::custom(format!("invalid u32 '{t}': {e}")))
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
        deserializer.deserialize_any(U32Visitor)
    }
}

pub fn default_one_decimal() -> Decimal {
    Decimal::ONE
}

/// Generic SAP CSV table parser (strips UTF-8 BOM, trims fields, enforces column counts).
pub fn parse_csv_rows<T: de::DeserializeOwned>(input: &str) -> SapBridgeResult<Vec<T>> {
    let cleaned = input.strip_prefix('\u{feff}').unwrap_or(input);
    if cleaned.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(false)
        .from_reader(cleaned.as_bytes());
    let mut rows = Vec::new();
    for rec in reader.deserialize() {
        rows.push(rec?);
    }
    Ok(rows)
}

/// Generic SAP CSV table writer with header row.
pub fn write_csv_rows<T: serde::Serialize>(rows: &[T]) -> SapBridgeResult<String> {
    let mut wtr = csv::WriterBuilder::new().from_writer(Vec::new());
    for row in rows {
        wtr.serialize(row)?;
    }
    let bytes = wtr.into_inner().map_err(|e| e.into_error())?;
    Ok(String::from_utf8(bytes)?)
}

/// Generic SAP JSON table parser (strips leading UTF-8 BOM if present).
pub fn parse_json_rows<T: de::DeserializeOwned>(input: &str) -> SapBridgeResult<Vec<T>> {
    let cleaned = input.strip_prefix('\u{feff}').unwrap_or(input);
    if cleaned.trim().is_empty() {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_str(cleaned)?)
}

/// Generic pretty JSON table writer.
pub fn write_json_rows<T: serde::Serialize>(rows: &[T]) -> SapBridgeResult<String> {
    Ok(serde_json::to_string_pretty(rows)?)
}
