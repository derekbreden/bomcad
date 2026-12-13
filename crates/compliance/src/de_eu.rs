//! Germany & EU statutory tax and e-invoicing compliance pack (`jurisdiction_code = "DE"`).
//!
//! Features:
//! - German USt calculation: 19% standard (`S`), 7% reduced (`S`), exempt (`E`)
//! - EU intra-community B2B reverse charge (`0%`, category `AE`, EU VAT ID validation per member
//!   state, mandatory § 13b UStG / Art. 196 EU VAT Directive reverse-charge note)
//! - Non-EU export (`0%`, category `G`, § 4 Nr. 1a UStG export note)
//! - Genuine OASIS UBL 2.1 XML generation for **XRechnung 3.0** and **Peppol BIS Billing 3.0**
//!   (both Invoice 380 and CreditNote 381)
//! - Genuine **GoBD / GDPdU** audit export (`index.xml` referencing `gdpdu-01-08-2002.dtd` +
//!   UTF-8 CSV tables: `journal.csv`, `accounts.csv`, `customers.csv`, `vendors.csv`,
//!   `stock_movements.csv`)
//! - Offline `xmllint` validation against vendored OASIS UBL 2.1 XSDs, EN 16931 / XRechnung /
//!   Peppol ISO Schematron rules, GoBD `gdpdu-01-08-2002.dtd`, plus exact-`Decimal` EN 16931
//!   semantic & arithmetic validation.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as FmtWrite;

use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, ErpError, ErpResult, InvoiceKind,
    JournalEntry, TaxBreakdownLine, TaxCalculationResult, TaxInvoice, ValidationReport,
};
use chrono::NaiveDate;
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::xml_util::{
    checked_add_assign_opt, checked_add_dec, checked_div_dec, checked_mul_dec,
    checked_sub_assign_opt, checked_sub_dec, checked_sum_dec, escape_xml, format_tax_fixed,
    format_unit_price_fixed, round_tax, schemas_dir, validate_dtd, validate_schematron,
    validate_xsd,
};

pub const XRECHNUNG_3_0_CUSTOMIZATION_ID: &str =
    "urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0";
pub const PEPPOL_BIS_3_0_CUSTOMIZATION_ID: &str =
    "urn:cen.eu:en16931:2017#compliant#urn:fdc:peppol.eu:2017:poacc:billing:3.0";
pub const EN16931_PROFILE_ID: &str = "urn:fdc:peppol.eu:2017:poacc:billing:01:1.0";

pub const REVERSE_CHARGE_NOTE: &str =
    "Reverse charge - Steuerschuldnerschaft des Leistungsempfaengers (Sec. 13b UStG / Art. 196 EU VAT Directive 2006/112/EC)";
pub const EXPORT_EXEMPTION_NOTE: &str =
    "Tax-exempt export delivery outside the European Union (Steuerfreie Ausfuhrlieferung gem. Sec. 4 Nr. 1a i.V.m. Sec. 6 UStG)";

/// EU-27 member state ISO 3166-1 alpha-2 country codes.
pub const EU_MEMBER_STATES: &[&str] = &[
    "AT", "BE", "BG", "CY", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GR", "HR", "HU", "IE", "IT",
    "LT", "LU", "LV", "MT", "NL", "PL", "PT", "RO", "SE", "SI", "SK",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EuEInvoiceProfile {
    XRechnung30,
    PeppolBis30,
}

impl EuEInvoiceProfile {
    pub fn customization_id(self) -> &'static str {
        match self {
            Self::XRechnung30 => XRECHNUNG_3_0_CUSTOMIZATION_ID,
            Self::PeppolBis30 => PEPPOL_BIS_3_0_CUSTOMIZATION_ID,
        }
    }

    pub fn format_label(self) -> &'static str {
        match self {
            Self::XRechnung30 => "xrechnung-3.0-ubl-2.1",
            Self::PeppolBis30 => "peppol-bis-3.0-ubl-2.1",
        }
    }
}

/// Seller payment & contact configuration required for EN 16931 / XRechnung 3.0 compliance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeSellerPaymentConfig {
    pub iban: String,
    pub bic: String,
    pub account_name: String,
    pub contact_name: String,
    pub contact_phone: String,
    pub contact_email: String,
    /// Optional forced e-invoice profile; when `None`, domestic DE invoices use XRechnung 3.0 and
    /// cross-border EU/export invoices use Peppol BIS 3.0.
    pub default_profile: Option<EuEInvoiceProfile>,
}

impl Default for DeSellerPaymentConfig {
    fn default() -> Self {
        Self {
            iban: "DE89370400440532013000".into(),
            bic: "COBADEFFXXX".into(),
            account_name: "BOMCAD Precision GmbH".into(),
            contact_name: "Buchhaltung / Accounts Receivable".into(),
            contact_phone: "+49 89 123456-0".into(),
            contact_email: "billing@bomcad-de.example".into(),
            default_profile: None,
        }
    }
}

/// Germany & EU compliance pack (`jurisdiction_code = "DE"`).
#[derive(Debug, Clone)]
pub struct DeEuCompliancePack {
    pub config: DeSellerPaymentConfig,
}

impl Default for DeEuCompliancePack {
    fn default() -> Self {
        Self {
            config: DeSellerPaymentConfig::default(),
        }
    }
}

impl DeEuCompliancePack {
    pub fn new(config: DeSellerPaymentConfig) -> Self {
        Self { config }
    }

    /// Generates an OASIS UBL 2.1 Invoice or CreditNote XML using the requested EN 16931 profile
    /// (`XRechnung30` or `PeppolBis30`) and runs full offline `xmllint` XSD + Schematron + semantic
    /// validation on the result.
    pub fn generate_einvoice_with_profile(
        &self,
        invoice: &TaxInvoice,
        profile: EuEInvoiceProfile,
    ) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let _calc = self.calculate_tax(&mut calculated)?;

        let xml = self.render_ubl_xml(&calculated, profile)?;
        let kind_suffix = match calculated.kind {
            InvoiceKind::CreditNote => "credit-note",
            InvoiceKind::Standard | InvoiceKind::Intercompany => "invoice",
        };
        let mut artifact = ComplianceArtifact {
            format: profile.format_label().into(),
            filename: format!("{}-{kind_suffix}.xml", calculated.invoice_id),
            mime_type: "application/xml".into(),
            content: xml.into_bytes(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        let report = self.validate_artifact(&artifact)?;
        artifact.validation = Some(report);
        Ok(artifact)
    }

    /// Validates a GoBD / GDPdU `index.xml` document offline via `xmllint --dtdvalid gdpdu-01-08-2002.dtd`.
    pub fn validate_gobd_index_xml(&self, index_xml: &[u8]) -> ErpResult<ValidationReport> {
        let de_dir = schemas_dir().join("de");
        let dtd = de_dir.join("gobd").join("gdpdu-01-08-2002.dtd");
        let catalog = de_dir.join("catalog.xml");
        let outcome = validate_dtd(index_xml, &dtd, &catalog)?;
        Ok(ValidationReport {
            valid: outcome.valid,
            validator: "xmllint-dtd:gdpdu-01-08-2002.dtd".into(),
            errors: outcome.errors,
            warnings: Vec::new(),
        })
    }

    /// Generates a full GoBD / GDPdU audit export (`index.xml` + UTF-8 CSV ledger tables) and
    /// validates `index.xml` offline against the official `gdpdu-01-08-2002.dtd`.
    pub fn generate_gobd_export(&self, req: &GobdExportRequest) -> ErpResult<GobdExportBundle> {
        if req.period_to < req.period_from {
            return Err(ErpError::Validation(
                "GoBD export period_to precedes period_from".into(),
            ));
        }

        // Verify every exported journal entry balances cleanly before emitting audit files.
        for je in &req.journal_entries {
            je.validate_balanced()?;
        }

        let mut files = BTreeMap::new();
        files.insert("journal.csv".into(), build_journal_csv(&req.journal_entries)?);
        files.insert("accounts.csv".into(), build_accounts_csv(&req.accounts)?);
        files.insert("customers.csv".into(), build_partners_csv(&req.customers, "customer_id")?);
        files.insert("vendors.csv".into(), build_partners_csv(&req.vendors, "vendor_id")?);
        files.insert(
            "stock_movements.csv".into(),
            build_stock_movements_csv(&req.stock_movements)?,
        );

        let index_xml = build_gobd_index_xml(req);
        let mut report = self.validate_gobd_index_xml(index_xml.as_bytes())?;

        // Cross-check that every table file declared in index.xml exists and has matching column headers.
        let expected_tables = [
            ("journal.csv", 19usize),
            ("accounts.csv", 4usize),
            ("customers.csv", 7usize),
            ("vendors.csv", 7usize),
            ("stock_movements.csv", 13usize),
        ];
        for (filename, expected_cols) in expected_tables {
            match files.get(filename) {
                None => {
                    report.valid = false;
                    report
                        .errors
                        .push(format!("missing GoBD CSV file '{filename}'"));
                }
                Some(csv_text) => {
                    let header_cols = csv_text
                        .lines()
                        .next()
                        .map(|h| h.split(',').count())
                        .unwrap_or(0);
                    if header_cols != expected_cols {
                        report.valid = false;
                        report.errors.push(format!(
                            "GoBD CSV '{filename}' has {header_cols} header columns, expected {expected_cols}"
                        ));
                    }
                }
            }
        }

        Ok(GobdExportBundle {
            index_xml,
            files,
            validation: report,
        })
    }

    fn resolve_profile(&self, invoice: &TaxInvoice) -> EuEInvoiceProfile {
        if let Some(p) = self.config.default_profile {
            return p;
        }
        if invoice.buyer.country_iso2.eq_ignore_ascii_case("DE") {
            EuEInvoiceProfile::XRechnung30
        } else {
            EuEInvoiceProfile::PeppolBis30
        }
    }

    fn render_ubl_xml(
        &self,
        invoice: &TaxInvoice,
        profile: EuEInvoiceProfile,
    ) -> ErpResult<String> {
        let is_credit_note = invoice.kind == InvoiceKind::CreditNote;
        let root_tag = if is_credit_note {
            "CreditNote"
        } else {
            "Invoice"
        };
        let root_ns = if is_credit_note {
            "urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2"
        } else {
            "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2"
        };
        let type_code_tag = if is_credit_note {
            "cbc:CreditNoteTypeCode"
        } else {
            "cbc:InvoiceTypeCode"
        };
        let type_code_val = if is_credit_note { "381" } else { "380" };
        let line_tag = if is_credit_note {
            "cac:CreditNoteLine"
        } else {
            "cac:InvoiceLine"
        };
        let qty_tag = if is_credit_note {
            "cbc:CreditedQuantity"
        } else {
            "cbc:InvoicedQuantity"
        };

        let ccy = invoice.currency.as_str();
        let issue_date = invoice.issue_datetime.date_naive().format("%Y-%m-%d");
        let due_date = invoice.due_date.format("%Y-%m-%d");

        // Group VAT subtotals by (category_code, rate_percent).
        let mut subtotals: BTreeMap<(String, Decimal), (Decimal, Decimal)> = BTreeMap::new();
        for line in &invoice.lines {
            let pct = round_tax(line.tax_rate * Decimal::from(100), 2);
            let entry = subtotals
                .entry((line.tax_category.clone(), pct))
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            entry.0 += round_tax(line.line_total, 2);
        }
        // Recompute category-subtotal VAT per EN 16931 BR-CO-14 / BR-CO-17: round(base * rate, 2).
        for ((_cat, pct), (base, tax_amt)) in &mut subtotals {
            *base = round_tax(*base, 2);
            *tax_amt = round_tax(*base * (*pct / Decimal::from(100)), 2);
        }

        let has_ae = subtotals.keys().any(|(c, _)| c == "AE");
        let has_g = subtotals.keys().any(|(c, _)| c == "G");

        let buyer_ref = invoice
            .buyer_reference
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| invoice.reference_po.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or(&invoice.invoice_id);

        let seller_endpoint = invoice
            .seller
            .electronic_address
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(invoice.seller.email.as_deref())
            .unwrap_or(&self.config.contact_email);
        let seller_scheme = invoice
            .seller
            .electronic_scheme
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("EM");

        let buyer_endpoint = invoice
            .buyer
            .electronic_address
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(invoice.buyer.email.as_deref())
            .unwrap_or("ap@buyer.example");
        let buyer_scheme = invoice
            .buyer
            .electronic_scheme
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("EM");

        let seller_email = invoice
            .seller
            .email
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.config.contact_email);

        let payment_means_code = match invoice.payment_form.trim() {
            "30" | "58" | "59" | "42" | "48" => invoice.payment_form.trim(),
            _ => "58", // SEPA credit transfer
        };

        let mut xml = String::with_capacity(4096);
        xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        let _ = writeln!(
            xml,
            "<{root_tag} xmlns=\"{root_ns}\"\n  xmlns:cac=\"urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2\"\n  xmlns:cbc=\"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\">"
        );
        let _ = writeln!(
            xml,
            "  <cbc:CustomizationID>{}</cbc:CustomizationID>",
            escape_xml(profile.customization_id())
        );
        let _ = writeln!(
            xml,
            "  <cbc:ProfileID>{}</cbc:ProfileID>",
            escape_xml(EN16931_PROFILE_ID)
        );
        let _ = writeln!(xml, "  <cbc:ID>{}</cbc:ID>", escape_xml(&invoice.invoice_id));
        let _ = writeln!(xml, "  <cbc:IssueDate>{issue_date}</cbc:IssueDate>");
        if !is_credit_note {
            let _ = writeln!(xml, "  <cbc:DueDate>{due_date}</cbc:DueDate>");
        }
        let _ = writeln!(xml, "  <{type_code_tag}>{type_code_val}</{type_code_tag}>");
        if has_ae {
            let _ = writeln!(xml, "  <cbc:Note>{}</cbc:Note>", escape_xml(REVERSE_CHARGE_NOTE));
        } else if has_g {
            let _ = writeln!(
                xml,
                "  <cbc:Note>{}</cbc:Note>",
                escape_xml(EXPORT_EXEMPTION_NOTE)
            );
        }
        let _ = writeln!(
            xml,
            "  <cbc:DocumentCurrencyCode>{}</cbc:DocumentCurrencyCode>",
            escape_xml(ccy)
        );
        let _ = writeln!(
            xml,
            "  <cbc:BuyerReference>{}</cbc:BuyerReference>",
            escape_xml(buyer_ref)
        );
        if let Some(po) = invoice.reference_po.as_deref().filter(|s| !s.trim().is_empty()) {
            xml.push_str("  <cac:OrderReference>\n");
            let _ = writeln!(xml, "    <cbc:ID>{}</cbc:ID>", escape_xml(po));
            xml.push_str("  </cac:OrderReference>\n");
        }

        // Seller (AccountingSupplierParty)
        xml.push_str("  <cac:AccountingSupplierParty>\n    <cac:Party>\n");
        let _ = writeln!(
            xml,
            "      <cbc:EndpointID schemeID=\"{}\">{}</cbc:EndpointID>",
            escape_xml(seller_scheme),
            escape_xml(seller_endpoint)
        );
        xml.push_str("      <cac:PartyName>\n");
        let _ = writeln!(
            xml,
            "        <cbc:Name>{}</cbc:Name>",
            escape_xml(&invoice.seller.legal_name)
        );
        xml.push_str("      </cac:PartyName>\n      <cac:PostalAddress>\n");
        let _ = writeln!(
            xml,
            "        <cbc:StreetName>{}</cbc:StreetName>",
            escape_xml(&invoice.seller.street)
        );
        let _ = writeln!(
            xml,
            "        <cbc:CityName>{}</cbc:CityName>",
            escape_xml(&invoice.seller.city)
        );
        let _ = writeln!(
            xml,
            "        <cbc:PostalZone>{}</cbc:PostalZone>",
            escape_xml(&invoice.seller.postal_code)
        );
        xml.push_str("        <cac:Country>\n");
        let _ = writeln!(
            xml,
            "          <cbc:IdentificationCode>{}</cbc:IdentificationCode>",
            escape_xml(&invoice.seller.country_iso2.to_ascii_uppercase())
        );
        xml.push_str("        </cac:Country>\n      </cac:PostalAddress>\n");
        if !invoice.seller.tax_id.trim().is_empty() {
            xml.push_str("      <cac:PartyTaxScheme>\n");
            let _ = writeln!(
                xml,
                "        <cbc:CompanyID>{}</cbc:CompanyID>",
                escape_xml(invoice.seller.tax_id.trim())
            );
            xml.push_str("        <cac:TaxScheme>\n          <cbc:ID>VAT</cbc:ID>\n        </cac:TaxScheme>\n      </cac:PartyTaxScheme>\n");
        }
        xml.push_str("      <cac:PartyLegalEntity>\n");
        let _ = writeln!(
            xml,
            "        <cbc:RegistrationName>{}</cbc:RegistrationName>",
            escape_xml(&invoice.seller.legal_name)
        );
        xml.push_str("      </cac:PartyLegalEntity>\n      <cac:Contact>\n");
        let _ = writeln!(
            xml,
            "        <cbc:Name>{}</cbc:Name>",
            escape_xml(&self.config.contact_name)
        );
        let _ = writeln!(
            xml,
            "        <cbc:Telephone>{}</cbc:Telephone>",
            escape_xml(&self.config.contact_phone)
        );
        let _ = writeln!(
            xml,
            "        <cbc:ElectronicMail>{}</cbc:ElectronicMail>",
            escape_xml(seller_email)
        );
        xml.push_str("      </cac:Contact>\n    </cac:Party>\n  </cac:AccountingSupplierParty>\n");

        // Buyer (AccountingCustomerParty)
        xml.push_str("  <cac:AccountingCustomerParty>\n    <cac:Party>\n");
        let _ = writeln!(
            xml,
            "      <cbc:EndpointID schemeID=\"{}\">{}</cbc:EndpointID>",
            escape_xml(buyer_scheme),
            escape_xml(buyer_endpoint)
        );
        xml.push_str("      <cac:PartyName>\n");
        let _ = writeln!(
            xml,
            "        <cbc:Name>{}</cbc:Name>",
            escape_xml(&invoice.buyer.legal_name)
        );
        xml.push_str("      </cac:PartyName>\n      <cac:PostalAddress>\n");
        let _ = writeln!(
            xml,
            "        <cbc:StreetName>{}</cbc:StreetName>",
            escape_xml(&invoice.buyer.street)
        );
        let _ = writeln!(
            xml,
            "        <cbc:CityName>{}</cbc:CityName>",
            escape_xml(&invoice.buyer.city)
        );
        let _ = writeln!(
            xml,
            "        <cbc:PostalZone>{}</cbc:PostalZone>",
            escape_xml(&invoice.buyer.postal_code)
        );
        xml.push_str("        <cac:Country>\n");
        let _ = writeln!(
            xml,
            "          <cbc:IdentificationCode>{}</cbc:IdentificationCode>",
            escape_xml(&invoice.buyer.country_iso2.to_ascii_uppercase())
        );
        xml.push_str("        </cac:Country>\n      </cac:PostalAddress>\n");
        if !invoice.buyer.tax_id.trim().is_empty() {
            xml.push_str("      <cac:PartyTaxScheme>\n");
            let _ = writeln!(
                xml,
                "        <cbc:CompanyID>{}</cbc:CompanyID>",
                escape_xml(invoice.buyer.tax_id.trim())
            );
            xml.push_str("        <cac:TaxScheme>\n          <cbc:ID>VAT</cbc:ID>\n        </cac:TaxScheme>\n      </cac:PartyTaxScheme>\n");
        }
        xml.push_str("      <cac:PartyLegalEntity>\n");
        let _ = writeln!(
            xml,
            "        <cbc:RegistrationName>{}</cbc:RegistrationName>",
            escape_xml(&invoice.buyer.legal_name)
        );
        xml.push_str("      </cac:PartyLegalEntity>\n    </cac:Party>\n  </cac:AccountingCustomerParty>\n");

        // PaymentMeans (IBAN / BIC)
        xml.push_str("  <cac:PaymentMeans>\n");
        let _ = writeln!(
            xml,
            "    <cbc:PaymentMeansCode>{}</cbc:PaymentMeansCode>",
            escape_xml(payment_means_code)
        );
        let _ = writeln!(
            xml,
            "    <cbc:PaymentID>{}</cbc:PaymentID>",
            escape_xml(&invoice.invoice_id)
        );
        xml.push_str("    <cac:PayeeFinancialAccount>\n");
        let _ = writeln!(xml, "      <cbc:ID>{}</cbc:ID>", escape_xml(&self.config.iban));
        let _ = writeln!(
            xml,
            "      <cbc:Name>{}</cbc:Name>",
            escape_xml(&self.config.account_name)
        );
        xml.push_str("      <cac:FinancialInstitutionBranch>\n");
        let _ = writeln!(xml, "        <cbc:ID>{}</cbc:ID>", escape_xml(&self.config.bic));
        xml.push_str("      </cac:FinancialInstitutionBranch>\n    </cac:PayeeFinancialAccount>\n  </cac:PaymentMeans>\n");

        // PaymentTerms
        if !invoice.payment_terms.trim().is_empty() {
            xml.push_str("  <cac:PaymentTerms>\n");
            let _ = writeln!(
                xml,
                "    <cbc:Note>{}</cbc:Note>",
                escape_xml(&invoice.payment_terms)
            );
            xml.push_str("  </cac:PaymentTerms>\n");
        }

        // TaxTotal & TaxSubtotals
        xml.push_str("  <cac:TaxTotal>\n");
        let _ = writeln!(
            xml,
            "    <cbc:TaxAmount currencyID=\"{}\">{}</cbc:TaxAmount>",
            escape_xml(ccy),
            format_tax_fixed(invoice.tax_total, 2)
        );
        for ((cat, pct), (base, tax_amt)) in &subtotals {
            xml.push_str("    <cac:TaxSubtotal>\n");
            let _ = writeln!(
                xml,
                "      <cbc:TaxableAmount currencyID=\"{}\">{}</cbc:TaxableAmount>",
                escape_xml(ccy),
                format_tax_fixed(*base, 2)
            );
            let _ = writeln!(
                xml,
                "      <cbc:TaxAmount currencyID=\"{}\">{}</cbc:TaxAmount>",
                escape_xml(ccy),
                format_tax_fixed(*tax_amt, 2)
            );
            xml.push_str("      <cac:TaxCategory>\n");
            let _ = writeln!(xml, "        <cbc:ID>{}</cbc:ID>", escape_xml(cat));
            if cat != "O" {
                let _ = writeln!(
                    xml,
                    "        <cbc:Percent>{}</cbc:Percent>",
                    format_tax_fixed(*pct, 2)
                );
            }
            match cat.as_str() {
                "AE" => {
                    xml.push_str("        <cbc:TaxExemptionReasonCode>VATEX-EU-AE</cbc:TaxExemptionReasonCode>\n");
                    let _ = writeln!(
                        xml,
                        "        <cbc:TaxExemptionReason>{}</cbc:TaxExemptionReason>",
                        escape_xml(REVERSE_CHARGE_NOTE)
                    );
                }
                "G" => {
                    xml.push_str("        <cbc:TaxExemptionReasonCode>VATEX-EU-G</cbc:TaxExemptionReasonCode>\n");
                    let _ = writeln!(
                        xml,
                        "        <cbc:TaxExemptionReason>{}</cbc:TaxExemptionReason>",
                        escape_xml(EXPORT_EXEMPTION_NOTE)
                    );
                }
                "E" => {
                    // BR-E-10 allows textual TaxExemptionReason without a code; VATEX-EU-O is
                    // strictly reserved for Category O per PEPPOL-EN16931-P0105.
                    xml.push_str("        <cbc:TaxExemptionReason>Tax-exempt supply pursuant to German UStG</cbc:TaxExemptionReason>\n");
                }
                "O" => {
                    xml.push_str("        <cbc:TaxExemptionReasonCode>VATEX-EU-O</cbc:TaxExemptionReasonCode>\n");
                    xml.push_str("        <cbc:TaxExemptionReason>Not subject to VAT</cbc:TaxExemptionReason>\n");
                }
                _ => {}
            }
            xml.push_str("        <cac:TaxScheme>\n          <cbc:ID>VAT</cbc:ID>\n        </cac:TaxScheme>\n      </cac:TaxCategory>\n    </cac:TaxSubtotal>\n");
        }
        xml.push_str("  </cac:TaxTotal>\n");

        // LegalMonetaryTotal
        xml.push_str("  <cac:LegalMonetaryTotal>\n");
        let _ = writeln!(
            xml,
            "    <cbc:LineExtensionAmount currencyID=\"{}\">{}</cbc:LineExtensionAmount>",
            escape_xml(ccy),
            format_tax_fixed(invoice.subtotal, 2)
        );
        let _ = writeln!(
            xml,
            "    <cbc:TaxExclusiveAmount currencyID=\"{}\">{}</cbc:TaxExclusiveAmount>",
            escape_xml(ccy),
            format_tax_fixed(invoice.subtotal, 2)
        );
        let _ = writeln!(
            xml,
            "    <cbc:TaxInclusiveAmount currencyID=\"{}\">{}</cbc:TaxInclusiveAmount>",
            escape_xml(ccy),
            format_tax_fixed(invoice.grand_total, 2)
        );
        let _ = writeln!(
            xml,
            "    <cbc:PayableAmount currencyID=\"{}\">{}</cbc:PayableAmount>",
            escape_xml(ccy),
            format_tax_fixed(invoice.grand_total, 2)
        );
        xml.push_str("  </cac:LegalMonetaryTotal>\n");

        // Lines
        for line in &invoice.lines {
            let pct = round_tax(line.tax_rate * Decimal::from(100), 2);
            let unit_code = line.unit.un_cefact_code();
            let _ = writeln!(xml, "  <{line_tag}>");
            let _ = writeln!(xml, "    <cbc:ID>{}</cbc:ID>", line.line_no);
            let _ = writeln!(
                xml,
                "    <{qty_tag} unitCode=\"{}\">{}</{qty_tag}>",
                escape_xml(unit_code),
                line.quantity.normalize()
            );
            let _ = writeln!(
                xml,
                "    <cbc:LineExtensionAmount currencyID=\"{}\">{}</cbc:LineExtensionAmount>",
                escape_xml(ccy),
                format_tax_fixed(line.line_total, 2)
            );
            xml.push_str("    <cac:Item>\n");
            let _ = writeln!(
                xml,
                "      <cbc:Description>{}</cbc:Description>",
                escape_xml(&line.description)
            );
            let _ = writeln!(
                xml,
                "      <cbc:Name>{}</cbc:Name>",
                escape_xml(&line.description)
            );
            xml.push_str("      <cac:SellersItemIdentification>\n");
            let _ = writeln!(
                xml,
                "        <cbc:ID>{}</cbc:ID>",
                escape_xml(line.part_id.as_str())
            );
            xml.push_str("      </cac:SellersItemIdentification>\n      <cac:ClassifiedTaxCategory>\n");
            let _ = writeln!(
                xml,
                "        <cbc:ID>{}</cbc:ID>",
                escape_xml(&line.tax_category)
            );
            if line.tax_category != "O" {
                let _ = writeln!(
                    xml,
                    "        <cbc:Percent>{}</cbc:Percent>",
                    format_tax_fixed(pct, 2)
                );
            }
            xml.push_str("        <cac:TaxScheme>\n          <cbc:ID>VAT</cbc:ID>\n        </cac:TaxScheme>\n      </cac:ClassifiedTaxCategory>\n    </cac:Item>\n    <cac:Price>\n");
            let _ = writeln!(
                xml,
                "      <cbc:PriceAmount currencyID=\"{}\">{}</cbc:PriceAmount>",
                escape_xml(ccy),
                format_unit_price_fixed(line.unit_price, 2, 6)
            );
            let _ = writeln!(
                xml,
                "      <cbc:BaseQuantity unitCode=\"{}\">1</cbc:BaseQuantity>",
                escape_xml(unit_code)
            );
            xml.push_str("    </cac:Price>\n");
            let _ = writeln!(xml, "  </{line_tag}>");
        }

        let _ = writeln!(xml, "</{root_tag}>");
        Ok(xml)
    }
}

impl CompliancePack for DeEuCompliancePack {
    fn jurisdiction_code(&self) -> &str {
        "DE"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        if invoice.lines.is_empty() {
            return Err(ErpError::Validation(
                "DE/EU invoice must contain at least one line".into(),
            ));
        }

        let seller_country = invoice.seller.country_iso2.trim().to_ascii_uppercase();
        if seller_country != "DE" {
            return Err(ErpError::Validation(format!(
                "DeEuCompliancePack requires seller country 'DE', got '{seller_country}'"
            )));
        }
        validate_eu_vat_id(&invoice.seller.tax_id, "DE")?;

        let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();
        let buyer_is_de = buyer_country == "DE";
        let buyer_is_eu_other = !buyer_is_de && is_eu_member_state(&buyer_country);

        let mut subtotal = Decimal::ZERO;
        let mut tax_total = Decimal::ZERO;
        let mut grouped: BTreeMap<(String, Decimal), (Decimal, Decimal, bool)> = BTreeMap::new();
        let mut exempt_reason: Option<String> = None;

        if buyer_is_eu_other {
            // EU intra-community B2B supply: validate buyer EU VAT ID if present; reverse charge AE 0%.
            if invoice.buyer.tax_id.trim().is_empty() {
                return Err(ErpError::Validation(format!(
                    "EU intra-community B2B reverse charge to {buyer_country} requires buyer EU VAT ID"
                )));
            }
            validate_eu_vat_id(&invoice.buyer.tax_id, &buyer_country)?;
            exempt_reason = Some(REVERSE_CHARGE_NOTE.into());

            for line in &mut invoice.lines {
                line.line_total = round_tax(line.quantity * line.unit_price, 2);
                line.tax_category = "AE".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;
                subtotal += line.line_total;

                let e = grouped
                    .entry(("AE".into(), Decimal::ZERO))
                    .or_insert((Decimal::ZERO, Decimal::ZERO, true));
                e.0 += line.line_total;
            }
        } else if !buyer_is_de {
            // Non-EU export delivery: category G, 0% VAT.
            exempt_reason = Some(EXPORT_EXEMPTION_NOTE.into());
            for line in &mut invoice.lines {
                line.line_total = round_tax(line.quantity * line.unit_price, 2);
                line.tax_category = "G".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;
                subtotal += line.line_total;

                let e = grouped
                    .entry(("G".into(), Decimal::ZERO))
                    .or_insert((Decimal::ZERO, Decimal::ZERO, false));
                e.0 += line.line_total;
            }
        } else {
            // German domestic supply: 19% standard or 7% reduced (or explicit E exempt).
            let rate_std = Decimal::new(19, 2);
            let rate_red = Decimal::new(7, 2);

            for line in &mut invoice.lines {
                line.line_total = round_tax(line.quantity * line.unit_price, 2);
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;

                let cat_upper = line.tax_category.trim().to_ascii_uppercase();
                let (cat, rate) = if cat_upper == "E" || cat_upper == "EXEMPT" {
                    ("E".to_string(), Decimal::ZERO)
                } else if cat_upper == "O" {
                    ("O".to_string(), Decimal::ZERO)
                } else if cat_upper == "REDUCED"
                    || cat_upper == "S7"
                    || cat_upper == "DE_7"
                    || line.tax_rate == rate_red
                {
                    ("S".to_string(), rate_red)
                } else {
                    ("S".to_string(), rate_std)
                };

                line.tax_category = cat.clone();
                line.tax_rate = rate;
                line.tax_amount = round_tax(line.line_total * rate, 2);
                subtotal += line.line_total;

                let e = grouped
                    .entry((cat, rate))
                    .or_insert((Decimal::ZERO, Decimal::ZERO, false));
                e.0 += line.line_total;
            }

            // EN 16931 calculates VAT per category subtotal: round(sum_base * rate, 2).
            for ((_cat, rate), (base, amt, _rc)) in &mut grouped {
                *base = round_tax(*base, 2);
                *amt = round_tax(*base * *rate, 2);
                tax_total += *amt;
            }
        }

        subtotal = round_tax(subtotal, 2);
        tax_total = round_tax(tax_total, 2);
        invoice.subtotal = subtotal;
        invoice.tax_total = tax_total;
        invoice.withholding_total = Decimal::ZERO;
        invoice.grand_total = round_tax(subtotal + tax_total, 2);

        let breakdown = grouped
            .into_iter()
            .map(|((cat, rate), (base, amt, rc))| TaxBreakdownLine {
                jurisdiction: if buyer_is_de {
                    "DE".into()
                } else {
                    format!("DE->{buyer_country}")
                },
                tax_type: "VAT".into(),
                category: cat,
                taxable_base: round_tax(base, 2),
                rate,
                amount: round_tax(amt, 2),
                reverse_charge: rc,
            })
            .collect();

        Ok(TaxCalculationResult {
            jurisdiction: if buyer_is_de {
                "DE".into()
            } else if buyer_is_eu_other {
                format!("EU-RC-{buyer_country}")
            } else {
                format!("DE-EXPORT-{buyer_country}")
            },
            breakdown,
            total_tax: tax_total,
            total_withholding: Decimal::ZERO,
            exempt_reason,
        })
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        let profile = self.resolve_profile(invoice);
        self.generate_einvoice_with_profile(invoice, profile)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        if artifact.format == "de-gobd-index-xml"
            || artifact.filename.eq_ignore_ascii_case("index.xml")
        {
            return self.validate_gobd_index_xml(&artifact.content);
        }

        let de_dir = schemas_dir().join("de");
        let catalog = de_dir.join("catalog.xml");
        let xml_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("UBL XML is not valid UTF-8: {e}")))?;

        let is_credit_note = inspect_ubl_root_element(xml_str).is_some_and(|(local, ns)| {
            local == "CreditNote"
                || ns.as_deref() == Some("urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2")
        });
        let xsd_name = if is_credit_note {
            "UBL-CreditNote-2.1.xsd"
        } else {
            "UBL-Invoice-2.1.xsd"
        };
        let xsd_path = de_dir.join("ubl").join("maindoc").join(xsd_name);
        let sch_path = de_dir.join("schematron").join("en16931-ubl-xpath1.sch");

        let mut errors = Vec::new();
        let warnings = Vec::new();

        // 1. Official OASIS UBL 2.1 XSD validation via xmllint --nonet
        let xsd_outcome = validate_xsd(&artifact.content, &xsd_path, &catalog)?;
        if !xsd_outcome.valid {
            for err in xsd_outcome.errors {
                errors.push(format!("[XSD] {err}"));
            }
        }

        // 2. ISO Schematron EN 16931 / XRechnung 3.0 / Peppol BIS 3.0 validation via xmllint --schematron
        let sch_outcome = validate_schematron(&artifact.content, &sch_path, &catalog)?;
        if !sch_outcome.valid {
            for err in sch_outcome.errors {
                errors.push(format!("[Schematron] {err}"));
            }
        }

        // 3. Exact-Decimal EN 16931 semantic & arithmetic assertions
        if let Err(e) = validate_en16931_semantics(xml_str, &mut errors) {
            errors.push(format!("[EN16931-Parse] {e}"));
        }

        Ok(ValidationReport {
            valid: errors.is_empty(),
            validator: format!("xmllint-xsd:{xsd_name}+schematron:en16931+rust-decimal-rules"),
            errors,
            warnings,
        })
    }
}

/// Inspects the root XML element via `quick_xml` (ignoring XML comments, CDATA, PIs,
/// attribute values on child elements, and text content) and returns `(local_name, namespace_uri)`.
fn inspect_ubl_root_element(xml: &str) -> Option<(String, Option<String>)> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let raw_name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let (prefix, local) = match raw_name.split_once(':') {
                    Some((p, l)) => (Some(p.to_string()), l.to_string()),
                    None => (None, raw_name),
                };
                let expected_attr = match &prefix {
                    Some(p) => format!("xmlns:{p}"),
                    None => "xmlns".to_string(),
                };
                let mut ns = None;
                for attr in e.attributes().flatten() {
                    if attr.key.as_ref() == expected_attr.as_bytes()
                        && let Ok(v) = attr.unescape_value()
                    {
                        ns = Some(v.into_owned());
                        break;
                    }
                }
                return Some((local, ns));
            }
            Ok(Event::Eof) | Err(_) => return None,
            Ok(Event::Comment(_))
            | Ok(Event::CData(_))
            | Ok(Event::PI(_))
            | Ok(Event::Decl(_))
            | Ok(Event::DocType(_))
            | Ok(Event::Text(_))
            | Ok(Event::End(_)) => {}
        }
    }
}

/// Checks whether a 2-letter ISO country code belongs to EU-27.
pub fn is_eu_member_state(country_iso2: &str) -> bool {
    let code = country_iso2.trim().to_ascii_uppercase();
    EU_MEMBER_STATES.contains(&code.as_str())
}

/// Validates an EU VAT identification number format and verifies its country prefix matches
/// `expected_country_iso2` (handling Greece `GR` -> VAT prefix `EL`).
pub fn validate_eu_vat_id(vat_id: &str, expected_country_iso2: &str) -> ErpResult<()> {
    let norm = vat_id.trim().to_ascii_uppercase().replace([' ', '-'], "");
    let expected_cc = expected_country_iso2.trim().to_ascii_uppercase();
    let expected_prefix = if expected_cc == "GR" {
        "EL"
    } else {
        expected_cc.as_str()
    };

    if !norm.starts_with(expected_prefix) {
        return Err(ErpError::Validation(format!(
            "EU VAT ID '{vat_id}' prefix does not match country '{expected_cc}' (expected prefix '{expected_prefix}')"
        )));
    }

    let pattern = match expected_prefix {
        "AT" => r"^ATU\d{8}$",
        "BE" => r"^BE[01]\d{9}$",
        "BG" => r"^BG\d{9,10}$",
        "CY" => r"^CY\d{8}[A-Z]$",
        "CZ" => r"^CZ\d{8,10}$",
        "DE" => r"^DE\d{9}$",
        "DK" => r"^DK\d{8}$",
        "EE" => r"^EE\d{9}$",
        "EL" => r"^EL\d{9}$",
        "ES" => r"^ES[A-Z0-9]\d{7}[A-Z0-9]$",
        "FI" => r"^FI\d{8}$",
        "FR" => r"^FR[A-HJ-NP-Z0-9]{2}\d{9}$",
        "HR" => r"^HR\d{11}$",
        "HU" => r"^HU\d{8}$",
        "IE" => r"^IE(\d{7}[A-Z]{1,2}|\d[A-Z+*]\d{5}[A-Z])$",
        "IT" => r"^IT\d{11}$",
        "LT" => r"^LT(\d{9}|\d{12})$",
        "LU" => r"^LU\d{8}$",
        "LV" => r"^LV\d{11}$",
        "MT" => r"^MT\d{8}$",
        "NL" => r"^NL\d{9}B\d{2}$",
        "PL" => r"^PL\d{10}$",
        "PT" => r"^PT\d{9}$",
        "RO" => r"^RO\d{2,10}$",
        "SE" => r"^SE\d{12}$",
        "SI" => r"^SI\d{8}$",
        "SK" => r"^SK\d{10}$",
        _ => {
            return Err(ErpError::Validation(format!(
                "country '{expected_cc}' is not an EU-27 VAT member state"
            )));
        }
    };

    let re = Regex::new(pattern).expect("valid EU VAT regex");
    if !re.is_match(&norm) {
        return Err(ErpError::Validation(format!(
            "EU VAT ID '{vat_id}' does not match official format for {expected_cc}"
        )));
    }
    Ok(())
}

// ============================================================================
// Exact-Decimal EN 16931 Semantic Validator
// ============================================================================

#[derive(Default)]
struct ParsedUblSubtotal {
    taxable_amount: Option<Decimal>,
    tax_amount: Option<Decimal>,
    category_id: String,
    percent: Option<Decimal>,
    exemption_reason_code: Option<String>,
}

#[derive(Default)]
struct ParsedUblLine {
    line_extension_amount: Option<Decimal>,
    tax_category_id: String,
    tax_percent: Option<Decimal>,
}

#[derive(Default)]
struct ParsedUblAllowanceCharge {
    charge_indicator: Option<bool>,
    amount: Option<Decimal>,
    tax_category_id: String,
    tax_percent: Option<Decimal>,
}

#[derive(Default)]
struct ParsedUblPartyTaxScheme {
    company_id: String,
    tax_scheme_id: String,
}

fn en16931_tax_group_key(category_id: &str, percent: Option<Decimal>) -> (String, Option<Decimal>) {
    let cat = category_id.trim().to_ascii_uppercase();
    let rate = match cat.as_str() {
        "O" => percent.map(|p| p.normalize()),
        "Z" | "E" | "AE" | "K" | "G" => match percent {
            None => Some(Decimal::ZERO),
            Some(p) if p.is_zero() => Some(Decimal::ZERO),
            Some(p) => Some(p.normalize()),
        },
        _ => percent.map(|p| p.normalize()),
    };
    (cat, rate)
}

fn en16931_category_taxable_rule(category_id: &str) -> &'static str {
    match category_id {
        "S" => "BR-S-08",
        "Z" => "BR-Z-08",
        "E" => "BR-E-08",
        "AE" => "BR-AE-08",
        "K" => "BR-K-08",
        "G" => "BR-G-08",
        "O" => "BR-O-08",
        _ => "BR-CO-13",
    }
}

fn validate_en16931_semantics(xml: &str, errors: &mut Vec<String>) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);

    let mut path: Vec<String> = Vec::new();
    let mut text_stack: Vec<String> = Vec::new();
    let mut doc_currency = String::new();
    let mut tax_currency = String::new();
    let mut seller_country = String::new();
    let mut seller_vat_ids: Vec<String> = Vec::new();
    let mut buyer_country = String::new();
    let mut buyer_vat_ids: Vec<String> = Vec::new();
    let mut current_seller_pts: Option<ParsedUblPartyTaxScheme> = None;
    let mut current_buyer_pts: Option<ParsedUblPartyTaxScheme> = None;

    let mut parsed_lines: Vec<ParsedUblLine> = Vec::new();
    let mut current_line: Option<ParsedUblLine> = None;
    let mut doc_allowance_charges: Vec<ParsedUblAllowanceCharge> = Vec::new();
    let mut current_doc_ac: Option<ParsedUblAllowanceCharge> = None;

    let mut lmt_line_ext: Option<Decimal> = None;
    let mut lmt_allowance_total: Option<Decimal> = None;
    let mut lmt_charge_total: Option<Decimal> = None;
    let mut lmt_tax_excl: Option<Decimal> = None;
    let mut lmt_tax_incl: Option<Decimal> = None;
    let mut lmt_prepaid: Option<Decimal> = None;
    let mut lmt_payable_rounding: Option<Decimal> = None;
    let mut lmt_payable: Option<Decimal> = None;
    let mut tax_total_amounts: Vec<(Option<String>, Decimal)> = Vec::new();
    let mut current_tax_total_ccy: Option<String> = None;
    let mut subtotals: Vec<ParsedUblSubtotal> = Vec::new();
    let mut current_subtotal: Option<ParsedUblSubtotal> = None;
    let mut currency_ids: Vec<(String, String, String)> = Vec::new();

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = local_name_string(e.local_name().as_ref());
                path.push(local.clone());
                text_stack.push(String::new());
                let joined = path.join("/");
                let mut elem_ccy: Option<String> = None;
                for attr in e.attributes().flatten() {
                    if local_name_string(attr.key.local_name().as_ref()) == "currencyID" {
                        if let Ok(val) = attr.unescape_value() {
                            let ccy = val.into_owned();
                            currency_ids.push((joined.clone(), local.clone(), ccy.clone()));
                            elem_ccy = Some(ccy);
                        }
                    }
                }
                match joined.as_str() {
                    "Invoice/TaxTotal/TaxAmount" | "CreditNote/TaxTotal/TaxAmount" => {
                        current_tax_total_ccy =
                            elem_ccy.map(|s| s.trim().to_ascii_uppercase());
                    }
                    "Invoice/TaxTotal/TaxSubtotal" | "CreditNote/TaxTotal/TaxSubtotal" => {
                        current_subtotal = Some(ParsedUblSubtotal::default());
                    }
                    "Invoice/InvoiceLine" | "CreditNote/CreditNoteLine" => {
                        current_line = Some(ParsedUblLine::default());
                    }
                    "Invoice/AllowanceCharge" | "CreditNote/AllowanceCharge" => {
                        current_doc_ac = Some(ParsedUblAllowanceCharge::default());
                    }
                    "Invoice/AccountingSupplierParty/Party/PartyTaxScheme"
                    | "CreditNote/AccountingSupplierParty/Party/PartyTaxScheme" => {
                        current_seller_pts = Some(ParsedUblPartyTaxScheme::default());
                    }
                    "Invoice/AccountingCustomerParty/Party/PartyTaxScheme"
                    | "CreditNote/AccountingCustomerParty/Party/PartyTaxScheme" => {
                        current_buyer_pts = Some(ParsedUblPartyTaxScheme::default());
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let local = local_name_string(e.local_name().as_ref());
                let joined = if path.is_empty() {
                    local.clone()
                } else {
                    format!("{}/{local}", path.join("/"))
                };
                for attr in e.attributes().flatten() {
                    if local_name_string(attr.key.local_name().as_ref()) == "currencyID" {
                        if let Ok(val) = attr.unescape_value() {
                            currency_ids.push((joined.clone(), local.clone(), val.into_owned()));
                        }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                let chunk = t
                    .unescape()
                    .map_err(|e| format!("XML unescape error: {e}"))?;
                if let Some(slot) = text_stack.last_mut() {
                    slot.push_str(&chunk);
                }
            }
            Ok(Event::CData(c)) => {
                let chunk = std::str::from_utf8(c.as_ref())
                    .map_err(|e| format!("invalid UTF-8 in XML CDATA section: {e}"))?;
                if let Some(slot) = text_stack.last_mut() {
                    slot.push_str(chunk);
                }
            }
            Ok(Event::End(_)) => {
                let joined = path.join("/");
                let text = text_stack.pop().unwrap_or_default().trim().to_string();
                if !text.is_empty() {
                    match joined.as_str() {
                        "Invoice/DocumentCurrencyCode" | "CreditNote/DocumentCurrencyCode" => {
                            doc_currency = text;
                        }
                        "Invoice/TaxCurrencyCode" | "CreditNote/TaxCurrencyCode" => {
                            tax_currency = text;
                        }
                        "Invoice/AccountingSupplierParty/Party/PostalAddress/Country/IdentificationCode"
                        | "CreditNote/AccountingSupplierParty/Party/PostalAddress/Country/IdentificationCode" => {
                            seller_country = text;
                        }
                        "Invoice/AccountingSupplierParty/Party/PartyTaxScheme/CompanyID"
                        | "CreditNote/AccountingSupplierParty/Party/PartyTaxScheme/CompanyID" => {
                            if let Some(pts) = current_seller_pts.as_mut() {
                                pts.company_id = text;
                            }
                        }
                        "Invoice/AccountingSupplierParty/Party/PartyTaxScheme/TaxScheme/ID"
                        | "CreditNote/AccountingSupplierParty/Party/PartyTaxScheme/TaxScheme/ID" => {
                            if let Some(pts) = current_seller_pts.as_mut() {
                                pts.tax_scheme_id = text;
                            }
                        }
                        "Invoice/AccountingCustomerParty/Party/PostalAddress/Country/IdentificationCode"
                        | "CreditNote/AccountingCustomerParty/Party/PostalAddress/Country/IdentificationCode" => {
                            buyer_country = text;
                        }
                        "Invoice/AccountingCustomerParty/Party/PartyTaxScheme/CompanyID"
                        | "CreditNote/AccountingCustomerParty/Party/PartyTaxScheme/CompanyID" => {
                            if let Some(pts) = current_buyer_pts.as_mut() {
                                pts.company_id = text;
                            }
                        }
                        "Invoice/AccountingCustomerParty/Party/PartyTaxScheme/TaxScheme/ID"
                        | "CreditNote/AccountingCustomerParty/Party/PartyTaxScheme/TaxScheme/ID" => {
                            if let Some(pts) = current_buyer_pts.as_mut() {
                                pts.tax_scheme_id = text;
                            }
                        }
                        "Invoice/InvoiceLine/LineExtensionAmount"
                        | "CreditNote/CreditNoteLine/LineExtensionAmount" => {
                            if let Some(line) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => line.line_extension_amount = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[BR-CO-10] non-numeric line LineExtensionAmount '{text}'"
                                    )),
                                }
                            }
                        }
                        "Invoice/InvoiceLine/Item/ClassifiedTaxCategory/ID"
                        | "CreditNote/CreditNoteLine/Item/ClassifiedTaxCategory/ID" => {
                            if let Some(line) = current_line.as_mut() {
                                line.tax_category_id = text;
                            }
                        }
                        "Invoice/InvoiceLine/Item/ClassifiedTaxCategory/Percent"
                        | "CreditNote/CreditNoteLine/Item/ClassifiedTaxCategory/Percent" => {
                            if let Some(line) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => line.tax_percent = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[EN16931] non-numeric line ClassifiedTaxCategory/Percent '{text}'"
                                    )),
                                }
                            }
                        }
                        "Invoice/AllowanceCharge/ChargeIndicator"
                        | "CreditNote/AllowanceCharge/ChargeIndicator" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                ac.charge_indicator = match text.as_str() {
                                    "true" | "1" => Some(true),
                                    "false" | "0" => Some(false),
                                    _ => None,
                                };
                            }
                        }
                        "Invoice/AllowanceCharge/Amount" | "CreditNote/AllowanceCharge/Amount" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => ac.amount = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[EN16931] non-numeric AllowanceCharge/Amount '{text}'"
                                    )),
                                }
                            }
                        }
                        "Invoice/AllowanceCharge/TaxCategory/ID"
                        | "CreditNote/AllowanceCharge/TaxCategory/ID" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                ac.tax_category_id = text;
                            }
                        }
                        "Invoice/AllowanceCharge/TaxCategory/Percent"
                        | "CreditNote/AllowanceCharge/TaxCategory/Percent" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => ac.tax_percent = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[EN16931] non-numeric AllowanceCharge/TaxCategory/Percent '{text}'"
                                    )),
                                }
                            }
                        }
                        "Invoice/LegalMonetaryTotal/LineExtensionAmount"
                        | "CreditNote/LegalMonetaryTotal/LineExtensionAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_line_ext = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-10] non-numeric LegalMonetaryTotal/LineExtensionAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/LegalMonetaryTotal/AllowanceTotalAmount"
                        | "CreditNote/LegalMonetaryTotal/AllowanceTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_allowance_total = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-11] non-numeric LegalMonetaryTotal/AllowanceTotalAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/LegalMonetaryTotal/ChargeTotalAmount"
                        | "CreditNote/LegalMonetaryTotal/ChargeTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_charge_total = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-12] non-numeric LegalMonetaryTotal/ChargeTotalAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/LegalMonetaryTotal/TaxExclusiveAmount"
                        | "CreditNote/LegalMonetaryTotal/TaxExclusiveAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_tax_excl = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-13] non-numeric LegalMonetaryTotal/TaxExclusiveAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/LegalMonetaryTotal/TaxInclusiveAmount"
                        | "CreditNote/LegalMonetaryTotal/TaxInclusiveAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_tax_incl = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-15] non-numeric LegalMonetaryTotal/TaxInclusiveAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/LegalMonetaryTotal/PrepaidAmount"
                        | "CreditNote/LegalMonetaryTotal/PrepaidAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_prepaid = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-16] non-numeric LegalMonetaryTotal/PrepaidAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/LegalMonetaryTotal/PayableRoundingAmount"
                        | "CreditNote/LegalMonetaryTotal/PayableRoundingAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_payable_rounding = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-16] non-numeric LegalMonetaryTotal/PayableRoundingAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/LegalMonetaryTotal/PayableAmount"
                        | "CreditNote/LegalMonetaryTotal/PayableAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_payable = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-16] non-numeric LegalMonetaryTotal/PayableAmount '{text}'"
                                )),
                            }
                        }
                        "Invoice/TaxTotal/TaxAmount" | "CreditNote/TaxTotal/TaxAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => tax_total_amounts.push((current_tax_total_ccy.take(), d)),
                                Err(_) => {
                                    errors.push(format!(
                                        "[BR-CO-14] non-numeric TaxTotal/TaxAmount '{text}'"
                                    ));
                                    current_tax_total_ccy = None;
                                }
                            }
                        }
                        "Invoice/TaxTotal/TaxSubtotal/TaxableAmount"
                        | "CreditNote/TaxTotal/TaxSubtotal/TaxableAmount" => {
                            if let Some(st) = current_subtotal.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => st.taxable_amount = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[BR-CO-17] non-numeric TaxSubtotal/TaxableAmount '{text}'"
                                    )),
                                }
                            }
                        }
                        "Invoice/TaxTotal/TaxSubtotal/TaxAmount"
                        | "CreditNote/TaxTotal/TaxSubtotal/TaxAmount" => {
                            if let Some(st) = current_subtotal.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => st.tax_amount = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[BR-CO-17] non-numeric TaxSubtotal/TaxAmount '{text}'"
                                    )),
                                }
                            }
                        }
                        "Invoice/TaxTotal/TaxSubtotal/TaxCategory/ID"
                        | "CreditNote/TaxTotal/TaxSubtotal/TaxCategory/ID" => {
                            if let Some(st) = current_subtotal.as_mut() {
                                st.category_id = text;
                            }
                        }
                        "Invoice/TaxTotal/TaxSubtotal/TaxCategory/Percent"
                        | "CreditNote/TaxTotal/TaxSubtotal/TaxCategory/Percent" => {
                            if let Some(st) = current_subtotal.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => st.percent = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[BR-CO-17] non-numeric TaxSubtotal/TaxCategory/Percent '{text}'"
                                    )),
                                }
                            }
                        }
                        "Invoice/TaxTotal/TaxSubtotal/TaxCategory/TaxExemptionReasonCode"
                        | "CreditNote/TaxTotal/TaxSubtotal/TaxCategory/TaxExemptionReasonCode" => {
                            if let Some(st) = current_subtotal.as_mut() {
                                st.exemption_reason_code = Some(text);
                            }
                        }
                        _ => {}
                    }
                }
                match joined.as_str() {
                    "Invoice/TaxTotal/TaxAmount" | "CreditNote/TaxTotal/TaxAmount" => {
                        current_tax_total_ccy = None;
                    }
                    "Invoice/TaxTotal/TaxSubtotal" | "CreditNote/TaxTotal/TaxSubtotal" => {
                        if let Some(st) = current_subtotal.take() {
                            subtotals.push(st);
                        }
                    }
                    "Invoice/InvoiceLine" | "CreditNote/CreditNoteLine" => {
                        if let Some(line) = current_line.take() {
                            parsed_lines.push(line);
                        }
                    }
                    "Invoice/AllowanceCharge" | "CreditNote/AllowanceCharge" => {
                        if let Some(ac) = current_doc_ac.take() {
                            doc_allowance_charges.push(ac);
                        }
                    }
                    "Invoice/AccountingSupplierParty/Party/PartyTaxScheme"
                    | "CreditNote/AccountingSupplierParty/Party/PartyTaxScheme" => {
                        if let Some(pts) = current_seller_pts.take() {
                            if pts.tax_scheme_id.trim().eq_ignore_ascii_case("VAT") {
                                seller_vat_ids.push(pts.company_id);
                            }
                        }
                    }
                    "Invoice/AccountingCustomerParty/Party/PartyTaxScheme"
                    | "CreditNote/AccountingCustomerParty/Party/PartyTaxScheme" => {
                        if let Some(pts) = current_buyer_pts.take() {
                            if pts.tax_scheme_id.trim().eq_ignore_ascii_case("VAT") {
                                buyer_vat_ids.push(pts.company_id);
                            }
                        }
                    }
                    _ => {}
                }
                path.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("XML syntax error at {}: {e}", reader.error_position())),
            _ => {}
        }
        buf.clear();
    }

    // Currency consistency across all @currencyID attributes (PEPPOL-EN16931-R051).
    if !doc_currency.is_empty() {
        for (elem_path, elem, ccy) in &currency_ids {
            let is_valid_tax_ccy_total = matches!(
                elem_path.as_str(),
                "Invoice/TaxTotal/TaxAmount" | "CreditNote/TaxTotal/TaxAmount"
            ) && !tax_currency.is_empty()
                && ccy.eq_ignore_ascii_case(&tax_currency);
            if !ccy.eq_ignore_ascii_case(&doc_currency) && !is_valid_tax_ccy_total {
                errors.push(format!(
                    "[PEPPOL-EN16931-R051] Element '{elem}' currencyID '{ccy}' differs from DocumentCurrencyCode '{doc_currency}'"
                ));
            }
        }
    }

    // BR-CO-10: Sum of Invoice line net amount (BT-106) == sum(BT-131).
    let sum_lines_opt = checked_sum_dec(
        parsed_lines.iter().filter_map(|l| l.line_extension_amount),
        "DE-Math",
        "BR-CO-10 sum(line net amounts)",
        errors,
    )
    .map(|v| round_tax(v, 2));
    if let Some(bt106) = lmt_line_ext {
        if let Some(sum_lines) = sum_lines_opt
            && round_tax(bt106, 2) != sum_lines
        {
            errors.push(format!(
                "[BR-CO-10] LegalMonetaryTotal/LineExtensionAmount ({bt106}) != sum of line net amounts ({sum_lines})"
            ));
        }
    } else {
        errors.push("[BR-CO-10] missing LegalMonetaryTotal/LineExtensionAmount".into());
    }

    // BR-CO-11 / BR-CO-12: Document-level allowances & charges reconciliation.
    let allowance_total = lmt_allowance_total.unwrap_or(Decimal::ZERO);
    let charge_total = lmt_charge_total.unwrap_or(Decimal::ZERO);
    let sum_doc_allowances_opt = checked_sum_dec(
        doc_allowance_charges
            .iter()
            .filter(|ac| ac.charge_indicator == Some(false))
            .filter_map(|ac| ac.amount),
        "DE-Math",
        "BR-CO-11 sum(document allowances)",
        errors,
    )
    .map(|v| round_tax(v, 2));
    let sum_doc_charges_opt = checked_sum_dec(
        doc_allowance_charges
            .iter()
            .filter(|ac| ac.charge_indicator == Some(true))
            .filter_map(|ac| ac.amount),
        "DE-Math",
        "BR-CO-12 sum(document charges)",
        errors,
    )
    .map(|v| round_tax(v, 2));
    if let Some(sum_doc_allowances) = sum_doc_allowances_opt
        && (lmt_allowance_total.is_some() || !sum_doc_allowances.is_zero())
        && round_tax(allowance_total, 2) != sum_doc_allowances
    {
        errors.push(format!(
            "[BR-CO-11] LegalMonetaryTotal/AllowanceTotalAmount ({allowance_total}) != sum of document allowances ({sum_doc_allowances})"
        ));
    }
    if let Some(sum_doc_charges) = sum_doc_charges_opt
        && (lmt_charge_total.is_some() || !sum_doc_charges.is_zero())
        && round_tax(charge_total, 2) != sum_doc_charges
    {
        errors.push(format!(
            "[BR-CO-12] LegalMonetaryTotal/ChargeTotalAmount ({charge_total}) != sum of document charges ({sum_doc_charges})"
        ));
    }

    // BR-CO-13: TaxExclusiveAmount (BT-109) == LineExtensionAmount (BT-106)
    //           - AllowanceTotalAmount (BT-107) + ChargeTotalAmount (BT-108)
    //           == sum(TaxSubtotal/TaxableAmount).
    let sum_sub_taxable_opt = checked_sum_dec(
        subtotals.iter().filter_map(|s| s.taxable_amount),
        "DE-Math",
        "BR-CO-13 sum(TaxSubtotal/TaxableAmount)",
        errors,
    )
    .map(|v| round_tax(v, 2));
    if let Some(bt109) = lmt_tax_excl {
        if let Some(bt106) = lmt_line_ext.or(sum_lines_opt)
            && let Some(raw_tax_excl) = checked_sub_dec(
                bt106,
                allowance_total,
                "DE-Math",
                "BR-CO-13 LineExtensionAmount - AllowanceTotalAmount",
                errors,
            )
            .and_then(|v| {
                checked_add_dec(
                    v,
                    charge_total,
                    "DE-Math",
                    "BR-CO-13 + ChargeTotalAmount",
                    errors,
                )
            })
        {
            let expected_tax_excl = round_tax(raw_tax_excl, 2);
            if round_tax(bt109, 2) != expected_tax_excl {
                errors.push(format!(
                    "[BR-CO-13] LegalMonetaryTotal/TaxExclusiveAmount ({bt109}) != LineExtensionAmount ({bt106}) - AllowanceTotalAmount ({allowance_total}) + ChargeTotalAmount ({charge_total}) = {expected_tax_excl}"
                ));
            }
        }
        if let Some(sum_sub_taxable) = sum_sub_taxable_opt
            && round_tax(bt109, 2) != sum_sub_taxable
        {
            errors.push(format!(
                "[BR-CO-13] LegalMonetaryTotal/TaxExclusiveAmount ({bt109}) != sum of TaxSubtotal/TaxableAmount ({sum_sub_taxable})"
            ));
        }
    } else {
        errors.push("[BR-CO-13] missing LegalMonetaryTotal/TaxExclusiveAmount".into());
    }

    // BR-S-08 / BR-Z-08 / BR-E-08 / BR-AE-08 / BR-K-08 / BR-G-08 / BR-O-08:
    // Reconcile line net amounts + document charges - document allowances grouped by
    // (ClassifiedTaxCategory/ID, Percent) against TaxSubtotal/TaxableAmount.
    let mut expected_taxable_by_group: BTreeMap<(String, Option<Decimal>), Option<Decimal>> =
        BTreeMap::new();
    for line in &parsed_lines {
        let key = en16931_tax_group_key(&line.tax_category_id, line.tax_percent);
        let slot = expected_taxable_by_group
            .entry(key)
            .or_insert(Some(Decimal::ZERO));
        checked_add_assign_opt(
            slot,
            line.line_extension_amount.unwrap_or(Decimal::ZERO),
            "DE-Math",
            "expected taxable group sum",
            errors,
        );
    }
    for ac in &doc_allowance_charges {
        let amt = ac.amount.unwrap_or(Decimal::ZERO);
        let key = en16931_tax_group_key(&ac.tax_category_id, ac.tax_percent);
        let slot = expected_taxable_by_group
            .entry(key)
            .or_insert(Some(Decimal::ZERO));
        match ac.charge_indicator {
            Some(true) => {
                checked_add_assign_opt(slot, amt, "DE-Math", "AllowanceCharge group sum", errors);
            }
            Some(false) => {
                checked_sub_assign_opt(slot, amt, "DE-Math", "AllowanceCharge group sub", errors);
            }
            None => {}
        }
    }

    let mut subtotal_taxable_by_group: BTreeMap<(String, Option<Decimal>), Option<Decimal>> =
        BTreeMap::new();
    for st in &subtotals {
        let key = en16931_tax_group_key(&st.category_id, st.percent);
        let slot = subtotal_taxable_by_group
            .entry(key)
            .or_insert(Some(Decimal::ZERO));
        checked_add_assign_opt(
            slot,
            st.taxable_amount.unwrap_or(Decimal::ZERO),
            "DE-Math",
            "TaxSubtotal taxable group sum",
            errors,
        );
    }

    let all_tax_keys: BTreeSet<(String, Option<Decimal>)> = expected_taxable_by_group
        .keys()
        .chain(subtotal_taxable_by_group.keys())
        .cloned()
        .collect();
    for key in all_tax_keys {
        let rule = en16931_category_taxable_rule(&key.0);
        match (
            expected_taxable_by_group.get(&key),
            subtotal_taxable_by_group.get(&key),
        ) {
            (Some(&Some(exp)), Some(&Some(act))) => {
                let exp_r = round_tax(exp, 2);
                let act_r = round_tax(act, 2);
                if act_r != exp_r {
                    errors.push(format!(
                        "[{rule}] TaxSubtotal category '{}' rate {:?} TaxableAmount ({act_r}) != reconciled line/allowance/charge net sum ({exp_r})",
                        key.0, key.1
                    ));
                }
            }
            (Some(&Some(exp)), None) => {
                errors.push(format!(
                    "[{rule}] missing TaxSubtotal for category '{}' rate {:?} (expected TaxableAmount {})",
                    key.0,
                    key.1,
                    round_tax(exp, 2)
                ));
            }
            (None, Some(&Some(act))) => {
                errors.push(format!(
                    "[{rule}] unexpected TaxSubtotal for category '{}' rate {:?} with TaxableAmount {} (no matching invoice lines or document allowances/charges)",
                    key.0,
                    key.1,
                    round_tax(act, 2)
                ));
            }
            _ => {}
        }
    }

    // Select BT-110 (<cac:TaxTotal>/<cbc:TaxAmount currencyID="<DocumentCurrencyCode>">),
    // rejecting duplicate same-currency <cac:TaxTotal> blocks and ignoring optional BT-111
    // VAT accounting currency totals for BR-CO-14/15.
    let doc_ccy_upper = doc_currency.trim().to_ascii_uppercase();
    let mut seen_tax_total_ccys: BTreeSet<String> = BTreeSet::new();
    let mut doc_ccy_tax_totals: Vec<Decimal> = Vec::new();
    for (ccy_opt, amt) in &tax_total_amounts {
        let eff_ccy = ccy_opt
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_else(|| doc_ccy_upper.clone());
        if !seen_tax_total_ccys.insert(eff_ccy.clone()) {
            errors.push(format!(
                "[BR-CO-14] duplicate TaxTotal elements for currency '{eff_ccy}'"
            ));
        }
        match ccy_opt.as_deref() {
            Some(ccy) if ccy.eq_ignore_ascii_case(&doc_ccy_upper) => {
                doc_ccy_tax_totals.push(*amt);
            }
            None if !doc_ccy_upper.is_empty() => {
                doc_ccy_tax_totals.push(*amt);
            }
            _ => {}
        }
    }
    let tax_total_amount = doc_ccy_tax_totals.first().copied();

    // BR-CO-14 / BR-CO-15 / BR-CO-16: Monetary totals arithmetic.
    let sum_sub_tax_opt = checked_sum_dec(
        subtotals.iter().filter_map(|s| s.tax_amount),
        "DE-Math",
        "BR-CO-14 sum(TaxSubtotal/TaxAmount)",
        errors,
    )
    .map(|v| round_tax(v, 2));
    if let Some(bt110) = tax_total_amount {
        if let Some(sum_sub_tax) = sum_sub_tax_opt
            && round_tax(bt110, 2) != sum_sub_tax
        {
            errors.push(format!(
                "[BR-CO-14] TaxTotal/TaxAmount ({bt110}) != sum of TaxSubtotal/TaxAmount ({sum_sub_tax})"
            ));
        }
    } else if sum_sub_tax_opt.is_some_and(|s| !s.is_zero()) || !subtotals.is_empty() {
        errors.push(format!(
            "[BR-CO-14] missing TaxTotal/TaxAmount in DocumentCurrencyCode '{doc_ccy_upper}'"
        ));
    }
    let effective_tax_total_opt = tax_total_amount.or(sum_sub_tax_opt);
    match (lmt_tax_excl, lmt_tax_incl) {
        (Some(bt109), Some(bt112)) => {
            if let Some(effective_tax_total) = effective_tax_total_opt
                && let Some(raw_incl) = checked_add_dec(
                    bt109,
                    effective_tax_total,
                    "DE-Math",
                    "BR-CO-15 TaxExclusiveAmount + TaxAmount",
                    errors,
                )
            {
                let expected_incl = round_tax(raw_incl, 2);
                if round_tax(bt112, 2) != expected_incl {
                    errors.push(format!(
                        "[BR-CO-15] TaxInclusiveAmount ({bt112}) != TaxExclusiveAmount ({bt109}) + TaxAmount ({effective_tax_total})"
                    ));
                }
            }
        }
        (_, None) => {
            errors.push("[BR-CO-15] missing LegalMonetaryTotal/TaxInclusiveAmount".into());
        }
        _ => {}
    }
    match (lmt_tax_incl, lmt_payable) {
        (Some(bt112), Some(bt115)) => {
            let prepaid = lmt_prepaid.unwrap_or(Decimal::ZERO);
            let rounding = lmt_payable_rounding.unwrap_or(Decimal::ZERO);
            if let Some(raw_payable) = checked_sub_dec(
                bt112,
                prepaid,
                "DE-Math",
                "BR-CO-16 TaxInclusiveAmount - PrepaidAmount",
                errors,
            )
            .and_then(|v| {
                checked_add_dec(
                    v,
                    rounding,
                    "DE-Math",
                    "BR-CO-16 + PayableRoundingAmount",
                    errors,
                )
            }) {
                let expected_payable = round_tax(raw_payable, 2);
                if round_tax(bt115, 2) != expected_payable {
                    errors.push(format!(
                        "[BR-CO-16] PayableAmount ({bt115}) != TaxInclusiveAmount ({bt112}) - PrepaidAmount ({prepaid}) + PayableRoundingAmount ({rounding}) = {expected_payable}"
                    ));
                }
            }
        }
        (_, None) => {
            errors.push("[BR-CO-16] missing LegalMonetaryTotal/PayableAmount".into());
        }
        _ => {}
    }

    // Per-subtotal VAT math, category rate/exemption code rules, & VAT ID checks.
    for st in &subtotals {
        let cat = st.category_id.as_str();
        if !matches!(cat, "S" | "Z" | "E" | "AE" | "K" | "G" | "O" | "L" | "M") {
            errors.push(format!(
                "[BR-CL-18] Invalid UNCL5305 VAT category code '{cat}'"
            ));
        }

        // PEPPOL-EN16931-P0104..P0111: VATEX exemption reason code <-> VAT category consistency.
        if let Some(code_raw) = st.exemption_reason_code.as_deref() {
            let code = code_raw.trim().to_ascii_uppercase();
            match code.as_str() {
                "VATEX-EU-G" if cat != "G" => errors.push(format!(
                    "[PEPPOL-EN16931-P0104] Tax Category G MUST be used when exemption reason code is VATEX-EU-G (got '{cat}')"
                )),
                "VATEX-EU-O" if cat != "O" => errors.push(format!(
                    "[PEPPOL-EN16931-P0105] Tax Category O MUST be used when exemption reason code is VATEX-EU-O (got '{cat}')"
                )),
                "VATEX-EU-IC" if cat != "K" => errors.push(format!(
                    "[PEPPOL-EN16931-P0106] Tax Category K MUST be used when exemption reason code is VATEX-EU-IC (got '{cat}')"
                )),
                "VATEX-EU-AE" if cat != "AE" => errors.push(format!(
                    "[PEPPOL-EN16931-P0107] Tax Category AE MUST be used when exemption reason code is VATEX-EU-AE (got '{cat}')"
                )),
                "VATEX-EU-D" if cat != "E" => errors.push(format!(
                    "[PEPPOL-EN16931-P0108] Tax Category E MUST be used when exemption reason code is VATEX-EU-D (got '{cat}')"
                )),
                "VATEX-EU-F" if cat != "E" => errors.push(format!(
                    "[PEPPOL-EN16931-P0109] Tax Category E MUST be used when exemption reason code is VATEX-EU-F (got '{cat}')"
                )),
                "VATEX-EU-I" if cat != "E" => errors.push(format!(
                    "[PEPPOL-EN16931-P0110] Tax Category E MUST be used when exemption reason code is VATEX-EU-I (got '{cat}')"
                )),
                "VATEX-EU-J" if cat != "E" => errors.push(format!(
                    "[PEPPOL-EN16931-P0111] Tax Category E MUST be used when exemption reason code is VATEX-EU-J (got '{cat}')"
                )),
                _ => {}
            }
        }

        // Category-specific Percent presence/value and TaxAmount == 0 rules (BR-S/Z/E/AE/K/G/O-05/09).
        match cat {
            "S" => match st.percent {
                None => errors.push(
                    "[BR-S-05] Standard rated (S) TaxSubtotal missing mandatory TaxCategory/Percent"
                        .into(),
                ),
                Some(pct) if pct <= Decimal::ZERO => errors.push(format!(
                    "[BR-S-05] Standard rated (S) VAT category rate MUST be greater than zero (got {pct})"
                )),
                Some(_) => {}
            },
            "Z" | "E" | "AE" | "K" | "G" => {
                match st.percent {
                    None => errors.push(format!(
                        "[BR-{cat}-05] TaxSubtotal category '{cat}' missing mandatory TaxCategory/Percent"
                    )),
                    Some(pct) if !pct.is_zero() => errors.push(format!(
                        "[BR-{cat}-05] TaxSubtotal category '{cat}' VAT category rate MUST be 0 (got {pct})"
                    )),
                    Some(_) => {}
                }
                match st.tax_amount {
                    Some(amt) if !round_tax(amt, 2).is_zero() => errors.push(format!(
                        "[BR-{cat}-09] TaxSubtotal category '{cat}' TaxAmount MUST be 0 (got {amt})"
                    )),
                    None => errors.push(format!(
                        "[BR-{cat}-09] TaxSubtotal category '{cat}' missing TaxAmount"
                    )),
                    Some(_) => {}
                }
            }
            "O" => {
                if st.percent.is_some() {
                    errors.push(
                        "[BR-O-05] Not subject to VAT (O) TaxSubtotal MUST NOT contain TaxCategory/Percent"
                            .into(),
                    );
                }
                match st.tax_amount {
                    Some(amt) if !round_tax(amt, 2).is_zero() => errors.push(format!(
                        "[BR-O-09] Not subject to VAT (O) TaxSubtotal TaxAmount MUST be 0 (got {amt})"
                    )),
                    None => errors.push(
                        "[BR-O-09] Not subject to VAT (O) TaxSubtotal missing TaxAmount".into(),
                    ),
                    Some(_) => {}
                }
            }
            _ => {}
        }

        // BR-CO-17: VAT category tax amount == round(TaxableAmount * Percent / 100, 2).
        match (st.taxable_amount, st.tax_amount, st.percent) {
            (Some(base), Some(amt), Some(pct)) => {
                if let Some(prod) = checked_mul_dec(
                    base,
                    pct,
                    "DE-Math",
                    &format!("BR-CO-17 TaxSubtotal category '{cat}' TaxableAmount * Percent"),
                    errors,
                ) && let Some(quot) = checked_div_dec(
                    prod,
                    Decimal::from(100),
                    "DE-Math",
                    &format!("BR-CO-17 TaxSubtotal category '{cat}' / 100"),
                    errors,
                ) {
                    let expected = round_tax(quot, 2);
                    if round_tax(amt, 2) != expected {
                        errors.push(format!(
                            "[BR-CO-17] TaxSubtotal category '{cat}' TaxAmount ({amt}) != round({base} * {pct}% / 100) = {expected}"
                        ));
                    }
                }
            }
            (Some(_), Some(_), None) if matches!(cat, "S" | "Z" | "E" | "AE" | "K" | "G") => {
                errors.push(format!(
                    "[BR-CO-17] TaxSubtotal category '{cat}' cannot verify VAT math without TaxCategory/Percent"
                ));
            }
            (None, _, _) | (_, None, _) => {
                errors.push(format!(
                    "[BR-CO-17] TaxSubtotal category '{cat}' missing TaxableAmount or TaxAmount"
                ));
            }
            _ => {}
        }

        if cat == "AE" {
            if buyer_vat_ids.is_empty() {
                if let Err(e) = validate_eu_vat_id("", &buyer_country) {
                    errors.push(format!("[BR-AE-VAT] {e}"));
                }
            } else {
                for vat in &buyer_vat_ids {
                    if let Err(e) = validate_eu_vat_id(vat, &buyer_country) {
                        errors.push(format!("[BR-AE-VAT] {e}"));
                    }
                }
            }
            if seller_country.eq_ignore_ascii_case(&buyer_country) {
                errors.push(format!(
                    "[BR-AE-EU] Intra-community reverse charge requires different EU countries (both '{seller_country}')"
                ));
            }
        }
    }

    if buyer_vat_ids.len() > 1 {
        errors.push(format!(
            "[BR-AE-VAT] duplicate buyer PartyTaxScheme with TaxScheme/ID='VAT' (found {}, maximum 1 allowed)",
            buyer_vat_ids.len()
        ));
    }

    if seller_vat_ids.len() > 1 {
        errors.push(format!(
            "[BR-SELLER-VAT] duplicate seller PartyTaxScheme with TaxScheme/ID='VAT' (found {}, maximum 1 allowed)",
            seller_vat_ids.len()
        ));
    }
    if is_eu_member_state(&seller_country) {
        if seller_vat_ids.is_empty()
            && subtotals
                .iter()
                .any(|s| matches!(s.category_id.as_str(), "S" | "AE"))
        {
            errors.push(
                "[BR-SELLER-VAT] Standard-rated (S) or reverse-charge (AE) invoice requires Seller VAT identifier (PartyTaxScheme with TaxScheme/ID='VAT')"
                    .into(),
            );
        }
        for vat in &seller_vat_ids {
            if let Err(e) = validate_eu_vat_id(vat, &seller_country) {
                errors.push(format!("[BR-SELLER-VAT] {e}"));
            }
        }
    }

    Ok(())
}

fn local_name_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// ============================================================================
// GoBD / GDPdU Audit Export (gdpdu-01-08-2002.dtd + UTF-8 CSV Ledger Tables)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GobdAccountRow {
    pub account_code: String,
    pub account_name: String,
    pub account_type: String,
    pub skr_class: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GobdPartnerRow {
    pub id: String,
    pub legal_name: String,
    pub vat_id: String,
    pub country_iso2: String,
    pub postal_code: String,
    pub city: String,
    pub street: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GobdStockMovementRow {
    pub movement_id: String,
    pub posting_date: NaiveDate,
    pub company: CompanyCode,
    pub plant: String,
    pub part_id: String,
    pub lot_id: String,
    pub movement_type: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_value: Decimal,
    pub currency: Currency,
    pub reference: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GobdExportRequest {
    pub company: CompanyCode,
    pub supplier_name: String,
    pub supplier_location: String,
    pub comment: String,
    pub period_from: NaiveDate,
    pub period_to: NaiveDate,
    pub journal_entries: Vec<JournalEntry>,
    pub accounts: Vec<GobdAccountRow>,
    pub customers: Vec<GobdPartnerRow>,
    pub vendors: Vec<GobdPartnerRow>,
    pub stock_movements: Vec<GobdStockMovementRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GobdExportBundle {
    pub index_xml: String,
    /// Map of relative filename (e.g., `"journal.csv"`) -> UTF-8 CSV content.
    pub files: BTreeMap<String, String>,
    pub validation: ValidationReport,
}

fn build_journal_csv(entries: &[JournalEntry]) -> ErpResult<String> {
    let mut wtr = csv::WriterBuilder::new()
        .has_headers(true)
        .from_writer(Vec::new());
    wtr.write_record([
        "entry_id",
        "line_no",
        "company",
        "posting_date",
        "document_date",
        "period",
        "reference",
        "account_code",
        "debit",
        "credit",
        "currency",
        "functional_debit",
        "functional_credit",
        "functional_currency",
        "cost_center",
        "wbs",
        "partner_company",
        "posted_by",
        "memo",
    ])
    .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;

    for je in entries {
        for (idx, line) in je.lines.iter().enumerate() {
            wtr.write_record([
                je.id.as_str(),
                &(idx + 1).to_string(),
                je.company.as_str(),
                &je.posting_date.format("%Y-%m-%d").to_string(),
                &je.document_date.format("%Y-%m-%d").to_string(),
                &je.period.to_string(),
                je.reference.as_str(),
                line.account.as_str(),
                &format_tax_fixed(line.debit, 2),
                &format_tax_fixed(line.credit, 2),
                line.currency.as_str(),
                &format_tax_fixed(line.functional_debit, 2),
                &format_tax_fixed(line.functional_credit, 2),
                line.functional_currency.as_str(),
                line.cost_center.as_ref().map(|c| c.as_str()).unwrap_or(""),
                line.wbs.as_ref().map(|w| w.as_str()).unwrap_or(""),
                line.partner_company
                    .as_ref()
                    .map(|p| p.as_str())
                    .unwrap_or(""),
                je.posted_by.as_str(),
                line.memo.as_str(),
            ])
            .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;
        }
    }

    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("CSV flush error: {e}")))?;
    String::from_utf8(bytes).map_err(|e| ErpError::Storage(format!("UTF-8 error: {e}")))
}

fn build_accounts_csv(accounts: &[GobdAccountRow]) -> ErpResult<String> {
    let mut wtr = csv::WriterBuilder::new().from_writer(Vec::new());
    wtr.write_record(["account_code", "account_name", "account_type", "skr_class"])
        .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;
    for a in accounts {
        wtr.write_record([&a.account_code, &a.account_name, &a.account_type, &a.skr_class])
            .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;
    }
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("CSV flush error: {e}")))?;
    String::from_utf8(bytes).map_err(|e| ErpError::Storage(format!("UTF-8 error: {e}")))
}

fn build_partners_csv(partners: &[GobdPartnerRow], id_col: &str) -> ErpResult<String> {
    let mut wtr = csv::WriterBuilder::new().from_writer(Vec::new());
    wtr.write_record([
        id_col,
        "legal_name",
        "vat_id",
        "country_iso2",
        "postal_code",
        "city",
        "street",
    ])
    .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;
    for p in partners {
        wtr.write_record([
            &p.id,
            &p.legal_name,
            &p.vat_id,
            &p.country_iso2,
            &p.postal_code,
            &p.city,
            &p.street,
        ])
        .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;
    }
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("CSV flush error: {e}")))?;
    String::from_utf8(bytes).map_err(|e| ErpError::Storage(format!("UTF-8 error: {e}")))
}

fn build_stock_movements_csv(rows: &[GobdStockMovementRow]) -> ErpResult<String> {
    let mut wtr = csv::WriterBuilder::new().from_writer(Vec::new());
    wtr.write_record([
        "movement_id",
        "posting_date",
        "company",
        "plant",
        "part_id",
        "lot_id",
        "movement_type",
        "quantity",
        "unit",
        "unit_cost",
        "total_value",
        "currency",
        "reference",
    ])
    .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;
    for m in rows {
        wtr.write_record([
            m.movement_id.as_str(),
            &m.posting_date.format("%Y-%m-%d").to_string(),
            m.company.as_str(),
            m.plant.as_str(),
            m.part_id.as_str(),
            m.lot_id.as_str(),
            m.movement_type.as_str(),
            &format_tax_fixed(m.quantity, 4),
            m.unit.as_str(),
            &format_tax_fixed(m.unit_cost, 4),
            &format_tax_fixed(m.total_value, 2),
            m.currency.as_str(),
            m.reference.as_str(),
        ])
        .map_err(|e| ErpError::Storage(format!("CSV write error: {e}")))?;
    }
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("CSV flush error: {e}")))?;
    String::from_utf8(bytes).map_err(|e| ErpError::Storage(format!("UTF-8 error: {e}")))
}

enum GobdColType {
    Alpha(u32),
    Date,
    Numeric(u32),
}

struct GobdColDef {
    name: &'static str,
    desc: &'static str,
    col_type: GobdColType,
    is_pk: bool,
}

fn append_gobd_table(
    xml: &mut String,
    url: &str,
    name: &str,
    description: &str,
    from: &str,
    to: &str,
    cols: &[GobdColDef],
    foreign_keys: &[(&str, &str)],
) {
    xml.push_str("    <Table>\n");
    let _ = writeln!(xml, "      <URL>{}</URL>", escape_xml(url));
    let _ = writeln!(xml, "      <Name>{}</Name>", escape_xml(name));
    let _ = writeln!(xml, "      <Description>{}</Description>", escape_xml(description));
    xml.push_str("      <Validity>\n        <Range>\n");
    let _ = writeln!(xml, "          <From>{from}</From>");
    let _ = writeln!(xml, "          <To>{to}</To>");
    xml.push_str("        </Range>\n        <Format>YYYYMMDD</Format>\n      </Validity>\n");
    xml.push_str("      <UTF8/>\n");
    xml.push_str("      <DecimalSymbol>.</DecimalSymbol>\n");
    xml.push_str("      <DigitGroupingSymbol>,</DigitGroupingSymbol>\n");
    xml.push_str("      <Range>\n        <From>2</From>\n      </Range>\n");
    xml.push_str("      <VariableLength>\n");
    xml.push_str("        <ColumnDelimiter>,</ColumnDelimiter>\n");
    xml.push_str("        <RecordDelimiter>&#10;</RecordDelimiter>\n");
    xml.push_str("        <TextEncapsulator>&quot;</TextEncapsulator>\n");

    for col in cols {
        let tag = if col.is_pk {
            "VariablePrimaryKey"
        } else {
            "VariableColumn"
        };
        let _ = writeln!(xml, "        <{tag}>");
        let _ = writeln!(xml, "          <Name>{}</Name>", escape_xml(col.name));
        let _ = writeln!(
            xml,
            "          <Description>{}</Description>",
            escape_xml(col.desc)
        );
        match col.col_type {
            GobdColType::Alpha(max_len) => {
                xml.push_str("          <AlphaNumeric/>\n");
                let _ = writeln!(xml, "          <MaxLength>{max_len}</MaxLength>");
            }
            GobdColType::Date => {
                xml.push_str("          <Date>\n            <Format>YYYY-MM-DD</Format>\n          </Date>\n");
            }
            GobdColType::Numeric(acc) => {
                if acc == 0 {
                    xml.push_str("          <Numeric/>\n");
                } else {
                    xml.push_str("          <Numeric>\n");
                    let _ = writeln!(xml, "            <Accuracy>{acc}</Accuracy>");
                    xml.push_str("          </Numeric>\n");
                }
            }
        }
        let _ = writeln!(xml, "        </{tag}>");
    }

    for (fk_col, target_table) in foreign_keys {
        xml.push_str("        <ForeignKey>\n");
        let _ = writeln!(xml, "          <Name>{}</Name>", escape_xml(fk_col));
        let _ = writeln!(
            xml,
            "          <References>{}</References>",
            escape_xml(target_table)
        );
        xml.push_str("        </ForeignKey>\n");
    }

    xml.push_str("      </VariableLength>\n    </Table>\n");
}

fn build_gobd_index_xml(req: &GobdExportRequest) -> String {
    let from_str = req.period_from.format("%Y%m%d").to_string();
    let to_str = req.period_to.format("%Y%m%d").to_string();

    let mut xml = String::with_capacity(8192);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<!DOCTYPE DataSet SYSTEM \"gdpdu-01-08-2002.dtd\">\n");
    xml.push_str("<DataSet>\n");
    xml.push_str("  <Version>1.0</Version>\n");
    xml.push_str("  <DataSupplier>\n");
    let _ = writeln!(xml, "    <Name>{}</Name>", escape_xml(&req.supplier_name));
    let _ = writeln!(
        xml,
        "    <Location>{}</Location>",
        escape_xml(&req.supplier_location)
    );
    let _ = writeln!(xml, "    <Comment>{}</Comment>", escape_xml(&req.comment));
    xml.push_str("  </DataSupplier>\n");
    xml.push_str("  <Media>\n");
    let _ = writeln!(
        xml,
        "    <Name>GoBD-Export-{}-{}-{}</Name>",
        escape_xml(req.company.as_str()),
        from_str,
        to_str
    );

    // 1. Accounts (referenced by Journal)
    append_gobd_table(
        &mut xml,
        "accounts.csv",
        "Accounts",
        "Chart of accounts (Sachkontenstamm)",
        &from_str,
        &to_str,
        &[
            GobdColDef { name: "account_code", desc: "GL account code", col_type: GobdColType::Alpha(16), is_pk: true },
            GobdColDef { name: "account_name", desc: "GL account description", col_type: GobdColType::Alpha(120), is_pk: false },
            GobdColDef { name: "account_type", desc: "Account classification", col_type: GobdColType::Alpha(32), is_pk: false },
            GobdColDef { name: "skr_class", desc: "SKR03/SKR04 class", col_type: GobdColType::Alpha(16), is_pk: false },
        ],
        &[],
    );

    // 2. Journal
    append_gobd_table(
        &mut xml,
        "journal.csv",
        "Journal",
        "General ledger journal entries (Buchungsjournal)",
        &from_str,
        &to_str,
        &[
            GobdColDef { name: "entry_id", desc: "Journal entry identifier", col_type: GobdColType::Alpha(64), is_pk: true },
            GobdColDef { name: "line_no", desc: "Line number within entry", col_type: GobdColType::Numeric(0), is_pk: true },
            GobdColDef { name: "company", desc: "Legal entity company code", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "posting_date", desc: "Posting date (Buchungsdatum)", col_type: GobdColType::Date, is_pk: false },
            GobdColDef { name: "document_date", desc: "Document date (Belegdatum)", col_type: GobdColType::Date, is_pk: false },
            GobdColDef { name: "period", desc: "Fiscal period YYYY-MM", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "reference", desc: "Document reference (Belegnummer)", col_type: GobdColType::Alpha(64), is_pk: false },
            GobdColDef { name: "account_code", desc: "GL account code (Konto)", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "debit", desc: "Transaction debit (Soll)", col_type: GobdColType::Numeric(2), is_pk: false },
            GobdColDef { name: "credit", desc: "Transaction credit (Haben)", col_type: GobdColType::Numeric(2), is_pk: false },
            GobdColDef { name: "currency", desc: "Transaction ISO currency", col_type: GobdColType::Alpha(3), is_pk: false },
            GobdColDef { name: "functional_debit", desc: "Functional currency debit", col_type: GobdColType::Numeric(2), is_pk: false },
            GobdColDef { name: "functional_credit", desc: "Functional currency credit", col_type: GobdColType::Numeric(2), is_pk: false },
            GobdColDef { name: "functional_currency", desc: "Functional ISO currency", col_type: GobdColType::Alpha(3), is_pk: false },
            GobdColDef { name: "cost_center", desc: "Cost center (Kostenstelle)", col_type: GobdColType::Alpha(32), is_pk: false },
            GobdColDef { name: "wbs", desc: "Project WBS code", col_type: GobdColType::Alpha(32), is_pk: false },
            GobdColDef { name: "partner_company", desc: "Intercompany trading partner", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "posted_by", desc: "Posting actor", col_type: GobdColType::Alpha(64), is_pk: false },
            GobdColDef { name: "memo", desc: "Posting text (Buchungstext)", col_type: GobdColType::Alpha(255), is_pk: false },
        ],
        &[("account_code", "Accounts")],
    );

    // 3. Customers
    append_gobd_table(
        &mut xml,
        "customers.csv",
        "Customers",
        "Customer master data (Debitorenstamm)",
        &from_str,
        &to_str,
        &[
            GobdColDef { name: "customer_id", desc: "Customer ID", col_type: GobdColType::Alpha(32), is_pk: true },
            GobdColDef { name: "legal_name", desc: "Legal company name", col_type: GobdColType::Alpha(128), is_pk: false },
            GobdColDef { name: "vat_id", desc: "EU VAT ID / USt-IdNr", col_type: GobdColType::Alpha(32), is_pk: false },
            GobdColDef { name: "country_iso2", desc: "ISO-3166 alpha-2 country", col_type: GobdColType::Alpha(2), is_pk: false },
            GobdColDef { name: "postal_code", desc: "Postal code", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "city", desc: "City", col_type: GobdColType::Alpha(64), is_pk: false },
            GobdColDef { name: "street", desc: "Street address", col_type: GobdColType::Alpha(128), is_pk: false },
        ],
        &[],
    );

    // 4. Vendors
    append_gobd_table(
        &mut xml,
        "vendors.csv",
        "Vendors",
        "Vendor master data (Kreditorenstamm)",
        &from_str,
        &to_str,
        &[
            GobdColDef { name: "vendor_id", desc: "Vendor ID", col_type: GobdColType::Alpha(32), is_pk: true },
            GobdColDef { name: "legal_name", desc: "Legal company name", col_type: GobdColType::Alpha(128), is_pk: false },
            GobdColDef { name: "vat_id", desc: "EU VAT ID / USt-IdNr", col_type: GobdColType::Alpha(32), is_pk: false },
            GobdColDef { name: "country_iso2", desc: "ISO-3166 alpha-2 country", col_type: GobdColType::Alpha(2), is_pk: false },
            GobdColDef { name: "postal_code", desc: "Postal code", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "city", desc: "City", col_type: GobdColType::Alpha(64), is_pk: false },
            GobdColDef { name: "street", desc: "Street address", col_type: GobdColType::Alpha(128), is_pk: false },
        ],
        &[],
    );

    // 5. Stock movements
    append_gobd_table(
        &mut xml,
        "stock_movements.csv",
        "StockMovements",
        "Inventory movements and valuations (Warenbewegungen)",
        &from_str,
        &to_str,
        &[
            GobdColDef { name: "movement_id", desc: "Movement event ID", col_type: GobdColType::Alpha(64), is_pk: true },
            GobdColDef { name: "posting_date", desc: "Movement date", col_type: GobdColType::Date, is_pk: false },
            GobdColDef { name: "company", desc: "Company code", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "plant", desc: "Plant identifier", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "part_id", desc: "Material / part ID", col_type: GobdColType::Alpha(64), is_pk: false },
            GobdColDef { name: "lot_id", desc: "Batch / lot ID", col_type: GobdColType::Alpha(64), is_pk: false },
            GobdColDef { name: "movement_type", desc: "Receipt / issue / transfer", col_type: GobdColType::Alpha(32), is_pk: false },
            GobdColDef { name: "quantity", desc: "Quantity moved", col_type: GobdColType::Numeric(4), is_pk: false },
            GobdColDef { name: "unit", desc: "Unit of measure", col_type: GobdColType::Alpha(16), is_pk: false },
            GobdColDef { name: "unit_cost", desc: "Unit valuation cost", col_type: GobdColType::Numeric(4), is_pk: false },
            GobdColDef { name: "total_value", desc: "Extended inventory value", col_type: GobdColType::Numeric(2), is_pk: false },
            GobdColDef { name: "currency", desc: "Valuation currency", col_type: GobdColType::Alpha(3), is_pk: false },
            GobdColDef { name: "reference", desc: "Order / document reference", col_type: GobdColType::Alpha(64), is_pk: false },
        ],
        &[],
    );

    xml.push_str("  </Media>\n</DataSet>\n");
    xml
}
