use super::*;

#[test]
fn fr_domestic_tva_and_eu_reverse_charge_facturx_cii_validated_by_real_xmllint() {
    // Verify French SIREN / SIRET / TVA validators
    assert_eq!(validate_siren("732829320").unwrap(), "732829320");
    assert_eq!(validate_siret("73282932000074").unwrap(), "73282932000074");
    assert_eq!(
        validate_fr_vat_id("FR44732829320").unwrap(),
        ("FR44732829320".into(), "732829320".into())
    );
    assert!(
        validate_siren("732829321").is_err(),
        "bad Luhn SIREN must fail"
    );
    assert!(
        validate_siret("73282932000075").is_err(),
        "bad Luhn SIRET must fail"
    );
    assert!(
        validate_fr_vat_id("FR99732829320").is_err(),
        "bad mod-97 TVA key must fail"
    );

    let pack = FrFacturXPack::default();

    // 1. French Domestic B2B Invoice with mixed 20% standard, 10% intermediate, and 5.5% reduced TVA
    let mut fr_domestic = TaxInvoice {
        invoice_id: "FAC-FR-2026-0101".into(),
        company: CompanyCode::new("FR01"),
        series: "FAC".into(),
        folio: "0101".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 5, 10, 9, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 6, 9).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: fr_seller(),
        buyer: fr_buyer(),
        payment_terms: "Reglement par virement SEPA a 30 jours fin de mois".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("CHORUS-PRO-2026-88".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("ACTUATOR-FR-20"),
                description: "Actionneur industriel haute precision".into(),
                quantity: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("500.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: dec("0.20"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("MAINT-RENOV-10"),
                description: "Prestation travaux intermediaires (TVA 10%)".into(),
                quantity: dec("2"),
                unit: Unit::Hr,
                unit_price: dec("150.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S10".into(),
                tax_rate: dec("0.10"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 3,
                part_id: PartId::new("MANUAL-TECH-55"),
                description: "Manuel technique imprime (TVA 5.5%)".into(),
                quantity: dec("10"),
                unit: Unit::Ea,
                unit_price: dec("20.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "REDUCED".into(),
                tax_rate: dec("0.055"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("BC-LYON-7741".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    // Expected: 2000*0.20 = 400.00; 300*0.10 = 30.00; 200*0.055 = 11.00 -> subtotal 2500.00, tax 441.00, total 2941.00
    let calc = pack.calculate_tax(&mut fr_domestic).unwrap();
    assert_eq!(calc.jurisdiction, "FR");
    assert_eq!(fr_domestic.subtotal, dec("2500.00"));
    assert_eq!(fr_domestic.tax_total, dec("441.00"));
    assert_eq!(fr_domestic.grand_total, dec("2941.00"));

    let fr_art = pack.generate_einvoice(&fr_domestic).unwrap();
    let report = fr_art.validation.as_ref().unwrap();
    assert!(
        report.valid,
        "FR domestic Factur-X CII failed validation: {:?}",
        report.errors
    );
    assert!(
        report
            .validator
            .contains("CrossIndustryInvoice_100pD16B.xsd")
    );
    assert!(report.validator.contains("Factur-X_EN16931.xsd"));

    let xml = String::from_utf8(fr_art.content.clone()).unwrap();
    assert!(xml.contains("<rsm:CrossIndustryInvoice"));
    assert!(xml.contains("<ram:ID>urn:cen.eu:en16931:2017</ram:ID>"));
    assert!(xml.contains("<ram:ID schemeID=\"0002\">732829320</ram:ID>"));
    assert!(xml.contains("<ram:RateApplicablePercent>20.00</ram:RateApplicablePercent>"));
    assert!(xml.contains("<ram:RateApplicablePercent>10.00</ram:RateApplicablePercent>"));
    assert!(xml.contains("<ram:RateApplicablePercent>5.50</ram:RateApplicablePercent>"));
    assert!(xml.contains("<ram:GrandTotalAmount>2941.00</ram:GrandTotalAmount>"));

    // Also test Extended profile URN
    let ext_art = pack
        .generate_einvoice_with_profile(&fr_domestic, FacturXProfile::Extended)
        .unwrap();
    assert!(ext_art.validation.as_ref().unwrap().valid);
    let ext_xml = String::from_utf8(ext_art.content).unwrap();
    assert!(ext_xml.contains("urn:cen.eu:en16931:2017#conformant#urn:factur-x.eu:1p0:extended"));

    // 2. FR -> DE EU Intra-Community B2B Reverse Charge (AE, 0% TVA)
    let mut fr_to_de = fr_domestic.clone();
    fr_to_de.invoice_id = "FAC-FR-DE-2026-0201".into();
    fr_to_de.buyer = de_buyer();
    let rc_calc = pack.calculate_tax(&mut fr_to_de).unwrap();
    assert_eq!(rc_calc.jurisdiction, "FR-EU-RC-DE");
    assert_eq!(rc_calc.total_tax, dec("0.00"));
    assert!(rc_calc.breakdown[0].reverse_charge);
    assert_eq!(rc_calc.breakdown[0].category, "AE");

    let rc_art = pack.generate_einvoice(&fr_to_de).unwrap();
    assert!(
        rc_art.validation.as_ref().unwrap().valid,
        "FR->DE reverse charge Factur-X failed: {:?}",
        rc_art.validation
    );
    let rc_xml = String::from_utf8(rc_art.content).unwrap();
    assert!(rc_xml.contains("<ram:CategoryCode>AE</ram:CategoryCode>"));
    assert!(rc_xml.contains("<ram:ExemptionReasonCode>VATEX-EU-AE</ram:ExemptionReasonCode>"));
    assert!(rc_xml.contains("<ram:ID schemeID=\"VA\">DE298765432</ram:ID>"));

    // 3. FR -> US Non-EU Export (G, 0% TVA)
    let mut fr_to_us = fr_domestic.clone();
    fr_to_us.invoice_id = "FAC-FR-US-2026-0301".into();
    fr_to_us.buyer = us_buyer();
    let exp_art = pack.generate_einvoice(&fr_to_us).unwrap();
    assert!(exp_art.validation.as_ref().unwrap().valid);
    let exp_xml = String::from_utf8(exp_art.content).unwrap();
    assert!(exp_xml.contains("<ram:CategoryCode>G</ram:CategoryCode>"));
    assert!(exp_xml.contains("<ram:ExemptionReasonCode>VATEX-EU-G</ram:ExemptionReasonCode>"));

    // 4. Negative tamper tests on Factur-X CII XML
    let bad_math_xml = xml.replacen(
        "<ram:GrandTotalAmount>2941.00</ram:GrandTotalAmount>",
        "<ram:GrandTotalAmount>9999.99</ram:GrandTotalAmount>",
        1,
    );
    let bad_math_report = pack
        .validate_artifact(&ComplianceArtifact {
            content: bad_math_xml.into_bytes(),
            ..fr_art.clone()
        })
        .unwrap();
    assert!(!bad_math_report.valid);
    assert!(
        bad_math_report
            .errors
            .iter()
            .any(|e| e.contains("BR-CO-15"))
    );

    let bad_xsd_xml = xml.replacen(
        "<ram:TypeCode>380</ram:TypeCode>",
        "<ram:TypeCode>380</ram:TypeCode><ram:BogusNode>FAIL</ram:BogusNode>",
        1,
    );
    let bad_xsd_report = pack
        .validate_artifact(&ComplianceArtifact {
            content: bad_xsd_xml.into_bytes(),
            ..fr_art
        })
        .unwrap();
    assert!(!bad_xsd_report.valid);
    assert!(
        bad_xsd_report
            .errors
            .iter()
            .any(|e| e.contains("CII-D16B-XSD") || e.contains("Factur-X-EN16931-XSD"))
    );
}

#[test]
fn fr_dgfip_18_column_fec_export_and_negative_validation() {
    let pack = FrFacturXPack::default();
    let co = CompanyCode::new("FR01");

    let je_sale = JournalEntry {
        id: "VE-2026-0001".into(),
        company: co.clone(),
        posting_date: NaiveDate::from_ymd_opt(2026, 5, 10).unwrap(),
        document_date: NaiveDate::from_ymd_opt(2026, 5, 10).unwrap(),
        period: FiscalPeriod::from_date(NaiveDate::from_ymd_opt(2026, 5, 10).unwrap()),
        reference: "FAC-FR-2026-0101".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(
                "411000",
                dec("2400.00"),
                Currency::EUR,
                "Facture client Lyon",
            ),
            JournalLine::credit(
                "701000",
                dec("2000.00"),
                Currency::EUR,
                "Vente actionneurs CNC",
            ),
            JournalLine::credit("445710", dec("400.00"), Currency::EUR, "TVA collectee 20%"),
        ],
        posted_by: "compta@bomcad-fr.example".into(),
    };

    let je_bank = JournalEntry {
        id: "BQ-2026-0001".into(),
        company: co.clone(),
        posting_date: NaiveDate::from_ymd_opt(2026, 5, 25).unwrap(),
        document_date: NaiveDate::from_ymd_opt(2026, 5, 25).unwrap(),
        period: FiscalPeriod::from_date(NaiveDate::from_ymd_opt(2026, 5, 25).unwrap()),
        reference: "VIR-SEPA-20260525".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(
                "512000",
                dec("2400.00"),
                Currency::EUR,
                "Encaissement SEPA Lyon",
            ),
            JournalLine::credit(
                "411000",
                dec("2400.00"),
                Currency::EUR,
                "Reglement FAC-FR-2026-0101",
            ),
        ],
        posted_by: "compta@bomcad-fr.example".into(),
    };

    // Multi-currency USD supplier invoice -> EUR functional currency (Montantdevise + Idevise populated)
    let je_fx_purchase = JournalEntry {
        id: "AC-2026-0001".into(),
        company: co.clone(),
        posting_date: NaiveDate::from_ymd_opt(2026, 6, 2).unwrap(),
        document_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
        period: FiscalPeriod::from_date(NaiveDate::from_ymd_opt(2026, 6, 2).unwrap()),
        reference: "PO-US-8810".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(
                "601000",
                dec("1000.00"),
                Currency::USD,
                "Achat capteurs USD",
            )
            .with_functional(Currency::EUR, dec("0.92")),
            JournalLine::credit("401000", dec("1000.00"), Currency::USD, "Fournisseur US")
                .with_functional(Currency::EUR, dec("0.92")),
        ],
        posted_by: "compta@bomcad-fr.example".into(),
    };

    let mut account_labels = BTreeMap::new();
    account_labels.insert("411000".into(), "Clients".into());
    account_labels.insert("401000".into(), "Fournisseurs".into());
    account_labels.insert("445710".into(), "TVA collectee".into());
    account_labels.insert("512000".into(), "Banque Credit Agricole".into());
    account_labels.insert("601000".into(), "Achats matieres premieres".into());
    account_labels.insert("701000".into(), "Ventes de produits finis".into());

    let mut entry_metadata = BTreeMap::new();
    entry_metadata.insert(
        "VE-2026-0001".into(),
        FecJournalMetadata {
            journal_code: "VE".into(),
            journal_lib: "Journal des ventes".into(),
            comp_aux_num: Some("CLI-LYON-01".into()),
            comp_aux_lib: Some("Aeronautique Lyon Composants SAS".into()),
            ecriture_let: Some("AA".into()),
            date_let: Some(NaiveDate::from_ymd_opt(2026, 5, 25).unwrap()),
            valid_date: Some(NaiveDate::from_ymd_opt(2026, 5, 10).unwrap()),
        },
    );
    entry_metadata.insert(
        "BQ-2026-0001".into(),
        FecJournalMetadata {
            journal_code: "BQ".into(),
            journal_lib: "Journal de banque".into(),
            comp_aux_num: Some("CLI-LYON-01".into()),
            comp_aux_lib: Some("Aeronautique Lyon Composants SAS".into()),
            ecriture_let: Some("AA".into()),
            date_let: Some(NaiveDate::from_ymd_opt(2026, 5, 25).unwrap()),
            valid_date: Some(NaiveDate::from_ymd_opt(2026, 5, 25).unwrap()),
        },
    );

    let bundle = pack
        .generate_fec_export(&FecExportRequest {
            company: co,
            siren: "732829320".into(),
            closing_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            account_labels,
            entry_metadata,
            journal_entries: vec![je_sale, je_bank, je_fx_purchase],
        })
        .unwrap();

    assert_eq!(bundle.filename, "732829320FEC20261231.txt");
    assert_eq!(bundle.entry_count, 3);
    assert_eq!(bundle.line_count, 7);
    assert!(
        bundle.validation.valid,
        "FEC validation failed: {:?}",
        bundle.validation.errors
    );

    let mut lines = bundle.content.lines();
    let header = lines.next().unwrap();
    assert_eq!(header, FEC_HEADERS.join("|"));
    assert_eq!(header.split('|').count(), 18);

    // Check comma decimal formatting, YYYYMMDD dates, sequential EcritureNum, and foreign currency columns
    assert!(
        bundle
            .content
            .contains("|000001|20260510|411000|Clients|CLI-LYON-01|")
    );
    assert!(
        bundle
            .content
            .contains("|2400,00|0,00|AA|20260525|20260510||")
    );
    assert!(
        bundle
            .content
            .contains("|920,00|0,00|||20260602|1000,00|USD")
    );

    // Also validate through CompliancePack::validate_artifact dispatch
    let fec_artifact = ComplianceArtifact {
        format: "fr-fec-txt".into(),
        filename: bundle.filename.clone(),
        mime_type: "text/plain".into(),
        content: bundle.content.as_bytes().to_vec(),
        fiscal_uuid: None,
        digital_signature: None,
        validation: None,
    };
    assert!(pack.validate_artifact(&fec_artifact).unwrap().valid);

    // Negative FEC tests:
    // 1. Unbalanced EcritureNum
    let unbalanced = bundle.content.replacen("|400,00|", "|399,00|", 1);
    let rep_unbal = validate_fec_export(&bundle.filename, &unbalanced);
    assert!(!rep_unbal.valid);
    assert!(rep_unbal.errors.iter().any(|e| e.contains("FEC-Balance")));

    // 2. Dot decimal separator instead of French comma
    let dot_decimal = bundle.content.replacen("|2400,00|", "|2400.00|", 1);
    let rep_dot = validate_fec_export(&bundle.filename, &dot_decimal);
    assert!(!rep_dot.valid);
    assert!(rep_dot.errors.iter().any(|e| e.contains("comma decimal")));

    // 3. Invalid filename (not matching <SIREN>FEC<YYYYMMDD>.txt)
    let rep_fname = validate_fec_export("bad_export.csv", &bundle.content);
    assert!(!rep_fname.valid);
    assert!(rep_fname.errors.iter().any(|e| e.contains("FEC-Filename")));
}

#[test]
fn fr_facturx_invoice_id_containing_fec_validates_as_cii_xml() {
    // Invoice_id "DEFECT-001" produces filename
    // "DEFECT-001-facturx.xml" which contains the substring "FEC" — must route to
    // Factur-X CII XML validation, never to DGFiP FEC TXT validation.
    let fr_pack = FrFacturXPack::default();
    let mut inv = TaxInvoice {
        invoice_id: "DEFECT-001".into(),
        company: CompanyCode::new("FR01"),
        series: "DEFECT".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 15, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: fr_seller(),
        buyer: fr_buyer(),
        payment_terms: "Net 30 jours".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("PO-DEFECT-001".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("FR-PART-01"),
            description: "Precision Spindle Replacement".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("500.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: dec("0.20"),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-DEFECT-001".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    fr_pack.calculate_tax(&mut inv).unwrap();
    let art = fr_pack
        .generate_einvoice(&inv)
        .expect("DEFECT-001 Factur-X invoice must generate without FEC routing hijack");
    assert_eq!(art.filename, "DEFECT-001-facturx.xml");
    let report = fr_pack.validate_artifact(&art).unwrap();
    assert!(
        report.valid,
        "DEFECT-001-facturx.xml must validate via Factur-X CII, not FEC TXT: {:?}",
        report.errors
    );
    assert!(
        !report.validator.contains("fec"),
        "validator must not be FEC, got {}",
        report.validator
    );
}

#[test]
fn fr_facturx_enforces_br_co_13_to_16_and_supports_dual_currency_tax_total() {
    // (a) Omitting optional <ram:TaxTotalAmount> and tampering GrandTotalAmount/DuePayableAmount=0.01
    //     MUST fail BR-CO-14 & BR-CO-15.
    // (b) Zeroing BasisAmount/CalculatedAmount/TaxBasisTotalAmount/TaxTotalAmount/GrandTotal/DuePayable
    //     while LineTotalAmount=10000.00 MUST fail BR-CO-13 & BR-S-08.
    // (c) Adding a valid second <ram:TaxTotalAmount currencyID="USD">2160.00</ram:TaxTotalAmount>
    //     (BT-111) MUST pass validation cleanly without overwriting BT-110 (EUR).
    let fr_pack = FrFacturXPack::default();
    let mut inv = de_domestic_invoice("FR-P4-02-01", "S", dec("1"), dec("10000.00"));
    inv.company = CompanyCode::new("FR01");
    inv.seller = fr_seller();
    inv.buyer = fr_buyer();
    inv.lines[0].tax_rate = dec("0.20");

    let art = fr_pack
        .generate_einvoice(&inv)
        .expect("generate FR Factur-X");
    assert!(
        art.validation.as_ref().unwrap().valid,
        "baseline FR Factur-X must be valid, got {:?}",
        art.validation.as_ref().unwrap().errors
    );
    let xml = String::from_utf8(art.content.clone()).unwrap();

    // (a) Delete optional <ram:TaxTotalAmount currencyID="EUR">2000.00</ram:TaxTotalAmount>, set Grand/Due=0.01
    assert!(xml.contains("<ram:TaxTotalAmount currencyID=\"EUR\">2000.00</ram:TaxTotalAmount>"));
    let tampered_a = xml
        .replace(
            "        <ram:TaxTotalAmount currencyID=\"EUR\">2000.00</ram:TaxTotalAmount>\n",
            "",
        )
        .replace(
            "<ram:GrandTotalAmount>12000.00</ram:GrandTotalAmount>",
            "<ram:GrandTotalAmount>0.01</ram:GrandTotalAmount>",
        )
        .replace(
            "<ram:DuePayableAmount>12000.00</ram:DuePayableAmount>",
            "<ram:DuePayableAmount>0.01</ram:DuePayableAmount>",
        );
    assert!(!tampered_a.contains("<ram:TaxTotalAmount"));
    let rep_a = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_a.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_a.valid,
        "omitted TaxTotalAmount with tampered GrandTotal/DuePayable MUST be rejected"
    );
    assert!(
        rep_a.errors.iter().any(|e| e.contains("BR-CO-14")),
        "expected BR-CO-14 error, got {:?}",
        rep_a.errors
    );
    assert!(
        rep_a.errors.iter().any(|e| e.contains("BR-CO-15")),
        "expected BR-CO-15 error, got {:?}",
        rep_a.errors
    );

    // (b) Zero BasisAmount, CalculatedAmount, TaxBasisTotalAmount, TaxTotalAmount, GrandTotal, DuePayable
    //     while LineTotalAmount remains 10000.00
    let tampered_b = xml
        .replace(
            "<ram:CalculatedAmount>2000.00</ram:CalculatedAmount>",
            "<ram:CalculatedAmount>0.00</ram:CalculatedAmount>",
        )
        .replace(
            "<ram:BasisAmount>10000.00</ram:BasisAmount>",
            "<ram:BasisAmount>0.00</ram:BasisAmount>",
        )
        .replace(
            "<ram:TaxBasisTotalAmount>10000.00</ram:TaxBasisTotalAmount>",
            "<ram:TaxBasisTotalAmount>0.00</ram:TaxBasisTotalAmount>",
        )
        .replace(
            "<ram:TaxTotalAmount currencyID=\"EUR\">2000.00</ram:TaxTotalAmount>",
            "<ram:TaxTotalAmount currencyID=\"EUR\">0.00</ram:TaxTotalAmount>",
        )
        .replace(
            "<ram:GrandTotalAmount>12000.00</ram:GrandTotalAmount>",
            "<ram:GrandTotalAmount>0.00</ram:GrandTotalAmount>",
        )
        .replace(
            "<ram:DuePayableAmount>12000.00</ram:DuePayableAmount>",
            "<ram:DuePayableAmount>0.00</ram:DuePayableAmount>",
        );
    let rep_b = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_b.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(!rep_b.valid, "zeroed TaxBasisTotalAmount MUST be rejected");
    assert!(
        rep_b.errors.iter().any(|e| e.contains("BR-CO-13")),
        "expected BR-CO-13 error, got {:?}",
        rep_b.errors
    );
    assert!(
        rep_b.errors.iter().any(|e| e.contains("BR-S-08")),
        "expected BR-S-08 error, got {:?}",
        rep_b.errors
    );

    // (c) Valid dual-currency TaxTotalAmount (BT-110 EUR + BT-111 USD) MUST pass!
    let dual_ccy = xml.replacen(
        "<ram:TaxTotalAmount currencyID=\"EUR\">2000.00</ram:TaxTotalAmount>",
        "<ram:TaxTotalAmount currencyID=\"EUR\">2000.00</ram:TaxTotalAmount>\n        <ram:TaxTotalAmount currencyID=\"USD\">2160.00</ram:TaxTotalAmount>",
        1,
    );
    assert!(
        dual_ccy.contains("<ram:TaxTotalAmount currencyID=\"USD\">2160.00</ram:TaxTotalAmount>")
    );
    let rep_c = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: dual_ccy.into_bytes(),
            ..art
        })
        .unwrap();
    assert!(
        rep_c.valid,
        "valid dual-currency TaxTotalAmount (BT-110 + BT-111) MUST pass validation, got {:?}",
        rep_c.errors
    );
}

#[test]
fn fr_fec_rejects_subcent_amounts_and_exact_imbalance() {
    // DGFiP FEC validator MUST reject >2 fractional digits (e.g., Debit=100,004 / Credit=100,000)
    // and compare exact Decimal equality without 2dp rounding.
    let header = "JournalCode|JournalLib|EcritureNum|EcritureDate|CompteNum|CompteLib|CompAuxNum|CompAuxLib|PieceRef|PieceDate|EcritureLib|Debit|Credit|EcritureLet|DateLet|ValidDate|Montantdevise|Idevise";
    let subcent_fec = format!(
        "{header}\n\
VE|Ventes|VE0001|20260710|411000|Clients|C01|Client 1|FAC-1|20260710|Facture|100,004|0,00|||20260710||\n\
VE|Ventes|VE0001|20260710|701000|Ventes|||FAC-1|20260710|Facture|0,00|100,000|||20260710||\n"
    );
    let rep = bomcad_compliance::validate_fec_export("732829320FEC20261231.txt", &subcent_fec);
    assert!(
        !rep.valid,
        "FEC with 3dp sub-cent imbalance (100,004 vs 100,000) MUST be rejected"
    );
    assert!(
        rep.errors.iter().any(|e| e.contains("2 fractional digits")),
        "expected max 2 fractional digits error, got {:?}",
        rep.errors
    );

    // Valid exact 2dp balanced FEC still passes cleanly.
    let ok_fec = format!(
        "{header}\n\
VE|Ventes|VE0001|20260710|411000|Clients|C01|Client 1|FAC-1|20260710|Facture|100,00|0,00|||20260710||\n\
VE|Ventes|VE0001|20260710|701000|Ventes|||FAC-1|20260710|Facture|0,00|100,00|||20260710||\n"
    );
    let ok_rep = bomcad_compliance::validate_fec_export("732829320FEC20261231.txt", &ok_fec);
    assert!(
        ok_rep.valid,
        "valid exact 2dp balanced FEC must pass, got {:?}",
        ok_rep.errors
    );
}

#[test]
fn fr_facturx_enforces_br_cl_18_allowlist_and_ae_buyer_eu_vat_format() {
    let fr_pack = FrFacturXPack::default();
    let de_buyer = PartyTaxInfo {
        legal_name: "Berlin Robotics GmbH".into(),
        tax_id: "DE123456789".into(),
        country_iso2: "DE".into(),
        postal_code: "10115".into(),
        state: "BE".into(),
        city: "Berlin".into(),
        street: "Chausseestr 10".into(),
        tax_regime: None,
        email: Some("ap@berlin-robotics.de".into()),
        electronic_address: Some("DE123456789".into()),
        electronic_scheme: Some("9930".into()),
        exemption_certificate: None,
    };
    let inv = TaxInvoice {
        invoice_id: "FR-P6-04-01".into(),
        company: CompanyCode::new("FR01"),
        series: "FR".into(),
        folio: "6041".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 15, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 14).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: fr_seller(),
        buyer: de_buyer.clone(), // DE EU buyer (valid DE VAT ID)
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "30".into(),
        buyer_reference: Some("FR-P6-REF".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("P-FR-6"),
            description: "Machined Plate".into(),
            quantity: Decimal::from(2),
            unit: Unit::Ea,
            unit_price: Decimal::new(50000, 2),
            line_total: Decimal::new(100000, 2),
            commodity_code: None,
            tax_category: "AE".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::new(100000, 2),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::new(100000, 2),
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let art = fr_pack
        .generate_einvoice(&inv)
        .expect("generate valid FR->DE AE Factur-X");
    assert!(
        art.validation.as_ref().unwrap().valid,
        "valid FR->DE AE Factur-X must pass, got {:?}",
        art.validation.as_ref().unwrap().errors
    );
    let xml = String::from_utf8(art.content.clone()).unwrap();

    // (1) Replace CategoryCode AE -> BOGUS across both line and header -> MUST be rejected with [BR-CL-18]!
    let bogus_xml = xml.replace(
        "<ram:CategoryCode>AE</ram:CategoryCode>",
        "<ram:CategoryCode>BOGUS</ram:CategoryCode>",
    );
    let rep_bogus = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: bogus_xml.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_bogus.valid,
        "FR Factur-X with CategoryCode='BOGUS' MUST be rejected"
    );
    assert!(
        rep_bogus.errors.iter().any(|e| e.contains("[BR-CL-18]")),
        "expected [BR-CL-18] error for bogus CategoryCode, got {:?}",
        rep_bogus.errors
    );

    // (2) Replace valid buyer DE VAT ID with malformed "NOT-A-VAT" on CategoryCode="AE" -> MUST fail [BR-AE-VAT]!
    let buyer_vat = de_buyer.tax_id;
    let bad_vat_xml = xml.replacen(
        &format!("<ram:ID schemeID=\"VA\">{buyer_vat}</ram:ID>"),
        "<ram:ID schemeID=\"VA\">NOT-A-VAT</ram:ID>",
        1,
    );
    let rep_bad_vat = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: bad_vat_xml.into_bytes(),
            ..art
        })
        .unwrap();
    assert!(
        !rep_bad_vat.valid,
        "FR Factur-X AE with invalid EU buyer VAT ID 'NOT-A-VAT' MUST be rejected"
    );
    assert!(
        rep_bad_vat.errors.iter().any(|e| e.contains("[BR-AE-VAT]")),
        "expected [BR-AE-VAT] error for malformed buyer EU VAT, got {:?}",
        rep_bad_vat.errors
    );
}

#[test]
fn fr_alphanumeric_vat_check_key_and_fec_date_journal_invariants() {
    // 1. Official DGFiP alphanumeric French VAT check-key formula ("nouvelle clé"):
    //    - FRK7399859412: letter+digit valid vector
    //    - FR4Z123456782: digit+letter valid vector
    //    - FRAJ732829320: letter+letter valid vector (SIREN 732829320, s=258, (732829320+1+23)%11==5==258%11)
    assert_eq!(
        validate_fr_vat_id("FRK7399859412").expect("valid letter+digit FR VAT"),
        ("FRK7399859412".to_string(), "399859412".to_string())
    );
    assert_eq!(
        validate_fr_vat_id("FR 4Z 123 456 782").expect("valid digit+letter FR VAT"),
        ("FR4Z123456782".to_string(), "123456782".to_string())
    );
    assert_eq!(
        validate_fr_vat_id("FRAJ732829320").expect("valid letter+letter FR VAT"),
        ("FRAJ732829320".to_string(), "732829320".to_string())
    );

    // Invalid alphanumeric check keys MUST be rejected (not bypassed!).
    for bad in [
        "FRK8399859412",
        "FR4Y123456782",
        "FRAK732829320",
        "FRAA732829320",
        "FRIO334175221",
    ] {
        assert!(
            validate_fr_vat_id(bad).is_err(),
            "invalid alphanumeric FR VAT '{bad}' MUST be rejected by DGFiP check-key formula"
        );
    }

    // 2. FEC invariants: EcritureDate <= filename closing date AND consistent JournalCode + EcritureDate per EcritureNum.
    let header = FEC_HEADERS.join("|");
    let valid_fec = format!(
        "{header}\n\
         VE|Journal Ventes|VE-2026-0001|20261231|411000|Clients|C01|Client SAS|FAC-1|20261231|Vente|1200,00|0,00|||20261231||\n\
         VE|Journal Ventes|VE-2026-0001|20261231|707000|Ventes|||FAC-1|20261231|Vente|0,00|1200,00|||20261231||\n"
    );
    assert!(
        validate_fec_export("732829320FEC20261231.txt", &valid_fec).valid,
        "valid FEC up to closing date must pass"
    );

    // 2a. EcritureDate > closing date (20270102 > 20261231) MUST FAIL!
    let post_close_fec = format!(
        "{header}\n\
         VE|Journal Ventes|VE-2027-0001|20270102|411000|Clients|C01|Client SAS|FAC-2|20270102|Vente|500,00|0,00|||20270102||\n\
         VE|Journal Ventes|VE-2027-0001|20270102|707000|Ventes|||FAC-2|20270102|Vente|0,00|500,00|||20270102||\n"
    );
    let rep_post = validate_fec_export("732829320FEC20261231.txt", &post_close_fec);
    assert!(
        !rep_post.valid,
        "FEC row with EcritureDate > closing date MUST be rejected"
    );
    assert!(
        rep_post
            .errors
            .iter()
            .any(|e| e.contains("exceeds FEC closing date")),
        "expected closing date error, got {:?}",
        rep_post.errors
    );

    // 2b. Inconsistent JournalCode within same EcritureNum MUST FAIL!
    let mixed_journal_fec = format!(
        "{header}\n\
         VE|Journal Ventes|VE-2026-0001|20260615|411000|Clients|C01|Client SAS|FAC-1|20260615|Vente|1200,00|0,00|||20260615||\n\
         BQ|Journal Banque|VE-2026-0001|20260615|707000|Ventes|||FAC-1|20260615|Vente|0,00|1200,00|||20260615||\n"
    );
    let rep_journal = validate_fec_export("732829320FEC20261231.txt", &mixed_journal_fec);
    assert!(
        !rep_journal.valid,
        "FEC entry with mixed JournalCode across same EcritureNum MUST be rejected"
    );
    assert!(
        rep_journal
            .errors
            .iter()
            .any(|e| e.contains("inconsistent JournalCode")),
        "expected inconsistent JournalCode error, got {:?}",
        rep_journal.errors
    );

    // 2c. Inconsistent EcritureDate within same EcritureNum MUST FAIL!
    let mixed_date_fec = format!(
        "{header}\n\
         VE|Journal Ventes|VE-2026-0001|20260615|411000|Clients|C01|Client SAS|FAC-1|20260615|Vente|1200,00|0,00|||20260615||\n\
         VE|Journal Ventes|VE-2026-0001|20260616|707000|Ventes|||FAC-1|20260615|Vente|0,00|1200,00|||20260616||\n"
    );
    let rep_date = validate_fec_export("732829320FEC20261231.txt", &mixed_date_fec);
    assert!(
        !rep_date.valid,
        "FEC entry with mixed EcritureDate across same EcritureNum MUST be rejected"
    );
    assert!(
        rep_date
            .errors
            .iter()
            .any(|e| e.contains("inconsistent EcritureDate")),
        "expected inconsistent EcritureDate error, got {:?}",
        rep_date.errors
    );
}
