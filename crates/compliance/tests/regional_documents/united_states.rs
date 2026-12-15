use super::*;

#[test]
fn us_tax_validator_rejects_negative_breakdown_rates_and_amounts() {
    // Replacing UsSalesTaxArtifact.breakdown with offsetting positive/negative lines
    // (+57.00 @ 0.055 and -50.00 @ -0.50, summing to 7.00) and recomputing sha256_digest
    // MUST fail UsSalesTaxPack::validate_artifact.
    use bomcad_compliance::{NexusType, StateNexus, UsSalesTaxArtifact};
    use bomcad_erp_core::TaxBreakdownLine;
    use sha2::{Digest, Sha256};

    let mut nexus = NexusConfig::new();
    nexus
        .add_nexus(StateNexus {
            state: "NE".into(),
            nexus_type: NexusType::Physical,
            registration_id: "NE-REG-2026-001".into(),
            effective_from: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            effective_until: None,
        })
        .unwrap();
    let us_pack = UsSalesTaxPack::with_default_rates(nexus);

    let seller = PartyTaxInfo {
        legal_name: "BOMCAD Manufacturing Inc.".into(),
        tax_id: "47-1234567".into(),
        country_iso2: "US".into(),
        postal_code: "68102".into(),
        state: "NE".into(),
        city: "Omaha".into(),
        street: "1200 Farnam St".into(),
        tax_regime: None,
        email: Some("tax@bomcad-us.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    };
    let inv = TaxInvoice {
        invoice_id: "US-P3-13-01".into(),
        company: CompanyCode::new("US01"),
        series: "US".into(),
        folio: "1301".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller,
        buyer: us_buyer(),
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "ACH".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("US-PART-01"),
            description: "CNC Bracket".into(),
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

    let art = us_pack
        .generate_einvoice(&inv)
        .expect("generate valid US artifact");
    assert!(art.validation.as_ref().unwrap().valid);

    let mut parsed: UsSalesTaxArtifact = serde_json::from_slice(&art.content).unwrap();
    let orig_tax_total = parsed.tax_total; // 7.00 (Omaha NE 5.5% state + 1.5% city)
    assert_eq!(orig_tax_total, dec("7.00"));

    // Replace breakdown with offsetting +57.00 @ 0.055 and -50.00 @ -0.50 (sum == 7.00)
    parsed.breakdown = vec![
        TaxBreakdownLine {
            jurisdiction: "US-NE".into(),
            tax_type: "STATE_SALES_TAX".into(),
            category: "TAXABLE".into(),
            taxable_base: dec("100.00"),
            rate: dec("0.055"),
            amount: dec("57.00"),
            reverse_charge: false,
        },
        TaxBreakdownLine {
            jurisdiction: "US-NE-OFFSET".into(),
            tax_type: "CITY_SALES_TAX".into(),
            category: "TAXABLE".into(),
            taxable_base: dec("100.00"),
            rate: dec("-0.50"),
            amount: dec("-50.00"),
            reverse_charge: false,
        },
    ];
    parsed.sha256_digest.clear();
    let canonical = serde_json::to_vec(&parsed).unwrap();
    parsed.sha256_digest = Sha256::digest(&canonical)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let tampered_art = ComplianceArtifact {
        content: serde_json::to_vec_pretty(&parsed).unwrap(),
        ..art.clone()
    };
    let rep = us_pack.validate_artifact(&tampered_art).unwrap();
    assert!(
        !rep.valid,
        "offsetting negative US breakdown lines MUST be rejected"
    );
    assert!(
        rep.errors.iter().any(|e| e.contains("negative tax rate")),
        "expected negative tax rate error, got {:?}",
        rep.errors
    );
    assert!(
        rep.errors.iter().any(|e| e.contains("negative tax amount")),
        "expected negative tax amount error, got {:?}",
        rep.errors
    );

    // Also verify negative taxable_base is rejected even with valid SHA-256 digest.
    let mut neg_base: UsSalesTaxArtifact = serde_json::from_slice(&art.content).unwrap();
    neg_base.breakdown[0].taxable_base = dec("-100.00");
    neg_base.sha256_digest.clear();
    let canonical2 = serde_json::to_vec(&neg_base).unwrap();
    neg_base.sha256_digest = Sha256::digest(&canonical2)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let rep2 = us_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&neg_base).unwrap(),
            ..art
        })
        .unwrap();
    assert!(!rep2.valid, "negative taxable_base MUST be rejected");
    assert!(
        rep2.errors
            .iter()
            .any(|e| e.contains("negative taxable_base")),
        "expected negative taxable_base error, got {:?}",
        rep2.errors
    );
}

#[test]
fn us_sales_tax_credit_note_nets_filing_return_and_round_trips() {
    use bomcad_compliance::{NexusType, StateNexus, UsSalesTaxArtifact};

    let mut nexus = NexusConfig::new();
    nexus
        .add_nexus(StateNexus {
            state: "NE".into(),
            nexus_type: NexusType::Physical,
            registration_id: "NE-101-889900".into(),
            effective_from: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            effective_until: None,
        })
        .unwrap();
    let pack = UsSalesTaxPack::with_default_rates(nexus);

    let mk_us_inv =
        |id: &str, kind: InvoiceKind, qty: Decimal, state: &str, country: &str| TaxInvoice {
            invoice_id: id.into(),
            company: CompanyCode::from("US01"),
            series: "US".into(),
            folio: "001".into(),
            kind,
            issue_datetime: dt(2026, 7, 10, 12, 0, 0),
            due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            seller: PartyTaxInfo {
                legal_name: "BOMCAD Manufacturing Inc.".into(),
                tax_id: "47-1234567".into(),
                country_iso2: "US".into(),
                postal_code: "68102".into(),
                state: "NE".into(),
                city: "Omaha".into(),
                street: "1200 Industrial Pkwy".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            buyer: PartyTaxInfo {
                legal_name: "Midwest Robotics LLC".into(),
                tax_id: "47-7654321".into(),
                country_iso2: country.into(),
                postal_code: if state == "NE" { "68114" } else { "98101" }.into(),
                state: state.into(),
                city: if state == "NE" { "Omaha" } else { "Seattle" }.into(),
                street: "500 Dodge St".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            payment_terms: "Net 30".into(),
            payment_method: "ACH".into(),
            payment_form: "30".into(),
            buyer_reference: None,
            export_code: None,
            lines: vec![
                TaxInvoiceLine {
                    line_no: 1,
                    part_id: PartId::from("FRAME-CNC"),
                    description: "CNC Frame".into(),
                    quantity: qty,
                    unit: Unit::Ea,
                    unit_price: dec("5000.00"),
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
                    part_id: PartId::from("FREIGHT-01"),
                    description: "Freight".into(),
                    quantity: qty,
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
            reference_po: None,
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };

    // 1. Standard sale + matching positive-magnitude CreditNote in Omaha, NE (7% = 5.5% state + 1.5% city).
    let mut sale = mk_us_inv("US-SALE-1", InvoiceKind::Standard, dec("1"), "NE", "US");
    pack.calculate_tax(&mut sale).unwrap();
    assert_eq!(sale.subtotal, dec("5200.00"));
    assert_eq!(sale.tax_total, dec("364.00"));
    let sale_art = pack.generate_einvoice(&sale).unwrap();
    assert!(sale_art.validation.as_ref().unwrap().valid);
    let sale_parsed: UsSalesTaxArtifact = serde_json::from_slice(&sale_art.content).unwrap();
    assert_eq!(sale_parsed.invoice_kind, InvoiceKind::Standard);

    let mut cn_pos = mk_us_inv("US-CN-1", InvoiceKind::CreditNote, dec("1"), "NE", "US");
    pack.calculate_tax(&mut cn_pos).unwrap();
    assert_eq!(cn_pos.subtotal, dec("5200.00"));
    assert_eq!(cn_pos.tax_total, dec("364.00"));
    let cn_pos_art = pack.generate_einvoice(&cn_pos).unwrap();
    assert!(
        cn_pos_art.validation.as_ref().unwrap().valid,
        "positive-magnitude US CreditNote artifact must validate: {:?}",
        cn_pos_art.validation
    );
    let cn_pos_parsed: UsSalesTaxArtifact = serde_json::from_slice(&cn_pos_art.content).unwrap();
    assert_eq!(cn_pos_parsed.invoice_kind, InvoiceKind::CreditNote);

    let ret_pos = pack
        .build_filing_return(
            CompanyCode::from("US01"),
            "2026-07",
            &[sale.clone(), cn_pos],
        )
        .unwrap();
    assert_eq!(ret_pos.total_gross_sales, dec("0.00"));
    assert_eq!(ret_pos.total_exempt_sales, dec("0.00"));
    assert_eq!(ret_pos.total_out_of_nexus_sales, dec("0.00"));
    assert_eq!(ret_pos.total_taxable_sales, dec("0.00"));
    assert_eq!(ret_pos.total_tax_due, dec("0.00"));
    assert_eq!(ret_pos.lines.len(), 1);
    assert_eq!(ret_pos.lines[0].gross_sales, dec("0.00"));
    assert_eq!(ret_pos.lines[0].taxable_sales, dec("0.00"));
    assert_eq!(ret_pos.lines[0].state_tax, dec("0.00"));
    assert_eq!(ret_pos.lines[0].county_tax, dec("0.00"));
    assert_eq!(ret_pos.lines[0].city_tax, dec("0.00"));
    assert_eq!(ret_pos.lines[0].special_tax, dec("0.00"));
    assert_eq!(ret_pos.lines[0].total_tax_due, dec("0.00"));
    assert_eq!(ret_pos.lines[0].invoice_count, 2);

    // 2. CreditNote supplied with negative line quantities normalizes cleanly in calculate_tax
    //    and round-trips through generate_einvoice/validate_artifact AND build_filing_return.
    let mut cn_neg_qty = mk_us_inv(
        "US-CN-NEGQTY",
        InvoiceKind::CreditNote,
        dec("-1"),
        "NE",
        "US",
    );
    pack.calculate_tax(&mut cn_neg_qty).unwrap();
    assert_eq!(cn_neg_qty.subtotal, dec("5200.00"));
    assert_eq!(cn_neg_qty.tax_total, dec("364.00"));
    let cn_neg_art = pack.generate_einvoice(&cn_neg_qty).unwrap();
    assert!(
        cn_neg_art.validation.as_ref().unwrap().valid,
        "negative-qty US CreditNote must normalize and validate: {:?}",
        cn_neg_art.validation
    );
    let ret_neg_qty = pack
        .build_filing_return(
            CompanyCode::from("US01"),
            "2026-07",
            &[sale.clone(), cn_neg_qty],
        )
        .unwrap();
    assert_eq!(ret_neg_qty.total_gross_sales, dec("0.00"));
    assert_eq!(ret_neg_qty.total_taxable_sales, dec("0.00"));
    assert_eq!(ret_neg_qty.total_tax_due, dec("0.00"));

    // 3. Manually negative-signed CreditNote passed directly to build_filing_return must NOT double-negate!
    let mut cn_signed = sale.clone();
    cn_signed.invoice_id = "US-CN-SIGNED".into();
    cn_signed.kind = InvoiceKind::CreditNote;
    cn_signed.subtotal = -sale.subtotal;
    cn_signed.tax_total = -sale.tax_total;
    cn_signed.grand_total = -sale.grand_total;
    for l in &mut cn_signed.lines {
        l.line_total = -l.line_total;
        l.tax_amount = -l.tax_amount;
    }
    let ret_signed = pack
        .build_filing_return(
            CompanyCode::from("US01"),
            "2026-07",
            &[sale.clone(), cn_signed],
        )
        .unwrap();
    assert_eq!(ret_signed.total_gross_sales, dec("0.00"));
    assert_eq!(ret_signed.total_taxable_sales, dec("0.00"));
    assert_eq!(ret_signed.total_tax_due, dec("0.00"));

    // 4. Out-of-nexus and export CreditNotes also net out_of_nexus_sales and exempt_sales to 0.00.
    let mut oon_sale = mk_us_inv("US-OON-1", InvoiceKind::Standard, dec("1"), "WA", "US");
    let mut oon_cn = mk_us_inv("US-OON-CN", InvoiceKind::CreditNote, dec("1"), "WA", "US");
    let mut exp_sale = mk_us_inv("US-EXP-1", InvoiceKind::Standard, dec("1"), "BY", "DE");
    let mut exp_cn = mk_us_inv("US-EXP-CN", InvoiceKind::CreditNote, dec("1"), "BY", "DE");
    pack.calculate_tax(&mut oon_sale).unwrap();
    pack.calculate_tax(&mut oon_cn).unwrap();
    pack.calculate_tax(&mut exp_sale).unwrap();
    pack.calculate_tax(&mut exp_cn).unwrap();
    let ret_all = pack
        .build_filing_return(
            CompanyCode::from("US01"),
            "2026-07",
            &[oon_sale, oon_cn, exp_sale, exp_cn],
        )
        .unwrap();
    assert_eq!(ret_all.total_gross_sales, dec("0.00"));
    assert_eq!(ret_all.total_out_of_nexus_sales, dec("0.00"));
    assert_eq!(ret_all.total_exempt_sales, dec("0.00"));
    assert_eq!(ret_all.total_tax_due, dec("0.00"));

    // 5. Backwards compatibility: legacy Standard artifact JSON omitting `invoice_kind` still validates!
    let sale_json = String::from_utf8(sale_art.content.clone()).unwrap();
    assert!(
        !sale_json.contains("invoice_kind"),
        "Standard artifact omits invoice_kind for legacy SHA-256 compatibility"
    );
    let legacy_rep = pack.validate_artifact(&sale_art).unwrap();
    assert!(
        legacy_rep.valid,
        "legacy Standard artifact must validate: {legacy_rep:?}"
    );
}
