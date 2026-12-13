//! US destination-based multi-state sales tax compliance pack (`jurisdiction_code = "US"`).
//!
//! Features:
//! - Multi-state physical & economic nexus registry ([`NexusConfig`])
//! - CSV jurisdiction rate-table loader ([`UsRateTable`]) pre-loaded with Omaha/NE, Austin/TX,
//!   San Jose/CA, Chicago/IL, Detroit/MI, and New York/NY
//! - Buyer exemption certificate validation (resale, industrial manufacturing, direct-pay, etc.)
//! - Destination-based line tax calculation with shipping/freight taxability rules
//! - Structured period sales tax return aggregator ([`UsSalesTaxReturn`])
//! - Canonical JSON compliance artifact generation and strict validation.

use std::collections::BTreeMap;
use std::io::Read;

use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, ErpError, ErpResult, InvoiceKind,
    TaxBreakdownLine, TaxCalculationResult, TaxInvoice, ValidationReport,
};
use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::xml_util::{checked_add_dec, checked_mul_dec, checked_sum_dec, round_tax};

/// Built-in default US rate table CSV covering key industrial & commercial hubs.
pub const DEFAULT_US_RATE_TABLE_CSV: &str = "\
state,county,city,zip_prefix,state_rate,county_rate,city_rate,special_rate,shipping_taxable
NE,Douglas,Omaha,681,0.0550,0.0000,0.0150,0.0000,true
TX,Travis,Austin,787,0.0625,0.0000,0.0100,0.0100,true
CA,Santa Clara,San Jose,951,0.0600,0.0025,0.0100,0.02125,false
IL,Cook,Chicago,606,0.0625,0.0175,0.0125,0.0100,false
MI,Wayne,Detroit,482,0.0600,0.0000,0.0000,0.0000,false
NY,New York,New York,100,0.0400,0.0000,0.0450,0.00375,true
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NexusType {
    Physical,
    Economic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateNexus {
    pub state: String,
    pub nexus_type: NexusType,
    pub registration_id: String,
    pub effective_from: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_until: Option<NaiveDate>,
}

/// Multi-state sales tax nexus registry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NexusConfig {
    states: BTreeMap<String, StateNexus>,
}

impl NexusConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_nexus(&mut self, mut nexus: StateNexus) -> ErpResult<()> {
        let code = normalize_us_state(&nexus.state)?;
        if nexus.registration_id.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "nexus registration_id for state {code} cannot be empty"
            )));
        }
        nexus.state = code.clone();
        self.states.insert(code, nexus);
        Ok(())
    }

    pub fn get_nexus(&self, state: &str, on_date: NaiveDate) -> Option<&StateNexus> {
        let code = state.trim().to_ascii_uppercase();
        let entry = self.states.get(&code)?;
        if on_date < entry.effective_from {
            return None;
        }
        if let Some(until) = entry.effective_until {
            if on_date > until {
                return None;
            }
        }
        Some(entry)
    }

    pub fn has_nexus(&self, state: &str, on_date: NaiveDate) -> bool {
        self.get_nexus(state, on_date).is_some()
    }

    pub fn registered_states(&self) -> Vec<&StateNexus> {
        self.states.values().collect()
    }
}

/// A single destination jurisdiction sales tax rate record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsTaxRateEntry {
    pub state: String,
    pub county: String,
    pub city: String,
    pub zip_prefix: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub state_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub county_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub city_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub special_rate: Decimal,
    pub shipping_taxable: bool,
}

impl UsTaxRateEntry {
    pub fn combined_rate(&self) -> Decimal {
        self.state_rate + self.county_rate + self.city_rate + self.special_rate
    }
}

/// Destination-based US sales tax rate table loaded from CSV.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsRateTable {
    entries: Vec<UsTaxRateEntry>,
}

impl UsRateTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads the built-in rate table covering NE, TX, CA, IL, MI, and NY hubs.
    pub fn with_default_hubs() -> Self {
        Self::from_csv_str(DEFAULT_US_RATE_TABLE_CSV)
            .expect("built-in DEFAULT_US_RATE_TABLE_CSV must be valid")
    }

    pub fn from_csv_str(csv_data: &str) -> ErpResult<Self> {
        Self::from_csv_reader(csv_data.as_bytes())
    }

    pub fn from_csv_reader<R: Read>(reader: R) -> ErpResult<Self> {
        let mut rdr = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_reader(reader);
        let mut entries = Vec::new();
        for (idx, record) in rdr.deserialize::<UsTaxRateEntry>().enumerate() {
            let mut row = record.map_err(|e| {
                ErpError::Validation(format!("invalid US tax rate CSV row {}: {e}", idx + 2))
            })?;
            row.state = normalize_us_state(&row.state)?;
            if row.state_rate < Decimal::ZERO
                || row.county_rate < Decimal::ZERO
                || row.city_rate < Decimal::ZERO
                || row.special_rate < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "negative tax rate in CSV row {} for {}, {}",
                    idx + 2,
                    row.city,
                    row.state
                )));
            }
            if row.combined_rate() > Decimal::new(25, 2) {
                return Err(ErpError::Validation(format!(
                    "unreasonable combined tax rate {} in CSV row {}",
                    row.combined_rate(),
                    idx + 2
                )));
            }
            entries.push(row);
        }
        Ok(Self { entries })
    }

    pub fn add_entry(&mut self, mut entry: UsTaxRateEntry) -> ErpResult<()> {
        entry.state = normalize_us_state(&entry.state)?;
        self.entries.push(entry);
        Ok(())
    }

    pub fn entries(&self) -> &[UsTaxRateEntry] {
        &self.entries
    }

    /// Resolves destination tax rate by:
    /// 1. Exact 5-digit ZIP + state
    /// 2. Longest matching ZIP prefix + state
    /// 3. Case-insensitive city + state
    /// 4. State-only fallback (first matching state entry)
    pub fn lookup(&self, state: &str, city: &str, postal_code: &str) -> Option<&UsTaxRateEntry> {
        let st = state.trim().to_ascii_uppercase();
        let zip5: String = postal_code
            .chars()
            .filter(|c| c.is_ascii_digit())
            .take(5)
            .collect();
        let city_norm = city.trim().to_ascii_lowercase();

        // 1 & 2: Longest ZIP prefix match in state
        if !zip5.is_empty() {
            if let Some(best) = self
                .entries
                .iter()
                .filter(|e| e.state == st && !e.zip_prefix.is_empty() && zip5.starts_with(&e.zip_prefix))
                .max_by_key(|e| e.zip_prefix.len())
            {
                return Some(best);
            }
        }

        // 3: Exact city + state
        if !city_norm.is_empty() {
            if let Some(e) = self
                .entries
                .iter()
                .find(|e| e.state == st && e.city.to_ascii_lowercase() == city_norm)
            {
                return Some(e);
            }
        }

        // 4: State fallback
        self.entries.iter().find(|e| e.state == st)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExemptionKind {
    Resale,
    IndustrialManufacturing,
    DirectPay,
    Government,
    NonProfit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExemptionCertificate {
    pub certificate_id: String,
    pub buyer_tax_id: String,
    pub kind: ExemptionKind,
    /// Empty list means multi-state blanket certificate (e.g., MTC Uniform Certificate);
    /// non-empty list restricts validity to the listed 2-letter US state codes.
    pub states: Vec<String>,
    pub valid_from: NaiveDate,
    pub valid_until: NaiveDate,
    pub description: String,
}

impl ExemptionCertificate {
    pub fn is_valid_for(&self, buyer_tax_id: &str, state: &str, on_date: NaiveDate) -> bool {
        if on_date < self.valid_from || on_date > self.valid_until {
            return false;
        }
        let norm_buyer = buyer_tax_id.trim().to_ascii_uppercase();
        let norm_cert_buyer = self.buyer_tax_id.trim().to_ascii_uppercase();
        if !norm_cert_buyer.is_empty() && norm_buyer != norm_cert_buyer {
            return false;
        }
        if self.states.is_empty() {
            return true;
        }
        let st = state.trim().to_ascii_uppercase();
        self.states.iter().any(|s| s.eq_ignore_ascii_case(&st))
    }
}

/// Structured US sales tax return line for a single state/local jurisdiction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsJurisdictionFilingLine {
    pub state: String,
    pub county: String,
    pub city: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub exempt_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub taxable_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub state_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub county_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub city_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub special_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_due: Decimal,
    pub invoice_count: u64,
}

/// Structured multi-state US sales tax filing report for a reporting period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsSalesTaxReturn {
    pub company: CompanyCode,
    pub period: String,
    pub currency: Currency,
    pub lines: Vec<UsJurisdictionFilingLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_exempt_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_out_of_nexus_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_taxable_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_due: Decimal,
}

fn default_invoice_kind() -> InvoiceKind {
    InvoiceKind::Standard
}

fn is_standard_invoice_kind(kind: &InvoiceKind) -> bool {
    *kind == InvoiceKind::Standard
}

/// JSON artifact emitted by [`UsSalesTaxPack::generate_einvoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsSalesTaxArtifact {
    pub schema_version: String,
    pub invoice_id: String,
    #[serde(
        default = "default_invoice_kind",
        skip_serializing_if = "is_standard_invoice_kind"
    )]
    pub invoice_kind: InvoiceKind,
    pub company: CompanyCode,
    pub issue_date: NaiveDate,
    pub currency: Currency,
    pub seller_legal_name: String,
    pub seller_ein: String,
    pub buyer_legal_name: String,
    pub buyer_tax_id: String,
    pub ship_to_country: String,
    pub ship_to_state: String,
    pub ship_to_city: String,
    pub ship_to_postal_code: String,
    pub nexus_applicable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus_registration_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exempt_reason: Option<String>,
    pub breakdown: Vec<TaxBreakdownLine>,
    pub line_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
    pub sha256_digest: String,
}

/// US destination-based sales tax compliance pack.
#[derive(Debug, Clone)]
pub struct UsSalesTaxPack {
    pub nexus: NexusConfig,
    pub rates: UsRateTable,
    exemptions: BTreeMap<String, ExemptionCertificate>,
}

impl UsSalesTaxPack {
    pub fn new(nexus: NexusConfig, rates: UsRateTable) -> Self {
        Self {
            nexus,
            rates,
            exemptions: BTreeMap::new(),
        }
    }

    /// Creates a pack pre-loaded with the default 6-hub US CSV rate table and the given nexus config.
    pub fn with_default_rates(nexus: NexusConfig) -> Self {
        Self::new(nexus, UsRateTable::with_default_hubs())
    }

    pub fn register_exemption(&mut self, cert: ExemptionCertificate) -> ErpResult<()> {
        if cert.certificate_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "exemption certificate_id cannot be empty".into(),
            ));
        }
        if cert.valid_until < cert.valid_from {
            return Err(ErpError::Validation(format!(
                "exemption certificate '{}' valid_until precedes valid_from",
                cert.certificate_id
            )));
        }
        let mut normalized = cert;
        for s in &mut normalized.states {
            *s = normalize_us_state(s)?;
        }
        self.exemptions
            .insert(normalized.certificate_id.clone(), normalized);
        Ok(())
    }

    pub fn get_exemption(&self, certificate_id: &str) -> Option<&ExemptionCertificate> {
        self.exemptions.get(certificate_id)
    }

    /// Builds a structured multi-state US sales tax filing report over a slice of calculated invoices.
    pub fn build_filing_return(
        &self,
        company: CompanyCode,
        period: impl Into<String>,
        invoices: &[TaxInvoice],
    ) -> ErpResult<UsSalesTaxReturn> {
        let mut grouped: BTreeMap<(String, String, String), UsJurisdictionFilingLine> =
            BTreeMap::new();
        let mut total_gross = Decimal::ZERO;
        let mut total_exempt = Decimal::ZERO;
        let mut total_out_of_nexus = Decimal::ZERO;
        let mut total_taxable = Decimal::ZERO;
        let mut total_tax_due = Decimal::ZERO;

        for inv in invoices {
            if inv.currency != Currency::USD {
                return Err(ErpError::CurrencyMismatch {
                    expected: Currency::USD,
                    actual: inv.currency,
                });
            }
            let is_credit_note = inv.kind == InvoiceKind::CreditNote;
            let subtotal = if is_credit_note {
                -round_tax(inv.subtotal.abs(), 2)
            } else {
                round_tax(inv.subtotal, 2)
            };
            let tax_total = if is_credit_note {
                -round_tax(inv.tax_total.abs(), 2)
            } else {
                round_tax(inv.tax_total, 2)
            };
            total_gross += subtotal;

            let country = inv.buyer.country_iso2.trim().to_ascii_uppercase();
            if country != "US" {
                total_exempt += subtotal;
                continue;
            }
            let state = normalize_us_state(&inv.buyer.state)?;
            let issue_date = inv.issue_datetime.date_naive();

            if !self.nexus.has_nexus(&state, issue_date) {
                total_out_of_nexus += subtotal;
                continue;
            }

            let rate_entry = self.rates.lookup(&state, &inv.buyer.city, &inv.buyer.postal_code);
            let (county, city) = match rate_entry {
                Some(r) => (r.county.clone(), r.city.clone()),
                None => (String::new(), inv.buyer.city.clone()),
            };

            let key = (state.clone(), county.clone(), city.clone());
            let row = grouped
                .entry(key)
                .or_insert_with(|| UsJurisdictionFilingLine {
                    state: state.clone(),
                    county: county.clone(),
                    city: city.clone(),
                    gross_sales: Decimal::ZERO,
                    exempt_sales: Decimal::ZERO,
                    taxable_sales: Decimal::ZERO,
                    state_tax: Decimal::ZERO,
                    county_tax: Decimal::ZERO,
                    city_tax: Decimal::ZERO,
                    special_tax: Decimal::ZERO,
                    total_tax_due: Decimal::ZERO,
                    invoice_count: 0,
                });

            row.gross_sales += subtotal;
            row.invoice_count += 1;

            if tax_total.is_zero() {
                row.exempt_sales += subtotal;
                total_exempt += subtotal;
            } else {
                let raw_line_taxable: Decimal = inv
                    .lines
                    .iter()
                    .filter(|l| l.tax_rate > Decimal::ZERO)
                    .map(|l| {
                        let lt = if is_credit_note {
                            l.line_total.abs()
                        } else {
                            l.line_total
                        };
                        round_tax(lt, 2)
                    })
                    .sum();
                let line_taxable = if is_credit_note {
                    -raw_line_taxable
                } else {
                    raw_line_taxable
                };
                let line_exempt = subtotal - line_taxable;
                row.taxable_sales += line_taxable;
                row.exempt_sales += line_exempt;
                total_taxable += line_taxable;
                total_exempt += line_exempt;

                if let Some(r) = rate_entry {
                    let s_tax = round_tax(line_taxable * r.state_rate, 2);
                    let co_tax = round_tax(line_taxable * r.county_rate, 2);
                    let ci_tax = round_tax(line_taxable * r.city_rate, 2);
                    let sp_tax = tax_total - s_tax - co_tax - ci_tax;
                    row.state_tax += s_tax;
                    row.county_tax += co_tax;
                    row.city_tax += ci_tax;
                    row.special_tax += sp_tax;
                } else {
                    row.state_tax += tax_total;
                }
                row.total_tax_due += tax_total;
                total_tax_due += tax_total;
            }
        }

        Ok(UsSalesTaxReturn {
            company,
            period: period.into(),
            currency: Currency::USD,
            lines: grouped.into_values().collect(),
            total_gross_sales: round_tax(total_gross, 2),
            total_exempt_sales: round_tax(total_exempt, 2),
            total_out_of_nexus_sales: round_tax(total_out_of_nexus, 2),
            total_taxable_sales: round_tax(total_taxable, 2),
            total_tax_due: round_tax(total_tax_due, 2),
        })
    }

    fn compute_internal(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        if invoice.currency != Currency::USD {
            return Err(ErpError::CurrencyMismatch {
                expected: Currency::USD,
                actual: invoice.currency,
            });
        }
        if invoice.lines.is_empty() {
            return Err(ErpError::Validation(
                "US tax invoice must have at least one line".into(),
            ));
        }

        let issue_date = invoice.issue_datetime.date_naive();
        let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();

        // Normalize negative CreditNote line quantities to canonical positive magnitude
        // (consistent with IT/EU/MX packs) so CreditNotes round-trip cleanly through both
        // generate_einvoice/validate_artifact and build_filing_return.
        if invoice.kind == InvoiceKind::CreditNote {
            for line in &mut invoice.lines {
                if line.quantity.is_sign_negative() {
                    line.quantity = line.quantity.abs();
                }
            }
        }

        // Recalculate exact line totals first.
        let mut subtotal = Decimal::ZERO;
        for line in &mut invoice.lines {
            line.line_total = round_tax(line.quantity * line.unit_price, 2);
            line.withholding_rate = Decimal::ZERO;
            line.withholding_amount = Decimal::ZERO;
            subtotal += line.line_total;
        }
        subtotal = round_tax(subtotal, 2);

        // Case 1: Export outside the US.
        if buyer_country != "US" {
            for line in &mut invoice.lines {
                line.tax_category = "EXPORT".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
            }
            invoice.subtotal = subtotal;
            invoice.tax_total = Decimal::ZERO;
            invoice.withholding_total = Decimal::ZERO;
            invoice.grand_total = subtotal;
            return Ok(TaxCalculationResult {
                jurisdiction: format!("US-EXPORT-{buyer_country}"),
                breakdown: vec![TaxBreakdownLine {
                    jurisdiction: format!("US->{buyer_country}"),
                    tax_type: "SALES_TAX".into(),
                    category: "EXPORT".into(),
                    taxable_base: subtotal,
                    rate: Decimal::ZERO,
                    amount: Decimal::ZERO,
                    reverse_charge: false,
                }],
                total_tax: Decimal::ZERO,
                total_withholding: Decimal::ZERO,
                exempt_reason: Some(format!("Export outside US to {buyer_country}")),
            });
        }

        let dest_state = normalize_us_state(&invoice.buyer.state)?;

        // Case 2: No nexus in destination state.
        if !self.nexus.has_nexus(&dest_state, issue_date) {
            for line in &mut invoice.lines {
                line.tax_category = "NO_NEXUS".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
            }
            invoice.subtotal = subtotal;
            invoice.tax_total = Decimal::ZERO;
            invoice.withholding_total = Decimal::ZERO;
            invoice.grand_total = subtotal;
            return Ok(TaxCalculationResult {
                jurisdiction: format!("US-{dest_state}"),
                breakdown: vec![TaxBreakdownLine {
                    jurisdiction: format!("US-{dest_state}"),
                    tax_type: "SALES_TAX".into(),
                    category: "NO_NEXUS".into(),
                    taxable_base: subtotal,
                    rate: Decimal::ZERO,
                    amount: Decimal::ZERO,
                    reverse_charge: false,
                }],
                total_tax: Decimal::ZERO,
                total_withholding: Decimal::ZERO,
                exempt_reason: Some(format!("No sales tax nexus in state {dest_state}")),
            });
        }

        // Case 3: Buyer exemption certificate check.
        if let Some(cert_id) = invoice.buyer.exemption_certificate.as_deref() {
            let trimmed = cert_id.trim();
            if !trimmed.is_empty() {
                let cert = self.exemptions.get(trimmed).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "exemption certificate '{trimmed}' is not registered in UsSalesTaxPack"
                    ))
                })?;
                if !cert.is_valid_for(&invoice.buyer.tax_id, &dest_state, issue_date) {
                    return Err(ErpError::Validation(format!(
                        "exemption certificate '{trimmed}' is expired, mismatched, or not valid for state {dest_state} on {issue_date}"
                    )));
                }
                for line in &mut invoice.lines {
                    line.tax_category = "EXEMPT".into();
                    line.tax_rate = Decimal::ZERO;
                    line.tax_amount = Decimal::ZERO;
                }
                invoice.subtotal = subtotal;
                invoice.tax_total = Decimal::ZERO;
                invoice.withholding_total = Decimal::ZERO;
                invoice.grand_total = subtotal;
                let reason = format!(
                    "Exempt ({:?}): certificate {} ({})",
                    cert.kind, cert.certificate_id, cert.description
                );
                return Ok(TaxCalculationResult {
                    jurisdiction: format!("US-{dest_state}"),
                    breakdown: vec![TaxBreakdownLine {
                        jurisdiction: format!("US-{dest_state}"),
                        tax_type: "SALES_TAX".into(),
                        category: "EXEMPT".into(),
                        taxable_base: subtotal,
                        rate: Decimal::ZERO,
                        amount: Decimal::ZERO,
                        reverse_charge: false,
                    }],
                    total_tax: Decimal::ZERO,
                    total_withholding: Decimal::ZERO,
                    exempt_reason: Some(reason),
                });
            }
        }

        // Case 4: Taxable destination sale.
        let rate_entry = self
            .rates
            .lookup(&dest_state, &invoice.buyer.city, &invoice.buyer.postal_code)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "no US sales tax rate found for {}, {} {}",
                    invoice.buyer.city, dest_state, invoice.buyer.postal_code
                ))
            })?;

        let combined_rate = rate_entry.combined_rate();
        let mut taxable_base = Decimal::ZERO;
        let mut tax_total = Decimal::ZERO;

        for line in &mut invoice.lines {
            let is_freight = is_shipping_line(line);
            if is_freight && !rate_entry.shipping_taxable {
                line.tax_category = "SHIPPING_EXEMPT".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
            } else {
                line.tax_category = "TAXABLE".into();
                line.tax_rate = combined_rate;
                line.tax_amount = round_tax(line.line_total * combined_rate, 2);
                taxable_base += line.line_total;
                tax_total += line.tax_amount;
            }
        }

        taxable_base = round_tax(taxable_base, 2);
        let state_amt = round_tax(taxable_base * rate_entry.state_rate, 2);
        let county_amt = round_tax(taxable_base * rate_entry.county_rate, 2);
        let city_amt = round_tax(taxable_base * rate_entry.city_rate, 2);
        let special_amt = round_tax(taxable_base * rate_entry.special_rate, 2);

        // Reconcile component rounding penny differences onto the total so breakdown sums exactly.
        let component_sum = state_amt + county_amt + city_amt + special_amt;
        tax_total = round_tax(component_sum, 2);

        // Ensure line tax sum matches breakdown sum cleanly on multi-line rounding if needed.
        let line_tax_sum: Decimal = invoice.lines.iter().map(|l| l.tax_amount).sum();
        if line_tax_sum != tax_total {
            if let Some(last_taxable) = invoice
                .lines
                .iter_mut()
                .rev()
                .find(|l| l.tax_rate > Decimal::ZERO)
            {
                last_taxable.tax_amount = round_tax(last_taxable.tax_amount + (tax_total - line_tax_sum), 2);
            }
        }

        let mut breakdown = Vec::new();
        if rate_entry.state_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}", rate_entry.state),
                tax_type: "STATE_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.state_rate,
                amount: state_amt,
                reverse_charge: false,
            });
        }
        if rate_entry.county_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}-COUNTY-{}", rate_entry.state, rate_entry.county),
                tax_type: "COUNTY_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.county_rate,
                amount: county_amt,
                reverse_charge: false,
            });
        }
        if rate_entry.city_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}-CITY-{}", rate_entry.state, rate_entry.city),
                tax_type: "CITY_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.city_rate,
                amount: city_amt,
                reverse_charge: false,
            });
        }
        if rate_entry.special_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}-SPECIAL-{}", rate_entry.state, rate_entry.city),
                tax_type: "SPECIAL_DISTRICT_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.special_rate,
                amount: special_amt,
                reverse_charge: false,
            });
        }

        invoice.subtotal = subtotal;
        invoice.tax_total = tax_total;
        invoice.withholding_total = Decimal::ZERO;
        invoice.grand_total = round_tax(subtotal + tax_total, 2);

        Ok(TaxCalculationResult {
            jurisdiction: format!("US-{}-{}", rate_entry.state, rate_entry.city),
            breakdown,
            total_tax: tax_total,
            total_withholding: Decimal::ZERO,
            exempt_reason: None,
        })
    }
}

impl CompliancePack for UsSalesTaxPack {
    fn jurisdiction_code(&self) -> &str {
        "US"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        self.compute_internal(invoice)
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let calc = self.compute_internal(&mut calculated)?;

        let issue_date = calculated.issue_datetime.date_naive();
        let dest_state = if calculated.buyer.country_iso2.eq_ignore_ascii_case("US") {
            normalize_us_state(&calculated.buyer.state)?
        } else {
            calculated.buyer.state.clone()
        };
        let nexus_entry = if calculated.buyer.country_iso2.eq_ignore_ascii_case("US") {
            self.nexus.get_nexus(&dest_state, issue_date)
        } else {
            None
        };

        let mut payload = UsSalesTaxArtifact {
            schema_version: "bomcad.us_sales_tax.v1".into(),
            invoice_id: calculated.invoice_id.clone(),
            invoice_kind: calculated.kind,
            company: calculated.company.clone(),
            issue_date,
            currency: calculated.currency,
            seller_legal_name: calculated.seller.legal_name.clone(),
            seller_ein: calculated.seller.tax_id.clone(),
            buyer_legal_name: calculated.buyer.legal_name.clone(),
            buyer_tax_id: calculated.buyer.tax_id.clone(),
            ship_to_country: calculated.buyer.country_iso2.to_ascii_uppercase(),
            ship_to_state: dest_state,
            ship_to_city: calculated.buyer.city.clone(),
            ship_to_postal_code: calculated.buyer.postal_code.clone(),
            nexus_applicable: nexus_entry.is_some(),
            nexus_registration_id: nexus_entry.map(|n| n.registration_id.clone()),
            exemption_certificate_id: calculated.buyer.exemption_certificate.clone(),
            exempt_reason: calc.exempt_reason,
            breakdown: calc.breakdown,
            line_count: calculated.lines.len(),
            subtotal: calculated.subtotal,
            tax_total: calculated.tax_total,
            grand_total: calculated.grand_total,
            sha256_digest: String::new(),
        };

        let digest = compute_us_artifact_digest(&payload)?;
        payload.sha256_digest = digest.clone();

        let content = serde_json::to_vec_pretty(&payload)?;
        let mut artifact = ComplianceArtifact {
            format: "us-sales-tax-json-v1".into(),
            filename: format!("{}-us-sales-tax.json", calculated.invoice_id),
            mime_type: "application/json".into(),
            content,
            fiscal_uuid: None,
            digital_signature: Some(digest),
            validation: None,
        };
        let report = self.validate_artifact(&artifact)?;
        artifact.validation = Some(report);
        Ok(artifact)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();

        if artifact.format != "us-sales-tax-json-v1" {
            errors.push(format!(
                "unexpected US compliance artifact format '{}', expected 'us-sales-tax-json-v1'",
                artifact.format
            ));
        }

        let parsed: UsSalesTaxArtifact = match serde_json::from_slice(&artifact.content) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("invalid US sales tax JSON payload: {e}"));
                return Ok(ValidationReport {
                    valid: false,
                    validator: "us-sales-tax-v1".into(),
                    errors,
                    warnings,
                });
            }
        };

        if parsed.schema_version != "bomcad.us_sales_tax.v1" {
            errors.push(format!("unsupported schema_version '{}'", parsed.schema_version));
        }
        if parsed.currency != Currency::USD {
            errors.push(format!("US sales tax artifact currency must be USD, got {}", parsed.currency));
        }
        if !is_valid_us_ein(&parsed.seller_ein) {
            errors.push(format!(
                "seller EIN '{}' does not match XX-XXXXXXX format",
                parsed.seller_ein
            ));
        }
        if parsed.line_count == 0 {
            errors.push("invoice must contain at least one line".into());
        }
        if parsed.subtotal < Decimal::ZERO || parsed.tax_total < Decimal::ZERO {
            errors.push("subtotal and tax_total cannot be negative".into());
        }
        if let Some(raw_grand) = checked_add_dec(
            parsed.subtotal,
            parsed.tax_total,
            "US-Math",
            "subtotal + tax_total",
            &mut errors,
        ) {
            let expected_grand = round_tax(raw_grand, 2);
            if parsed.grand_total != expected_grand {
                errors.push(format!(
                    "grand_total {} != subtotal ({}) + tax_total ({})",
                    parsed.grand_total, parsed.subtotal, parsed.tax_total
                ));
            }
        }

        for (idx, line) in parsed.breakdown.iter().enumerate() {
            if line.rate < Decimal::ZERO {
                errors.push(format!(
                    "breakdown[{idx}] ({}) has negative tax rate {}",
                    line.jurisdiction, line.rate
                ));
            }
            if line.taxable_base < Decimal::ZERO {
                errors.push(format!(
                    "breakdown[{idx}] ({}) has negative taxable_base {}",
                    line.jurisdiction, line.taxable_base
                ));
            }
            if line.amount < Decimal::ZERO {
                errors.push(format!(
                    "breakdown[{idx}] ({}) has negative tax amount {}",
                    line.jurisdiction, line.amount
                ));
            }
            if let Some(raw_amt) = checked_mul_dec(
                line.taxable_base,
                line.rate,
                "US-Math",
                &format!("breakdown[{idx}] ({}) taxable_base * rate", line.jurisdiction),
                &mut errors,
            ) {
                let expected_amt = round_tax(raw_amt, 2);
                if round_tax(line.amount, 2) != expected_amt {
                    errors.push(format!(
                        "breakdown[{idx}] ({}) amount {} != round(taxable_base {} * rate {}, 2) = {}",
                        line.jurisdiction, line.amount, line.taxable_base, line.rate, expected_amt
                    ));
                }
            }
        }

        if let Some(breakdown_sum) = checked_sum_dec(
            parsed.breakdown.iter().map(|b| b.amount),
            "US-Math",
            "sum(breakdown.amount)",
            &mut errors,
        ) && round_tax(breakdown_sum, 2) != round_tax(parsed.tax_total, 2)
        {
            errors.push(format!(
                "tax breakdown sum {} != tax_total {}",
                breakdown_sum, parsed.tax_total
            ));
        }

        if parsed.tax_total.is_zero() && parsed.exempt_reason.is_none() {
            warnings.push("zero tax applied with no exempt_reason recorded".into());
        }
        if parsed.nexus_applicable && parsed.nexus_registration_id.is_none() {
            errors.push("nexus_applicable is true but nexus_registration_id is missing".into());
        }

        // Verify SHA-256 payload integrity digest.
        let mut without_digest = parsed.clone();
        without_digest.sha256_digest.clear();
        let expected_digest = compute_us_artifact_digest(&without_digest)?;
        if parsed.sha256_digest != expected_digest {
            errors.push(format!(
                "SHA-256 digest mismatch: artifact has '{}', expected '{}'",
                parsed.sha256_digest, expected_digest
            ));
        }

        Ok(ValidationReport {
            valid: errors.is_empty(),
            validator: "us-sales-tax-v1".into(),
            errors,
            warnings,
        })
    }
}

fn compute_us_artifact_digest(artifact: &UsSalesTaxArtifact) -> ErpResult<String> {
    let mut clone = artifact.clone();
    clone.sha256_digest.clear();
    let canonical = serde_json::to_vec(&clone)?;
    let hash = Sha256::digest(&canonical);
    Ok(hex_encode(&hash))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn is_shipping_line(line: &bomcad_erp_core::TaxInvoiceLine) -> bool {
    let cat = line.tax_category.trim().to_ascii_uppercase();
    let part = line.part_id.as_str().trim().to_ascii_uppercase();
    cat == "FREIGHT"
        || cat == "SHIPPING"
        || part.starts_with("FREIGHT")
        || part.starts_with("SHIPPING")
}

/// Validates a US Federal Employer Identification Number (`XX-XXXXXXX`).
pub fn is_valid_us_ein(ein: &str) -> bool {
    let re = Regex::new(r"^\d{2}-\d{7}$").expect("valid EIN regex");
    re.is_match(ein.trim())
}

/// Validates and normalizes a 2-letter US state/territory code.
pub fn normalize_us_state(state: &str) -> ErpResult<String> {
    let code = state.trim().to_ascii_uppercase();
    const VALID_US_STATES: &[&str] = &[
        "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DE", "DC", "FL", "GA", "HI", "ID", "IL", "IN",
        "IA", "KS", "KY", "LA", "ME", "MD", "MA", "MI", "MN", "MS", "MO", "MT", "NE", "NV", "NH",
        "NJ", "NM", "NY", "NC", "ND", "OH", "OK", "OR", "PA", "RI", "SC", "SD", "TN", "TX", "UT",
        "VT", "VA", "WA", "WV", "WI", "WY", "PR",
    ];
    if VALID_US_STATES.contains(&code.as_str()) {
        Ok(code)
    } else {
        Err(ErpError::Validation(format!(
            "invalid US state code: '{state}'"
        )))
    }
}
