use super::*;

#[test]
fn it_domestic_export_and_reverse_charge_fatturapa_v1_2_2_validated_by_real_xmllint() {
    // Verify Italian Partita IVA, Codice Fiscale, and CodiceDestinatario validators
    assert_eq!(
        validate_partita_iva("IT12345670157").unwrap(),
        "12345670157"
    );
    assert_eq!(validate_partita_iva("09876540155").unwrap(), "09876540155");
    assert!(
        validate_partita_iva("12345670158").is_err(),
        "bad Partita IVA check digit must fail"
    );
    assert_eq!(
        validate_codice_fiscale("RSSMRA85M01H501Q").unwrap(),
        "RSSMRA85M01H501Q"
    );
    assert!(
        validate_codice_fiscale("RSSMRA85M01H501A").is_err(),
        "bad Codice Fiscale check letter must fail"
    );
    assert_eq!(
        validate_codice_destinatario("SUBM70N", FatturaPaFormat::Fpr12).unwrap(),
        "SUBM70N"
    );
    assert_eq!(
        validate_codice_destinatario("UF1234", FatturaPaFormat::Fpa12).unwrap(),
        "UF1234"
    );
    assert!(validate_codice_destinatario("SUBM70N", FatturaPaFormat::Fpa12).is_err());

    let pack = ItFatturaPaPack::default();

    // 1. IT Domestic B2B Invoice (22% standard + 10% reduced + 4% super-reduced IVA, FPR12, SUBM70N)
    let mut it_domestic = TaxInvoice {
        invoice_id: "FT-2026-0042".into(),
        company: CompanyCode::new("IT01"),
        series: "FT".into(),
        folio: "00042".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 5, 18, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 6, 17).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller(),
        buyer: it_buyer(),
        payment_terms: "Bonifico bancario 30 giorni data fattura".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("SERVO-IT-22"),
                description: "Servomotore brushless industriale 400V".into(),
                quantity: dec("5"),
                unit: Unit::Ea,
                unit_price: dec("400.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: dec("0.22"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("INSTALL-IT-10"),
                description: "Componenti manutenzione ordinaria (IVA 10%)".into(),
                quantity: dec("2"),
                unit: Unit::Ea,
                unit_price: dec("250.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "IVA10".into(),
                tax_rate: dec("0.10"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 3,
                part_id: PartId::new("DOC-IT-04"),
                description: "Manualistica editoriale tecnica ISBN (IVA 4%)".into(),
                quantity: dec("10"),
                unit: Unit::Ea,
                unit_price: dec("10.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "IVA4".into(),
                tax_rate: dec("0.04"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("ODA-TO-9012".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    // Expected: 2000*0.22 = 440.00; 500*0.10 = 50.00; 100*0.04 = 4.00 -> subtotal 2600.00, IVA 494.00, total 3094.00
    let calc = pack.calculate_tax(&mut it_domestic).unwrap();
    assert_eq!(calc.jurisdiction, "IT");
    assert_eq!(it_domestic.subtotal, dec("2600.00"));
    assert_eq!(it_domestic.tax_total, dec("494.00"));
    assert_eq!(it_domestic.grand_total, dec("3094.00"));

    let it_art = pack.generate_einvoice(&it_domestic).unwrap();
    let report = it_art.validation.as_ref().unwrap();
    assert!(
        report.valid,
        "IT domestic FatturaPA v1.2.2 failed XSD/semantic validation: {:?}",
        report.errors
    );
    assert!(
        report
            .validator
            .contains("Schema_del_file_xml_FatturaPA_v1.2.2.xsd")
    );
    let xml = String::from_utf8(it_art.content.clone()).unwrap();
    assert!(xml.contains("versione=\"FPR12\""));
    assert!(xml.contains("<FormatoTrasmissione>FPR12</FormatoTrasmissione>"));
    assert!(xml.contains("<CodiceDestinatario>SUBM70N</CodiceDestinatario>"));
    assert!(xml.contains("<AliquotaIVA>22.00</AliquotaIVA>"));
    assert!(xml.contains("<AliquotaIVA>10.00</AliquotaIVA>"));
    assert!(xml.contains("<AliquotaIVA>4.00</AliquotaIVA>"));
    assert!(xml.contains("<ImportoTotaleDocumento>3094.00</ImportoTotaleDocumento>"));

    // 1b. IT Domestic buyer using 0000000 + PECDestinatario
    let mut it_pec_inv = it_domestic.clone();
    it_pec_inv.buyer.electronic_address = Some("0000000".into());
    let pec_art = pack.generate_einvoice(&it_pec_inv).unwrap();
    assert!(pec_art.validation.as_ref().unwrap().valid);
    let pec_xml = String::from_utf8(pec_art.content).unwrap();
    assert!(pec_xml.contains("<CodiceDestinatario>0000000</CodiceDestinatario>"));
    assert!(pec_xml.contains("<PECDestinatario>fatture@automazione-to.pec.it</PECDestinatario>"));

    // 1c. IT Pubblica Amministrazione (FPA12 + 6-char IPA code + split payment EsigibilitaIVA=S)
    let mut it_pa_inv = it_domestic.clone();
    it_pa_inv.buyer.electronic_address = Some("UF99AA".into());
    let pa_art = pack.generate_einvoice(&it_pa_inv).unwrap();
    assert!(
        pa_art.validation.as_ref().unwrap().valid,
        "FPA12 split-payment FatturaPA failed: {:?}",
        pa_art.validation
    );
    let pa_xml = String::from_utf8(pa_art.content).unwrap();
    assert!(pa_xml.contains("versione=\"FPA12\""));
    assert!(pa_xml.contains("<CodiceDestinatario>UF99AA</CodiceDestinatario>"));
    assert!(pa_xml.contains("<EsigibilitaIVA>S</EsigibilitaIVA>"));
    assert!(pa_xml.contains("<ImportoTotaleDocumento>3094.00</ImportoTotaleDocumento>"));
    assert!(pa_xml.contains("<ImportoPagamento>2600.00</ImportoPagamento>"));

    // 2. IT -> US Export (0% IVA, official SDI Natura N3.1, CodiceDestinatario XXXXXXX)
    let mut it_to_us = it_domestic.clone();
    it_to_us.invoice_id = "FT-EXP-2026-0099".into();
    it_to_us.folio = "00099".into();
    it_to_us.buyer = us_buyer();
    let exp_calc = pack.calculate_tax(&mut it_to_us).unwrap();
    assert_eq!(exp_calc.jurisdiction, "IT-EXPORT-US");
    assert_eq!(exp_calc.total_tax, dec("0.00"));
    assert_eq!(exp_calc.breakdown[0].category, "N3.1");

    let exp_art = pack.generate_einvoice(&it_to_us).unwrap();
    assert!(
        exp_art.validation.as_ref().unwrap().valid,
        "IT->US export FatturaPA v1.2.2 failed: {:?}",
        exp_art.validation
    );
    let exp_xml = String::from_utf8(exp_art.content).unwrap();
    assert!(exp_xml.contains("<CodiceDestinatario>XXXXXXX</CodiceDestinatario>"));
    assert!(exp_xml.contains("<Natura>N3.1</Natura>"));
    assert!(exp_xml.contains("<AliquotaIVA>0.00</AliquotaIVA>"));
    assert!(exp_xml.contains("<IdPaese>US</IdPaese>"));
    assert!(exp_xml.contains("<Nazione>US</Nazione>"));
    assert!(exp_xml.contains("<RiferimentoNormativo>"));

    // 3. IT -> DE EU B2B Reverse Charge (0% IVA, SDI Natura N6.9, CodiceDestinatario XXXXXXX)
    let mut it_to_de = it_domestic.clone();
    it_to_de.invoice_id = "FT-EU-2026-0100".into();
    it_to_de.folio = "00100".into();
    it_to_de.buyer = de_buyer();
    for l in &mut it_to_de.lines {
        l.tax_category = "AE".into();
    }
    let rc_calc = pack.calculate_tax(&mut it_to_de).unwrap();
    assert_eq!(rc_calc.jurisdiction, "IT-EU-RC-DE");
    assert_eq!(rc_calc.total_tax, dec("0.00"));
    assert!(rc_calc.breakdown[0].reverse_charge);
    assert_eq!(rc_calc.breakdown[0].category, "N6.9");

    let rc_art = pack.generate_einvoice(&it_to_de).unwrap();
    assert!(
        rc_art.validation.as_ref().unwrap().valid,
        "IT->DE reverse charge FatturaPA failed: {:?}",
        rc_art.validation
    );
    let rc_xml = String::from_utf8(rc_art.content).unwrap();
    assert!(rc_xml.contains("<Natura>N6.9</Natura>"));
    assert!(rc_xml.contains("<CodiceDestinatario>XXXXXXX</CodiceDestinatario>"));

    // 4. Negative tamper tests on FatturaPA v1.2.2 XML
    // 4a. Arithmetic tamper (corrupted Imposta)
    let tampered_tax_xml =
        xml.replacen("<Imposta>440.00</Imposta>", "<Imposta>999.99</Imposta>", 1);
    let bad_tax_report = pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_tax_xml.into_bytes(),
            ..it_art.clone()
        })
        .unwrap();
    assert!(!bad_tax_report.valid);
    assert!(
        bad_tax_report
            .errors
            .iter()
            .any(|e| e.contains("SDI-00421"))
    );

    // 4b. XSD schema violation (invalid Natura code "N99" / invalid AliquotaIVA pattern)
    let bad_xsd_xml = exp_xml.replacen("<Natura>N3.1</Natura>", "<Natura>N99</Natura>", 1);
    let bad_xsd_report = pack
        .validate_artifact(&ComplianceArtifact {
            content: bad_xsd_xml.into_bytes(),
            ..exp_art
        })
        .unwrap();
    assert!(!bad_xsd_report.valid);
    assert!(
        bad_xsd_report
            .errors
            .iter()
            .any(|e| e.contains("SDI-FatturaPA-XSD"))
    );
}

#[test]
fn it_fatturapa_reconciles_payment_without_doc_total_and_enforces_sdi_code_len() {
    // (a) Deleting optional <ImportoTotaleDocumento> and setting <ImportoPagamento>0.01</ImportoPagamento>
    //     MUST still fail SDI-Math payment reconciliation against sum(ImponibileImporto + Imposta).
    // (b) Using a 6-char PA CodiceDestinatario ('UF1234') on FPR12 (or 'XXXXXXX' for domestic IT buyer,
    //     or 7-char code on FPA12) MUST fail SDI-00311 / SDI-00427.
    let it_pack = ItFatturaPaPack::default();
    let inv = TaxInvoice {
        invoice_id: "IT-P4-04-01".into(),
        company: CompanyCode::new("IT01"),
        series: "IT".into(),
        folio: "4004".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller(),
        buyer: it_buyer(),
        payment_terms: "30 gg".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("IT-CNC-100"),
            description: "Mandrino CNC".into(),
            quantity: dec("10"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"), // 10,000 + 22% IVA (2,200) = 12,200.00
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: dec("0.22"),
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

    let art = it_pack
        .generate_einvoice(&inv)
        .expect("generate IT FatturaPA");
    assert!(
        art.validation.as_ref().unwrap().valid,
        "baseline IT FatturaPA must be valid, got {:?}",
        art.validation.as_ref().unwrap().errors
    );
    let xml = String::from_utf8(art.content.clone()).unwrap();

    // (a) Remove optional <ImportoTotaleDocumento> and tamper <ImportoPagamento> to 0.01
    assert!(xml.contains("<ImportoTotaleDocumento>12200.00</ImportoTotaleDocumento>"));
    assert!(xml.contains("<ImportoPagamento>12200.00</ImportoPagamento>"));
    let tampered_a = xml
        .replace(
            "      <ImportoTotaleDocumento>12200.00</ImportoTotaleDocumento>\n",
            "",
        )
        .replace(
            "<ImportoTotaleDocumento>12200.00</ImportoTotaleDocumento>",
            "",
        )
        .replace(
            "<ImportoPagamento>12200.00</ImportoPagamento>",
            "<ImportoPagamento>0.01</ImportoPagamento>",
        );
    assert!(!tampered_a.contains("<ImportoTotaleDocumento>"));
    assert!(tampered_a.contains("<ImportoPagamento>0.01</ImportoPagamento>"));
    let rep_a = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_a.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_a.valid,
        "tampered ImportoPagamento with omitted ImportoTotaleDocumento MUST be rejected"
    );
    assert!(
        rep_a.errors.iter().any(|e| e.contains("ImportoPagamento")),
        "expected ImportoPagamento error, got {:?}",
        rep_a.errors
    );

    // (b) Replace 7-char CodiceDestinatario 'SUBM70N' with 6-char PA code 'UF1234' on FPR12
    assert!(xml.contains("<CodiceDestinatario>SUBM70N</CodiceDestinatario>"));
    let tampered_b = xml.replace(
        "<CodiceDestinatario>SUBM70N</CodiceDestinatario>",
        "<CodiceDestinatario>UF1234</CodiceDestinatario>",
    );
    assert!(tampered_b.contains("<CodiceDestinatario>UF1234</CodiceDestinatario>"));
    let rep_b = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_b.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_b.valid,
        "6-char PA CodiceDestinatario on FPR12 MUST be rejected"
    );
    assert!(
        rep_b.errors.iter().any(|e| e.contains("SDI-00311")),
        "expected SDI-00311 error, got {:?}",
        rep_b.errors
    );

    // (c) Domestic IT buyer using foreign code 'XXXXXXX' on FPR12 MUST be rejected (SDI-00427)
    let tampered_c = xml.replace(
        "<CodiceDestinatario>SUBM70N</CodiceDestinatario>",
        "<CodiceDestinatario>XXXXXXX</CodiceDestinatario>",
    );
    assert!(tampered_c.contains("<CodiceDestinatario>XXXXXXX</CodiceDestinatario>"));
    let rep_c = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_c.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_c.valid,
        "domestic IT buyer using foreign CodiceDestinatario 'XXXXXXX' MUST be rejected"
    );
    assert!(
        rep_c.errors.iter().any(|e| e.contains("SDI-00427")),
        "expected SDI-00427 error, got {:?}",
        rep_c.errors
    );

    // (d) 7-char private code 'SUBM70N' on FPA12 MUST be rejected (SDI-00311)
    let tampered_d = xml
        .replace("versione=\"FPR12\"", "versione=\"FPA12\"")
        .replace(
            "<FormatoTrasmissione>FPR12</FormatoTrasmissione>",
            "<FormatoTrasmissione>FPA12</FormatoTrasmissione>",
        );
    let rep_d = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_d.into_bytes(),
            ..art
        })
        .unwrap();
    assert!(
        !rep_d.valid,
        "7-char private CodiceDestinatario on FPA12 MUST be rejected"
    );
    assert!(
        rep_d.errors.iter().any(|e| e.contains("SDI-00311")),
        "expected SDI-00311 error for FPA12 7-char code, got {:?}",
        rep_d.errors
    );
}

#[test]
fn it_fatturapa_validates_each_body_independently() {
    // Multi-body (<FatturaElettronicaBody>) FatturaPA lot files MUST validate lines,
    // DatiRiepilogo, ImportoTotaleDocumento, and ImportoPagamento strictly per body.
    // (a) Body 1 has tampered ImportoTotaleDocumento=999999.00 and Body 2 has 2440.00
    //     (each body's own lines/riepiloghi/payment = 1220.00) -> MUST be rejected!
    // (b) Two valid bodies (each with matching lines/riepiloghi/doc total/payment = 1220.00)
    //     -> MUST pass cleanly!
    let it_pack = ItFatturaPaPack::default();
    let inv = TaxInvoice {
        invoice_id: "IT-P5-06-01".into(),
        company: CompanyCode::new("IT01"),
        series: "IT".into(),
        folio: "5006".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller(),
        buyer: it_buyer(),
        payment_terms: "30 gg".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("IT-P5-06-PART"),
            description: "Mandrino CNC".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"), // 1000.00 + 220.00 = 1220.00
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: dec("0.22"),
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

    let art = it_pack
        .generate_einvoice(&inv)
        .expect("generate IT FatturaPA");
    assert!(art.validation.as_ref().unwrap().valid);
    let xml = String::from_utf8(art.content.clone()).unwrap();

    let body_start = xml
        .find("  <FatturaElettronicaBody>")
        .expect("find FatturaElettronicaBody start");
    let body_end = xml
        .find("  </FatturaElettronicaBody>")
        .expect("find FatturaElettronicaBody end")
        + "  </FatturaElettronicaBody>".len();
    let base_body = &xml[body_start..body_end];

    // (a) Tampered multi-body: Body 1 has ImportoTotaleDocumento=999999.00, Body 2 has 2440.00
    //     (previously, merged sums = 2440.00 matched Body 2's overwritten ImportoTotaleDocumento!).
    let body1_bad = base_body.replace(
        "<ImportoTotaleDocumento>1220.00</ImportoTotaleDocumento>",
        "<ImportoTotaleDocumento>999999.00</ImportoTotaleDocumento>",
    );
    let body2_bad = base_body
        .replace(
            "<Numero>IT-P5-06-01</Numero>",
            "<Numero>IT-P5-06-02</Numero>",
        )
        .replace(
            "<ImportoTotaleDocumento>1220.00</ImportoTotaleDocumento>",
            "<ImportoTotaleDocumento>2440.00</ImportoTotaleDocumento>",
        );
    let multi_bad_xml = format!(
        "{}{body1_bad}\n{body2_bad}{}",
        &xml[..body_start],
        &xml[body_end..]
    );
    let rep_bad = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: multi_bad_xml.into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_bad.valid,
        "multi-body FatturaPA with tampered Body 1 (999999.00) and Body 2 (2440.00) MUST be rejected"
    );
    assert!(
        rep_bad
            .errors
            .iter()
            .any(|e| e.contains("Body[1]") && e.contains("ImportoTotaleDocumento")),
        "expected Body[1] ImportoTotaleDocumento error, got {:?}",
        rep_bad.errors
    );
    assert!(
        rep_bad
            .errors
            .iter()
            .any(|e| e.contains("Body[2]") && e.contains("ImportoTotaleDocumento")),
        "expected Body[2] ImportoTotaleDocumento error, got {:?}",
        rep_bad.errors
    );

    // (b) Valid multi-body lot: Body 1 (1220.00) + Body 2 (1220.00) -> MUST PASS!
    let body2_ok = base_body.replace(
        "<Numero>IT-P5-06-01</Numero>",
        "<Numero>IT-P5-06-02</Numero>",
    );
    let multi_ok_xml = format!(
        "{}{base_body}\n{body2_ok}{}",
        &xml[..body_start],
        &xml[body_end..]
    );
    let rep_ok = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: multi_ok_xml.into_bytes(),
            ..art
        })
        .unwrap();
    assert!(
        rep_ok.valid,
        "valid 2-body FatturaPA lot MUST pass validation, got {:?}",
        rep_ok.errors
    );
}

#[test]
fn it_fatturapa_fpa12_split_payment_importo_pagamento() {
    let pack = ItFatturaPaPack::default();

    // 1. FPA12 (Pubblica Amministrazione) multi-rate split-payment invoice:
    //    subtotal = 2600.00 EUR, IVA = 494.00 EUR (22% on 2000 + 10% on 500 + 4% on 100),
    //    ImportoTotaleDocumento = 3094.00 EUR (gross), ImportoPagamento = 2600.00 EUR (net of IVA).
    let mut inv = TaxInvoice {
        invoice_id: "FT-PA-2026-0001".into(),
        company: CompanyCode::from("IT01"),
        series: "FT".into(),
        folio: "00001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 15, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 14).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller(),
        buyer: PartyTaxInfo {
            electronic_address: Some("UF99AA".into()),
            ..it_buyer()
        },
        payment_terms: "30 gg D.F.F.M. Scissione dei pagamenti art. 17-ter DPR 633/1972".into(),
        payment_method: "TRANSFER".into(),
        payment_form: "MP05".into(),
        buyer_reference: Some("CIG-9988776655".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("CNC-AXIS-01"),
                description: "Modulo asse CNC 22%".into(),
                quantity: dec("2"),
                unit: Unit::Ea,
                unit_price: dec("1000.00"),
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
                part_id: PartId::from("KIT-MANUT-10"),
                description: "Kit manutenzione ridotto 10%".into(),
                quantity: dec("5"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "IVA10".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 3,
                part_id: PartId::from("DOC-TEC-04"),
                description: "Manuale tecnico 4%".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "IVA4".into(),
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
        reference_po: Some("ODA-PA-2026-42".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let calc = pack.calculate_tax(&mut inv).unwrap();
    assert_eq!(inv.subtotal, dec("2600.00"));
    assert_eq!(calc.total_tax, dec("494.00"));
    assert_eq!(inv.grand_total, dec("3094.00"));

    let pa_art = pack.generate_einvoice(&inv).unwrap();
    assert!(
        pa_art.validation.as_ref().unwrap().valid,
        "compliant FPA12 split-payment XML must pass validation: {:?}",
        pa_art.validation
    );
    let pa_xml = String::from_utf8(pa_art.content.clone()).unwrap();
    assert!(pa_xml.contains("<EsigibilitaIVA>S</EsigibilitaIVA>"));
    assert!(pa_xml.contains("<ImportoTotaleDocumento>3094.00</ImportoTotaleDocumento>"));
    assert!(pa_xml.contains("<ImportoPagamento>2600.00</ImportoPagamento>"));

    // 2. Over-billed FPA12 split-payment XML (ImportoPagamento = gross 3094.00 with EsigibilitaIVA=S)
    //    MUST be rejected by validate_artifact!
    let overbilled_xml = pa_xml.replace(
        "<ImportoPagamento>2600.00</ImportoPagamento>",
        "<ImportoPagamento>3094.00</ImportoPagamento>",
    );
    assert!(overbilled_xml.contains("<ImportoPagamento>3094.00</ImportoPagamento>"));
    let overbilled_art = ComplianceArtifact {
        content: overbilled_xml.into_bytes(),
        ..pa_art.clone()
    };
    let overbilled_rep = pack.validate_artifact(&overbilled_art).unwrap();
    assert!(
        !overbilled_rep.valid
            && overbilled_rep
                .errors
                .iter()
                .any(|e| e.contains("ImportoPagamento")),
        "FPA12 split-payment with gross ImportoPagamento=3094.00 must be rejected: {overbilled_rep:?}"
    );

    // 3. FPR12 (private buyer, EsigibilitaIVA=I) MUST keep gross ImportoPagamento=3094.00 and reject 2600.00!
    let mut fpr_inv = inv.clone();
    fpr_inv.buyer.electronic_address = Some("SUBM70N".into());
    let fpr_art = pack.generate_einvoice(&fpr_inv).unwrap();
    assert!(fpr_art.validation.as_ref().unwrap().valid);
    let fpr_xml = String::from_utf8(fpr_art.content.clone()).unwrap();
    assert!(fpr_xml.contains("<EsigibilitaIVA>I</EsigibilitaIVA>"));
    assert!(fpr_xml.contains("<ImportoTotaleDocumento>3094.00</ImportoTotaleDocumento>"));
    assert!(fpr_xml.contains("<ImportoPagamento>3094.00</ImportoPagamento>"));

    let underpaid_fpr = fpr_xml.replace(
        "<ImportoPagamento>3094.00</ImportoPagamento>",
        "<ImportoPagamento>2600.00</ImportoPagamento>",
    );
    let underpaid_rep = pack
        .validate_artifact(&ComplianceArtifact {
            content: underpaid_fpr.into_bytes(),
            ..fpr_art
        })
        .unwrap();
    assert!(
        !underpaid_rep.valid
            && underpaid_rep
                .errors
                .iter()
                .any(|e| e.contains("ImportoPagamento")),
        "FPR12 immediate IVA with net ImportoPagamento=2600.00 must be rejected: {underpaid_rep:?}"
    );

    // 4. Mixed taxed (22%) + exempt Natura (N4) FPA12 invoice: only taxed EsigibilitaIVA=S IVA is deducted.
    let mut mixed_pa = inv.clone();
    mixed_pa.lines = vec![
        inv.lines[0].clone(), // 2000.00 @ 22% -> 440.00 IVA (EsigibilitaIVA=S)
        TaxInvoiceLine {
            line_no: 2,
            part_id: PartId::from("EXEMPT-SVC"),
            description: "Prestazione esente art. 10".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("500.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "N4".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        },
    ];
    let mixed_art = pack.generate_einvoice(&mixed_pa).unwrap();
    assert!(
        mixed_art.validation.as_ref().unwrap().valid,
        "mixed taxed + Natura FPA12 must validate cleanly: {:?}",
        mixed_art.validation
    );
    let mixed_xml = String::from_utf8(mixed_art.content).unwrap();
    assert!(mixed_xml.contains("<ImportoTotaleDocumento>2940.00</ImportoTotaleDocumento>"));
    assert!(mixed_xml.contains("<ImportoPagamento>2500.00</ImportoPagamento>"));
}
