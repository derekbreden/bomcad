use super::*;

#[test]
fn de_xrechnung_subtotal_vat_reconciles_per_en16931_br_co_14_and_br_co_17() {
    // Two lines of 1 x 1.03 EUR @ 19% VAT have per-line rounded
    // VAT of 0.20 + 0.20 = 0.40, whereas category-subtotal VAT is round(2.06 * 0.19, 2) = 0.39.
    let de_pack = DeEuCompliancePack::default();
    let seller = PartyTaxInfo {
        legal_name: "BOMCAD Antriebstechnik GmbH".into(),
        tax_id: "DE123456789".into(),
        country_iso2: "DE".into(),
        postal_code: "80331".into(),
        state: "BY".into(),
        city: "Muenchen".into(),
        street: "Marienplatz 1".into(),
        tax_regime: None,
        email: Some("billing@bomcad-de.example".into()),
        electronic_address: Some("billing@bomcad-de.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    };
    let inv = TaxInvoice {
        invoice_id: "DE-ROUND-2026-0001".into(),
        company: CompanyCode::new("DE01"),
        series: "RE".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 15, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller,
        buyer: de_buyer(),
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("FASTENER-M4-A"),
                description: "M4 Stainless Washer".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("1.03"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: dec("0.19"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("FASTENER-M4-B"),
                description: "M4 Lock Nut".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("1.03"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: dec("0.19"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-DE-103".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let art = de_pack.generate_einvoice(&inv).expect("generate DE UBL");
    let report = art.validation.as_ref().unwrap();
    assert!(
        report.valid,
        "DE XRechnung UBL must pass BR-CO-14 / BR-CO-17 for 1.03 + 1.03 @ 19%, got: {:?}",
        report.errors
    );
    let xml = String::from_utf8(art.content).unwrap();
    assert_eq!(
        xml.matches("<cbc:TaxAmount currencyID=\"EUR\">0.39</cbc:TaxAmount>")
            .count(),
        2,
        "both TaxTotal and TaxSubtotal must report 0.39 EUR"
    );
    assert!(!xml.contains(">0.40</cbc:TaxAmount>"));
}

#[test]
fn de_ubl_rejects_omitted_percent_and_nonzero_tax_on_exempt() {
    // Deleting <cbc:Percent>0.00</cbc:Percent> from a Category E TaxSubtotal and tampering
    // TaxAmount to 500.00 (with matching TaxTotal/TaxInclusiveAmount/PayableAmount) MUST be
    // rejected by BOTH en16931-ubl-xpath1.sch and Rust validate_en16931_semantics.
    let de_pack = DeEuCompliancePack::default();
    let inv = de_domestic_invoice("DE-TAMPER-E-01", "E", dec("1"), dec("1000.00"));
    let art = de_pack.generate_einvoice(&inv).expect("generate DE Cat E");
    let xml = String::from_utf8(art.content.clone()).unwrap();

    // Remove Percent from TaxSubtotal/TaxCategory and tamper TaxAmount -> 500.00, totals -> 1500.00.
    let tampered = xml
        .replacen("        <cbc:Percent>0.00</cbc:Percent>\n", "", 1)
        .replace(
            "<cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>",
            "<cbc:TaxAmount currencyID=\"EUR\">500.00</cbc:TaxAmount>",
        )
        .replace(
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1000.00</cbc:TaxInclusiveAmount>",
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1500.00</cbc:TaxInclusiveAmount>",
        )
        .replace(
            "<cbc:PayableAmount currencyID=\"EUR\">1000.00</cbc:PayableAmount>",
            "<cbc:PayableAmount currencyID=\"EUR\">1500.00</cbc:PayableAmount>",
        );

    let rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep.valid,
        "tampered Category E with missing Percent and bogus 500.00 TaxAmount MUST be rejected"
    );
    assert!(
        rep.errors.iter().any(|e| e.contains("BR-E-05")),
        "expected BR-E-05 error, got {:?}",
        rep.errors
    );
    assert!(
        rep.errors.iter().any(|e| e.contains("BR-E-09")),
        "expected BR-E-09 error, got {:?}",
        rep.errors
    );
    assert!(
        rep.errors.iter().any(|e| e.contains("BR-CO-17")),
        "expected BR-CO-17 error, got {:?}",
        rep.errors
    );

    // Also verify Category S with omitted <cbc:Percent> is rejected (BR-S-05 & BR-CO-17).
    let std_inv = de_domestic_invoice("DE-TAMPER-S-01", "S", dec("1"), dec("1000.00"));
    let std_art = de_pack
        .generate_einvoice(&std_inv)
        .expect("generate DE Cat S");
    let std_xml = String::from_utf8(std_art.content.clone()).unwrap();
    let std_no_pct = std_xml.replacen("        <cbc:Percent>19.00</cbc:Percent>\n", "", 1);
    let std_rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: std_no_pct.into_bytes(),
            ..std_art
        })
        .unwrap();
    assert!(
        !std_rep.valid,
        "Category S missing Percent MUST be rejected"
    );
    assert!(
        std_rep.errors.iter().any(|e| e.contains("BR-S-05")),
        "expected BR-S-05 error, got {:?}",
        std_rep.errors
    );

    // Also verify Category O with <cbc:Percent> injected is rejected (BR-O-05).
    let o_inv = de_domestic_invoice("DE-TAMPER-O-01", "O", dec("1"), dec("500.00"));
    let o_art = de_pack
        .generate_einvoice(&o_inv)
        .expect("generate DE Cat O");
    let o_xml = String::from_utf8(o_art.content.clone()).unwrap();
    let o_with_pct = o_xml.replacen(
        "        <cbc:ID>O</cbc:ID>\n",
        "        <cbc:ID>O</cbc:ID>\n        <cbc:Percent>0.00</cbc:Percent>\n",
        1,
    );
    let o_rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: o_with_pct.into_bytes(),
            ..o_art
        })
        .unwrap();
    assert!(
        !o_rep.valid,
        "Category O containing Percent MUST be rejected"
    );
    assert!(
        o_rep.errors.iter().any(|e| e.contains("BR-O-05")),
        "expected BR-O-05 error, got {:?}",
        o_rep.errors
    );
}

#[test]
fn de_ubl_reconciles_tax_subtotal_and_tax_exclusive_against_lines() {
    // Tampering TaxSubtotal/TaxableAmount=0.00, TaxSubtotal/TaxAmount=0.00, TaxTotal/TaxAmount=0.00,
    // TaxInclusiveAmount=1000.00, PayableAmount=1000.00 on a 1,000 EUR 19% VAT XRechnung 3.0 UBL
    // invoice MUST be rejected by BR-CO-13 and BR-S-08.
    let de_pack = DeEuCompliancePack::default();
    let inv = de_domestic_invoice("DE-P4-01-01", "S", dec("1"), dec("1000.00"));
    let art = de_pack.generate_einvoice(&inv).expect("generate DE UBL");
    assert!(
        art.validation.as_ref().unwrap().valid,
        "baseline DE UBL must be valid, got {:?}",
        art.validation.as_ref().unwrap().errors
    );

    let xml = String::from_utf8(art.content.clone()).unwrap();

    // Repro 1: Tamper TaxSubtotal/TaxableAmount=0.00, TaxAmount=0.00, TaxInclusiveAmount=1000.00, PayableAmount=1000.00
    let tampered1 = xml
        .replace(
            "<cbc:TaxableAmount currencyID=\"EUR\">1000.00</cbc:TaxableAmount>",
            "<cbc:TaxableAmount currencyID=\"EUR\">0.00</cbc:TaxableAmount>",
        )
        .replace(
            "<cbc:TaxAmount currencyID=\"EUR\">190.00</cbc:TaxAmount>",
            "<cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>",
        )
        .replace(
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1190.00</cbc:TaxInclusiveAmount>",
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1000.00</cbc:TaxInclusiveAmount>",
        )
        .replace(
            "<cbc:PayableAmount currencyID=\"EUR\">1190.00</cbc:PayableAmount>",
            "<cbc:PayableAmount currencyID=\"EUR\">1000.00</cbc:PayableAmount>",
        );

    let rep1 = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered1.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(!rep1.valid, "tampered DE UBL VAT evasion MUST be rejected");
    assert!(
        rep1.errors.iter().any(|e| e.contains("BR-CO-13")),
        "expected BR-CO-13 error, got {:?}",
        rep1.errors
    );
    assert!(
        rep1.errors.iter().any(|e| e.contains("BR-S-08")),
        "expected BR-S-08 error, got {:?}",
        rep1.errors
    );

    // Repro 2: Also zero out LegalMonetaryTotal/TaxExclusiveAmount=0.00 while line stays 1000.00 ->
    // MUST still fail BR-CO-13 (TaxExclusiveAmount != LineExtensionAmount) and BR-S-08!
    let tampered2 = xml
        .replace(
            "<cbc:TaxableAmount currencyID=\"EUR\">1000.00</cbc:TaxableAmount>",
            "<cbc:TaxableAmount currencyID=\"EUR\">0.00</cbc:TaxableAmount>",
        )
        .replace(
            "<cbc:TaxAmount currencyID=\"EUR\">190.00</cbc:TaxAmount>",
            "<cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>",
        )
        .replace(
            "<cbc:TaxExclusiveAmount currencyID=\"EUR\">1000.00</cbc:TaxExclusiveAmount>",
            "<cbc:TaxExclusiveAmount currencyID=\"EUR\">0.00</cbc:TaxExclusiveAmount>",
        )
        .replace(
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1190.00</cbc:TaxInclusiveAmount>",
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">0.00</cbc:TaxInclusiveAmount>",
        )
        .replace(
            "<cbc:PayableAmount currencyID=\"EUR\">1190.00</cbc:PayableAmount>",
            "<cbc:PayableAmount currencyID=\"EUR\">0.00</cbc:PayableAmount>",
        );
    let rep2 = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered2.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep2.valid,
        "zeroed TaxExclusiveAmount evasion MUST be rejected"
    );
    assert!(
        rep2.errors.iter().any(|e| e.contains("BR-CO-13")),
        "expected BR-CO-13 error, got {:?}",
        rep2.errors
    );
    assert!(
        rep2.errors.iter().any(|e| e.contains("BR-S-08")),
        "expected BR-S-08 error, got {:?}",
        rep2.errors
    );

    // Repro 3: Reclassify TaxSubtotal from S 19% to E 0% while line stays S 19% -> BR-S-08 / BR-E-08!
    let tampered3 = xml
        .replace(
            "<cbc:TaxAmount currencyID=\"EUR\">190.00</cbc:TaxAmount>",
            "<cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>",
        )
        .replace(
            "<cac:TaxCategory>\n        <cbc:ID>S</cbc:ID>\n        <cbc:Percent>19.00</cbc:Percent>",
            "<cac:TaxCategory>\n        <cbc:ID>E</cbc:ID>\n        <cbc:Percent>0.00</cbc:Percent>\n        <cbc:TaxExemptionReason>Exempt</cbc:TaxExemptionReason>",
        )
        .replace(
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1190.00</cbc:TaxInclusiveAmount>",
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1000.00</cbc:TaxInclusiveAmount>",
        )
        .replace(
            "<cbc:PayableAmount currencyID=\"EUR\">1190.00</cbc:PayableAmount>",
            "<cbc:PayableAmount currencyID=\"EUR\">1000.00</cbc:PayableAmount>",
        );
    let rep3 = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered3.into_bytes(),
            ..art
        })
        .unwrap();
    assert!(
        !rep3.valid,
        "mismatched TaxSubtotal vs line category MUST be rejected"
    );
    assert!(
        rep3.errors.iter().any(|e| e.contains("BR-S-08")),
        "expected BR-S-08 error, got {:?}",
        rep3.errors
    );
}
