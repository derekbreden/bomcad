//! SAP Basis correctness layer for production HANA SQL ingestion:
//! - Strict `MANDT` / `RCLNT` client isolation
//! - `ALPHA` leading-zero normalization preserving both raw HANA keys and display keys
//! - `TCURX` non-2dp currency scaling (fixing the 100× `JPY` understatement bug!)
//! - `TCURR` + `TCURF` inverted `GDATU` (`99999999 - GDATU`) & indirect negative `UKURS` FX resolution
//! - `T006`/`T006A` UoM ISO map, `MARM` alternate UoM conversions, and `EKPO.PEINH` price-unit normalization
//! - `T001`/`T001W`/`T001K`/`T001L`/`T141` enterprise org & plant-status discovery

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    CompanyCode, Currency, FiscalPeriod, FxTable, PlantId, Unit, tcurx_scale_factor,
};

use crate::error::{SapBridgeError, SapBridgeResult};
use crate::hana::source::HanaRow;
use crate::serde_helpers::parse_sap_date_str;

// ============================================================================
// 1. Strict MANDT / RCLNT Client Isolation
// ============================================================================

/// Result of client-isolation filtering over rows extracted from a single SAP table.
#[derive(Debug, Clone, Default)]
pub struct MandtFilterOutcome {
    pub kept_rows: Vec<HanaRow>,
    pub filtered_out_count: usize,
    pub excluded_clients: BTreeSet<String>,
}

/// Checks whether a raw SAP row belongs to `target_mandt` (checking `MANDT` or `RCLNT`).
/// Client-independent tables (no `MANDT`/`RCLNT` column) return `true`.
pub fn row_matches_mandt(row: &HanaRow, target_mandt: &str) -> bool {
    let target = target_mandt.trim();
    if target.is_empty() {
        return true;
    }
    if let Some(val) = row
        .get("MANDT")
        .or_else(|| row.get("RCLNT"))
        .or_else(|| row.get("CLIENT"))
        .or_else(|| row.get("MANDANT"))
    {
        val.trim() == target
    } else {
        true
    }
}

/// Filters rows strictly to `target_mandt`, recording how many rows from other clients
/// (`000`, `200`, etc.) were rejected.
pub fn filter_mandt_rows(rows: Vec<HanaRow>, target_mandt: &str) -> MandtFilterOutcome {
    let target = target_mandt.trim();
    let mut outcome = MandtFilterOutcome::default();
    for row in rows {
        if let Some(val) = row
            .get("MANDT")
            .or_else(|| row.get("RCLNT"))
            .or_else(|| row.get("CLIENT"))
            .or_else(|| row.get("MANDANT"))
        {
            let trimmed = val.trim();
            if !target.is_empty() && trimmed != target {
                outcome.filtered_out_count += 1;
                if !trimmed.is_empty() {
                    outcome.excluded_clients.insert(trimmed.to_string());
                }
                continue;
            }
        }
        outcome.kept_rows.push(row);
    }
    outcome
}

// ============================================================================
// 2. SAP ALPHA Normalization (Raw Key + Display Key Preservation)
// ============================================================================

/// Dual-form SAP key preserving both the exact raw HANA key (e.g. `000000000000100042` or
/// `0000113100`) and its normalized ALPHA display key (`100042` / `113100`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SapAlphaKey {
    pub raw_key: String,
    pub display_key: String,
}

impl SapAlphaKey {
    pub fn from_raw(raw: &str) -> Self {
        let trimmed = raw.trim().to_string();
        let display = strip_alpha_zeros(&trimmed);
        Self {
            raw_key: trimmed,
            display_key: display,
        }
    }
}

/// Applies SAP `CONVERSION_EXIT_ALPHA_OUTPUT`: strips leading zeros from purely numeric keys
/// (preserving `"0"` for all-zero inputs) while leaving alphanumeric keys (e.g. `BK-HSG-400`) intact.
pub fn strip_alpha_zeros(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let stripped = trimmed.trim_start_matches('0');
        if stripped.is_empty() {
            "0".to_string()
        } else {
            stripped.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

/// Applies SAP `CONVERSION_EXIT_ALPHA_INPUT`: left-pads purely numeric keys with leading zeros to
/// `width` characters (e.g. `"100042"` → `"000000000000100042"` for `MATNR` 18 chars).
pub fn pad_alpha_zeros(raw: &str, width: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() >= width {
        return trimmed.to_string();
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        format!("{trimmed:0>width$}")
    } else {
        trimmed.to_string()
    }
}

// ============================================================================
// 3. SAP Decimal & Date Parsing Helpers
// ============================================================================

/// Parses a SAP decimal string supporting trailing minus signs (`"125.00-"`) and blank defaults.
pub fn parse_sap_decimal(raw: &str) -> SapBridgeResult<Decimal> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(Decimal::ZERO);
    }
    if let Some(stripped) = t.strip_suffix('-') {
        let inner = stripped.trim();
        let parsed = Decimal::from_str(inner)
            .map_err(|e| SapBridgeError::Validation(format!("invalid SAP decimal '{t}': {e}")))?;
        return Ok(-parsed);
    }
    Decimal::from_str(t)
        .map_err(|e| SapBridgeError::Validation(format!("invalid SAP decimal '{t}': {e}")))
}

/// Parses an optional SAP date (`""`, `"00000000"`, `"0000-00-00"` → `None`).
pub fn parse_sap_opt_date(raw: &str) -> SapBridgeResult<Option<NaiveDate>> {
    let t = raw.trim();
    if t.is_empty() || t == "00000000" || t == "0000-00-00" {
        return Ok(None);
    }
    parse_sap_date_str(t)
        .map(Some)
        .map_err(SapBridgeError::Validation)
}

// ============================================================================
// 4. TCURX Non-2dp Currency Scaling
// ============================================================================

/// Result of applying SAP `TCURX` scaling to a raw HANA `CURR` amount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScaledAmount {
    #[serde(with = "rust_decimal::serde::str")]
    pub raw_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scaled_amount: Decimal,
    pub currency: Currency,
    pub currdec: u8,
    #[serde(with = "rust_decimal::serde::str")]
    pub scale_factor: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scaling_note: Option<String>,
}

/// Loaded SAP `TCURX` table mapping non-2dp currency codes (`JPY -> 0`, `KWD -> 3`, etc.)
/// to exact `CURRDEC` decimal places.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TcurxTable {
    decimals_by_currency: BTreeMap<String, u8>,
}

impl TcurxTable {
    pub fn from_rows(rows: &[HanaRow]) -> Self {
        let mut map = BTreeMap::new();
        for r in rows {
            let key = r
                .get("CURRKEY")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if key.len() != 3 {
                continue;
            }
            if let Some(dec_str) = r.get("CURRDEC")
                && let Ok(currdec) = dec_str.trim().parse::<u8>()
            {
                map.insert(key, currdec);
            }
        }
        Self {
            decimals_by_currency: map,
        }
    }

    pub fn insert(&mut self, currency: &str, currdec: u8) {
        self.decimals_by_currency
            .insert(currency.trim().to_ascii_uppercase(), currdec);
    }

    /// Returns `TCURX.CURRDEC` when explicitly registered, else falls back to ISO-4217
    /// [`Currency::minor_units`] (0 for JPY/KRW, 3 for KWD/BHD, 2 default).
    pub fn currdec(&self, currency: Currency) -> u8 {
        if let Some(&d) = self.decimals_by_currency.get(currency.as_str()) {
            d
        } else {
            currency.minor_units() as u8
        }
    }

    /// Returns the exact SAP `TCURX` multiplier (`10^(2 - CURRDEC)`) for `currency`.
    pub fn scale_factor(&self, currency: Currency) -> Decimal {
        tcurx_scale_factor(self.currdec(currency))
    }

    /// Scales a raw HANA `CURR` decimal amount by `TCURX` into exact real-world currency units.
    ///
    /// Example: raw HANA `1250.00` in `JPY` (`CURRDEC = 0`) × `100` = **`125000 JPY`**.
    pub fn scale_amount(&self, raw_amount: Decimal, currency: Currency) -> SapBridgeResult<ScaledAmount> {
        let currdec = self.currdec(currency);
        let factor = tcurx_scale_factor(currdec);
        let scaled = raw_amount
            .checked_mul(factor)
            .ok_or_else(|| {
                SapBridgeError::Validation(format!(
                    "TCURX scaling overflow for {raw_amount} {currency} (factor {factor})"
                ))
            })?
            .round_dp(u32::from(currdec))
            .normalize();
        let scaling_note = if currdec != 2 {
            Some(format!(
                "RAW {raw_amount} × TCURX({currency},{currdec})={factor} → {scaled} {currency}"
            ))
        } else {
            None
        };
        Ok(ScaledAmount {
            raw_amount,
            scaled_amount: scaled,
            currency,
            currdec,
            scale_factor: factor,
            scaling_note,
        })
    }

    /// Convenience helper parsing a raw SAP string cell and applying `TCURX` scaling.
    pub fn scale_str(&self, raw: &str, currency: Currency) -> SapBridgeResult<ScaledAmount> {
        let parsed = parse_sap_decimal(raw)?;
        self.scale_amount(parsed, currency)
    }

    pub fn entries(&self) -> &BTreeMap<String, u8> {
        &self.decimals_by_currency
    }
}

// ============================================================================
// 5. TCURR + TCURF Inverted GDATU & Indirect UKURS FX Resolver
// ============================================================================

/// Decodes SAP `TCURR`/`TCURF` inverted date `GDATU` (`99999999 - YYYYMMDD`).
///
/// Example: `"79739384"` → `99999999 - 79739384 = 20260615` → `2026-06-15`.
pub fn decode_sap_inverted_gdatu(raw: &str) -> SapBridgeResult<NaiveDate> {
    let trimmed = raw.trim();
    if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        // Inverted dates for years 1900..=2999 have 99999999 - YYYYMMDD in 70000000..=80999999.
        let n: u32 = trimmed
            .parse()
            .map_err(|e| SapBridgeError::Validation(format!("invalid GDATU '{trimmed}': {e}")))?;
        if (70_000_000..=89_999_999).contains(&n) {
            let decoded = 99_999_999_u32 - n;
            let date_str = format!("{decoded:08}");
            return parse_sap_date_str(&date_str).map_err(|e| {
                SapBridgeError::Validation(format!(
                    "decoded inverted GDATU '{trimmed}' -> '{date_str}' invalid: {e}"
                ))
            });
        }
    }
    parse_sap_date_str(trimmed).map_err(SapBridgeError::Validation)
}

/// Encodes a [`NaiveDate`] into SAP's 8-digit inverted `GDATU` representation (`99999999 - YYYYMMDD`).
pub fn encode_sap_inverted_gdatu(date: NaiveDate) -> String {
    let yyyymmdd: u32 = date
        .format("%Y%m%d")
        .to_string()
        .parse()
        .expect("valid YYYYMMDD digits");
    format!("{:08}", 99_999_999_u32 - yyyymmdd)
}

/// One resolved exchange rate entry from `TCURR` + `TCURF`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedFxRate {
    pub kurst: String,
    pub fcurr: Currency,
    pub tcurr: Currency,
    pub valid_from: NaiveDate,
    pub raw_gdatu: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub raw_ukurs: Decimal,
    pub is_indirect_quote: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub ffact: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tfact: Decimal,
    /// Forward conversion factor: `1 fcurr = rate_from_to * tcurr`.
    #[serde(with = "rust_decimal::serde::str")]
    pub rate_from_to: Decimal,
    /// Inverse conversion factor: `1 tcurr = inverse_rate_to_from * fcurr`.
    #[serde(with = "rust_decimal::serde::str")]
    pub inverse_rate_to_from: Decimal,
}

#[derive(Debug, Clone)]
struct TcurfFactor {
    valid_from: NaiveDate,
    ffact: Decimal,
    tfact: Decimal,
}

/// Parses `TCURR` and `TCURF` rows into both structured [`ResolvedFxRate`] records and a ready-to-use
/// [`FxTable`] (populated with rates matching `target_kurst`, typically `"M"`).
pub fn resolve_tcurr_and_tcurf(
    tcurr_rows: &[HanaRow],
    tcurf_rows: &[HanaRow],
    target_kurst: &str,
) -> SapBridgeResult<(Vec<ResolvedFxRate>, FxTable)> {
    // Index TCURF by (KURST, FCURR, TCURR) ordered ascending by valid_from.
    let mut factors: BTreeMap<(String, Currency, Currency), Vec<TcurfFactor>> = BTreeMap::new();
    for r in tcurf_rows {
        let kurst = r
            .get("KURST")
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_else(|| "M".to_string());
        let Ok(fcurr) = Currency::new(r.get("FCURR").map(String::as_str).unwrap_or("")) else {
            continue;
        };
        let Ok(tcurr) = Currency::new(r.get("TCURR").map(String::as_str).unwrap_or("")) else {
            continue;
        };
        let valid_from = match r.get("GDATU") {
            Some(g) if !g.trim().is_empty() => decode_sap_inverted_gdatu(g)?,
            _ => NaiveDate::from_ymd_opt(1900, 1, 1).expect("valid date"),
        };
        let ffact = parse_sap_decimal(r.get("FFACT").map(String::as_str).unwrap_or("1"))?;
        let tfact = parse_sap_decimal(r.get("TFACT").map(String::as_str).unwrap_or("1"))?;
        let ffact = if ffact > Decimal::ZERO { ffact } else { Decimal::ONE };
        let tfact = if tfact > Decimal::ZERO { tfact } else { Decimal::ONE };
        factors
            .entry((kurst, fcurr, tcurr))
            .or_default()
            .push(TcurfFactor {
                valid_from,
                ffact,
                tfact,
            });
    }
    for list in factors.values_mut() {
        list.sort_by_key(|f| f.valid_from);
    }

    let lookup_factors = |kurst: &str, fcurr: Currency, tcurr: Currency, on: NaiveDate| -> (Decimal, Decimal) {
        if let Some(list) = factors.get(&(kurst.to_string(), fcurr, tcurr))
            && let Some(found) = list.iter().rev().find(|f| f.valid_from <= on)
        {
            return (found.ffact, found.tfact);
        }
        // Fallback: reverse pair stored in TCURF (swap ffact/tfact)
        if let Some(list) = factors.get(&(kurst.to_string(), tcurr, fcurr))
            && let Some(found) = list.iter().rev().find(|f| f.valid_from <= on)
        {
            return (found.tfact, found.ffact);
        }
        (Decimal::ONE, Decimal::ONE)
    };

    let mut resolved = Vec::new();
    let mut fx_table = FxTable::new();
    let wanted_kurst = target_kurst.trim().to_ascii_uppercase();

    for r in tcurr_rows {
        let kurst = r
            .get("KURST")
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_else(|| "M".to_string());
        let Ok(fcurr) = Currency::new(r.get("FCURR").map(String::as_str).unwrap_or("")) else {
            continue;
        };
        let Ok(tcurr) = Currency::new(r.get("TCURR").map(String::as_str).unwrap_or("")) else {
            continue;
        };
        let raw_gdatu = r.get("GDATU").cloned().unwrap_or_default();
        let valid_from = decode_sap_inverted_gdatu(&raw_gdatu)?;
        let raw_ukurs = parse_sap_decimal(r.get("UKURS").map(String::as_str).unwrap_or("0"))?;
        if raw_ukurs.is_zero() {
            continue;
        }

        let (ffact, tfact) = lookup_factors(&kurst, fcurr, tcurr, valid_from);
        let is_indirect = raw_ukurs < Decimal::ZERO;
        let abs_ukurs = raw_ukurs.abs();

        let (rate_from_to, inverse_rate_to_from) = if is_indirect {
            // Indirect quote: TFACT units of TCURR = |UKURS| * FFACT units of FCURR
            // => 1 TCURR = (|UKURS| * FFACT / TFACT) FCURR
            // => 1 FCURR = TFACT / (|UKURS| * FFACT) TCURR
            let exact_inv = (abs_ukurs * ffact / tfact).normalize();
            let fwd = (Decimal::ONE / exact_inv).round_dp(12).normalize();
            (fwd, exact_inv)
        } else {
            // Direct quote: FFACT units of FCURR = UKURS * TFACT units of TCURR
            // => 1 FCURR = (UKURS * TFACT / FFACT) TCURR
            let exact_fwd = (abs_ukurs * tfact / ffact).normalize();
            let inv = (Decimal::ONE / exact_fwd).round_dp(12).normalize();
            (exact_fwd, inv)
        };

        if wanted_kurst.is_empty() || kurst == wanted_kurst {
            let src = format!("SAP-TCURR:{kurst}:{raw_gdatu}");
            if is_indirect {
                // Insert exact unrounded rational (TCURR -> FCURR) so FxTable::rate(TCURR, FCURR)
                // is exact (e.g. 154.25) and FxTable::rate(FCURR, TCURR) computes 1/154.25 = 0.006482982172.
                fx_table.add_rate(tcurr, fcurr, inverse_rate_to_from, valid_from, src)?;
            } else {
                fx_table.add_rate(fcurr, tcurr, rate_from_to, valid_from, src)?;
            }
        }

        resolved.push(ResolvedFxRate {
            kurst,
            fcurr,
            tcurr,
            valid_from,
            raw_gdatu,
            raw_ukurs,
            is_indirect_quote: is_indirect,
            ffact,
            tfact,
            rate_from_to,
            inverse_rate_to_from,
        });
    }

    Ok((resolved, fx_table))
}

// ============================================================================
// 6. T006/T006A UoM Map + MARM Alt UoM + EKPO.PEINH Price Unit Normalization
// ============================================================================

/// SAP `MARM` alternate unit of measure conversion (`1 alt_uom = factor_to_base * base_uom`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarmConversion {
    pub matnr: String,
    pub alt_uom_sap: String,
    pub alt_unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub umrez: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub umren: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub factor_to_base: Decimal,
}

/// SAP UoM resolver backed by `T006` / `T006A` + standard ISO/SAP mappings (`ST`/`PC`/`EA`, `KG`, `MM`, `M`, `L`, `HR`/`H`).
#[derive(Debug, Clone, Default)]
pub struct SapUomResolver {
    sap_to_iso: BTreeMap<String, String>,
    commercial_to_sap: BTreeMap<String, String>,
}

impl SapUomResolver {
    pub fn from_rows(t006_rows: &[HanaRow], t006a_rows: &[HanaRow]) -> Self {
        let mut sap_to_iso = BTreeMap::new();
        let mut commercial_to_sap = BTreeMap::new();
        for r in t006_rows {
            let msehi = r
                .get("MSEHI")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let iso = r
                .get("ISOCODE")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if !msehi.is_empty() && !iso.is_empty() {
                sap_to_iso.insert(msehi, iso);
            }
        }
        for r in t006a_rows {
            let spras = r
                .get("SPRAS")
                .or_else(|| r.get("LANGU"))
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let msehi = r
                .get("MSEHI")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let mseh3 = r
                .get("MSEH3")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if !msehi.is_empty() && !mseh3.is_empty() {
                let is_en = spras.is_empty() || spras == "E" || spras == "EN";
                if is_en || !commercial_to_sap.contains_key(&mseh3) {
                    commercial_to_sap.insert(mseh3, msehi);
                }
            }
        }
        Self {
            sap_to_iso,
            commercial_to_sap,
        }
    }

    /// Maps an SAP UoM code (`ST`, `PC`, `EA`, `KG`, `MM`, `M`, `L`, `HR`, `H`, `MIN`, `BOX`, `ROL`,
    /// or `T006`/`T006A` ISO code) into a canonical [`Unit`].
    pub fn resolve(&self, raw: &str) -> Unit {
        let upper = raw.trim().to_ascii_uppercase();
        if upper.is_empty() {
            return Unit::Ea;
        }
        if let Some(u) = Self::map_code(&upper) {
            return u;
        }
        if let Some(sap_internal) = self.commercial_to_sap.get(&upper) {
            if let Some(u) = Self::map_code(sap_internal) {
                return u;
            }
            if let Some(iso) = self.sap_to_iso.get(sap_internal)
                && let Some(u) = Self::map_code(iso)
            {
                return u;
            }
        }
        if let Some(iso) = self.sap_to_iso.get(&upper)
            && let Some(u) = Self::map_code(iso)
        {
            return u;
        }
        Unit::parse(&upper).unwrap_or(Unit::Ea)
    }

    fn map_code(code: &str) -> Option<Unit> {
        match code {
            "ST" | "PC" | "PCS" | "PCE" | "EA" | "H87" | "C62" | "STK" => Some(Unit::Ea),
            "PR" | "PAIR" | "PAA" => Some(Unit::Pair),
            "SET" | "KIT" => Some(Unit::Set),
            "BOX" | "BX" | "PK" | "PAK" | "CS" | "CT" => Some(Unit::Pack),
            "ROL" | "RO" | "RL" => Some(Unit::Roll),
            "KG" | "KGM" => Some(Unit::Kg),
            "G" | "GRM" => Some(Unit::G),
            "LB" | "LBR" => Some(Unit::Lb),
            "MM" | "MMT" => Some(Unit::Mm),
            "CM" | "CMT" => Some(Unit::Cm),
            "M" | "MTR" => Some(Unit::M),
            "IN" | "INH" => Some(Unit::In),
            "FT" | "FOT" => Some(Unit::Ft),
            "L" | "LTR" => Some(Unit::L),
            "ML" | "MLT" => Some(Unit::Ml),
            "M3" | "MTQ" => Some(Unit::M3),
            "H" | "HR" | "HRS" | "HUR" | "STD" => Some(Unit::Hr),
            "MIN" => Some(Unit::Min),
            "S" | "SEC" => Some(Unit::Sec),
            "D" | "DAY" | "TAG" => Some(Unit::Day),
            _ => None,
        }
    }

    /// Parses `MARM` alternate UoM rows into typed conversion records.
    pub fn parse_marm(&self, rows: &[HanaRow]) -> SapBridgeResult<Vec<MarmConversion>> {
        let mut out = Vec::new();
        for r in rows {
            let matnr = strip_alpha_zeros(r.get("MATNR").map(String::as_str).unwrap_or(""));
            let alt_uom_sap = r
                .get("MEINH")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if matnr.is_empty() || alt_uom_sap.is_empty() {
                continue;
            }
            let umrez = parse_sap_decimal(r.get("UMREZ").map(String::as_str).unwrap_or("1"))?;
            let umren = parse_sap_decimal(r.get("UMREN").map(String::as_str).unwrap_or("1"))?;
            if umrez <= Decimal::ZERO || umren <= Decimal::ZERO {
                continue;
            }
            let factor = (umrez / umren).round_dp(6).normalize();
            out.push(MarmConversion {
                matnr,
                alt_unit: self.resolve(&alt_uom_sap),
                alt_uom_sap,
                umrez,
                umren,
                factor_to_base: factor,
            });
        }
        Ok(out)
    }
}

/// Normalizes an SAP price (`EKPO.NETPR` or `MBEW.STPRS`) by its Price Unit (`PEINH`), preserving
/// up to 6 decimal places (e.g. `$125.00 / 1000 EA = $0.125/EA`).
pub fn normalize_price_per_unit(price_scaled: Decimal, peinh: Decimal) -> SapBridgeResult<Decimal> {
    let divisor = if peinh > Decimal::ZERO {
        peinh
    } else {
        Decimal::ONE
    };
    price_scaled
        .checked_div(divisor)
        .map(|d| d.round_dp(6).normalize())
        .ok_or_else(|| {
            SapBridgeError::Validation(format!(
                "PEINH price normalization overflow: {price_scaled} / {divisor}"
            ))
        })
}

// ============================================================================
// 7. T000 / T001 / T001W / T001K / T001L / T141 / T141T / TVKO / T009 / T009B /
//    T001B / T007A / FINSC_LEDGER / T093 Enterprise Org & Fiscal Topology
// ============================================================================

/// Returns `true` for English SAP language codes (`"E"`, `"EN"`, or blank default).
pub fn is_preferred_sap_language(spras: &str) -> bool {
    let up = spras.trim().to_ascii_uppercase();
    up.is_empty() || up == "E" || up == "EN"
}

/// SAP `T000` client header metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapClientInfo {
    pub mandt: String,
    pub client_name: String,
    pub city: String,
    pub currency: Currency,
    pub category: String,
}

/// SAP `FINSC_LEDGER` Universal Journal ledger definition (`0L` leading, `2L` parallel, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapLedgerInfo {
    pub rldnr: String,
    pub is_leading: bool,
    pub name: String,
    pub curtp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
}

/// SAP `TVKO` Sales Organization -> Company Code mapping (`VKORG != BUKRS` safe!).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapSalesOrgInfo {
    pub vkorg: String,
    pub bukrs: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
    #[serde(default)]
    pub name: String,
}

/// One SAP `T009B` calendar-month -> fiscal-period mapping rule (e.g. `V3` Apr–Mar).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapFyvPeriodRule {
    pub calendar_month: u8,
    pub calendar_day: u8,
    pub fiscal_period: u8,
    pub year_shift: i32,
}

/// SAP `T009` + `T009B` Fiscal Year Variant definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapFyvDefinition {
    pub periv: String,
    pub is_calendar_year: bool,
    pub regular_periods: u8,
    pub special_periods: u8,
    pub description: String,
    #[serde(default)]
    pub period_rules: Vec<SapFyvPeriodRule>,
}

/// SAP `T001B` OB52 Permitted Posting Period window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapOb52PeriodRule {
    pub variant_or_bukrs: String,
    pub account_type_mkoar: String,
    pub from_account: String,
    pub to_account: String,
    pub from_year_1: i32,
    pub from_period_1: u8,
    pub to_year_1: i32,
    pub to_period_1: u8,
    pub from_year_2: i32,
    pub from_period_2: u8,
    pub to_year_2: i32,
    pub to_period_2: u8,
}

impl SapOb52PeriodRule {
    /// Checks whether `(year, period)` falls within interval 1 or interval 2 of this OB52 rule.
    pub fn permits(&self, year: i32, period: u8) -> bool {
        let target = (year, period);
        let in_1 = self.from_year_1 > 0
            && target >= (self.from_year_1, self.from_period_1)
            && target <= (self.to_year_1, self.to_period_1);
        let in_2 = self.from_year_2 > 0
            && target >= (self.from_year_2, self.from_period_2)
            && target <= (self.to_year_2, self.to_period_2);
        in_1 || in_2
    }
}

/// SAP `T007A` / `T007S` VAT & sales/use tax code metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapTaxCodeRule {
    pub kalsm: String,
    pub mwskz: String,
    pub mwart: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub rate_pct: Option<Decimal>,
    pub description: String,
}

/// SAP `T093` Fixed Asset Depreciation Area -> Ledger mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapAssetAreaMapping {
    pub chart_or_bukrs: String,
    pub afabe: String,
    pub ledger: String,
    pub area_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapCompanyInfo {
    pub company_code: CompanyCode,
    pub legal_name: String,
    pub city: String,
    pub country_iso2: String,
    pub currency: Currency,
    pub chart_of_accounts: String,
    pub fiscal_year_variant: String,
    #[serde(default)]
    pub posting_period_variant: String,
    #[serde(default)]
    pub credit_control_area: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapPlantInfo {
    pub plant_id: PlantId,
    pub company_code: CompanyCode,
    pub valuation_area: String,
    pub name: String,
    pub city: String,
    pub country_iso2: String,
    #[serde(default)]
    pub factory_calendar: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapStorageLocationInfo {
    pub plant_id: PlantId,
    pub sloc: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapMaterialStatusRule {
    pub mmsta: String,
    pub description: String,
    pub blocks_procurement: bool,
    pub blocks_production: bool,
    pub blocks_bom: bool,
}

fn default_currency_usd() -> Currency {
    Currency::USD
}

/// Authoritative enterprise topology resolved directly from SAP `T000`/`T001`/`T001W`/`T001K`/
/// `T001L`/`T141`/`T141T`/`TVKO`/`T009`/`T009B`/`T001B`/`T007A`/`FINSC_LEDGER`/`T093`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapOrgTopology {
    pub companies: BTreeMap<CompanyCode, SapCompanyInfo>,
    pub plants: BTreeMap<PlantId, SapPlantInfo>,
    pub valuation_area_to_company: BTreeMap<String, CompanyCode>,
    pub storage_locations: BTreeMap<String, SapStorageLocationInfo>,
    pub material_statuses: BTreeMap<String, SapMaterialStatusRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_info: Option<SapClientInfo>,
    #[serde(default)]
    pub ledgers: Vec<SapLedgerInfo>,
    #[serde(default = "default_currency_usd")]
    pub group_currency: Currency,
    #[serde(default)]
    pub sales_org_to_company: BTreeMap<String, CompanyCode>,
    #[serde(default)]
    pub sales_orgs: BTreeMap<String, SapSalesOrgInfo>,
    #[serde(default)]
    pub fyv_definitions: BTreeMap<String, SapFyvDefinition>,
    #[serde(default)]
    pub ob52_periods: Vec<SapOb52PeriodRule>,
    #[serde(default)]
    pub tax_codes: Vec<SapTaxCodeRule>,
    #[serde(default)]
    pub asset_area_ledgers: BTreeMap<String, SapAssetAreaMapping>,
}

impl Default for SapOrgTopology {
    fn default() -> Self {
        Self {
            companies: BTreeMap::new(),
            plants: BTreeMap::new(),
            valuation_area_to_company: BTreeMap::new(),
            storage_locations: BTreeMap::new(),
            material_statuses: BTreeMap::new(),
            client_info: None,
            ledgers: Vec::new(),
            group_currency: Currency::USD,
            sales_org_to_company: BTreeMap::new(),
            sales_orgs: BTreeMap::new(),
            fyv_definitions: BTreeMap::new(),
            ob52_periods: Vec::new(),
            tax_codes: Vec::new(),
            asset_area_ledgers: BTreeMap::new(),
        }
    }
}

impl SapOrgTopology {
    pub fn from_tables(
        t001: &[HanaRow],
        t001k: &[HanaRow],
        t001w: &[HanaRow],
        t001l: &[HanaRow],
        t141: &[HanaRow],
    ) -> SapBridgeResult<Self> {
        let mut topo = Self::default();

        for r in t001 {
            let bukrs = r.get("BUKRS").map(|s| s.trim()).unwrap_or("");
            if bukrs.is_empty() {
                continue;
            }
            let waers = Currency::new(r.get("WAERS").map(String::as_str).unwrap_or("USD"))
                .unwrap_or(Currency::USD);
            let co = CompanyCode::new(bukrs);
            topo.companies.insert(
                co.clone(),
                SapCompanyInfo {
                    company_code: co,
                    legal_name: r
                        .get("BUTXT")
                        .cloned()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("SAP Company {bukrs}")),
                    city: r.get("ORT01").cloned().unwrap_or_default(),
                    country_iso2: r.get("LAND1").cloned().unwrap_or_default(),
                    currency: waers,
                    chart_of_accounts: r.get("KTOPL").cloned().unwrap_or_default(),
                    fiscal_year_variant: r
                        .get("PERIV")
                        .cloned()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "K4".to_string()),
                    posting_period_variant: r
                        .get("OPVAR")
                        .cloned()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| bukrs.to_string()),
                    credit_control_area: r.get("KKBER").cloned().unwrap_or_default(),
                },
            );
        }

        for r in t001k {
            let bwkey = r.get("BWKEY").map(|s| s.trim()).unwrap_or("");
            let bukrs = r.get("BUKRS").map(|s| s.trim()).unwrap_or("");
            if !bwkey.is_empty() && !bukrs.is_empty() {
                topo.valuation_area_to_company
                    .insert(bwkey.to_string(), CompanyCode::new(bukrs));
            }
        }

        for r in t001w {
            let werks = r.get("WERKS").map(|s| s.trim()).unwrap_or("");
            if werks.is_empty() {
                continue;
            }
            let bwkey = r
                .get("BWKEY")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(werks);
            let company_code = topo
                .valuation_area_to_company
                .get(bwkey)
                .cloned()
                .or_else(|| {
                    r.get("BUKRS")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .map(CompanyCode::new)
                })
                .or_else(|| topo.companies.keys().next().cloned())
                .unwrap_or_else(|| CompanyCode::new("1000"));
            let plant_id = PlantId::new(werks);
            topo.plants.insert(
                plant_id.clone(),
                SapPlantInfo {
                    plant_id,
                    company_code,
                    valuation_area: bwkey.to_string(),
                    name: r
                        .get("NAME1")
                        .cloned()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("Plant {werks}")),
                    city: r.get("ORT01").cloned().unwrap_or_default(),
                    country_iso2: r.get("LAND1").cloned().unwrap_or_default(),
                    factory_calendar: r.get("FABKL").cloned().unwrap_or_default(),
                },
            );
        }

        for r in t001l {
            let werks = r.get("WERKS").map(|s| s.trim()).unwrap_or("");
            let lgort = r.get("LGORT").map(|s| s.trim()).unwrap_or("");
            if werks.is_empty() || lgort.is_empty() {
                continue;
            }
            let plant_id = PlantId::new(werks);
            topo.storage_locations.insert(
                format!("{werks}/{lgort}"),
                SapStorageLocationInfo {
                    plant_id,
                    sloc: lgort.to_string(),
                    description: r.get("LGOBE").cloned().unwrap_or_default(),
                },
            );
        }

        for r in t141 {
            let mmsta = r.get("MMSTA").map(|s| s.trim()).unwrap_or("");
            if mmsta.is_empty() {
                continue;
            }
            let is_block = |col: &str| {
                r.get(col)
                    .map(|v| matches!(v.trim().to_ascii_uppercase().as_str(), "B" | "E" | "X" | "1"))
                    .unwrap_or(false)
            };
            topo.material_statuses.insert(
                mmsta.to_string(),
                SapMaterialStatusRule {
                    mmsta: mmsta.to_string(),
                    description: r
                        .get("MTSTB")
                        .cloned()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("SAP Material Status {mmsta}")),
                    blocks_procurement: is_block("DEINB") || mmsta == "04",
                    blocks_production: is_block("DFERT") || mmsta == "04" || mmsta == "02",
                    blocks_bom: is_block("DSTLK") || mmsta == "04",
                },
            );
        }

        Ok(topo)
    }

    /// Enriches `T000` client info and updates default group currency from `T000.MWAER`.
    pub fn enrich_t000(&mut self, t000: &[HanaRow], target_mandt: &str) {
        let target = target_mandt.trim();
        let chosen = t000
            .iter()
            .find(|r| r.get("MANDT").map(|s| s.trim()) == Some(target))
            .or_else(|| t000.first());
        if let Some(r) = chosen {
            let mandt = r
                .get("MANDT")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| target.to_string());
            let ccy = Currency::new(r.get("MWAER").map(String::as_str).unwrap_or("USD"))
                .unwrap_or(Currency::USD);
            self.group_currency = ccy;
            self.client_info = Some(SapClientInfo {
                mandt: mandt.clone(),
                client_name: r
                    .get("MTEXT")
                    .cloned()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("SAP Client {mandt}")),
                city: r.get("ORT01").cloned().unwrap_or_default(),
                currency: ccy,
                category: r.get("CCCATEGORY").cloned().unwrap_or_default(),
            });
        }
    }

    /// Enriches `FINSC_LEDGER` leading/parallel ledger metadata.
    pub fn enrich_finsc_ledger(&mut self, rows: &[HanaRow]) {
        for r in rows {
            let rldnr = r.get("RLDNR").map(|s| s.trim()).unwrap_or("");
            if rldnr.is_empty() {
                continue;
            }
            let is_leading = r
                .get("XLEADING")
                .map(|s| s.trim().eq_ignore_ascii_case("X"))
                .unwrap_or(rldnr == "0L");
            let name = r
                .get("NAME")
                .or_else(|| r.get("LTEXT"))
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Ledger {rldnr}"));
            let curtp = r
                .get("CURTP")
                .or_else(|| r.get("CURTPK"))
                .cloned()
                .unwrap_or_else(|| "30".to_string());
            let currency = r
                .get("WAERS")
                .or_else(|| r.get("RKCUR"))
                .and_then(|s| Currency::new(s).ok());
            if is_leading && let Some(c) = currency {
                self.group_currency = c;
            }
            self.ledgers.push(SapLedgerInfo {
                rldnr: rldnr.to_string(),
                is_leading,
                name,
                curtp,
                currency,
            });
        }
    }

    /// Enriches `TVKO` Sales Organization -> Company Code mapping (`VKORG -> BUKRS`).
    pub fn enrich_tvko(&mut self, rows: &[HanaRow]) {
        for r in rows {
            let vkorg = r.get("VKORG").map(|s| s.trim()).unwrap_or("");
            let bukrs = r.get("BUKRS").map(|s| s.trim()).unwrap_or("");
            if vkorg.is_empty() || bukrs.is_empty() {
                continue;
            }
            let co = CompanyCode::new(bukrs);
            let currency = r.get("WAERS").and_then(|s| Currency::new(s).ok());
            let name = r
                .get("VTEXT")
                .or_else(|| r.get("TXNAM_ADR"))
                .cloned()
                .unwrap_or_default();
            self.sales_org_to_company.insert(vkorg.to_string(), co.clone());
            self.sales_orgs.insert(
                vkorg.to_string(),
                SapSalesOrgInfo {
                    vkorg: vkorg.to_string(),
                    bukrs: co,
                    currency,
                    name,
                },
            );
        }
    }

    /// Enriches `T141T` language-aware material status descriptions onto `T141` rules.
    pub fn enrich_t141t(&mut self, rows: &[HanaRow]) {
        let mut preferred_applied: BTreeSet<String> = BTreeSet::new();
        for r in rows {
            let mmsta = r.get("MMSTA").map(|s| s.trim()).unwrap_or("");
            let txt = r.get("MTSTB").map(|s| s.trim()).unwrap_or("");
            if mmsta.is_empty() || txt.is_empty() {
                continue;
            }
            let spras = r.get("SPRAS").map(String::as_str).unwrap_or("");
            let preferred = is_preferred_sap_language(spras);
            if preferred || !preferred_applied.contains(mmsta) {
                if preferred {
                    preferred_applied.insert(mmsta.to_string());
                }
                self.material_statuses
                    .entry(mmsta.to_string())
                    .and_modify(|rule| rule.description = txt.to_string())
                    .or_insert_with(|| SapMaterialStatusRule {
                        mmsta: mmsta.to_string(),
                        description: txt.to_string(),
                        blocks_procurement: mmsta == "04",
                        blocks_production: mmsta == "04" || mmsta == "02",
                        blocks_bom: mmsta == "04",
                    });
            }
        }
    }

    /// Enriches `T009` + `T009B` Fiscal Year Variants (supporting non-calendar variants like `V3` Apr–Mar).
    pub fn enrich_t009(&mut self, t009: &[HanaRow], t009b: &[HanaRow]) {
        let mut rules_by_periv: BTreeMap<String, Vec<SapFyvPeriodRule>> = BTreeMap::new();
        for r in t009b {
            let periv = r
                .get("PERIV")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if periv.is_empty() {
                continue;
            }
            let bumon = r
                .get("BUMON")
                .and_then(|s| s.trim().parse::<u8>().ok())
                .unwrap_or(0);
            let butag = r
                .get("BUTAG")
                .and_then(|s| s.trim().parse::<u8>().ok())
                .unwrap_or(31);
            let poper = r
                .get("POPER")
                .and_then(|s| s.trim().trim_start_matches('0').parse::<u8>().ok())
                .unwrap_or(0);
            let reljr = r
                .get("RELJR")
                .and_then(|s| parse_sap_decimal(s).ok())
                .and_then(|d| d.to_string().parse::<i32>().ok())
                .unwrap_or(0);
            if (1..=12).contains(&bumon) && (1..=16).contains(&poper) {
                rules_by_periv.entry(periv).or_default().push(SapFyvPeriodRule {
                    calendar_month: bumon,
                    calendar_day: butag,
                    fiscal_period: poper,
                    year_shift: reljr,
                });
            }
        }
        for list in rules_by_periv.values_mut() {
            list.sort_by_key(|r| (r.calendar_month, r.calendar_day));
        }

        for r in t009 {
            let periv = r
                .get("PERIV")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if periv.is_empty() {
                continue;
            }
            let xkale = r
                .get("XKALE")
                .map(|s| s.trim().eq_ignore_ascii_case("X"))
                .unwrap_or(false);
            let anzbp = r
                .get("ANZBP")
                .and_then(|s| s.trim().parse::<u8>().ok())
                .unwrap_or(12);
            let anzsp = r
                .get("ANZSP")
                .and_then(|s| s.trim().parse::<u8>().ok())
                .unwrap_or(4);
            let desc = r
                .get("LTEXT")
                .or_else(|| r.get("TEXT"))
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Fiscal Year Variant {periv}"));
            let period_rules = rules_by_periv.remove(&periv).unwrap_or_default();
            self.fyv_definitions.insert(
                periv.clone(),
                SapFyvDefinition {
                    periv,
                    is_calendar_year: xkale,
                    regular_periods: anzbp,
                    special_periods: anzsp,
                    description: desc,
                    period_rules,
                },
            );
        }
        for (periv, period_rules) in rules_by_periv {
            self.fyv_definitions.insert(
                periv.clone(),
                SapFyvDefinition {
                    periv: periv.clone(),
                    is_calendar_year: false,
                    regular_periods: 12,
                    special_periods: 4,
                    description: format!("Fiscal Year Variant {periv}"),
                    period_rules,
                },
            );
        }
    }

    /// Enriches `T001B` OB52 open/closed posting periods.
    pub fn enrich_t001b(&mut self, rows: &[HanaRow]) {
        for r in rows {
            let bukrs = r
                .get("BUKRS")
                .or_else(|| r.get("OPVAR"))
                .map(|s| s.trim())
                .unwrap_or("");
            if bukrs.is_empty() {
                continue;
            }
            let parse_yr = |k: &str| {
                r.get(k)
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .unwrap_or(0)
            };
            let parse_pe = |k: &str| {
                r.get(k)
                    .and_then(|s| s.trim().trim_start_matches('0').parse::<u8>().ok())
                    .unwrap_or(0)
            };
            self.ob52_periods.push(SapOb52PeriodRule {
                variant_or_bukrs: bukrs.to_string(),
                account_type_mkoar: r
                    .get("MKOAR")
                    .cloned()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "+".to_string()),
                from_account: r.get("BKONT").cloned().unwrap_or_default(),
                to_account: r.get("VKONT").cloned().unwrap_or_default(),
                from_year_1: parse_yr("FRYE1"),
                from_period_1: parse_pe("FRPE1"),
                to_year_1: parse_yr("TOYE1"),
                to_period_1: parse_pe("TOPE1"),
                from_year_2: parse_yr("FRYE2"),
                from_period_2: parse_pe("FRPE2"),
                to_year_2: parse_yr("TOYE2"),
                to_period_2: parse_pe("TOPE2"),
            });
        }
    }

    /// Enriches `T007A` / `T007S` VAT & tax code definitions.
    pub fn enrich_t007a(&mut self, t007a: &[HanaRow], t007s: &[HanaRow]) {
        let mut texts: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut preferred_keys: BTreeSet<(String, String)> = BTreeSet::new();
        for r in t007s {
            let kalsm = r.get("KALSM").map(|s| s.trim().to_string()).unwrap_or_default();
            let mwskz = r.get("MWSKZ").map(|s| s.trim().to_string()).unwrap_or_default();
            let txt = r.get("TEXT1").map(|s| s.trim().to_string()).unwrap_or_default();
            let spras = r.get("SPRAS").map(String::as_str).unwrap_or("");
            if !mwskz.is_empty() && !txt.is_empty() {
                let key = (kalsm, mwskz);
                let pref = is_preferred_sap_language(spras);
                if pref || !preferred_keys.contains(&key) {
                    if pref {
                        preferred_keys.insert(key.clone());
                    }
                    texts.insert(key, txt);
                }
            }
        }
        for r in t007a {
            let kalsm = r.get("KALSM").map(|s| s.trim().to_string()).unwrap_or_default();
            let mwskz = r.get("MWSKZ").map(|s| s.trim().to_string()).unwrap_or_default();
            if mwskz.is_empty() {
                continue;
            }
            let mwart = r.get("MWART").map(|s| s.trim().to_string()).unwrap_or_default();
            let rate_pct = r
                .get("KBETR")
                .or_else(|| r.get("TAX_RATE"))
                .and_then(|s| parse_sap_decimal(s).ok());
            let description = r
                .get("TEXT1")
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| texts.get(&(kalsm.clone(), mwskz.clone())).cloned())
                .unwrap_or_else(|| format!("VAT Code {mwskz}"));
            self.tax_codes.push(SapTaxCodeRule {
                kalsm,
                mwskz,
                mwart,
                rate_pct,
                description,
            });
        }
    }

    /// Enriches `T093` Asset Accounting Depreciation Area -> Ledger mappings.
    pub fn enrich_t093(&mut self, rows: &[HanaRow]) {
        for r in rows {
            let chart = r
                .get("BUKRS")
                .or_else(|| r.get("AFAPL"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|| "*".to_string());
            let afabe = r.get("AFABE").map(|s| s.trim().to_string()).unwrap_or_default();
            if afabe.is_empty() {
                continue;
            }
            let ledger = r
                .get("LDGRP")
                .or_else(|| r.get("RLDNR"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| if afabe == "30" { "2L".to_string() } else { "0L".to_string() });
            let area_name = r
                .get("AREA_NAME")
                .or_else(|| r.get("AFABEZ"))
                .or_else(|| r.get("NAME"))
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Area {afabe} ({ledger})"));
            self.asset_area_ledgers.insert(
                format!("{chart}:{afabe}"),
                SapAssetAreaMapping {
                    chart_or_bukrs: chart,
                    afabe,
                    ledger,
                    area_name,
                },
            );
        }
    }

    /// Resolves `WERKS` plant to its owning `BUKRS` company code strictly via `T001W`/`T001K`.
    pub fn company_for_plant(&self, plant: &str) -> Option<CompanyCode> {
        let p = PlantId::new(plant.trim());
        self.plants
            .get(&p)
            .map(|info| info.company_code.clone())
            .or_else(|| self.valuation_area_to_company.get(plant.trim()).cloned())
    }

    /// Resolves billing/owning company code for an SD Sales Order using `VBAK.BUKRS_VF` first,
    /// then `TVKO(VKORG).BUKRS`, and only falling back to `VKORG` when `TVKO` is absent.
    pub fn company_for_sales_org(&self, vkorg: &str, vbak_bukrs_vf: Option<&str>) -> CompanyCode {
        if let Some(vf) = vbak_bukrs_vf.map(str::trim).filter(|s| !s.is_empty()) {
            return CompanyCode::new(vf);
        }
        let v = vkorg.trim();
        if let Some(co) = self.sales_org_to_company.get(v) {
            return co.clone();
        }
        CompanyCode::new(v)
    }

    /// Resolves functional currency for `BUKRS` strictly via `T001`.
    pub fn currency_for_company(&self, company: &CompanyCode) -> Currency {
        self.companies
            .get(company)
            .map(|c| c.currency)
            .unwrap_or(Currency::USD)
    }

    /// Derives the calendar start month (`1..=12`) for `bukrs` from its `T009`/`T009B` FYV
    /// (e.g. `4` for `V3` Apr–Mar, `1` for `K4` Jan–Dec).
    pub fn fiscal_year_start_month(&self, bukrs: &str) -> u8 {
        let periv = self
            .companies
            .get(&CompanyCode::new(bukrs))
            .map(|c| c.fiscal_year_variant.trim().to_ascii_uppercase())
            .unwrap_or_else(|| "K4".to_string());
        if let Some(def) = self.fyv_definitions.get(&periv) {
            if def.is_calendar_year {
                return 1;
            }
            if let Some(first) = def.period_rules.iter().find(|r| r.fiscal_period == 1) {
                return first.calendar_month;
            }
        }
        match periv.as_str() {
            "V3" => 4,
            "V6" => 7,
            "V9" => 10,
            _ => 1,
        }
    }

    /// Resolves the authoritative SAP [`FiscalPeriod`] for a posting in company `bukrs`:
    /// honors explicit `ACDOCA` `(GJAHR, POPER)` (including `000` carryforward & `013..016` special
    /// periods), else maps `posting_date` via `T009`/`T009B` rules (e.g. `V3` Apr–Mar).
    pub fn resolve_fiscal_period(
        &self,
        bukrs: &str,
        posting_date: NaiveDate,
        raw_gjahr: Option<i32>,
        raw_poper: Option<u8>,
    ) -> FiscalPeriod {
        if let (Some(yr), Some(pe)) = (raw_gjahr, raw_poper)
            && let Ok(fp) = FiscalPeriod::new_extended(yr, pe)
        {
            return fp;
        }
        let periv = self
            .companies
            .get(&CompanyCode::new(bukrs))
            .map(|c| c.fiscal_year_variant.trim().to_ascii_uppercase())
            .unwrap_or_else(|| "K4".to_string());
        if let Some(def) = self.fyv_definitions.get(&periv)
            && !def.is_calendar_year
            && !def.period_rules.is_empty()
        {
            let m = posting_date.month() as u8;
            let day = posting_date.day() as u8;
            let matched = def
                .period_rules
                .iter()
                .find(|r| r.calendar_month == m && day <= r.calendar_day)
                .or_else(|| def.period_rules.iter().find(|r| r.calendar_month == m));
            if let Some(rule) = matched {
                let fy = posting_date.year() + rule.year_shift;
                if let Ok(fp) = FiscalPeriod::new_extended(fy, rule.fiscal_period) {
                    return fp;
                }
            }
        }
        if periv == "V3" {
            let m = posting_date.month() as u8;
            let (fy, pe) = if m >= 4 {
                (posting_date.year() + 1, m - 3)
            } else {
                (posting_date.year(), m + 9)
            };
            return FiscalPeriod::new_extended(fy, pe).unwrap_or_else(|_| FiscalPeriod::from_date(posting_date));
        }
        FiscalPeriod::from_date(posting_date)
    }

    /// Evaluates OB52 (`T001B`) open/closed posting period rules for `(bukrs, account_type, year, period)`.
    /// Returns `None` when no `T001B` rules are loaded for this company.
    pub fn is_posting_period_open(
        &self,
        bukrs: &str,
        account_type_mkoar: &str,
        year: i32,
        period: u8,
    ) -> Option<bool> {
        let variant = self
            .companies
            .get(&CompanyCode::new(bukrs))
            .map(|c| c.posting_period_variant.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(bukrs);
        let matching: Vec<&SapOb52PeriodRule> = self
            .ob52_periods
            .iter()
            .filter(|r| r.variant_or_bukrs == variant || r.variant_or_bukrs == bukrs)
            .collect();
        if matching.is_empty() {
            return None;
        }
        // Check header '+' mask first if present, then specific account type ('S'/'D'/'K'/'A'/'M').
        let plus_ok = matching
            .iter()
            .filter(|r| r.account_type_mkoar == "+")
            .all(|r| r.permits(year, period));
        if !plus_ok {
            return Some(false);
        }
        let specific: Vec<&&SapOb52PeriodRule> = matching
            .iter()
            .filter(|r| r.account_type_mkoar.eq_ignore_ascii_case(account_type_mkoar))
            .collect();
        if specific.is_empty() {
            return Some(plus_ok);
        }
        Some(specific.iter().any(|r| r.permits(year, period)))
    }

    /// Resolves `(ledger, default_label)` for an asset depreciation area `(bukrs, afabe)` using
    /// `T093` when present, falling back to `AFABE == "30" => ("2L", ...)` else `("0L", ...)` for BKQ.
    pub fn ledger_for_asset_area(&self, bukrs: &str, afabe: &str) -> (String, String) {
        if let Some(m) = self
            .asset_area_ledgers
            .get(&format!("{bukrs}:{afabe}"))
            .or_else(|| self.asset_area_ledgers.get(&format!("*:{afabe}")))
        {
            return (m.ledger.clone(), m.area_name.clone());
        }
        if afabe == "30" {
            ("2L".to_string(), "Tax / HGB Accelerated DB".to_string())
        } else {
            ("0L".to_string(), "IFRS Straight-Line".to_string())
        }
    }
}
