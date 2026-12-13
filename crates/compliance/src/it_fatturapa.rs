//! Italy statutory IVA and Agenzia delle Entrate / SDI **FatturaPA v1.2.2** e-invoicing
//! compliance pack (`jurisdiction_code = "IT"`).
//!
//! Features:
//! - Italian IVA engine: 22% standard, 10% reduced, 5% reduced, 4% super-reduced, plus official
//!   SDI v1.2.2 `Natura` codes (`N1`, `N2.1`..`N2.2`, `N3.1`..`N3.6`, `N4`, `N5`, `N6.1`..`N6.9`,
//!   `N7`) covering EU reverse charge (`N6.x`), intra-EU supplies (`N3.2`), and non-EU exports (`N3.1`)
//! - Official Italian identifier validation: Partita IVA (11 digits + Agenzia delle Entrate
//!   Luhn check digit), Codice Fiscale (11-digit corporate or 16-char individual with official
//!   Ministero delle Finanze check letter), and SDI `CodiceDestinatario` (`6` chars for PA `FPA12`,
//!   `7` chars for private `FPR12`, `0000000` + PEC, or `XXXXXXX` for foreign buyers)
//! - Genuine **FatturaPA v1.2.2 XML** (`p:FatturaElettronica versione="FPR12"` / `"FPA12"`)
//!   validated offline via `xmllint --nonet` against vendored official Agenzia delle Entrate
//!   `Schema_del_file_xml_FatturaPA_v1.2.2.xsd` + W3C `xmldsig-core-schema.xsd`, plus
//!   exact-`Decimal` SDI semantic & arithmetic validation.

use std::collections::BTreeMap;
use std::fmt::Write as FmtWrite;

use bomcad_erp_core::{
    ComplianceArtifact, CompliancePack, ErpError, ErpResult, InvoiceKind, TaxBreakdownLine,
    TaxCalculationResult, TaxInvoice, ValidationReport,
};
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::de_eu::{is_eu_member_state, validate_eu_vat_id};
use crate::xml_util::{
    checked_add_assign_opt, checked_add_dec, checked_div_dec, checked_mul_dec, checked_sub_dec,
    checked_sum_dec, escape_xml, format_tax_fixed, round_tax, schemas_dir, validate_xsd,
};

pub const FATTURAPA_NAMESPACE: &str =
    "http://ivaservizi.agenziaentrate.gov.it/docs/xsd/fatture/v1.2";
pub const FATTURAPA_FOREIGN_SDI_CODE: &str = "XXXXXXX";
pub const FATTURAPA_PEC_FALLBACK_SDI_CODE: &str = "0000000";

/// Official active SDI FatturaPA v1.2.2 `Natura` codes (post-2021 granular sub-codes).
pub const VALID_SDI_NATURA_CODES: &[&str] = &[
    "N1", "N2.1", "N2.2", "N3.1", "N3.2", "N3.3", "N3.4", "N3.5", "N3.6", "N4", "N5", "N6.1",
    "N6.2", "N6.3", "N6.4", "N6.5", "N6.6", "N6.7", "N6.8", "N6.9", "N7",
];

/// FatturaPA v1.2.2 transmission format (`FormatoTrasmissione` & root `versione` attribute).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FatturaPaFormat {
    /// `FPR12` — Fattura verso privati (B2B / B2C / cross-border).
    Fpr12,
    /// `FPA12` — Fattura verso Pubblica Amministrazione (6-char IPA `CodiceDestinatario`).
    Fpa12,
}

impl FatturaPaFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fpr12 => "FPR12",
            Self::Fpa12 => "FPA12",
        }
    }
}

/// Italian seller statutory & banking configuration for FatturaPA v1.2.2 / SDI transmission.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItSellerConfig {
    /// SDI `RegimeFiscale` (default `"RF01"` Regime ordinario).
    pub regime_fiscale: String,
    /// Optional seller REA registration province (2 uppercase letters, e.g. `"MI"`).
    pub rea_ufficio: Option<String>,
    /// Optional seller REA registration number (e.g. `"MI-2104590"`).
    pub rea_numero: Option<String>,
    pub iban: String,
    pub bic: String,
    pub istituto_finanziario: String,
    /// Seller phone (5..=12 ASCII chars per FatturaPA `TelFaxType`).
    pub telefono: String,
    pub email: String,
    /// Optional override for transmission format (`FPR12` vs `FPA12`); auto-detected when `None`.
    pub transmission_format: Option<FatturaPaFormat>,
}

impl Default for ItSellerConfig {
    fn default() -> Self {
        Self {
            regime_fiscale: "RF01".into(),
            rea_ufficio: Some("MI".into()),
            rea_numero: Some("2104590".into()),
            iban: "IT60X0542811101000000123456".into(),
            bic: "BCITITMMXXX".into(),
            istituto_finanziario: "Intesa Sanpaolo S.p.A.".into(),
            telefono: "0212345678".into(),
            email: "fatturazione@bomcad-it.example".into(),
            transmission_format: None,
        }
    }
}

/// Italy statutory IVA and SDI FatturaPA v1.2.2 compliance pack (`jurisdiction_code = "IT"`).
#[derive(Debug, Clone)]
pub struct ItFatturaPaPack {
    pub config: ItSellerConfig,
}

impl Default for ItFatturaPaPack {
    fn default() -> Self {
        Self {
            config: ItSellerConfig::default(),
        }
    }
}

impl ItFatturaPaPack {
    pub fn new(config: ItSellerConfig) -> Self {
        Self { config }
    }

    /// Generates a FatturaPA v1.2.2 XML with an explicit transmission format (`FPR12` or `FPA12`)
    /// and validates it offline against official SDI `Schema_del_file_xml_FatturaPA_v1.2.2.xsd`.
    pub fn generate_einvoice_with_format(
        &self,
        invoice: &TaxInvoice,
        format: FatturaPaFormat,
    ) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let _calc = self.calculate_tax(&mut calculated)?;

        let xml = self.render_fatturapa_xml(&calculated, format)?;
        let seller_piva = validate_partita_iva(&calculated.seller.tax_id)?;
        let prog = sanitize_progressivo(&calculated.folio, &calculated.invoice_id);
        let mut artifact = ComplianceArtifact {
            format: format!("it-fatturapa-v1.2.2-{}", format.as_str().to_ascii_lowercase()),
            filename: format!("IT{seller_piva}_{prog}.xml"),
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

    fn resolve_format(&self, invoice: &TaxInvoice) -> FatturaPaFormat {
        if let Some(fmt) = self.config.transmission_format {
            return fmt;
        }
        // Auto-detect FPA12 if buyer specifies a 6-character IPA recipient code for an IT PA buyer
        if invoice.buyer.country_iso2.trim().eq_ignore_ascii_case("IT") {
            let candidate = invoice
                .buyer
                .electronic_address
                .as_deref()
                .or(invoice.buyer_reference.as_deref())
                .map(|s| s.trim().to_ascii_uppercase());
            if let Some(code) = candidate {
                if code.len() == 6 && code.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return FatturaPaFormat::Fpa12;
                }
            }
        }
        FatturaPaFormat::Fpr12
    }

    fn render_fatturapa_xml(
        &self,
        invoice: &TaxInvoice,
        format: FatturaPaFormat,
    ) -> ErpResult<String> {
        let seller_piva = validate_partita_iva(&invoice.seller.tax_id)?;
        let seller_regime = invoice
            .seller
            .tax_regime
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.config.regime_fiscale);
        validate_regime_fiscale(seller_regime)?;

        let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();
        let buyer_is_it = buyer_country == "IT";

        let (codice_destinatario, pec_destinatario) =
            resolve_sdi_recipient(invoice, format, buyer_is_it)?;

        let progressivo = sanitize_progressivo(&invoice.folio, &invoice.invoice_id);
        let numero = sanitize_fatturapa_numero(&invoice.invoice_id);
        let issue_date = invoice.issue_datetime.date_naive().format("%Y-%m-%d");
        let due_date = invoice.due_date.format("%Y-%m-%d");
        let tipo_documento = match invoice.kind {
            InvoiceKind::CreditNote => "TD04",
            InvoiceKind::Standard | InvoiceKind::Intercompany => "TD01",
        };
        let modalita_pagamento = resolve_modalita_pagamento(&invoice.payment_form);

        let seller_cap = normalize_cap(&invoice.seller.postal_code, true)?;
        let buyer_cap = normalize_cap(&invoice.buyer.postal_code, buyer_is_it)?;

        // Group DatiRiepilogo by (rate_percent, optional_natura)
        let mut riepilogo: BTreeMap<(Decimal, Option<String>), (Decimal, Decimal)> = BTreeMap::new();
        for line in &invoice.lines {
            let pct = round_tax(line.tax_rate * Decimal::from(100), 2);
            let natura = if pct.is_zero() {
                Some(line.tax_category.trim().to_ascii_uppercase())
            } else {
                None
            };
            let entry = riepilogo
                .entry((pct, natura))
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            entry.0 += round_tax(line.line_total, 2);
        }
        for ((pct, _nat), (imponibile, imposta)) in &mut riepilogo {
            *imponibile = round_tax(*imponibile, 2);
            *imposta = round_tax(*imponibile * (*pct / Decimal::from(100)), 2);
        }

        let mut xml = String::with_capacity(4096);
        xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        let _ = writeln!(
            xml,
            "<p:FatturaElettronica xmlns:p=\"{FATTURAPA_NAMESPACE}\" xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" versione=\"{}\">",
            format.as_str()
        );

        // ============================================================
        // FatturaElettronicaHeader
        // ============================================================
        xml.push_str("  <FatturaElettronicaHeader>\n");

        // 1. DatiTrasmissione
        xml.push_str("    <DatiTrasmissione>\n");
        xml.push_str("      <IdTrasmittente>\n");
        xml.push_str("        <IdPaese>IT</IdPaese>\n");
        let _ = writeln!(
            xml,
            "        <IdCodice>{}</IdCodice>",
            escape_xml(&seller_piva)
        );
        xml.push_str("      </IdTrasmittente>\n");
        let _ = writeln!(
            xml,
            "      <ProgressivoInvio>{}</ProgressivoInvio>",
            escape_xml(&progressivo)
        );
        let _ = writeln!(
            xml,
            "      <FormatoTrasmissione>{}</FormatoTrasmissione>",
            format.as_str()
        );
        let _ = writeln!(
            xml,
            "      <CodiceDestinatario>{}</CodiceDestinatario>",
            escape_xml(&codice_destinatario)
        );
        let seller_phone = sanitize_telfax(&self.config.telefono);
        let raw_seller_email = invoice
            .seller
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.config.email.trim());
        let seller_email = is_valid_email_contatti(raw_seller_email).then_some(raw_seller_email);
        if seller_phone.is_some() || seller_email.is_some() {
            xml.push_str("      <ContattiTrasmittente>\n");
            if let Some(ph) = &seller_phone {
                let _ = writeln!(xml, "        <Telefono>{}</Telefono>", escape_xml(ph));
            }
            if let Some(em) = seller_email {
                let _ = writeln!(xml, "        <Email>{}</Email>", escape_xml(em));
            }
            xml.push_str("      </ContattiTrasmittente>\n");
        }
        if let Some(pec) = pec_destinatario {
            let _ = writeln!(
                xml,
                "      <PECDestinatario>{}</PECDestinatario>",
                escape_xml(&pec)
            );
        }
        xml.push_str("    </DatiTrasmissione>\n");

        // 2. CedentePrestatore
        xml.push_str("    <CedentePrestatore>\n");
        xml.push_str("      <DatiAnagrafici>\n");
        xml.push_str("        <IdFiscaleIVA>\n");
        xml.push_str("          <IdPaese>IT</IdPaese>\n");
        let _ = writeln!(
            xml,
            "          <IdCodice>{}</IdCodice>",
            escape_xml(&seller_piva)
        );
        xml.push_str("        </IdFiscaleIVA>\n");
        let _ = writeln!(
            xml,
            "        <CodiceFiscale>{}</CodiceFiscale>",
            escape_xml(&seller_piva)
        );
        xml.push_str("        <Anagrafica>\n");
        let _ = writeln!(
            xml,
            "          <Denominazione>{}</Denominazione>",
            escape_xml(&truncate_latin_or(&invoice.seller.legal_name, 80, "CEDENTE"))
        );
        xml.push_str("        </Anagrafica>\n");
        let _ = writeln!(
            xml,
            "        <RegimeFiscale>{}</RegimeFiscale>",
            escape_xml(seller_regime)
        );
        xml.push_str("      </DatiAnagrafici>\n");
        xml.push_str("      <Sede>\n");
        let _ = writeln!(
            xml,
            "        <Indirizzo>{}</Indirizzo>",
            escape_xml(&truncate_latin_or(&invoice.seller.street, 60, "VIA NON SPECIFICATA"))
        );
        let _ = writeln!(xml, "        <CAP>{}</CAP>", escape_xml(&seller_cap));
        let _ = writeln!(
            xml,
            "        <Comune>{}</Comune>",
            escape_xml(&truncate_latin_or(&invoice.seller.city, 60, "MILANO"))
        );
        if let Some(prov) = normalize_provincia(&invoice.seller.state) {
            let _ = writeln!(xml, "        <Provincia>{prov}</Provincia>");
        }
        xml.push_str("        <Nazione>IT</Nazione>\n");
        xml.push_str("      </Sede>\n");
        if let (Some(uff), Some(num)) = (&self.config.rea_ufficio, &self.config.rea_numero) {
            let clean_num = truncate_basic_latin(num, 20);
            if let Some(prov) = normalize_provincia(uff)
                && !clean_num.is_empty()
            {
                xml.push_str("      <IscrizioneREA>\n");
                let _ = writeln!(xml, "        <Ufficio>{prov}</Ufficio>");
                let _ = writeln!(xml, "        <NumeroREA>{}</NumeroREA>", escape_xml(&clean_num));
                xml.push_str("        <StatoLiquidazione>LN</StatoLiquidazione>\n");
                xml.push_str("      </IscrizioneREA>\n");
            }
        }
        xml.push_str("    </CedentePrestatore>\n");

        // 3. CessionarioCommittente
        xml.push_str("    <CessionarioCommittente>\n");
        xml.push_str("      <DatiAnagrafici>\n");
        if buyer_is_it {
            let trimmed_id = invoice.buyer.tax_id.trim();
            if let Ok(buyer_piva) = validate_partita_iva(trimmed_id) {
                xml.push_str("        <IdFiscaleIVA>\n");
                xml.push_str("          <IdPaese>IT</IdPaese>\n");
                let _ = writeln!(
                    xml,
                    "          <IdCodice>{}</IdCodice>",
                    escape_xml(&buyer_piva)
                );
                xml.push_str("        </IdFiscaleIVA>\n");
                let _ = writeln!(
                    xml,
                    "        <CodiceFiscale>{}</CodiceFiscale>",
                    escape_xml(&buyer_piva)
                );
            } else {
                let cf = validate_codice_fiscale(trimmed_id)?;
                let _ = writeln!(
                    xml,
                    "        <CodiceFiscale>{}</CodiceFiscale>",
                    escape_xml(&cf)
                );
            }
        } else {
            // Foreign buyer: IdFiscaleIVA with buyer ISO2 country + stripped foreign tax ID
            // (fallback "OO99999999999" per SDI technical specs when foreign buyer has no tax ID).
            let raw_foreign = strip_tax_prefix(&invoice.buyer.tax_id, &buyer_country);
            let id_codice = truncate_basic_latin_or(&raw_foreign, 28, "OO99999999999");
            xml.push_str("        <IdFiscaleIVA>\n");
            let _ = writeln!(xml, "          <IdPaese>{}</IdPaese>", escape_xml(&buyer_country));
            let _ = writeln!(xml, "          <IdCodice>{}</IdCodice>", escape_xml(&id_codice));
            xml.push_str("        </IdFiscaleIVA>\n");
        }
        xml.push_str("        <Anagrafica>\n");
        let _ = writeln!(
            xml,
            "          <Denominazione>{}</Denominazione>",
            escape_xml(&truncate_latin_or(&invoice.buyer.legal_name, 80, "CESSIONARIO"))
        );
        xml.push_str("        </Anagrafica>\n");
        xml.push_str("      </DatiAnagrafici>\n");
        xml.push_str("      <Sede>\n");
        let _ = writeln!(
            xml,
            "        <Indirizzo>{}</Indirizzo>",
            escape_xml(&truncate_latin_or(&invoice.buyer.street, 60, "VIA NON SPECIFICATA"))
        );
        let _ = writeln!(xml, "        <CAP>{}</CAP>", escape_xml(&buyer_cap));
        let _ = writeln!(
            xml,
            "        <Comune>{}</Comune>",
            escape_xml(&truncate_latin_or(&invoice.buyer.city, 60, "NON SPECIFICATO"))
        );
        if buyer_is_it {
            if let Some(prov) = normalize_provincia(&invoice.buyer.state) {
                let _ = writeln!(xml, "        <Provincia>{prov}</Provincia>");
            }
        }
        let _ = writeln!(
            xml,
            "        <Nazione>{}</Nazione>",
            escape_xml(&buyer_country)
        );
        xml.push_str("      </Sede>\n");
        xml.push_str("    </CessionarioCommittente>\n");

        xml.push_str("  </FatturaElettronicaHeader>\n");

        // ============================================================
        // FatturaElettronicaBody
        // ============================================================
        xml.push_str("  <FatturaElettronicaBody>\n");

        // 1. DatiGenerali
        xml.push_str("    <DatiGenerali>\n");
        xml.push_str("      <DatiGeneraliDocumento>\n");
        let _ = writeln!(xml, "        <TipoDocumento>{tipo_documento}</TipoDocumento>");
        let _ = writeln!(
            xml,
            "        <Divisa>{}</Divisa>",
            escape_xml(invoice.currency.as_str())
        );
        let _ = writeln!(xml, "        <Data>{issue_date}</Data>");
        let _ = writeln!(xml, "        <Numero>{}</Numero>", escape_xml(&numero));
        let _ = writeln!(
            xml,
            "        <ImportoTotaleDocumento>{}</ImportoTotaleDocumento>",
            format_tax_fixed(invoice.grand_total, 2)
        );
        let causale = truncate_latin(&invoice.payment_terms, 200);
        if !causale.is_empty() {
            let _ = writeln!(xml, "        <Causale>{}</Causale>", escape_xml(&causale));
        }
        xml.push_str("      </DatiGeneraliDocumento>\n");
        if let Some(po) = invoice.reference_po.as_deref().filter(|s| !s.trim().is_empty()) {
            xml.push_str("      <DatiOrdineAcquisto>\n");
            let _ = writeln!(
                xml,
                "        <IdDocumento>{}</IdDocumento>",
                escape_xml(&truncate_basic_latin_or(po, 20, "N/A"))
            );
            xml.push_str("      </DatiOrdineAcquisto>\n");
        }
        xml.push_str("    </DatiGenerali>\n");

        // 2. DatiBeniServizi
        xml.push_str("    <DatiBeniServizi>\n");
        for line in &invoice.lines {
            if line.quantity.is_sign_negative() {
                return Err(ErpError::Validation(format!(
                    "FatturaPA DettaglioLinee {} has negative quantity '{}', which violates SDI QuantitaType",
                    line.line_no, line.quantity
                )));
            }
            let pct = round_tax(line.tax_rate * Decimal::from(100), 2);
            xml.push_str("      <DettaglioLinee>\n");
            let _ = writeln!(xml, "        <NumeroLinea>{}</NumeroLinea>", line.line_no);
            xml.push_str("        <CodiceArticolo>\n");
            xml.push_str("          <CodiceTipo>SKU</CodiceTipo>\n");
            let _ = writeln!(
                xml,
                "          <CodiceValore>{}</CodiceValore>",
                escape_xml(&truncate_latin_or(line.part_id.as_str(), 35, "SKU"))
            );
            xml.push_str("        </CodiceArticolo>\n");
            let _ = writeln!(
                xml,
                "        <Descrizione>{}</Descrizione>",
                escape_xml(&truncate_latin_or(&line.description, 1000, "ARTICOLO"))
            );
            let _ = writeln!(
                xml,
                "        <Quantita>{}</Quantita>",
                format_fatturapa_decimal_2_to_8(line.quantity)
            );
            let _ = writeln!(
                xml,
                "        <UnitaMisura>{}</UnitaMisura>",
                escape_xml(&truncate_basic_latin_or(line.unit.un_cefact_code(), 10, "C62"))
            );
            let _ = writeln!(
                xml,
                "        <PrezzoUnitario>{}</PrezzoUnitario>",
                format_fatturapa_decimal_2_to_8(line.unit_price)
            );
            let _ = writeln!(
                xml,
                "        <PrezzoTotale>{}</PrezzoTotale>",
                format_tax_fixed(line.line_total, 2)
            );
            let _ = writeln!(
                xml,
                "        <AliquotaIVA>{}</AliquotaIVA>",
                format_tax_fixed(pct, 2)
            );
            if pct.is_zero() {
                let natura = line.tax_category.trim().to_ascii_uppercase();
                let _ = writeln!(xml, "        <Natura>{}</Natura>", escape_xml(&natura));
            }
            xml.push_str("      </DettaglioLinee>\n");
        }

        let mut split_payment_iva = Decimal::ZERO;
        for ((pct, natura_opt), (imponibile, imposta)) in &riepilogo {
            xml.push_str("      <DatiRiepilogo>\n");
            let _ = writeln!(
                xml,
                "        <AliquotaIVA>{}</AliquotaIVA>",
                format_tax_fixed(*pct, 2)
            );
            if let Some(natura) = natura_opt {
                let _ = writeln!(xml, "        <Natura>{}</Natura>", escape_xml(natura));
            }
            let _ = writeln!(
                xml,
                "        <ImponibileImporto>{}</ImponibileImporto>",
                format_tax_fixed(*imponibile, 2)
            );
            let _ = writeln!(
                xml,
                "        <Imposta>{}</Imposta>",
                format_tax_fixed(*imposta, 2)
            );
            if let Some(natura) = natura_opt {
                let _ = writeln!(
                    xml,
                    "        <RiferimentoNormativo>{}</RiferimentoNormativo>",
                    escape_xml(natura_legal_reference(natura))
                );
            } else {
                let esigibilita = if format == FatturaPaFormat::Fpa12 {
                    split_payment_iva += *imposta;
                    "S" // Scissione dei pagamenti (split payment PA)
                } else {
                    "I" // Esigibilità immediata
                };
                let _ = writeln!(xml, "        <EsigibilitaIVA>{esigibilita}</EsigibilitaIVA>");
            }
            xml.push_str("      </DatiRiepilogo>\n");
        }
        xml.push_str("    </DatiBeniServizi>\n");

        // 3. DatiPagamento
        // Under PA Split Payment (Art. 17-ter DPR 633/1972, EsigibilitaIVA="S"), the PA remits
        // IVA directly to the Treasury, so ImportoPagamento is net of split-payment IVA while
        // ImportoTotaleDocumento remains the gross invoice total.
        let importo_pagamento = round_tax(invoice.grand_total - split_payment_iva, 2);
        xml.push_str("    <DatiPagamento>\n");
        xml.push_str("      <CondizioniPagamento>TP02</CondizioniPagamento>\n");
        xml.push_str("      <DettaglioPagamento>\n");
        let _ = writeln!(
            xml,
            "        <Beneficiario>{}</Beneficiario>",
            escape_xml(&truncate_latin_or(&invoice.seller.legal_name, 200, "CEDENTE"))
        );
        let _ = writeln!(
            xml,
            "        <ModalitaPagamento>{modalita_pagamento}</ModalitaPagamento>"
        );
        let _ = writeln!(
            xml,
            "        <DataScadenzaPagamento>{due_date}</DataScadenzaPagamento>"
        );
        let _ = writeln!(
            xml,
            "        <ImportoPagamento>{}</ImportoPagamento>",
            format_tax_fixed(importo_pagamento, 2)
        );
        let istituto = truncate_latin(&self.config.istituto_finanziario, 80);
        if !istituto.is_empty() {
            let _ = writeln!(
                xml,
                "        <IstitutoFinanziario>{}</IstitutoFinanziario>",
                escape_xml(&istituto)
            );
        }
        if !self.config.iban.trim().is_empty() {
            let _ = writeln!(
                xml,
                "        <IBAN>{}</IBAN>",
                escape_xml(&self.config.iban.trim().replace(' ', ""))
            );
        }
        if !self.config.bic.trim().is_empty() {
            let _ = writeln!(xml, "        <BIC>{}</BIC>", escape_xml(self.config.bic.trim()));
        }
        xml.push_str("      </DettaglioPagamento>\n");
        xml.push_str("    </DatiPagamento>\n");

        xml.push_str("  </FatturaElettronicaBody>\n");
        xml.push_str("</p:FatturaElettronica>\n");

        Ok(xml)
    }
}

impl CompliancePack for ItFatturaPaPack {
    fn jurisdiction_code(&self) -> &str {
        "IT"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        if invoice.lines.is_empty() {
            return Err(ErpError::Validation(
                "IT FatturaPA invoice must contain at least one DettaglioLinee item".into(),
            ));
        }

        let seller_country = invoice.seller.country_iso2.trim().to_ascii_uppercase();
        if seller_country != "IT" {
            return Err(ErpError::Validation(format!(
                "ItFatturaPaPack requires seller country 'IT', got '{seller_country}'"
            )));
        }
        validate_partita_iva(&invoice.seller.tax_id)?;

        let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();
        let buyer_is_it = buyer_country == "IT";
        let buyer_is_eu_other = !buyer_is_it && is_eu_member_state(&buyer_country);

        // SDI FatturaPA `QuantitaType` (`[0-9]{1,12}\.[0-9]{2,8}`) forbids negative quantities;
        // normalize negative quantities via `.abs()` on TD04 credit notes and reject them on invoices.
        for line in &mut invoice.lines {
            if line.quantity.is_sign_negative() {
                if invoice.kind == InvoiceKind::CreditNote {
                    line.quantity = line.quantity.abs();
                } else {
                    return Err(ErpError::Validation(format!(
                        "FatturaPA DettaglioLinee {} has negative quantity '{}', which violates SDI QuantitaType",
                        line.line_no, line.quantity
                    )));
                }
            }
        }

        let mut subtotal = Decimal::ZERO;
        let mut tax_total = Decimal::ZERO;
        let mut grouped: BTreeMap<(String, Decimal), (Decimal, Decimal, bool)> = BTreeMap::new();
        let mut exempt_reason: Option<String> = None;

        if buyer_is_eu_other {
            if invoice.buyer.tax_id.trim().is_empty() {
                return Err(ErpError::Validation(format!(
                    "EU cross-border B2B supply from IT to {buyer_country} requires buyer EU VAT ID"
                )));
            }
            validate_eu_vat_id(&invoice.buyer.tax_id, &buyer_country)?;

            for line in &mut invoice.lines {
                line.line_total =
                    round_tax(round_tax(line.quantity, 8) * round_tax(line.unit_price, 8), 2);
                let requested = line.tax_category.trim().to_ascii_uppercase();
                let natura = if requested == "N3.2"
                    || (requested.starts_with("N6.") && is_valid_sdi_natura(&requested))
                {
                    requested
                } else {
                    "N6.9".to_string()
                };
                let is_rc = natura.starts_with("N6.");
                if exempt_reason.is_none() {
                    exempt_reason = Some(natura_legal_reference(&natura).to_string());
                }

                line.tax_category = natura.clone();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;
                subtotal += line.line_total;

                let e = grouped
                    .entry((natura, Decimal::ZERO))
                    .or_insert((Decimal::ZERO, Decimal::ZERO, is_rc));
                e.0 += line.line_total;
            }
        } else if !buyer_is_it {
            // Non-EU export: 0% IVA, official SDI Natura N3.1 (Art. 8 DPR 633/72)
            exempt_reason = Some(natura_legal_reference("N3.1").to_string());
            for line in &mut invoice.lines {
                line.line_total =
                    round_tax(round_tax(line.quantity, 8) * round_tax(line.unit_price, 8), 2);
                line.tax_category = "N3.1".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;
                subtotal += line.line_total;

                let e = grouped
                    .entry(("N3.1".into(), Decimal::ZERO))
                    .or_insert((Decimal::ZERO, Decimal::ZERO, false));
                e.0 += line.line_total;
            }
        } else {
            // Domestic Italian buyer: validate Partita IVA or Codice Fiscale
            let buyer_id = invoice.buyer.tax_id.trim();
            if buyer_id.is_empty() {
                return Err(ErpError::Validation(
                    "Italian domestic buyer requires a valid Partita IVA or Codice Fiscale".into(),
                ));
            }
            if validate_partita_iva(buyer_id).is_err() {
                validate_codice_fiscale(buyer_id)?;
            }

            let rate_22 = Decimal::new(22, 2);
            let rate_10 = Decimal::new(10, 2);
            let rate_05 = Decimal::new(5, 2);
            let rate_04 = Decimal::new(4, 2);

            for line in &mut invoice.lines {
                line.line_total =
                    round_tax(round_tax(line.quantity, 8) * round_tax(line.unit_price, 8), 2);
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;

                let cat_upper = line.tax_category.trim().to_ascii_uppercase();
                let (cat, rate, is_rc) = if is_valid_sdi_natura(&cat_upper) {
                    let rc = cat_upper.starts_with("N6.");
                    if exempt_reason.is_none() {
                        exempt_reason = Some(natura_legal_reference(&cat_upper).to_string());
                    }
                    (cat_upper, Decimal::ZERO, rc)
                } else if cat_upper == "E" || cat_upper == "EXEMPT" {
                    if exempt_reason.is_none() {
                        exempt_reason = Some(natura_legal_reference("N4").to_string());
                    }
                    ("N4".to_string(), Decimal::ZERO, false)
                } else if cat_upper == "REDUCED_10"
                    || cat_upper == "IVA10"
                    || cat_upper == "IT_10"
                    || line.tax_rate == rate_10
                {
                    ("S".to_string(), rate_10, false)
                } else if cat_upper == "REDUCED_5"
                    || cat_upper == "IVA5"
                    || cat_upper == "IT_5"
                    || line.tax_rate == rate_05
                {
                    ("S".to_string(), rate_05, false)
                } else if cat_upper == "SUPER_REDUCED"
                    || cat_upper == "IVA4"
                    || cat_upper == "IT_4"
                    || line.tax_rate == rate_04
                {
                    ("S".to_string(), rate_04, false)
                } else {
                    ("S".to_string(), rate_22, false)
                };

                line.tax_category = cat.clone();
                line.tax_rate = rate;
                line.tax_amount = round_tax(line.line_total * rate, 2);
                subtotal += line.line_total;

                let e = grouped
                    .entry((cat, rate))
                    .or_insert((Decimal::ZERO, Decimal::ZERO, is_rc));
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
                jurisdiction: if buyer_is_it {
                    "IT".into()
                } else {
                    format!("IT->{buyer_country}")
                },
                tax_type: "IVA".into(),
                category: cat,
                taxable_base: round_tax(base, 2),
                rate,
                amount: round_tax(amt, 2),
                reverse_charge: rc,
            })
            .collect();

        Ok(TaxCalculationResult {
            jurisdiction: if buyer_is_it {
                "IT".into()
            } else if buyer_is_eu_other {
                format!("IT-EU-RC-{buyer_country}")
            } else {
                format!("IT-EXPORT-{buyer_country}")
            },
            breakdown,
            total_tax: tax_total,
            total_withholding: Decimal::ZERO,
            exempt_reason,
        })
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        let format = self.resolve_format(invoice);
        self.generate_einvoice_with_format(invoice, format)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        let it_dir = schemas_dir().join("it");
        let catalog = it_dir.join("catalog.xml");
        let xsd_path = it_dir.join("Schema_del_file_xml_FatturaPA_v1.2.2.xsd");

        let xml_str = std::str::from_utf8(&artifact.content).map_err(|e| {
            ErpError::Validation(format!("FatturaPA XML is not valid UTF-8: {e}"))
        })?;

        let mut errors = Vec::new();
        let warnings = Vec::new();

        // 1. Official Agenzia delle Entrate / SDI FatturaPA v1.2.2 XSD validation via xmllint --nonet
        let xsd_outcome = validate_xsd(&artifact.content, &xsd_path, &catalog)?;
        if !xsd_outcome.valid {
            for e in xsd_outcome.errors {
                errors.push(format!("[SDI-FatturaPA-XSD] {e}"));
            }
        }

        // 2. Exact-Decimal SDI FatturaPA v1.2.2 semantic & arithmetic validation
        if let Err(e) = validate_fatturapa_semantics(xml_str, &mut errors) {
            errors.push(format!("[SDI-FatturaPA-Parse] {e}"));
        }

        Ok(ValidationReport {
            valid: errors.is_empty(),
            validator: "xmllint-xsd:Schema_del_file_xml_FatturaPA_v1.2.2.xsd+sdi-decimal-rules"
                .into(),
            errors,
            warnings,
        })
    }
}

// ============================================================================
// Italian Statutory Validators: Partita IVA, Codice Fiscale, CodiceDestinatario, Natura
// ============================================================================

/// Checks whether a string is a valid active SDI FatturaPA v1.2.2 `Natura` code.
pub fn is_valid_sdi_natura(code: &str) -> bool {
    VALID_SDI_NATURA_CODES.contains(&code.trim().to_ascii_uppercase().as_str())
}

/// Official Italian statutory reference text for SDI `Natura` codes (`RiferimentoNormativo`).
pub fn natura_legal_reference(natura: &str) -> &'static str {
    match natura.trim().to_ascii_uppercase().as_str() {
        "N1" => "Operazione esclusa ex art. 15 DPR 633/72",
        "N2.1" => "Non soggetta ad IVA ai sensi degli artt. da 7 a 7-septies DPR 633/72",
        "N2.2" => "Operazione non soggetta ad IVA - altri casi",
        "N3.1" => "Non imponibile IVA - Esportazione fuori UE ex art. 8 c.1 DPR 633/72",
        "N3.2" => "Non imponibile IVA - Cessione intracomunitaria ex art. 41 DL 331/93",
        "N3.3" => "Non imponibile IVA - Cessione verso San Marino ex art. 71 DPR 633/72",
        "N3.4" => "Non imponibile IVA - Operazione assimilata ex art. 8-bis DPR 633/72",
        "N3.5" => "Non imponibile IVA - Dichiarazione di intento ex art. 8 c.1 lett. c DPR 633/72",
        "N3.6" => "Non imponibile IVA - Altre operazioni non concorrenti al plafond",
        "N4" => "Operazione esente IVA ex art. 10 DPR 633/72",
        "N5" => "Regime del margine / IVA non esposta in fattura",
        "N6.1" => "Inversione contabile - Cessione rottami art. 74 c.7-8 DPR 633/72",
        "N6.2" => "Inversione contabile - Cessione oro e argento art. 17 c.5 DPR 633/72",
        "N6.3" => "Inversione contabile - Subappalto settore edile art. 17 c.6 lett. a DPR 633/72",
        "N6.4" => "Inversione contabile - Cessione fabbricati art. 17 c.6 lett. a-bis DPR 633/72",
        "N6.5" => "Inversione contabile - Cessione telefoni cellulari art. 17 c.6 lett. b DPR 633/72",
        "N6.6" => "Inversione contabile - Cessione prodotti elettronici art. 17 c.6 lett. c DPR 633/72",
        "N6.7" => "Inversione contabile - Prestazioni comparto edile art. 17 c.6 lett. a-ter DPR 633/72",
        "N6.8" => "Inversione contabile - Operazioni settore energetico art. 17 c.6 lett. d-bis DPR 633/72",
        "N6.9" => "Inversione contabile (Reverse Charge) ex art. 17 DPR 633/72 / Art. 196 Dir. 2006/112/CE",
        "N7" => "IVA assolta in altro Stato UE ex art. 7-octies / art. 74-sexies DPR 633/72",
        _ => "Operazione senza applicazione IVA ai sensi del DPR 633/72",
    }
}

/// Validates an Italian Partita IVA (11 numeric digits, optional `"IT"` prefix) using the
/// official Agenzia delle Entrate Luhn-variant check-digit formula, returning the 11-digit string.
pub fn validate_partita_iva(raw: &str) -> ErpResult<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_uppercase();
    let digits = cleaned.strip_prefix("IT").unwrap_or(&cleaned);
    if digits.len() != 11 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "invalid Italian Partita IVA '{raw}': expected 11 digits (optionally prefixed with IT)"
        )));
    }
    if digits == "00000000000" {
        return Err(ErpError::Validation(
            "invalid Italian Partita IVA '00000000000'".into(),
        ));
    }

    let bytes = digits.as_bytes();
    let mut sum_odd = 0u32; // 1-based odd positions -> 0-based 0, 2, 4, 6, 8
    let mut sum_even = 0u32; // 1-based even positions -> 0-based 1, 3, 5, 7, 9
    for i in 0..10 {
        let d = (bytes[i] - b'0') as u32;
        if i % 2 == 0 {
            sum_odd += d;
        } else {
            let mut doubled = d * 2;
            if doubled > 9 {
                doubled -= 9;
            }
            sum_even += doubled;
        }
    }
    let expected_check = (10 - ((sum_odd + sum_even) % 10)) % 10;
    let actual_check = (bytes[10] - b'0') as u32;
    if actual_check != expected_check {
        return Err(ErpError::Validation(format!(
            "invalid Italian Partita IVA '{raw}': check digit mismatch (expected {expected_check}, got {actual_check})"
        )));
    }
    Ok(digits.to_string())
}

/// Validates an Italian Codice Fiscale: either an 11-digit corporate Codice Fiscale (Partita IVA
/// check digit) or a 16-character individual Codice Fiscale with Ministero delle Finanze control letter.
pub fn validate_codice_fiscale(raw: &str) -> ErpResult<String> {
    let norm: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();

    if norm.len() == 11 && norm.chars().all(|c| c.is_ascii_digit()) {
        return validate_partita_iva(&norm);
    }

    let re = Regex::new(
        r"^[A-Z]{6}[0-9LMNPQRSTUV]{2}[ABCDEHLMPRST][0-9LMNPQRSTUV]{2}[A-Z][0-9LMNPQRSTUV]{3}[A-Z]$",
    )
    .expect("valid Codice Fiscale regex");
    if !re.is_match(&norm) {
        return Err(ErpError::Validation(format!(
            "invalid Italian Codice Fiscale '{raw}': expected 11-digit corporate or 16-char individual format"
        )));
    }

    let mut total = 0u32;
    for (idx, ch) in norm.chars().take(15).enumerate() {
        // 1-based odd positions (0-based even indices) use the official odd lookup table
        let val = if idx % 2 == 0 {
            match ch {
                '0' | 'A' => 1,
                '1' | 'B' => 0,
                '2' | 'C' => 5,
                '3' | 'D' => 7,
                '4' | 'E' => 9,
                '5' | 'F' => 13,
                '6' | 'G' => 15,
                '7' | 'H' => 17,
                '8' | 'I' => 19,
                '9' | 'J' => 21,
                'K' => 2,
                'L' => 4,
                'M' => 18,
                'N' => 20,
                'O' => 11,
                'P' => 3,
                'Q' => 6,
                'R' => 8,
                'S' => 12,
                'T' => 14,
                'U' => 16,
                'V' => 10,
                'W' => 22,
                'X' => 25,
                'Y' => 24,
                'Z' => 23,
                _ => 0,
            }
        } else {
            match ch {
                '0'..='9' => (ch as u8 - b'0') as u32,
                'A'..='Z' => (ch as u8 - b'A') as u32,
                _ => 0,
            }
        };
        total += val;
    }

    let expected_char = (b'A' + (total % 26) as u8) as char;
    let actual_char = norm.chars().nth(15).unwrap_or('?');
    if actual_char != expected_char {
        return Err(ErpError::Validation(format!(
            "invalid Italian Codice Fiscale '{raw}': control letter mismatch (expected '{expected_char}', got '{actual_char}')"
        )));
    }
    Ok(norm)
}

/// Validates an SDI `CodiceDestinatario` against transmission format (`FPA12` = 6 chars, `FPR12` = 7 chars).
pub fn validate_codice_destinatario(code: &str, format: FatturaPaFormat) -> ErpResult<String> {
    let norm = code.trim().to_ascii_uppercase();
    let expected_len = match format {
        FatturaPaFormat::Fpa12 => 6,
        FatturaPaFormat::Fpr12 => 7,
    };
    if norm.len() != expected_len || !norm.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(ErpError::Validation(format!(
            "invalid SDI CodiceDestinatario '{code}' for {}: must be {} uppercase alphanumeric chars",
            format.as_str(),
            expected_len
        )));
    }
    Ok(norm)
}

fn validate_regime_fiscale(code: &str) -> ErpResult<()> {
    const VALID: &[&str] = &[
        "RF01", "RF02", "RF04", "RF05", "RF06", "RF07", "RF08", "RF09", "RF10", "RF11", "RF12",
        "RF13", "RF14", "RF15", "RF16", "RF17", "RF18", "RF19",
    ];
    if VALID.contains(&code.trim()) {
        Ok(())
    } else {
        Err(ErpError::Validation(format!(
            "invalid FatturaPA RegimeFiscale '{code}'"
        )))
    }
}

fn resolve_sdi_recipient(
    invoice: &TaxInvoice,
    format: FatturaPaFormat,
    buyer_is_it: bool,
) -> ErpResult<(String, Option<String>)> {
    if !buyer_is_it {
        return Ok((FATTURAPA_FOREIGN_SDI_CODE.to_string(), None));
    }

    let raw_code = invoice
        .buyer
        .electronic_address
        .as_deref()
        .or(invoice.buyer_reference.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let pec_email = invoice
        .buyer
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| is_valid_pec_email(s))
        .map(str::to_string);

    match raw_code {
        Some(c) if c.contains('@') => {
            // Buyer provided a PEC email address directly -> use 0000000 + PECDestinatario
            if format == FatturaPaFormat::Fpa12 {
                return Err(ErpError::Validation(
                    "FPA12 (Pubblica Amministrazione) requires a 6-character IPA CodiceDestinatario, not PEC"
                        .into(),
                ));
            }
            if !is_valid_pec_email(c) {
                return Err(ErpError::Validation(format!(
                    "invalid FatturaPA PECDestinatario email '{c}': must be a valid ASCII email address matching FatturaPA EmailType"
                )));
            }
            Ok((
                FATTURAPA_PEC_FALLBACK_SDI_CODE.to_string(),
                Some(c.to_string()),
            ))
        }
        Some(c) => {
            let valid_code = validate_codice_destinatario(c, format)?;
            let pec = if valid_code == FATTURAPA_PEC_FALLBACK_SDI_CODE {
                pec_email
            } else {
                None
            };
            Ok((valid_code, pec))
        }
        None => {
            if format == FatturaPaFormat::Fpa12 {
                return Err(ErpError::Validation(
                    "FPA12 requires a 6-character IPA CodiceDestinatario".into(),
                ));
            }
            Ok((FATTURAPA_PEC_FALLBACK_SDI_CODE.to_string(), pec_email))
        }
    }
}

fn resolve_modalita_pagamento(payment_form: &str) -> &'static str {
    match payment_form.trim().to_ascii_uppercase().as_str() {
        "MP01" => "MP01",
        "MP02" => "MP02",
        "MP05" | "30" | "58" | "03" => "MP05", // Bonifico bancario
        "MP08" | "48" => "MP08",               // Carta di pagamento
        "MP12" => "MP12",                      // RIBA
        "MP19" | "59" => "MP19",               // SEPA Direct Debit
        "MP20" => "MP20",
        "MP21" => "MP21",
        "MP23" => "MP23",
        _ => "MP05",
    }
}

fn sanitize_progressivo(folio: &str, invoice_id: &str) -> String {
    let src = if !folio.trim().is_empty() {
        folio.trim()
    } else {
        invoice_id.trim()
    };
    let clean: String = src
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .collect();
    if clean.is_empty() {
        "00001".into()
    } else {
        clean
    }
}

fn sanitize_fatturapa_numero(invoice_id: &str) -> String {
    let s = truncate_basic_latin(invoice_id, 20);
    if s.is_empty() { "1".into() } else { s }
}

fn sanitize_telfax(phone: &str) -> Option<String> {
    let clean: String = phone
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '+')
        .take(12)
        .collect();
    if clean.len() >= 5 { Some(clean) } else { None }
}

fn normalize_cap(postal_code: &str, is_it: bool) -> ErpResult<String> {
    let digits: String = postal_code.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 5 {
        return Ok(digits);
    }
    if !is_it {
        return Ok("00000".into());
    }
    Err(ErpError::Validation(format!(
        "Italian CAP '{postal_code}' must be exactly 5 numeric digits"
    )))
}

fn normalize_provincia(state: &str) -> Option<String> {
    let s = state.trim().to_ascii_uppercase();
    if s.len() == 2 && s.chars().all(|c| c.is_ascii_uppercase()) {
        Some(s)
    } else {
        None
    }
}

fn strip_tax_prefix(tax_id: &str, country_iso2: &str) -> String {
    let cleaned: String = tax_id
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_uppercase();
    cleaned
        .strip_prefix(&country_iso2.to_ascii_uppercase())
        .unwrap_or(&cleaned)
        .to_string()
}

fn is_email_atom_byte(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#'..=b'\'' | b'*' | b'+' | b'-' | b'/'..=b'9' | b'=' | b'?' | b'A'..=b'Z' | b'^'..=b'~'
    )
}

fn is_valid_email_dot_atom(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(is_email_atom_byte))
}

/// Validates an address against the strict ASCII `EmailType` facet in
/// `Schema_del_file_xml_FatturaPA_v1.2.2.xsd` (used for `<PECDestinatario>`).
fn is_valid_pec_email(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 256 || !s.is_ascii() {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    if domain.contains('@') || !domain.contains('.') {
        return false;
    }
    is_valid_email_dot_atom(local) && is_valid_email_dot_atom(domain)
}

fn is_valid_email_contatti(raw: &str) -> bool {
    let s = raw.trim();
    s.len() >= 7 && is_valid_pec_email(s)
}

fn truncate_basic_latin(s: &str, max_len: usize) -> String {
    let filtered: String = s.chars().filter(|c| (' '..='~').contains(c)).collect();
    let taken: String = filtered.trim().chars().take(max_len).collect();
    taken.trim().to_string()
}

fn truncate_basic_latin_or(s: &str, max_len: usize, fallback: &str) -> String {
    let cleaned = truncate_basic_latin(s, max_len);
    if cleaned.is_empty() {
        fallback.chars().take(max_len).collect()
    } else {
        cleaned
    }
}

fn format_fatturapa_decimal_2_to_8(val: Decimal) -> String {
    let rounded = round_tax(val, 8).normalize();
    let dp = rounded.scale().clamp(2, 8);
    format_tax_fixed(rounded, dp)
}

fn truncate_latin(s: &str, max_len: usize) -> String {
    let filtered: String = s
        .chars()
        .filter(|c| (' '..='~').contains(c) || ('\u{00A0}'..='\u{00FF}').contains(c))
        .collect();
    let taken: String = filtered.trim().chars().take(max_len).collect();
    taken.trim().to_string()
}

fn truncate_latin_or(s: &str, max_len: usize, fallback: &str) -> String {
    let cleaned = truncate_latin(s, max_len);
    if cleaned.is_empty() {
        fallback.chars().take(max_len).collect()
    } else {
        cleaned
    }
}

// ============================================================================
// Exact-Decimal SDI FatturaPA v1.2.2 Semantic Validator
// ============================================================================

#[derive(Default)]
struct ParsedFatturaLine {
    quantita: Option<Decimal>,
    prezzo_unitario: Option<Decimal>,
    prezzo_totale: Option<Decimal>,
    aliquota_iva: Option<Decimal>,
    natura: Option<String>,
}

#[derive(Default)]
struct ParsedFatturaRiepilogo {
    aliquota_iva: Option<Decimal>,
    natura: Option<String>,
    imponibile: Option<Decimal>,
    imposta: Option<Decimal>,
    esigibilita_iva: Option<String>,
    riferimento_normativo: Option<String>,
}

#[derive(Default)]
struct ParsedFatturaBody {
    importo_totale_doc: Option<Decimal>,
    lines: Vec<ParsedFatturaLine>,
    riepiloghi: Vec<ParsedFatturaRiepilogo>,
    payment_amounts: Vec<Decimal>,
}

fn validate_fatturapa_semantics(xml: &str, errors: &mut Vec<String>) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);

    let mut path: Vec<String> = Vec::new();
    let mut text_stack: Vec<String> = Vec::new();
    let mut buf = Vec::new();

    let mut root_versione = String::new();
    let mut formato_trasmissione = String::new();
    let mut codice_destinatario = String::new();
    let mut seller_paese = String::new();
    let mut seller_piva = String::new();
    let mut buyer_nazione = String::new();

    let mut bodies: Vec<ParsedFatturaBody> = Vec::new();
    let mut current_body: Option<ParsedFatturaBody> = None;
    let mut current_line: Option<ParsedFatturaLine> = None;
    let mut current_riep: Option<ParsedFatturaRiepilogo> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "FatturaElettronica" {
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"versione" {
                            if let Ok(v) = attr.unescape_value() {
                                root_versione = v.into_owned();
                            }
                        }
                    }
                }
                path.push(local);
                text_stack.push(String::new());
                let joined = path.join("/");
                match joined.as_str() {
                    "FatturaElettronica/FatturaElettronicaBody" => {
                        current_body = Some(ParsedFatturaBody::default());
                    }
                    "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DettaglioLinee" => {
                        current_line = Some(ParsedFatturaLine::default());
                    }
                    "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo" => {
                        current_riep = Some(ParsedFatturaRiepilogo::default());
                    }
                    _ => {}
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
                if !text.is_empty() {
                    match joined.as_str() {
                        "FatturaElettronica/FatturaElettronicaHeader/DatiTrasmissione/FormatoTrasmissione" => {
                            formato_trasmissione = text;
                        }
                        "FatturaElettronica/FatturaElettronicaHeader/DatiTrasmissione/CodiceDestinatario" => {
                            codice_destinatario = text;
                        }
                        "FatturaElettronica/FatturaElettronicaHeader/CedentePrestatore/DatiAnagrafici/IdFiscaleIVA/IdPaese" => {
                            seller_paese = text;
                        }
                        "FatturaElettronica/FatturaElettronicaHeader/CedentePrestatore/DatiAnagrafici/IdFiscaleIVA/IdCodice" => {
                            seller_piva = text;
                        }
                        "FatturaElettronica/FatturaElettronicaHeader/CessionarioCommittente/Sede/Nazione" => {
                            buyer_nazione = text;
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiGenerali/DatiGeneraliDocumento/ImportoTotaleDocumento" => {
                            if let Some(body) = current_body.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => body.importo_totale_doc = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-Math] non-numeric ImportoTotaleDocumento '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DettaglioLinee/Quantita" => {
                            if let Some(l) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => l.quantita = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-00423] non-numeric DettaglioLinee/Quantita '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DettaglioLinee/PrezzoUnitario" => {
                            if let Some(l) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => l.prezzo_unitario = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-00423] non-numeric DettaglioLinee/PrezzoUnitario '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DettaglioLinee/PrezzoTotale" => {
                            if let Some(l) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => l.prezzo_totale = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-00423] non-numeric DettaglioLinee/PrezzoTotale '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DettaglioLinee/AliquotaIVA" => {
                            if let Some(l) = current_line.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => l.aliquota_iva = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-Math] non-numeric DettaglioLinee/AliquotaIVA '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DettaglioLinee/Natura" => {
                            if let Some(l) = current_line.as_mut() {
                                l.natura = Some(text);
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo/AliquotaIVA" => {
                            if let Some(r) = current_riep.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => r.aliquota_iva = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-00421] non-numeric DatiRiepilogo/AliquotaIVA '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo/Natura" => {
                            if let Some(r) = current_riep.as_mut() {
                                r.natura = Some(text);
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo/ImponibileImporto" => {
                            if let Some(r) = current_riep.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => r.imponibile = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-00421] non-numeric DatiRiepilogo/ImponibileImporto '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo/Imposta" => {
                            if let Some(r) = current_riep.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => r.imposta = Some(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-00421] non-numeric DatiRiepilogo/Imposta '{text}'"
                                    )),
                                }
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo/EsigibilitaIVA" => {
                            if let Some(r) = current_riep.as_mut() {
                                r.esigibilita_iva = Some(text);
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo/RiferimentoNormativo" => {
                            if let Some(r) = current_riep.as_mut() {
                                r.riferimento_normativo = Some(text);
                            }
                        }
                        "FatturaElettronica/FatturaElettronicaBody/DatiPagamento/DettaglioPagamento/ImportoPagamento" => {
                            if let Some(body) = current_body.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => body.payment_amounts.push(d),
                                    Err(_) => errors.push(format!(
                                        "[SDI-Math] non-numeric ImportoPagamento '{text}'"
                                    )),
                                }
                            }
                        }
                        _ => {}
                    }
                }
                match joined.as_str() {
                    "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DettaglioLinee" => {
                        if let (Some(l), Some(body)) = (current_line.take(), current_body.as_mut())
                        {
                            body.lines.push(l);
                        }
                    }
                    "FatturaElettronica/FatturaElettronicaBody/DatiBeniServizi/DatiRiepilogo" => {
                        if let (Some(r), Some(body)) = (current_riep.take(), current_body.as_mut())
                        {
                            body.riepiloghi.push(r);
                        }
                    }
                    "FatturaElettronica/FatturaElettronicaBody" => {
                        if let Some(body) = current_body.take() {
                            bodies.push(body);
                        }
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

    if root_versione != formato_trasmissione {
        errors.push(format!(
            "[SDI-00428] root @versione ('{root_versione}') != FormatoTrasmissione ('{formato_trasmissione}')"
        ));
    }
    if seller_paese != "IT" {
        errors.push(format!(
            "[SDI] expected CedentePrestatore IdPaese 'IT', got '{seller_paese}'"
        ));
    }
    if let Err(e) = validate_partita_iva(&seller_piva) {
        errors.push(format!("[SDI-00301] invalid CedentePrestatore Partita IVA: {e}"));
    }

    match formato_trasmissione.as_str() {
        "FPA12" => {
            if let Err(e) = validate_codice_destinatario(&codice_destinatario, FatturaPaFormat::Fpa12)
            {
                errors.push(format!("[SDI-00311] {e}"));
            }
        }
        "FPR12" => {
            if let Err(e) = validate_codice_destinatario(&codice_destinatario, FatturaPaFormat::Fpr12)
            {
                errors.push(format!("[SDI-00311] {e}"));
            }
        }
        other => {
            errors.push(format!(
                "[SDI-00428] unsupported FormatoTrasmissione '{other}' (expected FPA12 or FPR12)"
            ));
        }
    }

    if buyer_nazione != "IT" {
        if codice_destinatario != FATTURAPA_FOREIGN_SDI_CODE {
            errors.push(format!(
                "[SDI-00427] foreign CessionarioCommittente ({buyer_nazione}) must use CodiceDestinatario 'XXXXXXX', got '{codice_destinatario}'"
            ));
        }
    } else if codice_destinatario
        .trim()
        .eq_ignore_ascii_case(FATTURAPA_FOREIGN_SDI_CODE)
    {
        errors.push(
            "[SDI-00427] domestic IT CessionarioCommittente cannot use foreign CodiceDestinatario 'XXXXXXX'"
                .into(),
        );
    }

    if bodies.is_empty() {
        errors.push("[SDI] FatturaPA document must contain at least one FatturaElettronicaBody".into());
    }

    // Reconcile lines, DatiRiepilogo, ImportoTotaleDocumento, and ImportoPagamento strictly
    // per <FatturaElettronicaBody> so multi-body lot files cannot mask an invalid body.
    let multi_body = bodies.len() > 1;
    for (body_idx, body) in bodies.iter().enumerate() {
        let body_tag = if multi_body {
            format!("Body[{}] ", body_idx + 1)
        } else {
            String::new()
        };

        // Group lines by (AliquotaIVA, Natura) to cross-check against DatiRiepilogo
        let mut line_groups: BTreeMap<(Decimal, Option<String>), Option<Decimal>> = BTreeMap::new();
        for (idx, l) in body.lines.iter().enumerate() {
            if let (Some(q), Some(pu), Some(pt)) = (l.quantita, l.prezzo_unitario, l.prezzo_totale)
                && let Some(prod) = checked_mul_dec(
                    q,
                    pu,
                    "SDI-Math",
                    &format!("{body_tag}DettaglioLinee[{}] Quantita * PrezzoUnitario", idx + 1),
                    errors,
                )
            {
                let expected = round_tax(prod, 2);
                if round_tax(pt, 2) != expected {
                    errors.push(format!(
                        "[SDI-00423] {body_tag}DettaglioLinee[{}] PrezzoTotale ({pt}) != Quantita ({q}) * PrezzoUnitario ({pu}) = {expected}",
                        idx + 1
                    ));
                }
            }
            let rate = l.aliquota_iva.unwrap_or(Decimal::ZERO);
            if rate.is_zero() {
                match &l.natura {
                    None => errors.push(format!(
                        "[SDI-00400] {body_tag}DettaglioLinee[{}] has AliquotaIVA=0.00 without mandatory <Natura>",
                        idx + 1
                    )),
                    Some(n) if !is_valid_sdi_natura(n) => errors.push(format!(
                        "[SDI-00445] {body_tag}DettaglioLinee[{}] uses invalid/deprecated Natura '{n}'",
                        idx + 1
                    )),
                    _ => {}
                }
            } else if l.natura.is_some() {
                errors.push(format!(
                    "[SDI-00401] {body_tag}DettaglioLinee[{}] has non-zero AliquotaIVA ({rate}) with forbidden <Natura>",
                    idx + 1
                ));
            }

            if let Some(pt) = l.prezzo_totale {
                let slot = line_groups
                    .entry((round_tax(rate, 2), l.natura.clone()))
                    .or_insert(Some(Decimal::ZERO));
                checked_add_assign_opt(
                    slot,
                    round_tax(pt, 2),
                    "SDI-Math",
                    &format!("{body_tag}DettaglioLinee group sum"),
                    errors,
                );
            }
        }

        let mut sum_imponibile = Some(Decimal::ZERO);
        let mut sum_imposta = Some(Decimal::ZERO);
        let mut split_payment_iva = Some(Decimal::ZERO);
        let mut riep_groups: BTreeMap<(Decimal, Option<String>), Option<Decimal>> = BTreeMap::new();
        for (idx, r) in body.riepiloghi.iter().enumerate() {
            let rate = r.aliquota_iva.unwrap_or(Decimal::ZERO);
            let imp = r.imponibile.unwrap_or(Decimal::ZERO);
            let tax = r.imposta.unwrap_or(Decimal::ZERO);
            checked_add_assign_opt(
                &mut sum_imponibile,
                imp,
                "SDI-Math",
                &format!("{body_tag}sum(DatiRiepilogo/ImponibileImporto)"),
                errors,
            );
            checked_add_assign_opt(
                &mut sum_imposta,
                tax,
                "SDI-Math",
                &format!("{body_tag}sum(DatiRiepilogo/Imposta)"),
                errors,
            );
            if r.esigibilita_iva.as_deref() == Some("S") {
                checked_add_assign_opt(
                    &mut split_payment_iva,
                    tax,
                    "SDI-Math",
                    &format!("{body_tag}sum(split-payment Imposta)"),
                    errors,
                );
            }

            if let Some(rate_frac) = checked_div_dec(
                rate,
                Decimal::from(100),
                "SDI-Math",
                &format!("{body_tag}DatiRiepilogo[{idx}] AliquotaIVA / 100"),
                errors,
            ) && let Some(raw_tax) = checked_mul_dec(
                imp,
                rate_frac,
                "SDI-Math",
                &format!("{body_tag}DatiRiepilogo[{idx}] ImponibileImporto * AliquotaIVA"),
                errors,
            ) {
                let expected_tax = round_tax(raw_tax, 2);
                if round_tax(tax, 2) != expected_tax {
                    errors.push(format!(
                        "[SDI-00421] {body_tag}DatiRiepilogo[{idx}] Imposta ({tax}) != ImponibileImporto ({imp}) * AliquotaIVA ({rate}%) = {expected_tax}"
                    ));
                }
            }

            if rate.is_zero() {
                match &r.natura {
                    None => errors.push(format!(
                        "[SDI-00429] {body_tag}DatiRiepilogo[{idx}] has AliquotaIVA=0.00 without mandatory <Natura>"
                    )),
                    Some(n) if !is_valid_sdi_natura(n) => errors.push(format!(
                        "[SDI-00445] {body_tag}DatiRiepilogo[{idx}] uses invalid/deprecated Natura '{n}'"
                    )),
                    _ => {}
                }
                if r.riferimento_normativo
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    errors.push(format!(
                        "[SDI-00430] {body_tag}DatiRiepilogo[{idx}] with Natura requires <RiferimentoNormativo>"
                    ));
                }
            } else if r.natura.is_some() {
                errors.push(format!(
                    "[SDI-00430] {body_tag}DatiRiepilogo[{idx}] has non-zero AliquotaIVA ({rate}) with forbidden <Natura>"
                ));
            }

            let slot = riep_groups
                .entry((round_tax(rate, 2), r.natura.clone()))
                .or_insert(Some(Decimal::ZERO));
            checked_add_assign_opt(
                slot,
                round_tax(imp, 2),
                "SDI-Math",
                &format!("{body_tag}DatiRiepilogo group sum"),
                errors,
            );
        }

        let groups_overflowed = line_groups.values().any(Option::is_none)
            || riep_groups.values().any(Option::is_none);
        if !groups_overflowed && line_groups != riep_groups {
            errors.push(format!(
                "[SDI-00422] {body_tag}DatiRiepilogo ImponibileImporto breakdown does not match DettaglioLinee sum"
            ));
        }

        let expected_total_opt = match (sum_imponibile, sum_imposta) {
            (Some(si), Some(st)) => checked_add_dec(
                si,
                st,
                "SDI-Math",
                &format!("{body_tag}sum(ImponibileImporto) + sum(Imposta)"),
                errors,
            )
            .map(|v| round_tax(v, 2)),
            _ => None,
        };
        if let (Some(doc_total), Some(expected_total)) =
            (body.importo_totale_doc, expected_total_opt)
            && round_tax(doc_total, 2) != expected_total
        {
            errors.push(format!(
                "[SDI-Math] {body_tag}ImportoTotaleDocumento ({doc_total}) != sum(ImponibileImporto) ({}) + sum(Imposta) ({}) = {expected_total}",
                sum_imponibile.unwrap_or(Decimal::ZERO),
                sum_imposta.unwrap_or(Decimal::ZERO),
            ));
        }
        if !body.payment_amounts.is_empty()
            && let Some(target_total) = body.importo_totale_doc.or(expected_total_opt)
            && let Some(sp_iva) = split_payment_iva
            && let Some(raw_payable) = checked_sub_dec(
                target_total,
                sp_iva,
                "SDI-Math",
                &format!("{body_tag}payable total - split_payment_iva"),
                errors,
            )
            && let Some(pay_sum) = checked_sum_dec(
                body.payment_amounts.iter().copied(),
                "SDI-Math",
                &format!("{body_tag}sum(ImportoPagamento)"),
                errors,
            )
        {
            let expected_payable = round_tax(raw_payable, 2);
            if round_tax(pay_sum, 2) != expected_payable {
                errors.push(format!(
                    "[SDI-Math] {body_tag}sum(ImportoPagamento) ({pay_sum}) != expected payable total ({expected_payable})"
                ));
            }
        }
    }

    Ok(())
}
