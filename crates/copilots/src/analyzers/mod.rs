//! Deterministic tenant analyzers for shortage planning, invoice three-way match, and SAP audits.

pub mod invoice_match;
pub mod sap_audit;
pub mod shortage;

use bomcad_erp_core::{Currency, ErpError, ErpResult};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::Value;

pub use invoice_match::{
    InvoiceMatchAnalyzerInput, InvoiceMatchAnalyzerOutput, run_invoice_match_analyzer,
};
pub use sap_audit::{SapAuditAnalyzerInput, SapAuditAnalyzerOutput, run_sap_audit_analyzer};
pub use shortage::{
    CallerExpediteQuoteInput, CallerSubstituteInput, ShortageAnalyzerInput, ShortageAnalyzerOutput,
    run_shortage_analyzer,
};

pub(crate) fn parse_opt_date(raw: Option<&str>, field: &str) -> ErpResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                ErpError::Validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

pub(crate) fn parse_opt_decimal(raw: Option<&Value>, field: &str) -> ErpResult<Option<Decimal>> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => s
            .trim()
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ErpError::Validation(format!("invalid decimal '{s}' for '{field}'"))),
        Some(Value::Number(n)) => n
            .to_string()
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ErpError::Validation(format!("invalid number '{n}' for '{field}'"))),
        Some(_) => Err(ErpError::Validation(format!(
            "invalid numeric value for '{field}'"
        ))),
    }
}

pub(crate) fn parse_currency_str(raw: Option<&str>, default: Currency) -> Currency {
    match raw.map(str::trim).unwrap_or("").to_ascii_uppercase().as_str() {
        "USD" => Currency::USD,
        "EUR" => Currency::EUR,
        "MXN" => Currency::MXN,
        "GBP" => Currency::GBP,
        "CAD" => Currency::CAD,
        "JPY" => Currency::JPY,
        "CHF" => Currency::CHF,
        _ => default,
    }
}

pub(crate) fn sanitize_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch.to_ascii_uppercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_matches(['_', '-']).to_string()
}
