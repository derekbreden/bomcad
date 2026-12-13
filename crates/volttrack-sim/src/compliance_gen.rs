use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use bomcad_compliance::xml_util::{schemas_dir, validate_xsd};
use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest,
    CfdiPaymentSupplementRequest, DeEuCompliancePack, DeSellerPaymentConfig, EuEInvoiceProfile,
    ExemptionCertificate, ExemptionKind, FacturXProfile, FecExportRequest, FecJournalMetadata,
    FatturaPaFormat, FrFacturXPack, FrSellerConfig, GobdAccountRow, GobdExportRequest,
    GobdPartnerRow, GobdStockMovementRow, ItFatturaPaPack, ItSellerConfig, MockPacTransport,
    MxCfdiPack, NexusConfig, NexusType, Pagos20PaymentEntry, Pagos20RelatedDocTax,
    Pagos20RelatedDocument, StateNexus, UsSalesTaxPack, compute_fr_vat_id_from_siren,
    verify_csd_signature,
};
use bomcad_compliance_global::{
    BrNfePack, InGstPack, MockNicIrpTransport, MockSefazTransport, compute_cnpj_with_check_digits,
    make_valid_gstin, verify_nfe_signature,
};
use bomcad_erp_core::{
    CompanyCode, CompliancePack, Currency, EInvoiceTransport, EventFilter, EventStore,
    FiscalPeriod, InvoiceKind, JournalEntry, JournalLine, PartId, PartyTaxInfo, TaxInvoice,
    TaxInvoiceLine, Unit, accounts,
};
use bomcad_ledger::StockEventPayload;
use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;

use crate::types::ComplianceRecord;

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid compliance date")
}

/// Party tax info builders for VoltTrack Motion Systems' three core legal entities
/// plus regional EU/LATAM/APAC statutory trade subsidiaries.
pub fn us_seller_tax_info() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "VoltTrack Motion Systems Inc.".into(),
        tax_id: "47-4829104".into(),
        country_iso2: "US".into(),
        postal_code: "68102".into(),
        state: "NE".into(),
        city: "Omaha".into(),
        street: "1450 Industrial Parkway".into(),
        tax_regime: None,
        email: Some("billing-us@volttrack-motion.example".into()),
        electronic_address: Some("billing-us@volttrack-motion.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

pub fn de_seller_tax_info() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "VoltTrack Motion Systems GmbH".into(),
        tax_id: "DE812345678".into(),
        country_iso2: "DE".into(),
        postal_code: "79576".into(),
        state: "BW".into(),
        city: "Weil am Rhein".into(),
        street: "Rheinstrasse 88".into(),
        tax_regime: None,
        email: Some("rechnung@volttrack-motion.example".into()),
        electronic_address: Some("rechnung@volttrack-motion.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

pub fn mx_seller_tax_info() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "VOLTTRACK MOTION SYSTEMS DE MEXICO SA DE CV".into(),
        tax_id: "VTM200101AB1".into(),
        country_iso2: "MX".into(),
        postal_code: "64000".into(),
        state: "NL".into(),
        city: "Monterrey".into(),
        street: "Av. Parque Industrial Apodaca 410".into(),
        tax_regime: Some("601".into()),
        email: Some("facturacion@volttrack-motion.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

pub fn fr_seller_tax_info() -> PartyTaxInfo {
    // Valid Luhn SIREN 732829320 -> FR key = (12 + 3 * (732829320 % 97)) % 97 = 44 -> FR44732829320
    let vat = compute_fr_vat_id_from_siren("732829320").expect("valid FR SIREN");
    PartyTaxInfo {
        legal_name: "VoltTrack Motion France SAS".into(),
        tax_id: vat,
        country_iso2: "FR".into(),
        postal_code: "75008".into(),
        state: "IDF".into(),
        city: "Paris".into(),
        street: "25 Rue du Faubourg Saint-Honore".into(),
        tax_regime: None,
        email: Some("facturation-fr@volttrack-motion.example".into()),
        electronic_address: Some("facturation-fr@volttrack-motion.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

pub fn fr_seller_config() -> FrSellerConfig {
    FrSellerConfig {
        siret: Some("73282932000074".into()),
        iban: "FR7630006000011234567890189".into(),
        bic: "AGRIFRPPXXX".into(),
        account_name: "VoltTrack Motion France SAS".into(),
        contact_name: "Camille Laurent (Facturation)".into(),
        contact_phone: "+33 1 42 68 50 10".into(),
        contact_email: "facturation-fr@volttrack-motion.example".into(),
        profile: FacturXProfile::En16931,
    }
}

pub fn it_seller_tax_info() -> PartyTaxInfo {
    // Valid Italian Partita IVA: 12345670157 (Milan office 015, check digit 7)
    PartyTaxInfo {
        legal_name: "VoltTrack Motion Italia S.r.l.".into(),
        tax_id: "IT12345670157".into(),
        country_iso2: "IT".into(),
        postal_code: "20121".into(),
        state: "MI".into(),
        city: "Milano".into(),
        street: "Via Monte Napoleone 12".into(),
        tax_regime: Some("RF01".into()),
        email: Some("fatturazione-it@volttrack-motion.example".into()),
        electronic_address: Some("SUBM70N".into()),
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

/// Builds the configured US multi-state sales tax pack (physical nexus in NE/MI, economic in TX/CA/IL/NY)
/// with the Nebraska manufacturing exemption certificate registered.
pub fn build_us_tax_pack() -> Result<UsSalesTaxPack> {
    let mut nexus = NexusConfig::new();
    for (st, reg, kind) in [
        ("NE", "NE-01-4829104", NexusType::Physical),
        ("MI", "MI-38-4829104", NexusType::Physical),
        ("TX", "TX-32084829104", NexusType::Economic),
        ("CA", "CA-SR-102-482910", NexusType::Economic),
        ("IL", "IL-4455-4829", NexusType::Economic),
        ("NY", "NY-TF-9904829", NexusType::Economic),
    ] {
        nexus
            .add_nexus(StateNexus {
                state: st.into(),
                nexus_type: kind,
                registration_id: reg.into(),
                effective_from: d(2024, 1, 1),
                effective_until: None,
            })
            .context("register US state nexus")?;
    }

    let mut pack = UsSalesTaxPack::with_default_rates(nexus);
    pack.register_exemption(ExemptionCertificate {
        certificate_id: "NE-MFG-2026-VT01".into(),
        buyer_tax_id: "47-9102834".into(),
        kind: ExemptionKind::IndustrialManufacturing,
        states: vec!["NE".into()],
        valid_from: d(2026, 1, 1),
        valid_until: d(2027, 12, 31),
        description: "Nebraska Form 13 Industrial Crane Manufacturing Equipment Exemption".into(),
    })
    .context("register NE Form 13 manufacturing exemption")?;
    Ok(pack)
}

/// Builds the German / EU compliance pack configured for VoltTrack Motion Systems GmbH (Weil am Rhein).
pub fn build_de_eu_pack() -> DeEuCompliancePack {
    DeEuCompliancePack::new(DeSellerPaymentConfig {
        iban: "DE89370400440532013000".into(),
        bic: "COBADEFFXXX".into(),
        account_name: "VoltTrack Motion Systems GmbH".into(),
        contact_name: "Klara Weber (Controlling)".into(),
        contact_phone: "+49 7621 555010".into(),
        contact_email: "rechnung@volttrack-motion.example".into(),
        default_profile: None,
    })
}

/// Inputs collected from real fiscal-year invoices for statutory artifact generation & validation.
pub struct FiscalYearComplianceInput {
    pub us_invoices: Vec<TaxInvoice>,
    pub de_domestic_invoice: TaxInvoice,
    pub de_eu_fr_invoice: TaxInvoice,
    pub de_export_us_invoice: TaxInvoice,
    pub mx_domestic_invoice: TaxInvoice,
    pub mx_export_us_invoice: TaxInvoice,
    pub fiscal_year: i32,
}

/// Output bundle returned by [`generate_and_validate_compliance_bundle`], exposing both the
/// 17 validated statutory [`ComplianceRecord`]s and the validated FR Factur-X EN 16931 invoice
/// + XML payload ready for PDF/A-3b hybrid embedding.
pub struct ComplianceBundleOutput {
    pub records: Vec<ComplianceRecord>,
    pub fr_facturx_invoice: TaxInvoice,
    pub fr_facturx_xml: Vec<u8>,
    pub fr_seller_config: FrSellerConfig,
}

/// Generates, signs, PAC/SEFAZ/IRP-stamps, validates offline via REAL `xmllint`/`jsonschema`/OpenSSL,
/// and saves ALL 17 statutory compliance artifacts across 7 jurisdictions (`US`, `DE`, `MX`, `FR`, `IT`,
/// `BR`, `IN`) under `<out_dir>/compliance/`.
pub fn generate_and_validate_compliance_artifacts(
    out_dir: &Path,
    store: &dyn EventStore,
    input: &FiscalYearComplianceInput,
) -> Result<Vec<ComplianceRecord>> {
    Ok(generate_and_validate_compliance_bundle(out_dir, store, input)?.records)
}

/// Generates and validates all 17 statutory compliance artifacts and returns the bundle including
/// the schema-validated Factur-X EN 16931 XML for hybrid PDF/A-3b creation.
pub fn generate_and_validate_compliance_bundle(
    out_dir: &Path,
    store: &dyn EventStore,
    input: &FiscalYearComplianceInput,
) -> Result<ComplianceBundleOutput> {
    let comp_dir = out_dir.join("compliance");
    fs::create_dir_all(&comp_dir).with_context(|| format!("create {}", comp_dir.display()))?;

    let us_pack = build_us_tax_pack()?;
    let de_pack = build_de_eu_pack();
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let fr_cfg = fr_seller_config();
    let fr_pack = FrFacturXPack::new(fr_cfg.clone());
    let it_pack = ItFatturaPaPack::new(ItSellerConfig {
        regime_fiscale: "RF01".into(),
        rea_ufficio: Some("MI".into()),
        rea_numero: Some("2104590".into()),
        iban: "IT60X0542811101000000123456".into(),
        bic: "BCITITMMXXX".into(),
        istituto_finanziario: "Intesa Sanpaolo S.p.A.".into(),
        telefono: "0212345678".into(),
        email: "fatturazione-it@volttrack-motion.example".into(),
        transmission_format: Some(FatturaPaFormat::Fpr12),
    });
    let br_pack = BrNfePack::new();
    let sefaz = MockSefazTransport::new();
    let in_pack = InGstPack::new();
    let nic_irp = MockNicIrpTransport::new();

    let mut records = Vec::new();

    // =========================================================================
    // 1. US Sales Tax Artifacts + Multi-State Return (4 records)
    // =========================================================================
    for (idx, inv) in input.us_invoices.iter().enumerate() {
        let artifact = us_pack
            .generate_einvoice(inv)
            .with_context(|| format!("generate US sales tax artifact for {}", inv.invoice_id))?;
        let report = us_pack
            .validate_artifact(&artifact)
            .with_context(|| format!("validate US artifact for {}", inv.invoice_id))?;
        ensure!(
            report.valid,
            "US artifact {} failed validation: {:?}",
            inv.invoice_id,
            report.errors
        );

        let filename = format!("us-invoice-{:02}-{}.json", idx + 1, inv.invoice_id.to_lowercase());
        fs::write(comp_dir.join(&filename), &artifact.content)
            .with_context(|| format!("write {filename}"))?;

        records.push(ComplianceRecord {
            id: format!("COMP-US-{:02}", idx + 1),
            jurisdiction: "US".into(),
            format: format!("{:?}", artifact.format),
            filename: format!("compliance/{filename}"),
            invoice_id: inv.invoice_id.clone(),
            company: "US01".into(),
            fiscal_uuid: artifact.fiscal_uuid.clone(),
            valid: report.valid,
            validator: report.validator,
            errors: report.errors,
            warnings: report.warnings,
            summary: format!(
                "US Sales Tax invoice {} (subtotal {} USD, tax {} USD, total {} USD)",
                inv.invoice_id, inv.subtotal, inv.tax_total, inv.grand_total
            ),
        });
    }

    let us_return = us_pack
        .build_filing_return(
            CompanyCode::from("US01"),
            format!("FY{}", input.fiscal_year),
            &input.us_invoices,
        )
        .context("build US multi-state sales tax filing return")?;
    let us_return_json =
        serde_json::to_string_pretty(&us_return).context("serialize US sales tax return")?;
    fs::write(comp_dir.join("us-sales-tax-return.json"), &us_return_json)
        .context("write us-sales-tax-return.json")?;
    records.push(ComplianceRecord {
        id: "COMP-US-RETURN".into(),
        jurisdiction: "US".into(),
        format: "UsSalesTaxReturnJson".into(),
        filename: "compliance/us-sales-tax-return.json".into(),
        invoice_id: format!("US-RETURN-FY{}", input.fiscal_year),
        company: "US01".into(),
        fiscal_uuid: None,
        valid: true,
        validator: "bomcad-compliance::UsSalesTaxPack::build_filing_return".into(),
        errors: Vec::new(),
        warnings: Vec::new(),
        summary: format!(
            "FY{} US Multi-State Return: gross={} taxable={} exempt={} tax_due={} USD",
            input.fiscal_year,
            us_return.total_gross_sales,
            us_return.total_taxable_sales,
            us_return.total_exempt_sales,
            us_return.total_tax_due
        ),
    });

    // =========================================================================
    // 2. DE Domestic XRechnung 3.0 UBL 2.1 (19% USt + 7% reduced)
    // =========================================================================
    let de_dom_art = de_pack
        .generate_einvoice_with_profile(&input.de_domestic_invoice, EuEInvoiceProfile::XRechnung30)
        .context("generate DE domestic XRechnung 3.0")?;
    let de_dom_rep = de_pack
        .validate_artifact(&de_dom_art)
        .context("validate DE domestic XRechnung 3.0 via xmllint")?;
    ensure!(
        de_dom_rep.valid,
        "DE domestic XRechnung 3.0 failed xmllint/Schematron: {:?}",
        de_dom_rep.errors
    );
    let de_dom_name = "de-xrechnung-2026-001.xml";
    fs::write(comp_dir.join(de_dom_name), &de_dom_art.content)?;
    records.push(ComplianceRecord {
        id: "COMP-DE-XR-01".into(),
        jurisdiction: "DE".into(),
        format: format!("{:?}", de_dom_art.format),
        filename: format!("compliance/{de_dom_name}"),
        invoice_id: input.de_domestic_invoice.invoice_id.clone(),
        company: "DE01".into(),
        fiscal_uuid: de_dom_art.fiscal_uuid.clone(),
        valid: de_dom_rep.valid,
        validator: de_dom_rep.validator,
        errors: de_dom_rep.errors,
        warnings: de_dom_rep.warnings,
        summary: format!(
            "DE Domestic XRechnung 3.0 {} (19%/7% USt: net {} EUR, VAT {} EUR, gross {} EUR)",
            input.de_domestic_invoice.invoice_id,
            input.de_domestic_invoice.subtotal,
            input.de_domestic_invoice.tax_total,
            input.de_domestic_invoice.grand_total
        ),
    });

    // =========================================================================
    // 3. DE -> FR EU Intra-Community Reverse-Charge (AE, 0% VAT) Peppol BIS 3.0
    // =========================================================================
    let de_fr_art = de_pack
        .generate_einvoice_with_profile(&input.de_eu_fr_invoice, EuEInvoiceProfile::PeppolBis30)
        .context("generate DE->FR Peppol BIS 3.0")?;
    let de_fr_rep = de_pack
        .validate_artifact(&de_fr_art)
        .context("validate DE->FR Peppol BIS 3.0 via xmllint")?;
    ensure!(
        de_fr_rep.valid,
        "DE->FR Peppol BIS 3.0 failed xmllint/Schematron: {:?}",
        de_fr_rep.errors
    );
    let de_fr_name = "de-peppol-fr-2026-001.xml";
    fs::write(comp_dir.join(de_fr_name), &de_fr_art.content)?;
    records.push(ComplianceRecord {
        id: "COMP-DE-PEPPOL-FR".into(),
        jurisdiction: "DE-EU".into(),
        format: format!("{:?}", de_fr_art.format),
        filename: format!("compliance/{de_fr_name}"),
        invoice_id: input.de_eu_fr_invoice.invoice_id.clone(),
        company: "DE01".into(),
        fiscal_uuid: de_fr_art.fiscal_uuid.clone(),
        valid: de_fr_rep.valid,
        validator: de_fr_rep.validator,
        errors: de_fr_rep.errors,
        warnings: de_fr_rep.warnings,
        summary: format!(
            "DE->FR EU Reverse-Charge (AE) Peppol BIS 3.0 {} ({} EUR, 0% VAT)",
            input.de_eu_fr_invoice.invoice_id, input.de_eu_fr_invoice.grand_total
        ),
    });

    // =========================================================================
    // 4. DE -> US Export (Category G, 0% VAT) UBL 2.1
    // =========================================================================
    let de_exp_art = de_pack
        .generate_einvoice_with_profile(&input.de_export_us_invoice, EuEInvoiceProfile::XRechnung30)
        .context("generate DE->US export XRechnung 3.0")?;
    let de_exp_rep = de_pack
        .validate_artifact(&de_exp_art)
        .context("validate DE->US export UBL 2.1 via xmllint")?;
    ensure!(
        de_exp_rep.valid,
        "DE->US export XRechnung 3.0 failed validation: {:?}",
        de_exp_rep.errors
    );
    let de_exp_name = "de-xrechnung-export-us-2026-001.xml";
    fs::write(comp_dir.join(de_exp_name), &de_exp_art.content)?;
    records.push(ComplianceRecord {
        id: "COMP-DE-EXP-US".into(),
        jurisdiction: "DE-EXPORT".into(),
        format: format!("{:?}", de_exp_art.format),
        filename: format!("compliance/{de_exp_name}"),
        invoice_id: input.de_export_us_invoice.invoice_id.clone(),
        company: "DE01".into(),
        fiscal_uuid: de_exp_art.fiscal_uuid.clone(),
        valid: de_exp_rep.valid,
        validator: de_exp_rep.validator,
        errors: de_exp_rep.errors,
        warnings: de_exp_rep.warnings,
        summary: format!(
            "DE->US Intercompany Export (Cat G) {} ({} EUR, 0% VAT)",
            input.de_export_us_invoice.invoice_id, input.de_export_us_invoice.grand_total
        ),
    });

    // =========================================================================
    // 5. Mexico Domestic SAT CFDI 4.0 (16% IVA + Retenciones) + OpenSSL CSD + PAC Timbrado
    // =========================================================================
    let mx_dom_pre = mx_pack
        .generate_einvoice(&input.mx_domestic_invoice)
        .context("generate MX domestic CFDI 4.0 XML")?;
    verify_cfdi_csd(&mx_dom_pre, "MX domestic CFDI 4.0")?;
    let mx_dom_stamped = pac
        .submit(mx_dom_pre)
        .context("stamp MX domestic CFDI 4.0 via PAC")?;
    let mx_dom_xml = String::from_utf8(mx_dom_stamped.content.clone())?;
    ensure!(
        pac.verify_timbre_signature(&mx_dom_xml)?,
        "MX domestic CFDI 4.0 PAC timbre signature verification failed"
    );
    let mx_dom_rep = mx_pack
        .validate_artifact(&mx_dom_stamped)
        .context("validate stamped MX domestic CFDI 4.0 against SAT XSDs")?;
    ensure!(
        mx_dom_rep.valid,
        "MX domestic CFDI 4.0 failed SAT XSD/CSD/TFD validation: {:?}",
        mx_dom_rep.errors
    );
    let mx_dom_name = "mx-cfdi-domestic-2026-001.xml";
    fs::write(comp_dir.join(mx_dom_name), &mx_dom_stamped.content)?;
    let mx_dom_uuid = mx_dom_stamped
        .fiscal_uuid
        .clone()
        .context("MX domestic CFDI missing PAC fiscal UUID")?;
    records.push(ComplianceRecord {
        id: "COMP-MX-CFDI-DOM".into(),
        jurisdiction: "MX".into(),
        format: format!("{:?}", mx_dom_stamped.format),
        filename: format!("compliance/{mx_dom_name}"),
        invoice_id: input.mx_domestic_invoice.invoice_id.clone(),
        company: "MX01".into(),
        fiscal_uuid: Some(mx_dom_uuid.clone()),
        valid: mx_dom_rep.valid,
        validator: mx_dom_rep.validator,
        errors: mx_dom_rep.errors,
        warnings: mx_dom_rep.warnings,
        summary: format!(
            "MX Domestic CFDI 4.0 + TFD 1.1 {} (sub={} IVA={} ret={} total={} MXN, UUID={})",
            input.mx_domestic_invoice.invoice_id,
            input.mx_domestic_invoice.subtotal,
            input.mx_domestic_invoice.tax_total,
            input.mx_domestic_invoice.withholding_total,
            input.mx_domestic_invoice.grand_total,
            mx_dom_uuid
        ),
    });

    // =========================================================================
    // 6. Mexico -> US Export SAT CFDI 4.0 (Exportacion="02", 0% IVA) + OpenSSL CSD + PAC Timbrado
    // =========================================================================
    let mx_exp_pre = mx_pack
        .generate_einvoice(&input.mx_export_us_invoice)
        .context("generate MX->US export CFDI 4.0 XML")?;
    verify_cfdi_csd(&mx_exp_pre, "MX->US export CFDI 4.0")?;
    let mx_exp_stamped = pac
        .submit(mx_exp_pre)
        .context("stamp MX->US export CFDI 4.0 via PAC")?;
    let mx_exp_xml = String::from_utf8(mx_exp_stamped.content.clone())?;
    ensure!(
        pac.verify_timbre_signature(&mx_exp_xml)?,
        "MX->US export CFDI 4.0 PAC timbre signature verification failed"
    );
    let mx_exp_rep = mx_pack
        .validate_artifact(&mx_exp_stamped)
        .context("validate stamped MX->US export CFDI 4.0 against SAT XSDs")?;
    ensure!(
        mx_exp_rep.valid,
        "MX->US export CFDI 4.0 failed SAT XSD/CSD/TFD validation: {:?}",
        mx_exp_rep.errors
    );
    let mx_exp_name = "mx-cfdi-export-2026-001.xml";
    fs::write(comp_dir.join(mx_exp_name), &mx_exp_stamped.content)?;
    records.push(ComplianceRecord {
        id: "COMP-MX-CFDI-EXP".into(),
        jurisdiction: "MX-EXPORT".into(),
        format: format!("{:?}", mx_exp_stamped.format),
        filename: format!("compliance/{mx_exp_name}"),
        invoice_id: input.mx_export_us_invoice.invoice_id.clone(),
        company: "MX01".into(),
        fiscal_uuid: mx_exp_stamped.fiscal_uuid.clone(),
        valid: mx_exp_rep.valid,
        validator: mx_exp_rep.validator,
        errors: mx_exp_rep.errors,
        warnings: mx_exp_rep.warnings,
        summary: format!(
            "MX->US Export CFDI 4.0 (Exportacion=02, 0% IVA) {} ({} USD, UUID={})",
            input.mx_export_us_invoice.invoice_id,
            input.mx_export_us_invoice.grand_total,
            mx_exp_stamped.fiscal_uuid.as_deref().unwrap_or("none")
        ),
    });

    // =========================================================================
    // 7. German GoBD / GDPdU Full Fiscal-Year Audit Export from LIVE DE01 server.sqlite events
    // =========================================================================
    let gobd_record = generate_de_gobd_package(&comp_dir, &de_pack, store, input.fiscal_year)?;
    records.push(gobd_record);

    // =========================================================================
    // 8. MX CFDI 4.0 Complemento de Pago 2.0 (PPD) + OpenSSL CSD + PAC Timbrado + Pagos20.xsd
    // =========================================================================
    let pagos_req = CfdiPaymentSupplementRequest {
        receipt_id: "MX-PAGOS20-2026-001".into(),
        series: "P".into(),
        folio: "2001".into(),
        issue_datetime: d(input.fiscal_year, 6, 5)
            .and_time(NaiveTime::from_hms_opt(11, 15, 0).unwrap())
            .and_utc(),
        seller: mx_seller_tax_info(),
        buyer: input.mx_domestic_invoice.buyer.clone(),
        payments: vec![Pagos20PaymentEntry {
            fecha_pago: d(input.fiscal_year, 6, 5)
                .and_time(NaiveTime::from_hms_opt(10, 45, 0).unwrap())
                .and_utc(),
            forma_de_pago_p: "03".into(), // SPEI transferencia electronica
            moneda_p: Currency::MXN,
            tipo_cambio_p: None,
            monto: dec("58000.00"),
            num_operacion: Some("SPEI-20260605-88421".into()),
            rfc_emisor_cta_ord: None,
            nom_banco_ord_ext: None,
            cta_ordenante: None,
            rfc_emisor_cta_ben: None,
            cta_beneficiario: None,
            doctos_relacionados: vec![Pagos20RelatedDocument {
                id_documento: mx_dom_uuid.clone(),
                serie: Some(input.mx_domestic_invoice.series.clone()),
                folio: Some(input.mx_domestic_invoice.folio.clone()),
                moneda_dr: Currency::MXN,
                equivalencia_dr: None,
                num_parcialidad: 1,
                imp_saldo_ant: dec("116000.00"),
                imp_pagado: dec("58000.00"),
                objeto_imp_dr: "02".into(),
                taxes: vec![Pagos20RelatedDocTax {
                    impuesto: "002".into(), // IVA
                    tipo_factor: "Tasa".into(),
                    tasa_o_cuota: dec("0.16"),
                    is_withholding: false,
                    base_override: None,
                    importe_override: None,
                }],
            }],
        }],
    };
    let mx_pagos_pre = mx_pack
        .generate_pagos20_cfdi(&pagos_req)
        .context("generate MX CFDI 4.0 Complemento de Pago 2.0 XML")?;
    verify_cfdi_csd(&mx_pagos_pre, "MX CFDI 4.0 Pagos 2.0")?;
    let mx_pagos_stamped = pac
        .submit(mx_pagos_pre)
        .context("stamp MX CFDI 4.0 Pagos 2.0 via PAC")?;
    let mx_pagos_xml = String::from_utf8(mx_pagos_stamped.content.clone())?;
    ensure!(
        pac.verify_timbre_signature(&mx_pagos_xml)?,
        "MX Pagos 2.0 PAC timbre signature verification failed"
    );
    let mx_pagos_rep = mx_pack
        .validate_artifact(&mx_pagos_stamped)
        .context("validate stamped MX Pagos 2.0 against cfdv40.xsd + Pagos20.xsd + TFD 1.1")?;
    ensure!(
        mx_pagos_rep.valid,
        "MX Pagos 2.0 failed SAT XSD/CSD/TFD validation: {:?}",
        mx_pagos_rep.errors
    );
    let mx_pagos_name = "mx-pagos20-2026-001.xml";
    fs::write(comp_dir.join(mx_pagos_name), &mx_pagos_stamped.content)?;
    records.push(ComplianceRecord {
        id: "COMP-MX-PAGOS20".into(),
        jurisdiction: "MX".into(),
        format: mx_pagos_stamped.format.clone(),
        filename: format!("compliance/{mx_pagos_name}"),
        invoice_id: pagos_req.receipt_id.clone(),
        company: "MX01".into(),
        fiscal_uuid: mx_pagos_stamped.fiscal_uuid.clone(),
        valid: mx_pagos_rep.valid,
        validator: mx_pagos_rep.validator,
        errors: mx_pagos_rep.errors,
        warnings: mx_pagos_rep.warnings,
        summary: format!(
            "MX CFDI 4.0 Complemento de Pago 2.0 (PPD Parcialidad 1: 58,000.00 MXN -> UUID {}, TFD={})",
            mx_dom_uuid,
            mx_pagos_stamped.fiscal_uuid.as_deref().unwrap_or("none")
        ),
    });

    // =========================================================================
    // 9. MX CFDI Cancellation Acuse (Motivo 01 w/ FolioSustitucion + OpenSSL XMLDSig + W3C XSD)
    // =========================================================================
    let superseded_uuid = "11111111-2222-4333-8444-555555555555".to_string();
    let cancel_req = CfdiCancellationRequest {
        rfc_emisor: mx_seller_tax_info().tax_id,
        fecha: d(input.fiscal_year, 5, 21)
            .and_time(NaiveTime::from_hms_opt(9, 0, 0).unwrap())
            .and_utc(),
        folios: vec![CfdiCancellationFolio {
            uuid: superseded_uuid.clone(),
            motivo: CfdiCancellationMotivo::ErrorsWithRelation,
            folio_sustitucion: Some(mx_dom_uuid.clone()),
        }],
    };
    let cancel_req_art = mx_pack
        .generate_cancellation(&cancel_req)
        .context("generate signed MX CFDI CancelaCFD XML")?;
    let cancel_req_rep = mx_pack
        .validate_artifact(&cancel_req_art)
        .context("validate MX CFDI CancelaCFD XML against W3C XMLDSig XSD + OpenSSL")?;
    ensure!(
        cancel_req_rep.valid,
        "MX CancelaCFD request failed validation: {:?}",
        cancel_req_rep.errors
    );
    let acuse = pac
        .cancel_cfdi(&cancel_req_art)
        .context("submit MX CFDI cancellation to PAC for AcuseCancelacion")?;
    ensure!(
        acuse.folios.len() == 1 && acuse.folios[0].estatus_uuid == "201",
        "expected SAT AcuseCancelacion EstatusUUID=201, got {:?}",
        acuse.folios
    );
    ensure!(
        pac.verify_acuse_signature(&acuse)?,
        "MX CFDI AcuseCancelacion XMLDSig OpenSSL verification failed"
    );
    // Independently validate the PAC <ds:Signature> block inside <Acuse> against official W3C XMLDSig XSD!
    validate_embedded_xmldsig_xsd(&acuse.xml, "MX CFDI Cancellation Acuse")?;
    let mx_cancel_name = "mx-cancel-2026-001.xml";
    fs::write(comp_dir.join(mx_cancel_name), acuse.xml.as_bytes())?;
    records.push(ComplianceRecord {
        id: "COMP-MX-CANCEL".into(),
        jurisdiction: "MX".into(),
        format: "mx-cfdi-cancelacion-acuse-xml".into(),
        filename: format!("compliance/{mx_cancel_name}"),
        invoice_id: format!("MX-CANCEL-{}-001", input.fiscal_year),
        company: "MX01".into(),
        fiscal_uuid: Some(superseded_uuid.clone()),
        valid: true,
        validator: "xmllint-xsd:xmldsig-core-schema.xsd+sat-acuse-cancelacion+openssl-rsa-sha256"
            .into(),
        errors: Vec::new(),
        warnings: Vec::new(),
        summary: format!(
            "MX SAT AcuseCancelacion (EstatusUUID=201, Motivo=01, cancelled {} -> replaced by {})",
            superseded_uuid, mx_dom_uuid
        ),
    });

    // =========================================================================
    // 10. FR Factur-X EN 16931 CII XML (UN/CEFACT D16B + FNFE-MPE Factur-X XSD)
    // =========================================================================
    let fr_buyer_vat = compute_fr_vat_id_from_siren("552100554")
        .context("compute valid FR buyer TVA from SIREN")?;
    let mut fr_invoice = TaxInvoice {
        invoice_id: format!("FR-FX-{}-0001", input.fiscal_year),
        company: CompanyCode::from("FR01"),
        series: "FX".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(input.fiscal_year, 7, 15)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(input.fiscal_year, 8, 14),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: fr_seller_tax_info(),
        buyer: PartyTaxInfo {
            legal_name: "Lyon Port Systems SAS".into(),
            tax_id: fr_buyer_vat,
            country_iso2: "FR".into(),
            postal_code: "69002".into(),
            state: "ARA".into(),
            city: "Lyon".into(),
            street: "14 Rue de la Republique".into(),
            tax_regime: None,
            email: Some("comptabilite@lyon-port.example".into()),
            electronic_address: Some("comptabilite@lyon-port.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Virement SEPA 30 jours net".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("BC-LYON-2026-0742".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("VT-MCR-600-ATEX"),
                description: "Enrouleur de cable motorise ATEX Zone 1 - tambour 600mm".into(),
                quantity: dec("2"),
                unit: Unit::Ea,
                unit_price: dec("6400.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85030099".into()),
                tax_category: "S".into(),
                tax_rate: dec("0.20"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("VT-CR-4P-400A"),
                description: "Rail conducteur cuivre 4 poles 400A sous gaine isolee".into(),
                quantity: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("650.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85369095".into()),
                tax_category: "S".into(),
                tax_rate: dec("0.20"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("BC-LYON-2026-0742".into()),
        reference_so: Some("SO-FR-2026-0001".into()),
        wbs_id: None,
        partner_company: None,
    };
    fr_pack
        .calculate_tax(&mut fr_invoice)
        .context("calculate FR TVA for Factur-X invoice")?;
    let fr_art = fr_pack
        .generate_einvoice_with_profile(&fr_invoice, FacturXProfile::En16931)
        .context("generate FR Factur-X EN 16931 CII XML")?;
    let fr_rep = fr_pack
        .validate_artifact(&fr_art)
        .context("validate FR Factur-X CII XML via xmllint")?;
    ensure!(
        fr_rep.valid,
        "FR Factur-X EN 16931 CII XML failed xmllint validation: {:?}",
        fr_rep.errors
    );
    let fr_fx_name = "fr-facturx-2026-001.xml";
    fs::write(comp_dir.join(fr_fx_name), &fr_art.content)?;
    records.push(ComplianceRecord {
        id: "COMP-FR-FACTURX".into(),
        jurisdiction: "FR".into(),
        format: fr_art.format.clone(),
        filename: format!("compliance/{fr_fx_name}"),
        invoice_id: fr_invoice.invoice_id.clone(),
        company: "FR01".into(),
        fiscal_uuid: fr_art.fiscal_uuid.clone(),
        valid: fr_rep.valid,
        validator: fr_rep.validator,
        errors: fr_rep.errors,
        warnings: fr_rep.warnings,
        summary: format!(
            "FR Factur-X EN 16931 CII {} (20% TVA: HT {} EUR, TVA {} EUR, TTC {} EUR)",
            fr_invoice.invoice_id, fr_invoice.subtotal, fr_invoice.tax_total, fr_invoice.grand_total
        ),
    });

    // =========================================================================
    // 11. FR 18-Column DGFiP FEC (Fichier des Ecritures Comptables - Art. A.47 A-1 du LPF)
    // =========================================================================
    let fr_fec_record = generate_fr_fec_package(&comp_dir, &fr_pack, &fr_invoice, input.fiscal_year)?;
    records.push(fr_fec_record);

    // =========================================================================
    // 12. IT FatturaPA v1.2.2 XML (Agenzia delle Entrate SDI FPR12)
    // =========================================================================
    let mut it_invoice = TaxInvoice {
        invoice_id: format!("IT-FPA-{}-0001", input.fiscal_year),
        company: CompanyCode::from("IT01"),
        series: "IT".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(input.fiscal_year, 8, 12)
            .and_time(NaiveTime::from_hms_opt(11, 30, 0).unwrap())
            .and_utc(),
        due_date: d(input.fiscal_year, 9, 11),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller_tax_info(),
        buyer: PartyTaxInfo {
            legal_name: "Automazione Portuale Genova S.p.A.".into(),
            tax_id: "IT09876540155".into(),
            country_iso2: "IT".into(),
            postal_code: "16121".into(),
            state: "GE".into(),
            city: "Genova".into(),
            street: "Via XX Settembre 44".into(),
            tax_regime: None,
            email: Some("fatture@automazione-ge.pec.it".into()),
            electronic_address: Some("SUBM70N".into()),
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Bonifico bancario 30 gg DFFM".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: Some("ORD-GE-2026-410".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("VT-SLIPRING-8P"),
                description: "Collettore rotante ATEX 8 poli 400A per gru portuali".into(),
                quantity: dec("5"),
                unit: Unit::Ea,
                unit_price: dec("920.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85030099".into()),
                tax_category: "S".into(),
                tax_rate: dec("0.22"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("VT-CR-4P-400A"),
                description: "Blindo-sbarra conduttrice rame 4 poli 400A".into(),
                quantity: dec("10"),
                unit: Unit::Ea,
                unit_price: dec("610.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85369095".into()),
                tax_category: "S".into(),
                tax_rate: dec("0.22"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("ORD-GE-2026-410".into()),
        reference_so: Some("SO-IT-2026-0001".into()),
        wbs_id: None,
        partner_company: None,
    };
    it_pack
        .calculate_tax(&mut it_invoice)
        .context("calculate IT 22% IVA for FatturaPA")?;
    let it_art = it_pack
        .generate_einvoice_with_format(&it_invoice, FatturaPaFormat::Fpr12)
        .context("generate IT FatturaPA v1.2.2 FPR12 XML")?;
    let it_rep = it_pack
        .validate_artifact(&it_art)
        .context("validate IT FatturaPA v1.2.2 XML via xmllint")?;
    ensure!(
        it_rep.valid,
        "IT FatturaPA v1.2.2 failed SDI XSD/semantic validation: {:?}",
        it_rep.errors
    );
    let it_name = "it-fatturapa-2026-001.xml";
    fs::write(comp_dir.join(it_name), &it_art.content)?;
    records.push(ComplianceRecord {
        id: "COMP-IT-FATTURAPA".into(),
        jurisdiction: "IT".into(),
        format: it_art.format.clone(),
        filename: format!("compliance/{it_name}"),
        invoice_id: it_invoice.invoice_id.clone(),
        company: "IT01".into(),
        fiscal_uuid: it_art.fiscal_uuid.clone(),
        valid: it_rep.valid,
        validator: it_rep.validator,
        errors: it_rep.errors,
        warnings: it_rep.warnings,
        summary: format!(
            "IT FatturaPA v1.2.2 FPR12 {} (22% IVA: imponibile {} EUR, IVA {} EUR, totale {} EUR)",
            it_invoice.invoice_id, it_invoice.subtotal, it_invoice.tax_total, it_invoice.grand_total
        ),
    });

    // =========================================================================
    // 13. BR SEFAZ NF-e 4.00 XML (XMLDSig A1 + Chave de Acesso mod-11 + SEFAZ <nfeProc> XSD)
    // =========================================================================
    let brl = Currency::new("BRL").context("BRL currency")?;
    let br_seller_cnpj = compute_cnpj_with_check_digits("112223330001")
        .context("compute valid BR seller CNPJ")?;
    let br_buyer_cnpj = compute_cnpj_with_check_digits("223334440001")
        .context("compute valid BR buyer CNPJ")?;
    let mut br_invoice = TaxInvoice {
        invoice_id: format!("BR-NFE-{}-0001", input.fiscal_year),
        company: CompanyCode::from("BR01"),
        series: "1".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(input.fiscal_year, 9, 10)
            .and_time(NaiveTime::from_hms_opt(14, 20, 0).unwrap())
            .and_utc(),
        due_date: d(input.fiscal_year, 10, 10),
        currency: brl,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VOLTTRACK MOTION SYSTEMS DO BRASIL LTDA".into(),
            tax_id: br_seller_cnpj,
            country_iso2: "BR".into(),
            postal_code: "01310-100".into(),
            state: "SP".into(),
            city: "Sao Paulo".into(),
            street: "Avenida Paulista, 1578".into(),
            tax_regime: Some("3".into()),
            email: Some("fiscal-br@volttrack-motion.example".into()),
            electronic_address: Some("110042490114".into()),
            electronic_scheme: Some("IE".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "SANTOS TERMINAIS PORTUARIOS SA".into(),
            tax_id: br_buyer_cnpj,
            country_iso2: "BR".into(),
            postal_code: "13010-111".into(),
            state: "SP".into(),
            city: "Campinas".into(),
            street: "Rua Barao de Jaguara, 901".into(),
            tax_regime: Some("3".into()),
            email: Some("nfe@santosportos.example".into()),
            electronic_address: Some("244123456118".into()),
            electronic_scheme: Some("IE".into()),
            exemption_certificate: None,
        },
        payment_terms: "30 dias boleto bancario".into(),
        payment_method: "BOLETO".into(),
        payment_form: "15".into(),
        buyer_reference: Some("PO-BR-SANTOS-2026-01".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("VT-MCR-600-ATEX"),
                description: "Enrolador de Cabo Motorizado ATEX 600mm".into(),
                quantity: dec("2"),
                unit: Unit::Ea,
                unit_price: dec("32000.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85030090".into()),
                tax_category: String::new(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("VT-CABLE-400V"),
                description: "Cabo Flexivel 400V Blindado para Enrolador".into(),
                quantity: dec("120"),
                unit: Unit::M,
                unit_price: dec("110.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85444200".into()),
                tax_category: String::new(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-BR-SANTOS-2026-01".into()),
        reference_so: Some("SO-BR-2026-0001".into()),
        wbs_id: None,
        partner_company: None,
    };
    br_pack
        .calculate_tax(&mut br_invoice)
        .context("calculate BR ICMS/IPI/PIS/COFINS")?;
    let br_pre = br_pack
        .generate_einvoice(&br_invoice)
        .context("generate signed BR SEFAZ NF-e 4.00 XML")?;
    let br_pre_xml = String::from_utf8(br_pre.content.clone())?;
    ensure!(
        verify_nfe_signature(&br_pre_xml)?,
        "BR NF-e 4.00 OpenSSL XMLDSig signature verification failed"
    );
    let br_proc = sefaz
        .submit(br_pre)
        .context("authorize BR NF-e 4.00 via SEFAZ transport (<nfeProc>)")?;
    let br_rep = br_pack
        .validate_artifact(&br_proc)
        .context("validate authorized BR <nfeProc> against procNFe_v4.00.xsd")?;
    ensure!(
        br_rep.valid,
        "BR SEFAZ NF-e 4.00 failed procNFe_v4.00.xsd validation: {:?}",
        br_rep.errors
    );
    let br_name = "br-nfe-2026-001.xml";
    fs::write(comp_dir.join(br_name), &br_proc.content)?;
    records.push(ComplianceRecord {
        id: "COMP-BR-NFE".into(),
        jurisdiction: "BR".into(),
        format: br_proc.format.clone(),
        filename: format!("compliance/{br_name}"),
        invoice_id: br_invoice.invoice_id.clone(),
        company: "BR01".into(),
        fiscal_uuid: br_proc.fiscal_uuid.clone(),
        valid: br_rep.valid,
        validator: br_rep.validator,
        errors: br_rep.errors,
        warnings: br_rep.warnings,
        summary: format!(
            "BR SEFAZ NF-e 4.00 <nfeProc> cStat=100 {} (vProd={} BRL, Chave={})",
            br_invoice.invoice_id,
            br_invoice.subtotal,
            br_proc.fiscal_uuid.as_deref().unwrap_or("none")
        ),
    });

    // =========================================================================
    // 14. IN NIC GST e-Invoice v1.1 JSON (JSON Schema + SHA-256 IRN + OpenSSL RS256 JWT)
    // =========================================================================
    let inr = Currency::new("INR").context("INR currency")?;
    let in_seller_gstin = make_valid_gstin("29AABCV4829A1Z")
        .context("compute valid KA seller GSTIN")?;
    let in_buyer_gstin = make_valid_gstin("27AADCM9012B1Z")
        .context("compute valid MH buyer GSTIN")?;
    let mut in_invoice = TaxInvoice {
        invoice_id: format!("IN-GST-{}-0001", input.fiscal_year),
        company: CompanyCode::from("IN01"),
        series: "VTIN".into(),
        folio: "2601".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(input.fiscal_year, 10, 14)
            .and_time(NaiveTime::from_hms_opt(9, 45, 0).unwrap())
            .and_utc(),
        due_date: d(input.fiscal_year, 11, 13),
        currency: inr,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Motion India Private Limited".into(),
            tax_id: in_seller_gstin,
            country_iso2: "IN".into(),
            postal_code: "560001".into(),
            state: "KA".into(),
            city: "Bengaluru".into(),
            street: "42 Peenya Industrial Area Phase II".into(),
            tax_regime: None,
            email: Some("gst-in@volttrack-motion.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Nhava Sheva Crane Drives Limited".into(),
            tax_id: in_buyer_gstin,
            country_iso2: "IN".into(),
            postal_code: "400001".into(),
            state: "MH".into(),
            city: "Mumbai".into(),
            street: "18 Nariman Point Commercial Tower".into(),
            tax_regime: None,
            email: Some("accounts@nhavashevacranes.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30 days RTGS/NEFT".into(),
        payment_method: "RTGS".into(),
        payment_form: "RTGS".into(),
        buyer_reference: Some("PO-IN-JNPT-2026-88".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("VT-MCR-600-ATEX"),
                description: "ATEX Zone 1 Motorized Cable Reel 600mm".into(),
                quantity: dec("2"),
                unit: Unit::Ea,
                unit_price: dec("520000.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85030090".into()),
                tax_category: String::new(),
                tax_rate: dec("0.18"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("VT-SLIPRING-8P"),
                description: "8-Pole 400A ATEX Rotary Slip Ring Assembly".into(),
                quantity: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("78000.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("85044090".into()),
                tax_category: String::new(),
                tax_rate: dec("0.18"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-IN-JNPT-2026-88".into()),
        reference_so: Some("SO-IN-2026-0001".into()),
        wbs_id: None,
        partner_company: None,
    };
    in_pack
        .calculate_tax(&mut in_invoice)
        .context("calculate IN 18% IGST (KA -> MH)")?;
    let in_pre = in_pack
        .generate_einvoice(&in_invoice)
        .context("generate IN NIC GST e-Invoice v1.1 JSON")?;
    let in_signed = nic_irp
        .submit(in_pre)
        .context("register IN GST e-Invoice via MockNicIrpTransport")?;
    let in_signed_str = String::from_utf8(in_signed.content.clone())?;
    let qr_claims = nic_irp
        .verify_signed_qr_code(&in_signed_str)
        .context("verify NIC IRP SignedQRCode RS256 JWT")?;
    let inv_claims = nic_irp
        .verify_signed_invoice(&in_signed_str)
        .context("verify NIC IRP SignedInvoice RS256 JWT")?;
    ensure!(
        qr_claims["Irn"] == inv_claims["Irn"] && in_signed.fiscal_uuid.is_some(),
        "IN NIC IRP RS256 JWT IRN mismatch"
    );
    let in_rep = in_pack
        .validate_artifact(&in_signed)
        .context("validate IN NIC GST v1.1 signed IRP artifact")?;
    ensure!(
        in_rep.valid,
        "IN NIC GST e-Invoice v1.1 failed validation: {:?}",
        in_rep.errors
    );
    let in_name = "in-gst-einvoice-2026-001.json";
    fs::write(comp_dir.join(in_name), &in_signed.content)?;
    records.push(ComplianceRecord {
        id: "COMP-IN-GST".into(),
        jurisdiction: "IN".into(),
        format: in_signed.format.clone(),
        filename: format!("compliance/{in_name}"),
        invoice_id: in_invoice.invoice_id.clone(),
        company: "IN01".into(),
        fiscal_uuid: in_signed.fiscal_uuid.clone(),
        valid: in_rep.valid,
        validator: in_rep.validator,
        errors: in_rep.errors,
        warnings: in_rep.warnings,
        summary: format!(
            "IN NIC GST e-Invoice v1.1 (KA->MH 18% IGST: ass={} tax={} total={} INR, IRN={}...)",
            in_invoice.subtotal,
            in_invoice.tax_total,
            in_invoice.grand_total,
            in_signed
                .fiscal_uuid
                .as_deref()
                .map(|s| &s[..16.min(s.len())])
                .unwrap_or("none")
        ),
    });

    // Final invariant: ALL 17 statutory compliance artifacts across 7 jurisdictions MUST pass!
    ensure!(
        records.len() == 17,
        "expected exactly 17 7-country statutory compliance records, got {}",
        records.len()
    );
    ensure!(
        records.iter().all(|r| r.valid && r.errors.is_empty()),
        "one or more compliance artifacts failed validation"
    );

    Ok(ComplianceBundleOutput {
        records,
        fr_facturx_invoice: fr_invoice,
        fr_facturx_xml: fr_art.content,
        fr_seller_config: fr_cfg,
    })
}

fn validate_embedded_xmldsig_xsd(xml: &str, label: &str) -> Result<()> {
    let start = xml
        .find("<ds:Signature")
        .with_context(|| format!("{label}: missing <ds:Signature>"))?;
    let close = "</ds:Signature>";
    let end = xml[start..]
        .find(close)
        .with_context(|| format!("{label}: unterminated </ds:Signature>"))?
        + start
        + close.len();
    let sig_doc = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{}\n", &xml[start..end]);
    let it_dir = schemas_dir().join("it");
    let xsd_outcome = validate_xsd(
        sig_doc.as_bytes(),
        &it_dir.join("xmldsig-core-schema.xsd"),
        &it_dir.join("catalog.xml"),
    )
    .with_context(|| format!("{label}: xmllint xmldsig-core-schema.xsd"))?;
    ensure!(
        xsd_outcome.valid,
        "{label}: <ds:Signature> failed W3C xmldsig-core-schema.xsd: {:?}",
        xsd_outcome.errors
    );
    Ok(())
}

fn verify_cfdi_csd(artifact: &bomcad_erp_core::ComplianceArtifact, label: &str) -> Result<()> {
    let xml = String::from_utf8(artifact.content.clone())
        .with_context(|| format!("{label}: UTF-8 XML"))?;
    let cadena = MxCfdiPack::build_cadena_original_from_xml(&xml)
        .with_context(|| format!("{label}: build cadena original"))?;
    let sello = artifact
        .digital_signature
        .as_deref()
        .with_context(|| format!("{label}: missing CSD digital signature"))?;
    let marker = " Certificado=\"";
    let start = xml
        .find(marker)
        .with_context(|| format!("{label}: missing Certificado attribute"))?
        + marker.len();
    let end = start
        + xml[start..]
            .find('"')
            .with_context(|| format!("{label}: unterminated Certificado attribute"))?;
    let cert_b64 = &xml[start..end];
    let ok = verify_csd_signature(&cadena, sello, cert_b64)
        .with_context(|| format!("{label}: OpenSSL verify_csd_signature"))?;
    ensure!(ok, "{label}: OpenSSL CSD RSA-SHA256 signature verification failed");
    Ok(())
}

fn generate_fr_fec_package(
    comp_dir: &Path,
    fr_pack: &FrFacturXPack,
    fr_invoice: &TaxInvoice,
    fiscal_year: i32,
) -> Result<ComplianceRecord> {
    let fr01 = CompanyCode::from("FR01");
    let mut account_labels = BTreeMap::new();
    account_labels.insert("411000".into(), "Clients - Ventes France".into());
    account_labels.insert("401000".into(), "Fournisseurs intra-groupe".into());
    account_labels.insert("445660".into(), "TVA deductible sur achats".into());
    account_labels.insert("445710".into(), "TVA collectee 20%".into());
    account_labels.insert("512000".into(), "Banque BNP Paribas EUR".into());
    account_labels.insert("601000".into(), "Achats stockes composants".into());
    account_labels.insert("701000".into(), "Ventes de produits finis".into());

    let mut entry_metadata = BTreeMap::new();
    entry_metadata.insert(
        "VE-FR-2026-001".into(),
        FecJournalMetadata {
            journal_code: "VE".into(),
            journal_lib: "Journal des ventes".into(),
            comp_aux_num: Some("CLI-LYON-PORT".into()),
            comp_aux_lib: Some("Lyon Port Systems SAS".into()),
            ecriture_let: Some("AA".into()),
            date_let: Some(d(fiscal_year, 8, 10)),
            valid_date: Some(d(fiscal_year, 7, 15)),
        },
    );
    entry_metadata.insert(
        "BQ-FR-2026-001".into(),
        FecJournalMetadata {
            journal_code: "BQ".into(),
            journal_lib: "Journal de banque".into(),
            comp_aux_num: Some("CLI-LYON-PORT".into()),
            comp_aux_lib: Some("Lyon Port Systems SAS".into()),
            ecriture_let: Some("AA".into()),
            date_let: Some(d(fiscal_year, 8, 10)),
            valid_date: Some(d(fiscal_year, 8, 10)),
        },
    );
    entry_metadata.insert(
        "AC-FR-2026-001".into(),
        FecJournalMetadata {
            journal_code: "AC".into(),
            journal_lib: "Journal des achats".into(),
            comp_aux_num: Some("FRN-DE01-HQ".into()),
            comp_aux_lib: Some("VoltTrack Motion Systems GmbH".into()),
            ecriture_let: None,
            date_let: None,
            valid_date: Some(d(fiscal_year, 7, 5)),
        },
    );

    let je_achats = JournalEntry {
        id: "AC-FR-2026-001".into(),
        company: fr01.clone(),
        posting_date: d(fiscal_year, 7, 5),
        document_date: d(fiscal_year, 7, 5),
        period: FiscalPeriod::new(fiscal_year, 7)?,
        reference: "FAC-DE01-FR-2026-01".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(
                "601000",
                dec("9800.00"),
                Currency::EUR,
                "Achat enrouleurs et rails DE01",
            ),
            JournalLine::debit(
                "445660",
                dec("1960.00"),
                Currency::EUR,
                "TVA deductible 20%",
            ),
            JournalLine::credit(
                "401000",
                dec("11760.00"),
                Currency::EUR,
                "Fournisseur VoltTrack GmbH",
            ),
        ],
        posted_by: "volttrack-controller".into(),
    };

    let je_ventes = JournalEntry {
        id: "VE-FR-2026-001".into(),
        company: fr01.clone(),
        posting_date: d(fiscal_year, 7, 15),
        document_date: d(fiscal_year, 7, 15),
        period: FiscalPeriod::new(fiscal_year, 7)?,
        reference: fr_invoice.invoice_id.clone(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(
                "411000",
                fr_invoice.grand_total,
                Currency::EUR,
                "Facture Factur-X Lyon Port Systems",
            ),
            JournalLine::credit(
                "701000",
                fr_invoice.subtotal,
                Currency::EUR,
                "Vente enrouleurs ATEX et rails cuivre",
            ),
            JournalLine::credit(
                "445710",
                fr_invoice.tax_total,
                Currency::EUR,
                "TVA collectee 20%",
            ),
        ],
        posted_by: "volttrack-controller".into(),
    };

    let je_banque = JournalEntry {
        id: "BQ-FR-2026-001".into(),
        company: fr01.clone(),
        posting_date: d(fiscal_year, 8, 10),
        document_date: d(fiscal_year, 8, 10),
        period: FiscalPeriod::new(fiscal_year, 8)?,
        reference: "VIR-SEPA-LYON-2026-08".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(
                "512000",
                fr_invoice.grand_total,
                Currency::EUR,
                "Encaissement SEPA Lyon Port Systems",
            ),
            JournalLine::credit(
                "411000",
                fr_invoice.grand_total,
                Currency::EUR,
                "Reglement facture FR-FX-2026-0001",
            ),
        ],
        posted_by: "volttrack-controller".into(),
    };

    let fec_req = FecExportRequest {
        company: fr01,
        siren: "732829320".into(),
        closing_date: d(fiscal_year, 12, 31),
        account_labels,
        entry_metadata,
        journal_entries: vec![je_achats, je_ventes, je_banque],
    };
    let fec_bundle = fr_pack
        .generate_fec_export(&fec_req)
        .context("generate FR 18-column DGFiP FEC export")?;
    ensure!(
        fec_bundle.validation.valid,
        "FR DGFiP FEC failed Article A.47 A-1 du LPF validation: {:?}",
        fec_bundle.validation.errors
    );

    let fr_fec_name = fec_bundle.filename.as_str();
    fs::write(comp_dir.join(fr_fec_name), &fec_bundle.content)
        .with_context(|| format!("write compliance/{fr_fec_name}"))?;

    Ok(ComplianceRecord {
        id: "COMP-FR-FEC".into(),
        jurisdiction: "FR".into(),
        format: "fr-fec-txt".into(),
        filename: format!("compliance/{fr_fec_name}"),
        invoice_id: fec_bundle.filename.clone(),
        company: "FR01".into(),
        fiscal_uuid: None,
        valid: fec_bundle.validation.valid,
        validator: fec_bundle.validation.validator,
        errors: fec_bundle.validation.errors,
        warnings: fec_bundle.validation.warnings,
        summary: format!(
            "FR 18-column DGFiP FEC {} ({} balanced entries, {} ledger lines, comma decimals)",
            fec_bundle.filename, fec_bundle.entry_count, fec_bundle.line_count
        ),
    })
}

fn generate_de_gobd_package(
    comp_dir: &Path,
    de_pack: &DeEuCompliancePack,
    store: &dyn EventStore,
    fiscal_year: i32,
) -> Result<ComplianceRecord> {
    let de01 = CompanyCode::from("DE01");

    // Extract ALL real posted DE01 JournalEntries from server.sqlite
    let je_events = store
        .query(&EventFilter {
            company: Some(de01.clone()),
            aggregate_type: Some("journal".into()),
            ..EventFilter::default()
        })
        .context("query DE01 journal events for GoBD")?;
    let mut journal_entries = Vec::new();
    for ev in &je_events {
        if ev.event_type == "journal.posted" || ev.event_type == "journal.reversed" {
            let je: JournalEntry = serde_json::from_value(ev.payload.clone())
                .context("deserialize DE01 JournalEntry for GoBD")?;
            journal_entries.push(je);
        }
    }
    ensure!(
        !journal_entries.is_empty(),
        "DE01 must have posted journal entries before generating GoBD export"
    );

    // Extract ALL real DE01 StockMovements from server.sqlite
    let stock_events = store
        .query(&EventFilter {
            company: Some(de01.clone()),
            aggregate_type: Some("stock".into()),
            ..EventFilter::default()
        })
        .context("query DE01 stock events for GoBD")?;
    let mut stock_movements = Vec::new();
    for ev in &stock_events {
        if let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone()) {
            let unit_cost = if payload.base_qty.is_zero() {
                rust_decimal::Decimal::ZERO
            } else {
                (payload.total_value / payload.base_qty).round_dp(4)
            };
            stock_movements.push(GobdStockMovementRow {
                movement_id: ev.id.to_string(),
                posting_date: payload.posting_date,
                company: de01.clone(),
                plant: ev
                    .plant
                    .as_ref()
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "DE-01".into()),
                part_id: payload.part_id.to_string(),
                lot_id: payload
                    .lot_id
                    .as_ref()
                    .map(|l| l.to_string())
                    .unwrap_or_else(|| "NONE".into()),
                movement_type: format!("{:?}", payload.movement_type),
                quantity: payload.base_qty,
                unit: format!("{:?}", payload.base_unit),
                unit_cost,
                total_value: payload.total_value,
                currency: Currency::EUR,
                reference: payload.reference,
            });
        }
    }

    let req = GobdExportRequest {
        company: de01,
        supplier_name: "VoltTrack Motion Systems GmbH".into(),
        supplier_location: "Weil am Rhein, DE".into(),
        comment: format!("GoBD / GDPdU Statutory Tax Audit Export FY{fiscal_year}"),
        period_from: d(fiscal_year, 1, 1),
        period_to: d(fiscal_year, 12, 31),
        journal_entries,
        accounts: vec![
            GobdAccountRow {
                account_code: accounts::CASH.into(),
                account_name: "Bank / Kasse EUR".into(),
                account_type: "asset".into(),
                skr_class: "1200".into(),
            },
            GobdAccountRow {
                account_code: accounts::ACCOUNTS_RECEIVABLE.into(),
                account_name: "Forderungen aus Lieferungen und Leistungen".into(),
                account_type: "asset".into(),
                skr_class: "1400".into(),
            },
            GobdAccountRow {
                account_code: accounts::INTERCOMPANY_RECEIVABLE.into(),
                account_name: "Forderungen gegen verbundene Unternehmen".into(),
                account_type: "asset".into(),
                skr_class: "1450".into(),
            },
            GobdAccountRow {
                account_code: accounts::INVENTORY_RAW.into(),
                account_name: "Roh-, Hilfs- und Betriebsstoffe".into(),
                account_type: "asset".into(),
                skr_class: "3970".into(),
            },
            GobdAccountRow {
                account_code: accounts::INVENTORY_FG.into(),
                account_name: "Fertige Erzeugnisse".into(),
                account_type: "asset".into(),
                skr_class: "3980".into(),
            },
            GobdAccountRow {
                account_code: accounts::ACCOUNTS_PAYABLE.into(),
                account_name: "Verbindlichkeiten aus Lieferungen und Leistungen".into(),
                account_type: "liability".into(),
                skr_class: "1600".into(),
            },
            GobdAccountRow {
                account_code: accounts::TAX_PAYABLE.into(),
                account_name: "Umsatzsteuer 19% / 7%".into(),
                account_type: "liability".into(),
                skr_class: "1776".into(),
            },
            GobdAccountRow {
                account_code: accounts::PRODUCT_REVENUE.into(),
                account_name: "Erloese 19% USt und steuerfreie EU-Lieferungen".into(),
                account_type: "revenue".into(),
                skr_class: "8400".into(),
            },
            GobdAccountRow {
                account_code: accounts::INTERCOMPANY_REVENUE.into(),
                account_name: "Konzerninterne Umsatzerloese".into(),
                account_type: "revenue".into(),
                skr_class: "8450".into(),
            },
            GobdAccountRow {
                account_code: accounts::COGS.into(),
                account_name: "Wareneinsatz / Herstellungskosten".into(),
                account_type: "expense".into(),
                skr_class: "3400".into(),
            },
            GobdAccountRow {
                account_code: accounts::PAYROLL_EXPENSE.into(),
                account_name: "Loehne und Gehaelter".into(),
                account_type: "expense".into(),
                skr_class: "4100".into(),
            },
        ],
        customers: vec![
            GobdPartnerRow {
                id: "CUST-DE-STUTTGART".into(),
                legal_name: "Stuttgart Kranbau Automation AG".into(),
                vat_id: "DE987654321".into(),
                country_iso2: "DE".into(),
                postal_code: "70173".into(),
                city: "Stuttgart".into(),
                street: "Koenigstrasse 42".into(),
            },
            GobdPartnerRow {
                id: "CUST-FR-LYON".into(),
                legal_name: "Lyon Port Systems SAS".into(),
                vat_id: "FR40303265045".into(),
                country_iso2: "FR".into(),
                postal_code: "69002".into(),
                city: "Lyon".into(),
                street: "Rue Industrielle 12".into(),
            },
        ],
        vendors: vec![
            GobdPartnerRow {
                id: "VEND-NORDDRIVE-DE".into(),
                legal_name: "NordDrive Industrial GmbH".into(),
                vat_id: "DE555444333".into(),
                country_iso2: "DE".into(),
                postal_code: "22941".into(),
                city: "Bargteheide".into(),
                street: "Antriebsweg 14".into(),
            },
            GobdPartnerRow {
                id: "VEND-SCHWARZWALD-DE".into(),
                legal_name: "Schwarzwald Carbon AG".into(),
                vat_id: "DE444333222".into(),
                country_iso2: "DE".into(),
                postal_code: "79108".into(),
                city: "Freiburg".into(),
                street: "Industriering 8".into(),
            },
        ],
        stock_movements,
    };

    let bundle = de_pack
        .generate_gobd_export(&req)
        .context("generate DE GoBD / GDPdU audit export")?;
    ensure!(
        bundle.validation.valid,
        "DE GoBD index.xml failed real gdpdu-01-08-2002.dtd xmllint validation: {:?}",
        bundle.validation.errors
    );

    let gobd_dir = comp_dir.join("de-gobd");
    fs::create_dir_all(&gobd_dir).with_context(|| format!("create {}", gobd_dir.display()))?;
    fs::write(gobd_dir.join("index.xml"), &bundle.index_xml).context("write de-gobd/index.xml")?;
    for (fname, content) in &bundle.files {
        fs::write(gobd_dir.join(fname), content)
            .with_context(|| format!("write de-gobd/{fname}"))?;
    }

    Ok(ComplianceRecord {
        id: "COMP-DE-GOBD".into(),
        jurisdiction: "DE".into(),
        format: "GobdGdpduPackage".into(),
        filename: "compliance/de-gobd/index.xml".into(),
        invoice_id: format!("GOBD-DE01-FY{fiscal_year}"),
        company: "DE01".into(),
        fiscal_uuid: None,
        valid: bundle.validation.valid,
        validator: bundle.validation.validator,
        errors: bundle.validation.errors,
        warnings: bundle.validation.warnings,
        summary: format!(
            "DE GoBD/GDPdU FY{fiscal_year} package ({} journal entries, {} stock movements, {} CSV tables)",
            req.journal_entries.len(),
            req.stock_movements.len(),
            bundle.files.len()
        ),
    })
}
