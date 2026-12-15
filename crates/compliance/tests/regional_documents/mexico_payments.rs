use super::*;

#[test]
fn mx_ppd_invoice_to_partial_and_final_pagos20_validated_by_real_xmllint_and_openssl() {
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    // Step 1: Issue and stamp original PPD CFDI 4.0 invoice (10,000.00 + 16% IVA = 11,600.00 MXN)
    let mut ppd_invoice = TaxInvoice {
        invoice_id: "MX-PPD-2026-0001".into(),
        company: CompanyCode::new("MX01"),
        series: "F".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 5, 1, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller(),
        buyer: mx_buyer(),
        payment_terms: "60 dias credito".into(),
        payment_method: "PPD".into(),
        payment_form: "99".into(),
        buyer_reference: Some("G01".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("CHASSIS-CNC-01"),
            description: "Chasis mecanizado CNC aluminio 6061".into(),
            quantity: dec("10"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("25172500".into()),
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
        reference_po: Some("OC-MX-5501".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let calc = pack.calculate_tax(&mut ppd_invoice).unwrap();
    assert_eq!(calc.total_tax, dec("1600.00"));
    assert_eq!(ppd_invoice.grand_total, dec("11600.00"));

    let ppd_pre = pack.generate_einvoice(&ppd_invoice).unwrap();
    let ppd_xml_pre = String::from_utf8(ppd_pre.content.clone()).unwrap();
    assert!(ppd_xml_pre.contains("MetodoPago=\"PPD\""));
    assert!(ppd_xml_pre.contains("FormaPago=\"99\""));

    let ppd_stamped = pac.submit(ppd_pre).unwrap();
    let ppd_uuid = ppd_stamped.fiscal_uuid.clone().expect("stamped PPD UUID");
    assert!(ppd_stamped.validation.as_ref().unwrap().valid);

    // Step 2: Partial Payment #1 (5,800.00 MXN -> BaseDR 5,000.00 + IVA 800.00, SaldoInsoluto 5,800.00)
    let pago1_req = CfdiPaymentSupplementRequest {
        receipt_id: "MX-REP-2026-0001".into(),
        series: "P".into(),
        folio: "2001".into(),
        issue_datetime: dt(2026, 5, 15, 14, 30, 0),
        seller: mx_seller(),
        buyer: mx_buyer(),
        payments: vec![Pagos20PaymentEntry {
            fecha_pago: dt(2026, 5, 15, 12, 0, 0),
            forma_de_pago_p: "03".into(),
            moneda_p: Currency::MXN,
            tipo_cambio_p: None,
            monto: dec("5800.00"),
            num_operacion: Some("SPEI-20260515-0001".into()),
            rfc_emisor_cta_ord: None,
            nom_banco_ord_ext: None,
            cta_ordenante: None,
            rfc_emisor_cta_ben: None,
            cta_beneficiario: None,
            doctos_relacionados: vec![Pagos20RelatedDocument {
                id_documento: ppd_uuid.clone(),
                serie: Some("F".into()),
                folio: Some("1001".into()),
                moneda_dr: Currency::MXN,
                equivalencia_dr: None,
                num_parcialidad: 1,
                imp_saldo_ant: dec("11600.00"),
                imp_pagado: dec("5800.00"),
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

    let pago1_pre = pack.generate_pagos20_cfdi(&pago1_req).unwrap();
    assert!(
        pago1_pre.validation.as_ref().unwrap().valid,
        "pre-stamp Pagos 2.0 #1 errors: {:?}",
        pago1_pre.validation
    );
    let pago1_stamped = pac.submit(pago1_pre).unwrap();
    assert!(pago1_stamped.fiscal_uuid.is_some());
    let pago1_xml = String::from_utf8(pago1_stamped.content.clone()).unwrap();

    // Verify all mandatory SAT CFDI 4.0 Pagos 2.0 XML fields
    assert!(pago1_xml.contains("TipoDeComprobante=\"P\""));
    assert!(pago1_xml.contains("SubTotal=\"0\""));
    assert!(pago1_xml.contains("Total=\"0\""));
    assert!(pago1_xml.contains("Moneda=\"XXX\""));
    assert!(pago1_xml.contains("UsoCFDI=\"CP01\""));
    assert!(pago1_xml.contains("ClaveProdServ=\"84111506\""));
    assert!(pago1_xml.contains("ClaveUnidad=\"ACT\""));
    assert!(pago1_xml.contains("ObjetoImp=\"01\""));
    assert!(pago1_xml.contains("Descripcion=\"Pago\""));
    assert!(pago1_xml.contains("<pago20:Pagos Version=\"2.0\">"));
    assert!(pago1_xml.contains("TotalTrasladosBaseIVA16=\"5000.00\""));
    assert!(pago1_xml.contains("TotalTrasladosImpuestoIVA16=\"800.00\""));
    assert!(pago1_xml.contains("MontoTotalPagos=\"5800.00\""));
    assert!(pago1_xml.contains(&format!("IdDocumento=\"{ppd_uuid}\"")));
    assert!(pago1_xml.contains("NumParcialidad=\"1\""));
    assert!(pago1_xml.contains("ImpSaldoAnt=\"11600.00\""));
    assert!(pago1_xml.contains("ImpPagado=\"5800.00\""));
    assert!(pago1_xml.contains("ImpSaldoInsoluto=\"5800.00\""));
    assert!(pago1_xml.contains("ObjetoImpDR=\"02\""));
    assert!(pago1_xml.contains("<pago20:ImpuestosDR>"));
    assert!(pago1_xml.contains("<pago20:ImpuestosP>"));
    assert!(pago1_xml.contains("tfd:TimbreFiscalDigital"));

    // Independent re-validation via MxCfdiPack::validate_artifact (cfdv40-pagos20-tfd11.xsd + Pagos20.xsd + TFD + OpenSSL!)
    let pago1_recheck = pack.validate_artifact(&pago1_stamped).unwrap();
    assert!(
        pago1_recheck.valid,
        "stamped Pagos 2.0 #1 validation errors: {:?}",
        pago1_recheck.errors
    );
    assert!(pago1_recheck.validator.contains("Pagos20.xsd"));
    assert!(
        pago1_recheck
            .validator
            .contains("TimbreFiscalDigitalv11.xsd")
    );
    assert!(pac.verify_timbre_signature(&pago1_xml).unwrap());

    // Verify independent OpenSSL CSD verification on Pagos 2.0 cadena original
    let cadena1 = MxCfdiPack::build_cadena_original_from_xml(&pago1_xml).unwrap();
    assert!(cadena1.contains("|2.0|5000.00|800.00|5800.00|"));
    assert!(cadena1.contains(&format!("|{ppd_uuid}|")));
    let sello1 = pago1_stamped.digital_signature.as_deref().unwrap();
    let cert_start = pago1_xml.find(" Certificado=\"").unwrap() + " Certificado=\"".len();
    let cert_end = pago1_xml[cert_start..].find('"').unwrap() + cert_start;
    assert!(verify_csd_signature(&cadena1, sello1, &pago1_xml[cert_start..cert_end]).unwrap());

    // Step 3: Final Payment #2 (remaining 5,800.00 MXN -> ImpSaldoInsoluto = 0.00)
    let pago2_req = CfdiPaymentSupplementRequest {
        receipt_id: "MX-REP-2026-0002".into(),
        series: "P".into(),
        folio: "2002".into(),
        issue_datetime: dt(2026, 6, 15, 16, 0, 0),
        seller: mx_seller(),
        buyer: mx_buyer(),
        payments: vec![Pagos20PaymentEntry {
            fecha_pago: dt(2026, 6, 15, 15, 0, 0),
            forma_de_pago_p: "03".into(),
            moneda_p: Currency::MXN,
            tipo_cambio_p: None,
            monto: dec("5800.00"),
            num_operacion: Some("SPEI-20260615-0002".into()),
            rfc_emisor_cta_ord: None,
            nom_banco_ord_ext: None,
            cta_ordenante: None,
            rfc_emisor_cta_ben: None,
            cta_beneficiario: None,
            doctos_relacionados: vec![Pagos20RelatedDocument {
                id_documento: ppd_uuid.clone(),
                serie: Some("F".into()),
                folio: Some("1001".into()),
                moneda_dr: Currency::MXN,
                equivalencia_dr: None,
                num_parcialidad: 2,
                imp_saldo_ant: dec("5800.00"),
                imp_pagado: dec("5800.00"),
                objeto_imp_dr: "02".into(),
                taxes: Vec::new(), // Defaults cleanly to 16% IVA
            }],
        }],
    };

    let pago2_pre = pack.generate_pagos20_cfdi(&pago2_req).unwrap();
    let pago2_stamped = pac.submit(pago2_pre).unwrap();
    let pago2_xml = String::from_utf8(pago2_stamped.content.clone()).unwrap();
    assert!(pago2_xml.contains("NumParcialidad=\"2\""));
    assert!(pago2_xml.contains("ImpSaldoAnt=\"5800.00\""));
    assert!(pago2_xml.contains("ImpPagado=\"5800.00\""));
    assert!(pago2_xml.contains("ImpSaldoInsoluto=\"0.00\""));
    let pago2_recheck = pack.validate_artifact(&pago2_stamped).unwrap();
    assert!(
        pago2_recheck.valid,
        "stamped Pagos 2.0 #2 validation errors: {:?}",
        pago2_recheck.errors
    );
    assert!(pac.verify_timbre_signature(&pago2_xml).unwrap());

    // Negative tamper test: corrupting ImpPagado inside Pagos 2.0 XML fails BOTH math & CSD signature
    let tampered_xml = pago2_xml.replacen("ImpPagado=\"5800.00\"", "ImpPagado=\"5700.00\"", 1);
    let tampered_artifact = ComplianceArtifact {
        content: tampered_xml.into_bytes(),
        ..pago2_stamped.clone()
    };
    let bad_report = pack.validate_artifact(&tampered_artifact).unwrap();
    assert!(
        !bad_report.valid,
        "tampered Pagos 2.0 XML must fail validation"
    );
    assert!(
        bad_report
            .errors
            .iter()
            .any(|e| e.contains("Pagos20-Math") || e.contains("CFDI-Signature")),
        "expected Pagos20-Math & CFDI-Signature errors, got: {:?}",
        bad_report.errors
    );

    // Negative XSD tamper test: injecting bogus attribute inside <pago20:Pagos> fails Pagos20.xsd!
    let xsd_broken_xml =
        pago2_xml.replacen("FormaDePagoP=\"03\"", "FormaDePagoP=\"INVALID_CODE\"", 1);
    let xsd_broken_art = ComplianceArtifact {
        content: xsd_broken_xml.into_bytes(),
        ..pago2_stamped
    };
    let xsd_bad = pack.validate_artifact(&xsd_broken_art).unwrap();
    assert!(!xsd_bad.valid);
    assert!(
        xsd_bad
            .errors
            .iter()
            .any(|e| e.contains("SAT-XSD") || e.contains("SAT-PAGOS20-XSD")),
        "expected SAT XSD error on invalid FormaDePagoP, got: {:?}",
        xsd_bad.errors
    );
}

#[test]
fn mx_pagos20_equivalencia_dr_10dp_cross_currency_reconciles() {
    // Paying $10,000.00 USD (MonedaDR=USD) in MXN (MonedaP=MXN, Monto=175000.00,
    // EquivalenciaDR=1/17.50=0.0571428571...) previously truncated EquivalenciaDR to 6dp
    // ("0.057143"), causing 10000/0.057143=174999.56 != 175000.00 (0.44 MXN drift).
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let equiv = Decimal::ONE / dec("17.50");

    let pagos_art = mx_pack
        .generate_pagos20_cfdi(&CfdiPaymentSupplementRequest {
            receipt_id: "PAG-CROSS-10DP".into(),
            series: "P".into(),
            folio: "8001".into(),
            issue_datetime: dt(2026, 7, 10, 12, 0, 0),
            seller: mx_seller(),
            buyer: mx_buyer(),
            payments: vec![Pagos20PaymentEntry {
                fecha_pago: dt(2026, 7, 10, 11, 30, 0),
                forma_de_pago_p: "03".into(),
                moneda_p: Currency::MXN,
                tipo_cambio_p: None,
                monto: dec("175000.00"),
                num_operacion: Some("SPEI-8001".into()),
                rfc_emisor_cta_ord: None,
                nom_banco_ord_ext: None,
                cta_ordenante: None,
                rfc_emisor_cta_ben: None,
                cta_beneficiario: None,
                doctos_relacionados: vec![Pagos20RelatedDocument {
                    id_documento: "11111111-2222-3333-4444-555555555555".into(),
                    serie: Some("A".into()),
                    folio: Some("1001".into()),
                    moneda_dr: Currency::USD,
                    equivalencia_dr: Some(equiv),
                    num_parcialidad: 1,
                    imp_saldo_ant: dec("10000.00"),
                    imp_pagado: dec("10000.00"),
                    objeto_imp_dr: "02".into(),
                    taxes: Vec::new(),
                }],
            }],
        })
        .expect("generate cross-currency USD->MXN Pagos 2.0");

    let xml = String::from_utf8(pagos_art.content.clone()).unwrap();
    assert!(
        xml.contains("EquivalenciaDR=\"0.0571428571\""),
        "EquivalenciaDR must serialize to 10dp (0.0571428571), got:\n{xml}"
    );
    let rep = pagos_art.validation.as_ref().expect("validation report");
    assert!(
        rep.valid,
        "cross-currency Pagos 2.0 MUST validate cleanly, got {:?}",
        rep.errors
    );

    let stamped = pac
        .submit(pagos_art)
        .expect("MockPacTransport::submit must accept cross-currency Pagos 2.0");
    let stamped_rep = mx_pack.validate_artifact(&stamped).unwrap();
    assert!(
        stamped_rep.valid,
        "stamped cross-currency Pagos 2.0 MUST validate cleanly, got {:?}",
        stamped_rep.errors
    );
}

#[test]
fn mx_pagos20_requires_fx_rates_and_reconciles_impuestos_and_totales() {
    // (1) USD Pagos 2.0 with stripped TipoCambioP and zeroed TotalTrasladosImpuestoIVA16 +
    //     MontoTotalPagos=1160.00 (re-signed with CSD) MUST fail BOTH TipoCambioP and Totales checks.
    // (2) Valid TipoCambioP with tampered Totales/@TotalTrasladosImpuestoIVA16=0.00 MUST fail.
    // (3) Cross-currency DoctoRelacionado (MonedaDR=USD, MonedaP=MXN) with stripped EquivalenciaDR
    //     MUST fail instead of silently defaulting to 1.0.
    let csd = CsdCredentials::generate_rsa2048(
        "BOMCAD MEXICO SA DE CV",
        "BMM200101AB1",
        "30001000000500003416",
    )
    .expect("generate test CSD");
    let mx_pack = MxCfdiPack::new().with_csd(csd.clone());
    let pac = MockPacTransport::new();

    let pagos_art = mx_pack
        .generate_pagos20_cfdi(&CfdiPaymentSupplementRequest {
            receipt_id: "PAG-P4-07-USD".into(),
            series: "P".into(),
            folio: "4007".into(),
            issue_datetime: dt(2026, 7, 10, 14, 0, 0),
            seller: mx_seller(),
            buyer: mx_buyer(),
            payments: vec![Pagos20PaymentEntry {
                fecha_pago: dt(2026, 7, 10, 13, 30, 0),
                forma_de_pago_p: "03".into(),
                moneda_p: Currency::USD,
                tipo_cambio_p: Some(dec("18.5000")),
                monto: dec("1160.00"),
                num_operacion: Some("WIRE-4007".into()),
                rfc_emisor_cta_ord: None,
                nom_banco_ord_ext: None,
                cta_ordenante: None,
                rfc_emisor_cta_ben: None,
                cta_beneficiario: None,
                doctos_relacionados: vec![Pagos20RelatedDocument {
                    id_documento: "11111111-2222-3333-4444-555555555555".into(),
                    serie: Some("A".into()),
                    folio: Some("1001".into()),
                    moneda_dr: Currency::USD,
                    equivalencia_dr: None,
                    num_parcialidad: 1,
                    imp_saldo_ant: dec("1160.00"),
                    imp_pagado: dec("1160.00"),
                    objeto_imp_dr: "02".into(),
                    taxes: Vec::new(),
                }],
            }],
        })
        .expect("generate valid USD Pagos 2.0");
    assert!(
        pagos_art.validation.as_ref().unwrap().valid,
        "baseline USD Pagos 2.0 must pass, got {:?}",
        pagos_art.validation.as_ref().unwrap().errors
    );
    let xml = String::from_utf8(pagos_art.content.clone()).unwrap();
    assert!(xml.contains("TotalTrasladosImpuestoIVA16=\"2960.00\""));
    assert!(xml.contains("MontoTotalPagos=\"21460.00\""));

    // (1) Exact repro: strip TipoCambioP, set TotalTrasladosImpuestoIVA16="0.00" and MontoTotalPagos="1160.00"
    let tampered1 = xml
        .replace(" TipoCambioP=\"18.5000\"", "")
        .replace(
            "TotalTrasladosImpuestoIVA16=\"2960.00\"",
            "TotalTrasladosImpuestoIVA16=\"0.00\"",
        )
        .replace(
            "MontoTotalPagos=\"21460.00\"",
            "MontoTotalPagos=\"1160.00\"",
        );
    let resigned1 = resign_mx_cfdi_xml(&tampered1, &csd);
    let rep1 = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned1.clone().into_bytes(),
            ..pagos_art.clone()
        })
        .unwrap();
    assert!(
        !rep1.valid,
        "USD Pagos 2.0 with stripped TipoCambioP and zeroed IVA16 MUST be rejected"
    );
    assert!(
        rep1.errors.iter().any(|e| e.contains("TipoCambioP")),
        "expected missing TipoCambioP error, got {:?}",
        rep1.errors
    );
    assert!(
        rep1.errors
            .iter()
            .any(|e| e.contains("TotalTrasladosImpuestoIVA16")),
        "expected TotalTrasladosImpuestoIVA16 mismatch error, got {:?}",
        rep1.errors
    );
    assert!(
        pac.submit(ComplianceArtifact {
            content: resigned1.into_bytes(),
            ..pagos_art.clone()
        })
        .is_err(),
        "MockPacTransport::submit MUST reject tampered Pagos 2.0"
    );

    // (2) Keep valid TipoCambioP="18.5000" and MontoTotalPagos="21460.00", tamper ONLY TotalTrasladosImpuestoIVA16="0.00"
    let tampered2 = xml.replace(
        "TotalTrasladosImpuestoIVA16=\"2960.00\"",
        "TotalTrasladosImpuestoIVA16=\"0.00\"",
    );
    let resigned2 = resign_mx_cfdi_xml(&tampered2, &csd);
    let rep2 = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned2.into_bytes(),
            ..pagos_art.clone()
        })
        .unwrap();
    assert!(
        !rep2.valid,
        "tampered Totales/@TotalTrasladosImpuestoIVA16 MUST be rejected"
    );
    assert!(
        rep2.errors
            .iter()
            .any(|e| e.contains("TotalTrasladosImpuestoIVA16")),
        "expected TotalTrasladosImpuestoIVA16 error, got {:?}",
        rep2.errors
    );

    // (3) Strip EquivalenciaDR on a cross-currency Pago (MonedaP=MXN, MonedaDR=USD) -> rejected!
    let cross_art = mx_pack
        .generate_pagos20_cfdi(&CfdiPaymentSupplementRequest {
            receipt_id: "PAG-P4-07-CROSS".into(),
            series: "P".into(),
            folio: "4008".into(),
            issue_datetime: dt(2026, 7, 10, 14, 0, 0),
            seller: mx_seller(),
            buyer: mx_buyer(),
            payments: vec![Pagos20PaymentEntry {
                fecha_pago: dt(2026, 7, 10, 13, 30, 0),
                forma_de_pago_p: "03".into(),
                moneda_p: Currency::MXN,
                tipo_cambio_p: None,
                monto: dec("11600.00"),
                num_operacion: Some("SPEI-4008".into()),
                rfc_emisor_cta_ord: None,
                nom_banco_ord_ext: None,
                cta_ordenante: None,
                rfc_emisor_cta_ben: None,
                cta_beneficiario: None,
                doctos_relacionados: vec![Pagos20RelatedDocument {
                    id_documento: "11111111-2222-3333-4444-555555555555".into(),
                    serie: Some("A".into()),
                    folio: Some("1001".into()),
                    moneda_dr: Currency::USD,
                    equivalencia_dr: Some(dec("0.100000")), // 10 MXN per USD: 1160 USD / 0.1 = 11600 MXN
                    num_parcialidad: 1,
                    imp_saldo_ant: dec("1160.00"),
                    imp_pagado: dec("1160.00"),
                    objeto_imp_dr: "02".into(),
                    taxes: Vec::new(),
                }],
            }],
        })
        .expect("generate cross-currency Pagos 2.0");
    assert!(cross_art.validation.as_ref().unwrap().valid);
    let cross_xml = String::from_utf8(cross_art.content.clone()).unwrap();
    let tampered_eq = cross_xml.replace(" EquivalenciaDR=\"0.100000\"", "");
    let resigned_eq = resign_mx_cfdi_xml(&tampered_eq, &csd);
    let rep_eq = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned_eq.into_bytes(),
            ..cross_art
        })
        .unwrap();
    assert!(
        !rep_eq.valid,
        "cross-currency Pagos 2.0 with stripped EquivalenciaDR MUST be rejected"
    );
    assert!(
        rep_eq.errors.iter().any(|e| e.contains("EquivalenciaDR")),
        "expected missing EquivalenciaDR error, got {:?}",
        rep_eq.errors
    );
}
