use std::str::FromStr;

use bomcad_compliance::{
    ComplianceRegistry, DeEuCompliancePack, EuEInvoiceProfile, ExemptionCertificate, ExemptionKind,
    GobdAccountRow, GobdExportRequest, GobdPartnerRow, GobdStockMovementRow, MockPacTransport,
    MxCfdiPack, NexusConfig, NexusType, StateNexus, UsRateTable, UsSalesTaxPack, sat_catalogs,
    verify_csd_signature,
};
use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, EInvoiceTransport, FiscalPeriod,
    InvoiceKind, JournalEntry, JournalLine, PartId, PartyTaxInfo, TaxInvoice, TaxInvoiceLine, Unit,
    accounts,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid decimal literal")
}

fn dt(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, min, s).unwrap()
}

fn us_seller() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "BOMCAD Precision Manufacturing Inc.".into(),
        tax_id: "47-1234567".into(),
        country_iso2: "US".into(),
        postal_code: "68102".into(),
        state: "NE".into(),
        city: "Omaha".into(),
        street: "1200 Farnam St Suite 400".into(),
        tax_regime: None,
        email: Some("billing@bomcad-us.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn de_seller() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "BOMCAD Precision GmbH".into(),
        tax_id: "DE123456789".into(),
        country_iso2: "DE".into(),
        postal_code: "80331".into(),
        state: "BY".into(),
        city: "Muenchen".into(),
        street: "Marienplatz 10".into(),
        tax_regime: None,
        email: Some("billing@bomcad-de.example".into()),
        electronic_address: Some("billing@bomcad-de.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn mx_seller() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "BOMCAD MANUFACTURA MEXICO SA DE CV".into(),
        tax_id: "BMM200101AB1".into(),
        country_iso2: "MX".into(),
        postal_code: "64000".into(),
        state: "NL".into(),
        city: "Monterrey".into(),
        street: "Av. Constitucion 1500".into(),
        tax_regime: Some("601".into()),
        email: Some("facturacion@bomcad-mx.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn default_us_nexus() -> NexusConfig {
    let mut nexus = NexusConfig::new();
    for (st, reg, kind) in [
        ("NE", "NE-01-9988776", NexusType::Physical),
        ("TX", "TX-32081122334", NexusType::Economic),
        ("CA", "CA-SR-102-887766", NexusType::Economic),
        ("IL", "IL-4455-6677", NexusType::Economic),
        ("MI", "MI-38-1234567", NexusType::Physical),
        ("NY", "NY-TF-9900112", NexusType::Economic),
    ] {
        nexus
            .add_nexus(StateNexus {
                state: st.into(),
                nexus_type: kind,
                registration_id: reg.into(),
                effective_from: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
                effective_until: None,
            })
            .unwrap();
    }
    nexus
}

// ============================================================================
// 1. US Sales Tax Compliance Pack Tests
// ============================================================================

#[test]
fn us_taxable_omaha_ne_and_shipping_taxability() {
    let pack = UsSalesTaxPack::with_default_rates(default_us_nexus());
    assert_eq!(pack.jurisdiction_code(), "US");

    let mut inv = TaxInvoice {
        invoice_id: "US-INV-2026-0001".into(),
        company: CompanyCode::from("US01"),
        series: "US".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 15, 14, 30, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: us_seller(),
        buyer: PartyTaxInfo {
            legal_name: "Midwest Robotics LLC".into(),
            tax_id: "81-7654321".into(),
            country_iso2: "US".into(),
            postal_code: "68106".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "4500 Dodge St".into(),
            tax_regime: None,
            email: Some("ap@midwestrobotics.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "WIRE".into(),
        buyer_reference: Some("PO-NE-8821".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("FRAME-AL-6061"),
                description: "CNC Machined 6061-T6 Gantry Frame".into(),
                quantity: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("1250.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "TAXABLE".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("FREIGHT-LTL"),
                description: "LTL Freight Delivery".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("200.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "FREIGHT".into(),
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
        reference_po: Some("PO-NE-8821".into()),
        reference_so: Some("SO-US-101".into()),
        wbs_id: None,
        partner_company: None,
    };

    let res = pack.calculate_tax(&mut inv).unwrap();
    // Omaha, NE: 5.5% state + 1.5% city = 7.0%; shipping IS taxable in NE!
    // Subtotal = 5000.00 + 200.00 = 5200.00; tax = 5200 * 0.07 = 364.00 (286.00 state + 78.00 city)
    assert_eq!(inv.subtotal, dec("5200.00"));
    assert_eq!(inv.tax_total, dec("364.00"));
    assert_eq!(inv.grand_total, dec("5564.00"));
    assert_eq!(res.total_tax, dec("364.00"));
    assert!(res.exempt_reason.is_none());
    assert_eq!(res.breakdown.len(), 2);
    assert_eq!(res.breakdown[0].amount, dec("286.00"));
    assert_eq!(res.breakdown[1].amount, dec("78.00"));

    // Generate & validate US JSON compliance artifact
    let artifact = pack.generate_einvoice(&inv).unwrap();
    let report = artifact.validation.as_ref().unwrap();
    assert!(report.valid, "US artifact errors: {:?}", report.errors);

    // Negative check: tamper with grand_total -> fails validation & SHA-256 integrity
    let tampered_json = String::from_utf8(artifact.content.clone())
        .unwrap()
        .replace("5564.00", "5500.00");
    let tampered = ComplianceArtifact {
        content: tampered_json.into_bytes(),
        ..artifact
    };
    let bad_report = pack.validate_artifact(&tampered).unwrap();
    assert!(!bad_report.valid);
    assert!(
        bad_report.errors.iter().any(|e| e.contains("SHA-256")),
        "expected digest mismatch error, got {:?}",
        bad_report.errors
    );
}

#[test]
fn us_exempt_manufacturing_cert_out_of_nexus_and_filing_return() {
    let mut pack = UsSalesTaxPack::with_default_rates(default_us_nexus());
    pack.register_exemption(ExemptionCertificate {
        certificate_id: "NE-MFG-2026-0042".into(),
        buyer_tax_id: "47-9998887".into(),
        kind: ExemptionKind::IndustrialManufacturing,
        states: vec!["NE".into()],
        valid_from: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        valid_until: NaiveDate::from_ymd_opt(2027, 12, 31).unwrap(),
        description: "Nebraska Form 13 Manufacturing Machinery & Equipment Exemption".into(),
    })
    .unwrap();

    // 1. Exempt Nebraska manufacturing buyer
    let mut exempt_inv = TaxInvoice {
        invoice_id: "US-INV-2026-0002".into(),
        company: CompanyCode::from("US01"),
        series: "US".into(),
        folio: "0002".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 16, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 16).unwrap(),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: us_seller(),
        buyer: PartyTaxInfo {
            legal_name: "Heartland CNC Tooling Corp.".into(),
            tax_id: "47-9998887".into(),
            country_iso2: "US".into(),
            postal_code: "68114".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "8800 West Dodge Rd".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: Some("NE-MFG-2026-0042".into()),
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "WIRE".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("SPINDLE-HSK63"),
            description: "HSK-63A High-Speed Milling Spindle".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("4500.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "TAXABLE".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let exempt_res = pack.calculate_tax(&mut exempt_inv).unwrap();
    assert_eq!(exempt_inv.subtotal, dec("9000.00"));
    assert_eq!(exempt_inv.tax_total, dec("0.00"));
    assert_eq!(exempt_inv.grand_total, dec("9000.00"));
    assert!(
        exempt_res
            .exempt_reason
            .as_deref()
            .unwrap_or("")
            .contains("NE-MFG-2026-0042")
    );
    let ex_art = pack.generate_einvoice(&exempt_inv).unwrap();
    assert!(ex_art.validation.unwrap().valid);

    // 2. Out-of-nexus destination (Denver, CO — not registered in NexusConfig)
    let mut co_inv = exempt_inv.clone();
    co_inv.invoice_id = "US-INV-2026-0003".into();
    co_inv.buyer.state = "CO".into();
    co_inv.buyer.city = "Denver".into();
    co_inv.buyer.postal_code = "80202".into();
    co_inv.buyer.exemption_certificate = None;
    co_inv.lines[0].unit_price = dec("1500.00");

    let co_res = pack.calculate_tax(&mut co_inv).unwrap();
    assert_eq!(co_inv.subtotal, dec("3000.00"));
    assert_eq!(co_inv.tax_total, dec("0.00"));
    assert_eq!(co_inv.lines[0].tax_category, "NO_NEXUS");
    assert!(
        co_res
            .exempt_reason
            .as_deref()
            .unwrap_or("")
            .contains("No sales tax nexus in state CO")
    );

    // 3. Taxable San Jose, CA invoice where freight is NOT taxable (shipping_taxable = false)
    let mut ca_inv = exempt_inv.clone();
    ca_inv.invoice_id = "US-INV-2026-0004".into();
    ca_inv.buyer.state = "CA".into();
    ca_inv.buyer.city = "San Jose".into();
    ca_inv.buyer.postal_code = "95113".into();
    ca_inv.buyer.exemption_certificate = None;
    ca_inv.lines = vec![
        TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("PCB-CTRL-V4"),
            description: "Motion Control PCB Assembly".into(),
            quantity: dec("10"),
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "TAXABLE".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        },
        TaxInvoiceLine {
            line_no: 2,
            part_id: PartId::from("SHIPPING-UPS"),
            description: "Separately Stated Carrier Freight".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("150.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "SHIPPING".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        },
    ];
    let ca_res = pack.calculate_tax(&mut ca_inv).unwrap();
    // San Jose CA combined rate = 9.375% on $1000 only (freight exempt) = $93.75
    assert_eq!(ca_inv.subtotal, dec("1150.00"));
    assert_eq!(ca_inv.tax_total, dec("93.75"));
    assert_eq!(ca_inv.lines[1].tax_category, "SHIPPING_EXEMPT");
    assert_eq!(ca_res.total_tax, dec("93.75"));

    // 4. Structured multi-state filing return across all 3 invoices
    let filing = pack
        .build_filing_return(
            CompanyCode::from("US01"),
            "2026-Q2",
            &[exempt_inv, co_inv, ca_inv],
        )
        .unwrap();
    assert_eq!(filing.total_gross_sales, dec("13150.00"));
    assert_eq!(filing.total_out_of_nexus_sales, dec("3000.00"));
    assert_eq!(filing.total_exempt_sales, dec("9150.00")); // $9000 NE exempt + $150 CA freight
    assert_eq!(filing.total_taxable_sales, dec("1000.00"));
    assert_eq!(filing.total_tax_due, dec("93.75"));

    // 5. Verify custom CSV rate-table loader works for all 6 hubs
    let loaded = UsRateTable::with_default_hubs();
    assert!(loaded.lookup("TX", "Austin", "78701").unwrap().combined_rate() == dec("0.0825"));
    assert!(loaded.lookup("IL", "Chicago", "60601").unwrap().combined_rate() == dec("0.1025"));
    assert!(loaded.lookup("MI", "Detroit", "48201").unwrap().combined_rate() == dec("0.0600"));
    assert!(loaded.lookup("NY", "New York", "10001").unwrap().combined_rate() == dec("0.08875"));
}

// ============================================================================
// 2. Germany & EU (USt, XRechnung 3.0, Peppol BIS 3.0, GoBD) Tests
// ============================================================================

#[test]
fn de_domestic_19pct_xrechnung_3_0_validated_by_real_xmllint() {
    let pack = DeEuCompliancePack::default();
    assert_eq!(pack.jurisdiction_code(), "DE");

    let mut inv = TaxInvoice {
        invoice_id: "DE-2026-000101".into(),
        company: CompanyCode::from("DE01"),
        series: "RE".into(),
        folio: "000101".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 15, 9, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: de_seller(),
        buyer: PartyTaxInfo {
            legal_name: "Stuttgart Automation AG".into(),
            tax_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "70173".into(),
            state: "BW".into(),
            city: "Stuttgart".into(),
            street: "Koenigstrasse 42".into(),
            tax_regime: None,
            email: Some("rechnungen@stuttgart-auto.example".into()),
            electronic_address: Some("rechnungen@stuttgart-auto.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Zahlbar innerhalb von 30 Tagen netto".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()), // Leitweg-ID
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("SERVO-400W"),
                description: "Brushless Industrial Servo Drive 400W".into(),
                quantity: dec("5"),
                unit: Unit::Ea,
                unit_price: dec("600.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("DOC-MANUAL-DE"),
                description: "Printed Technical Operations Manual (7% reduced VAT)".into(),
                quantity: dec("2"),
                unit: Unit::Ea,
                unit_price: dec("50.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "REDUCED".into(),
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
        reference_po: Some("BEST-2026-771".into()),
        reference_so: Some("AUF-DE-551".into()),
        wbs_id: None,
        partner_company: None,
    };

    let res = pack.calculate_tax(&mut inv).unwrap();
    // 3000 * 19% = 570.00; 100 * 7% = 7.00 => subtotal 3100.00, tax 577.00, grand 3677.00
    assert_eq!(inv.subtotal, dec("3100.00"));
    assert_eq!(inv.tax_total, dec("577.00"));
    assert_eq!(inv.grand_total, dec("3677.00"));
    assert_eq!(res.total_tax, dec("577.00"));

    let artifact = pack.generate_einvoice(&inv).unwrap();
    let xml = String::from_utf8(artifact.content.clone()).unwrap();
    assert!(xml.contains("xrechnung_3.0"));
    assert!(xml.contains("<cbc:BuyerReference>991-12345-67</cbc:BuyerReference>"));

    let report = artifact.validation.as_ref().unwrap();
    assert!(
        report.valid,
        "XRechnung UBL 2.1 validation failed: {:?}",
        report.errors
    );
    assert!(report.validator.contains("UBL-Invoice-2.1.xsd"));
    assert!(report.validator.contains("schematron:en16931"));

    // Negative check: remove BuyerReference -> XRechnung Schematron BR-DE-15 must fail!
    let broken_xml = xml.replace("<cbc:BuyerReference>991-12345-67</cbc:BuyerReference>", "");
    let broken_art = ComplianceArtifact {
        content: broken_xml.into_bytes(),
        ..artifact.clone()
    };
    let bad_report = pack.validate_artifact(&broken_art).unwrap();
    assert!(!bad_report.valid);
    assert!(
        bad_report.errors.iter().any(|e| e.contains("BR-DE-15")),
        "expected BR-DE-15 Schematron error, got {:?}",
        bad_report.errors
    );
}

#[test]
fn de_to_eu_france_and_italy_reverse_charge_peppol_bis_3_0_validated_by_xmllint() {
    let pack = DeEuCompliancePack::default();

    for (country, vat_id, city, postal, name) in [
        ("FR", "FR40303265045", "Lyon", "69002", "Lyon Robotique SAS"),
        ("IT", "IT01234567890", "Milano", "20121", "Milano Meccanica S.r.l."),
    ] {
        let mut inv = TaxInvoice {
            invoice_id: format!("DE-EU-{country}-2026-01"),
            company: CompanyCode::from("DE01"),
            series: "EU".into(),
            folio: "0001".into(),
            kind: InvoiceKind::Standard,
            issue_datetime: dt(2026, 6, 18, 11, 0, 0),
            due_date: NaiveDate::from_ymd_opt(2026, 7, 18).unwrap(),
            currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            seller: de_seller(),
            buyer: PartyTaxInfo {
                legal_name: name.into(),
                tax_id: vat_id.into(),
                country_iso2: country.into(),
                postal_code: postal.into(),
                state: String::new(),
                city: city.into(),
                street: "Rue Industrielle 12".into(),
                tax_regime: None,
                email: Some("ap@eu-customer.example".into()),
                electronic_address: Some(vat_id.into()),
                electronic_scheme: Some("9957".into()),
                exemption_certificate: None,
            },
            payment_terms: "30 days net SEPA".into(),
            payment_method: "SEPA".into(),
            payment_form: "58".into(),
            buyer_reference: Some(format!("PO-{country}-9001")),
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("ACTUATOR-LIN-200"),
                description: "Precision Linear Actuator 200mm Stroke".into(),
                quantity: dec("10"),
                unit: Unit::Ea,
                unit_price: dec("420.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            }],
            subtotal: Decimal::ZERO,
            tax_total: Decimal::ZERO,
            withholding_total: Decimal::ZERO,
            grand_total: Decimal::ZERO,
            reference_po: Some(format!("PO-{country}-9001")),
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };

        let calc = pack.calculate_tax(&mut inv).unwrap();
        assert_eq!(inv.subtotal, dec("4200.00"));
        assert_eq!(inv.tax_total, dec("0.00"));
        assert_eq!(inv.grand_total, dec("4200.00"));
        assert_eq!(inv.lines[0].tax_category, "AE");
        assert!(calc.breakdown[0].reverse_charge);

        let artifact = pack
            .generate_einvoice_with_profile(&inv, EuEInvoiceProfile::PeppolBis30)
            .unwrap();
        let xml = String::from_utf8(artifact.content.clone()).unwrap();
        assert!(xml.contains("poacc:billing:3.0"));
        assert!(xml.contains("<cbc:ID>AE</cbc:ID>"));
        assert!(xml.contains("VATEX-EU-AE"));
        assert!(xml.contains("Reverse charge"));

        let report = artifact.validation.as_ref().unwrap();
        assert!(
            report.valid,
            "DE->{country} Peppol BIS 3.0 validation failed: {:?}",
            report.errors
        );
    }
}

#[test]
fn de_non_eu_export_and_gobd_gdpdu_dtd_validation() {
    let pack = DeEuCompliancePack::default();

    // 1. DE -> US export invoice (category G, 0% VAT)
    let mut export_inv = TaxInvoice {
        invoice_id: "DE-EXP-US-2026-09".into(),
        company: CompanyCode::from("DE01"),
        series: "EX".into(),
        folio: "0009".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 20, 16, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: de_seller(),
        buyer: PartyTaxInfo {
            legal_name: "BOMCAD Precision Manufacturing Inc.".into(),
            tax_id: "47-1234567".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "1200 Farnam St".into(),
            tax_regime: None,
            email: Some("ap@bomcad-us.example".into()),
            electronic_address: Some("ap@bomcad-us.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30 Wire".into(),
        payment_method: "WIRE".into(),
        payment_form: "30".into(),
        buyer_reference: Some("IC-PO-US-009".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("GEARBOX-PLANET-50"),
            description: "Planetary Gearbox 50:1 Low-Backlash".into(),
            quantity: dec("6"),
            unit: Unit::Ea,
            unit_price: dec("850.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "G".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("IC-PO-US-009".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: Some(CompanyCode::from("US01")),
    };

    let exp_calc = pack.calculate_tax(&mut export_inv).unwrap();
    assert_eq!(export_inv.tax_total, dec("0.00"));
    assert_eq!(export_inv.lines[0].tax_category, "G");
    assert_eq!(exp_calc.jurisdiction, "DE-EXPORT-US");

    let exp_art = pack.generate_einvoice(&export_inv).unwrap();
    let exp_xml = String::from_utf8(exp_art.content.clone()).unwrap();
    assert!(exp_xml.contains("<cbc:ID>G</cbc:ID>"));
    assert!(exp_xml.contains("VATEX-EU-G"));
    assert!(
        exp_art.validation.as_ref().unwrap().valid,
        "DE->US export UBL validation failed: {:?}",
        exp_art.validation.as_ref().unwrap().errors
    );

    // 2. Also validate a CreditNote (381) against UBL-CreditNote-2.1.xsd
    let mut cn_inv = export_inv.clone();
    cn_inv.invoice_id = "DE-CN-2026-0001".into();
    cn_inv.kind = InvoiceKind::CreditNote;
    let cn_art = pack.generate_einvoice(&cn_inv).unwrap();
    let cn_rep = cn_art.validation.as_ref().unwrap();
    assert!(cn_rep.valid, "CreditNote validation failed: {:?}", cn_rep.errors);
    assert!(cn_rep.validator.contains("UBL-CreditNote-2.1.xsd"));

    // 3. Genuine GoBD / GDPdU Audit Export validated against official gdpdu-01-08-2002.dtd!
    let posting_date = NaiveDate::from_ymd_opt(2026, 6, 20).unwrap();
    let je = JournalEntry {
        id: "JE-DE01-2026-0001".into(),
        company: CompanyCode::from("DE01"),
        posting_date,
        document_date: posting_date,
        period: FiscalPeriod::from_date(posting_date),
        reference: "DE-2026-000101".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(
                accounts::ACCOUNTS_RECEIVABLE,
                dec("3677.00"),
                Currency::EUR,
                "AR invoice DE-2026-000101",
            ),
            JournalLine::credit(
                accounts::PRODUCT_REVENUE,
                dec("3100.00"),
                Currency::EUR,
                "Product revenue DE domestic",
            ),
            JournalLine::credit(
                accounts::TAX_PAYABLE,
                dec("577.00"),
                Currency::EUR,
                "German output VAT (19% & 7%)",
            ),
        ],
        posted_by: "finance-controller".into(),
    };
    je.validate_balanced().unwrap();

    let gobd_req = GobdExportRequest {
        company: CompanyCode::from("DE01"),
        supplier_name: "BOMCAD Precision GmbH".into(),
        supplier_location: "Muenchen, DE".into(),
        comment: "GoBD / GDPdU Tax Audit Export FY2026 Q2".into(),
        period_from: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
        period_to: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
        journal_entries: vec![je],
        accounts: vec![
            GobdAccountRow {
                account_code: accounts::ACCOUNTS_RECEIVABLE.into(),
                account_name: "Forderungen aus Lieferungen und Leistungen".into(),
                account_type: "asset".into(),
                skr_class: "1400".into(),
            },
            GobdAccountRow {
                account_code: accounts::TAX_PAYABLE.into(),
                account_name: "Umsatzsteuer".into(),
                account_type: "liability".into(),
                skr_class: "1776".into(),
            },
            GobdAccountRow {
                account_code: accounts::PRODUCT_REVENUE.into(),
                account_name: "Erloese 19% USt".into(),
                account_type: "revenue".into(),
                skr_class: "8400".into(),
            },
        ],
        customers: vec![GobdPartnerRow {
            id: "CUST-DE-001".into(),
            legal_name: "Stuttgart Automation AG".into(),
            vat_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "70173".into(),
            city: "Stuttgart".into(),
            street: "Koenigstrasse 42".into(),
        }],
        vendors: vec![GobdPartnerRow {
            id: "VEND-DE-001".into(),
            legal_name: "Bayern Stahlwerk GmbH".into(),
            vat_id: "DE555444333".into(),
            country_iso2: "DE".into(),
            postal_code: "90402".into(),
            city: "Nuernberg".into(),
            street: "Industriering 8".into(),
        }],
        stock_movements: vec![GobdStockMovementRow {
            movement_id: "SM-DE01-0001".into(),
            posting_date,
            company: CompanyCode::from("DE01"),
            plant: "DE-01".into(),
            part_id: "SERVO-400W".into(),
            lot_id: "LOT-2026-06A".into(),
            movement_type: "goods_issue".into(),
            quantity: dec("5"),
            unit: "H87".into(),
            unit_cost: dec("310.00"),
            total_value: dec("1550.00"),
            currency: Currency::EUR,
            reference: "DE-2026-000101".into(),
        }],
    };

    let bundle = pack.generate_gobd_export(&gobd_req).unwrap();
    assert!(
        bundle.validation.valid,
        "GoBD index.xml failed real gdpdu-01-08-2002.dtd validation: {:?}",
        bundle.validation.errors
    );
    assert!(bundle.index_xml.contains("gdpdu-01-08-2002.dtd"));
    for expected in [
        "journal.csv",
        "accounts.csv",
        "customers.csv",
        "vendors.csv",
        "stock_movements.csv",
    ] {
        assert!(
            bundle.files.contains_key(expected),
            "missing GoBD table {expected}"
        );
    }
    assert!(bundle.files["journal.csv"].contains("JE-DE01-2026-0001"));

    // Negative GoBD DTD test: corrupt index.xml with illegal element -> must fail xmllint --dtdvalid!
    let bad_gobd = bundle
        .index_xml
        .replace("<Version>1.0</Version>", "<InvalidElement>oops</InvalidElement>");
    let bad_gobd_report = pack.validate_gobd_index_xml(bad_gobd.as_bytes()).unwrap();
    assert!(!bad_gobd_report.valid);
}

// ============================================================================
// 3. Mexico SAT CFDI 4.0 + RSA-SHA256 CSD Signing + PAC Timbrado Tests
// ============================================================================

#[test]
fn mx_domestic_cfdi40_with_iva_and_retenciones_signed_timbrado_and_xmllint_validated() {
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    assert_eq!(pack.jurisdiction_code(), "MX");
    assert_eq!(pac.name(), "mx-mock-pac-timbrado-v1.1");
    assert!(sat_catalogs::is_known_clave_prod_serv("26121600"));

    let mut inv = TaxInvoice {
        invoice_id: "MX-CFDI-2026-0001".into(),
        company: CompanyCode::from("MX01"),
        series: "A".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 15, 13, 45, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller(),
        buyer: PartyTaxInfo {
            legal_name: "ENSAMBLES INDUSTRIALES DEL NORTE SA DE CV".into(),
            tax_id: "EIN190512XY3".into(),
            country_iso2: "MX".into(),
            postal_code: "65000".into(),
            state: "NL".into(),
            city: "San Nicolas de los Garza".into(),
            street: "Parque Industrial Norte 220".into(),
            tax_regime: Some("601".into()),
            email: Some("cuentas@ein-mx.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Contado 30 dias".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()), // UsoCFDI
        export_code: Some("01".into()),
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("HARNESS-24V-MX"),
                description: "Arnes electrico industrial 24V blindado".into(),
                quantity: dec("10"),
                unit: Unit::Ea,
                unit_price: dec("1000.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("26121600".into()),
                tax_category: "02".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                // 4% freight/service IVA retention (SAT 002)
                withholding_rate: dec("0.04"),
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("SVC-ENG-CALIB"),
                description: "Servicio de calibracion de equipo industrial".into(),
                quantity: dec("5"),
                unit: Unit::Hr,
                unit_price: dec("800.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("73152100".into()),
                tax_category: "02".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                // 10% ISR retention (SAT 001)
                withholding_rate: dec("0.10"),
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("OC-MX-5501".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let calc = pack.calculate_tax(&mut inv).unwrap();
    // SubTotal = 10,000 + 4,000 = 14,000.00
    // IVA 16% = 1,600 + 640 = 2,240.00
    // Retenciones: IVA 4% on 10,000 = 400.00; ISR 10% on 4,000 = 400.00 => total ret = 800.00
    // Grand Total = 14,000 + 2,240 - 800 = 15,440.00
    assert_eq!(inv.subtotal, dec("14000.00"));
    assert_eq!(inv.tax_total, dec("2240.00"));
    assert_eq!(inv.withholding_total, dec("800.00"));
    assert_eq!(inv.grand_total, dec("15440.00"));
    assert_eq!(calc.total_tax, dec("2240.00"));
    assert_eq!(calc.total_withholding, dec("800.00"));

    // 1. Generate signed CFDI 4.0 XML (validated against real official SAT cfdv40.xsd!)
    let pre_stamp = pack.generate_einvoice(&inv).unwrap();
    let pre_report = pre_stamp.validation.as_ref().unwrap();
    assert!(
        pre_report.valid,
        "Pre-stamp CFDI 4.0 failed SAT XSD / signature validation: {:?}",
        pre_report.errors
    );
    let pre_xml = String::from_utf8(pre_stamp.content.clone()).unwrap();
    assert!(pre_xml.contains("Version=\"4.0\""));
    assert!(pre_xml.contains("TotalImpuestosRetenidos=\"800.00\""));
    assert!(pre_xml.contains("TotalImpuestosTrasladados=\"2240.00\""));

    // 2. Verify cadena original & OpenSSL RSA-SHA256 CSD signature directly
    let cadena = MxCfdiPack::build_cadena_original_from_xml(&pre_xml).unwrap();
    assert!(cadena.starts_with("||4.0|A|1001|2026-06-15T13:45:00|03|"));
    assert!(cadena.ends_with("||"));
    let sello = pre_stamp.digital_signature.as_deref().unwrap();
    let cert_start = pre_xml.find(" Certificado=\"").unwrap() + " Certificado=\"".len();
    let cert_end = cert_start + pre_xml[cert_start..].find('"').unwrap();
    let cert_b64 = &pre_xml[cert_start..cert_end];
    assert!(verify_csd_signature(&cadena, sello, cert_b64).unwrap());

    // 3. Submit to MockPacTransport -> stamps real TimbreFiscalDigital 1.1 & validates both XSDs!
    let stamped = pac.submit(pre_stamp.clone()).unwrap();
    assert!(stamped.fiscal_uuid.is_some());
    let stamped_xml = String::from_utf8(stamped.content.clone()).unwrap();
    assert!(stamped_xml.contains("TimbreFiscalDigital"));
    assert!(stamped_xml.contains("RfcProvCertif=\"SAT970701NN3\""));
    assert!(pac.verify_timbre_signature(&stamped_xml).unwrap());

    // Re-validate stamped artifact via MxCfdiPack::validate_artifact
    let stamped_report = pack.validate_artifact(&stamped).unwrap();
    assert!(
        stamped_report.valid,
        "Stamped CFDI 4.0 + TFD 1.1 validation failed: {:?}",
        stamped_report.errors
    );
    assert!(stamped_report.validator.contains("cfdv40.xsd"));
    assert!(stamped_report.validator.contains("TimbreFiscalDigitalv11.xsd"));

    // 4. NEGATIVE TEST 1: Corrupted SAT catalog value (ClaveProdServ="99999999") fails real xmllint!
    let bad_schema_xml = stamped_xml.replace("ClaveProdServ=\"26121600\"", "ClaveProdServ=\"99999999\"");
    let bad_schema_art = ComplianceArtifact {
        content: bad_schema_xml.into_bytes(),
        ..stamped.clone()
    };
    let bad_schema_report = pack.validate_artifact(&bad_schema_art).unwrap();
    assert!(!bad_schema_report.valid);
    assert!(
        bad_schema_report
            .errors
            .iter()
            .any(|e| e.contains("[SAT-XSD]") && e.contains("ClaveProdServ")),
        "expected SAT-XSD ClaveProdServ rejection, got {:?}",
        bad_schema_report.errors
    );

    // 5. NEGATIVE TEST 2: Tampered Total fails cryptographic CSD verification AND PAC rejects it!
    let tampered_xml = pre_xml.replace("Total=\"15440.00\"", "Total=\"15439.00\"");
    let tampered_art = ComplianceArtifact {
        content: tampered_xml.into_bytes(),
        ..pre_stamp
    };
    let tampered_report = pack.validate_artifact(&tampered_art).unwrap();
    assert!(!tampered_report.valid);
    assert!(
        tampered_report
            .errors
            .iter()
            .any(|e| e.contains("[CFDI-Signature]")),
        "expected CFDI-Signature failure, got {:?}",
        tampered_report.errors
    );
    assert!(
        pac.submit(tampered_art).is_err(),
        "PAC MUST reject CFDI with invalid CSD signature"
    );
}

#[test]
fn mx_to_us_cross_border_export_cfdi40_validated_by_real_xmllint() {
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    let mut inv = TaxInvoice {
        invoice_id: "MX-EXP-US-2026-0007".into(),
        company: CompanyCode::from("MX01"),
        series: "EX".into(),
        folio: "7".into(),
        kind: InvoiceKind::Intercompany,
        issue_datetime: dt(2026, 6, 22, 15, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 22).unwrap(),
        currency: Currency::USD,
        fx_rate_to_functional: dec("17.4500"),
        seller: mx_seller(),
        buyer: PartyTaxInfo {
            legal_name: "BOMCAD PRECISION MANUFACTURING INC".into(),
            tax_id: "47-1234567".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "1200 Farnam St".into(),
            tax_regime: Some("616".into()),
            email: Some("ap@bomcad-us.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Intercompany Net 30".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("S01".into()),
        export_code: Some("02".into()), // Exportación definitiva
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("CHASSIS-WELD-01"),
                description: "Ensamble de chasis soldado para exportacion".into(),
                quantity: dec("20"),
                unit: Unit::Pack, // exercises SAT XPK mapping!
                unit_price: dec("350.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("25172500".into()),
                tax_category: "02".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("CABLE-ROLL-100M"),
                description: "Rollo de cable blindado 100m".into(),
                quantity: dec("5"),
                unit: Unit::Roll, // exercises SAT XRO mapping!
                unit_price: dec("120.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("26121600".into()),
                tax_category: "02".into(),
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
        reference_po: Some("IC-PO-US-77".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: Some(CompanyCode::from("US01")),
    };

    let calc = pack.calculate_tax(&mut inv).unwrap();
    assert_eq!(inv.subtotal, dec("7600.00"));
    assert_eq!(inv.tax_total, dec("0.00"));
    assert_eq!(inv.grand_total, dec("7600.00"));
    assert_eq!(calc.jurisdiction, "MX-EXPORT-US");

    let pre = pack.generate_einvoice(&inv).unwrap();
    assert!(
        pre.validation.as_ref().unwrap().valid,
        "MX->US export pre-stamp CFDI failed: {:?}",
        pre.validation.as_ref().unwrap().errors
    );

    let stamped = pac.submit(pre).unwrap();
    let xml = String::from_utf8(stamped.content.clone()).unwrap();
    assert!(xml.contains("Exportacion=\"02\""));
    assert!(xml.contains("Rfc=\"XEXX010101000\""));
    assert!(xml.contains("ResidenciaFiscal=\"USA\""));
    assert!(xml.contains("NumRegIdTrib=\"47-1234567\""));
    assert!(xml.contains("Moneda=\"USD\""));
    assert!(xml.contains("TipoCambio=\"17.4500\""));
    assert!(xml.contains("TasaOCuota=\"0.000000\""));
    assert!(xml.contains("ClaveUnidad=\"XPK\""));
    assert!(xml.contains("ClaveUnidad=\"XRO\""));

    let report = pack.validate_artifact(&stamped).unwrap();
    assert!(
        report.valid,
        "MX->US stamped CFDI 4.0 failed xmllint validation: {:?}",
        report.errors
    );
}

#[test]
fn compliance_registry_dispatches_all_three_jurisdictions() {
    let mut reg = ComplianceRegistry::new();
    reg.register(Box::new(UsSalesTaxPack::with_default_rates(default_us_nexus())));
    reg.register(Box::new(DeEuCompliancePack::default()));
    reg.register(Box::new(MxCfdiPack::new()));

    assert_eq!(reg.jurisdictions(), vec!["DE", "MX", "US"]);
    assert_eq!(reg.get("us").unwrap().jurisdiction_code(), "US");
    assert_eq!(reg.get("DE").unwrap().jurisdiction_code(), "DE");
    assert_eq!(reg.get("mx").unwrap().jurisdiction_code(), "MX");
    assert!(reg.get("JP").is_err());
}

#[test]
fn negative_validation_guards_across_us_de_and_mx() {
    // 1. US: Expired exemption certificate and custom CSV rate table
    let custom_csv = "\
state,county,city,zip_prefix,state_rate,county_rate,city_rate,special_rate,shipping_taxable
WA,King,Seattle,981,0.0650,0.0000,0.0375,0.0000,true
";
    let custom_table = UsRateTable::from_csv_str(custom_csv).unwrap();
    assert_eq!(
        custom_table.lookup("WA", "Seattle", "98101").unwrap().combined_rate(),
        dec("0.1025")
    );

    let mut us_pack = UsSalesTaxPack::with_default_rates(default_us_nexus());
    us_pack
        .register_exemption(ExemptionCertificate {
            certificate_id: "NE-EXPIRED-2025".into(),
            buyer_tax_id: "47-9998887".into(),
            kind: ExemptionKind::Resale,
            states: vec!["NE".into()],
            valid_from: NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            valid_until: NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            description: "Expired Resale Certificate".into(),
        })
        .unwrap();

    let mut inv_us = TaxInvoice {
        invoice_id: "US-NEG-01".into(),
        company: CompanyCode::from("US01"),
        series: "US".into(),
        folio: "99".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 15, 12, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: us_seller(),
        buyer: PartyTaxInfo {
            legal_name: "Expired Cert Buyer".into(),
            tax_id: "47-9998887".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "100 Main St".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: Some("NE-EXPIRED-2025".into()),
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "WIRE".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("PART-1"),
            description: "Bracket".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "TAXABLE".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    assert!(us_pack.calculate_tax(&mut inv_us).is_err());

    // 2. DE: Malformed EU VAT ID must be rejected for EU reverse charge
    let de_pack = DeEuCompliancePack::default();
    let mut bad_eu = TaxInvoice {
        invoice_id: "DE-BAD-VAT-1".into(),
        company: CompanyCode::from("DE01"),
        series: "EU".into(),
        folio: "99".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 15, 12, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: de_seller(),
        buyer: PartyTaxInfo {
            legal_name: "Bad VAT SAS".into(),
            tax_id: "DE123456789".into(), // Wrong country prefix for FR!
            country_iso2: "FR".into(),
            postal_code: "75001".into(),
            state: String::new(),
            city: "Paris".into(),
            street: "1 Rue Test".into(),
            tax_regime: None,
            email: Some("ap@badvat.example".into()),
            electronic_address: Some("ap@badvat.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("PO-1".into()),
        export_code: None,
        lines: inv_us.lines.clone(),
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    assert!(de_pack.calculate_tax(&mut bad_eu).is_err());

    // 3. MX: CreditNote (TipoDeComprobante="E") + generic XEXX010101000 direct export validated by xmllint
    let mx_pack = MxCfdiPack::new();
    let mut mx_cn = TaxInvoice {
        invoice_id: "MX-NC-2026-0001".into(),
        company: CompanyCode::from("MX01"),
        series: "NC".into(),
        folio: "1".into(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: dt(2026, 6, 23, 10, 15, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 6, 23).unwrap(),
        currency: Currency::USD,
        fx_rate_to_functional: dec("17.5000"),
        seller: mx_seller(),
        buyer: PartyTaxInfo {
            legal_name: "ACME ROBOTICS CORP".into(),
            tax_id: "XEXX010101000".into(),
            country_iso2: "US".into(),
            postal_code: "78701".into(),
            state: "TX".into(),
            city: "Austin".into(),
            street: "500 Congress Ave".into(),
            tax_regime: Some("616".into()),
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Nota de credito".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("S01".into()),
        export_code: Some("02".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("BOLT-M8-SS"),
            description: "Devolucion tornillos acero inoxidable M8".into(),
            quantity: dec("100"),
            unit: Unit::Ea,
            unit_price: dec("1.50"),
            line_total: Decimal::ZERO,
            commodity_code: Some("31161500".into()),
            tax_category: "02".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let cn_art = mx_pack.generate_einvoice(&mx_cn).unwrap();
    let cn_xml = String::from_utf8(cn_art.content.clone()).unwrap();
    assert!(cn_xml.contains("TipoDeComprobante=\"E\""));
    assert!(cn_xml.contains("Rfc=\"XEXX010101000\""));
    assert!(
        cn_art.validation.as_ref().unwrap().valid,
        "MX CreditNote export failed xmllint: {:?}",
        cn_art.validation.as_ref().unwrap().errors
    );

    // 4. MX: Invalid RFC fails catalog validation cleanly
    mx_cn.seller.tax_id = "BAD-RFC".into();
    assert!(mx_pack.calculate_tax(&mut mx_cn).is_err());
}
