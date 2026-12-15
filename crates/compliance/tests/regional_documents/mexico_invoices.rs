use super::*;

#[test]
fn mx_cfdi_validator_binds_tfd_sellocfd_to_comprobante_sello_and_verifies_pac_sig() {
    // Validator must bind TFD/@SelloCFD == Comprobante/@Sello
    // and verify TFD/@SelloSAT when a trusted PAC certificate is configured.
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let inv = TaxInvoice {
        invoice_id: "MX-TFD-BIND-0001".into(),
        company: CompanyCode::new("MX01"),
        series: "F".into(),
        folio: "8001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 18, 12, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 18).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller(),
        buyer: mx_buyer(),
        payment_terms: "Contado".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VALVE-10MM"),
            description: "Industrial Valve 10mm".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("500.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("31161500".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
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

    let pre = pack.generate_einvoice(&inv).expect("generate MX CFDI");
    let stamped = pac.submit(pre).expect("PAC timbrado");
    let pac_cert = pac.pac_cert_der_b64().expect("PAC cert DER b64");
    let strict_pack = MxCfdiPack::new().with_trusted_pac_cert(pac_cert);

    // Baseline stamped artifact passes both standard and strict PAC-pinned validation.
    assert!(pack.validate_artifact(&stamped).unwrap().valid);
    assert!(strict_pack.validate_artifact(&stamped).unwrap().valid);

    // 1. Tamper TimbreFiscalDigital/@SelloCFD -> rejected even without PAC cert pinned!
    let stamped_xml = String::from_utf8(stamped.content.clone()).unwrap();
    let sello_cfd_marker = "SelloCFD=\"";
    let start = stamped_xml.find(sello_cfd_marker).unwrap() + sello_cfd_marker.len();
    let end = stamped_xml[start..].find('"').unwrap() + start;
    let mut tampered_cfd = stamped_xml.clone();
    tampered_cfd.replace_range(start..end, "dGFtcGVyZWQ=");

    let tampered_cfd_art = ComplianceArtifact {
        content: tampered_cfd.into_bytes(),
        ..stamped.clone()
    };
    let rep_cfd = pack.validate_artifact(&tampered_cfd_art).unwrap();
    assert!(!rep_cfd.valid, "tampered SelloCFD must fail validation");
    assert!(
        rep_cfd
            .errors
            .iter()
            .any(|e| e.contains("[CFDI-TFD]") && e.contains("SelloCFD")),
        "expected SelloCFD mismatch error, got {:?}",
        rep_cfd.errors
    );

    // 2. Tamper TimbreFiscalDigital/@SelloSAT -> caught by trusted PAC cert verification!
    let sello_sat_marker = "SelloSAT=\"";
    let sat_start = stamped_xml.find(sello_sat_marker).unwrap() + sello_sat_marker.len();
    let sat_end = stamped_xml[sat_start..].find('"').unwrap() + sat_start;
    let mut tampered_sat = stamped_xml.clone();
    tampered_sat.replace_range(sat_start..sat_end, "dGFtcGVyZWQ=");

    let tampered_sat_art = ComplianceArtifact {
        content: tampered_sat.into_bytes(),
        ..stamped
    };
    let rep_sat = strict_pack.validate_artifact(&tampered_sat_art).unwrap();
    assert!(
        !rep_sat.valid,
        "tampered SelloSAT must fail when trusted PAC cert is configured"
    );
    assert!(
        rep_sat
            .errors
            .iter()
            .any(|e| e.contains("[CFDI-TFD]") && e.contains("SelloSAT")),
        "expected SelloSAT verification error, got {:?}",
        rep_sat.errors
    );
}

#[test]
fn mx_cfdi_sanitizes_pipe_delimiters_and_accepts_lowercase_enie_rfc() {
    // Lowercase 'ñ' in RFC normalizes to 'Ñ', and pipe '|'
    // characters in text attributes are sanitized per SAT [^|] pattern.
    assert!(
        sat_catalogs::validate_rfc("a&ñ200101ab1").is_ok(),
        "lowercase 'ñ' RFC must normalize to 'Ñ' and pass SAT validation"
    );

    let mx_pack = MxCfdiPack::new();
    let mut seller = mx_seller();
    seller.tax_id = "a&ñ200101ab1".into();
    seller.legal_name = "ACME | MÉXICO SA DE CV".into();
    let mut buyer = mx_buyer();
    buyer.legal_name = "RECEPTOR | INDUSTRIAL SA".into();

    let inv = TaxInvoice {
        invoice_id: "MX-PIPE-2026-0001".into(),
        company: CompanyCode::new("MX01"),
        series: "F|1".into(),
        folio: "900|1".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 18, 14, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 18).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller,
        buyer,
        payment_terms: "Net 30 | SPEI".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VLV|10MM"),
            description: "Valve | 10mm | Steel".into(),
            quantity: dec("5"),
            unit: Unit::Ea,
            unit_price: dec("200.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("31161500".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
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

    let art = mx_pack
        .generate_einvoice(&inv)
        .expect("generate MX CFDI with pipe text and lowercase ñ RFC");
    let rep = art.validation.as_ref().unwrap();
    assert!(
        rep.valid,
        "MX CFDI with sanitized pipes and ñ RFC must pass cfdv40.xsd + OpenSSL CSD sig, got: {:?}",
        rep.errors
    );
    let xml = String::from_utf8(art.content.clone()).unwrap();
    assert!(xml.contains("Rfc=\"A&amp;Ñ200101AB1\""));
    assert!(!xml.contains('|'));

    let stamped = MockPacTransport::new()
        .submit(art)
        .expect("PAC timbrado must accept sanitized CFDI");
    assert!(mx_pack.validate_artifact(&stamped).unwrap().valid);
}

#[test]
fn mx_cfdi_reconciles_conceptos_and_taxes_and_pac_rejects_unbalanced() {
    // (a) Re-signed CFDI 4.0 with Concepto Traslado=160.00 but top-level Impuestos/Traslado=0.00,
    //     TotalImpuestosTrasladados=0.00, Total=1000.00 MUST fail MxCfdiPack::validate_artifact.
    // (b) Re-signed CFDI 4.0 with tampered Concepto/@Importe or Concepto Traslado/@Importe MUST fail.
    // (c) Re-signed unbalanced CFDI 4.0 (Total="1.00" vs SubTotal="1000.00") submitted to
    //     MockPacTransport::submit MUST return Err instead of stamping with valid=true.
    let csd = CsdCredentials::generate_rsa2048(
        "BOMCAD MEXICO SA DE CV",
        "BMM200101AB1",
        "30001000000500003416",
    )
    .expect("generate test CSD");
    let mx_pack = MxCfdiPack::new().with_csd(csd.clone());
    let pac = MockPacTransport::new();

    let inv = TaxInvoice {
        invoice_id: "MX-P4-05-01".into(),
        company: CompanyCode::new("MX01"),
        series: "A".into(),
        folio: "4005".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 12, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller(),
        buyer: mx_buyer(),
        payment_terms: "Contado".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("MX-P4-PART"),
            description: "Engrane CNC".into(),
            quantity: dec("10"),
            unit: Unit::Ea,
            unit_price: dec("100.00"), // Importe=1000.00, IVA 16%=160.00, Total=1160.00
            line_total: Decimal::ZERO,
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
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

    let art = mx_pack.generate_einvoice(&inv).expect("generate MX CFDI");
    assert!(art.validation.as_ref().unwrap().valid);
    let xml = String::from_utf8(art.content.clone()).unwrap();

    // (a) Zero top-level Impuestos while Concepto Traslado remains 160.00, then re-sign with CSD!
    let top_imp_idx = xml.rfind("<cfdi:Impuestos").expect("top-level Impuestos");
    let top_tampered = xml[top_imp_idx..]
        .replace(
            "TotalImpuestosTrasladados=\"160.00\"",
            "TotalImpuestosTrasladados=\"0.00\"",
        )
        .replace("Importe=\"160.00\"", "Importe=\"0.00\"");
    let head_tampered = xml[..top_imp_idx].replace("Total=\"1160.00\"", "Total=\"1000.00\"");
    let resigned_a = resign_mx_cfdi_xml(&format!("{head_tampered}{top_tampered}"), &csd);

    let rep_a = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned_a.clone().into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_a.valid,
        "re-signed CFDI hiding 160 MXN IVA in top-level Impuestos MUST be rejected"
    );
    assert!(
        rep_a
            .errors
            .iter()
            .any(|e| e.contains("Impuestos/Traslado") || e.contains("TotalImpuestosTrasladados")),
        "expected top-level tax reconciliation error, got {:?}",
        rep_a.errors
    );
    assert!(
        pac.submit(ComplianceArtifact {
            content: resigned_a.into_bytes(),
            ..art.clone()
        })
        .is_err(),
        "MockPacTransport::submit MUST reject CFDI with mismatched Concepto vs Impuestos"
    );

    // (b) Tamper signed CFDI Total="1.00" (SubTotal="1000.00") -> MockPacTransport::submit MUST reject!
    let tampered_b = xml.replace("Total=\"1160.00\"", "Total=\"1.00\"");
    let resigned_b = resign_mx_cfdi_xml(&tampered_b, &csd);
    let pac_err = pac
        .submit(ComplianceArtifact {
            content: resigned_b.into_bytes(),
            ..art.clone()
        })
        .expect_err("MockPacTransport::submit MUST reject unbalanced CFDI Total=1.00");
    assert!(
        pac_err.to_string().contains("CFDI-Math"),
        "expected CFDI-Math rejection from PAC, got: {pac_err}"
    );

    // (c) Tamper Concepto/@Importe (Cantidad=10 * ValorUnitario=100.00 != Importe=500.00) -> rejected!
    let tampered_c = xml
        .replace(
            "ValorUnitario=\"100.00\" Importe=\"1000.00\"",
            "ValorUnitario=\"100.00\" Importe=\"500.00\"",
        )
        .replace("SubTotal=\"1000.00\"", "SubTotal=\"500.00\"")
        .replace("Total=\"1160.00\"", "Total=\"660.00\"");
    let resigned_c = resign_mx_cfdi_xml(&tampered_c, &csd);
    let rep_c = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned_c.into_bytes(),
            ..art
        })
        .unwrap();
    assert!(
        !rep_c.valid,
        "tampered Concepto/@Importe != Cantidad * ValorUnitario MUST be rejected"
    );
    assert!(
        rep_c
            .errors
            .iter()
            .any(|e| e.contains("Concepto[0] Importe")),
        "expected Concepto[0] Importe error, got {:?}",
        rep_c.errors
    );
}

#[test]
fn mx_cfdi_strips_xml10_noncharacters_fffe_ffff_for_self_signature() {
    // U+FFFE and U+FFFF in seller legal_name / line description must be stripped in
    // sanitize_cfdi_text (matching xml_util::escape_xml) so generated CFDI self-validates cleanly.
    let mx_pack = MxCfdiPack::new();
    let mut seller = mx_seller();
    seller.legal_name = "ACME\u{FFFE}MEXICO\u{FFFF}SA".into();
    let mut buyer = mx_buyer();
    buyer.legal_name = "BUYER\u{FFFE}CORP".into();

    let inv = TaxInvoice {
        invoice_id: "MX-P4-06-01".into(),
        company: CompanyCode::new("MX01"),
        series: "F\u{FFFE}1".into(),
        folio: "40\u{FFFF}06".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 12, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller,
        buyer,
        payment_terms: "Net 30\u{FFFE}".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("WGT\u{FFFE}01"),
            description: "Widget\u{FFFE}X\u{FFFF}Pro".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("500.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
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

    let art = mx_pack
        .generate_einvoice(&inv)
        .expect("generate CFDI with U+FFFE/U+FFFF inputs");
    let xml = String::from_utf8(art.content.clone()).unwrap();
    assert!(!xml.contains('\u{FFFE}'));
    assert!(!xml.contains('\u{FFFF}'));
    let rep = art.validation.as_ref().expect("validation report");
    assert!(
        rep.valid,
        "CFDI generated from U+FFFE/U+FFFF text MUST self-validate (CSD signature intact), got {:?}",
        rep.errors
    );
}

#[test]
fn mx_cfdi_rejects_xsw_duplicate_or_misplaced_pagos_and_tfd() {
    // XML Signature Wrapping (XSW) via duplicate <pago20:Pagos>, duplicate
    // <tfd:TimbreFiscalDigital>, duplicate <cfdi:Complemento>, or misplaced
    // Pagos/TimbreFiscalDigital outside Comprobante/Complemento (e.g. inside
    // <cfdi:Addenda>) MUST be rejected by BOTH MxCfdiPack::validate_artifact
    // (including with a pinned PAC certificate) AND MockPacTransport::submit.
    let csd = CsdCredentials::generate_rsa2048(
        "BOMCAD MEXICO SA DE CV",
        "BMM200101AB1",
        "30001000000500003421",
    )
    .expect("generate test CSD");
    let pac = MockPacTransport::new();
    let pac_cert = pac.pac_cert_der_b64().expect("PAC cert DER b64");
    let mx_pack = MxCfdiPack::new()
        .with_csd(csd)
        .with_trusted_pac_cert(pac_cert);

    let pagos_art = mx_pack
        .generate_pagos20_cfdi(&CfdiPaymentSupplementRequest {
            receipt_id: "PAG-P5-01".into(),
            series: "P".into(),
            folio: "5001".into(),
            issue_datetime: dt(2026, 7, 10, 14, 0, 0),
            seller: mx_seller(),
            buyer: mx_buyer(),
            payments: vec![Pagos20PaymentEntry {
                fecha_pago: dt(2026, 7, 10, 13, 30, 0),
                forma_de_pago_p: "03".into(),
                moneda_p: Currency::MXN,
                tipo_cambio_p: None,
                monto: dec("1160.00"),
                num_operacion: Some("SPEI-5001".into()),
                rfc_emisor_cta_ord: None,
                nom_banco_ord_ext: None,
                cta_ordenante: None,
                rfc_emisor_cta_ben: None,
                cta_beneficiario: None,
                doctos_relacionados: vec![Pagos20RelatedDocument {
                    id_documento: "11111111-2222-3333-4444-555555555555".into(),
                    serie: Some("A".into()),
                    folio: Some("1001".into()),
                    moneda_dr: Currency::MXN,
                    equivalencia_dr: None,
                    num_parcialidad: 1,
                    imp_saldo_ant: dec("1160.00"),
                    imp_pagado: dec("1160.00"),
                    objeto_imp_dr: "02".into(),
                    taxes: Vec::new(),
                }],
            }],
        })
        .expect("generate valid Pagos 2.0");
    assert!(
        pagos_art.validation.as_ref().unwrap().valid,
        "baseline Pagos 2.0 must validate, got {:?}",
        pagos_art.validation.as_ref().unwrap().errors
    );
    let unstamped_xml = String::from_utf8(pagos_art.content.clone()).unwrap();

    // Stamp a genuine copy with the PAC so CSD Sello AND PAC SelloSAT are both genuine.
    let stamped_art = pac
        .submit(pagos_art.clone())
        .expect("stamp baseline Pagos 2.0");
    assert!(
        mx_pack
            .validate_artifact(&stamped_art)
            .expect("validate genuine stamped Pagos 2.0")
            .valid
    );
    let stamped_xml = String::from_utf8(stamped_art.content.clone()).unwrap();

    let pagos_start = unstamped_xml
        .find("<pago20:Pagos")
        .expect("find <pago20:Pagos");
    let pagos_end = unstamped_xml
        .find("</pago20:Pagos>")
        .expect("find </pago20:Pagos>")
        + "</pago20:Pagos>".len();
    let genuine_pagos = &unstamped_xml[pagos_start..pagos_end];
    let forged_pagos = genuine_pagos
        .replace(
            "MontoTotalPagos=\"1160.00\"",
            "MontoTotalPagos=\"999999.00\"",
        )
        .replace("Monto=\"1160.00\"", "Monto=\"999999.00\"");

    // (a) XSW duplicate <pago20:Pagos> (forged BEFORE genuine so old parser overwrote with genuine)
    //     on unstamped CFDI -> rejected by BOTH validate_artifact AND MockPacTransport::submit.
    let dup_pagos_unstamped = format!(
        "{}{forged_pagos}\n    {genuine_pagos}{}",
        &unstamped_xml[..pagos_start],
        &unstamped_xml[pagos_end..]
    );
    let rep_dup_unstamped = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: dup_pagos_unstamped.clone().into_bytes(),
            ..pagos_art.clone()
        })
        .unwrap();
    assert!(
        !rep_dup_unstamped.valid,
        "duplicate <pago20:Pagos> on unstamped CFDI MUST be rejected"
    );
    assert!(
        rep_dup_unstamped
            .errors
            .iter()
            .any(|e| e.contains("duplicate") && e.contains("Pagos")),
        "expected duplicate Pagos error, got {:?}",
        rep_dup_unstamped.errors
    );
    assert!(
        pac.submit(ComplianceArtifact {
            content: dup_pagos_unstamped.into_bytes(),
            ..pagos_art.clone()
        })
        .is_err(),
        "MockPacTransport::submit MUST reject duplicate <pago20:Pagos>"
    );

    // (b) XSW duplicate <pago20:Pagos> on PAC-stamped CFDI with pinned PAC cert -> MUST be rejected!
    let stamped_pagos_start = stamped_xml
        .find("<pago20:Pagos")
        .expect("find stamped <pago20:Pagos");
    let stamped_pagos_end = stamped_xml
        .find("</pago20:Pagos>")
        .expect("find stamped </pago20:Pagos>")
        + "</pago20:Pagos>".len();
    let dup_pagos_stamped = format!(
        "{}{forged_pagos}\n    {}{}",
        &stamped_xml[..stamped_pagos_start],
        &stamped_xml[stamped_pagos_start..stamped_pagos_end],
        &stamped_xml[stamped_pagos_end..]
    );
    let rep_dup_stamped = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: dup_pagos_stamped.into_bytes(),
            ..stamped_art.clone()
        })
        .unwrap();
    assert!(
        !rep_dup_stamped.valid,
        "duplicate <pago20:Pagos> on PAC-stamped CFDI MUST be rejected even with valid CSD & PAC signatures"
    );

    // (c) XSW duplicate <tfd:TimbreFiscalDigital> (genuine first, forged second) -> MUST be rejected!
    let tfd_start = stamped_xml
        .find("<tfd:TimbreFiscalDigital")
        .expect("find <tfd:TimbreFiscalDigital");
    let tfd_end = stamped_xml[tfd_start..]
        .find("/>")
        .expect("find TFD closing />")
        + tfd_start
        + 2;
    let genuine_tfd = &stamped_xml[tfd_start..tfd_end];
    let uuid_marker = "UUID=\"";
    let u_start = genuine_tfd.find(uuid_marker).unwrap() + uuid_marker.len();
    let u_end = genuine_tfd[u_start..].find('"').unwrap() + u_start;
    let forged_tfd = format!(
        "{}DEADBEEF-DEAD-BEEF-DEAD-BEEFDEADBEEF{}",
        &genuine_tfd[..u_start],
        &genuine_tfd[u_end..]
    );
    let dup_tfd_xml = format!(
        "{}{genuine_tfd}\n    {forged_tfd}{}",
        &stamped_xml[..tfd_start],
        &stamped_xml[tfd_end..]
    );
    let rep_dup_tfd = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: dup_tfd_xml.clone().into_bytes(),
            ..stamped_art.clone()
        })
        .unwrap();
    assert!(
        !rep_dup_tfd.valid,
        "duplicate <tfd:TimbreFiscalDigital> MUST be rejected even with pinned PAC cert"
    );
    assert!(
        rep_dup_tfd
            .errors
            .iter()
            .any(|e| e.contains("duplicate") && e.contains("TimbreFiscalDigital")),
        "expected duplicate TimbreFiscalDigital error, got {:?}",
        rep_dup_tfd.errors
    );
    assert!(
        pac.verify_timbre_signature(&dup_tfd_xml).is_err(),
        "verify_timbre_signature MUST reject duplicate <tfd:TimbreFiscalDigital>"
    );

    // (d) Misplaced <pago20:Pagos> and <tfd:TimbreFiscalDigital> inside <cfdi:Addenda> -> rejected!
    let misplaced_pagos_xml = unstamped_xml.replacen(
        "</cfdi:Comprobante>",
        &format!("  <cfdi:Addenda>\n    {forged_pagos}\n  </cfdi:Addenda>\n</cfdi:Comprobante>"),
        1,
    );
    let rep_misplaced_pagos = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: misplaced_pagos_xml.clone().into_bytes(),
            ..pagos_art.clone()
        })
        .unwrap();
    assert!(
        !rep_misplaced_pagos.valid,
        "misplaced <pago20:Pagos> inside <cfdi:Addenda> MUST be rejected"
    );
    assert!(
        rep_misplaced_pagos
            .errors
            .iter()
            .any(|e| e.contains("misplaced") && e.contains("Pagos")),
        "expected misplaced Pagos error, got {:?}",
        rep_misplaced_pagos.errors
    );
    assert!(
        pac.submit(ComplianceArtifact {
            content: misplaced_pagos_xml.into_bytes(),
            ..pagos_art.clone()
        })
        .is_err(),
        "MockPacTransport::submit MUST reject misplaced <pago20:Pagos> in Addenda"
    );

    let misplaced_tfd_xml = unstamped_xml.replacen(
        "</cfdi:Comprobante>",
        &format!("  <cfdi:Addenda>\n    {forged_tfd}\n  </cfdi:Addenda>\n</cfdi:Comprobante>"),
        1,
    );
    let rep_misplaced_tfd = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: misplaced_tfd_xml.clone().into_bytes(),
            ..pagos_art.clone()
        })
        .unwrap();
    assert!(
        !rep_misplaced_tfd.valid,
        "misplaced <tfd:TimbreFiscalDigital> inside <cfdi:Addenda> MUST be rejected"
    );
    assert!(
        rep_misplaced_tfd
            .errors
            .iter()
            .any(|e| e.contains("misplaced") && e.contains("TimbreFiscalDigital")),
        "expected misplaced TimbreFiscalDigital error, got {:?}",
        rep_misplaced_tfd.errors
    );
    assert!(
        pac.submit(ComplianceArtifact {
            content: misplaced_tfd_xml.into_bytes(),
            ..pagos_art.clone()
        })
        .is_err(),
        "MockPacTransport::submit MUST reject misplaced <tfd:TimbreFiscalDigital> in Addenda"
    );

    // (e) Split across duplicate <cfdi:Complemento> elements -> rejected!
    let split_comp_xml = unstamped_xml.replacen(
        "</cfdi:Complemento>",
        &format!(
            "</cfdi:Complemento>\n  <cfdi:Complemento>\n    {forged_pagos}\n  </cfdi:Complemento>"
        ),
        1,
    );
    let rep_split_comp = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: split_comp_xml.clone().into_bytes(),
            ..pagos_art.clone()
        })
        .unwrap();
    assert!(
        !rep_split_comp.valid,
        "split duplicate <cfdi:Complemento> with second <pago20:Pagos> MUST be rejected"
    );
    assert!(
        pac.submit(ComplianceArtifact {
            content: split_comp_xml.into_bytes(),
            ..pagos_art
        })
        .is_err(),
        "MockPacTransport::submit MUST reject split duplicate <cfdi:Complemento>"
    );
}

#[test]
fn mx_cfdi_complete_annex20_cadena_original_and_line_wrapped_base64_xmldsig() {
    let issuer_csd =
        CsdCredentials::generate_rsa2048("BOMCAD MX RT2", "BMM200101AB1", "30001000000500003416")
            .expect("generate issuer CSD");
    let pac_csd =
        CsdCredentials::generate_rsa2048("PAC SAT RT2", "SAT970701NN3", "30001000000500009999")
            .expect("generate PAC CSD");
    let mx_pack = MxCfdiPack::new()
        .with_csd(issuer_csd.clone())
        .with_trusted_pac_cert(pac_csd.cert_der_b64.clone());

    let mut inv = TaxInvoice {
        invoice_id: "MX-RT2-001".into(),
        series: "F".into(),
        folio: "7701".into(),
        kind: InvoiceKind::Standard,
        company: CompanyCode::from("MX01"),
        issue_datetime: dt(2026, 6, 15, 12, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        partner_company: None,
        seller: mx_seller(),
        buyer: mx_buyer(),
        payment_terms: "Net 30".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: None,
        reference_so: None,
        reference_po: None,
        wbs_id: None,
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("CFDI-RT2-PART"),
            description: "Servo Controller Assembly".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("500.00"),
            line_total: dec("1000.00"),
            commodity_code: Some("41111900".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
            tax_amount: dec("160.00"),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
    };
    mx_pack.calculate_tax(&mut inv).unwrap();
    let base_art = mx_pack.generate_einvoice(&inv).unwrap();
    let base_xml = String::from_utf8(base_art.content.clone()).unwrap();
    assert!(mx_pack.validate_artifact(&base_art).unwrap().valid);

    // 1. P0 attack: injecting <cfdi:CfdiRelacionados> onto an ALREADY-SIGNED CFDI MUST fail Sello verification!
    let rel_uuid = "11111111-2222-4333-8444-555555555555";
    let rel_block = format!(
        "  <cfdi:CfdiRelacionados TipoRelacion=\"04\">\n    <cfdi:CfdiRelacionado UUID=\"{rel_uuid}\"/>\n  </cfdi:CfdiRelacionados>\n"
    );
    let injected_xml =
        base_xml.replacen("  <cfdi:Emisor ", &format!("{rel_block}  <cfdi:Emisor "), 1);
    let injected_rep = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: injected_xml.as_bytes().to_vec(),
            ..base_art.clone()
        })
        .unwrap();
    assert!(
        !injected_rep.valid,
        "injecting <cfdi:CfdiRelacionados> onto signed CFDI MUST fail verification (valid: false)"
    );
    assert!(
        injected_rep.errors.iter().any(|e| e.contains("Sello")),
        "expected cryptographic Sello verification error, got {:?}",
        injected_rep.errors
    );

    // 2. Legitimately signed CFDI 4.0 containing ALL Annex 20 elements:
    //    InformacionGlobal, CfdiRelacionados/CfdiRelacionado, Concepto children (ACuentaTerceros,
    //    InformacionAduanera, CuentaPredial, Parte + Parte/InformacionAduanera) MUST pass!
    let full_header_inject = format!(
        "  <cfdi:InformacionGlobal Periodicidad=\"01\" Meses=\"06\" Año=\"2026\"/>\n{rel_block}"
    );
    let concepto_children_inject = "\
      <cfdi:ACuentaTerceros RfcACuentaTerceros=\"XAXX010101000\" NombreACuentaTerceros=\"TERCERO COMERCIAL SA\" RegimenFiscalACuentaTerceros=\"601\" DomicilioFiscalACuentaTerceros=\"64000\"/>\n\
      <cfdi:InformacionAduanera NumeroPedimento=\"26  47  3807  6001234\"/>\n\
      <cfdi:CuentaPredial Numero=\"1234567890\"/>\n\
      <cfdi:Parte ClaveProdServ=\"41111900\" NoIdentificacion=\"SUB-01\" Cantidad=\"1\" Unidad=\"PZA\" Descripcion=\"Tarjeta controladora\" ValorUnitario=\"250.00\" Importe=\"250.00\">\n\
        <cfdi:InformacionAduanera NumeroPedimento=\"26  47  3807  6005678\"/>\n\
      </cfdi:Parte>\n";
    let mut rich_xml = base_xml.replacen(
        "  <cfdi:Emisor ",
        &format!("{full_header_inject}  <cfdi:Emisor "),
        1,
    );
    rich_xml = rich_xml.replacen(
        "      </cfdi:Impuestos>\n    </cfdi:Concepto>",
        &format!("      </cfdi:Impuestos>\n{concepto_children_inject}    </cfdi:Concepto>"),
        1,
    );

    let rich_cadena = MxCfdiPack::build_cadena_original_from_xml(&rich_xml)
        .expect("build complete Annex 20 cadena original");
    // Verify exact SAT XSLT order: InformacionGlobal -> CfdiRelacionados -> Emisor,
    // and Concepto/Impuestos -> ACuentaTerceros -> InformacionAduanera -> CuentaPredial -> Parte -> Parte/InformacionAduanera.
    let pos_ig = rich_cadena
        .find("|01|06|2026|")
        .expect("InformacionGlobal in cadena");
    let pos_rel = rich_cadena
        .find(&format!("|04|{rel_uuid}|"))
        .expect("CfdiRelacionados in cadena");
    let pos_emisor = rich_cadena
        .find("|BMM200101AB1|")
        .expect("Emisor in cadena");
    assert!(pos_ig < pos_rel && pos_rel < pos_emisor);

    let pos_act = rich_cadena
        .find("|XAXX010101000|TERCERO COMERCIAL SA|601|64000|")
        .expect("ACuentaTerceros in cadena");
    let pos_ped1 = rich_cadena
        .find("|26 47 3807 6001234|")
        .expect("Concepto InformacionAduanera in cadena");
    let pos_pred = rich_cadena
        .find("|1234567890|")
        .expect("CuentaPredial in cadena");
    let pos_parte = rich_cadena
        .find("|41111900|SUB-01|1|PZA|Tarjeta controladora|250.00|250.00|26 47 3807 6005678|")
        .expect("Parte + Parte/InformacionAduanera in cadena");
    assert!(pos_act < pos_ped1 && pos_ped1 < pos_pred && pos_pred < pos_parte);

    // Sign rich_xml with issuer CSD and stamp TFD 1.1 WITH @Leyenda AND line-wrapped SelloSAT!
    let rich_sello = issuer_csd.sign_sha256_base64(&rich_cadena).unwrap();
    let rich_signed = replace_xml_attr_value(&rich_xml, "Sello", &rich_sello);

    // Stamp TFD 1.1 containing @Leyenda signed with pac_csd.
    let tfd_uuid = "AAAAAAAA-BBBB-4CCC-8DDD-EEEEEEEEEEEE";
    let tfd_fecha = "2026-06-15T12:01:00";
    let tfd_leyenda = "Comprobante emitido para pruebas SAT";
    let tfd_cadena = format!(
        "||1.1|{tfd_uuid}|{tfd_fecha}|SAT970701NN3|{tfd_leyenda}|{rich_sello}|{}||",
        pac_csd.no_certificado
    );
    let sello_sat = pac_csd.sign_sha256_base64(&tfd_cadena).unwrap();
    let sello_sat_wrapped = wrap_base64_lines(&sello_sat, 44);
    let tfd_block = format!(
        "  <cfdi:Complemento>\n    <tfd:TimbreFiscalDigital xmlns:tfd=\"http://www.sat.gob.mx/TimbreFiscalDigital\" xsi:schemaLocation=\"http://www.sat.gob.mx/TimbreFiscalDigital http://www.sat.gob.mx/sitio_internet/cfd/TimbreFiscalDigital/TimbreFiscalDigitalv11.xsd\" Version=\"1.1\" UUID=\"{tfd_uuid}\" FechaTimbrado=\"{tfd_fecha}\" RfcProvCertif=\"SAT970701NN3\" Leyenda=\"{tfd_leyenda}\" SelloCFD=\"{rich_sello}\" NoCertificadoSAT=\"{}\" SelloSAT=\"{sello_sat_wrapped}\"/>\n  </cfdi:Complemento>\n</cfdi:Comprobante>",
        pac_csd.no_certificado
    );
    let stamped_rich = rich_signed.replacen("</cfdi:Comprobante>", &tfd_block, 1);
    let rich_rep = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: stamped_rich.as_bytes().to_vec(),
            ..base_art.clone()
        })
        .unwrap();
    assert!(
        rich_rep.valid,
        "legitimately signed CFDI with all Annex 20 nodes + TFD @Leyenda + wrapped SelloSAT must validate: {:?}",
        rich_rep.errors
    );

    // Tampering TFD @Leyenda without re-signing SelloSAT MUST fail verification!
    let tampered_leyenda = stamped_rich.replace(tfd_leyenda, "Leyenda alterada por atacante");
    let tampered_leyenda_rep = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: tampered_leyenda.as_bytes().to_vec(),
            ..base_art.clone()
        })
        .unwrap();
    assert!(
        !tampered_leyenda_rep.valid,
        "tampering TFD @Leyenda must invalidate SelloSAT verification"
    );

    // 3. Pagos 2.0 SPEI attributes (TipoCadPago, CertPago, CadPago, SelloPago) included in cadena original!
    let pagos_req = CfdiPaymentSupplementRequest {
        receipt_id: "MX-PAGO-RT2".into(),
        series: "P".into(),
        folio: "9001".into(),
        issue_datetime: dt(2026, 6, 20, 10, 0, 0),
        seller: mx_seller(),
        buyer: mx_buyer(),
        payments: vec![Pagos20PaymentEntry {
            fecha_pago: dt(2026, 6, 20, 9, 30, 0),
            forma_de_pago_p: "03".into(),
            moneda_p: Currency::MXN,
            tipo_cambio_p: None,
            monto: dec("1160.00"),
            num_operacion: Some("SPEI-2026-001".into()),
            rfc_emisor_cta_ord: None,
            nom_banco_ord_ext: None,
            cta_ordenante: None,
            rfc_emisor_cta_ben: None,
            cta_beneficiario: Some("012180001234567890".into()),
            doctos_relacionados: vec![Pagos20RelatedDocument {
                id_documento: rel_uuid.into(),
                serie: Some("F".into()),
                folio: Some("7701".into()),
                moneda_dr: Currency::MXN,
                equivalencia_dr: None,
                num_parcialidad: 1,
                imp_saldo_ant: dec("1160.00"),
                imp_pagado: dec("1160.00"),
                objeto_imp_dr: "02".into(),
                taxes: vec![Pagos20RelatedDocTax {
                    impuesto: "002".into(),
                    tipo_factor: "Tasa".into(),
                    tasa_o_cuota: dec("0.16"),
                    is_withholding: false,
                    base_override: None,
                    importe_override: None,
                }],
            }],
        }],
    };
    let pagos_art = mx_pack.generate_pagos20_cfdi(&pagos_req).unwrap();
    let pagos_xml = String::from_utf8(pagos_art.content.clone()).unwrap();
    let spei_attrs = " TipoCadPago=\"01\" CertPago=\"QUJDRA==\" CadPago=\"||01|SPEI-CHAIN-2026||\" SelloPago=\"U0VMTE8=\"";
    let pagos_with_spei = pagos_xml.replacen(
        " CtaBeneficiario=\"012180001234567890\">",
        &format!(" CtaBeneficiario=\"012180001234567890\"{spei_attrs}>"),
        1,
    );
    // Injecting SPEI attrs without re-signing fails Sello check!
    assert!(
        !mx_pack
            .validate_artifact(&ComplianceArtifact {
                content: pagos_with_spei.as_bytes().to_vec(),
                ..pagos_art.clone()
            })
            .unwrap()
            .valid,
        "injecting Pagos 2.0 SPEI attrs onto signed receipt must fail signature check"
    );
    let spei_cadena = MxCfdiPack::build_cadena_original_from_xml(&pagos_with_spei).unwrap();
    assert!(
        spei_cadena.contains(&format!(
            "|012180001234567890|01|QUJDRA==|||01|SPEI-CHAIN-2026|||U0VMTE8=|{rel_uuid}|"
        )),
        "Pagos 2.0 cadena must include TipoCadPago|CertPago|CadPago|SelloPago right after CtaBeneficiario and before DoctoRelacionado, got: {spei_cadena}"
    );
    let spei_sello = issuer_csd.sign_sha256_base64(&spei_cadena).unwrap();
    let spei_signed = replace_xml_attr_value(&pagos_with_spei, "Sello", &spei_sello);
    let spei_rep = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: spei_signed.as_bytes().to_vec(),
            ..pagos_art
        })
        .unwrap();
    assert!(
        spei_rep.valid,
        "re-signed Pagos 2.0 with SPEI attrs must validate: {:?}",
        spei_rep.errors
    );

    // 4. P1: Line-wrapped Base64 in enveloped XMLDSig (DigestValue, SignatureValue, X509Certificate)
    //    AND verify_csd_signature MUST succeed!
    let cancel_req = CfdiCancellationRequest {
        rfc_emisor: "BMM200101AB1".into(),
        fecha: dt(2026, 6, 25, 14, 0, 0),
        folios: vec![CfdiCancellationFolio {
            uuid: rel_uuid.into(),
            motivo: CfdiCancellationMotivo::ErrorsWithoutRelation,
            folio_sustitucion: None,
        }],
    };
    let cancel_art = mx_pack.generate_cancellation(&cancel_req).unwrap();
    let mut cancel_xml = String::from_utf8(cancel_art.content).unwrap();

    // Line-wrap ds:DigestValue (re-signing ds:SignedInfo), ds:SignatureValue, and ds:X509Certificate!
    let dv_open = "<ds:DigestValue>";
    let dv_close = "</ds:DigestValue>";
    let dv_s = cancel_xml.find(dv_open).unwrap() + dv_open.len();
    let dv_e = cancel_xml[dv_s..].find(dv_close).unwrap() + dv_s;
    let wrapped_dv = format!(
        "\n      {}\n    ",
        wrap_base64_lines(&cancel_xml[dv_s..dv_e], 20)
    );
    cancel_xml = format!(
        "{}{}{}",
        &cancel_xml[..dv_s],
        wrapped_dv,
        &cancel_xml[dv_e..]
    );

    // Re-sign <ds:SignedInfo> (with xmlns:ds per sign_enveloped_xmldsig / C14N) over the wrapped <ds:DigestValue>.
    let si_s = cancel_xml.find("<ds:SignedInfo>").unwrap();
    let si_e =
        cancel_xml[si_s..].find("</ds:SignedInfo>").unwrap() + si_s + "</ds:SignedInfo>".len();
    let si_with_ns = cancel_xml[si_s..si_e].replacen(
        "<ds:SignedInfo>",
        "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
        1,
    );
    let c14n_si = bomcad_compliance::xml_util::canonicalize_xml_c14n(&si_with_ns).unwrap();
    let new_sig = issuer_csd
        .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
        .unwrap();
    let sv_open = "<ds:SignatureValue>";
    let sv_close = "</ds:SignatureValue>";
    let sv_s = cancel_xml.find(sv_open).unwrap() + sv_open.len();
    let sv_e = cancel_xml[sv_s..].find(sv_close).unwrap() + sv_s;
    cancel_xml = format!(
        "{}\n    {}\n  {}",
        &cancel_xml[..sv_s],
        wrap_base64_lines(&new_sig, 40),
        &cancel_xml[sv_e..]
    );

    let cert_open = "<ds:X509Certificate>";
    let cert_close = "</ds:X509Certificate>";
    let cert_s = cancel_xml.find(cert_open).unwrap() + cert_open.len();
    let cert_e = cancel_xml[cert_s..].find(cert_close).unwrap() + cert_s;
    let wrapped_cert = format!(
        "\n    {}\n  ",
        wrap_base64_lines(&cancel_xml[cert_s..cert_e], 64)
    );
    cancel_xml = format!(
        "{}{}{}",
        &cancel_xml[..cert_s],
        wrapped_cert,
        &cancel_xml[cert_e..]
    );

    let cancel_rep = verify_cancellation_xml(&cancel_xml).unwrap();
    assert!(
        cancel_rep.valid,
        "line-wrapped Base64 DigestValue, SignatureValue & X509Certificate in XMLDSig must validate: {:?}",
        cancel_rep.errors
    );

    // Also verify DigestValue line-wrapping (re-signing SignedInfo over the wrapped DigestValue)
    // AND verify_csd_signature with line-wrapped Sello & Certificado.
    assert!(
        verify_csd_signature(
            &rich_cadena,
            &wrap_base64_lines(&rich_sello, 32),
            &wrap_base64_lines(&issuer_csd.cert_der_b64, 64),
        )
        .unwrap(),
        "verify_csd_signature must strip ASCII whitespace from line-wrapped Base64"
    );
}
