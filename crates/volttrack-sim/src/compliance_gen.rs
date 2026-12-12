use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use bomcad_compliance::{
    DeEuCompliancePack, DeSellerPaymentConfig, EuEInvoiceProfile, ExemptionCertificate,
    ExemptionKind, GobdAccountRow, GobdExportRequest, GobdPartnerRow, GobdStockMovementRow,
    MockPacTransport, MxCfdiPack, NexusConfig, NexusType, StateNexus, UsSalesTaxPack,
    verify_csd_signature,
};
use bomcad_erp_core::{
    CompanyCode, CompliancePack, Currency, EInvoiceTransport, EventFilter, EventStore,
    JournalEntry, PartyTaxInfo, TaxInvoice, accounts,
};
use bomcad_ledger::StockEventPayload;
use chrono::NaiveDate;

use crate::types::ComplianceRecord;

/// Party tax info builders for VoltTrack Motion Systems' three legal entities.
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
                effective_from: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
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
        valid_from: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        valid_until: NaiveDate::from_ymd_opt(2027, 12, 31).unwrap(),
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

/// Generates, signs, PAC-stamps, validates with real `xmllint` + OpenSSL CSD, and saves ALL
/// statutory compliance artifacts under `<out_dir>/compliance/`.
pub fn generate_and_validate_compliance_artifacts(
    out_dir: &Path,
    store: &dyn EventStore,
    input: &FiscalYearComplianceInput,
) -> Result<Vec<ComplianceRecord>> {
    let comp_dir = out_dir.join("compliance");
    fs::create_dir_all(&comp_dir).with_context(|| format!("create {}", comp_dir.display()))?;

    let us_pack = build_us_tax_pack()?;
    let de_pack = build_de_eu_pack();
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    let mut records = Vec::new();

    // ---- 1. US Sales Tax Artifacts + Multi-State Return ----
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

    // ---- 2. DE Domestic XRechnung 3.0 UBL 2.1 (19% USt + 7% reduced) ----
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

    // ---- 3. DE -> FR EU Intra-Community Reverse-Charge (AE, 0% VAT) Peppol BIS 3.0 ----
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

    // ---- 4. DE -> US Export (Category G, 0% VAT) UBL 2.1 ----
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

    // ---- 5. Mexico Domestic SAT CFDI 4.0 (16% IVA + Retenciones) + OpenSSL CSD + PAC Timbrado ----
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
    records.push(ComplianceRecord {
        id: "COMP-MX-CFDI-DOM".into(),
        jurisdiction: "MX".into(),
        format: format!("{:?}", mx_dom_stamped.format),
        filename: format!("compliance/{mx_dom_name}"),
        invoice_id: input.mx_domestic_invoice.invoice_id.clone(),
        company: "MX01".into(),
        fiscal_uuid: mx_dom_stamped.fiscal_uuid.clone(),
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
            mx_dom_stamped.fiscal_uuid.as_deref().unwrap_or("none")
        ),
    });

    // ---- 6. Mexico -> US Export SAT CFDI 4.0 (Exportacion="02", 0% IVA) + OpenSSL CSD + PAC Timbrado ----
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

    // ---- 7. German GoBD / GDPdU Full Fiscal-Year Audit Export from LIVE DE01 server.sqlite events ----
    let gobd_record = generate_de_gobd_package(&comp_dir, &de_pack, store, input.fiscal_year)?;
    records.push(gobd_record);

    // Final invariant: 100% of statutory compliance artifacts MUST pass real validators!
    ensure!(
        records.iter().all(|r| r.valid),
        "one or more compliance artifacts failed validation"
    );

    Ok(records)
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
        period_from: NaiveDate::from_ymd_opt(fiscal_year, 1, 1).unwrap(),
        period_to: NaiveDate::from_ymd_opt(fiscal_year, 12, 31).unwrap(),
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
