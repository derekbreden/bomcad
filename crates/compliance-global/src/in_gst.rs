//! India NIC GST e-Invoice v1.1 statutory compliance pack (`jurisdiction_code = "IN"`),
//! real 15-character GSTIN mod-36 validator, automatic intra-state (`CGST+SGST`) vs. inter-state
//! (`IGST`) vs. export (`EXPWOP`) calculation, official NIC v1.1 JSON Schema validation via
//! `jsonschema`, real `SHA-256` IRN calculation, and [`MockNicIrpTransport`] OpenSSL RSA-2048
//! RS256 JWT signing & verification (`SignedInvoice` + `SignedQRCode`).

use std::collections::BTreeMap;
use std::fmt::Write as FmtWrite;
use std::str::FromStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use bomcad_erp_core::{
    ComplianceArtifact, CompliancePack, EInvoiceTransport, ErpError, ErpResult, InvoiceKind,
    TaxBreakdownLine, TaxCalculationResult, TaxInvoice, Unit, ValidationReport,
};
use chrono::{Datelike, FixedOffset, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::util::{
    DigestAlgorithm, RsaX509Credentials, checked_add_assign_opt, checked_div_dec, checked_mul_dec,
    checked_sub_dec, checked_sum_dec, round_tax, schemas_dir, verify_with_pubkey_pem,
};

pub const NIC_EINVOICE_VERSION: &str = "1.1";
pub const DEFAULT_HSN_CODE: &str = "85371000";
pub const EXPORT_BUYER_GSTIN: &str = "URP";
pub const EXPORT_STATE_CODE: &str = "96";

const GSTIN_CHARSET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

// ============================================================================
// Official Indian GST State / UT Codes Table
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InState {
    pub code: &'static str,
    pub abbrev: &'static str,
    pub name: &'static str,
}

pub const IN_STATES: &[InState] = &[
    InState { code: "01", abbrev: "JK", name: "Jammu and Kashmir" },
    InState { code: "02", abbrev: "HP", name: "Himachal Pradesh" },
    InState { code: "03", abbrev: "PB", name: "Punjab" },
    InState { code: "04", abbrev: "CH", name: "Chandigarh" },
    InState { code: "05", abbrev: "UK", name: "Uttarakhand" },
    InState { code: "06", abbrev: "HR", name: "Haryana" },
    InState { code: "07", abbrev: "DL", name: "Delhi" },
    InState { code: "08", abbrev: "RJ", name: "Rajasthan" },
    InState { code: "09", abbrev: "UP", name: "Uttar Pradesh" },
    InState { code: "10", abbrev: "BR", name: "Bihar" },
    InState { code: "11", abbrev: "SK", name: "Sikkim" },
    InState { code: "12", abbrev: "AR", name: "Arunachal Pradesh" },
    InState { code: "13", abbrev: "NL", name: "Nagaland" },
    InState { code: "14", abbrev: "MN", name: "Manipur" },
    InState { code: "15", abbrev: "MZ", name: "Mizoram" },
    InState { code: "16", abbrev: "TR", name: "Tripura" },
    InState { code: "17", abbrev: "ML", name: "Meghalaya" },
    InState { code: "18", abbrev: "AS", name: "Assam" },
    InState { code: "19", abbrev: "WB", name: "West Bengal" },
    InState { code: "20", abbrev: "JH", name: "Jharkhand" },
    InState { code: "21", abbrev: "OD", name: "Odisha" },
    InState { code: "22", abbrev: "CG", name: "Chhattisgarh" },
    InState { code: "23", abbrev: "MP", name: "Madhya Pradesh" },
    InState { code: "24", abbrev: "GJ", name: "Gujarat" },
    InState { code: "26", abbrev: "DN", name: "Dadra and Nagar Haveli and Daman and Diu" },
    InState { code: "27", abbrev: "MH", name: "Maharashtra" },
    InState { code: "29", abbrev: "KA", name: "Karnataka" },
    InState { code: "30", abbrev: "GA", name: "Goa" },
    InState { code: "31", abbrev: "LD", name: "Lakshadweep" },
    InState { code: "32", abbrev: "KL", name: "Kerala" },
    InState { code: "33", abbrev: "TN", name: "Tamil Nadu" },
    InState { code: "34", abbrev: "PY", name: "Puducherry" },
    InState { code: "35", abbrev: "AN", name: "Andaman and Nicobar Islands" },
    InState { code: "36", abbrev: "TS", name: "Telangana" },
    InState { code: "37", abbrev: "AP", name: "Andhra Pradesh" },
    InState { code: "38", abbrev: "LA", name: "Ladakh" },
    InState { code: "97", abbrev: "OT", name: "Other Territory" },
];

/// Looks up an official Indian GST state/UT by 2-digit code (`"29"`), abbreviation (`"KA"`), or
/// full name (`"Karnataka"`).
pub fn lookup_in_state(input: &str) -> ErpResult<&'static InState> {
    let norm = input.trim().to_ascii_uppercase();
    IN_STATES
        .iter()
        .find(|s| {
            s.code == norm || s.abbrev == norm || s.name.eq_ignore_ascii_case(&norm)
        })
        .ok_or_else(|| ErpError::Validation(format!("unknown Indian GST state/UT '{input}'")))
}

// ============================================================================
// 15-Character GSTIN Format & Official GSTN Mod-36 Check-Character Validator
// ============================================================================

fn gstin_char_value(ch: u8) -> Option<u32> {
    match ch {
        b'0'..=b'9' => Some((ch - b'0') as u32),
        b'A'..=b'Z' => Some((ch - b'A') as u32 + 10),
        _ => None,
    }
}

/// Computes the official GSTN Luhn mod-36 check character (15th char) from a 14-character GSTIN prefix.
pub fn compute_gstin_check_char(prefix14: &str) -> ErpResult<char> {
    let norm = prefix14.trim().to_ascii_uppercase();
    if !norm.is_ascii() || norm.len() != 14 {
        return Err(ErpError::Validation(format!(
            "GSTIN prefix '{prefix14}' must be exactly 14 ASCII alphanumeric characters"
        )));
    }
    let bytes = norm.as_bytes();
    let mut sum = 0u32;
    for (idx, &b) in bytes.iter().enumerate() {
        let code_point = gstin_char_value(b).ok_or_else(|| {
            ErpError::Validation(format!(
                "invalid character '{}' in GSTIN prefix '{prefix14}'",
                b as char
            ))
        })?;
        let factor = if idx % 2 == 0 { 1u32 } else { 2u32 };
        let product = code_point * factor;
        let hash = (product / 36) + (product % 36);
        sum += hash;
    }
    let check_cp = ((36 - (sum % 36)) % 36) as usize;
    Ok(GSTIN_CHARSET[check_cp] as char)
}

/// Builds a valid 15-character GSTIN by appending the computed GSTN mod-36 check character to a
/// 14-character prefix (validated for state code + PAN + entity + `'Z'`).
pub fn make_valid_gstin(prefix14: &str) -> ErpResult<String> {
    let norm = prefix14.trim().to_ascii_uppercase();
    let check = compute_gstin_check_char(&norm)?;
    let full = format!("{norm}{check}");
    validate_gstin(&full)
}

/// Validates a 15-character Indian GSTIN:
/// - 2-digit valid GST state code (`01`..`38`, `97`)
/// - 10-character PAN (`[A-Z]{5}[0-9]{4}[A-Z]`)
/// - 1-character entity registration code (`[1-9A-Z]`)
/// - 14th character `'Z'`
/// - 15th character matches the GSTN mod-36 check character!
pub fn validate_gstin(gstin: &str) -> ErpResult<String> {
    let norm = gstin.trim().to_ascii_uppercase();
    if !norm.is_ascii() || norm.len() != 15 {
        return Err(ErpError::Validation(format!(
            "invalid Indian GSTIN '{gstin}': must be exactly 15 ASCII characters"
        )));
    }
    let b = norm.as_bytes();
    let stcd = &norm[0..2];
    lookup_in_state(stcd)?;

    // PAN structure: [A-Z]{5}[0-9]{4}[A-Z]
    if !b[2..7].iter().all(|c| c.is_ascii_uppercase())
        || !b[7..11].iter().all(|c| c.is_ascii_digit())
        || !b[11].is_ascii_uppercase()
    {
        return Err(ErpError::Validation(format!(
            "invalid Indian GSTIN '{gstin}': embedded PAN '{}' does not match [A-Z]{{5}}[0-9]{{4}}[A-Z]",
            &norm[2..12]
        )));
    }

    // Entity number (1-9 or A-Z, never 0)
    if !(b[12].is_ascii_uppercase() || (b'1'..=b'9').contains(&b[12])) {
        return Err(ErpError::Validation(format!(
            "invalid Indian GSTIN '{gstin}': entity code '{}' must be 1-9 or A-Z",
            b[12] as char
        )));
    }

    // 14th char must be 'Z' per GSTIN specification.
    if b[13] != b'Z' {
        return Err(ErpError::Validation(format!(
            "invalid Indian GSTIN '{gstin}': 14th character must be 'Z'"
        )));
    }

    let expected_check = compute_gstin_check_char(&norm[0..14])?;
    let actual_check = b[14] as char;
    if actual_check != expected_check {
        return Err(ErpError::Validation(format!(
            "invalid Indian GSTIN '{gstin}': mod-36 check character mismatch (expected '{expected_check}', got '{actual_check}')"
        )));
    }

    Ok(norm)
}

/// Validates an Indian HSN / SAC code (4, 6, or 8 digits, not all zeros).
pub fn validate_hsn(code: &str) -> ErpResult<String> {
    let digits: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if !matches!(digits.len(), 4 | 6 | 8) || digits.bytes().all(|b| b == b'0') {
        return Err(ErpError::Validation(format!(
            "invalid Indian HSN/SAC '{code}': must be 4, 6, or 8 non-zero digits"
        )));
    }
    Ok(digits)
}

/// Computes the Indian Financial Year (`YYYY-YY`, April 1 – March 31) for a given calendar date.
pub fn indian_financial_year(date: NaiveDate) -> String {
    let year = date.year();
    let start_year = if date.month() >= 4 { year } else { year - 1 };
    let end_yy = (start_year + 1) % 100;
    format!("{start_year}-{end_yy:02}")
}

/// Computes the 64-character lowercase hexadecimal NIC **IRN** (Invoice Reference Number):
/// `SHA-256(SellerGstin + DocTyp + DocNo + FinYear)`.
pub fn compute_irn(seller_gstin: &str, doc_typ: &str, doc_no: &str, fin_year: &str) -> String {
    let input = format!(
        "{}{}{}{}",
        seller_gstin.trim().to_ascii_uppercase(),
        doc_typ.trim().to_ascii_uppercase(),
        doc_no.trim(),
        fin_year.trim(),
    );
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

// ============================================================================
// Official NIC GST e-Invoice v1.1 JSON Schema Validator (Cached OnceLock)
// ============================================================================

fn nic_v1_1_schema_validator() -> ErpResult<&'static jsonschema::Validator> {
    static VALIDATOR: OnceLock<Result<jsonschema::Validator, String>> = OnceLock::new();
    let res = VALIDATOR.get_or_init(|| {
        let path = schemas_dir().join("in").join("einvoice_schema_v1.1.json");
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let schema_json: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("invalid JSON in {}: {e}", path.display()))?;
        jsonschema::options()
            .with_draft(jsonschema::Draft::Draft4)
            .build(&schema_json)
            .map_err(|e| format!("failed to compile NIC v1.1 JSON Schema: {e}"))
    });
    match res {
        Ok(v) => Ok(v),
        Err(msg) => Err(ErpError::Storage(msg.clone())),
    }
}

// ============================================================================
// India GST Supply Classification & Calculation (CGST/SGST vs IGST vs EXPWOP)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InSupplyKind {
    /// Intra-state domestic B2B supply (`SupTyp = "B2B"`, split equally into `CGST` + `SGST`).
    IntraState,
    /// Inter-state domestic B2B supply (`SupTyp = "B2B"`, 100% `IGST`).
    InterState,
    /// Export without payment of tax under LUT (`SupTyp = "EXPWOP"`, 0% GST).
    ExportWop,
}

impl InSupplyKind {
    pub fn sup_typ(self) -> &'static str {
        match self {
            Self::IntraState | Self::InterState => "B2B",
            Self::ExportWop => "EXPWOP",
        }
    }
}

fn classify_in_supply(invoice: &TaxInvoice) -> ErpResult<(InSupplyKind, String, String)> {
    let seller_gstin = validate_gstin(&invoice.seller.tax_id)?;
    let seller_stcd = seller_gstin[0..2].to_string();

    let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();
    if buyer_country != "IN" || invoice.export_code.as_deref() == Some("02") {
        return Ok((
            InSupplyKind::ExportWop,
            seller_stcd,
            EXPORT_STATE_CODE.to_string(),
        ));
    }

    let buyer_gstin = validate_gstin(&invoice.buyer.tax_id)?;
    let buyer_stcd = buyer_gstin[0..2].to_string();

    // If buyer.state is populated, verify it matches buyer GSTIN's 2-digit state prefix.
    if !invoice.buyer.state.trim().is_empty() {
        let buyer_st = lookup_in_state(&invoice.buyer.state)?;
        if buyer_st.code != buyer_stcd {
            return Err(ErpError::Validation(format!(
                "buyer state '{}' (code {}) does not match buyer GSTIN prefix '{}'",
                invoice.buyer.state, buyer_st.code, buyer_stcd
            )));
        }
    }

    let kind = if seller_stcd == buyer_stcd {
        InSupplyKind::IntraState
    } else {
        InSupplyKind::InterState
    };
    Ok((kind, seller_stcd, buyer_stcd))
}

/// Maps `bomcad_erp_core::Unit` to official NIC GST UQC (Unit Quantity Code).
pub fn unit_to_gst_uqc(unit: Unit) -> &'static str {
    match unit {
        Unit::Ea => "NOS",
        Unit::Pair => "PRS",
        Unit::Set => "SET",
        Unit::Pack => "PAC",
        Unit::Roll => "ROL",
        Unit::Mm | Unit::Cm | Unit::In | Unit::Ft => "MTR",
        Unit::M => "MTR",
        Unit::Km => "KME",
        Unit::Yd => "YDS",
        Unit::Mg | Unit::G => "GMS",
        Unit::Kg | Unit::Lb | Unit::Oz => "KGS",
        Unit::Ml | Unit::Cm3 | Unit::Mm3 => "MLT",
        Unit::L | Unit::Gal => "LTR",
        Unit::M3 => "CBM",
        Unit::Mm2 | Unit::Cm2 | Unit::M2 | Unit::Ft2 => "SQM",
        Unit::Sec | Unit::Min | Unit::Hr | Unit::Day | Unit::Amp | Unit::Volt | Unit::Watt | Unit::Kw => "OTH",
    }
}

fn resolve_gst_slab_rate(kind: InSupplyKind, explicit: Decimal, default_rate: Decimal) -> Decimal {
    if kind == InSupplyKind::ExportWop {
        return Decimal::ZERO;
    }
    let valid_slabs = [
        Decimal::new(5, 2),
        Decimal::new(12, 2),
        Decimal::new(18, 2),
        Decimal::new(28, 2),
    ];
    if valid_slabs.contains(&explicit) {
        explicit
    } else {
        default_rate
    }
}

// ============================================================================
// India GST e-Invoice v1.1 CompliancePack Implementation
// ============================================================================

/// India NIC GST e-Invoice v1.1 compliance pack (`jurisdiction_code = "IN"`).
#[derive(Debug, Clone)]
pub struct InGstPack {
    /// Default domestic GST rate fraction (default `0.18` = 18%).
    pub default_gst_rate: Decimal,
}

impl Default for InGstPack {
    fn default() -> Self {
        Self {
            default_gst_rate: Decimal::new(18, 2),
        }
    }
}

impl InGstPack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_default_gst_rate(mut self, rate: Decimal) -> Self {
        self.default_gst_rate = rate;
        self
    }
}

#[derive(Debug, Clone)]
struct ComputedGstLine {
    hsn: String,
    is_service: bool,
    qty_json: Value,
    unit_price_json: Value,
    ass_amt: Decimal,
    gst_rate: Decimal,
    cgst_amt: Decimal,
    sgst_amt: Decimal,
    igst_amt: Decimal,
    tot_item_val: Decimal,
}

fn compute_in_gst(
    pack: &InGstPack,
    invoice: &mut TaxInvoice,
) -> ErpResult<(InSupplyKind, String, String, Vec<ComputedGstLine>, TaxCalculationResult)> {
    if invoice.lines.is_empty() {
        return Err(ErpError::Validation(
            "IN GST e-Invoice must contain at least one item in ItemList".into(),
        ));
    }

    let (supply_kind, seller_stcd, buyer_stcd) = classify_in_supply(invoice)?;

    // Also verify seller.state matches seller GSTIN prefix if supplied.
    if !invoice.seller.state.trim().is_empty() {
        let seller_st = lookup_in_state(&invoice.seller.state)?;
        if seller_st.code != seller_stcd {
            return Err(ErpError::Validation(format!(
                "seller state '{}' (code {}) does not match seller GSTIN prefix '{}'",
                invoice.seller.state, seller_st.code, seller_stcd
            )));
        }
    }

    let mut subtotal = Decimal::ZERO;
    let mut total_cgst = Decimal::ZERO;
    let mut total_sgst = Decimal::ZERO;
    let mut total_igst = Decimal::ZERO;
    let mut computed_lines = Vec::with_capacity(invoice.lines.len());
    let mut slab_groups: BTreeMap<Decimal, (Decimal, Decimal, Decimal, Decimal)> = BTreeMap::new();

    for line in &mut invoice.lines {
        if line.quantity.is_zero() {
            return Err(ErpError::Validation(format!(
                "IN GST e-Invoice item line {} quantity must be non-zero",
                line.line_no
            )));
        }
        if line.quantity.is_sign_negative() {
            if invoice.kind == InvoiceKind::CreditNote {
                // NIC v1.1 schema enforces `minimum: 0` on Qty/AssAmt/TotInvVal even on DocTyp=CRN;
                // normalize negative CreditNote quantities via `.abs()`.
                line.quantity = line.quantity.abs();
            } else {
                return Err(ErpError::Validation(format!(
                    "IN GST e-Invoice item line {} has negative quantity '{}', which violates NIC v1.1 minimum:0 schema constraint",
                    line.line_no, line.quantity
                )));
            }
        }
        if line.unit_price.is_sign_negative() {
            return Err(ErpError::Validation(format!(
                "IN GST e-Invoice item line {} has negative unit_price '{}', which violates NIC v1.1 minimum:0 schema constraint",
                line.line_no, line.unit_price
            )));
        }
        let hsn = match line.commodity_code.as_deref() {
            Some(c) if !c.trim().is_empty() => validate_hsn(c)?,
            _ => DEFAULT_HSN_CODE.to_string(),
        };
        let is_service = hsn.starts_with("99");
        let (qty_eff, qty_json) = serialize_in_gst_decimal(line.quantity, 8)?;
        let (unit_price_eff, unit_price_json) = serialize_in_gst_decimal(line.unit_price, 8)?;
        let ass_amt = round_tax(qty_eff * unit_price_eff, 2);
        let gst_rate = resolve_gst_slab_rate(supply_kind, line.tax_rate, pack.default_gst_rate);

        let (cgst_amt, sgst_amt, igst_amt) = match supply_kind {
            InSupplyKind::IntraState => {
                let half_rate = gst_rate / Decimal::from(2);
                let c = round_tax(ass_amt * half_rate, 2);
                let s = round_tax(ass_amt * half_rate, 2);
                (c, s, Decimal::ZERO)
            }
            InSupplyKind::InterState => {
                let i = round_tax(ass_amt * gst_rate, 2);
                (Decimal::ZERO, Decimal::ZERO, i)
            }
            InSupplyKind::ExportWop => (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO),
        };

        let line_tax = round_tax(cgst_amt + sgst_amt + igst_amt, 2);
        let tot_item_val = round_tax(ass_amt + line_tax, 2);

        line.line_total = ass_amt;
        line.tax_category = supply_kind.sup_typ().to_string();
        line.tax_rate = gst_rate;
        line.tax_amount = line_tax;
        line.withholding_rate = Decimal::ZERO;
        line.withholding_amount = Decimal::ZERO;

        subtotal += ass_amt;
        total_cgst += cgst_amt;
        total_sgst += sgst_amt;
        total_igst += igst_amt;

        let slab = slab_groups.entry(gst_rate.normalize()).or_insert((
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
        ));
        slab.0 += ass_amt;
        slab.1 += cgst_amt;
        slab.2 += sgst_amt;
        slab.3 += igst_amt;

        computed_lines.push(ComputedGstLine {
            hsn,
            is_service,
            qty_json,
            unit_price_json,
            ass_amt,
            gst_rate,
            cgst_amt,
            sgst_amt,
            igst_amt,
            tot_item_val,
        });
    }

    subtotal = round_tax(subtotal, 2);
    total_cgst = round_tax(total_cgst, 2);
    total_sgst = round_tax(total_sgst, 2);
    total_igst = round_tax(total_igst, 2);
    let total_tax = round_tax(total_cgst + total_sgst + total_igst, 2);
    let grand_total = round_tax(subtotal + total_tax, 2);

    invoice.subtotal = subtotal;
    invoice.tax_total = total_tax;
    invoice.withholding_total = Decimal::ZERO;
    invoice.grand_total = grand_total;

    let mut breakdown = Vec::new();
    match supply_kind {
        InSupplyKind::IntraState => {
            for (gst_rate, (slab_base, slab_cgst, slab_sgst, _)) in slab_groups {
                let half_rate = gst_rate / Decimal::from(2);
                let base_r = round_tax(slab_base, 2);
                breakdown.push(TaxBreakdownLine {
                    jurisdiction: format!("IN-{seller_stcd}"),
                    tax_type: "CGST".into(),
                    category: "B2B".into(),
                    taxable_base: base_r,
                    rate: half_rate,
                    amount: round_tax(slab_cgst, 2),
                    reverse_charge: false,
                });
                breakdown.push(TaxBreakdownLine {
                    jurisdiction: format!("IN-{seller_stcd}"),
                    tax_type: "SGST".into(),
                    category: "B2B".into(),
                    taxable_base: base_r,
                    rate: half_rate,
                    amount: round_tax(slab_sgst, 2),
                    reverse_charge: false,
                });
            }
        }
        InSupplyKind::InterState => {
            for (gst_rate, (slab_base, _, _, slab_igst)) in slab_groups {
                breakdown.push(TaxBreakdownLine {
                    jurisdiction: format!("IN-{seller_stcd}-{buyer_stcd}"),
                    tax_type: "IGST".into(),
                    category: "B2B".into(),
                    taxable_base: round_tax(slab_base, 2),
                    rate: gst_rate,
                    amount: round_tax(slab_igst, 2),
                    reverse_charge: false,
                });
            }
        }
        InSupplyKind::ExportWop => {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!(
                    "IN-EXPORT-{}",
                    invoice.buyer.country_iso2.trim().to_ascii_uppercase()
                ),
                tax_type: "IGST".into(),
                category: "EXPWOP".into(),
                taxable_base: subtotal,
                rate: Decimal::ZERO,
                amount: Decimal::ZERO,
                reverse_charge: false,
            });
        }
    }

    let jurisdiction_label = match supply_kind {
        InSupplyKind::IntraState => format!("IN-{seller_stcd}"),
        InSupplyKind::InterState => format!("IN-{seller_stcd}-{buyer_stcd}"),
        InSupplyKind::ExportWop => format!(
            "IN-EXPORT-{}",
            invoice.buyer.country_iso2.trim().to_ascii_uppercase()
        ),
    };

    let calc = TaxCalculationResult {
        jurisdiction: jurisdiction_label,
        breakdown,
        total_tax,
        total_withholding: Decimal::ZERO,
        exempt_reason: if supply_kind == InSupplyKind::ExportWop {
            Some("Zero-rated export supply without payment of IGST under LUT (Section 16 IGST Act)".into())
        } else {
            None
        },
    };

    Ok((supply_kind, seller_stcd, buyer_stcd, computed_lines, calc))
}

impl CompliancePack for InGstPack {
    fn jurisdiction_code(&self) -> &str {
        "IN"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        let (_k, _s, _b, _l, calc) = compute_in_gst(self, invoice)?;
        Ok(calc)
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let (supply_kind, seller_stcd, buyer_stcd, lines, _calc) =
            compute_in_gst(self, &mut calculated)?;

        let seller_gstin = validate_gstin(&calculated.seller.tax_id)?;
        let seller_pin = parse_indian_pin(&calculated.seller.postal_code)?;

        // Format issue date in IST (+05:30) as DD/MM/YYYY per NIC v1.1 schema.
        let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).expect("valid IST offset");
        let issue_ist = calculated.issue_datetime.with_timezone(&ist);
        let doc_date = issue_ist.date_naive();
        let doc_dt_str = doc_date.format("%d/%m/%Y").to_string();
        let fin_year = indian_financial_year(doc_date);

        let doc_typ = match calculated.kind {
            InvoiceKind::CreditNote => "CRN",
            InvoiceKind::Standard | InvoiceKind::Intercompany => "INV",
        };
        let doc_no = format_nic_doc_no(&calculated.series, &calculated.folio)?;
        let irn = compute_irn(&seller_gstin, doc_typ, &doc_no, &fin_year);

        // SellerDtls
        let mut seller_obj = Map::new();
        seller_obj.insert("Gstin".into(), json!(seller_gstin));
        seller_obj.insert(
            "LglNm".into(),
            json!(sanitize_nic_text(&calculated.seller.legal_name, 3, 100, "SELLER")),
        );
        seller_obj.insert(
            "Addr1".into(),
            json!(sanitize_nic_text(&calculated.seller.street, 1, 100, "1 MAIN RD")),
        );
        seller_obj.insert(
            "Loc".into(),
            json!(sanitize_nic_text(&calculated.seller.city, 3, 50, "BENGALURU")),
        );
        seller_obj.insert("Pin".into(), json!(seller_pin));
        seller_obj.insert("Stcd".into(), json!(seller_stcd));
        if let Some(em) = calculated.seller.email.as_deref().filter(|s| is_valid_nic_email(s)) {
            seller_obj.insert("Em".into(), json!(em.trim()));
        }

        // BuyerDtls
        let mut buyer_obj = Map::new();
        if supply_kind == InSupplyKind::ExportWop {
            buyer_obj.insert("Gstin".into(), json!(EXPORT_BUYER_GSTIN));
            buyer_obj.insert(
                "LglNm".into(),
                json!(sanitize_nic_text(&calculated.buyer.legal_name, 3, 100, "FOREIGN BUYER")),
            );
            buyer_obj.insert("Pos".into(), json!(EXPORT_STATE_CODE));
            buyer_obj.insert(
                "Addr1".into(),
                json!(sanitize_nic_text(&calculated.buyer.street, 1, 100, "OVERSEAS")),
            );
            buyer_obj.insert(
                "Loc".into(),
                json!(sanitize_nic_text(&calculated.buyer.city, 3, 100, "OVERSEAS")),
            );
            buyer_obj.insert("Pin".into(), json!(999_999u64));
            buyer_obj.insert("Stcd".into(), json!(EXPORT_STATE_CODE));
        } else {
            let buyer_gstin = validate_gstin(&calculated.buyer.tax_id)?;
            let buyer_pin = parse_indian_pin(&calculated.buyer.postal_code)?;
            buyer_obj.insert("Gstin".into(), json!(buyer_gstin));
            buyer_obj.insert(
                "LglNm".into(),
                json!(sanitize_nic_text(&calculated.buyer.legal_name, 3, 100, "BUYER")),
            );
            buyer_obj.insert("Pos".into(), json!(buyer_stcd));
            buyer_obj.insert(
                "Addr1".into(),
                json!(sanitize_nic_text(&calculated.buyer.street, 1, 100, "1 MAIN RD")),
            );
            buyer_obj.insert(
                "Loc".into(),
                json!(sanitize_nic_text(&calculated.buyer.city, 3, 100, "MUMBAI")),
            );
            buyer_obj.insert("Pin".into(), json!(buyer_pin));
            buyer_obj.insert("Stcd".into(), json!(buyer_stcd));
        }
        if let Some(em) = calculated.buyer.email.as_deref().filter(|s| is_valid_nic_email(s)) {
            buyer_obj.insert("Em".into(), json!(em.trim()));
        }

        // ItemList
        let mut item_list = Vec::with_capacity(lines.len());
        let mut sum_ass = Decimal::ZERO;
        let mut sum_cgst = Decimal::ZERO;
        let mut sum_sgst = Decimal::ZERO;
        let mut sum_igst = Decimal::ZERO;
        let mut sum_tot = Decimal::ZERO;

        for (idx, (line, tax)) in calculated.lines.iter().zip(lines.iter()).enumerate() {
            let sl_no = (idx + 1).to_string();
            let gst_rt_pct = round_tax(tax.gst_rate * Decimal::from(100), 2);
            sum_ass += tax.ass_amt;
            sum_cgst += tax.cgst_amt;
            sum_sgst += tax.sgst_amt;
            sum_igst += tax.igst_amt;
            sum_tot += tax.tot_item_val;

            let mut item = Map::new();
            item.insert("SlNo".into(), json!(sl_no));
            item.insert(
                "PrdDesc".into(),
                json!(sanitize_nic_text(&line.description, 3, 300, "INDUSTRIAL PART")),
            );
            item.insert("IsServc".into(), json!(if tax.is_service { "Y" } else { "N" }));
            item.insert("HsnCd".into(), json!(tax.hsn));
            item.insert("Qty".into(), tax.qty_json.clone());
            item.insert("Unit".into(), json!(unit_to_gst_uqc(line.unit)));
            item.insert("UnitPrice".into(), tax.unit_price_json.clone());
            item.insert("TotAmt".into(), dec_to_json_number(tax.ass_amt)?);
            item.insert("Discount".into(), json!(0.0));
            item.insert("PreTaxVal".into(), dec_to_json_number(tax.ass_amt)?);
            item.insert("AssAmt".into(), dec_to_json_number(tax.ass_amt)?);
            item.insert("GstRt".into(), dec_to_json_number(gst_rt_pct)?);
            item.insert("IgstAmt".into(), dec_to_json_number(tax.igst_amt)?);
            item.insert("CgstAmt".into(), dec_to_json_number(tax.cgst_amt)?);
            item.insert("SgstAmt".into(), dec_to_json_number(tax.sgst_amt)?);
            item.insert("CesRt".into(), json!(0.0));
            item.insert("CesAmt".into(), json!(0.0));
            item.insert("CesNonAdvlAmt".into(), json!(0.0));
            item.insert("StateCesRt".into(), json!(0.0));
            item.insert("StateCesAmt".into(), json!(0.0));
            item.insert("StateCesNonAdvlAmt".into(), json!(0.0));
            item.insert("OthChrg".into(), json!(0.0));
            item.insert("TotItemVal".into(), dec_to_json_number(tax.tot_item_val)?);
            item_list.push(Value::Object(item));
        }

        // ValDtls
        let mut val_dtls = Map::new();
        val_dtls.insert("AssVal".into(), dec_to_json_number(round_tax(sum_ass, 2))?);
        val_dtls.insert("CgstVal".into(), dec_to_json_number(round_tax(sum_cgst, 2))?);
        val_dtls.insert("SgstVal".into(), dec_to_json_number(round_tax(sum_sgst, 2))?);
        val_dtls.insert("IgstVal".into(), dec_to_json_number(round_tax(sum_igst, 2))?);
        val_dtls.insert("CesVal".into(), json!(0.0));
        val_dtls.insert("StCesVal".into(), json!(0.0));
        val_dtls.insert("Discount".into(), json!(0.0));
        val_dtls.insert("OthChrg".into(), json!(0.0));
        val_dtls.insert("RndOffAmt".into(), json!(0.0));
        val_dtls.insert("TotInvVal".into(), dec_to_json_number(round_tax(sum_tot, 2))?);

        // Root NIC v1.1 document
        let mut root = Map::new();
        root.insert("Version".into(), json!(NIC_EINVOICE_VERSION));
        root.insert("Irn".into(), json!(irn));
        root.insert(
            "TranDtls".into(),
            json!({
                "TaxSch": "GST",
                "SupTyp": supply_kind.sup_typ(),
                "RegRev": "N",
                "IgstOnIntra": "N"
            }),
        );
        root.insert(
            "DocDtls".into(),
            json!({
                "Typ": doc_typ,
                "No": doc_no,
                "Dt": doc_dt_str
            }),
        );
        root.insert("SellerDtls".into(), Value::Object(seller_obj));
        root.insert("BuyerDtls".into(), Value::Object(buyer_obj));
        root.insert("ItemList".into(), Value::Array(item_list));
        root.insert("ValDtls".into(), Value::Object(val_dtls));

        if supply_kind == InSupplyKind::ExportWop {
            let cnt_code = calculated.buyer.country_iso2.trim().to_ascii_uppercase();
            root.insert(
                "ExpDtls".into(),
                json!({
                    "RefClm": "N",
                    "ForCur": calculated.currency.as_str(),
                    "CntCode": cnt_code
                }),
            );
        }

        let payload_bytes = serde_json::to_vec_pretty(&Value::Object(root))
            .map_err(|e| ErpError::Storage(format!("failed to serialize NIC v1.1 JSON: {e}")))?;

        let mut artifact = ComplianceArtifact {
            format: "in-gst-einvoice-1.1-json".into(),
            filename: format!("{}-einvoice-v1.1.json", calculated.invoice_id),
            mime_type: "application/json".into(),
            content: payload_bytes,
            fiscal_uuid: Some(irn),
            digital_signature: None,
            validation: None,
        };
        let report = self.validate_artifact(&artifact)?;
        artifact.validation = Some(report);
        Ok(artifact)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        let json_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("IN GST e-Invoice JSON is not valid UTF-8: {e}")))?;
        let parsed: Value = match serde_json::from_str(json_str) {
            Ok(v) => v,
            Err(e) => {
                return Ok(ValidationReport {
                    valid: false,
                    validator: "jsonschema:nic-einvoice-v1.1+gstin-mod36+irn-sha256".into(),
                    errors: vec![format!("[JSON-Parse] {e}")],
                    warnings: Vec::new(),
                });
            }
        };

        let is_irp_envelope = parsed.get("SignedInvoice").is_some()
            || parsed.get("SignedQRCode").is_some()
            || parsed.get("Invoice").is_some();

        let mut errors = Vec::new();
        let mut warnings = Vec::new();

        let invoice_doc = if is_irp_envelope {
            match parsed.get("Invoice") {
                Some(inv) => inv,
                None => {
                    errors.push("[IRP-JWT] IRP envelope missing 'Invoice' object".into());
                    return Ok(ValidationReport {
                        valid: false,
                        validator:
                            "jsonschema:nic-einvoice-v1.1+gstin-mod36+irn-sha256+jwt-rs256-openssl"
                                .into(),
                        errors,
                        warnings,
                    });
                }
            }
        } else {
            &parsed
        };

        // 1. REAL `jsonschema` validation against official downloaded NIC GST e-Invoice v1.1 JSON Schema.
        let validator = nic_v1_1_schema_validator()?;
        for err in validator.iter_errors(invoice_doc) {
            errors.push(format!("[NIC-Schema-v1.1] {}: {}", err.instance_path, err));
        }

        // 2. GSTIN mod-36, exact Decimal tax arithmetic, state-code consistency, and SHA-256 IRN verification.
        validate_in_business_rules(invoice_doc, &mut errors);

        // 3. If IRP-registered envelope, cryptographically verify BOTH RS256 JWTs (`SignedInvoice` + `SignedQRCode`)
        //    and bind recomputed IRN + all SignedQRCode claims to `invoice_doc`.
        if is_irp_envelope {
            validate_irp_envelope_jwts(&parsed, invoice_doc, &mut errors, &mut warnings);
        }

        let validator_name = if is_irp_envelope {
            "jsonschema:nic-einvoice-v1.1+gstin-mod36+irn-sha256+jwt-rs256-openssl"
        } else {
            "jsonschema:nic-einvoice-v1.1+gstin-mod36+irn-sha256"
        };

        Ok(ValidationReport {
            valid: errors.is_empty(),
            validator: validator_name.into(),
            errors,
            warnings,
        })
    }
}

fn validate_in_business_rules(doc: &Value, errors: &mut Vec<String>) {
    let version = doc.get("Version").and_then(Value::as_str).unwrap_or("");
    if version != NIC_EINVOICE_VERSION {
        errors.push(format!(
            "[NIC-Rules] Version must be '{NIC_EINVOICE_VERSION}', got '{version}'"
        ));
    }

    let sup_typ = doc
        .pointer("/TranDtls/SupTyp")
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_export = matches!(sup_typ, "EXPWP" | "EXPWOP");

    let normalize_in_state_code = |raw: &str| -> Option<String> {
        let s = raw.trim();
        if s.is_empty()
            || s.len() > 2
            || !s.bytes().all(|b| b.is_ascii_digit())
            || s.bytes().all(|b| b == b'0')
        {
            return None;
        }
        if s.len() == 1 {
            Some(format!("0{s}"))
        } else {
            Some(s.to_string())
        }
    };

    // Seller GSTIN mod-36 check + exact 2-digit state code equality
    let seller_gstin = doc
        .pointer("/SellerDtls/Gstin")
        .and_then(Value::as_str)
        .unwrap_or("");
    let seller_stcd = doc
        .pointer("/SellerDtls/Stcd")
        .and_then(Value::as_str)
        .unwrap_or("");
    let norm_seller_stcd = normalize_in_state_code(seller_stcd);
    match validate_gstin(seller_gstin) {
        Err(e) => errors.push(format!("[GSTIN-Seller] {e}")),
        Ok(norm_seller) if norm_seller_stcd.as_deref() != Some(&norm_seller[0..2]) => {
            errors.push(format!(
                "[GSTIN-Seller] SellerDtls.Stcd '{seller_stcd}' != SellerDtls.Gstin state code '{}'",
                &norm_seller[0..2]
            ));
        }
        Ok(_) => {}
    }

    // Buyer GSTIN mod-36 check (or URP for export) + exact 2-digit state/POS normalization
    let buyer_gstin = doc
        .pointer("/BuyerDtls/Gstin")
        .and_then(Value::as_str)
        .unwrap_or("");
    let buyer_stcd = doc
        .pointer("/BuyerDtls/Stcd")
        .and_then(Value::as_str)
        .unwrap_or("");
    let buyer_pos = doc
        .pointer("/BuyerDtls/Pos")
        .and_then(Value::as_str)
        .unwrap_or("");
    let norm_buyer_stcd = normalize_in_state_code(buyer_stcd);
    let norm_buyer_pos = normalize_in_state_code(buyer_pos);
    if is_export {
        if buyer_gstin != EXPORT_BUYER_GSTIN {
            errors.push(format!(
                "[GSTIN-Buyer] export supply ({sup_typ}) requires BuyerDtls.Gstin='URP', got '{buyer_gstin}'"
            ));
        }
        if buyer_pos != EXPORT_STATE_CODE || buyer_stcd != EXPORT_STATE_CODE {
            errors.push(format!(
                "[GSTIN-Buyer] export supply requires Pos='96' and Stcd='96', got Pos='{buyer_pos}', Stcd='{buyer_stcd}'"
            ));
        }
    } else {
        match validate_gstin(buyer_gstin) {
            Err(e) => errors.push(format!("[GSTIN-Buyer] {e}")),
            Ok(norm_buyer) if norm_buyer_stcd.as_deref() != Some(&norm_buyer[0..2]) => {
                errors.push(format!(
                    "[GSTIN-Buyer] BuyerDtls.Stcd '{buyer_stcd}' != BuyerDtls.Gstin state code '{}'",
                    &norm_buyer[0..2]
                ));
            }
            Ok(_) => {}
        }
        if norm_buyer_pos.is_none() {
            errors.push(format!(
                "[GSTIN-Buyer] invalid BuyerDtls.Pos '{buyer_pos}'"
            ));
        }
    }

    // IRN SHA-256 verification (when present in JSON)
    let doc_typ = doc.pointer("/DocDtls/Typ").and_then(Value::as_str).unwrap_or("");
    let doc_no = doc.pointer("/DocDtls/No").and_then(Value::as_str).unwrap_or("");
    let doc_dt = doc.pointer("/DocDtls/Dt").and_then(Value::as_str).unwrap_or("");
    if let Ok(parsed_dt) = NaiveDate::parse_from_str(doc_dt, "%d/%m/%Y") {
        let fy = indian_financial_year(parsed_dt);
        let expected_irn = compute_irn(seller_gstin, doc_typ, doc_no, &fy);
        if let Some(actual_irn) = doc.get("Irn").and_then(Value::as_str)
            && !actual_irn.eq_ignore_ascii_case(&expected_irn)
        {
            errors.push(format!(
                "[IRN] Irn mismatch: expected SHA-256('{seller_gstin}{doc_typ}{doc_no}{fy}') = '{expected_irn}', got '{actual_irn}'"
            ));
        }
    } else {
        errors.push(format!(
            "[DocDtls] invalid date '{doc_dt}', expected DD/MM/YYYY"
        ));
    }

    // Exact Decimal tax math across ItemList & ValDtls.
    // Per IGST Act §7/§8 & NIC e-Invoice rules, intra-state vs inter-state is determined by
    // SellerDtls.Stcd == BuyerDtls.Pos (Place of Supply), not BuyerDtls.Stcd (and overridden to
    // inter-state for exports, SEZ supplies, or IgstOnIntra="Y").
    let igst_on_intra = doc
        .pointer("/TranDtls/IgstOnIntra")
        .and_then(Value::as_str)
        == Some("Y");
    let is_sez = matches!(sup_typ, "SEZWP" | "SEZWOP");
    let is_intra = !is_export
        && !is_sez
        && !igst_on_intra
        && norm_seller_stcd.is_some()
        && norm_seller_stcd == norm_buyer_pos;
    let mut sum_ass = Some(Decimal::ZERO);
    let mut sum_cgst = Some(Decimal::ZERO);
    let mut sum_sgst = Some(Decimal::ZERO);
    let mut sum_igst = Some(Decimal::ZERO);
    let mut sum_ces = Some(Decimal::ZERO);
    let mut sum_st_ces = Some(Decimal::ZERO);
    let mut sum_item_oth = Some(Decimal::ZERO);
    let mut sum_tot_item = Some(Decimal::ZERO);

    let parse_req_dec =
        |obj: &Value, field: &str, ctx: &str, errs: &mut Vec<String>| -> Option<Decimal> {
            match obj.get(field) {
                None | Some(Value::Null) => {
                    errs.push(format!(
                        "[GST-Math] {ctx}: missing required numeric field '{field}'"
                    ));
                    None
                }
                Some(v) => match json_to_dec(Some(v)) {
                    Some(d) => Some(d),
                    None => {
                        errs.push(format!(
                            "[GST-Math] {ctx}: invalid or out-of-precision numeric field '{field}' ({v})"
                        ));
                        None
                    }
                },
            }
        };
    let parse_opt_dec =
        |obj: &Value, field: &str, ctx: &str, errs: &mut Vec<String>| -> Option<Decimal> {
            match obj.get(field) {
                None | Some(Value::Null) => Some(Decimal::ZERO),
                Some(v) => match json_to_dec(Some(v)) {
                    Some(d) => Some(d),
                    None => {
                        errs.push(format!(
                            "[GST-Math] {ctx}: invalid or out-of-precision numeric field '{field}' ({v})"
                        ));
                        None
                    }
                },
            }
        };

    if let Some(items) = doc.get("ItemList").and_then(Value::as_array) {
        if items.is_empty() {
            errors.push("[GST-Math] ItemList must not be empty".into());
        }
        for (idx, item) in items.iter().enumerate() {
            let sl = idx + 1;
            let ctx = format!("Item {sl}");
            let qty_opt = match item.get("Qty") {
                None | Some(Value::Null) => None,
                Some(v) => match json_to_dec(Some(v)) {
                    Some(d) => Some(d),
                    None => {
                        errors.push(format!(
                            "[GST-Math] {ctx}: invalid or out-of-precision numeric field 'Qty' ({v})"
                        ));
                        None
                    }
                },
            };
            let unit_price_opt = parse_req_dec(item, "UnitPrice", &ctx, errors);
            let tot_amt_opt = parse_req_dec(item, "TotAmt", &ctx, errors);
            let discount = parse_opt_dec(item, "Discount", &ctx, errors).unwrap_or(Decimal::ZERO);
            let ass = parse_req_dec(item, "AssAmt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let gst_rt = parse_req_dec(item, "GstRt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let cgst = parse_opt_dec(item, "CgstAmt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let sgst = parse_opt_dec(item, "SgstAmt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let igst = parse_opt_dec(item, "IgstAmt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let ces = parse_opt_dec(item, "CesAmt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let ces_non_advl =
                parse_opt_dec(item, "CesNonAdvlAmt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let state_ces =
                parse_opt_dec(item, "StateCesAmt", &ctx, errors).unwrap_or(Decimal::ZERO);
            let state_ces_non_advl = parse_opt_dec(item, "StateCesNonAdvlAmt", &ctx, errors)
                .unwrap_or(Decimal::ZERO);
            let oth = parse_opt_dec(item, "OthChrg", &ctx, errors).unwrap_or(Decimal::ZERO);
            let tot =
                parse_req_dec(item, "TotItemVal", &ctx, errors).unwrap_or(Decimal::ZERO);

            if let (Some(qty), Some(unit_price), Some(tot_amt)) =
                (qty_opt, unit_price_opt, tot_amt_opt)
            {
                match qty.checked_mul(unit_price) {
                    Some(prod) => {
                        let exp_tot_amt = round_tax(prod, 2);
                        if round_tax(tot_amt, 2) != exp_tot_amt {
                            errors.push(format!(
                                "[GST-Math] Item {sl}: TotAmt ({tot_amt}) != round(Qty ({qty}) * UnitPrice ({unit_price}), 2) = {exp_tot_amt}"
                            ));
                        }
                    }
                    None => {
                        errors.push(format!(
                            "[GST-Math] Item {sl}: Qty ({qty}) * UnitPrice ({unit_price}) numeric overflow"
                        ));
                    }
                }
            }
            if let Some(tot_amt) = tot_amt_opt
                && let Some(raw_ass) = checked_sub_dec(
                    tot_amt,
                    discount,
                    "GST-Math",
                    &format!("Item {sl}: TotAmt - Discount"),
                    errors,
                )
            {
                let exp_ass = round_tax(raw_ass, 2);
                if round_tax(ass, 2) != exp_ass {
                    errors.push(format!(
                        "[GST-Math] Item {sl}: AssAmt ({ass}) != TotAmt ({tot_amt}) - Discount ({discount}) = {exp_ass}"
                    ));
                }
            }

            let rate_frac_opt = checked_div_dec(
                gst_rt,
                Decimal::from(100),
                "GST-Math",
                &format!("Item {sl}: GstRt / 100"),
                errors,
            );
            if matches!(sup_typ, "EXPWOP" | "SEZWOP") {
                if !cgst.is_zero() || !sgst.is_zero() || !igst.is_zero() {
                    errors.push(format!(
                        "[GST-Math] Item {sl}: {sup_typ} supply without payment of tax must have zero CGST/SGST/IGST"
                    ));
                }
            } else if is_intra {
                if let Some(rate_frac) = rate_frac_opt
                    && let Some(half_rate) = checked_div_dec(
                        rate_frac,
                        Decimal::from(2),
                        "GST-Math",
                        &format!("Item {sl}: GstRt / 200"),
                        errors,
                    )
                    && let Some(raw_half) = checked_mul_dec(
                        ass,
                        half_rate,
                        "GST-Math",
                        &format!("Item {sl}: AssAmt * (GstRt / 200)"),
                        errors,
                    )
                {
                    let exp_half = round_tax(raw_half, 2);
                    if round_tax(cgst, 2) != exp_half || round_tax(sgst, 2) != exp_half {
                        errors.push(format!(
                            "[GST-Math] Item {sl}: intra-state CGST ({cgst}) & SGST ({sgst}) must each equal {exp_half}"
                        ));
                    }
                }
                if !igst.is_zero() {
                    errors.push(format!(
                        "[GST-Math] Item {sl}: intra-state supply must have IGST=0, got {igst}"
                    ));
                }
            } else {
                if let Some(rate_frac) = rate_frac_opt
                    && let Some(raw_igst) = checked_mul_dec(
                        ass,
                        rate_frac,
                        "GST-Math",
                        &format!("Item {sl}: AssAmt * (GstRt / 100)"),
                        errors,
                    )
                {
                    let exp_igst = round_tax(raw_igst, 2);
                    if round_tax(igst, 2) != exp_igst {
                        errors.push(format!(
                            "[GST-Math] Item {sl}: inter-state IGST ({igst}) != expected ({exp_igst})"
                        ));
                    }
                }
                if !cgst.is_zero() || !sgst.is_zero() {
                    errors.push(format!(
                        "[GST-Math] Item {sl}: inter-state supply must have CGST=0 and SGST=0"
                    ));
                }
            }

            if let Some(raw_tot_item) = checked_sum_dec(
                [
                    ass,
                    cgst,
                    sgst,
                    igst,
                    ces,
                    ces_non_advl,
                    state_ces,
                    state_ces_non_advl,
                    oth,
                ],
                "GST-Math",
                &format!("Item {sl}: TotItemVal"),
                errors,
            ) {
                let exp_tot_item = round_tax(raw_tot_item, 2);
                if round_tax(tot, 2) != exp_tot_item {
                    errors.push(format!(
                        "[GST-Math] Item {sl}: TotItemVal ({tot}) != AssAmt + taxes ({exp_tot_item})"
                    ));
                }
            }

            checked_add_assign_opt(&mut sum_ass, ass, "GST-Math", "sum(ItemList.AssAmt)", errors);
            checked_add_assign_opt(&mut sum_cgst, cgst, "GST-Math", "sum(ItemList.CgstAmt)", errors);
            checked_add_assign_opt(&mut sum_sgst, sgst, "GST-Math", "sum(ItemList.SgstAmt)", errors);
            checked_add_assign_opt(&mut sum_igst, igst, "GST-Math", "sum(ItemList.IgstAmt)", errors);
            checked_add_assign_opt(&mut sum_ces, ces, "GST-Math", "sum(ItemList.CesAmt)", errors);
            checked_add_assign_opt(
                &mut sum_ces,
                ces_non_advl,
                "GST-Math",
                "sum(ItemList.CesNonAdvlAmt)",
                errors,
            );
            checked_add_assign_opt(
                &mut sum_st_ces,
                state_ces,
                "GST-Math",
                "sum(ItemList.StateCesAmt)",
                errors,
            );
            checked_add_assign_opt(
                &mut sum_st_ces,
                state_ces_non_advl,
                "GST-Math",
                "sum(ItemList.StateCesNonAdvlAmt)",
                errors,
            );
            checked_add_assign_opt(
                &mut sum_item_oth,
                oth,
                "GST-Math",
                "sum(ItemList.OthChrg)",
                errors,
            );
            checked_add_assign_opt(
                &mut sum_tot_item,
                tot,
                "GST-Math",
                "sum(ItemList.TotItemVal)",
                errors,
            );
        }
    }

    if let Some(val_dtls) = doc.get("ValDtls") {
        let v_ass = parse_req_dec(val_dtls, "AssVal", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_cgst = parse_opt_dec(val_dtls, "CgstVal", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_sgst = parse_opt_dec(val_dtls, "SgstVal", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_igst = parse_opt_dec(val_dtls, "IgstVal", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_ces = parse_opt_dec(val_dtls, "CesVal", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_st_ces = parse_opt_dec(val_dtls, "StCesVal", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_disc = parse_opt_dec(val_dtls, "Discount", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_oth = parse_opt_dec(val_dtls, "OthChrg", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_rnd = parse_opt_dec(val_dtls, "RndOffAmt", "ValDtls", errors).unwrap_or(Decimal::ZERO);
        let v_tot = parse_req_dec(val_dtls, "TotInvVal", "ValDtls", errors).unwrap_or(Decimal::ZERO);

        if let Some(sa) = sum_ass
            && round_tax(v_ass, 2) != round_tax(sa, 2)
        {
            errors.push(format!(
                "[GST-Math] ValDtls.AssVal ({v_ass}) != sum(ItemList.AssAmt) ({sa})"
            ));
        }
        if let Some(sc) = sum_cgst
            && round_tax(v_cgst, 2) != round_tax(sc, 2)
        {
            errors.push(format!(
                "[GST-Math] ValDtls.CgstVal ({v_cgst}) != sum(ItemList.CgstAmt) ({sc})"
            ));
        }
        if let Some(ss) = sum_sgst
            && round_tax(v_sgst, 2) != round_tax(ss, 2)
        {
            errors.push(format!(
                "[GST-Math] ValDtls.SgstVal ({v_sgst}) != sum(ItemList.SgstAmt) ({ss})"
            ));
        }
        if let Some(si) = sum_igst
            && round_tax(v_igst, 2) != round_tax(si, 2)
        {
            errors.push(format!(
                "[GST-Math] ValDtls.IgstVal ({v_igst}) != sum(ItemList.IgstAmt) ({si})"
            ));
        }
        if let Some(sces) = sum_ces
            && round_tax(v_ces, 2) != round_tax(sces, 2)
        {
            errors.push(format!(
                "[GST-Math] ValDtls.CesVal ({v_ces}) != sum(ItemList.CesAmt + CesNonAdvlAmt) ({sces})"
            ));
        }
        if let Some(sst) = sum_st_ces
            && round_tax(v_st_ces, 2) != round_tax(sst, 2)
        {
            errors.push(format!(
                "[GST-Math] ValDtls.StCesVal ({v_st_ces}) != sum(ItemList.StateCesAmt + StateCesNonAdvlAmt) ({sst})"
            ));
        }
        if let Some(s_oth) = sum_item_oth
            && let Some(gross_tot) = checked_sum_dec(
                [
                    v_ass, v_cgst, v_sgst, v_igst, v_ces, v_st_ces, s_oth, v_oth, v_rnd,
                ],
                "GST-Math",
                "ValDtls.TotInvVal",
                errors,
            )
            && let Some(raw_exp_tot) =
                checked_sub_dec(gross_tot, v_disc, "GST-Math", "ValDtls.TotInvVal", errors)
        {
            let exp_tot = round_tax(raw_exp_tot, 2);
            if round_tax(v_tot, 2) != exp_tot {
                errors.push(format!(
                    "[GST-Math] ValDtls.TotInvVal ({v_tot}) != expected ({exp_tot})"
                ));
            }
        }
        if let Some(sti) = sum_tot_item
            && let Some(gross_items) = checked_sum_dec(
                [sti, v_oth, v_rnd],
                "GST-Math",
                "ValDtls.TotInvVal from items",
                errors,
            )
            && let Some(raw_from_items) = checked_sub_dec(
                gross_items,
                v_disc,
                "GST-Math",
                "ValDtls.TotInvVal from items",
                errors,
            )
        {
            let exp_tot_from_items = round_tax(raw_from_items, 2);
            if round_tax(v_tot, 2) != exp_tot_from_items {
                errors.push(format!(
                    "[GST-Math] ValDtls.TotInvVal ({v_tot}) != sum(ItemList.TotItemVal) ({sti}) + ValDtls.OthChrg ({v_oth}) + RndOffAmt ({v_rnd}) - Discount ({v_disc}) = {exp_tot_from_items}"
                ));
            }
        }
    }
}

fn validate_irp_envelope_jwts(
    envelope: &Value,
    invoice_doc: &Value,
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    // NIC IRP envelope Status must be "ACT" (active); reject cancelled ("CNL") or missing/unknown status.
    match envelope.get("Status").and_then(Value::as_str) {
        Some("ACT") => {}
        Some(other) => {
            errors.push(format!(
                "[IRP-JWT] envelope Status must be 'ACT' (active), got '{other}'"
            ));
        }
        None => {
            errors.push("[IRP-JWT] envelope missing string 'Status' (expected 'ACT')".into());
        }
    }

    // Recompute authoritative SHA-256 IRN from `invoice_doc` rather than trusting `envelope["Irn"]`.
    let seller_gstin = invoice_doc
        .pointer("/SellerDtls/Gstin")
        .and_then(Value::as_str);
    let buyer_gstin = invoice_doc
        .pointer("/BuyerDtls/Gstin")
        .and_then(Value::as_str);
    let doc_typ = invoice_doc
        .pointer("/DocDtls/Typ")
        .and_then(Value::as_str);
    let doc_no = invoice_doc
        .pointer("/DocDtls/No")
        .and_then(Value::as_str);
    let doc_dt = invoice_doc
        .pointer("/DocDtls/Dt")
        .and_then(Value::as_str);

    let computed_irn = match (seller_gstin, doc_typ, doc_no, doc_dt) {
        (Some(sg), Some(dt), Some(dn), Some(dd))
            if !sg.trim().is_empty() && !dt.trim().is_empty() && !dn.trim().is_empty() =>
        {
            match NaiveDate::parse_from_str(dd, "%d/%m/%Y") {
                Ok(parsed_dt) => {
                    let fy = indian_financial_year(parsed_dt);
                    Some(compute_irn(sg, dt, dn, &fy))
                }
                Err(_) => {
                    errors.push(format!(
                        "[IRP-JWT] cannot compute expected IRN: invalid Invoice DocDtls.Dt '{dd}'"
                    ));
                    None
                }
            }
        }
        _ => {
            errors.push(
                "[IRP-JWT] cannot compute expected IRN: Invoice missing SellerDtls.Gstin or DocDtls.{Typ,No,Dt}"
                    .into(),
            );
            None
        }
    };

    // Require BOTH `envelope["Irn"]` and `invoice_doc["Irn"]` to be present and equal `computed_irn`.
    let env_irn = match envelope.get("Irn").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Some(s),
        _ => {
            errors.push("[IRP-JWT] envelope missing non-empty string 'Irn'".into());
            None
        }
    };
    let inv_irn = match invoice_doc.get("Irn").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Some(s),
        _ => {
            errors.push(
                "[IRP-JWT] registered envelope Invoice.Irn is missing or null (must equal computed SHA-256 IRN)"
                    .into(),
            );
            None
        }
    };

    if let Some(ref expected_irn) = computed_irn {
        if let Some(actual_env_irn) = env_irn
            && !actual_env_irn.eq_ignore_ascii_case(expected_irn)
        {
            errors.push(format!(
                "[IRP-JWT] envelope Irn '{actual_env_irn}' != recomputed SHA-256 IRN '{expected_irn}'"
            ));
        }
        if let Some(actual_inv_irn) = inv_irn
            && !actual_inv_irn.eq_ignore_ascii_case(expected_irn)
        {
            errors.push(format!(
                "[IRP-JWT] Invoice.Irn '{actual_inv_irn}' != recomputed SHA-256 IRN '{expected_irn}'"
            ));
        }
    }

    let pubkey_pem_str = match envelope.get("PublicKeyPem").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => p,
        _ => {
            errors.push("[IRP-JWT] envelope missing PublicKeyPem for RS256 verification".into());
            return;
        }
    };
    let pubkey_pem = pubkey_pem_str.as_bytes();

    if let Ok(default_creds) = default_nic_irp_credentials() {
        let norm_env: String = pubkey_pem_str
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let norm_default: String = String::from_utf8_lossy(&default_creds.public_key_pem)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if norm_env != norm_default {
            warnings.push(
                "[IRP-JWT-Trust] RS256 JWTs verified against envelope-embedded PublicKeyPem, which is not pinned to the active trusted NIC IRP public key"
                    .into(),
            );
        }
    }

    // Verify SignedInvoice JWT
    match envelope.get("SignedInvoice").and_then(Value::as_str) {
        Some(jwt) => match verify_rs256_jwt(jwt, pubkey_pem) {
            Ok(claims) => {
                let claim_irn = claims.get("Irn").and_then(Value::as_str);
                match (&computed_irn, claim_irn) {
                    (Some(exp), Some(actual)) if actual.eq_ignore_ascii_case(exp) => {}
                    _ => errors.push(
                        "[IRP-JWT] SignedInvoice IRN claim does not match recomputed invoice IRN"
                            .into(),
                    ),
                }
                if let Some(data_str) = claims.get("data").and_then(Value::as_str) {
                    match serde_json::from_str::<Value>(data_str) {
                        Ok(signed_doc) if &signed_doc == invoice_doc => {}
                        Ok(_) => errors.push(
                            "[IRP-JWT] SignedInvoice embedded invoice payload differs from envelope Invoice (tampered!)"
                                .into(),
                        ),
                        Err(e) => errors.push(format!(
                            "[IRP-JWT] SignedInvoice data claim is not valid JSON: {e}"
                        )),
                    }
                } else {
                    errors.push("[IRP-JWT] SignedInvoice payload missing 'data' claim".into());
                }
            }
            Err(e) => errors.push(format!("[IRP-JWT] SignedInvoice RS256 verification failed: {e}")),
        },
        None => errors.push("[IRP-JWT] missing SignedInvoice JWT".into()),
    }

    // Verify SignedQRCode JWT and cross-check every financial and document identity claim.
    match envelope.get("SignedQRCode").and_then(Value::as_str) {
        Some(jwt) => match verify_rs256_jwt(jwt, pubkey_pem) {
            Ok(claims) => {
                let claim_irn = claims.get("Irn").and_then(Value::as_str);
                match (&computed_irn, claim_irn) {
                    (Some(exp), Some(actual)) if actual.eq_ignore_ascii_case(exp) => {}
                    _ => errors.push(
                        "[IRP-JWT] SignedQRCode IRN claim does not match recomputed invoice IRN"
                            .into(),
                    ),
                }
                if claims.get("SellerGstin").and_then(Value::as_str) != seller_gstin
                    || seller_gstin.is_none()
                {
                    errors.push("[IRP-JWT] SignedQRCode SellerGstin mismatch".into());
                }
                if claims.get("BuyerGstin").and_then(Value::as_str) != buyer_gstin
                    || buyer_gstin.is_none()
                {
                    errors.push("[IRP-JWT] SignedQRCode BuyerGstin mismatch".into());
                }
                if claims.get("DocTyp").and_then(Value::as_str) != doc_typ || doc_typ.is_none() {
                    errors.push("[IRP-JWT] SignedQRCode DocTyp mismatch".into());
                }
                if claims.get("DocNo").and_then(Value::as_str) != doc_no || doc_no.is_none() {
                    errors.push("[IRP-JWT] SignedQRCode DocNo mismatch".into());
                }
                if claims.get("DocDt").and_then(Value::as_str) != doc_dt || doc_dt.is_none() {
                    errors.push("[IRP-JWT] SignedQRCode DocDt mismatch".into());
                }

                // TotInvVal financial reconciliation
                let expected_tot = json_to_dec(invoice_doc.pointer("/ValDtls/TotInvVal"));
                let qr_tot = json_to_dec(claims.get("TotInvVal"));
                match (expected_tot, qr_tot) {
                    (Some(exp), Some(act)) if round_tax(exp, 2) == round_tax(act, 2) => {}
                    (exp, act) => errors.push(format!(
                        "[IRP-JWT] SignedQRCode TotInvVal ({act:?}) != Invoice ValDtls.TotInvVal ({exp:?})"
                    )),
                }

                // ItemCnt & MainHsnCode reconciliation
                let items = invoice_doc.get("ItemList").and_then(Value::as_array);
                let expected_item_cnt = items.map(|a| a.len() as u64);
                let qr_item_cnt = claims.get("ItemCnt").and_then(Value::as_u64);
                if expected_item_cnt.is_none() || qr_item_cnt != expected_item_cnt {
                    errors.push(format!(
                        "[IRP-JWT] SignedQRCode ItemCnt ({qr_item_cnt:?}) != Invoice ItemList length ({expected_item_cnt:?})"
                    ));
                }
                let expected_main_hsn = items
                    .and_then(|a| a.first())
                    .and_then(|i| i.get("HsnCd"))
                    .and_then(Value::as_str);
                let qr_main_hsn = claims.get("MainHsnCode").and_then(Value::as_str);
                if expected_main_hsn.is_none() || qr_main_hsn != expected_main_hsn {
                    errors.push(format!(
                        "[IRP-JWT] SignedQRCode MainHsnCode ({qr_main_hsn:?}) != Invoice ItemList[0].HsnCd ({expected_main_hsn:?})"
                    ));
                }
            }
            Err(e) => errors.push(format!("[IRP-JWT] SignedQRCode RS256 verification failed: {e}")),
        },
        None => errors.push("[IRP-JWT] missing SignedQRCode JWT".into()),
    }
}

// ============================================================================
// RS256 JWT Signing & Verification via OpenSSL RSA-2048
// ============================================================================

/// Creates a real RS256 JWS compact JWT (`header.payload.signature`) signed with OpenSSL RSA-SHA256.
pub fn sign_rs256_jwt(payload: &Value, creds: &RsaX509Credentials) -> ErpResult<String> {
    let header_json = serde_json::to_vec(&json!({
        "alg": "RS256",
        "typ": "JWT"
    }))
    .map_err(|e| ErpError::Storage(format!("JWT header serialization error: {e}")))?;
    let payload_json = serde_json::to_vec(payload)
        .map_err(|e| ErpError::Storage(format!("JWT payload serialization error: {e}")))?;

    let header_b64 = BASE64URL.encode(header_json);
    let payload_b64 = BASE64URL.encode(payload_json);
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig_b64 = creds.sign_rs256_base64url(signing_input.as_bytes())?;

    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Verifies an RS256 JWT signature via OpenSSL RSA-SHA256 against `public_key_pem` and returns
/// the decoded JSON payload claims on success.
pub fn verify_rs256_jwt(jwt: &str, public_key_pem: &[u8]) -> ErpResult<Value> {
    let mut parts = jwt.trim().split('.');
    let header_b64 = parts
        .next()
        .ok_or_else(|| ErpError::Validation("malformed JWT: missing header".into()))?;
    let payload_b64 = parts
        .next()
        .ok_or_else(|| ErpError::Validation("malformed JWT: missing payload".into()))?;
    let sig_b64 = parts
        .next()
        .ok_or_else(|| ErpError::Validation("malformed JWT: missing signature".into()))?;
    if parts.next().is_some() {
        return Err(ErpError::Validation(
            "malformed JWT: expected exactly 3 dot-separated segments".into(),
        ));
    }

    let header_bytes = BASE64URL
        .decode(header_b64)
        .map_err(|e| ErpError::Validation(format!("invalid JWT header base64url: {e}")))?;
    let header: Value = serde_json::from_slice(&header_bytes)
        .map_err(|e| ErpError::Validation(format!("invalid JWT header JSON: {e}")))?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(ErpError::Validation(format!(
            "unsupported JWT alg {:?}, expected RS256",
            header.get("alg")
        )));
    }

    let sig_bytes = BASE64URL
        .decode(sig_b64)
        .map_err(|e| ErpError::Validation(format!("invalid JWT signature base64url: {e}")))?;

    let signing_input = format!("{header_b64}.{payload_b64}");
    let verified = verify_with_pubkey_pem(
        signing_input.as_bytes(),
        &sig_bytes,
        public_key_pem,
        DigestAlgorithm::Sha256,
    )?;
    if !verified {
        return Err(ErpError::Validation(
            "JWT RS256 cryptographic signature verification failed".into(),
        ));
    }

    let payload_bytes = BASE64URL
        .decode(payload_b64)
        .map_err(|e| ErpError::Validation(format!("invalid JWT payload base64url: {e}")))?;
    serde_json::from_slice(&payload_bytes)
        .map_err(|e| ErpError::Validation(format!("invalid JWT payload JSON: {e}")))
}

// ============================================================================
// Mock NIC IRP Transport (`SignedInvoice` + `SignedQRCode` RS256 JWTs)
// ============================================================================

fn default_nic_irp_credentials() -> ErpResult<&'static RsaX509Credentials> {
    static IRP_CREDS: OnceLock<RsaX509Credentials> = OnceLock::new();
    if let Some(c) = IRP_CREDS.get() {
        return Ok(c);
    }
    let creds = RsaX509Credentials::generate_rsa2048(
        "NIC-IRP-EINVOICE-TEST-CA",
        "National Informatics Centre Test IRP",
        "IN",
        Some("0x4e49434952503031"),
    )?;
    let _ = IRP_CREDS.set(creds);
    Ok(IRP_CREDS.get().expect("initialized NIC IRP credentials"))
}

/// NIC IRP registration response envelope containing real RS256 JWTs (`SignedInvoice`, `SignedQRCode`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NicIrpRegisteredEnvelope {
    #[serde(rename = "AckNo")]
    pub ack_no: u64,
    #[serde(rename = "AckDt")]
    pub ack_dt: String,
    #[serde(rename = "Irn")]
    pub irn: String,
    #[serde(rename = "Status")]
    pub status: String,
    #[serde(rename = "SignedInvoice")]
    pub signed_invoice: String,
    #[serde(rename = "SignedQRCode")]
    pub signed_qr_code: String,
    #[serde(rename = "PublicKeyPem")]
    pub public_key_pem: String,
    #[serde(rename = "Invoice")]
    pub invoice: Value,
}

/// Local deterministic India NIC IRP (Invoice Registration Portal) mock implementing
/// [`EInvoiceTransport`].
///
/// On [`submit`](EInvoiceTransport::submit):
/// 1. Validates the incoming NIC v1.1 e-Invoice JSON against the official vendored NIC JSON Schema
///    and business rules (GSTIN mod-36, exact Decimal tax math, SHA-256 IRN).
/// 2. Computes/confirms the 64-hex `IRN = SHA-256(SellerGstin + DocTyp + DocNo + FinYear)`.
/// 3. Signs BOTH `SignedInvoice` and `SignedQRCode` as genuine RS256 JWTs via OpenSSL RSA-2048.
/// 4. Returns a [`NicIrpRegisteredEnvelope`] JSON artifact validated end-to-end.
#[derive(Debug)]
pub struct MockNicIrpTransport {
    pub custom_irp_creds: Option<RsaX509Credentials>,
    ack_seq: AtomicU64,
}

impl Default for MockNicIrpTransport {
    fn default() -> Self {
        Self {
            custom_irp_creds: None,
            ack_seq: AtomicU64::new(112_610_000_001),
        }
    }
}

impl Clone for MockNicIrpTransport {
    fn clone(&self) -> Self {
        Self {
            custom_irp_creds: self.custom_irp_creds.clone(),
            ack_seq: AtomicU64::new(self.ack_seq.load(Ordering::Relaxed)),
        }
    }
}

impl MockNicIrpTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_credentials(creds: RsaX509Credentials) -> Self {
        Self {
            custom_irp_creds: Some(creds),
            ack_seq: AtomicU64::new(112_610_000_001),
        }
    }

    pub fn active_credentials(&self) -> ErpResult<RsaX509Credentials> {
        if let Some(c) = &self.custom_irp_creds {
            Ok(c.clone())
        } else {
            Ok(default_nic_irp_credentials()?.clone())
        }
    }

    /// Verifies the `SignedQRCode` RS256 JWT inside a registered IRP artifact against this IRP's public key.
    pub fn verify_signed_qr_code(&self, registered_json: &str) -> ErpResult<Value> {
        let env: NicIrpRegisteredEnvelope = serde_json::from_str(registered_json)
            .map_err(|e| ErpError::Validation(format!("invalid IRP envelope JSON: {e}")))?;
        let creds = self.active_credentials()?;
        verify_rs256_jwt(&env.signed_qr_code, &creds.public_key_pem)
    }

    /// Verifies the `SignedInvoice` RS256 JWT inside a registered IRP artifact against this IRP's public key.
    pub fn verify_signed_invoice(&self, registered_json: &str) -> ErpResult<Value> {
        let env: NicIrpRegisteredEnvelope = serde_json::from_str(registered_json)
            .map_err(|e| ErpError::Validation(format!("invalid IRP envelope JSON: {e}")))?;
        let creds = self.active_credentials()?;
        verify_rs256_jwt(&env.signed_invoice, &creds.public_key_pem)
    }
}

impl EInvoiceTransport for MockNicIrpTransport {
    fn name(&self) -> &str {
        "in-mock-nic-irp-v1.1"
    }

    fn submit(&self, mut artifact: ComplianceArtifact) -> ErpResult<ComplianceArtifact> {
        let raw_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("IN e-Invoice JSON is not valid UTF-8: {e}")))?;

        let mut invoice_doc: Value = serde_json::from_str(raw_str)
            .map_err(|e| ErpError::Validation(format!("IN e-Invoice is not valid JSON: {e}")))?;

        if invoice_doc.get("SignedInvoice").is_some() {
            return Err(ErpError::Validation(
                "IN e-Invoice artifact is already registered with NIC IRP".into(),
            ));
        }

        // 1. Validate against official NIC v1.1 JSON Schema + GSTIN mod-36 + exact Decimal tax math.
        let validator = nic_v1_1_schema_validator()?;
        let schema_errors: Vec<String> = validator
            .iter_errors(&invoice_doc)
            .map(|e| format!("{}: {}", e.instance_path, e))
            .collect();
        if !schema_errors.is_empty() {
            return Err(ErpError::Validation(format!(
                "NIC IRP rejected e-Invoice (NIC v1.1 schema errors): {}",
                schema_errors.join("; ")
            )));
        }

        let mut biz_errors = Vec::new();
        validate_in_business_rules(&invoice_doc, &mut biz_errors);
        if !biz_errors.is_empty() {
            return Err(ErpError::Validation(format!(
                "NIC IRP rejected e-Invoice: {}",
                biz_errors.join("; ")
            )));
        }

        // 2. Recompute official IRN = SHA-256(SellerGstin + DocTyp + DocNo + FinYear).
        let seller_gstin = invoice_doc
            .pointer("/SellerDtls/Gstin")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let buyer_gstin = invoice_doc
            .pointer("/BuyerDtls/Gstin")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let doc_typ = invoice_doc
            .pointer("/DocDtls/Typ")
            .and_then(Value::as_str)
            .unwrap_or("INV")
            .to_string();
        let doc_no = invoice_doc
            .pointer("/DocDtls/No")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let doc_dt = invoice_doc
            .pointer("/DocDtls/Dt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let parsed_dt = NaiveDate::parse_from_str(&doc_dt, "%d/%m/%Y").map_err(|e| {
            ErpError::Validation(format!("invalid DocDtls.Dt '{doc_dt}': {e}"))
        })?;
        let fin_year = indian_financial_year(parsed_dt);
        let irn = compute_irn(&seller_gstin, &doc_typ, &doc_no, &fin_year);

        if let Some(obj) = invoice_doc.as_object_mut() {
            obj.insert("Irn".into(), json!(irn));
        }

        let tot_inv_val = invoice_doc
            .pointer("/ValDtls/TotInvVal")
            .cloned()
            .unwrap_or_else(|| json!(0.0));
        let items = invoice_doc
            .get("ItemList")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let item_cnt = items.len();
        let main_hsn = items
            .first()
            .and_then(|i| i.get("HsnCd"))
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_HSN_CODE)
            .to_string();

        // 3. Mint AckNo, AckDt, and sign RS256 JWTs (`SignedInvoice` & `SignedQRCode`).
        let creds = self.active_credentials()?;
        let ack_no = self.ack_seq.fetch_add(1, Ordering::Relaxed);
        let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).expect("valid IST offset");
        let ack_dt = Utc::now()
            .with_timezone(&ist)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let canonical_invoice_str = serde_json::to_string(&invoice_doc)
            .map_err(|e| ErpError::Storage(format!("failed to serialize invoice for JWT: {e}")))?;

        let signed_invoice_claims = json!({
            "iss": "NIC-IRP",
            "AckNo": ack_no,
            "AckDt": ack_dt,
            "Irn": irn,
            "data": canonical_invoice_str
        });
        let signed_invoice_jwt = sign_rs256_jwt(&signed_invoice_claims, &creds)?;

        let qr_claims = json!({
            "SellerGstin": seller_gstin,
            "BuyerGstin": buyer_gstin,
            "DocNo": doc_no,
            "DocTyp": doc_typ,
            "DocDt": doc_dt,
            "TotInvVal": tot_inv_val,
            "ItemCnt": item_cnt,
            "MainHsnCode": main_hsn,
            "Irn": irn,
            "IrnDt": ack_dt
        });
        let signed_qr_jwt = sign_rs256_jwt(&qr_claims, &creds)?;

        let pubkey_pem_str = String::from_utf8(creds.public_key_pem.clone())
            .map_err(|e| ErpError::Storage(format!("non-UTF8 public key PEM: {e}")))?;

        let envelope = NicIrpRegisteredEnvelope {
            ack_no,
            ack_dt,
            irn: irn.clone(),
            status: "ACT".into(),
            signed_invoice: signed_invoice_jwt,
            signed_qr_code: signed_qr_jwt.clone(),
            public_key_pem: pubkey_pem_str,
            invoice: invoice_doc,
        };

        let envelope_bytes = serde_json::to_vec_pretty(&envelope)
            .map_err(|e| ErpError::Storage(format!("failed to serialize IRP envelope: {e}")))?;

        artifact.format = "in-gst-einvoice-1.1-irp-signed-json".into();
        artifact.filename = format!("IRN-{}.json", &irn[..16]);
        artifact.content = envelope_bytes;
        artifact.fiscal_uuid = Some(irn);
        artifact.digital_signature = Some(signed_qr_jwt);

        let report = InGstPack::new().validate_artifact(&artifact)?;
        if !report.valid {
            return Err(ErpError::Validation(format!(
                "NIC IRP registered artifact failed self-validation: {}",
                report.errors.join("; ")
            )));
        }
        artifact.validation = Some(report);
        Ok(artifact)
    }
}

// ============================================================================
// Formatting & Numeric Helpers
// ============================================================================

fn parse_indian_pin(raw: &str) -> ErpResult<u64> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() != 6 || digits.starts_with('0') {
        return Err(ErpError::Validation(format!(
            "invalid Indian PIN code '{raw}': must be 6 digits in 100000..=999999"
        )));
    }
    digits
        .parse::<u64>()
        .map_err(|e| ErpError::Validation(format!("invalid Indian PIN '{raw}': {e}")))
}

fn format_nic_doc_no(series: &str, folio: &str) -> ErpResult<String> {
    let raw = if series.trim().is_empty() {
        folio.trim().to_string()
    } else {
        format!("{}/{}", series.trim(), folio.trim())
    };
    let mut cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '/' || *c == '-')
        .collect();
    // NIC schema pattern: ^([a-zA-Z1-9]{1}[a-zA-Z0-9/-]{0,15})$
    while cleaned.starts_with('0') || cleaned.starts_with('/') || cleaned.starts_with('-') {
        cleaned.remove(0);
    }
    if cleaned.is_empty() {
        cleaned = "INV/1".into();
    }
    cleaned.truncate(16);
    Ok(cleaned)
}

fn sanitize_nic_text(raw: &str, min_len: usize, max_len: usize, fallback: &str) -> String {
    let filtered: String = raw.chars().filter(|&c| c != '"' && c != '\\').collect();
    let cleaned: String = filtered
        .trim()
        .chars()
        .take(max_len)
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.chars().count() < min_len {
        fallback.chars().take(max_len).collect()
    } else {
        cleaned
    }
}

fn is_valid_nic_email(raw: &str) -> bool {
    let s = raw.trim();
    if s.len() < 6 || s.len() > 100 {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '.' | '-'))
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

fn serialize_in_gst_decimal(d: Decimal, max_dp: u32) -> ErpResult<(Decimal, Value)> {
    let rounded = round_tax(d, max_dp).normalize();
    let num_val = dec_to_json_number(rounded)?;
    let effective = json_to_dec(Some(&num_val)).ok_or_else(|| {
        ErpError::Validation(format!(
            "failed to round-trip JSON number from Decimal {rounded}"
        ))
    })?;
    Ok((effective, num_val))
}

fn dec_to_json_number(d: Decimal) -> ErpResult<Value> {
    let f = d
        .to_f64()
        .ok_or_else(|| ErpError::Validation(format!("cannot convert Decimal {d} to JSON number")))?;
    serde_json::Number::from_f64(f)
        .map(Value::Number)
        .ok_or_else(|| ErpError::Validation(format!("non-finite JSON number from {d}")))
}

fn json_to_dec(val: Option<&Value>) -> Option<Decimal> {
    let v = val?;
    let d = match v {
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok()?,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.contains(['e', 'E']) {
                return None;
            }
            Decimal::from_str(trimmed).ok()?
        }
        _ => return None,
    };
    if d.normalize().scale() > 8 {
        return None;
    }
    Some(d)
}
