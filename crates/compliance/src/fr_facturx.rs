//! France statutory tax, Factur-X EN 16931 CII e-invoicing, and DGFiP FEC audit compliance pack
//! (`jurisdiction_code = "FR"`).
//!
//! Features:
//! - French TVA calculation: 20% standard (`S`), 10% intermediate (`S`), 5.5% reduced (`S`),
//!   2.1% super-reduced (`S`), exempt (`E`), EU intra-community B2B reverse charge (`0%`, `AE`),
//!   and non-EU exports (`0%`, `G`)
//! - Official French identifier validation: SIREN (9-digit Luhn), SIRET (14-digit Luhn), and
//!   French TVA intracommunautaire (`FRxx` + 9-digit SIREN with official modulo-97 key verification)
//! - Genuine **Factur-X 1.07 / ZUGFeRD 2.3 EN 16931** UN/CEFACT D16B Cross-Industry Invoice XML
//!   (`rsm:CrossIndustryInvoice`) validated offline via `xmllint --nonet` against vendored official
//!   `CrossIndustryInvoice_100pD16B.xsd` AND strict FNFE-MPE `Factur-X_EN16931.xsd` plus
//!   exact-`Decimal` EN 16931 arithmetic rules
//! - Genuine **DGFiP FEC (*Fichier des Écritures Comptables*)** generator and validator covering
//!   all 18 mandatory Article A.47 A-1 du LPF columns, `YYYYMMDD` dates, comma decimal separator,
//!   sequential `EcritureNum`, balanced debits == credits per entry, and `<SIREN>FEC<YYYYMMDD>.txt`
//!   filename verification.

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
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};

use crate::de_eu::{is_eu_member_state, validate_eu_vat_id};
use crate::xml_util::{
    checked_add_assign_opt, checked_add_dec, checked_div_dec, checked_mul_dec,
    checked_sub_assign_opt, checked_sub_dec, checked_sum_dec, escape_xml, format_tax_fixed,
    format_unit_price_fixed, round_tax, schemas_dir, validate_xsd,
};

pub const CII_RSM_NS: &str = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";
pub const CII_RAM_NS: &str =
    "urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100";
pub const CII_QDT_NS: &str = "urn:un:unece:uncefact:data:standard:QualifiedDataType:100";
pub const CII_UDT_NS: &str = "urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100";

pub const FACTURX_EN16931_GUIDELINE_URN: &str = "urn:cen.eu:en16931:2017";
pub const FACTURX_EXTENDED_GUIDELINE_URN: &str =
    "urn:cen.eu:en16931:2017#conformant#urn:factur-x.eu:1p0:extended";
pub const FACTURX_BUSINESS_PROCESS_URN: &str = "urn:fdc:peppol.eu:2017:poacc:billing:01:1.0";

pub const FR_REVERSE_CHARGE_NOTE: &str = "Autoliquidation de la TVA - Exoneration TVA art. 262 ter I du CGI / Art. 138 et 196 Directive 2006/112/CE";
pub const FR_EXPORT_NOTE: &str =
    "Exoneration de TVA - Exportation hors Union Europeenne (Art. 262 I du CGI)";
pub const FR_LATE_PAYMENT_NOTE: &str = "En cas de retard de paiement, penalite de 3 fois le taux d'interet legal et indemnite forfaitaire de recouvrement de 40 EUR (Art. L.441-10 du Code de commerce). Pas d'escompte pour paiement anticipe.";

/// The 18 mandatory DGFiP FEC columns per Article A.47 A-1 du Livre des Procédures Fiscales.
pub const FEC_HEADERS: [&str; 18] = [
    "JournalCode",
    "JournalLib",
    "EcritureNum",
    "EcritureDate",
    "CompteNum",
    "CompteLib",
    "CompAuxNum",
    "CompAuxLib",
    "PieceRef",
    "PieceDate",
    "EcritureLib",
    "Debit",
    "Credit",
    "EcritureLet",
    "DateLet",
    "ValidDate",
    "Montantdevise",
    "Idevise",
];

/// Factur-X 1.07 / ZUGFeRD 2.3 CII profile identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FacturXProfile {
    /// EN 16931 (COMFORT): `urn:cen.eu:en16931:2017`
    En16931,
    /// EXTENDED: `urn:cen.eu:en16931:2017#conformant#urn:factur-x.eu:1p0:extended`
    Extended,
}

impl FacturXProfile {
    pub fn guideline_urn(self) -> &'static str {
        match self {
            Self::En16931 => FACTURX_EN16931_GUIDELINE_URN,
            Self::Extended => FACTURX_EXTENDED_GUIDELINE_URN,
        }
    }

    pub fn format_label(self) -> &'static str {
        match self {
            Self::En16931 => "factur-x-en16931-cii-xml",
            Self::Extended => "factur-x-extended-cii-xml",
        }
    }
}

/// French seller legal, banking, and contact configuration for Factur-X CII & Chorus Pro.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrSellerConfig {
    /// 9-digit SIREN or 14-digit SIRET (when `None`, SIREN is extracted from seller `FRxx` VAT ID).
    pub siret: Option<String>,
    pub iban: String,
    pub bic: String,
    pub account_name: String,
    pub contact_name: String,
    pub contact_phone: String,
    pub contact_email: String,
    pub profile: FacturXProfile,
}

impl Default for FrSellerConfig {
    fn default() -> Self {
        Self {
            siret: Some("73282932000074".into()),
            iban: "FR7630006000011234567890189".into(),
            bic: "AGRIFRPPXXX".into(),
            account_name: "BOMCAD Precision France SAS".into(),
            contact_name: "Service Facturation".into(),
            contact_phone: "+33 1 42 68 50 00".into(),
            contact_email: "facturation@bomcad-fr.example".into(),
            profile: FacturXProfile::En16931,
        }
    }
}

/// France statutory TVA, Factur-X EN 16931 CII, and DGFiP FEC compliance pack (`jurisdiction_code = "FR"`).
#[derive(Debug, Clone)]
pub struct FrFacturXPack {
    pub config: FrSellerConfig,
}

impl Default for FrFacturXPack {
    fn default() -> Self {
        Self {
            config: FrSellerConfig::default(),
        }
    }
}

impl FrFacturXPack {
    pub fn new(config: FrSellerConfig) -> Self {
        Self { config }
    }

    /// Generates a Factur-X CII XML with an explicit profile (`En16931` or `Extended`) and runs
    /// full offline `xmllint --nonet` XSD + exact-`Decimal` semantic validation.
    pub fn generate_einvoice_with_profile(
        &self,
        invoice: &TaxInvoice,
        profile: FacturXProfile,
    ) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let _calc = self.calculate_tax(&mut calculated)?;

        let xml = self.render_cii_xml(&calculated, profile)?;
        let kind_suffix = match calculated.kind {
            InvoiceKind::CreditNote => "avoir-facturx",
            InvoiceKind::Standard | InvoiceKind::Intercompany => "facturx",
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

    /// Exports a DGFiP Article A.47 A-1 du LPF **FEC (*Fichier des Écritures Comptables*)** file
    /// (`<SIREN>FEC<YYYYMMDD>.txt`) with all 18 mandatory pipe-delimited columns, `YYYYMMDD` dates,
    /// comma decimal separator, sequential `EcritureNum`, and built-in FEC validation.
    pub fn generate_fec_export(&self, req: &FecExportRequest) -> ErpResult<FecExportBundle> {
        generate_fec_export(req)
    }

    fn render_cii_xml(
        &self,
        invoice: &TaxInvoice,
        profile: FacturXProfile,
    ) -> ErpResult<String> {
        let (_seller_vat_norm, seller_siren_from_vat) = validate_fr_vat_id(&invoice.seller.tax_id)?;
        let seller_siren = if let Some(siret_or_siren) = &self.config.siret {
            let digits = strip_ws(siret_or_siren);
            if digits.len() == 14 {
                validate_siret(&digits)?;
                digits[..9].to_string()
            } else {
                validate_siren(&digits)?
            }
        } else {
            seller_siren_from_vat
        };

        let is_credit_note = invoice.kind == InvoiceKind::CreditNote;
        let type_code = if is_credit_note { "381" } else { "380" };
        let ccy = invoice.currency.as_str();
        let issue_yyyymmdd = invoice.issue_datetime.date_naive().format("%Y%m%d");
        let due_yyyymmdd = invoice.due_date.format("%Y%m%d");

        // Group TVA subtotals by (category_code, rate_percent).
        let mut subtotals: BTreeMap<(String, Decimal), (Decimal, Decimal)> = BTreeMap::new();
        for line in &invoice.lines {
            let pct = round_tax(line.tax_rate * Decimal::from(100), 2);
            let entry = subtotals
                .entry((line.tax_category.clone(), pct))
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            entry.0 += round_tax(line.line_total, 2);
            entry.1 += round_tax(line.tax_amount, 2);
        }
        // Recompute subtotal tax amount at subtotal level per EN 16931 BR-CO-17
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

        let seller_email = invoice
            .seller
            .email
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.config.contact_email);
        let seller_endpoint = invoice
            .seller
            .electronic_address
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(seller_email);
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
            .unwrap_or("comptabilite@client.example");
        let buyer_scheme = invoice
            .buyer
            .electronic_scheme
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("EM");

        let buyer_fr_siren = if invoice.buyer.country_iso2.trim().eq_ignore_ascii_case("FR") {
            validate_fr_vat_id(&invoice.buyer.tax_id)
                .ok()
                .map(|(_, siren)| siren)
        } else {
            None
        };

        let payment_means_code = match invoice.payment_form.trim() {
            "30" | "58" | "59" | "42" | "48" => invoice.payment_form.trim(),
            _ => "58", // SEPA credit transfer
        };

        let mut xml = String::with_capacity(4096);
        xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        let _ = writeln!(
            xml,
            "<rsm:CrossIndustryInvoice xmlns:rsm=\"{CII_RSM_NS}\"\n  xmlns:qdt=\"{CII_QDT_NS}\"\n  xmlns:ram=\"{CII_RAM_NS}\"\n  xmlns:udt=\"{CII_UDT_NS}\">"
        );

        // 1. ExchangedDocumentContext
        xml.push_str("  <rsm:ExchangedDocumentContext>\n");
        xml.push_str("    <ram:BusinessProcessSpecifiedDocumentContextParameter>\n");
        let _ = writeln!(
            xml,
            "      <ram:ID>{}</ram:ID>",
            escape_xml(FACTURX_BUSINESS_PROCESS_URN)
        );
        xml.push_str("    </ram:BusinessProcessSpecifiedDocumentContextParameter>\n");
        xml.push_str("    <ram:GuidelineSpecifiedDocumentContextParameter>\n");
        let _ = writeln!(
            xml,
            "      <ram:ID>{}</ram:ID>",
            escape_xml(profile.guideline_urn())
        );
        xml.push_str("    </ram:GuidelineSpecifiedDocumentContextParameter>\n");
        xml.push_str("  </rsm:ExchangedDocumentContext>\n");

        // 2. ExchangedDocument
        xml.push_str("  <rsm:ExchangedDocument>\n");
        let _ = writeln!(xml, "    <ram:ID>{}</ram:ID>", escape_xml(&invoice.invoice_id));
        let _ = writeln!(xml, "    <ram:TypeCode>{type_code}</ram:TypeCode>");
        xml.push_str("    <ram:IssueDateTime>\n");
        let _ = writeln!(
            xml,
            "      <udt:DateTimeString format=\"102\">{issue_yyyymmdd}</udt:DateTimeString>"
        );
        xml.push_str("    </ram:IssueDateTime>\n");
        xml.push_str("    <ram:IncludedNote>\n");
        let _ = writeln!(
            xml,
            "      <ram:Content>{}</ram:Content>",
            escape_xml(FR_LATE_PAYMENT_NOTE)
        );
        xml.push_str("      <ram:SubjectCode>PMD</ram:SubjectCode>\n");
        xml.push_str("    </ram:IncludedNote>\n");
        if has_ae {
            xml.push_str("    <ram:IncludedNote>\n");
            let _ = writeln!(
                xml,
                "      <ram:Content>{}</ram:Content>",
                escape_xml(FR_REVERSE_CHARGE_NOTE)
            );
            xml.push_str("      <ram:SubjectCode>REG</ram:SubjectCode>\n");
            xml.push_str("    </ram:IncludedNote>\n");
        } else if has_g {
            xml.push_str("    <ram:IncludedNote>\n");
            let _ = writeln!(
                xml,
                "      <ram:Content>{}</ram:Content>",
                escape_xml(FR_EXPORT_NOTE)
            );
            xml.push_str("      <ram:SubjectCode>REG</ram:SubjectCode>\n");
            xml.push_str("    </ram:IncludedNote>\n");
        }
        xml.push_str("  </rsm:ExchangedDocument>\n");

        // 3. SupplyChainTradeTransaction
        xml.push_str("  <rsm:SupplyChainTradeTransaction>\n");

        // 3a. IncludedSupplyChainTradeLineItem (must appear BEFORE header agreement/delivery/settlement)
        for line in &invoice.lines {
            let pct = round_tax(line.tax_rate * Decimal::from(100), 2);
            let unit_code = line.unit.un_cefact_code();
            xml.push_str("    <ram:IncludedSupplyChainTradeLineItem>\n");
            xml.push_str("      <ram:AssociatedDocumentLineDocument>\n");
            let _ = writeln!(xml, "        <ram:LineID>{}</ram:LineID>", line.line_no);
            xml.push_str("      </ram:AssociatedDocumentLineDocument>\n");
            xml.push_str("      <ram:SpecifiedTradeProduct>\n");
            let _ = writeln!(
                xml,
                "        <ram:SellerAssignedID>{}</ram:SellerAssignedID>",
                escape_xml(line.part_id.as_str())
            );
            let _ = writeln!(
                xml,
                "        <ram:Name>{}</ram:Name>",
                escape_xml(&line.description)
            );
            let _ = writeln!(
                xml,
                "        <ram:Description>{}</ram:Description>",
                escape_xml(&line.description)
            );
            xml.push_str("      </ram:SpecifiedTradeProduct>\n");
            xml.push_str("      <ram:SpecifiedLineTradeAgreement>\n");
            xml.push_str("        <ram:NetPriceProductTradePrice>\n");
            let _ = writeln!(
                xml,
                "          <ram:ChargeAmount>{}</ram:ChargeAmount>",
                format_unit_price_fixed(line.unit_price, 2, 6)
            );
            let _ = writeln!(
                xml,
                "          <ram:BasisQuantity unitCode=\"{}\">1</ram:BasisQuantity>",
                escape_xml(unit_code)
            );
            xml.push_str("        </ram:NetPriceProductTradePrice>\n");
            xml.push_str("      </ram:SpecifiedLineTradeAgreement>\n");
            xml.push_str("      <ram:SpecifiedLineTradeDelivery>\n");
            let _ = writeln!(
                xml,
                "        <ram:BilledQuantity unitCode=\"{}\">{}</ram:BilledQuantity>",
                escape_xml(unit_code),
                line.quantity.normalize()
            );
            xml.push_str("      </ram:SpecifiedLineTradeDelivery>\n");
            xml.push_str("      <ram:SpecifiedLineTradeSettlement>\n");
            xml.push_str("        <ram:ApplicableTradeTax>\n");
            xml.push_str("          <ram:TypeCode>VAT</ram:TypeCode>\n");
            let _ = writeln!(
                xml,
                "          <ram:CategoryCode>{}</ram:CategoryCode>",
                escape_xml(&line.tax_category)
            );
            if line.tax_category != "O" {
                let _ = writeln!(
                    xml,
                    "          <ram:RateApplicablePercent>{}</ram:RateApplicablePercent>",
                    format_tax_fixed(pct, 2)
                );
            }
            xml.push_str("        </ram:ApplicableTradeTax>\n");
            xml.push_str("        <ram:SpecifiedTradeSettlementLineMonetarySummation>\n");
            let _ = writeln!(
                xml,
                "          <ram:LineTotalAmount>{}</ram:LineTotalAmount>",
                format_tax_fixed(line.line_total, 2)
            );
            xml.push_str("        </ram:SpecifiedTradeSettlementLineMonetarySummation>\n");
            xml.push_str("      </ram:SpecifiedLineTradeSettlement>\n");
            xml.push_str("    </ram:IncludedSupplyChainTradeLineItem>\n");
        }

        // 3b. ApplicableHeaderTradeAgreement
        xml.push_str("    <ram:ApplicableHeaderTradeAgreement>\n");
        let _ = writeln!(
            xml,
            "      <ram:BuyerReference>{}</ram:BuyerReference>",
            escape_xml(buyer_ref)
        );

        // SellerTradeParty
        xml.push_str("      <ram:SellerTradeParty>\n");
        let _ = writeln!(
            xml,
            "        <ram:Name>{}</ram:Name>",
            escape_xml(&invoice.seller.legal_name)
        );
        xml.push_str("        <ram:SpecifiedLegalOrganization>\n");
        let _ = writeln!(
            xml,
            "          <ram:ID schemeID=\"0002\">{}</ram:ID>",
            escape_xml(&seller_siren)
        );
        let _ = writeln!(
            xml,
            "          <ram:TradingBusinessName>{}</ram:TradingBusinessName>",
            escape_xml(&invoice.seller.legal_name)
        );
        xml.push_str("        </ram:SpecifiedLegalOrganization>\n");
        xml.push_str("        <ram:DefinedTradeContact>\n");
        let _ = writeln!(
            xml,
            "          <ram:PersonName>{}</ram:PersonName>",
            escape_xml(&self.config.contact_name)
        );
        xml.push_str("          <ram:TelephoneUniversalCommunication>\n");
        let _ = writeln!(
            xml,
            "            <ram:CompleteNumber>{}</ram:CompleteNumber>",
            escape_xml(&self.config.contact_phone)
        );
        xml.push_str("          </ram:TelephoneUniversalCommunication>\n");
        xml.push_str("          <ram:EmailURIUniversalCommunication>\n");
        let _ = writeln!(
            xml,
            "            <ram:URIID>{}</ram:URIID>",
            escape_xml(seller_email)
        );
        xml.push_str("          </ram:EmailURIUniversalCommunication>\n");
        xml.push_str("        </ram:DefinedTradeContact>\n");
        xml.push_str("        <ram:PostalTradeAddress>\n");
        let _ = writeln!(
            xml,
            "          <ram:PostcodeCode>{}</ram:PostcodeCode>",
            escape_xml(&invoice.seller.postal_code)
        );
        let _ = writeln!(
            xml,
            "          <ram:LineOne>{}</ram:LineOne>",
            escape_xml(&invoice.seller.street)
        );
        let _ = writeln!(
            xml,
            "          <ram:CityName>{}</ram:CityName>",
            escape_xml(&invoice.seller.city)
        );
        let _ = writeln!(
            xml,
            "          <ram:CountryID>{}</ram:CountryID>",
            escape_xml(&invoice.seller.country_iso2.trim().to_ascii_uppercase())
        );
        xml.push_str("        </ram:PostalTradeAddress>\n");
        xml.push_str("        <ram:URIUniversalCommunication>\n");
        let _ = writeln!(
            xml,
            "          <ram:URIID schemeID=\"{}\">{}</ram:URIID>",
            escape_xml(seller_scheme),
            escape_xml(seller_endpoint)
        );
        xml.push_str("        </ram:URIUniversalCommunication>\n");
        xml.push_str("        <ram:SpecifiedTaxRegistration>\n");
        let _ = writeln!(
            xml,
            "          <ram:ID schemeID=\"VA\">{}</ram:ID>",
            escape_xml(&strip_ws(&invoice.seller.tax_id).to_ascii_uppercase())
        );
        xml.push_str("        </ram:SpecifiedTaxRegistration>\n");
        xml.push_str("      </ram:SellerTradeParty>\n");

        // BuyerTradeParty
        xml.push_str("      <ram:BuyerTradeParty>\n");
        let _ = writeln!(
            xml,
            "        <ram:Name>{}</ram:Name>",
            escape_xml(&invoice.buyer.legal_name)
        );
        if let Some(buyer_siren) = buyer_fr_siren {
            xml.push_str("        <ram:SpecifiedLegalOrganization>\n");
            let _ = writeln!(
                xml,
                "          <ram:ID schemeID=\"0002\">{}</ram:ID>",
                escape_xml(&buyer_siren)
            );
            xml.push_str("        </ram:SpecifiedLegalOrganization>\n");
        }
        xml.push_str("        <ram:PostalTradeAddress>\n");
        let _ = writeln!(
            xml,
            "          <ram:PostcodeCode>{}</ram:PostcodeCode>",
            escape_xml(&invoice.buyer.postal_code)
        );
        let _ = writeln!(
            xml,
            "          <ram:LineOne>{}</ram:LineOne>",
            escape_xml(&invoice.buyer.street)
        );
        let _ = writeln!(
            xml,
            "          <ram:CityName>{}</ram:CityName>",
            escape_xml(&invoice.buyer.city)
        );
        let _ = writeln!(
            xml,
            "          <ram:CountryID>{}</ram:CountryID>",
            escape_xml(&invoice.buyer.country_iso2.trim().to_ascii_uppercase())
        );
        xml.push_str("        </ram:PostalTradeAddress>\n");
        xml.push_str("        <ram:URIUniversalCommunication>\n");
        let _ = writeln!(
            xml,
            "          <ram:URIID schemeID=\"{}\">{}</ram:URIID>",
            escape_xml(buyer_scheme),
            escape_xml(buyer_endpoint)
        );
        xml.push_str("        </ram:URIUniversalCommunication>\n");
        if !invoice.buyer.tax_id.trim().is_empty() {
            xml.push_str("        <ram:SpecifiedTaxRegistration>\n");
            let _ = writeln!(
                xml,
                "          <ram:ID schemeID=\"VA\">{}</ram:ID>",
                escape_xml(&strip_ws(&invoice.buyer.tax_id).to_ascii_uppercase())
            );
            xml.push_str("        </ram:SpecifiedTaxRegistration>\n");
        }
        xml.push_str("      </ram:BuyerTradeParty>\n");

        if let Some(po) = invoice.reference_po.as_deref().filter(|s| !s.trim().is_empty()) {
            xml.push_str("      <ram:BuyerOrderReferencedDocument>\n");
            let _ = writeln!(
                xml,
                "        <ram:IssuerAssignedID>{}</ram:IssuerAssignedID>",
                escape_xml(po)
            );
            xml.push_str("      </ram:BuyerOrderReferencedDocument>\n");
        }
        xml.push_str("    </ram:ApplicableHeaderTradeAgreement>\n");

        // 3c. ApplicableHeaderTradeDelivery
        xml.push_str("    <ram:ApplicableHeaderTradeDelivery>\n");
        xml.push_str("      <ram:ActualDeliverySupplyChainEvent>\n");
        xml.push_str("        <ram:OccurrenceDateTime>\n");
        let _ = writeln!(
            xml,
            "          <udt:DateTimeString format=\"102\">{issue_yyyymmdd}</udt:DateTimeString>"
        );
        xml.push_str("        </ram:OccurrenceDateTime>\n");
        xml.push_str("      </ram:ActualDeliverySupplyChainEvent>\n");
        xml.push_str("    </ram:ApplicableHeaderTradeDelivery>\n");

        // 3d. ApplicableHeaderTradeSettlement
        xml.push_str("    <ram:ApplicableHeaderTradeSettlement>\n");
        let _ = writeln!(
            xml,
            "      <ram:PaymentReference>{}</ram:PaymentReference>",
            escape_xml(&invoice.invoice_id)
        );
        let _ = writeln!(
            xml,
            "      <ram:InvoiceCurrencyCode>{}</ram:InvoiceCurrencyCode>",
            escape_xml(ccy)
        );
        xml.push_str("      <ram:SpecifiedTradeSettlementPaymentMeans>\n");
        let _ = writeln!(
            xml,
            "        <ram:TypeCode>{}</ram:TypeCode>",
            escape_xml(payment_means_code)
        );
        xml.push_str("        <ram:PayeePartyCreditorFinancialAccount>\n");
        let _ = writeln!(
            xml,
            "          <ram:IBANID>{}</ram:IBANID>",
            escape_xml(&self.config.iban)
        );
        let _ = writeln!(
            xml,
            "          <ram:AccountName>{}</ram:AccountName>",
            escape_xml(&self.config.account_name)
        );
        xml.push_str("        </ram:PayeePartyCreditorFinancialAccount>\n");
        xml.push_str("        <ram:PayeeSpecifiedCreditorFinancialInstitution>\n");
        let _ = writeln!(
            xml,
            "          <ram:BICID>{}</ram:BICID>",
            escape_xml(&self.config.bic)
        );
        xml.push_str("        </ram:PayeeSpecifiedCreditorFinancialInstitution>\n");
        xml.push_str("      </ram:SpecifiedTradeSettlementPaymentMeans>\n");

        // Header ApplicableTradeTax blocks (exact Factur-X EN 16931 sequence order!)
        for ((cat, pct), (base, tax_amt)) in &subtotals {
            xml.push_str("      <ram:ApplicableTradeTax>\n");
            let _ = writeln!(
                xml,
                "        <ram:CalculatedAmount>{}</ram:CalculatedAmount>",
                format_tax_fixed(*tax_amt, 2)
            );
            xml.push_str("        <ram:TypeCode>VAT</ram:TypeCode>\n");
            match cat.as_str() {
                "AE" => {
                    let _ = writeln!(
                        xml,
                        "        <ram:ExemptionReason>{}</ram:ExemptionReason>",
                        escape_xml(FR_REVERSE_CHARGE_NOTE)
                    );
                }
                "G" => {
                    let _ = writeln!(
                        xml,
                        "        <ram:ExemptionReason>{}</ram:ExemptionReason>",
                        escape_xml(FR_EXPORT_NOTE)
                    );
                }
                "E" => {
                    xml.push_str("        <ram:ExemptionReason>Operation exoneree de TVA conformement au CGI</ram:ExemptionReason>\n");
                }
                "O" => {
                    xml.push_str("        <ram:ExemptionReason>Not subject to VAT</ram:ExemptionReason>\n");
                }
                _ => {}
            }
            let _ = writeln!(
                xml,
                "        <ram:BasisAmount>{}</ram:BasisAmount>",
                format_tax_fixed(*base, 2)
            );
            let _ = writeln!(
                xml,
                "        <ram:CategoryCode>{}</ram:CategoryCode>",
                escape_xml(cat)
            );
            match cat.as_str() {
                "AE" => {
                    xml.push_str("        <ram:ExemptionReasonCode>VATEX-EU-AE</ram:ExemptionReasonCode>\n");
                }
                "G" => {
                    xml.push_str("        <ram:ExemptionReasonCode>VATEX-EU-G</ram:ExemptionReasonCode>\n");
                }
                "O" => {
                    xml.push_str("        <ram:ExemptionReasonCode>VATEX-EU-O</ram:ExemptionReasonCode>\n");
                }
                _ => {}
            }
            if cat != "O" {
                let _ = writeln!(
                    xml,
                    "        <ram:RateApplicablePercent>{}</ram:RateApplicablePercent>",
                    format_tax_fixed(*pct, 2)
                );
            }
            xml.push_str("      </ram:ApplicableTradeTax>\n");
        }

        // PaymentTerms
        xml.push_str("      <ram:SpecifiedTradePaymentTerms>\n");
        if !invoice.payment_terms.trim().is_empty() {
            let _ = writeln!(
                xml,
                "        <ram:Description>{}</ram:Description>",
                escape_xml(&invoice.payment_terms)
            );
        }
        xml.push_str("        <ram:DueDateDateTime>\n");
        let _ = writeln!(
            xml,
            "          <udt:DateTimeString format=\"102\">{due_yyyymmdd}</udt:DateTimeString>"
        );
        xml.push_str("        </ram:DueDateDateTime>\n");
        xml.push_str("      </ram:SpecifiedTradePaymentTerms>\n");

        // Header MonetarySummation
        xml.push_str("      <ram:SpecifiedTradeSettlementHeaderMonetarySummation>\n");
        let _ = writeln!(
            xml,
            "        <ram:LineTotalAmount>{}</ram:LineTotalAmount>",
            format_tax_fixed(invoice.subtotal, 2)
        );
        let _ = writeln!(
            xml,
            "        <ram:TaxBasisTotalAmount>{}</ram:TaxBasisTotalAmount>",
            format_tax_fixed(invoice.subtotal, 2)
        );
        let _ = writeln!(
            xml,
            "        <ram:TaxTotalAmount currencyID=\"{}\">{}</ram:TaxTotalAmount>",
            escape_xml(ccy),
            format_tax_fixed(invoice.tax_total, 2)
        );
        let _ = writeln!(
            xml,
            "        <ram:GrandTotalAmount>{}</ram:GrandTotalAmount>",
            format_tax_fixed(invoice.grand_total, 2)
        );
        let _ = writeln!(
            xml,
            "        <ram:DuePayableAmount>{}</ram:DuePayableAmount>",
            format_tax_fixed(invoice.grand_total, 2)
        );
        xml.push_str("      </ram:SpecifiedTradeSettlementHeaderMonetarySummation>\n");
        xml.push_str("    </ram:ApplicableHeaderTradeSettlement>\n");
        xml.push_str("  </rsm:SupplyChainTradeTransaction>\n");
        xml.push_str("</rsm:CrossIndustryInvoice>\n");

        Ok(xml)
    }
}

impl CompliancePack for FrFacturXPack {
    fn jurisdiction_code(&self) -> &str {
        "FR"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        if invoice.lines.is_empty() {
            return Err(ErpError::Validation(
                "FR Factur-X invoice must contain at least one line".into(),
            ));
        }

        let seller_country = invoice.seller.country_iso2.trim().to_ascii_uppercase();
        if seller_country != "FR" {
            return Err(ErpError::Validation(format!(
                "FrFacturXPack requires seller country 'FR', got '{seller_country}'"
            )));
        }
        validate_fr_vat_id(&invoice.seller.tax_id)?;

        let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();
        let buyer_is_fr = buyer_country == "FR";
        let buyer_is_eu_other = !buyer_is_fr && is_eu_member_state(&buyer_country);

        let mut subtotal = Decimal::ZERO;
        let mut tax_total = Decimal::ZERO;
        let mut grouped: BTreeMap<(String, Decimal), (Decimal, Decimal, bool)> = BTreeMap::new();
        let mut exempt_reason: Option<String> = None;

        if buyer_is_eu_other {
            if invoice.buyer.tax_id.trim().is_empty() {
                return Err(ErpError::Validation(format!(
                    "EU intra-community B2B reverse charge from FR to {buyer_country} requires buyer EU VAT ID"
                )));
            }
            validate_eu_vat_id(&invoice.buyer.tax_id, &buyer_country)?;
            exempt_reason = Some(FR_REVERSE_CHARGE_NOTE.into());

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
        } else if !buyer_is_fr {
            exempt_reason = Some(FR_EXPORT_NOTE.into());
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
            // French domestic TVA: 20% standard, 10% intermediate, 5.5% reduced, 2.1% super-reduced, or E exempt.
            if !invoice.buyer.tax_id.trim().is_empty() {
                validate_fr_vat_id(&invoice.buyer.tax_id)?;
            }

            let rate_20 = Decimal::new(20, 2);
            let rate_10 = Decimal::new(10, 2);
            let rate_5_5 = Decimal::new(55, 3);
            let rate_2_1 = Decimal::new(21, 3);

            for line in &mut invoice.lines {
                line.line_total = round_tax(line.quantity * line.unit_price, 2);
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;

                let cat_upper = line.tax_category.trim().to_ascii_uppercase();
                let (cat, rate) = if cat_upper == "E" || cat_upper == "EXEMPT" {
                    ("E".to_string(), Decimal::ZERO)
                } else if cat_upper == "O" {
                    ("O".to_string(), Decimal::ZERO)
                } else if cat_upper == "INTERMEDIATE"
                    || cat_upper == "S10"
                    || cat_upper == "FR_10"
                    || line.tax_rate == rate_10
                {
                    ("S".to_string(), rate_10)
                } else if cat_upper == "REDUCED"
                    || cat_upper == "S5.5"
                    || cat_upper == "S55"
                    || cat_upper == "FR_5.5"
                    || line.tax_rate == rate_5_5
                {
                    ("S".to_string(), rate_5_5)
                } else if cat_upper == "SUPER_REDUCED"
                    || cat_upper == "S2.1"
                    || cat_upper == "FR_2.1"
                    || line.tax_rate == rate_2_1
                {
                    ("S".to_string(), rate_2_1)
                } else {
                    ("S".to_string(), rate_20)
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
                jurisdiction: if buyer_is_fr {
                    "FR".into()
                } else {
                    format!("FR->{buyer_country}")
                },
                tax_type: "TVA".into(),
                category: cat,
                taxable_base: round_tax(base, 2),
                rate,
                amount: round_tax(amt, 2),
                reverse_charge: rc,
            })
            .collect();

        Ok(TaxCalculationResult {
            jurisdiction: if buyer_is_fr {
                "FR".into()
            } else if buyer_is_eu_other {
                format!("FR-EU-RC-{buyer_country}")
            } else {
                format!("FR-EXPORT-{buyer_country}")
            },
            breakdown,
            total_tax: tax_total,
            total_withholding: Decimal::ZERO,
            exempt_reason,
        })
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        self.generate_einvoice_with_profile(invoice, self.config.profile)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        if artifact.format.eq_ignore_ascii_case("fr-fec-txt")
            || artifact.filename.to_ascii_lowercase().ends_with(".txt")
        {
            let content = std::str::from_utf8(&artifact.content)
                .map_err(|e| ErpError::Validation(format!("FEC file is not valid UTF-8: {e}")))?;
            return Ok(validate_fec_export(&artifact.filename, content));
        }

        let fr_dir = schemas_dir().join("fr");
        let catalog = fr_dir.join("catalog.xml");
        let xml_str = std::str::from_utf8(&artifact.content).map_err(|e| {
            ErpError::Validation(format!("Factur-X CII XML is not valid UTF-8: {e}"))
        })?;

        let mut errors = Vec::new();
        let warnings = Vec::new();

        // 1. Official UN/CEFACT D16B CrossIndustryInvoice XSD validation via xmllint --nonet
        let cii_xsd = fr_dir.join("cii").join("CrossIndustryInvoice_100pD16B.xsd");
        let cii_outcome = validate_xsd(&artifact.content, &cii_xsd, &catalog)?;
        if !cii_outcome.valid {
            for e in cii_outcome.errors {
                errors.push(format!("[CII-D16B-XSD] {e}"));
            }
        }

        // 2. Official FNFE-MPE Factur-X EN 16931 profile XSD validation via xmllint --nonet
        let fx_xsd = fr_dir.join("facturx-en16931").join("Factur-X_EN16931.xsd");
        let fx_outcome = validate_xsd(&artifact.content, &fx_xsd, &catalog)?;
        if !fx_outcome.valid {
            for e in fx_outcome.errors {
                errors.push(format!("[Factur-X-EN16931-XSD] {e}"));
            }
        }

        // 3. Exact-Decimal EN 16931 CII semantic & arithmetic checks
        if let Err(e) = validate_cii_en16931_semantics(xml_str, &mut errors) {
            errors.push(format!("[Factur-X-Parse] {e}"));
        }

        Ok(ValidationReport {
            valid: errors.is_empty(),
            validator:
                "xmllint-xsd:CrossIndustryInvoice_100pD16B.xsd+Factur-X_EN16931.xsd+rust-decimal-rules"
                    .into(),
            errors,
            warnings,
        })
    }
}

// ============================================================================
// French SIREN / SIRET / TVA Intracommunautaire Validation
// ============================================================================

fn strip_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '-').collect()
}

fn luhn_check(digits: &str) -> bool {
    let mut sum = 0u32;
    for (idx, ch) in digits.chars().rev().enumerate() {
        let Some(mut d) = ch.to_digit(10) else {
            return false;
        };
        if idx % 2 == 1 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    sum % 10 == 0
}

/// Validates a 9-digit French SIREN number (format + Luhn checksum).
pub fn validate_siren(siren: &str) -> ErpResult<String> {
    let norm = strip_ws(siren);
    if norm.len() != 9 || !norm.chars().all(|c| c.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "invalid French SIREN '{siren}': must be exactly 9 numeric digits"
        )));
    }
    if norm == "000000000" || !luhn_check(&norm) {
        return Err(ErpError::Validation(format!(
            "invalid French SIREN '{siren}': failed Luhn checksum"
        )));
    }
    Ok(norm)
}

/// Validates a 14-digit French SIRET number (valid 9-digit SIREN prefix + 5-digit NIC + Luhn checksum).
pub fn validate_siret(siret: &str) -> ErpResult<String> {
    let norm = strip_ws(siret);
    if norm.len() != 14 || !norm.chars().all(|c| c.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "invalid French SIRET '{siret}': must be exactly 14 numeric digits"
        )));
    }
    validate_siren(&norm[..9])?;
    // Special historical La Poste exception (SIREN 356000000): sum of digits mod 5 == 0
    let valid_checksum = if norm.starts_with("356000000") {
        let digit_sum: u32 = norm.chars().filter_map(|c| c.to_digit(10)).sum();
        digit_sum % 5 == 0
    } else {
        luhn_check(&norm)
    };
    if !valid_checksum {
        return Err(ErpError::Validation(format!(
            "invalid French SIRET '{siret}': failed Luhn checksum"
        )));
    }
    Ok(norm)
}

/// Computes the official 2-digit French TVA intracommunautaire key for a valid 9-digit SIREN:
/// `key = (12 + 3 * (siren % 97)) % 97`.
pub fn compute_fr_vat_id_from_siren(siren: &str) -> ErpResult<String> {
    let s = validate_siren(siren)?;
    let num: u64 = s
        .parse()
        .map_err(|_| ErpError::Validation(format!("non-numeric SIREN '{siren}'")))?;
    let key = (12 + 3 * (num % 97)) % 97;
    Ok(format!("FR{key:02}{s}"))
}

/// Official DGFiP / European Commission VIES 34-character alphabet for French TVA check keys
/// (excludes `I` and `O`).
const FR_VAT_KEY_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// Validates a French TVA intracommunautaire number (`FR` + 2-char numeric or alphanumeric DGFiP
/// check key + 9-digit Luhn SIREN), returning `(normalized_vat_id, siren)`.
pub fn validate_fr_vat_id(vat_id: &str) -> ErpResult<(String, String)> {
    let norm = strip_ws(vat_id).to_ascii_uppercase();
    let re = Regex::new(r"^FR([A-HJ-NP-Z0-9]{2})(\d{9})$").expect("valid FR VAT regex");
    let Some(caps) = re.captures(&norm) else {
        return Err(ErpError::Validation(format!(
            "invalid French TVA intracommunautaire '{vat_id}': expected FRxx followed by 9-digit SIREN"
        )));
    };
    let key_str = &caps[1];
    let siren_str = &caps[2];
    let siren = validate_siren(siren_str)?;

    if key_str.chars().all(|c| c.is_ascii_digit()) {
        let expected_vat = compute_fr_vat_id_from_siren(&siren)?;
        if norm != expected_vat {
            return Err(ErpError::Validation(format!(
                "invalid French TVA intracommunautaire '{vat_id}': check key does not match SIREN {siren} (expected {expected_vat})"
            )));
        }
    } else {
        // Official DGFiP alphanumeric ("nouvelle clé") check-key formula:
        // Alphabet: 0-9, A-H, J-N, P-Z (34 chars, omitting I and O).
        // If C1 is digit:  S = idx(C1) * 24 + idx(C2) - 10
        // If C1 is letter: S = idx(C1) * 34 + idx(C2) - 100
        // Valid iff (SIREN + 1 + S / 11) % 11 == S % 11.
        let kb = key_str.as_bytes();
        let v0 = FR_VAT_KEY_ALPHABET
            .iter()
            .position(|&b| b == kb[0])
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "invalid French TVA intracommunautaire '{vat_id}': invalid check-key character '{}'",
                    kb[0] as char
                ))
            })?;
        let v1 = FR_VAT_KEY_ALPHABET
            .iter()
            .position(|&b| b == kb[1])
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "invalid French TVA intracommunautaire '{vat_id}': invalid check-key character '{}'",
                    kb[1] as char
                ))
            })?;
        let s_val = if kb[0].is_ascii_digit() {
            v0 * 24 + v1 - 10
        } else {
            v0 * 34 + v1 - 100
        };
        let siren_num: u64 = siren.parse().map_err(|_| {
            ErpError::Validation(format!("invalid SIREN numeric value '{siren}'"))
        })?;
        let s_u64 = s_val as u64;
        if (siren_num + 1 + (s_u64 / 11)) % 11 != (s_u64 % 11) {
            return Err(ErpError::Validation(format!(
                "invalid French TVA intracommunautaire '{vat_id}': alphanumeric DGFiP check key '{key_str}' does not match SIREN {siren}"
            )));
        }
    }
    Ok((norm, siren))
}

// ============================================================================
// Exact-Decimal Factur-X EN 16931 CII Semantic Validator
// ============================================================================

#[derive(Default)]
struct ParsedCiiHeaderTax {
    calculated_amount: Option<Decimal>,
    basis_amount: Option<Decimal>,
    category_code: String,
    rate_percent: Option<Decimal>,
    exemption_reason_code: Option<String>,
}

#[derive(Default)]
struct ParsedCiiLine {
    line_total: Option<Decimal>,
    category_code: String,
    rate_percent: Option<Decimal>,
}

#[derive(Default)]
struct ParsedCiiAllowanceCharge {
    charge_indicator: Option<bool>,
    actual_amount: Option<Decimal>,
    category_code: String,
    rate_percent: Option<Decimal>,
}

fn cii_en16931_tax_group_key(
    category_code: &str,
    rate_percent: Option<Decimal>,
) -> (String, Option<Decimal>) {
    let cat = category_code.trim().to_ascii_uppercase();
    let rate = match cat.as_str() {
        "O" => rate_percent.map(|p| p.normalize()),
        "Z" | "E" | "AE" | "K" | "G" => match rate_percent {
            None => Some(Decimal::ZERO),
            Some(p) if p.is_zero() => Some(Decimal::ZERO),
            Some(p) => Some(p.normalize()),
        },
        _ => rate_percent.map(|p| p.normalize()),
    };
    (cat, rate)
}

fn cii_en16931_category_taxable_rule(category_code: &str) -> &'static str {
    match category_code {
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

fn validate_cii_en16931_semantics(xml: &str, errors: &mut Vec<String>) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);

    let mut path: Vec<String> = Vec::new();
    let mut text_stack: Vec<String> = Vec::new();
    let mut buf = Vec::new();

    let mut guideline_id = String::new();
    let mut doc_id = String::new();
    let mut invoice_currency = String::new();
    let mut seller_country = String::new();
    let mut buyer_country = String::new();
    let mut seller_vat_ids: Vec<String> = Vec::new();
    let mut buyer_vat_ids: Vec<String> = Vec::new();
    let mut current_tax_reg_scheme: Option<String> = None;

    let mut parsed_lines: Vec<ParsedCiiLine> = Vec::new();
    let mut current_line: Option<ParsedCiiLine> = None;
    let mut doc_allowance_charges: Vec<ParsedCiiAllowanceCharge> = Vec::new();
    let mut current_doc_ac: Option<ParsedCiiAllowanceCharge> = None;
    let mut header_taxes: Vec<ParsedCiiHeaderTax> = Vec::new();
    let mut current_tax: Option<ParsedCiiHeaderTax> = None;

    let mut sum_line_total: Option<Decimal> = None;
    let mut sum_allowance_total: Option<Decimal> = None;
    let mut sum_charge_total: Option<Decimal> = None;
    let mut sum_tax_basis: Option<Decimal> = None;
    let mut tax_total_amounts: Vec<(Option<String>, Decimal)> = Vec::new();
    let mut current_tax_total_ccy: Option<String> = None;
    let mut sum_grand_total: Option<Decimal> = None;
    let mut sum_due_payable: Option<Decimal> = None;
    let mut sum_prepaid: Option<Decimal> = None;
    let mut sum_rounding: Option<Decimal> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                path.push(local);
                text_stack.push(String::new());
                let joined = path.join("/");
                match joined.as_str() {
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/IncludedSupplyChainTradeLineItem" => {
                        current_line = Some(ParsedCiiLine::default());
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/ApplicableTradeTax" => {
                        current_tax = Some(ParsedCiiHeaderTax::default());
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeAllowanceCharge" => {
                        current_doc_ac = Some(ParsedCiiAllowanceCharge::default());
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/SellerTradeParty/SpecifiedTaxRegistration/ID"
                    | "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/BuyerTradeParty/SpecifiedTaxRegistration/ID" => {
                        current_tax_reg_scheme = e.attributes().flatten().find_map(|attr| {
                            if attr.key.local_name().as_ref() == b"schemeID" {
                                attr.unescape_value()
                                    .ok()
                                    .map(|v| v.trim().to_ascii_uppercase())
                            } else {
                                None
                            }
                        });
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/TaxTotalAmount" => {
                        current_tax_total_ccy = e.attributes().flatten().find_map(|attr| {
                            if attr.key.local_name().as_ref() == b"currencyID" {
                                attr.unescape_value()
                                    .ok()
                                    .map(|v| v.trim().to_ascii_uppercase())
                            } else {
                                None
                            }
                        });
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let joined = if path.is_empty() {
                    local
                } else {
                    format!("{}/{local}", path.join("/"))
                };
                if matches!(
                    joined.as_str(),
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/SellerTradeParty/SpecifiedTaxRegistration/ID"
                        | "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/BuyerTradeParty/SpecifiedTaxRegistration/ID"
                ) {
                    let scheme = e.attributes().flatten().find_map(|attr| {
                        if attr.key.local_name().as_ref() == b"schemeID" {
                            attr.unescape_value()
                                .ok()
                                .map(|v| v.trim().to_ascii_uppercase())
                        } else {
                            None
                        }
                    });
                    if scheme.as_deref() == Some("VA") {
                        if joined.contains("/SellerTradeParty/") {
                            seller_vat_ids.push(String::new());
                        } else {
                            buyer_vat_ids.push(String::new());
                        }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                let chunk = t.unescape().map_err(|e| e.to_string())?;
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
                match joined.as_str() {
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/SellerTradeParty/SpecifiedTaxRegistration/ID" => {
                        if current_tax_reg_scheme.take().as_deref() == Some("VA") {
                            seller_vat_ids.push(text.clone());
                        }
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/BuyerTradeParty/SpecifiedTaxRegistration/ID" => {
                        if current_tax_reg_scheme.take().as_deref() == Some("VA") {
                            buyer_vat_ids.push(text.clone());
                        }
                    }
                    _ => {}
                }
                if !text.is_empty() {
                    match joined.as_str() {
                        "CrossIndustryInvoice/ExchangedDocumentContext/GuidelineSpecifiedDocumentContextParameter/ID" => {
                            guideline_id = text;
                        }
                        "CrossIndustryInvoice/ExchangedDocument/ID" => {
                            doc_id = text;
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/SellerTradeParty/PostalTradeAddress/CountryID" => {
                            seller_country = text;
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeAgreement/BuyerTradeParty/PostalTradeAddress/CountryID" => {
                            buyer_country = text.to_ascii_uppercase();
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/InvoiceCurrencyCode" => {
                            invoice_currency = text.to_ascii_uppercase();
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/IncludedSupplyChainTradeLineItem/SpecifiedLineTradeSettlement/ApplicableTradeTax/CategoryCode" => {
                            if let Some(line) = current_line.as_mut() {
                                line.category_code = text;
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/IncludedSupplyChainTradeLineItem/SpecifiedLineTradeSettlement/ApplicableTradeTax/RateApplicablePercent" => {
                            if let Some(line) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => line.rate_percent = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[CII-Math] non-numeric line RateApplicablePercent '{text}'"
                                    )),
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/IncludedSupplyChainTradeLineItem/SpecifiedLineTradeSettlement/SpecifiedTradeSettlementLineMonetarySummation/LineTotalAmount" => {
                            if let Some(line) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => line.line_total = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[CII-Math] non-numeric line LineTotalAmount '{text}'"
                                    )),
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeAllowanceCharge/ChargeIndicator/Indicator" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                ac.charge_indicator = match text.as_str() {
                                    "true" | "1" => Some(true),
                                    "false" | "0" => Some(false),
                                    _ => None,
                                };
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeAllowanceCharge/ActualAmount" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => ac.actual_amount = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[CII-Math] non-numeric AllowanceCharge ActualAmount '{text}'"
                                    )),
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeAllowanceCharge/CategoryTradeTax/CategoryCode" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                ac.category_code = text;
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeAllowanceCharge/CategoryTradeTax/RateApplicablePercent" => {
                            if let Some(ac) = current_doc_ac.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => ac.rate_percent = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[CII-Math] non-numeric AllowanceCharge RateApplicablePercent '{text}'"
                                    )),
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/ApplicableTradeTax/CalculatedAmount" => {
                            if let Some(tax) = current_tax.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => tax.calculated_amount = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[BR-CO-17] non-numeric ApplicableTradeTax/CalculatedAmount '{text}'"
                                    )),
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/ApplicableTradeTax/BasisAmount" => {
                            if let Some(tax) = current_tax.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => tax.basis_amount = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[BR-CO-17] non-numeric ApplicableTradeTax/BasisAmount '{text}'"
                                    )),
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/ApplicableTradeTax/CategoryCode" => {
                            if let Some(tax) = current_tax.as_mut() {
                                tax.category_code = text;
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/ApplicableTradeTax/ExemptionReasonCode" => {
                            if let Some(tax) = current_tax.as_mut() {
                                tax.exemption_reason_code = Some(text);
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/ApplicableTradeTax/RateApplicablePercent" => {
                            if let Some(tax) = current_tax.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => tax.rate_percent = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[BR-CO-17] non-numeric ApplicableTradeTax/RateApplicablePercent '{text}'"
                                    )),
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/LineTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_line_total = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-10] non-numeric Header LineTotalAmount '{text}'"
                                )),
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/AllowanceTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_allowance_total = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-11] non-numeric Header AllowanceTotalAmount '{text}'"
                                )),
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/ChargeTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_charge_total = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-12] non-numeric Header ChargeTotalAmount '{text}'"
                                )),
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/TaxBasisTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_tax_basis = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-13] non-numeric Header TaxBasisTotalAmount '{text}'"
                                )),
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/TaxTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => tax_total_amounts.push((current_tax_total_ccy.take(), d)),
                                Err(_) => {
                                    errors.push(format!(
                                        "[BR-CO-14] non-numeric TaxTotalAmount '{text}'"
                                    ));
                                    current_tax_total_ccy = None;
                                }
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/GrandTotalAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_grand_total = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-15] non-numeric Header GrandTotalAmount '{text}'"
                                )),
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/TotalPrepaidAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_prepaid = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-16] non-numeric Header TotalPrepaidAmount '{text}'"
                                )),
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/RoundingAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_rounding = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-16] non-numeric Header RoundingAmount '{text}'"
                                )),
                            }
                        }
                        "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/DuePayableAmount" => {
                            match text.parse::<Decimal>() {
                                Ok(d) => sum_due_payable = Some(d),
                                Err(_) => errors.push(format!(
                                    "[BR-CO-16] non-numeric Header DuePayableAmount '{text}'"
                                )),
                            }
                        }
                        _ => {}
                    }
                }
                match joined.as_str() {
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/IncludedSupplyChainTradeLineItem" => {
                        if let Some(line) = current_line.take() {
                            parsed_lines.push(line);
                        }
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/ApplicableTradeTax" => {
                        if let Some(tax) = current_tax.take() {
                            header_taxes.push(tax);
                        }
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeAllowanceCharge" => {
                        if let Some(ac) = current_doc_ac.take() {
                            doc_allowance_charges.push(ac);
                        }
                    }
                    "CrossIndustryInvoice/SupplyChainTradeTransaction/ApplicableHeaderTradeSettlement/SpecifiedTradeSettlementHeaderMonetarySummation/TaxTotalAmount" => {
                        current_tax_total_ccy = None;
                    }
                    _ => {}
                }
                path.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("XML parse error at {}: {e}", reader.error_position())),
            _ => {}
        }
        buf.clear();
    }

    if !guideline_id.starts_with("urn:cen.eu:en16931:2017") {
        errors.push(format!(
            "[Factur-X] invalid GuidelineSpecifiedDocumentContextParameter/ID '{guideline_id}'"
        ));
    }
    if doc_id.is_empty() {
        errors.push("[Factur-X] missing ExchangedDocument/ID".into());
    }
    if invoice_currency.len() != 3 {
        errors.push(format!(
            "[Factur-X] invalid InvoiceCurrencyCode '{invoice_currency}'"
        ));
    }
    if seller_country != "FR" {
        errors.push(format!(
            "[Factur-X] expected Seller CountryID 'FR', got '{seller_country}'"
        ));
    }
    if seller_vat_ids.is_empty() {
        errors.push(
            "[Factur-X] invalid Seller FR VAT ID: missing SpecifiedTaxRegistration/ID with schemeID='VA'"
                .into(),
        );
    } else {
        if seller_vat_ids.len() > 1 {
            errors.push(format!(
                "[Factur-X] duplicate Seller VAT registration (schemeID='VA', found {}, maximum 1 allowed)",
                seller_vat_ids.len()
            ));
        }
        for vat in &seller_vat_ids {
            if let Err(e) = validate_fr_vat_id(vat) {
                errors.push(format!("[Factur-X] invalid Seller FR VAT ID: {e}"));
            }
        }
    }
    if buyer_vat_ids.len() > 1 {
        errors.push(format!(
            "[Factur-X] duplicate Buyer VAT registration (schemeID='VA', found {}, maximum 1 allowed)",
            buyer_vat_ids.len()
        ));
    }
    if parsed_lines.is_empty() {
        errors.push(
            "[Factur-X] invoice must have at least one IncludedSupplyChainTradeLineItem".into(),
        );
    }

    let lines_sum_opt = checked_sum_dec(
        parsed_lines.iter().filter_map(|l| l.line_total),
        "FR-Math",
        "BR-CO-10 sum(Line LineTotalAmount)",
        errors,
    );
    if let Some(lta) = sum_line_total {
        if let Some(lines_sum) = lines_sum_opt
            && round_tax(lta, 2) != round_tax(lines_sum, 2)
        {
            errors.push(format!(
                "[BR-CO-10] Header LineTotalAmount ({lta}) != sum(Line LineTotalAmount) ({lines_sum})"
            ));
        }
    } else {
        errors.push("[Factur-X] missing Header LineTotalAmount".into());
    }

    // BR-CO-11 / BR-CO-12: Document-level allowances & charges reconciliation.
    let allowance_total = sum_allowance_total.unwrap_or(Decimal::ZERO);
    let charge_total = sum_charge_total.unwrap_or(Decimal::ZERO);
    let sum_doc_allowances_opt = checked_sum_dec(
        doc_allowance_charges
            .iter()
            .filter(|ac| ac.charge_indicator == Some(false))
            .filter_map(|ac| ac.actual_amount),
        "FR-Math",
        "BR-CO-11 sum(document allowances)",
        errors,
    )
    .map(|v| round_tax(v, 2));
    let sum_doc_charges_opt = checked_sum_dec(
        doc_allowance_charges
            .iter()
            .filter(|ac| ac.charge_indicator == Some(true))
            .filter_map(|ac| ac.actual_amount),
        "FR-Math",
        "BR-CO-12 sum(document charges)",
        errors,
    )
    .map(|v| round_tax(v, 2));
    if let Some(sum_doc_allowances) = sum_doc_allowances_opt
        && (sum_allowance_total.is_some() || !sum_doc_allowances.is_zero())
        && round_tax(allowance_total, 2) != sum_doc_allowances
    {
        errors.push(format!(
            "[BR-CO-11] Header AllowanceTotalAmount ({allowance_total}) != sum(document allowances) ({sum_doc_allowances})"
        ));
    }
    if let Some(sum_doc_charges) = sum_doc_charges_opt
        && (sum_charge_total.is_some() || !sum_doc_charges.is_zero())
        && round_tax(charge_total, 2) != sum_doc_charges
    {
        errors.push(format!(
            "[BR-CO-12] Header ChargeTotalAmount ({charge_total}) != sum(document charges) ({sum_doc_charges})"
        ));
    }

    let mut tax_basis_sum = Some(Decimal::ZERO);
    let mut tax_calc_sum = Some(Decimal::ZERO);
    let mut header_basis_by_group: BTreeMap<(String, Option<Decimal>), Option<Decimal>> =
        BTreeMap::new();
    for (idx, tax) in header_taxes.iter().enumerate() {
        let cat = tax.category_code.as_str();
        if !matches!(cat, "S" | "Z" | "E" | "AE" | "K" | "G" | "O" | "L" | "M") {
            errors.push(format!(
                "[BR-CL-18] ApplicableTradeTax[{idx}] invalid UNCL5305 VAT category code '{cat}'"
            ));
        }
        let basis = tax.basis_amount.unwrap_or(Decimal::ZERO);
        let calc = tax.calculated_amount.unwrap_or(Decimal::ZERO);
        checked_add_assign_opt(
            &mut tax_basis_sum,
            basis,
            "FR-Math",
            "sum(ApplicableTradeTax/BasisAmount)",
            errors,
        );
        checked_add_assign_opt(
            &mut tax_calc_sum,
            calc,
            "FR-Math",
            "sum(ApplicableTradeTax/CalculatedAmount)",
            errors,
        );
        let group_key = cii_en16931_tax_group_key(&tax.category_code, tax.rate_percent);
        let slot = header_basis_by_group
            .entry(group_key)
            .or_insert(Some(Decimal::ZERO));
        checked_add_assign_opt(
            slot,
            basis,
            "FR-Math",
            "header ApplicableTradeTax group sum",
            errors,
        );

        if let Some(code_raw) = tax.exemption_reason_code.as_deref() {
            let code = code_raw.trim().to_ascii_uppercase();
            match code.as_str() {
                "VATEX-EU-G" if cat != "G" => errors.push(format!(
                    "[PEPPOL-EN16931-P0104] ApplicableTradeTax[{idx}] Tax Category G MUST be used when ExemptionReasonCode is VATEX-EU-G (got '{cat}')"
                )),
                "VATEX-EU-O" if cat != "O" => errors.push(format!(
                    "[PEPPOL-EN16931-P0105] ApplicableTradeTax[{idx}] Tax Category O MUST be used when ExemptionReasonCode is VATEX-EU-O (got '{cat}')"
                )),
                "VATEX-EU-IC" if cat != "K" => errors.push(format!(
                    "[PEPPOL-EN16931-P0106] ApplicableTradeTax[{idx}] Tax Category K MUST be used when ExemptionReasonCode is VATEX-EU-IC (got '{cat}')"
                )),
                "VATEX-EU-AE" if cat != "AE" => errors.push(format!(
                    "[PEPPOL-EN16931-P0107] ApplicableTradeTax[{idx}] Tax Category AE MUST be used when ExemptionReasonCode is VATEX-EU-AE (got '{cat}')"
                )),
                "VATEX-EU-D" | "VATEX-EU-F" | "VATEX-EU-I" | "VATEX-EU-J" if cat != "E" => {
                    errors.push(format!(
                        "[PEPPOL-EN16931-P0108] ApplicableTradeTax[{idx}] Tax Category E MUST be used when ExemptionReasonCode is {code} (got '{cat}')"
                    ));
                }
                _ => {}
            }
        }

        match cat {
            "S" => match tax.rate_percent {
                None => errors.push(format!(
                    "[BR-S-05] ApplicableTradeTax[{idx}] category S missing RateApplicablePercent"
                )),
                Some(r) if r <= Decimal::ZERO => errors.push(format!(
                    "[BR-S-05] ApplicableTradeTax[{idx}] category S RateApplicablePercent must be > 0 (got {r})"
                )),
                Some(_) => {}
            },
            "Z" | "E" | "AE" | "K" | "G" => {
                match tax.rate_percent {
                    None => errors.push(format!(
                        "[BR-{cat}-05] ApplicableTradeTax[{idx}] category '{cat}' missing RateApplicablePercent"
                    )),
                    Some(r) if !r.is_zero() => errors.push(format!(
                        "[BR-{cat}-05] ApplicableTradeTax[{idx}] category '{cat}' must have RateApplicablePercent = 0 (got {r})"
                    )),
                    Some(_) => {}
                }
                if !round_tax(calc, 2).is_zero() {
                    errors.push(format!(
                        "[BR-{cat}-09] ApplicableTradeTax[{idx}] category '{cat}' CalculatedAmount must be 0 (got {calc})"
                    ));
                }
            }
            "O" => {
                if tax.rate_percent.is_some() {
                    errors.push(format!(
                        "[BR-O-05] ApplicableTradeTax[{idx}] category O MUST NOT contain RateApplicablePercent"
                    ));
                }
                if !round_tax(calc, 2).is_zero() {
                    errors.push(format!(
                        "[BR-O-09] ApplicableTradeTax[{idx}] category O CalculatedAmount must be 0 (got {calc})"
                    ));
                }
            }
            _ => {}
        }

        let rate_pct = tax.rate_percent.unwrap_or(Decimal::ZERO);
        if let Some(rate_frac) = checked_div_dec(
            rate_pct,
            Decimal::from(100),
            "FR-Math",
            &format!("BR-CO-17 ApplicableTradeTax[{idx}] Rate / 100"),
            errors,
        ) && let Some(raw_calc) = checked_mul_dec(
            basis,
            rate_frac,
            "FR-Math",
            &format!("BR-CO-17 ApplicableTradeTax[{idx}] BasisAmount * Rate"),
            errors,
        ) {
            let expected_calc = round_tax(raw_calc, 2);
            if round_tax(calc, 2) != expected_calc {
                errors.push(format!(
                    "[BR-CO-17] ApplicableTradeTax[{idx}] CalculatedAmount ({calc}) != BasisAmount ({basis}) * Rate ({rate_pct}%) = {expected_calc}"
                ));
            }
        }
        if cat == "AE" {
            if buyer_vat_ids.is_empty() || buyer_vat_ids.iter().any(|v| v.trim().is_empty()) {
                errors.push("[BR-AE-02] Reverse-charge category AE requires Buyer VAT ID".into());
            } else if is_eu_member_state(&buyer_country) {
                for vat in &buyer_vat_ids {
                    if let Err(e) = validate_eu_vat_id(vat, &buyer_country) {
                        errors.push(format!("[BR-AE-VAT] {e}"));
                    }
                }
            }
        }
    }

    // Reconcile line sums + document charges - document allowances per (CategoryCode, RateApplicablePercent)
    // against header ApplicableTradeTax/BasisAmount (BR-S/Z/E/AE/K/G/O-08), enforcing BR-CL-18 on all lines/ACs.
    let mut expected_basis_by_group: BTreeMap<(String, Option<Decimal>), Option<Decimal>> =
        BTreeMap::new();
    for (idx, line) in parsed_lines.iter().enumerate() {
        let line_cat = line.category_code.trim();
        if !matches!(line_cat, "S" | "Z" | "E" | "AE" | "K" | "G" | "O" | "L" | "M") {
            errors.push(format!(
                "[BR-CL-18] Line[{}] invalid UNCL5305 VAT category code '{line_cat}'",
                idx + 1
            ));
        }
        let key = cii_en16931_tax_group_key(&line.category_code, line.rate_percent);
        let slot = expected_basis_by_group
            .entry(key)
            .or_insert(Some(Decimal::ZERO));
        checked_add_assign_opt(
            slot,
            line.line_total.unwrap_or(Decimal::ZERO),
            "FR-Math",
            "expected basis group sum",
            errors,
        );
    }
    for (idx, ac) in doc_allowance_charges.iter().enumerate() {
        let ac_cat = ac.category_code.trim();
        if !matches!(ac_cat, "S" | "Z" | "E" | "AE" | "K" | "G" | "O" | "L" | "M") {
            errors.push(format!(
                "[BR-CL-18] AllowanceCharge[{}] invalid UNCL5305 VAT category code '{ac_cat}'",
                idx + 1
            ));
        }
        let amt = ac.actual_amount.unwrap_or(Decimal::ZERO);
        let key = cii_en16931_tax_group_key(&ac.category_code, ac.rate_percent);
        let slot = expected_basis_by_group
            .entry(key)
            .or_insert(Some(Decimal::ZERO));
        match ac.charge_indicator {
            Some(true) => {
                checked_add_assign_opt(slot, amt, "FR-Math", "AllowanceCharge group sum", errors);
            }
            Some(false) => {
                checked_sub_assign_opt(slot, amt, "FR-Math", "AllowanceCharge group sub", errors);
            }
            None => {}
        }
    }

    let all_tax_keys: BTreeSet<(String, Option<Decimal>)> = expected_basis_by_group
        .keys()
        .chain(header_basis_by_group.keys())
        .cloned()
        .collect();
    for key in all_tax_keys {
        let rule = cii_en16931_category_taxable_rule(&key.0);
        match (
            expected_basis_by_group.get(&key),
            header_basis_by_group.get(&key),
        ) {
            (Some(&Some(exp)), Some(&Some(act))) => {
                let exp_r = round_tax(exp, 2);
                let act_r = round_tax(act, 2);
                if act_r != exp_r {
                    errors.push(format!(
                        "[{rule}] ApplicableTradeTax category '{}' rate {:?} BasisAmount ({act_r}) != reconciled line/allowance/charge net sum ({exp_r})",
                        key.0, key.1
                    ));
                }
            }
            (Some(&Some(exp)), None) => {
                errors.push(format!(
                    "[{rule}] missing header ApplicableTradeTax for category '{}' rate {:?} (expected BasisAmount {})",
                    key.0,
                    key.1,
                    round_tax(exp, 2)
                ));
            }
            (None, Some(&Some(act))) => {
                errors.push(format!(
                    "[{rule}] unexpected header ApplicableTradeTax for category '{}' rate {:?} with BasisAmount {} (no matching invoice lines or document allowances/charges)",
                    key.0,
                    key.1,
                    round_tax(act, 2)
                ));
            }
            _ => {}
        }
    }

    // Select BT-110 (<ram:TaxTotalAmount currencyID="<InvoiceCurrencyCode>">) without letting an
    // optional BT-111 VAT-accounting-currency <ram:TaxTotalAmount> overwrite it.
    let mut invoice_ccy_tax_totals: Vec<Decimal> = Vec::new();
    for (ccy_opt, amt) in &tax_total_amounts {
        match ccy_opt.as_deref() {
            Some(ccy) if ccy == invoice_currency => invoice_ccy_tax_totals.push(*amt),
            None if !invoice_currency.is_empty() => invoice_ccy_tax_totals.push(*amt),
            _ => {}
        }
    }
    if invoice_ccy_tax_totals.len() > 1 {
        errors.push(format!(
            "[BR-CO-14] duplicate TaxTotalAmount elements for InvoiceCurrencyCode '{invoice_currency}'"
        ));
    }
    let sum_tax_total = invoice_ccy_tax_totals.first().copied();

    // BR-CO-13: TaxBasisTotalAmount == LineTotalAmount - AllowanceTotalAmount + ChargeTotalAmount
    //           == sum(ApplicableTradeTax/BasisAmount).
    if let Some(tbt) = sum_tax_basis {
        if let Some(base_lta) = sum_line_total.or(lines_sum_opt)
            && let Some(raw_tbt) = checked_sub_dec(
                base_lta,
                allowance_total,
                "FR-Math",
                "BR-CO-13 LineTotalAmount - AllowanceTotalAmount",
                errors,
            )
            .and_then(|v| {
                checked_add_dec(
                    v,
                    charge_total,
                    "FR-Math",
                    "BR-CO-13 + ChargeTotalAmount",
                    errors,
                )
            })
        {
            let expected_tbt = round_tax(raw_tbt, 2);
            if round_tax(tbt, 2) != expected_tbt {
                errors.push(format!(
                    "[BR-CO-13] TaxBasisTotalAmount ({tbt}) != LineTotalAmount ({base_lta}) - AllowanceTotalAmount ({allowance_total}) + ChargeTotalAmount ({charge_total}) = {expected_tbt}"
                ));
            }
        }
        if let Some(tbs) = tax_basis_sum
            && round_tax(tbt, 2) != round_tax(tbs, 2)
        {
            errors.push(format!(
                "[BR-CO-13] TaxBasisTotalAmount ({tbt}) != sum(ApplicableTradeTax/BasisAmount) ({tbs})"
            ));
        }
    } else {
        errors.push("[BR-CO-13] missing Header TaxBasisTotalAmount".into());
    }

    // BR-CO-14: Always evaluate even when optional <ram:TaxTotalAmount> is omitted.
    if let Some(tcs) = tax_calc_sum {
        let tax_calc_sum_r = round_tax(tcs, 2);
        if let Some(tt) = sum_tax_total {
            if round_tax(tt, 2) != tax_calc_sum_r {
                errors.push(format!(
                    "[BR-CO-14] TaxTotalAmount ({tt}) != sum(ApplicableTradeTax/CalculatedAmount) ({tcs})"
                ));
            }
        } else if !tax_calc_sum_r.is_zero() {
            errors.push(format!(
                "[BR-CO-14] missing TaxTotalAmount in invoice currency '{invoice_currency}' when sum(ApplicableTradeTax/CalculatedAmount) is {tax_calc_sum_r}"
            ));
        }
    }

    // BR-CO-15: GrandTotalAmount == TaxBasisTotalAmount + TaxTotalAmount (or tax_calc_sum if omitted).
    let effective_tax_total_opt = sum_tax_total.or(tax_calc_sum);
    match (sum_tax_basis, sum_grand_total) {
        (Some(tbt), Some(gt)) => {
            if let Some(effective_tax_total) = effective_tax_total_opt
                && let Some(raw_gt) = checked_add_dec(
                    tbt,
                    effective_tax_total,
                    "FR-Math",
                    "BR-CO-15 TaxBasisTotalAmount + TaxTotal",
                    errors,
                )
            {
                let expected_gt = round_tax(raw_gt, 2);
                if round_tax(gt, 2) != expected_gt {
                    errors.push(format!(
                        "[BR-CO-15] GrandTotalAmount ({gt}) != TaxBasisTotalAmount ({tbt}) + TaxTotal ({effective_tax_total}) = {expected_gt}"
                    ));
                }
            }
        }
        (_, None) => {
            errors.push("[BR-CO-15] missing Header GrandTotalAmount".into());
        }
        _ => {}
    }

    // BR-CO-16: DuePayableAmount == GrandTotalAmount - TotalPrepaidAmount + RoundingAmount.
    match (sum_grand_total, sum_due_payable) {
        (Some(gt), Some(due)) => {
            let prepaid = sum_prepaid.unwrap_or(Decimal::ZERO);
            let rounding = sum_rounding.unwrap_or(Decimal::ZERO);
            if let Some(raw_due) = checked_sub_dec(
                gt,
                prepaid,
                "FR-Math",
                "BR-CO-16 GrandTotalAmount - TotalPrepaidAmount",
                errors,
            )
            .and_then(|v| {
                checked_add_dec(
                    v,
                    rounding,
                    "FR-Math",
                    "BR-CO-16 + RoundingAmount",
                    errors,
                )
            }) {
                let expected_due = round_tax(raw_due, 2);
                if round_tax(due, 2) != expected_due {
                    errors.push(format!(
                        "[BR-CO-16] DuePayableAmount ({due}) != GrandTotalAmount ({gt}) - TotalPrepaidAmount ({prepaid}) + RoundingAmount ({rounding}) = {expected_due}"
                    ));
                }
            }
        }
        (_, None) => {
            errors.push("[BR-CO-16] missing Header DuePayableAmount".into());
        }
        _ => {}
    }

    Ok(())
}

// ============================================================================
// French DGFiP FEC (Fichier des Écritures Comptables - Art. A.47 A-1 du LPF)
// ============================================================================

/// Journal classification & account label lookup metadata for a French FEC export.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FecJournalMetadata {
    /// 2-4 char journal code (e.g., `"VE"` Ventes, `"AC"` Achats, `"BQ"` Banque, `"OD"` Opérations Diverses).
    pub journal_code: String,
    pub journal_lib: String,
    /// Optional auxiliary account (tier) code & label for `411xxx`/`401xxx` lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comp_aux_num: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comp_aux_lib: Option<String>,
    /// Optional lettrage (reconciliation code) and reconciliation date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecriture_let: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_let: Option<NaiveDate>,
    /// Explicit entry validation date (`ValidDate`). Defaults to `posting_date`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_date: Option<NaiveDate>,
}

/// Request to generate a DGFiP-compliant 18-column French FEC file (`<SIREN>FEC<YYYYMMDD>.txt`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FecExportRequest {
    pub company: CompanyCode,
    /// Valid 9-digit French SIREN of the legal entity.
    pub siren: String,
    /// Fiscal year closing date (`YYYYMMDD` stamped into `<SIREN>FEC<YYYYMMDD>.txt`).
    pub closing_date: NaiveDate,
    /// Account code -> French PCG account label (`CompteLib`) mapping.
    pub account_labels: BTreeMap<String, String>,
    /// Optional per-entry journal metadata keyed by `JournalEntry::id`.
    #[serde(default)]
    pub entry_metadata: BTreeMap<String, FecJournalMetadata>,
    pub journal_entries: Vec<JournalEntry>,
}

/// Generated DGFiP FEC file bundle with filename, pipe-delimited UTF-8 payload, and validation report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FecExportBundle {
    pub filename: String,
    pub content: String,
    pub entry_count: usize,
    pub line_count: usize,
    pub validation: ValidationReport,
}

fn format_fec_amount(amount: Decimal) -> String {
    format_tax_fixed(amount, 2).replace('.', ",")
}

/// Rounds per-line functional amounts to 2 decimal places using largest-remainder cent allocation
/// so a mathematically balanced sub-cent journal entry always exports with exact 2dp equality
/// `sum(Debit) == sum(Credit)` per DGFiP Article A.47 A-1 du LPF.
fn allocate_fec_entry_cents(values: &[Decimal], target_2dp: Decimal) -> ErpResult<Vec<Decimal>> {
    let mut rounded: Vec<Decimal> = values.iter().map(|&v| round_tax(v, 2)).collect();
    let sum_rounded: Decimal = rounded.iter().copied().sum();
    let diff = round_tax(target_2dp - sum_rounded, 2);
    if diff.is_zero() {
        return Ok(rounded);
    }

    let cent = Decimal::new(1, 2);
    let diff_cents = (diff * Decimal::from(100))
        .trunc()
        .to_i64()
        .ok_or_else(|| ErpError::Validation("FEC cent allocation overflow".into()))?;

    if diff_cents > 0 {
        let mut candidates: Vec<usize> = values
            .iter()
            .enumerate()
            .filter(|(_, v)| **v > Decimal::ZERO)
            .map(|(i, _)| i)
            .collect();
        candidates.sort_by(|&a, &b| {
            let rem_a = values[a] - rounded[a];
            let rem_b = values[b] - rounded[b];
            rem_b.cmp(&rem_a).then(a.cmp(&b))
        });
        if candidates.is_empty() {
            return Err(ErpError::Validation(format!(
                "FEC entry cannot reconcile post-rounding difference of +{diff} without positive lines"
            )));
        }
        for step in 0..(diff_cents as usize) {
            let idx = candidates[step % candidates.len()];
            rounded[idx] = round_tax(rounded[idx] + cent, 2);
        }
    } else {
        let need = (-diff_cents) as usize;
        let mut candidates: Vec<usize> = rounded
            .iter()
            .enumerate()
            .filter(|(_, r)| **r >= cent)
            .map(|(i, _)| i)
            .collect();
        candidates.sort_by(|&a, &b| {
            let rem_a = values[a] - rounded[a];
            let rem_b = values[b] - rounded[b];
            rem_a.cmp(&rem_b).then(a.cmp(&b))
        });
        if candidates.is_empty() {
            return Err(ErpError::Validation(format!(
                "FEC entry cannot reconcile post-rounding difference of {diff} without non-zero lines"
            )));
        }
        let mut remaining = need;
        while remaining > 0 {
            let mut progressed = false;
            for &idx in &candidates {
                if remaining == 0 {
                    break;
                }
                if rounded[idx] >= cent {
                    rounded[idx] = round_tax(rounded[idx] - cent, 2);
                    remaining -= 1;
                    progressed = true;
                }
            }
            if !progressed {
                return Err(ErpError::Validation(format!(
                    "FEC entry post-rounding debit/credit difference ({diff}) could not be allocated"
                )));
            }
        }
    }

    let final_sum: Decimal = rounded.iter().copied().sum();
    if round_tax(final_sum, 2) != target_2dp {
        return Err(ErpError::Validation(format!(
            "FEC entry post-rounding total ({final_sum}) != expected ({target_2dp})"
        )));
    }
    Ok(rounded)
}

fn sanitize_fec_field(s: &str) -> String {
    s.replace(['|', '\r', '\n', '\t'], " ").trim().to_string()
}

fn default_account_label(account: &str) -> String {
    match account {
        "1100" | "512000" => "Banque".into(),
        "1200" | "411000" => "Clients".into(),
        "2100" | "401000" => "Fournisseurs".into(),
        "2200" | "445710" => "TVA collectee".into(),
        "1410" | "445660" => "TVA deductible".into(),
        "4000" | "701000" => "Ventes de produits finis".into(),
        "5000" | "601000" => "Achats stockes matieres premieres".into(),
        other => format!("Compte {other}"),
    }
}

fn default_journal_for_entry(je: &JournalEntry) -> (&'static str, &'static str) {
    let id_upper = je.id.to_ascii_uppercase();
    let ref_upper = je.reference.to_ascii_uppercase();
    if id_upper.starts_with("VE") || ref_upper.contains("INV") || ref_upper.contains("FAC") {
        ("VE", "Journal des ventes")
    } else if id_upper.starts_with("AC") || ref_upper.contains("PO") || ref_upper.contains("ACH") {
        ("AC", "Journal des achats")
    } else if id_upper.starts_with("BQ") || ref_upper.contains("PAY") || ref_upper.contains("VIR") {
        ("BQ", "Journal de banque")
    } else {
        ("OD", "Journal des operations diverses")
    }
}

/// Generates a DGFiP Article A.47 A-1 du LPF compliant 18-column FEC export (`<SIREN>FEC<YYYYMMDD>.txt`)
/// and runs [`validate_fec_export`] on the produced output.
pub fn generate_fec_export(req: &FecExportRequest) -> ErpResult<FecExportBundle> {
    let siren = validate_siren(&req.siren)?;
    if req.journal_entries.is_empty() {
        return Err(ErpError::Validation(
            "FEC export requires at least one balanced journal entry".into(),
        ));
    }

    for je in &req.journal_entries {
        je.validate_balanced()?;
    }

    let filename = format!("{siren}FEC{}.txt", req.closing_date.format("%Y%m%d"));
    let mut entries_sorted = req.journal_entries.clone();
    entries_sorted.sort_by(|a, b| a.posting_date.cmp(&b.posting_date).then(a.id.cmp(&b.id)));

    let mut out = String::with_capacity(entries_sorted.len() * 256);
    out.push_str(&FEC_HEADERS.join("|"));
    out.push('\n');

    let mut line_count = 0usize;
    for (seq_idx, je) in entries_sorted.iter().enumerate() {
        let meta = req.entry_metadata.get(&je.id);
        let (default_jcode, default_jlib) = default_journal_for_entry(je);
        let journal_code = meta
            .map(|m| sanitize_fec_field(&m.journal_code))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_jcode.to_string());
        let journal_lib = meta
            .map(|m| sanitize_fec_field(&m.journal_lib))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_jlib.to_string());

        let ecriture_num = format!("{:06}", seq_idx + 1);
        let ecriture_date = je.posting_date.format("%Y%m%d").to_string();
        let piece_date = je.document_date.format("%Y%m%d").to_string();
        let valid_date = meta
            .and_then(|m| m.valid_date)
            .unwrap_or(je.posting_date)
            .format("%Y%m%d")
            .to_string();
        let piece_ref = {
            let sanitized_ref = sanitize_fec_field(&je.reference);
            if !sanitized_ref.is_empty() {
                sanitized_ref
            } else {
                let sanitized_id = sanitize_fec_field(&je.id);
                if !sanitized_id.is_empty() {
                    sanitized_id
                } else {
                    ecriture_num.clone()
                }
            }
        };

        let raw_debits: Vec<Decimal> = je.lines.iter().map(|l| l.functional_debit).collect();
        let raw_credits: Vec<Decimal> = je.lines.iter().map(|l| l.functional_credit).collect();
        let exact_debit_total: Decimal = raw_debits.iter().copied().sum();
        let exact_credit_total: Decimal = raw_credits.iter().copied().sum();
        let target_2dp = round_tax(exact_debit_total, 2);
        if round_tax(exact_credit_total, 2) != target_2dp {
            return Err(ErpError::Validation(format!(
                "FEC entry '{}' unbalanced after 2dp rounding: debit={} credit={}",
                je.id, exact_debit_total, exact_credit_total
            )));
        }
        let allocated_debits = allocate_fec_entry_cents(&raw_debits, target_2dp)?;
        let allocated_credits = allocate_fec_entry_cents(&raw_credits, target_2dp)?;

        for (line_idx, line) in je.lines.iter().enumerate() {
            let compte_num = {
                let c = sanitize_fec_field(line.account.as_str());
                if c.is_empty() { "000000".into() } else { c }
            };
            let compte_lib = req
                .account_labels
                .get(&compte_num)
                .map(|s| sanitize_fec_field(s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_account_label(&compte_num));

            let is_aux = compte_num.starts_with("411")
                || compte_num.starts_with("401")
                || compte_num == "1200"
                || compte_num == "2100";
            let (comp_aux_num, comp_aux_lib) = if is_aux {
                let aux_num = meta
                    .and_then(|m| m.comp_aux_num.as_deref())
                    .map(sanitize_fec_field)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        line.partner_company
                            .as_ref()
                            .map(|c| sanitize_fec_field(c.as_str()))
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or_default();
                let aux_lib = meta
                    .and_then(|m| m.comp_aux_lib.as_deref())
                    .map(sanitize_fec_field)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| aux_num.clone());
                (aux_num, aux_lib)
            } else {
                (String::new(), String::new())
            };

            let ecriture_lib = {
                let sanitized_memo = sanitize_fec_field(&line.memo);
                if !sanitized_memo.is_empty() {
                    sanitized_memo
                } else {
                    piece_ref.clone()
                }
            };

            // FEC amounts are reported in functional currency (EUR for France), with foreign currency in Montantdevise/Idevise
            let debit = format_fec_amount(allocated_debits[line_idx]);
            let credit = format_fec_amount(allocated_credits[line_idx]);

            let (ecriture_let, date_let) = if is_aux {
                let let_code = meta
                    .and_then(|m| m.ecriture_let.as_deref())
                    .map(sanitize_fec_field)
                    .unwrap_or_default();
                let let_date = if !let_code.is_empty() {
                    meta.and_then(|m| m.date_let)
                        .unwrap_or(je.posting_date)
                        .format("%Y%m%d")
                        .to_string()
                } else {
                    String::new()
                };
                (let_code, let_date)
            } else {
                (String::new(), String::new())
            };

            let (montant_devise, idevise) = if line.currency != line.functional_currency {
                let tx_amt = if line.debit > Decimal::ZERO {
                    line.debit
                } else {
                    line.credit
                };
                (format_fec_amount(tx_amt), line.currency.as_str().to_string())
            } else {
                (String::new(), String::new())
            };

            let cols = [
                journal_code.as_str(),
                journal_lib.as_str(),
                ecriture_num.as_str(),
                ecriture_date.as_str(),
                compte_num.as_str(),
                compte_lib.as_str(),
                comp_aux_num.as_str(),
                comp_aux_lib.as_str(),
                piece_ref.as_str(),
                piece_date.as_str(),
                ecriture_lib.as_str(),
                debit.as_str(),
                credit.as_str(),
                ecriture_let.as_str(),
                date_let.as_str(),
                valid_date.as_str(),
                montant_devise.as_str(),
                idevise.as_str(),
            ];
            out.push_str(&cols.join("|"));
            out.push('\n');
            line_count += 1;
        }
    }

    let validation = validate_fec_export(&filename, &out);
    Ok(FecExportBundle {
        filename,
        content: out,
        entry_count: entries_sorted.len(),
        line_count,
        validation,
    })
}

fn parse_fec_decimal(raw: &str) -> Result<Decimal, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty amount".into());
    }
    if trimmed.contains('.') {
        return Err(format!(
            "FEC amount '{raw}' uses '.' instead of mandatory French comma decimal separator ','"
        ));
    }
    if let Some((_, frac)) = trimmed.split_once(',') {
        if frac.contains(',') {
            return Err(format!("invalid FEC decimal '{raw}'"));
        }
        if frac.len() > 2 {
            return Err(format!(
                "FEC amount '{raw}' exceeds maximum 2 fractional digits (euro cent precision per DGFiP Art. A.47 A-1)"
            ));
        }
    }
    let normalized = trimmed.replace(',', ".");
    let val = normalized
        .parse::<Decimal>()
        .map_err(|_| format!("invalid FEC decimal '{raw}'"))?;
    if val < Decimal::ZERO {
        return Err(format!("FEC amount '{raw}' cannot be negative"));
    }
    if val.scale() > 2 {
        return Err(format!(
            "FEC amount '{raw}' exceeds maximum 2 fractional digits (euro cent precision per DGFiP Art. A.47 A-1)"
        ));
    }
    Ok(val)
}

fn parse_fec_date(raw: &str, field: &str) -> Result<NaiveDate, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 8 || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "FEC {field} '{raw}' must be formatted as YYYYMMDD"
        ));
    }
    NaiveDate::parse_from_str(trimmed, "%Y%m%d")
        .map_err(|_| format!("FEC {field} '{raw}' is not a valid calendar date"))
}

/// Validates a French DGFiP FEC file (`<SIREN>FEC<YYYYMMDD>.txt`) against Article A.47 A-1 du LPF:
/// - Filename convention `<SIREN>FEC<YYYYMMDD>.txt` with valid Luhn SIREN and closing date
/// - Exact 18 mandatory header columns in official order
/// - Exact 18 pipe-delimited fields per line
/// - Valid `YYYYMMDD` dates (`EcritureDate`, `PieceDate`, `ValidDate`, optional `DateLet`)
/// - Comma decimal amounts (`Debit`, `Credit`, optional `Montantdevise`), no negative values
/// - Contiguous sequential `EcritureNum` groups with exact `sum(Debit) == sum(Credit)` per entry
pub fn validate_fec_export(filename: &str, content: &str) -> ValidationReport {
    let mut errors = Vec::new();

    // 1. Filename convention: <SIREN>FEC<YYYYMMDD>.txt
    let base_name = std::path::Path::new(filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(filename);
    let fname_re = Regex::new(r"^(\d{9})FEC(\d{8})\.txt$").expect("valid FEC filename regex");
    let mut filename_closing_date: Option<NaiveDate> = None;
    if let Some(caps) = fname_re.captures(base_name) {
        if let Err(e) = validate_siren(&caps[1]) {
            errors.push(format!("[FEC-Filename] {e}"));
        }
        match parse_fec_date(&caps[2], "closing date") {
            Ok(dt) => filename_closing_date = Some(dt),
            Err(e) => errors.push(format!("[FEC-Filename] {e}")),
        }
    } else {
        errors.push(format!(
            "[FEC-Filename] '{base_name}' does not match mandatory DGFiP pattern <SIREN>FEC<YYYYMMDD>.txt"
        ));
    }

    let mut lines = content.lines();
    let Some(header_line) = lines.next() else {
        errors.push("[FEC-Header] file is empty".into());
        return ValidationReport {
            valid: false,
            validator: "dgfip-fec-a47-a1-lpf".into(),
            errors,
            warnings: Vec::new(),
        };
    };

    let expected_header = FEC_HEADERS.join("|");
    if header_line.trim_end_matches('\r') != expected_header {
        errors.push(format!(
            "[FEC-Header] expected 18 DGFiP columns '{expected_header}', got '{header_line}'"
        ));
    }

    let mut entry_balances: BTreeMap<String, (Option<Decimal>, Option<Decimal>)> = BTreeMap::new();
    let mut entry_header_meta: BTreeMap<String, (String, Option<NaiveDate>)> = BTreeMap::new();
    let mut seen_closed_entries: BTreeSet<String> = BTreeSet::new();
    let mut active_entry: Option<String> = None;
    let mut data_rows = 0usize;

    for (idx, raw_line) in lines.enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        data_rows += 1;
        let row_no = idx + 2;
        let cols: Vec<&str> = line.split('|').collect();
        if cols.len() != 18 {
            errors.push(format!(
                "[FEC-Row {row_no}] expected 18 columns, got {}",
                cols.len()
            ));
            continue;
        }

        // Mandatory non-empty fields
        for (col_idx, col_name) in [
            (0, "JournalCode"),
            (1, "JournalLib"),
            (2, "EcritureNum"),
            (4, "CompteNum"),
            (5, "CompteLib"),
            (8, "PieceRef"),
            (10, "EcritureLib"),
        ] {
            if cols[col_idx].trim().is_empty() {
                errors.push(format!(
                    "[FEC-Row {row_no}] mandatory column {col_name} is empty"
                ));
            }
        }

        // Dates
        let ec_date = parse_fec_date(cols[3], "EcritureDate");
        if let Err(e) = &ec_date {
            errors.push(format!("[FEC-Row {row_no}] {e}"));
        }
        if let Err(e) = parse_fec_date(cols[9], "PieceDate") {
            errors.push(format!("[FEC-Row {row_no}] {e}"));
        }
        let val_date = parse_fec_date(cols[15], "ValidDate");
        if let Err(e) = &val_date {
            errors.push(format!("[FEC-Row {row_no}] {e}"));
        }
        let ec_date_ok = ec_date.as_ref().ok().copied();
        if let (Some(ed), Ok(vd)) = (ec_date_ok, val_date) {
            if vd < ed {
                errors.push(format!(
                    "[FEC-Row {row_no}] ValidDate ({vd}) precedes EcritureDate ({ed})"
                ));
            }
        }
        if let (Some(ed), Some(close_dt)) = (ec_date_ok, filename_closing_date) {
            if ed > close_dt {
                errors.push(format!(
                    "[FEC-Row {row_no}] EcritureDate ({ed}) exceeds FEC closing date ({close_dt})"
                ));
            }
        }
        if !cols[14].trim().is_empty() {
            if let Err(e) = parse_fec_date(cols[14], "DateLet") {
                errors.push(format!("[FEC-Row {row_no}] {e}"));
            }
        }

        // Sequential / contiguous EcritureNum check + consistent JournalCode & EcritureDate per entry
        let ec_num = cols[2].trim().to_string();
        let journal_code = cols[0].trim();
        if active_entry.as_deref() != Some(ec_num.as_str()) {
            if let Some(prev) = active_entry.replace(ec_num.clone()) {
                seen_closed_entries.insert(prev);
            }
            if seen_closed_entries.contains(&ec_num) {
                errors.push(format!(
                    "[FEC-Row {row_no}] non-contiguous EcritureNum '{ec_num}' re-opened after closing"
                ));
            }
        }
        match entry_header_meta.get_mut(&ec_num) {
            None => {
                entry_header_meta.insert(ec_num.clone(), (journal_code.to_string(), ec_date_ok));
            }
            Some((first_journal, first_date)) => {
                if !journal_code.is_empty()
                    && !first_journal.is_empty()
                    && journal_code != first_journal.as_str()
                {
                    errors.push(format!(
                        "[FEC-Row {row_no}] EcritureNum '{ec_num}' has inconsistent JournalCode '{journal_code}' (expected '{first_journal}')"
                    ));
                }
                if let Some(ed) = ec_date_ok {
                    if let Some(first_ed) = *first_date {
                        if ed != first_ed {
                            errors.push(format!(
                                "[FEC-Row {row_no}] EcritureNum '{ec_num}' has inconsistent EcritureDate ({ed}) (expected {first_ed})"
                            ));
                        }
                    } else {
                        *first_date = Some(ed);
                    }
                }
            }
        }

        // Amounts
        match (parse_fec_decimal(cols[11]), parse_fec_decimal(cols[12])) {
            (Ok(debit), Ok(credit)) => {
                if debit > Decimal::ZERO && credit > Decimal::ZERO {
                    errors.push(format!(
                        "[FEC-Row {row_no}] line has both non-zero Debit ({debit}) and Credit ({credit})"
                    ));
                }
                let entry = entry_balances
                    .entry(ec_num.clone())
                    .or_insert((Some(Decimal::ZERO), Some(Decimal::ZERO)));
                checked_add_assign_opt(
                    &mut entry.0,
                    debit,
                    "FEC-Math",
                    &format!("EcritureNum '{ec_num}' row {row_no} sum(Debit)"),
                    &mut errors,
                );
                checked_add_assign_opt(
                    &mut entry.1,
                    credit,
                    "FEC-Math",
                    &format!("EcritureNum '{ec_num}' row {row_no} sum(Credit)"),
                    &mut errors,
                );
            }
            (d, c) => {
                if let Err(e) = d {
                    errors.push(format!("[FEC-Row {row_no}] Debit: {e}"));
                }
                if let Err(e) = c {
                    errors.push(format!("[FEC-Row {row_no}] Credit: {e}"));
                }
            }
        }

        // Foreign currency pair check
        let has_mdev = !cols[16].trim().is_empty();
        let has_idev = !cols[17].trim().is_empty();
        if has_mdev != has_idev {
            errors.push(format!(
                "[FEC-Row {row_no}] Montantdevise and Idevise must both be populated or both empty"
            ));
        } else if has_mdev {
            if let Err(e) = parse_fec_decimal(cols[16]) {
                errors.push(format!("[FEC-Row {row_no}] Montantdevise: {e}"));
            }
            if Currency::new(cols[17]).is_err() {
                errors.push(format!(
                    "[FEC-Row {row_no}] invalid ISO-4217 Idevise '{}'",
                    cols[17]
                ));
            }
        }
    }

    if data_rows == 0 {
        errors.push("[FEC] file contains header only and zero accounting rows".into());
    }

    for (ec_num, (debits, credits)) in &entry_balances {
        if let (Some(d), Some(c)) = (*debits, *credits)
            && d != c
        {
            errors.push(format!(
                "[FEC-Balance] EcritureNum '{ec_num}' unbalanced: sum(Debit)={d} != sum(Credit)={c}"
            ));
        }
    }

    ValidationReport {
        valid: errors.is_empty(),
        validator: "dgfip-fec-a47-a1-lpf".into(),
        errors,
        warnings: Vec::new(),
    }
}
