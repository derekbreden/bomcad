use super::*;

#[test]
fn mx_usd_pagos20_with_retenciones_and_fr_it_credit_notes_validated_by_real_xmllint() {
    // 1. Multi-currency USD Pagos 2.0 with IVA traslado + ISR withholding converted to MXN Totales
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let orig_usd_uuid = "BBBBBBBB-CCCC-4DDD-8EEE-FFFFFFFFFFFF";

    // Base = 1000.00 USD, +16% IVA (160.00) -10% ISR withholding (100.00) -> net payable = 1060.00 USD
    // FX TipoCambioP = 17.5000 MXN/USD -> MontoTotalPagos = 18550.00 MXN, BaseIVA16 = 17500.00, IVA16 = 2800.00, RetISR = 1750.00
    let usd_pago_req = CfdiPaymentSupplementRequest {
        receipt_id: "MX-REP-USD-2026-0001".into(),
        series: "PU".into(),
        folio: "3001".into(),
        issue_datetime: dt(2026, 6, 22, 13, 0, 0),
        seller: mx_seller(),
        buyer: mx_buyer(),
        payments: vec![Pagos20PaymentEntry {
            fecha_pago: dt(2026, 6, 22, 10, 0, 0),
            forma_de_pago_p: "03".into(),
            moneda_p: Currency::USD,
            tipo_cambio_p: Some(dec("17.5000")),
            monto: dec("1060.00"),
            num_operacion: Some("WIRE-USD-9901".into()),
            rfc_emisor_cta_ord: None,
            nom_banco_ord_ext: None,
            cta_ordenante: None,
            rfc_emisor_cta_ben: None,
            cta_beneficiario: None,
            doctos_relacionados: vec![Pagos20RelatedDocument {
                id_documento: orig_usd_uuid.into(),
                serie: Some("FU".into()),
                folio: Some("501".into()),
                moneda_dr: Currency::USD,
                equivalencia_dr: None,
                num_parcialidad: 1,
                imp_saldo_ant: dec("1060.00"),
                imp_pagado: dec("1060.00"),
                objeto_imp_dr: "02".into(),
                taxes: vec![
                    Pagos20RelatedDocTax {
                        impuesto: "002".into(),
                        tipo_factor: "Tasa".into(),
                        tasa_o_cuota: dec("0.16"),
                        is_withholding: false,
                        base_override: None,
                        importe_override: None,
                    },
                    Pagos20RelatedDocTax {
                        impuesto: "001".into(),
                        tipo_factor: "Tasa".into(),
                        tasa_o_cuota: dec("0.10"),
                        is_withholding: true,
                        base_override: None,
                        importe_override: None,
                    },
                ],
            }],
        }],
    };

    let usd_pre = mx_pack.generate_pagos20_cfdi(&usd_pago_req).unwrap();
    assert!(
        usd_pre.validation.as_ref().unwrap().valid,
        "USD Pagos 2.0 pre-stamp errors: {:?}",
        usd_pre.validation
    );
    let usd_stamped = pac.submit(usd_pre).unwrap();
    let usd_xml = String::from_utf8(usd_stamped.content.clone()).unwrap();
    assert!(usd_xml.contains("MonedaP=\"USD\""));
    assert!(usd_xml.contains("TipoCambioP=\"17.5000\""));
    assert!(usd_xml.contains("TotalRetencionesISR=\"1750.00\""));
    assert!(usd_xml.contains("TotalTrasladosBaseIVA16=\"17500.00\""));
    assert!(usd_xml.contains("TotalTrasladosImpuestoIVA16=\"2800.00\""));
    assert!(usd_xml.contains("MontoTotalPagos=\"18550.00\""));
    assert!(usd_xml.contains("<pago20:RetencionesDR>"));
    assert!(usd_xml.contains("<pago20:RetencionesP>"));
    assert!(mx_pack.validate_artifact(&usd_stamped).unwrap().valid);
    assert!(pac.verify_timbre_signature(&usd_xml).unwrap());

    // 2. France Factur-X Credit Note (TypeCode=381) validated against official CII D16B + Factur-X EN16931 XSD
    let fr_pack = FrFacturXPack::default();
    let fr_cn = TaxInvoice {
        invoice_id: "AV-FR-2026-0005".into(),
        company: CompanyCode::new("FR01"),
        series: "AV".into(),
        folio: "0005".into(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: dt(2026, 6, 1, 9, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: fr_seller(),
        buyer: fr_buyer(),
        payment_terms: "Avoir sur facture FAC-FR-2026-0101".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("FAC-FR-2026-0101".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("ACTUATOR-FR-20"),
            description: "Retour actionneur industriel".into(),
            quantity: dec("1"),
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
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let fr_cn_art = fr_pack.generate_einvoice(&fr_cn).unwrap();
    assert!(fr_cn_art.validation.as_ref().unwrap().valid);
    let fr_cn_xml = String::from_utf8(fr_cn_art.content).unwrap();
    assert!(fr_cn_xml.contains("<ram:TypeCode>381</ram:TypeCode>"));

    // 3. Italy FatturaPA v1.2.2 Credit Note (TD04) with domestic reverse-charge Natura N6.6 (electronic products)
    let it_pack = ItFatturaPaPack::default();
    let it_cn = TaxInvoice {
        invoice_id: "NC-2026-0008".into(),
        company: CompanyCode::new("IT01"),
        series: "NC".into(),
        folio: "00008".into(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: dt(2026, 6, 5, 11, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 6, 20).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller(),
        buyer: it_buyer(),
        payment_terms: "Nota di credito storno parziale".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("MCU-BOARD-N66"),
            description: "Microprocessori industriali (reverse charge art. 17 c.6 lett. c)".into(),
            quantity: dec("4"),
            unit: Unit::Ea,
            unit_price: dec("125.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "N6.6".into(),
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
    let it_cn_art = it_pack.generate_einvoice(&it_cn).unwrap();
    assert!(
        it_cn_art.validation.as_ref().unwrap().valid,
        "IT TD04 N6.6 credit note failed: {:?}",
        it_cn_art.validation
    );
    let it_cn_xml = String::from_utf8(it_cn_art.content).unwrap();
    assert!(it_cn_xml.contains("<TipoDocumento>TD04</TipoDocumento>"));
    assert!(it_cn_xml.contains("<Natura>N6.6</Natura>"));
}

#[test]
fn it_fatturapa_high_precision_unit_price_and_mx_cfdi_6dp_quantity_validate_cleanly() {
    // (1) IT FatturaPA preserves up to 8 decimals on PrezzoUnitario / Quantita (min 2 decimals)
    //     so 100 * 0.125 = 12.50 reconciles under [SDI-00423] and FatturaPA XSD.
    let it_pack = ItFatturaPaPack::default();
    let it_inv = TaxInvoice {
        invoice_id: "IT-PREC-2026-0001".into(),
        company: CompanyCode::new("IT01"),
        series: "FT".into(),
        folio: "00125".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 18, 9, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 18).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller(),
        buyer: it_buyer(),
        payment_terms: "30 gg".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("RIVET-3MM"),
                description: "Aluminum Blind Rivet 3mm".into(),
                quantity: dec("100"),
                unit: Unit::Ea,
                unit_price: dec("0.125"),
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
                part_id: PartId::new("TUBE-CU-6MM"),
                description: "Copper Capillary Tubing".into(),
                quantity: dec("1.125"),
                unit: Unit::M,
                unit_price: dec("10.123456"),
                line_total: Decimal::ZERO,
                commodity_code: None,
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
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let it_art = it_pack
        .generate_einvoice(&it_inv)
        .expect("generate high-precision IT FatturaPA");
    let it_rep = it_art.validation.as_ref().unwrap();
    assert!(
        it_rep.valid,
        "FatturaPA with unit_price=0.125 and qty=1.125 must pass XSD + SDI-00423, got: {:?}",
        it_rep.errors
    );
    let it_xml = String::from_utf8(it_art.content).unwrap();
    assert!(it_xml.contains("<Quantita>100.00</Quantita>"));
    assert!(it_xml.contains("<PrezzoUnitario>0.125</PrezzoUnitario>"));
    assert!(it_xml.contains("<PrezzoTotale>12.50</PrezzoTotale>"));
    assert!(it_xml.contains("<Quantita>1.125</Quantita>"));
    assert!(it_xml.contains("<PrezzoUnitario>10.123456</PrezzoUnitario>"));

    // (2) MX CFDI 4.0 rounds Cantidad to <= 6 decimals (obeying cfdv40.xsd fractionDigits=6)
    //     and preserves up to 6 decimals on ValorUnitario.
    let mx_pack = MxCfdiPack::new();
    let mx_inv = TaxInvoice {
        invoice_id: "MX-PREC-2026-0001".into(),
        company: CompanyCode::new("MX01"),
        series: "F".into(),
        folio: "8002".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 18, 12, 30, 0),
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
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("WIRE-CU-18AWG"),
                description: "Copper Wire Reel".into(),
                quantity: dec("1.1234567"),
                unit: Unit::Kg,
                unit_price: dec("100.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("26121600".into()),
                tax_category: "02".into(),
                tax_rate: dec("0.16"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("PIN-TERM-01"),
                description: "Crimp Terminal Pin".into(),
                quantity: dec("100"),
                unit: Unit::Ea,
                unit_price: dec("0.125"),
                line_total: Decimal::ZERO,
                commodity_code: Some("39121400".into()),
                tax_category: "02".into(),
                tax_rate: dec("0.16"),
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

    let mx_art = mx_pack
        .generate_einvoice(&mx_inv)
        .expect("generate high-precision MX CFDI");
    let mx_rep = mx_art.validation.as_ref().unwrap();
    assert!(
        mx_rep.valid,
        "MX CFDI with 7-decimal quantity must round to 6 decimals and pass cfdv40.xsd, got: {:?}",
        mx_rep.errors
    );
    let mx_xml = String::from_utf8(mx_art.content).unwrap();
    assert!(mx_xml.contains("Cantidad=\"1.123457\""));
    assert!(mx_xml.contains("ValorUnitario=\"0.125\""));
}

#[test]
fn mx_cfdi_and_de_ubl_ignore_keywords_and_comments_in_dispatch() {
    // (a) MX CFDI 4.0 with "pago20:Pagos" and "TimbreFiscalDigital" inside Concepto/@Descripcion
    //     must validate cleanly and be accepted by MockPacTransport::submit.
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let mx_inv = TaxInvoice {
        invoice_id: "MX-DISP-0001".into(),
        company: CompanyCode::new("MX01"),
        series: "F".into(),
        folio: "9101".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 20, 14, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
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
            part_id: PartId::new("SVC-PAC-01"),
            description: "Servicio de pago20:Pagos y TimbreFiscalDigital PAC".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("81112000".into()),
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

    let cfdi_art = mx_pack
        .generate_einvoice(&mx_inv)
        .expect("generate MX CFDI with keyword description");
    let cfdi_rep = cfdi_art.validation.as_ref().unwrap();
    assert!(
        cfdi_rep.valid,
        "CFDI 4.0 with 'pago20:Pagos' & 'TimbreFiscalDigital' in Descripcion must validate cleanly, got {:?}",
        cfdi_rep.errors
    );

    let stamped = pac
        .submit(cfdi_art.clone())
        .expect("MockPacTransport::submit must NOT treat Descripcion text as existing TFD");
    assert!(
        mx_pack.validate_artifact(&stamped).unwrap().valid,
        "stamped CFDI with keyword description must validate cleanly"
    );

    // (b) Valid MX CFDI 4.0 containing XML comment `<!-- <Cancelacion -->` must NOT misroute to verify_cancellation_xml
    let cfdi_xml = String::from_utf8(cfdi_art.content.clone()).unwrap();
    let commented_cfdi_xml = cfdi_xml.replacen(
        "<cfdi:Comprobante",
        "<!-- <Cancelacion decoy -->\n<cfdi:Comprobante",
        1,
    );
    let commented_cfdi_art = ComplianceArtifact {
        content: commented_cfdi_xml.into_bytes(),
        ..cfdi_art
    };
    let commented_rep = mx_pack.validate_artifact(&commented_cfdi_art).unwrap();
    assert!(
        commented_rep.valid,
        "CFDI 4.0 with <!-- <Cancelacion --> comment must NOT misroute to cancellation validator, got {:?}",
        commented_rep.errors
    );
    assert!(
        commented_rep.validator.contains("cfdv40.xsd"),
        "expected cfdv40.xsd validator, got {}",
        commented_rep.validator
    );

    // (c) Valid DE UBL 2.1 Invoice containing CreditNote namespace URI in line description
    //     must still validate against UBL-Invoice-2.1.xsd (NOT UBL-CreditNote-2.1.xsd).
    let de_pack = bomcad_compliance::DeEuCompliancePack::default();
    let de_inv = TaxInvoice {
        invoice_id: "RE-DISP-2026-01".into(),
        company: CompanyCode::new("DE01"),
        series: "RE".into(),
        folio: "01".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 20, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "BOMCAD Precision GmbH".into(),
            tax_id: "DE298765432".into(),
            country_iso2: "DE".into(),
            postal_code: "80333".into(),
            state: "BY".into(),
            city: "Muenchen".into(),
            street: "Industriestrasse 42".into(),
            tax_regime: None,
            email: Some("billing@bomcad-de.example".into()),
            electronic_address: Some("billing@bomcad-de.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "RheinDrive Automation AG".into(),
            tax_id: "DE112233445".into(),
            country_iso2: "DE".into(),
            postal_code: "40213".into(),
            state: "NW".into(),
            city: "Duesseldorf".into(),
            street: "Koenigsallee 18".into(),
            tax_regime: None,
            email: Some("ap@rheindrive.example".into()),
            electronic_address: Some("991-12345-67".into()),
            electronic_scheme: Some("0204".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("UBL-DOC-1"),
            description:
                "Migration from urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2 format"
                    .into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("500.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: dec("0.19"),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-DE-1".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let de_art = de_pack
        .generate_einvoice(&de_inv)
        .expect("generate DE UBL Invoice with CreditNote URI in description");
    let de_rep = de_art.validation.as_ref().unwrap();
    assert!(
        de_rep.valid,
        "DE UBL Invoice mentioning CreditNote-2 namespace in description must validate cleanly, got {:?}",
        de_rep.errors
    );
    assert!(
        de_rep.validator.contains("UBL-Invoice-2.1.xsd"),
        "expected UBL-Invoice-2.1.xsd, got {}",
        de_rep.validator
    );
}

#[test]
fn sanitization_gaps_and_short_sello_sat_guards() {
    // (1) IT FatturaPA: non-Latin-only reference_po & description fall back cleanly, short <7-char
    //     seller email is omitted, TD04 negative quantity normalizes via .abs(), and TD01 negative
    //     quantity is rejected.
    let it_pack = ItFatturaPaPack::default();
    let mut it_seller_short_email = it_seller();
    it_seller_short_email.email = Some("a@b.c".into()); // 5 chars < EmailContattiType minLength=7

    let it_cn = TaxInvoice {
        invoice_id: "IT-SAN-TD04-01".into(),
        company: CompanyCode::new("IT01"),
        series: "NC".into(),
        folio: "001".into(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: dt(2026, 6, 20, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: it_seller_short_email.clone(),
        buyer: it_buyer(),
        payment_terms: "€€€".into(),
        payment_method: "Bonifico".into(),
        payment_form: "MP05".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("€€€"),
            description: "€€€".into(),
            quantity: dec("-1"),
            unit: Unit::Ea,
            unit_price: dec("100.00"),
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
        reference_po: Some("€€€".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let it_cn_art = it_pack
        .generate_einvoice(&it_cn)
        .expect("IT TD04 credit note with €€€ fields, short email, and -1 qty must generate");
    let it_cn_rep = it_cn_art.validation.as_ref().unwrap();
    assert!(
        it_cn_rep.valid,
        "IT TD04 sanitized XML must pass SDI XSD + semantics, got {:?}",
        it_cn_rep.errors
    );
    let it_cn_xml = String::from_utf8(it_cn_art.content.clone()).unwrap();
    assert!(!it_cn_xml.contains("<Email>a@b.c</Email>"));
    assert!(it_cn_xml.contains("<Quantita>1.00</Quantita>"));

    // Standard invoice (TD01) with negative quantity must be rejected.
    let mut it_std_neg = it_cn;
    it_std_neg.kind = InvoiceKind::Standard;
    assert!(
        it_pack.generate_einvoice(&it_std_neg).is_err(),
        "TD01 standard invoice with negative quantity MUST be rejected"
    );

    // (2) FR FEC: pipe-only reference / memo / account_label sanitize BEFORE empty fallback.
    let co_fr = CompanyCode::new("FR01");
    let post_dt = NaiveDate::from_ymd_opt(2026, 6, 20).unwrap();
    let je = JournalEntry {
        id: "JE-PIPE-001".into(),
        company: co_fr.clone(),
        posting_date: post_dt,
        document_date: post_dt,
        period: FiscalPeriod::from_date(post_dt),
        reference: "|".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit("411000", dec("120.00"), Currency::EUR, "|"),
            JournalLine::credit("701000", dec("120.00"), Currency::EUR, "|||"),
        ],
        posted_by: "test".into(),
    };
    let mut account_labels = BTreeMap::new();
    account_labels.insert("411000".into(), "|".into());
    let fec = FrFacturXPack::default()
        .generate_fec_export(&FecExportRequest {
            company: co_fr,
            siren: "732829320".into(),
            closing_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            journal_entries: vec![je],
            account_labels,
            entry_metadata: BTreeMap::new(),
        })
        .expect("generate FEC with pipe-only fields");
    assert!(
        fec.validation.valid,
        "FEC export with pipe-only reference/memo/account_label must pass validate_fec_export, got {:?}",
        fec.validation.errors
    );

    // (3) MX CFDI export NumRegIdTrib sanitized & truncated to max 40 chars without pipes.
    let mx_pack = MxCfdiPack::new();
    let mut export_buyer = PartyTaxInfo {
        legal_name: "GLOBAL ACME HARDWARE CORP".into(),
        tax_id: "US-EIN|84-2910441|LONG-IDENTIFIER-EXCEEDING-40-CHARS-TOTAL".into(),
        country_iso2: "US".into(),
        postal_code: "78701".into(),
        state: "TX".into(),
        city: "Austin".into(),
        street: "100 Congress Ave".into(),
        tax_regime: Some("616".into()),
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    };
    let mx_export_inv = TaxInvoice {
        invoice_id: "MX-NUMREG-01".into(),
        company: CompanyCode::new("MX01"),
        series: "E".into(),
        folio: "5001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 6, 20, 12, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
        currency: Currency::USD,
        fx_rate_to_functional: dec("17.50"),
        seller: mx_seller(),
        buyer: export_buyer.clone(),
        payment_terms: "Net 30".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("S01".into()),
        export_code: Some("02".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("EXP-01"),
            description: "Export Hardware Unit".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("250.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("26121600".into()),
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
    let mx_exp_art = mx_pack
        .generate_einvoice(&mx_export_inv)
        .expect("generate MX export CFDI with >40-char piped NumRegIdTrib");
    let mx_exp_rep = mx_exp_art.validation.as_ref().unwrap();
    assert!(
        mx_exp_rep.valid,
        "MX export CFDI with sanitized NumRegIdTrib must pass cfdv40.xsd + OpenSSL CSD sig, got {:?}",
        mx_exp_rep.errors
    );
    let mx_exp_xml = String::from_utf8(mx_exp_art.content.clone()).unwrap();
    assert!(!mx_exp_xml.contains('|'));
    let nr_marker = "NumRegIdTrib=\"";
    let nr_s = mx_exp_xml.find(nr_marker).unwrap() + nr_marker.len();
    let nr_e = mx_exp_xml[nr_s..].find('"').unwrap() + nr_s;
    assert!(mx_exp_xml[nr_s..nr_e].chars().count() <= 40);

    // Also verify Pagos 2.0 foreign buyer NumRegIdTrib sanitization.
    export_buyer.tax_id = "DE|VAT|1234567890123456789012345678901234567890EXTRA".into();
    let pagos_art = mx_pack
        .generate_pagos20_cfdi(&CfdiPaymentSupplementRequest {
            receipt_id: "PAG-NUMREG-01".into(),
            series: "P".into(),
            folio: "7001".into(),
            issue_datetime: dt(2026, 6, 21, 10, 0, 0),
            seller: mx_seller(),
            buyer: export_buyer,
            payments: vec![Pagos20PaymentEntry {
                fecha_pago: dt(2026, 6, 21, 9, 0, 0),
                forma_de_pago_p: "03".into(),
                moneda_p: Currency::USD,
                tipo_cambio_p: Some(dec("17.5000")),
                monto: dec("250.00"),
                num_operacion: Some("WIRE-01".into()),
                rfc_emisor_cta_ord: None,
                nom_banco_ord_ext: None,
                cta_ordenante: None,
                rfc_emisor_cta_ben: None,
                cta_beneficiario: None,
                doctos_relacionados: vec![Pagos20RelatedDocument {
                    id_documento: "11111111-2222-3333-4444-555555555555".into(),
                    serie: Some("E".into()),
                    folio: Some("5001".into()),
                    moneda_dr: Currency::USD,
                    equivalencia_dr: Some(Decimal::ONE),
                    num_parcialidad: 1,
                    imp_saldo_ant: dec("250.00"),
                    imp_pagado: dec("250.00"),
                    objeto_imp_dr: "01".into(),
                    taxes: Vec::new(),
                }],
            }],
        })
        .expect("generate Pagos 2.0 with >40-char piped NumRegIdTrib");
    assert!(
        pagos_art.validation.as_ref().unwrap().valid,
        "Pagos 2.0 with sanitized NumRegIdTrib must validate cleanly, got {:?}",
        pagos_art.validation.as_ref().unwrap().errors
    );

    // (4) MX CFDI SelloSAT="AAAA" (3 decoded bytes) MUST fail even on unpinned MxCfdiPack::new(),
    //     and an unverified 256-byte SelloSAT MUST emit an explicit trust warning.
    let pac = MockPacTransport::new();
    let stamped = pac.submit(mx_exp_art).expect("stamp export CFDI");
    let stamped_xml = String::from_utf8(stamped.content.clone()).unwrap();
    let sat_marker = "SelloSAT=\"";
    let sat_s = stamped_xml.find(sat_marker).unwrap() + sat_marker.len();
    let sat_e = stamped_xml[sat_s..].find('"').unwrap() + sat_s;

    // 4a. SelloSAT="AAAA" (3 bytes) -> rejected with [CFDI-TFD] error on unpinned MxCfdiPack::new()!
    let mut short_sat_xml = stamped_xml.clone();
    short_sat_xml.replace_range(sat_s..sat_e, "AAAA");
    let short_sat_art = ComplianceArtifact {
        content: short_sat_xml.into_bytes(),
        ..stamped.clone()
    };
    let short_sat_rep = mx_pack.validate_artifact(&short_sat_art).unwrap();
    assert!(
        !short_sat_rep.valid,
        "SelloSAT='AAAA' (3 bytes) MUST be rejected even by unpinned MxCfdiPack::new()"
    );
    assert!(
        short_sat_rep
            .errors
            .iter()
            .any(|e| e.contains("[CFDI-TFD]") && e.contains("128 bytes")),
        "expected minimum RSA length error, got {:?}",
        short_sat_rep.errors
    );

    // 4b. Unverified 256-byte SelloSAT -> emits explicit [CFDI-TFD-Trust] warning on unpinned pack
    let fake_256_b64 = "A".repeat(342) + "=="; // 256 zero bytes
    let mut unverified_sat_xml = stamped_xml;
    unverified_sat_xml.replace_range(sat_s..sat_e, &fake_256_b64);
    let unverified_sat_art = ComplianceArtifact {
        content: unverified_sat_xml.into_bytes(),
        ..stamped.clone()
    };
    let unverified_rep = mx_pack.validate_artifact(&unverified_sat_art).unwrap();
    assert!(
        unverified_rep
            .warnings
            .iter()
            .any(|w| w.contains("[CFDI-TFD-Trust]")),
        "unverified 256-byte SelloSAT must emit a [CFDI-TFD-Trust] warning, got {:?}",
        unverified_rep.warnings
    );

    // 4c. Genuine MockPacTransport::new() stamped CFDI validates cleanly with zero warnings!
    let genuine_rep = mx_pack.validate_artifact(&stamped).unwrap();
    assert!(genuine_rep.valid);
    assert!(
        genuine_rep.warnings.is_empty(),
        "genuinely PAC-stamped CFDI should have zero trust warnings, got {:?}",
        genuine_rep.warnings
    );
}

#[test]
fn de_and_fr_category_e_no_vatex_eu_o_and_category_o_enforced() {
    // DE XRechnung and FR Factur-X must NOT emit VATEX-EU-O on VAT Category E (violates
    // fatal PEPPOL-EN16931-P0105); VATEX-EU-O is strictly reserved for Category O (with
    // Percent / RateApplicablePercent omitted per BR-O-05/BR-O-06).
    let de_pack = DeEuCompliancePack::default();
    let fr_pack = FrFacturXPack::default();

    // 1. DE Category E: no VATEX-EU-O, has TaxExemptionReason, validates cleanly.
    let de_e_inv = de_domestic_invoice("DE-EXEMPT-E-01", "E", dec("1"), dec("1000.00"));
    let de_e_art = de_pack
        .generate_einvoice(&de_e_inv)
        .expect("generate DE Cat E");
    let de_e_xml = String::from_utf8(de_e_art.content.clone()).unwrap();
    assert!(
        !de_e_xml.contains("VATEX-EU-O"),
        "DE Category E MUST NOT emit VATEX-EU-O"
    );
    assert!(de_e_xml.contains("<cbc:TaxExemptionReason>"));
    assert!(
        de_e_art.validation.as_ref().unwrap().valid,
        "DE Category E must validate cleanly, got {:?}",
        de_e_art.validation.as_ref().unwrap().errors
    );

    // Tamper DE Category E by injecting VATEX-EU-O -> must fail PEPPOL-EN16931-P0105!
    let de_tampered_xml = de_e_xml.replacen(
        "<cbc:TaxExemptionReason>",
        "<cbc:TaxExemptionReasonCode>VATEX-EU-O</cbc:TaxExemptionReasonCode>\n        <cbc:TaxExemptionReason>",
        1,
    );
    let de_tampered_rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: de_tampered_xml.into_bytes(),
            ..de_e_art.clone()
        })
        .unwrap();
    assert!(
        !de_tampered_rep.valid,
        "DE Category E with VATEX-EU-O MUST fail validation"
    );
    assert!(
        de_tampered_rep
            .errors
            .iter()
            .any(|e| e.contains("PEPPOL-EN16931-P0105")),
        "expected PEPPOL-EN16931-P0105 error, got {:?}",
        de_tampered_rep.errors
    );

    // 2. DE Category O: emits VATEX-EU-O, omits Percent, validates cleanly.
    let de_o_inv = de_domestic_invoice("DE-OUTOFSCOPE-O-01", "O", dec("1"), dec("500.00"));
    let de_o_art = de_pack
        .generate_einvoice(&de_o_inv)
        .expect("generate DE Cat O");
    let de_o_xml = String::from_utf8(de_o_art.content.clone()).unwrap();
    assert!(
        de_o_xml.contains("<cbc:TaxExemptionReasonCode>VATEX-EU-O</cbc:TaxExemptionReasonCode>")
    );
    assert!(
        !de_o_xml.contains("<cbc:Percent>"),
        "DE Category O MUST omit <cbc:Percent> per BR-O-05/BR-O-06"
    );
    assert!(
        de_o_art.validation.as_ref().unwrap().valid,
        "DE Category O must validate cleanly, got {:?}",
        de_o_art.validation.as_ref().unwrap().errors
    );

    // 3. FR Factur-X Category E: no VATEX-EU-O, has ExemptionReason, validates cleanly.
    let mut fr_e_inv = de_domestic_invoice("FR-EXEMPT-E-01", "E", dec("1"), dec("1000.00"));
    fr_e_inv.company = CompanyCode::new("FR01");
    fr_e_inv.seller = fr_seller();
    fr_e_inv.buyer = fr_buyer();
    let fr_e_art = fr_pack
        .generate_einvoice(&fr_e_inv)
        .expect("generate FR Cat E");
    let fr_e_xml = String::from_utf8(fr_e_art.content.clone()).unwrap();
    assert!(
        !fr_e_xml.contains("VATEX-EU-O"),
        "FR Category E MUST NOT emit VATEX-EU-O"
    );
    assert!(fr_e_xml.contains("<ram:ExemptionReason>"));
    assert!(
        fr_e_art.validation.as_ref().unwrap().valid,
        "FR Category E must validate cleanly, got {:?}",
        fr_e_art.validation.as_ref().unwrap().errors
    );

    // Tamper FR Category E by injecting VATEX-EU-O -> must fail PEPPOL-EN16931-P0105!
    let fr_tampered_xml = fr_e_xml.replacen(
        "<ram:CategoryCode>E</ram:CategoryCode>\n        <ram:RateApplicablePercent>",
        "<ram:CategoryCode>E</ram:CategoryCode>\n        <ram:ExemptionReasonCode>VATEX-EU-O</ram:ExemptionReasonCode>\n        <ram:RateApplicablePercent>",
        1,
    );
    let fr_tampered_rep = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: fr_tampered_xml.into_bytes(),
            ..fr_e_art.clone()
        })
        .unwrap();
    assert!(
        !fr_tampered_rep.valid,
        "FR Category E with VATEX-EU-O MUST fail validation"
    );
    assert!(
        fr_tampered_rep
            .errors
            .iter()
            .any(|e| e.contains("PEPPOL-EN16931-P0105")),
        "expected PEPPOL-EN16931-P0105 error, got {:?}",
        fr_tampered_rep.errors
    );

    // 4. FR Factur-X Category O: emits VATEX-EU-O, omits RateApplicablePercent, validates cleanly.
    let mut fr_o_inv = fr_e_inv.clone();
    fr_o_inv.invoice_id = "FR-OUTOFSCOPE-O-01".into();
    fr_o_inv.lines[0].tax_category = "O".into();
    let fr_o_art = fr_pack
        .generate_einvoice(&fr_o_inv)
        .expect("generate FR Cat O");
    let fr_o_xml = String::from_utf8(fr_o_art.content.clone()).unwrap();
    assert!(fr_o_xml.contains("<ram:ExemptionReasonCode>VATEX-EU-O</ram:ExemptionReasonCode>"));
    assert!(
        !fr_o_xml.contains("<ram:RateApplicablePercent>"),
        "FR Category O MUST omit <ram:RateApplicablePercent> per BR-O-05/BR-O-06"
    );
    assert!(
        fr_o_art.validation.as_ref().unwrap().valid,
        "FR Category O must validate cleanly, got {:?}",
        fr_o_art.validation.as_ref().unwrap().errors
    );
}

#[test]
fn xml_escape_strips_xml10_illegal_control_chars_in_de_and_fr() {
    // Control chars illegal in XML 1.0 (0x00..=0x08, 0x0B, 0x0C, 0x0E..=0x1F, 0xFFFE, 0xFFFF)
    // in seller legal_name or line description must be stripped by escape_xml so xmllint
    // validates generated DE UBL and FR Factur-X CII payloads cleanly.
    let de_pack = DeEuCompliancePack::default();
    let mut de_inv = de_domestic_invoice("DE-CTRL-01", "S", dec("2"), dec("150.00"));
    de_inv.seller.legal_name = "Müller\x0bGmbH\u{FFFE}".into();
    de_inv.lines[0].description = "Part\x01\x0b\x0c\x1fTest\u{FFFF}".into();

    let de_art = de_pack
        .generate_einvoice(&de_inv)
        .expect("generate DE invoice with control chars");
    let de_rep = de_art.validation.as_ref().unwrap();
    assert!(
        de_rep.valid,
        "DE UBL with stripped XML 1.0 control chars must pass xmllint, got {:?}",
        de_rep.errors
    );
    let de_xml = String::from_utf8(de_art.content).unwrap();
    assert!(!de_xml.contains('\x0b') && !de_xml.contains('\x01') && !de_xml.contains('\x1f'));
    assert!(de_xml.contains("MüllerGmbH"));

    let fr_pack = FrFacturXPack::default();
    let mut fr_inv = de_inv.clone();
    fr_inv.invoice_id = "FR-CTRL-01".into();
    fr_inv.company = CompanyCode::new("FR01");
    fr_inv.seller = fr_seller();
    fr_inv.seller.legal_name = "Müller\x0bSAS\x00".into();
    fr_inv.buyer = fr_buyer();
    fr_inv.lines[0].description = "Pièce\x01\x0b\x1fTest".into();

    let fr_art = fr_pack
        .generate_einvoice(&fr_inv)
        .expect("generate FR Factur-X invoice with control chars");
    let fr_rep = fr_art.validation.as_ref().unwrap();
    assert!(
        fr_rep.valid,
        "FR Factur-X CII with stripped XML 1.0 control chars must pass xmllint, got {:?}",
        fr_rep.errors
    );
    let fr_xml = String::from_utf8(fr_art.content).unwrap();
    assert!(!fr_xml.contains('\x0b') && !fr_xml.contains('\x01') && !fr_xml.contains('\x00'));
}

#[test]
fn mx_cfdi_zero_base_zero_tipocambio_and_it_invalid_pec_rejected() {
    // (1) MX CFDI with unit_price=0.00 + ObjetoImp="02" must be rejected (avoiding Base="0.00"
    //     XSD failure); unit_price=0.00 + ObjetoImp="01" succeeds and passes cfdv40.xsd;
    //     non-MXN invoice with fx_rate_to_functional=0 must be rejected (avoiding TipoCambio="0.0000").
    // (2) IT FatturaPA with invalid PECDestinatario ("bad space@pec.it", "tëst@pec.it") must be
    //     rejected instead of emitting XSD-invalid XML.
    let mx_pack = MxCfdiPack::new();
    let mut mx_inv = TaxInvoice {
        invoice_id: "MX-P3-09-01".into(),
        company: CompanyCode::new("MX01"),
        series: "A".into(),
        folio: "9001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller(),
        buyer: mx_buyer(),
        payment_terms: "Contado".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("FREE-SAMPLE"),
            description: "Zero Price Sample".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: Decimal::ZERO,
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

    assert!(
        mx_pack.generate_einvoice(&mx_inv).is_err(),
        "MX CFDI with unit_price=0.00 and ObjetoImp='02' MUST be rejected"
    );

    // Same zero-price line with ObjetoImp="01" (no Traslado) is XSD-valid!
    let mut mx_obj01 = mx_inv.clone();
    mx_obj01.lines[0].tax_category = "01".into();
    let art_01 = mx_pack
        .generate_einvoice(&mx_obj01)
        .expect("ObjetoImp='01' zero-price CFDI should succeed");
    assert!(
        art_01.validation.as_ref().unwrap().valid,
        "ObjetoImp='01' zero-price CFDI must pass cfdv40.xsd, got {:?}",
        art_01.validation.as_ref().unwrap().errors
    );

    // Non-MXN currency with fx_rate_to_functional = 0 MUST be rejected!
    mx_inv.currency = Currency::USD;
    mx_inv.fx_rate_to_functional = Decimal::ZERO;
    mx_inv.lines[0].unit_price = dec("100.00");
    assert!(
        mx_pack.generate_einvoice(&mx_inv).is_err(),
        "MX CFDI with currency=USD and fx_rate_to_functional=0 MUST be rejected"
    );

    // IT FatturaPA invalid PECDestinatario emails MUST be rejected!
    let it_pack = ItFatturaPaPack::default();
    let mut it_inv = TaxInvoice {
        invoice_id: "IT-P3-09-01".into(),
        company: CompanyCode::new("IT01"),
        series: "IT".into(),
        folio: "9001".into(),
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
            part_id: PartId::new("IT-PART-01"),
            description: "Valvola di precisione".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("250.00"),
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

    it_inv.buyer.electronic_address = Some("bad space@pec.it".into());
    assert!(
        it_pack.generate_einvoice(&it_inv).is_err(),
        "IT FatturaPA with whitespace PEC email MUST be rejected"
    );

    it_inv.buyer.electronic_address = Some("tëst@pec.it".into());
    assert!(
        it_pack.generate_einvoice(&it_inv).is_err(),
        "IT FatturaPA with non-ASCII PEC email MUST be rejected"
    );

    // Fallback buyer.email with non-ASCII chars must be omitted (not emitted as invalid PECDestinatario)
    it_inv.buyer.electronic_address = Some("0000000".into());
    it_inv.buyer.email = Some("tëst@pec.it".into());
    let it_omit_art = it_pack
        .generate_einvoice(&it_inv)
        .expect("0000000 with non-ASCII fallback buyer.email should omit PECDestinatario");
    let it_omit_xml = String::from_utf8(it_omit_art.content.clone()).unwrap();
    assert!(!it_omit_xml.contains("<PECDestinatario>"));
    assert!(
        it_omit_art.validation.as_ref().unwrap().valid,
        "IT FatturaPA omitting invalid fallback email must pass XSD, got {:?}",
        it_omit_art.validation.as_ref().unwrap().errors
    );

    // Valid ASCII PEC in buyer.electronic_address succeeds and passes XSD!
    it_inv.buyer.electronic_address = Some("fatture@pec.automazione-to.it".into());
    let it_ok_art = it_pack
        .generate_einvoice(&it_inv)
        .expect("valid ASCII PEC email must succeed");
    let it_ok_xml = String::from_utf8(it_ok_art.content.clone()).unwrap();
    assert!(it_ok_xml.contains("<PECDestinatario>fatture@pec.automazione-to.it</PECDestinatario>"));
    assert!(
        it_ok_art.validation.as_ref().unwrap().valid,
        "IT FatturaPA with valid PEC must pass XSD, got {:?}",
        it_ok_art.validation.as_ref().unwrap().errors
    );
}

#[test]
fn fr_fec_subcent_balance_and_de_fr_subcent_unit_prices() {
    // (1) Balanced JournalEntry with sub-cent functional amounts (DR 10.004 + DR 10.004 = CR 20.008,
    //     and negative-drift DR 10.006 + DR 10.006 = CR 20.012) must export balanced 2dp FEC rows
    //     passing DGFiP validate_fec_export.
    // (2) Sub-cent unit prices (qty=1000, unit_price=0.0025) must be preserved in DE UBL
    //     PriceAmount and FR Factur-X CII ChargeAmount rather than truncating to 0.00.
    let je_pos_drift = JournalEntry {
        id: "VE-SUBCENT-POS".into(),
        company: CompanyCode::new("FR01"),
        posting_date: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
        document_date: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
        period: FiscalPeriod::from_date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        reference: "FAC-SUB-01".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "accountant.fr".into(),
        lines: vec![
            JournalLine::debit("411000", dec("10.004"), Currency::EUR, "Part A"),
            JournalLine::debit("411000", dec("10.004"), Currency::EUR, "Part B"),
            JournalLine::credit("701000", dec("20.008"), Currency::EUR, "Revenue"),
        ],
    };

    let je_neg_drift = JournalEntry {
        id: "VE-SUBCENT-NEG".into(),
        company: CompanyCode::new("FR01"),
        posting_date: NaiveDate::from_ymd_opt(2026, 7, 11).unwrap(),
        document_date: NaiveDate::from_ymd_opt(2026, 7, 11).unwrap(),
        period: FiscalPeriod::from_date(NaiveDate::from_ymd_opt(2026, 7, 11).unwrap()),
        reference: "FAC-SUB-02".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "accountant.fr".into(),
        lines: vec![
            JournalLine::debit("411000", dec("10.006"), Currency::EUR, "Part C"),
            JournalLine::debit("411000", dec("10.006"), Currency::EUR, "Part D"),
            JournalLine::credit("701000", dec("20.012"), Currency::EUR, "Revenue"),
        ],
    };

    let fec_bundle = bomcad_compliance::generate_fec_export(&FecExportRequest {
        company: CompanyCode::new("FR01"),
        siren: "732829320".into(),
        closing_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        account_labels: BTreeMap::new(),
        entry_metadata: BTreeMap::new(),
        journal_entries: vec![je_pos_drift, je_neg_drift],
    })
    .expect("generate FEC with sub-cent balanced entries");
    assert!(
        fec_bundle.validation.valid,
        "FEC export must reconcile 2dp entry balances, got {:?}",
        fec_bundle.validation.errors
    );
    assert!(fec_bundle.content.contains("|10,01|0,00|"));
    assert!(fec_bundle.content.contains("|10,00|0,00|"));
    assert!(fec_bundle.content.contains("|0,00|20,01|"));

    // DE UBL sub-cent unit price: qty=1000, unit_price=0.0025 -> PriceAmount=0.0025, LineExtensionAmount=2.50
    let de_pack = DeEuCompliancePack::default();
    let de_inv = de_domestic_invoice("DE-SUBCENT-01", "S", dec("1000"), dec("0.0025"));
    let de_art = de_pack
        .generate_einvoice(&de_inv)
        .expect("generate DE subcent");
    let de_xml = String::from_utf8(de_art.content.clone()).unwrap();
    assert!(
        de_xml.contains("<cbc:PriceAmount currencyID=\"EUR\">0.0025</cbc:PriceAmount>"),
        "DE UBL PriceAmount must preserve 0.0025, got:\n{de_xml}"
    );
    assert!(
        de_xml
            .contains("<cbc:LineExtensionAmount currencyID=\"EUR\">2.50</cbc:LineExtensionAmount>")
    );
    assert!(
        de_art.validation.as_ref().unwrap().valid,
        "DE UBL sub-cent invoice must validate cleanly, got {:?}",
        de_art.validation.as_ref().unwrap().errors
    );

    // FR Factur-X CII sub-cent unit price: qty=1000, unit_price=0.0025 -> ChargeAmount=0.0025, LineTotalAmount=2.50
    let fr_pack = FrFacturXPack::default();
    let mut fr_inv = de_inv;
    fr_inv.invoice_id = "FR-SUBCENT-01".into();
    fr_inv.company = CompanyCode::new("FR01");
    fr_inv.seller = fr_seller();
    fr_inv.buyer = fr_buyer();
    let fr_art = fr_pack
        .generate_einvoice(&fr_inv)
        .expect("generate FR subcent");
    let fr_xml = String::from_utf8(fr_art.content.clone()).unwrap();
    assert!(
        fr_xml.contains("<ram:ChargeAmount>0.0025</ram:ChargeAmount>"),
        "FR CII ChargeAmount must preserve 0.0025, got:\n{fr_xml}"
    );
    assert!(fr_xml.contains("<ram:LineTotalAmount>2.50</ram:LineTotalAmount>"));
    assert!(
        fr_art.validation.as_ref().unwrap().valid,
        "FR Factur-X sub-cent invoice must validate cleanly, got {:?}",
        fr_art.validation.as_ref().unwrap().errors
    );
}

#[test]
fn de_fr_it_reject_comment_split_and_cdata_tampering() {
    // XML comment splitting (e.g. `999999<!--x-->1190.00`) and `<![CDATA[...]]>` payloads
    // MUST accumulate full element text and commit strictly once on Event::End so tampered
    // totals, VAT, and payments can never bypass validation.

    // 1. DE UBL (XRechnung 3.0)
    let de_pack = DeEuCompliancePack::default();
    let de_inv = de_domestic_invoice("DE-P5-02-01", "S", dec("1"), dec("1000.00"));
    let de_art = de_pack.generate_einvoice(&de_inv).expect("generate DE UBL");
    assert!(de_art.validation.as_ref().unwrap().valid);
    let de_xml = String::from_utf8(de_art.content.clone()).unwrap();

    let de_comment_payable = de_xml.replace(
        "<cbc:PayableAmount currencyID=\"EUR\">1190.00</cbc:PayableAmount>",
        "<cbc:PayableAmount currencyID=\"EUR\">999999<!--x-->1190.00</cbc:PayableAmount>",
    );
    let rep_de_comment = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: de_comment_payable.into_bytes(),
            ..de_art.clone()
        })
        .unwrap();
    assert!(
        !rep_de_comment.valid,
        "DE UBL comment-split PayableAmount (999999<!--x-->1190.00) MUST be rejected"
    );
    assert!(
        rep_de_comment.errors.iter().any(|e| e.contains("BR-CO-16")),
        "expected BR-CO-16 error for DE comment-split PayableAmount, got {:?}",
        rep_de_comment.errors
    );

    let de_cdata_payable = de_xml.replace(
        "<cbc:PayableAmount currencyID=\"EUR\">1190.00</cbc:PayableAmount>",
        "<cbc:PayableAmount currencyID=\"EUR\"><![CDATA[0.01]]></cbc:PayableAmount>",
    );
    let rep_de_cdata = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: de_cdata_payable.into_bytes(),
            ..de_art
        })
        .unwrap();
    assert!(
        !rep_de_cdata.valid,
        "DE UBL CDATA PayableAmount (<![CDATA[0.01]]>) MUST be rejected"
    );
    assert!(
        rep_de_cdata.errors.iter().any(|e| e.contains("BR-CO-16")),
        "expected BR-CO-16 error for DE CDATA PayableAmount, got {:?}",
        rep_de_cdata.errors
    );

    // 2. FR Factur-X CII
    let fr_pack = FrFacturXPack::default();
    let mut fr_inv = de_domestic_invoice("FR-P5-02-01", "S", dec("1"), dec("10000.00"));
    fr_inv.company = CompanyCode::new("FR01");
    fr_inv.seller = fr_seller();
    fr_inv.buyer = fr_buyer();
    fr_inv.lines[0].tax_rate = dec("0.20");
    let fr_art = fr_pack.generate_einvoice(&fr_inv).expect("generate FR CII");
    assert!(fr_art.validation.as_ref().unwrap().valid);
    let fr_xml = String::from_utf8(fr_art.content.clone()).unwrap();

    let fr_comment_due = fr_xml.replace(
        "<ram:DuePayableAmount>12000.00</ram:DuePayableAmount>",
        "<ram:DuePayableAmount>999999<!--x-->12000.00</ram:DuePayableAmount>",
    );
    let rep_fr_comment = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: fr_comment_due.into_bytes(),
            ..fr_art.clone()
        })
        .unwrap();
    assert!(
        !rep_fr_comment.valid,
        "FR CII comment-split DuePayableAmount MUST be rejected"
    );
    assert!(
        rep_fr_comment.errors.iter().any(|e| e.contains("BR-CO-16")),
        "expected BR-CO-16 error for FR comment-split DuePayableAmount, got {:?}",
        rep_fr_comment.errors
    );

    let fr_cdata_tax = fr_xml.replace(
        "<ram:TaxTotalAmount currencyID=\"EUR\">2000.00</ram:TaxTotalAmount>",
        "<ram:TaxTotalAmount currencyID=\"EUR\"><![CDATA[999999.00]]></ram:TaxTotalAmount>",
    );
    let rep_fr_cdata = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: fr_cdata_tax.into_bytes(),
            ..fr_art
        })
        .unwrap();
    assert!(
        !rep_fr_cdata.valid,
        "FR CII CDATA TaxTotalAmount (<![CDATA[999999.00]]>) MUST be rejected"
    );
    assert!(
        rep_fr_cdata.errors.iter().any(|e| e.contains("BR-CO-14")),
        "expected BR-CO-14 error for FR CDATA TaxTotalAmount, got {:?}",
        rep_fr_cdata.errors
    );

    // 3. IT FatturaPA
    let it_pack = ItFatturaPaPack::default();
    let it_inv = TaxInvoice {
        invoice_id: "IT-P5-02-01".into(),
        company: CompanyCode::new("IT01"),
        series: "IT".into(),
        folio: "5002".into(),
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
            part_id: PartId::new("IT-P5-02-PART"),
            description: "Mandrino CNC".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"), // 1000 + 22% (220) = 1220.00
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
    let it_art = it_pack
        .generate_einvoice(&it_inv)
        .expect("generate IT FatturaPA");
    assert!(it_art.validation.as_ref().unwrap().valid);
    let it_xml = String::from_utf8(it_art.content.clone()).unwrap();

    let it_comment_tot = it_xml.replace(
        "<ImportoTotaleDocumento>1220.00</ImportoTotaleDocumento>",
        "<ImportoTotaleDocumento>1000<!--x-->220.00</ImportoTotaleDocumento>",
    );
    let rep_it_comment = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: it_comment_tot.into_bytes(),
            ..it_art.clone()
        })
        .unwrap();
    assert!(
        !rep_it_comment.valid,
        "IT FatturaPA comment-split ImportoTotaleDocumento (1000<!--x-->220.00) MUST be rejected"
    );
    assert!(
        rep_it_comment.errors.iter().any(|e| e.contains("SDI-Math")),
        "expected SDI-Math error for IT comment-split ImportoTotaleDocumento, got {:?}",
        rep_it_comment.errors
    );

    let it_cdata_tot = it_xml.replace(
        "<ImportoTotaleDocumento>1220.00</ImportoTotaleDocumento>",
        "<ImportoTotaleDocumento><![CDATA[0.01]]></ImportoTotaleDocumento>",
    );
    let rep_it_cdata = it_pack
        .validate_artifact(&ComplianceArtifact {
            content: it_cdata_tot.into_bytes(),
            ..it_art
        })
        .unwrap();
    assert!(
        !rep_it_cdata.valid,
        "IT FatturaPA CDATA ImportoTotaleDocumento (<![CDATA[0.01]]>) MUST be rejected"
    );
    assert!(
        rep_it_cdata.errors.iter().any(|e| e.contains("SDI-Math")),
        "expected SDI-Math error for IT CDATA ImportoTotaleDocumento, got {:?}",
        rep_it_cdata.errors
    );
}

#[test]
fn de_ubl_rejects_dup_tax_total_and_de_fr_enforce_vat_vs_fc_schemes() {
    // (a) DE UBL duplicate <cac:TaxTotal> in DocumentCurrencyCode MUST be rejected (BR-CO-14).
    // (b) DE UBL valid BT-31 (TaxScheme/ID=VAT) + BT-32 (TaxScheme/ID=FC) MUST pass, while
    //     invalid BT-31 (VAT) + fake VAT-formatted BT-32 (FC) MUST be rejected.
    // (c) FR Factur-X CII valid BT-31 (schemeID=VA) + BT-32 (schemeID=FC) MUST pass, while
    //     invalid BT-31 (VA) + fake VAT-formatted BT-32 (FC) MUST be rejected.

    // --- DE UBL ---
    let de_pack = DeEuCompliancePack::default();
    let de_inv = de_domestic_invoice("DE-P5-05-01", "S", dec("1"), dec("1000.00"));
    let de_art = de_pack.generate_einvoice(&de_inv).expect("generate DE UBL");
    assert!(de_art.validation.as_ref().unwrap().valid);
    let de_xml = String::from_utf8(de_art.content.clone()).unwrap();

    // (a) Prepend a tampered <cac:TaxTotal> in EUR before the valid one -> MUST fail BR-CO-14!
    let dup_tax_total_xml = de_xml.replacen(
        "  <cac:TaxTotal>\n",
        "  <cac:TaxTotal>\n    <cbc:TaxAmount currencyID=\"EUR\">999999.00</cbc:TaxAmount>\n  </cac:TaxTotal>\n  <cac:TaxTotal>\n",
        1,
    );
    let rep_dup_tt = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: dup_tax_total_xml.into_bytes(),
            ..de_art.clone()
        })
        .unwrap();
    assert!(
        !rep_dup_tt.valid,
        "DE UBL duplicate same-currency <cac:TaxTotal> MUST be rejected"
    );
    assert!(
        rep_dup_tt
            .errors
            .iter()
            .any(|e| e.contains("BR-CO-14") && e.contains("duplicate")),
        "expected duplicate TaxTotal BR-CO-14 error, got {:?}",
        rep_dup_tt.errors
    );

    // (b1) DE UBL valid BT-31 (VAT: DE123456789) + BT-32 (FC: 12/345/67890) -> MUST PASS!
    let seller_vat_block = "      <cac:PartyTaxScheme>\n        <cbc:CompanyID>DE123456789</cbc:CompanyID>\n        <cac:TaxScheme>\n          <cbc:ID>VAT</cbc:ID>\n        </cac:TaxScheme>\n      </cac:PartyTaxScheme>\n";
    assert!(de_xml.contains(seller_vat_block));
    let de_valid_bt32 = de_xml.replacen(
        seller_vat_block,
        &format!(
            "{seller_vat_block}      <cac:PartyTaxScheme>\n        <cbc:CompanyID>12/345/67890</cbc:CompanyID>\n        <cac:TaxScheme>\n          <cbc:ID>FC</cbc:ID>\n        </cac:TaxScheme>\n      </cac:PartyTaxScheme>\n"
        ),
        1,
    );
    let rep_de_bt32_ok = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: de_valid_bt32.into_bytes(),
            ..de_art.clone()
        })
        .unwrap();
    assert!(
        rep_de_bt32_ok.valid,
        "DE UBL with valid BT-31 (VAT) + BT-32 (FC) MUST pass, got {:?}",
        rep_de_bt32_ok.errors
    );

    // (b2) DE UBL invalid BT-31 (VAT: INVALID-VAT) + fake VAT-formatted BT-32 (FC: DE123456789) -> MUST REJECT!
    let de_invalid_vat_fake_fc = de_xml.replacen(
        seller_vat_block,
        "      <cac:PartyTaxScheme>\n        <cbc:CompanyID>INVALID-VAT</cbc:CompanyID>\n        <cac:TaxScheme>\n          <cbc:ID>VAT</cbc:ID>\n        </cac:TaxScheme>\n      </cac:PartyTaxScheme>\n      <cac:PartyTaxScheme>\n        <cbc:CompanyID>DE123456789</cbc:CompanyID>\n        <cac:TaxScheme>\n          <cbc:ID>FC</cbc:ID>\n        </cac:TaxScheme>\n      </cac:PartyTaxScheme>\n",
        1,
    );
    let rep_de_fake_fc = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: de_invalid_vat_fake_fc.into_bytes(),
            ..de_art
        })
        .unwrap();
    assert!(
        !rep_de_fake_fc.valid,
        "DE UBL invalid BT-31 (VAT) masked by fake VAT-formatted BT-32 (FC) MUST be rejected"
    );
    assert!(
        rep_de_fake_fc
            .errors
            .iter()
            .any(|e| e.contains("BR-SELLER-VAT")),
        "expected BR-SELLER-VAT error, got {:?}",
        rep_de_fake_fc.errors
    );

    // --- FR Factur-X CII ---
    let fr_pack = FrFacturXPack::default();
    let mut fr_inv = de_domestic_invoice("FR-P5-05-01", "S", dec("1"), dec("10000.00"));
    fr_inv.company = CompanyCode::new("FR01");
    fr_inv.seller = fr_seller();
    fr_inv.buyer = fr_buyer();
    fr_inv.lines[0].tax_rate = dec("0.20");
    let fr_art = fr_pack.generate_einvoice(&fr_inv).expect("generate FR CII");
    assert!(fr_art.validation.as_ref().unwrap().valid);
    let fr_xml = String::from_utf8(fr_art.content.clone()).unwrap();

    let fr_seller_va_block = "        <ram:SpecifiedTaxRegistration>\n          <ram:ID schemeID=\"VA\">FR44732829320</ram:ID>\n        </ram:SpecifiedTaxRegistration>\n";
    assert!(fr_xml.contains(fr_seller_va_block));

    // (c1) FR CII valid BT-31 (schemeID="VA") + BT-32 (schemeID="FC") -> MUST PASS!
    let fr_valid_bt32 = fr_xml.replacen(
        fr_seller_va_block,
        &format!(
            "{fr_seller_va_block}        <ram:SpecifiedTaxRegistration>\n          <ram:ID schemeID=\"FC\">732829320</ram:ID>\n        </ram:SpecifiedTaxRegistration>\n"
        ),
        1,
    );
    let rep_fr_bt32_ok = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: fr_valid_bt32.into_bytes(),
            ..fr_art.clone()
        })
        .unwrap();
    assert!(
        rep_fr_bt32_ok.valid,
        "FR CII with valid BT-31 (VA) + BT-32 (FC) MUST pass, got {:?}",
        rep_fr_bt32_ok.errors
    );

    // (c2) FR CII invalid BT-31 (schemeID="VA") + fake VAT-formatted BT-32 (schemeID="FC") -> MUST REJECT!
    let fr_invalid_va_fake_fc = fr_xml.replacen(
        fr_seller_va_block,
        "        <ram:SpecifiedTaxRegistration>\n          <ram:ID schemeID=\"VA\">INVALID-FR-VAT</ram:ID>\n        </ram:SpecifiedTaxRegistration>\n        <ram:SpecifiedTaxRegistration>\n          <ram:ID schemeID=\"FC\">FR44732829320</ram:ID>\n        </ram:SpecifiedTaxRegistration>\n",
        1,
    );
    let rep_fr_fake_fc = fr_pack
        .validate_artifact(&ComplianceArtifact {
            content: fr_invalid_va_fake_fc.into_bytes(),
            ..fr_art
        })
        .unwrap();
    assert!(
        !rep_fr_fake_fc.valid,
        "FR CII invalid BT-31 (VA) masked by fake VAT-formatted BT-32 (FC) MUST be rejected"
    );
    assert!(
        rep_fr_fake_fc
            .errors
            .iter()
            .any(|e| e.contains("Seller FR VAT ID")),
        "expected Seller FR VAT ID error, got {:?}",
        rep_fr_fake_fc.errors
    );
}
