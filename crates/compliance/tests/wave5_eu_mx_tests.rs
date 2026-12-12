use std::collections::BTreeMap;
use std::str::FromStr;

use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest,
    CfdiPaymentSupplementRequest, ComplianceRegistry, DeEuCompliancePack, FEC_HEADERS,
    FacturXProfile, FatturaPaFormat, FecExportRequest, FecJournalMetadata, FrFacturXPack,
    ItFatturaPaPack, MockPacTransport, MxCfdiPack, NexusConfig, Pagos20PaymentEntry,
    Pagos20RelatedDocTax, Pagos20RelatedDocument, UsRateTable, UsSalesTaxPack,
    compute_fr_vat_id_from_siren, validate_codice_destinatario, validate_codice_fiscale,
    validate_fec_export, validate_fr_vat_id, validate_partita_iva, validate_siren, validate_siret,
    verify_cancellation_xml, verify_csd_signature,
};
use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, EInvoiceTransport, FiscalPeriod,
    InvoiceKind, JournalEntry, JournalLine, PartId, PartyTaxInfo, TaxInvoice, TaxInvoiceLine, Unit,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid decimal literal")
}

fn dt(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, min, s).unwrap()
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

fn mx_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "AUTOMOTRIZ DEL NORTE SA DE CV".into(),
        tax_id: "ANO150512CD9".into(),
        country_iso2: "MX".into(),
        postal_code: "66220".into(),
        state: "NL".into(),
        city: "San Pedro Garza Garcia".into(),
        street: "Calzada del Valle 400".into(),
        tax_regime: Some("601".into()),
        email: Some("cxp@automotriz-norte.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn fr_seller() -> PartyTaxInfo {
    // SIREN 732829320 (Luhn valid), FR key = (12 + 3*(732829320 % 97)) % 97 = 44 -> FR44732829320
    PartyTaxInfo {
        legal_name: "BOMCAD Precision France SAS".into(),
        tax_id: "FR44732829320".into(),
        country_iso2: "FR".into(),
        postal_code: "75008".into(),
        state: "IDF".into(),
        city: "Paris".into(),
        street: "25 Rue du Faubourg Saint-Honore".into(),
        tax_regime: None,
        email: Some("facturation@bomcad-fr.example".into()),
        electronic_address: Some("facturation@bomcad-fr.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn fr_buyer() -> PartyTaxInfo {
    // SIREN 552100554 (Luhn valid): check key = (12 + 3*(552100554 % 97)) % 97 = 32 -> FR32552100554
    let vat = compute_fr_vat_id_from_siren("552100554").unwrap();
    PartyTaxInfo {
        legal_name: "Aeronautique Lyon Composants SAS".into(),
        tax_id: vat,
        country_iso2: "FR".into(),
        postal_code: "69002".into(),
        state: "ARA".into(),
        city: "Lyon".into(),
        street: "14 Rue de la Republique".into(),
        tax_regime: None,
        email: Some("ap@aero-lyon.example".into()),
        electronic_address: Some("ap@aero-lyon.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn de_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "Rheinmetall Maschinenbau GmbH".into(),
        tax_id: "DE298765432".into(),
        country_iso2: "DE".into(),
        postal_code: "40476".into(),
        state: "NW".into(),
        city: "Duesseldorf".into(),
        street: "Rheinmetall Platz 1".into(),
        tax_regime: None,
        email: Some("rechnungen@rhein-mb.example".into()),
        electronic_address: Some("rechnungen@rhein-mb.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn it_seller() -> PartyTaxInfo {
    // Valid Italian Partita IVA: 12345670157 (office 015 Milan, check digit 7)
    PartyTaxInfo {
        legal_name: "BOMCAD Meccanica Italia S.r.l.".into(),
        tax_id: "IT12345670157".into(),
        country_iso2: "IT".into(),
        postal_code: "20121".into(),
        state: "MI".into(),
        city: "Milano".into(),
        street: "Via Monte Napoleone 12".into(),
        tax_regime: Some("RF01".into()),
        email: Some("fatturazione@bomcad-it.example".into()),
        electronic_address: Some("SUBM70N".into()),
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn it_buyer() -> PartyTaxInfo {
    // Valid Italian Partita IVA: 09876540155 (office 015 Milan, check digit 5)
    PartyTaxInfo {
        legal_name: "Automazione Industriale Torino S.p.A.".into(),
        tax_id: "IT09876540155".into(),
        country_iso2: "IT".into(),
        postal_code: "10121".into(),
        state: "TO".into(),
        city: "Torino".into(),
        street: "Corso Vittorio Emanuele II 44".into(),
        tax_regime: None,
        email: Some("fatture@automazione-to.pec.it".into()),
        electronic_address: Some("SUBM70N".into()),
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn us_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "Heartland Robotics Corp".into(),
        tax_id: "47-9876543".into(),
        country_iso2: "US".into(),
        postal_code: "68102".into(),
        state: "NE".into(),
        city: "Omaha".into(),
        street: "1500 Dodge St".into(),
        tax_regime: None,
        email: Some("ap@heartland-robotics.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

// ============================================================================
// 1. Mexico CFDI 4.0: PPD Invoice -> Pagos 2.0 Partial + Final Payments
// ============================================================================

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
    assert!(pago1_recheck.validator.contains("TimbreFiscalDigitalv11.xsd"));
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
    let xsd_broken_xml = pago2_xml.replacen(
        "FormaDePagoP=\"03\"",
        "FormaDePagoP=\"INVALID_CODE\"",
        1,
    );
    let xsd_broken_art = ComplianceArtifact {
        content: xsd_broken_xml.into_bytes(),
        ..pago2_stamped
    };
    let xsd_bad = pack.validate_artifact(&xsd_broken_art).unwrap();
    assert!(!xsd_bad.valid);
    assert!(
        xsd_bad.errors.iter().any(|e| e.contains("SAT-XSD") || e.contains("SAT-PAGOS20-XSD")),
        "expected SAT XSD error on invalid FormaDePagoP, got: {:?}",
        xsd_bad.errors
    );
}

// ============================================================================
// 2. Mexico CFDI 4.0 Cancellation (CancelaCFD: Motivos 01..04 + XMLDSig + PAC Acuse)
// ============================================================================

#[test]
fn mx_cfdi_cancellation_motivos_01_to_04_signed_xmldsig_pac_acuse_and_negative_guards() {
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    let orig_uuid = "A1B2C3D4-E5F6-4789-ABCD-0123456789AB";
    let subst_uuid = "F9E8D7C6-B5A4-4321-9876-FEDCBA987654";
    let uuid_m02 = "11111111-2222-4333-8444-555555555555";
    let uuid_m03 = "22222222-3333-4444-8555-666666666666";
    let uuid_m04 = "33333333-4444-4555-8666-777777777777";

    // 1. Motivo 01 (ErrorsWithRelation) WITH mandatory FolioSustitucion
    let req_01 = CfdiCancellationRequest {
        rfc_emisor: "BMM200101AB1".into(),
        fecha: dt(2026, 6, 20, 11, 15, 0),
        folios: vec![CfdiCancellationFolio {
            uuid: orig_uuid.into(),
            motivo: CfdiCancellationMotivo::ErrorsWithRelation,
            folio_sustitucion: Some(subst_uuid.into()),
        }],
    };
    let cancel_art_01 = pack.generate_cancellation(&req_01).unwrap();
    let cancel_xml_01 = String::from_utf8(cancel_art_01.content.clone()).unwrap();
    assert!(cancel_xml_01.contains("Motivo=\"01\""));
    assert!(cancel_xml_01.contains(&format!("FolioSustitucion=\"{subst_uuid}\"")));
    assert!(cancel_xml_01.contains("<ds:Signature"));
    assert!(cancel_art_01.validation.as_ref().unwrap().valid);

    // First PAC cancellation -> EstatusUUID="201" + valid PAC XMLDSig on Acuse
    let acuse_01 = pac.cancel_cfdi(&cancel_art_01).unwrap();
    assert_eq!(acuse_01.rfc_emisor, "BMM200101AB1");
    assert_eq!(acuse_01.folios.len(), 1);
    assert_eq!(acuse_01.folios[0].uuid, orig_uuid);
    assert_eq!(acuse_01.folios[0].estatus_uuid, "201");
    assert_eq!(acuse_01.folios[0].motivo, "01");
    assert_eq!(
        acuse_01.folios[0].folio_sustitucion.as_deref(),
        Some(subst_uuid)
    );
    assert!(acuse_01.xml.contains("<EstatusUUID>201</EstatusUUID>"));
    assert!(pac.verify_acuse_signature(&acuse_01).unwrap());

    // Duplicate PAC cancellation of the same UUID -> EstatusUUID="202" (previamente cancelado)
    let acuse_01_dup = pac.cancel_cfdi(&cancel_art_01).unwrap();
    assert_eq!(acuse_01_dup.folios[0].estatus_uuid, "202");
    assert!(acuse_01_dup.xml.contains("<EstatusUUID>202</EstatusUUID>"));

    // 2. Motivos 02, 03, and 04 in a multi-folio signed cancellation request
    let req_02_04 = CfdiCancellationRequest {
        rfc_emisor: "BMM200101AB1".into(),
        fecha: dt(2026, 6, 20, 11, 20, 0),
        folios: vec![
            CfdiCancellationFolio {
                uuid: uuid_m02.into(),
                motivo: CfdiCancellationMotivo::ErrorsWithoutRelation,
                folio_sustitucion: None,
            },
            CfdiCancellationFolio {
                uuid: uuid_m03.into(),
                motivo: CfdiCancellationMotivo::OperationNotCarriedOut,
                folio_sustitucion: None,
            },
            CfdiCancellationFolio {
                uuid: uuid_m04.into(),
                motivo: CfdiCancellationMotivo::GlobalInvoiceNominative,
                folio_sustitucion: None,
            },
        ],
    };
    let cancel_art_02 = pack.generate_cancellation(&req_02_04).unwrap();
    assert!(cancel_art_02.validation.as_ref().unwrap().valid);
    let acuse_02 = pac.cancel_cfdi(&cancel_art_02).unwrap();
    assert_eq!(acuse_02.folios.len(), 3);
    assert!(acuse_02.folios.iter().all(|f| f.estatus_uuid == "201"));

    // 3. Negative guard: Motivo 01 WITHOUT FolioSustitucion MUST be rejected!
    let bad_req_01 = CfdiCancellationRequest {
        rfc_emisor: "BMM200101AB1".into(),
        fecha: dt(2026, 6, 20, 11, 30, 0),
        folios: vec![CfdiCancellationFolio {
            uuid: "44444444-5555-4666-8777-888888888888".into(),
            motivo: CfdiCancellationMotivo::ErrorsWithRelation,
            folio_sustitucion: None,
        }],
    };
    let err = pack
        .generate_cancellation(&bad_req_01)
        .expect_err("Motivo 01 without FolioSustitucion must fail");
    assert!(err.to_string().contains("FolioSustitucion"));

    // 4. Negative guard: Tampered cancellation XML (stripped FolioSustitucion) rejected by verifier & PAC!
    let tampered_cancel_xml =
        cancel_xml_01.replace(&format!(" FolioSustitucion=\"{subst_uuid}\""), "");
    let tampered_report = verify_cancellation_xml(&tampered_cancel_xml).unwrap();
    assert!(!tampered_report.valid);
    assert!(
        tampered_report
            .errors
            .iter()
            .any(|e| e.contains("FolioSustitucion"))
    );
    assert!(
        tampered_report
            .errors
            .iter()
            .any(|e| e.contains("XMLDSig"))
    );
    let tampered_art = ComplianceArtifact {
        content: tampered_cancel_xml.into_bytes(),
        ..cancel_art_01
    };
    assert!(pac.cancel_cfdi(&tampered_art).is_err());
}

// ============================================================================
// 3. France Compliance Pack: Factur-X EN 16931 CII (Domestic 20%/10%/5.5% & FR->DE AE)
// ============================================================================

#[test]
fn fr_domestic_tva_and_eu_reverse_charge_facturx_cii_validated_by_real_xmllint() {
    // Verify French SIREN / SIRET / TVA validators
    assert_eq!(validate_siren("732829320").unwrap(), "732829320");
    assert_eq!(validate_siret("73282932000074").unwrap(), "73282932000074");
    assert_eq!(
        validate_fr_vat_id("FR44732829320").unwrap(),
        ("FR44732829320".into(), "732829320".into())
    );
    assert!(validate_siren("732829321").is_err(), "bad Luhn SIREN must fail");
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
    assert!(report.validator.contains("CrossIndustryInvoice_100pD16B.xsd"));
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

// ============================================================================
// 4. France DGFiP FEC (18-Column Art. A.47 A-1 du LPF Export & Validator)
// ============================================================================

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
            JournalLine::debit("411000", dec("2400.00"), Currency::EUR, "Facture client Lyon"),
            JournalLine::credit("701000", dec("2000.00"), Currency::EUR, "Vente actionneurs CNC"),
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
            JournalLine::debit("512000", dec("2400.00"), Currency::EUR, "Encaissement SEPA Lyon"),
            JournalLine::credit("411000", dec("2400.00"), Currency::EUR, "Reglement FAC-FR-2026-0101"),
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
            JournalLine::debit("601000", dec("1000.00"), Currency::USD, "Achat capteurs USD")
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
    assert!(bundle.content.contains("|000001|20260510|411000|Clients|CLI-LYON-01|"));
    assert!(bundle.content.contains("|2400,00|0,00|AA|20260525|20260510||"));
    assert!(bundle.content.contains("|920,00|0,00|||20260602|1000,00|USD"));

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

// ============================================================================
// 5. Italy Compliance Pack: FatturaPA v1.2.2 (Domestic 22%/10%/4%, PA FPA12, IT->US N3.1, IT->DE N6.9)
// ============================================================================

#[test]
fn it_domestic_export_and_reverse_charge_fatturapa_v1_2_2_validated_by_real_xmllint() {
    // Verify Italian Partita IVA, Codice Fiscale, and CodiceDestinatario validators
    assert_eq!(validate_partita_iva("IT12345670157").unwrap(), "12345670157");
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
    assert!(pa_art.validation.as_ref().unwrap().valid);
    let pa_xml = String::from_utf8(pa_art.content).unwrap();
    assert!(pa_xml.contains("versione=\"FPA12\""));
    assert!(pa_xml.contains("<CodiceDestinatario>UF99AA</CodiceDestinatario>"));
    assert!(pa_xml.contains("<EsigibilitaIVA>S</EsigibilitaIVA>"));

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
    let tampered_tax_xml = xml.replacen(
        "<Imposta>440.00</Imposta>",
        "<Imposta>999.99</Imposta>",
        1,
    );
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

// ============================================================================
// 6. Five-Jurisdiction ComplianceRegistry Dispatch (US, DE, FR, IT, MX)
// ============================================================================

#[test]
fn compliance_registry_dispatches_all_five_jurisdictions() {
    let mut reg = ComplianceRegistry::new();
    reg.register(Box::new(UsSalesTaxPack::new(
        NexusConfig::new(),
        UsRateTable::with_default_hubs(),
    )));
    reg.register(Box::new(DeEuCompliancePack::default()));
    reg.register(Box::new(FrFacturXPack::default()));
    reg.register(Box::new(ItFatturaPaPack::default()));
    reg.register(Box::new(MxCfdiPack::new()));

    assert_eq!(reg.jurisdictions(), vec!["DE", "FR", "IT", "MX", "US"]);
    assert_eq!(reg.get("fr").unwrap().jurisdiction_code(), "FR");
    assert_eq!(reg.get("IT").unwrap().jurisdiction_code(), "IT");
    assert_eq!(reg.get("mx").unwrap().jurisdiction_code(), "MX");
}

// ============================================================================
// 7. Multi-Currency USD Pagos 2.0 with Withholding + FR/IT Credit Notes (381 / TD04)
// ============================================================================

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
