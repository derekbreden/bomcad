use std::collections::BTreeMap;
use std::str::FromStr;

use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest,
    CfdiPaymentSupplementRequest, ComplianceRegistry, CsdCredentials, DeEuCompliancePack,
    FEC_HEADERS,
    FacturXProfile, FatturaPaFormat, FecExportRequest, FecJournalMetadata, FrFacturXPack,
    ItFatturaPaPack, MockPacTransport, MxCfdiPack, NexusConfig, Pagos20PaymentEntry,
    Pagos20RelatedDocTax, Pagos20RelatedDocument, UsRateTable, UsSalesTaxPack,
    compute_fr_vat_id_from_siren, sat_catalogs, validate_codice_destinatario,
    validate_codice_fiscale, validate_fec_export, validate_fr_vat_id, validate_partita_iva,
    validate_siren, validate_siret, verify_cancellation_xml, verify_csd_signature,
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

// ============================================================================
// 8. Wave 8 Regression Tests (RT2-P1-01, RT2-P1-03, RT2-P1-04, RT2-P1-05)
// ============================================================================

#[test]
fn de_xrechnung_subtotal_vat_reconciles_per_en16931_br_co_14_and_br_co_17() {
    // Regression test for RT2-P1-01: two lines of 1 x 1.03 EUR @ 19% VAT have per-line rounded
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
fn mx_cfdi_validator_binds_tfd_sellocfd_to_comprobante_sello_and_verifies_pac_sig() {
    // Regression test for RT2-P1-03: validator must bind TFD/@SelloCFD == Comprobante/@Sello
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
fn it_fatturapa_high_precision_unit_price_and_mx_cfdi_6dp_quantity_validate_cleanly() {
    // Regression test for RT2-P1-04:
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
fn mx_cfdi_sanitizes_pipe_delimiters_and_accepts_lowercase_enie_rfc() {
    // Regression test for RT2-P1-05 (MX): lowercase 'ñ' in RFC normalizes to 'Ñ', and pipe '|'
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
fn rt2_p1_02_fr_facturx_invoice_id_containing_fec_validates_as_cii_xml() {
    // Regression test for RT2-P1-02: invoice_id "DEFECT-001" produces filename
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
fn rt2_p2_p0_02_mx_cancellation_and_acuse_reject_same_line_and_comment_injection() {
    // Regression test for RT2-P2-P0-02:
    // (A) Injecting a forged <Folio .../> on the SAME line immediately before <ds:Signature in a
    //     signed <Cancelacion> must fail verify_cancellation_xml and MockPacTransport::cancel_cfdi.
    // (B) Injecting a forged <Folios>...</Folios> on the SAME line immediately before <ds:Signature
    //     in a PAC-signed <Acuse> must fail verify_acuse_signature.
    // (C) Commented-out <ds:Signature> decoys and malformed <Cancelacion> XML must be rejected.
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    let legit_uuid = "11111111-2222-3333-4444-555555555555";
    let forged_uuid = "DEADBEEF-CAFE-BABE-FACE-999999999999";

    let cancel_art = pack
        .generate_cancellation(&CfdiCancellationRequest {
            rfc_emisor: "BMM200101AB1".into(),
            fecha: dt(2026, 6, 20, 12, 0, 0),
            folios: vec![CfdiCancellationFolio {
                uuid: legit_uuid.into(),
                motivo: CfdiCancellationMotivo::ErrorsWithoutRelation,
                folio_sustitucion: None,
            }],
        })
        .expect("generate baseline cancellation");
    assert!(cancel_art.validation.as_ref().unwrap().valid);

    let orig_cancel_xml = String::from_utf8(cancel_art.content.clone()).unwrap();

    // Attack A1: Same-line injection immediately before <ds:Signature in <Cancelacion>
    let injected_cancel_xml = orig_cancel_xml.replacen(
        "<ds:Signature",
        &format!(
            "<Folios><Folio UUID=\"{forged_uuid}\" Motivo=\"02\"/></Folios><ds:Signature"
        ),
        1,
    );
    let rep_a1 = verify_cancellation_xml(&injected_cancel_xml).unwrap();
    assert!(
        !rep_a1.valid,
        "same-line forged <Folio> before <ds:Signature MUST fail verify_cancellation_xml"
    );
    assert!(
        rep_a1.errors.iter().any(|e| e.contains("[XMLDSig]")),
        "expected [XMLDSig] error, got {:?}",
        rep_a1.errors
    );
    let injected_cancel_art = ComplianceArtifact {
        content: injected_cancel_xml.into_bytes(),
        ..cancel_art.clone()
    };
    assert!(
        pac.cancel_cfdi(&injected_cancel_art).is_err(),
        "MockPacTransport::cancel_cfdi MUST reject same-line forged <Cancelacion>"
    );

    // Attack A2: Same-line injection with bare <Folio/> right before <ds:Signature
    let injected_cancel_bare = orig_cancel_xml.replacen(
        "<ds:Signature",
        &format!("<Folio UUID=\"{forged_uuid}\" Motivo=\"02\"/><ds:Signature"),
        1,
    );
    assert!(
        !verify_cancellation_xml(&injected_cancel_bare).unwrap().valid,
        "same-line bare <Folio/> injection before <ds:Signature MUST fail"
    );

    // Attack A3: Commented-out valid <ds:Signature> before a corrupted live <ds:Signature>
    let sig_start = orig_cancel_xml.find("<ds:Signature").unwrap();
    let sig_end = orig_cancel_xml.find("</ds:Signature>").unwrap() + "</ds:Signature>".len();
    let orig_sig = &orig_cancel_xml[sig_start..sig_end];
    let bad_sig = orig_sig.replacen("<ds:SignatureValue>", "<ds:SignatureValue>AAAA", 1);
    let comment_sig_cancel = format!(
        "{}<!-- {orig_sig} -->{bad_sig}{}",
        &orig_cancel_xml[..sig_start],
        &orig_cancel_xml[sig_end..]
    );
    assert!(
        !verify_cancellation_xml(&comment_sig_cancel).unwrap().valid,
        "commented-out valid <ds:Signature> decoy MUST NOT rescue tampered live <ds:Signature>"
    );

    // Attack A4: Malformed XML inside <Cancelacion> caught by xmllint --nonet --noout -
    let malformed_cancel = orig_cancel_xml.replacen("</Folios>", "</Folios><unclosed>", 1);
    let malformed_rep = verify_cancellation_xml(&malformed_cancel).unwrap();
    assert!(!malformed_rep.valid);
    assert!(
        malformed_rep
            .errors
            .iter()
            .any(|e| e.contains("[Cancelacion-XML]")),
        "expected [Cancelacion-XML] well-formedness error from xmllint, got {:?}",
        malformed_rep.errors
    );

    // Attack B1: Same-line injection immediately before <ds:Signature in PAC-signed <Acuse>
    let acuse = pac.cancel_cfdi(&cancel_art).expect("legitimate cancel_cfdi");
    assert!(pac.verify_acuse_signature(&acuse).unwrap());

    let mut forged_acuse = acuse.clone();
    forged_acuse.xml = acuse.xml.replacen(
        "<ds:Signature",
        &format!(
            "<Folios><UUID>{forged_uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios><ds:Signature"
        ),
        1,
    );
    assert!(
        !pac.verify_acuse_signature(&forged_acuse).unwrap(),
        "same-line forged <Folios> before <ds:Signature in <Acuse> MUST fail verify_acuse_signature"
    );

    // Attack B2: Commented-out valid <ds:Signature> decoy on <Acuse>
    let ac_sig_start = acuse.xml.find("<ds:Signature").unwrap();
    let ac_sig_end = acuse.xml.find("</ds:Signature>").unwrap() + "</ds:Signature>".len();
    let ac_orig_sig = &acuse.xml[ac_sig_start..ac_sig_end];
    let ac_bad_sig = ac_orig_sig.replacen("<ds:SignatureValue>", "<ds:SignatureValue>AAAA", 1);
    let mut comment_acuse = acuse.clone();
    comment_acuse.xml = format!(
        "{}<!-- {ac_orig_sig} -->{ac_bad_sig}{}",
        &acuse.xml[..ac_sig_start],
        &acuse.xml[ac_sig_end..]
    );
    assert!(
        !pac.verify_acuse_signature(&comment_acuse).unwrap(),
        "commented-out valid <ds:Signature> decoy on <Acuse> MUST fail verify_acuse_signature"
    );
}

#[test]
fn rt2_p2_p1_03_mx_cfdi_and_de_ubl_ignore_keywords_and_comments_in_dispatch() {
    // Regression test for RT2-P2-P1-03:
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
            description: "Migration from urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2 format".into(),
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
fn rt2_p2_p1_06_sanitization_gaps_and_short_sello_sat_guards() {
    // Regression test for RT2-P2-P1-06:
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

// ============================================================================
// Wave 8 Pass 3 Regression Tests (RT2-P3-P1-01, 02, 03, 04, 08, 09, 10, 13)
// ============================================================================

fn de_seller_p3() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "BOMCAD Industrietechnik GmbH".into(),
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

fn de_domestic_invoice_p3(invoice_id: &str, category: &str, qty: Decimal, unit_price: Decimal) -> TaxInvoice {
    TaxInvoice {
        invoice_id: invoice_id.into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: "8001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: de_seller_p3(),
        buyer: de_buyer(),
        payment_terms: "30 Tage netto".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("P3-PART-01"),
            description: "Industrial Valve Assembly".into(),
            quantity: qty,
            unit: Unit::Ea,
            unit_price,
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: category.into(),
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
    }
}

#[test]
fn rt2_p3_p1_01_mx_pagos20_equivalencia_dr_10dp_cross_currency_reconciles() {
    // Regression test for RT2-P3-P1-01:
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
fn rt2_p3_p1_02_de_and_fr_category_e_no_vatex_eu_o_and_category_o_enforced() {
    // Regression test for RT2-P3-P1-02:
    // DE XRechnung and FR Factur-X must NOT emit VATEX-EU-O on VAT Category E (violates
    // fatal PEPPOL-EN16931-P0105); VATEX-EU-O is strictly reserved for Category O (with
    // Percent / RateApplicablePercent omitted per BR-O-05/BR-O-06).
    let de_pack = DeEuCompliancePack::default();
    let fr_pack = FrFacturXPack::default();

    // 1. DE Category E: no VATEX-EU-O, has TaxExemptionReason, validates cleanly.
    let de_e_inv = de_domestic_invoice_p3("DE-EXEMPT-E-01", "E", dec("1"), dec("1000.00"));
    let de_e_art = de_pack.generate_einvoice(&de_e_inv).expect("generate DE Cat E");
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
    let de_o_inv = de_domestic_invoice_p3("DE-OUTOFSCOPE-O-01", "O", dec("1"), dec("500.00"));
    let de_o_art = de_pack.generate_einvoice(&de_o_inv).expect("generate DE Cat O");
    let de_o_xml = String::from_utf8(de_o_art.content.clone()).unwrap();
    assert!(de_o_xml.contains("<cbc:TaxExemptionReasonCode>VATEX-EU-O</cbc:TaxExemptionReasonCode>"));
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
    let mut fr_e_inv = de_domestic_invoice_p3("FR-EXEMPT-E-01", "E", dec("1"), dec("1000.00"));
    fr_e_inv.company = CompanyCode::new("FR01");
    fr_e_inv.seller = fr_seller();
    fr_e_inv.buyer = fr_buyer();
    let fr_e_art = fr_pack.generate_einvoice(&fr_e_inv).expect("generate FR Cat E");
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
    let fr_o_art = fr_pack.generate_einvoice(&fr_o_inv).expect("generate FR Cat O");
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
fn rt2_p3_p1_03_de_ubl_rejects_omitted_percent_and_nonzero_tax_on_exempt() {
    // Regression test for RT2-P3-P1-03:
    // Deleting <cbc:Percent>0.00</cbc:Percent> from a Category E TaxSubtotal and tampering
    // TaxAmount to 500.00 (with matching TaxTotal/TaxInclusiveAmount/PayableAmount) MUST be
    // rejected by BOTH en16931-ubl-xpath1.sch and Rust validate_en16931_semantics.
    let de_pack = DeEuCompliancePack::default();
    let inv = de_domestic_invoice_p3("DE-TAMPER-E-01", "E", dec("1"), dec("1000.00"));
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
    let std_inv = de_domestic_invoice_p3("DE-TAMPER-S-01", "S", dec("1"), dec("1000.00"));
    let std_art = de_pack.generate_einvoice(&std_inv).expect("generate DE Cat S");
    let std_xml = String::from_utf8(std_art.content.clone()).unwrap();
    let std_no_pct = std_xml.replacen("        <cbc:Percent>19.00</cbc:Percent>\n", "", 1);
    let std_rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: std_no_pct.into_bytes(),
            ..std_art
        })
        .unwrap();
    assert!(!std_rep.valid, "Category S missing Percent MUST be rejected");
    assert!(
        std_rep.errors.iter().any(|e| e.contains("BR-S-05")),
        "expected BR-S-05 error, got {:?}",
        std_rep.errors
    );

    // Also verify Category O with <cbc:Percent> injected is rejected (BR-O-05).
    let o_inv = de_domestic_invoice_p3("DE-TAMPER-O-01", "O", dec("1"), dec("500.00"));
    let o_art = de_pack.generate_einvoice(&o_inv).expect("generate DE Cat O");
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
    assert!(!o_rep.valid, "Category O containing Percent MUST be rejected");
    assert!(
        o_rep.errors.iter().any(|e| e.contains("BR-O-05")),
        "expected BR-O-05 error, got {:?}",
        o_rep.errors
    );
}

#[test]
fn rt2_p3_p1_04_xml_escape_strips_xml10_illegal_control_chars_in_de_and_fr() {
    // Regression test for RT2-P3-P1-04:
    // Control chars illegal in XML 1.0 (0x00..=0x08, 0x0B, 0x0C, 0x0E..=0x1F, 0xFFFE, 0xFFFF)
    // in seller legal_name or line description must be stripped by escape_xml so xmllint
    // validates generated DE UBL and FR Factur-X CII payloads cleanly.
    let de_pack = DeEuCompliancePack::default();
    let mut de_inv = de_domestic_invoice_p3("DE-CTRL-01", "S", dec("2"), dec("150.00"));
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
fn rt2_p3_p1_08_mx_cancelacion_enforces_xmlns_fecha_and_folios_nesting() {
    // Regression test for RT2-P3-P1-08:
    // Real-signed <Cancelacion> payloads missing xmlns="http://cancelacfd.sat.gob.mx", having
    // malformed @Fecha ("NOT-A-DATE"), or lacking the <Folios> wrapper around <Folio> MUST be
    // rejected by verify_cancellation_xml and MxCfdiPack::validate_artifact.
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use bomcad_compliance::{CsdCredentials, xml_util::canonicalize_xml_c14n};
    use sha2::{Digest, Sha256};

    let csd = CsdCredentials::generate_rsa2048("BMM200101AB1", "TEST", "30001000000500003416")
        .expect("generate test CSD");
    let sign_xml = |unsigned: &str, default_ns_sig: bool| -> String {
        let c14n = canonicalize_xml_c14n(unsigned).expect("c14n unsigned");
        let digest = BASE64.encode(Sha256::digest(&c14n));
        let (signed_info_for_c14n, sig_block_fn): (String, Box<dyn Fn(&str) -> String>) =
            if default_ns_sig {
                let si = format!(
                    "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\"><CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><Reference URI=\"\"><Transforms><Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></Transforms><DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><DigestValue>{digest}</DigestValue></Reference></SignedInfo>"
                );
                let si_inner = si.replacen(
                    "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
                    "<SignedInfo>",
                    1,
                );
                let cert = csd.cert_der_b64.clone();
                (
                    si,
                    Box::new(move |sv: &str| {
                        format!(
                            "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<SignatureValue>{sv}</SignatureValue><KeyInfo><X509Data><X509Certificate>{cert}</X509Certificate></X509Data></KeyInfo></Signature>"
                        )
                    }),
                )
            } else {
                let si = format!(
                    "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\"><ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><ds:Reference URI=\"\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><ds:Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></ds:Transforms><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
                );
                let si_inner = si.replacen(
                    "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
                    "<ds:SignedInfo>",
                    1,
                );
                let cert = csd.cert_der_b64.clone();
                (
                    si,
                    Box::new(move |sv: &str| {
                        format!(
                            "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<ds:SignatureValue>{sv}</ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{cert}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>"
                        )
                    }),
                )
            };
        let c14n_si = canonicalize_xml_c14n(&signed_info_for_c14n).expect("c14n SignedInfo");
        let sig_val = csd
            .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
            .expect("sign SignedInfo");
        let pos = unsigned.rfind("</Cancelacion>").unwrap();
        format!("{}{}{}", &unsigned[..pos], sig_block_fn(&sig_val), &unsigned[pos..])
    };

    let uuid = "11111111-2222-3333-4444-555555555555";
    let mx_pack = MxCfdiPack::new();

    // 1. Exact repro: missing xmlns, invalid Fecha, unwrapped <Folio> — validly signed!
    let bad_all = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion RfcEmisor=\"BMM200101AB1\" Fecha=\"NOT-A-DATE\"><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Cancelacion>\n"
        ),
        false,
    );
    let rep_all = mx_pack
        .validate_artifact(&ComplianceArtifact {
            format: "mx-cfdi-cancelacion-xml".into(),
            filename: "cancel.xml".into(),
            mime_type: "application/xml".into(),
            content: bad_all.into_bytes(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        })
        .unwrap();
    assert!(!rep_all.valid, "malformed signed Cancelacion MUST be rejected");
    assert!(
        rep_all.errors.iter().any(|e| e.contains("xmlns")),
        "expected missing xmlns error, got {:?}",
        rep_all.errors
    );
    assert!(
        rep_all.errors.iter().any(|e| e.contains("Fecha")),
        "expected invalid Fecha error, got {:?}",
        rep_all.errors
    );
    assert!(
        rep_all.errors.iter().any(|e| e.contains("<Folios>")),
        "expected unwrapped <Folio> nesting error, got {:?}",
        rep_all.errors
    );

    // 2. Individual failure checks: missing xmlns alone, bad Fecha alone, unwrapped Folio alone.
    let no_xmlns = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        ),
        false,
    );
    assert!(!verify_cancellation_xml(&no_xmlns).unwrap().valid);

    let bad_fecha = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-99-99T99:99:99\"><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        ),
        false,
    );
    assert!(!verify_cancellation_xml(&bad_fecha).unwrap().valid);

    let unwrapped_folio = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Cancelacion>\n"
        ),
        false,
    );
    assert!(!verify_cancellation_xml(&unwrapped_folio).unwrap().valid);

    // 3. Valid <Cancelacion> using unprefixed default-namespace <Signature xmlns="...xmldsig#">
    //    preceded by an XML comment decoy <!--<ds:Signature>not-real</ds:Signature>--> passes!
    let default_ns_valid = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><!--<ds:Signature>not-real</ds:Signature>--><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        ),
        true,
    );
    let rep_valid = verify_cancellation_xml(&default_ns_valid).unwrap();
    assert!(
        rep_valid.valid,
        "valid Cancelacion with default-ns <Signature> and comment decoy must pass, got {:?}",
        rep_valid.errors
    );
}

#[test]
fn rt2_p3_p1_09_mx_cfdi_zero_base_zero_tipocambio_and_it_invalid_pec_rejected() {
    // Regression test for RT2-P3-P1-09:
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
fn rt2_p3_p1_10_fr_fec_subcent_balance_and_de_fr_subcent_unit_prices() {
    // Regression test for RT2-P3-P1-10:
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
    let de_inv = de_domestic_invoice_p3("DE-SUBCENT-01", "S", dec("1000"), dec("0.0025"));
    let de_art = de_pack.generate_einvoice(&de_inv).expect("generate DE subcent");
    let de_xml = String::from_utf8(de_art.content.clone()).unwrap();
    assert!(
        de_xml.contains("<cbc:PriceAmount currencyID=\"EUR\">0.0025</cbc:PriceAmount>"),
        "DE UBL PriceAmount must preserve 0.0025, got:\n{de_xml}"
    );
    assert!(de_xml.contains("<cbc:LineExtensionAmount currencyID=\"EUR\">2.50</cbc:LineExtensionAmount>"));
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
    let fr_art = fr_pack.generate_einvoice(&fr_inv).expect("generate FR subcent");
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
fn rt2_p3_p1_13_us_tax_validator_rejects_negative_breakdown_rates_and_amounts() {
    // Regression test for RT2-P3-P1-13:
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

    let art = us_pack.generate_einvoice(&inv).expect("generate valid US artifact");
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
        rep2.errors.iter().any(|e| e.contains("negative taxable_base")),
        "expected negative taxable_base error, got {:?}",
        rep2.errors
    );
}

// ============================================================================
// Wave 8 Pass 4 Regression Tests (RT2-P4-P1-01 through RT2-P4-P1-07)
// ============================================================================

fn resign_mx_cfdi_xml(xml: &str, csd: &CsdCredentials) -> String {
    let cadena = MxCfdiPack::build_cadena_original_from_xml(xml)
        .expect("reconstruct cadena original from tampered CFDI");
    let new_sello = csd
        .sign_sha256_base64(&cadena)
        .expect("sign tampered CFDI");
    let marker = "Sello=\"";
    let start = xml.find(marker).expect("Sello attribute") + marker.len();
    let end = xml[start..].find('"').expect("closing quote") + start;
    format!("{}{new_sello}{}", &xml[..start], &xml[end..])
}

#[test]
fn rt2_p4_p1_01_de_ubl_reconciles_tax_subtotal_and_tax_exclusive_against_lines() {
    // Regression test for RT2-P4-P1-01:
    // Tampering TaxSubtotal/TaxableAmount=0.00, TaxSubtotal/TaxAmount=0.00, TaxTotal/TaxAmount=0.00,
    // TaxInclusiveAmount=1000.00, PayableAmount=1000.00 on a 1,000 EUR 19% VAT XRechnung 3.0 UBL
    // invoice MUST be rejected by BR-CO-13 and BR-S-08.
    let de_pack = DeEuCompliancePack::default();
    let inv = de_domestic_invoice_p3("DE-P4-01-01", "S", dec("1"), dec("1000.00"));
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
    assert!(!rep2.valid, "zeroed TaxExclusiveAmount evasion MUST be rejected");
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
    assert!(!rep3.valid, "mismatched TaxSubtotal vs line category MUST be rejected");
    assert!(
        rep3.errors.iter().any(|e| e.contains("BR-S-08")),
        "expected BR-S-08 error, got {:?}",
        rep3.errors
    );
}

#[test]
fn rt2_p4_p1_02_fr_facturx_enforces_br_co_13_to_16_and_supports_dual_currency_tax_total() {
    // Regression test for RT2-P4-P1-02:
    // (a) Omitting optional <ram:TaxTotalAmount> and tampering GrandTotalAmount/DuePayableAmount=0.01
    //     MUST fail BR-CO-14 & BR-CO-15.
    // (b) Zeroing BasisAmount/CalculatedAmount/TaxBasisTotalAmount/TaxTotalAmount/GrandTotal/DuePayable
    //     while LineTotalAmount=10000.00 MUST fail BR-CO-13 & BR-S-08.
    // (c) Adding a valid second <ram:TaxTotalAmount currencyID="USD">2160.00</ram:TaxTotalAmount>
    //     (BT-111) MUST pass validation cleanly without overwriting BT-110 (EUR).
    let fr_pack = FrFacturXPack::default();
    let mut inv = de_domestic_invoice_p3("FR-P4-02-01", "S", dec("1"), dec("10000.00"));
    inv.company = CompanyCode::new("FR01");
    inv.seller = fr_seller();
    inv.buyer = fr_buyer();
    inv.lines[0].tax_rate = dec("0.20");

    let art = fr_pack.generate_einvoice(&inv).expect("generate FR Factur-X");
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
    assert!(dual_ccy.contains("<ram:TaxTotalAmount currencyID=\"USD\">2160.00</ram:TaxTotalAmount>"));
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
fn rt2_p4_p1_03_fr_fec_rejects_subcent_amounts_and_exact_imbalance() {
    // Regression test for RT2-P4-P1-03:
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
fn rt2_p4_p1_04_it_fatturapa_reconciles_payment_without_doc_total_and_enforces_sdi_code_len() {
    // Regression test for RT2-P4-P1-04:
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

    let art = it_pack.generate_einvoice(&inv).expect("generate IT FatturaPA");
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
fn rt2_p4_p1_05_mx_cfdi_reconciles_conceptos_and_taxes_and_pac_rejects_unbalanced() {
    // Regression test for RT2-P4-P1-05:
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
        .replace("ValorUnitario=\"100.00\" Importe=\"1000.00\"", "ValorUnitario=\"100.00\" Importe=\"500.00\"")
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
        rep_c.errors.iter().any(|e| e.contains("Concepto[0] Importe")),
        "expected Concepto[0] Importe error, got {:?}",
        rep_c.errors
    );
}

#[test]
fn rt2_p4_p1_06_mx_cfdi_strips_xml10_noncharacters_fffe_ffff_for_self_signature() {
    // Regression test for RT2-P4-P1-06:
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
fn rt2_p4_p1_07_mx_pagos20_requires_fx_rates_and_reconciles_impuestos_and_totales() {
    // Regression test for RT2-P4-P1-07:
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

// ============================================================================
// Wave 8 Pass 5 Regression Tests (RT2-P5-01, RT2-P5-02, RT2-P5-05, RT2-P5-06)
// ============================================================================

#[test]
fn rt2_p5_01_mx_cfdi_rejects_xsw_duplicate_or_misplaced_pagos_and_tfd() {
    // Regression test for RT2-P5-01:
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
        .replace("MontoTotalPagos=\"1160.00\"", "MontoTotalPagos=\"999999.00\"")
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
        &format!("</cfdi:Complemento>\n  <cfdi:Complemento>\n    {forged_pagos}\n  </cfdi:Complemento>"),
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
fn rt2_p5_02_de_fr_it_reject_comment_split_and_cdata_tampering() {
    // Regression test for RT2-P5-02 (DE UBL, FR Factur-X CII, IT FatturaPA):
    // XML comment splitting (e.g. `999999<!--x-->1190.00`) and `<![CDATA[...]]>` payloads
    // MUST accumulate full element text and commit strictly once on Event::End so tampered
    // totals, VAT, and payments can never bypass validation.

    // 1. DE UBL (XRechnung 3.0)
    let de_pack = DeEuCompliancePack::default();
    let de_inv = de_domestic_invoice_p3("DE-P5-02-01", "S", dec("1"), dec("1000.00"));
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
    let mut fr_inv = de_domestic_invoice_p3("FR-P5-02-01", "S", dec("1"), dec("10000.00"));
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
    let it_art = it_pack.generate_einvoice(&it_inv).expect("generate IT FatturaPA");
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
fn rt2_p5_05_de_ubl_rejects_dup_tax_total_and_de_fr_enforce_vat_vs_fc_schemes() {
    // Regression test for RT2-P5-05:
    // (a) DE UBL duplicate <cac:TaxTotal> in DocumentCurrencyCode MUST be rejected (BR-CO-14).
    // (b) DE UBL valid BT-31 (TaxScheme/ID=VAT) + BT-32 (TaxScheme/ID=FC) MUST pass, while
    //     invalid BT-31 (VAT) + fake VAT-formatted BT-32 (FC) MUST be rejected.
    // (c) FR Factur-X CII valid BT-31 (schemeID=VA) + BT-32 (schemeID=FC) MUST pass, while
    //     invalid BT-31 (VA) + fake VAT-formatted BT-32 (FC) MUST be rejected.

    // --- DE UBL ---
    let de_pack = DeEuCompliancePack::default();
    let de_inv = de_domestic_invoice_p3("DE-P5-05-01", "S", dec("1"), dec("1000.00"));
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
    let mut fr_inv = de_domestic_invoice_p3("FR-P5-05-01", "S", dec("1"), dec("10000.00"));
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

#[test]
fn rt2_p5_06_it_fatturapa_validates_each_body_independently() {
    // Regression test for RT2-P5-06:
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

    let art = it_pack.generate_einvoice(&inv).expect("generate IT FatturaPA");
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
        .replace("<Numero>IT-P5-06-01</Numero>", "<Numero>IT-P5-06-02</Numero>")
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
        rep_bad.errors.iter().any(|e| e.contains("Body[1]") && e.contains("ImportoTotaleDocumento")),
        "expected Body[1] ImportoTotaleDocumento error, got {:?}",
        rep_bad.errors
    );
    assert!(
        rep_bad.errors.iter().any(|e| e.contains("Body[2]") && e.contains("ImportoTotaleDocumento")),
        "expected Body[2] ImportoTotaleDocumento error, got {:?}",
        rep_bad.errors
    );

    // (b) Valid multi-body lot: Body 1 (1220.00) + Body 2 (1220.00) -> MUST PASS!
    let body2_ok = base_body.replace("<Numero>IT-P5-06-01</Numero>", "<Numero>IT-P5-06-02</Numero>");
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
fn rt2_p6_p1_04_fr_facturx_enforces_br_cl_18_allowlist_and_ae_buyer_eu_vat_format() {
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
fn rt2_p6_p1_05_mx_cancelacion_and_acuse_verify_root_declared_xmlns_ds_and_custom_prefix() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use bomcad_compliance::{AcuseCancelacion, CsdCredentials, xml_util::canonicalize_xml_c14n};
    use sha2::{Digest, Sha256};

    let csd = CsdCredentials::generate_rsa2048("BMM200101AB1", "TEST", "30001000000500003416")
        .expect("generate test CSD");
    let uuid = "11111111-2222-3333-4444-555555555555";

    let sign_with_root_prefix = |unsigned: &str, closing_tag: &str, prefix: &str| -> String {
        let c14n = canonicalize_xml_c14n(unsigned).expect("c14n unsigned");
        let digest = BASE64.encode(Sha256::digest(&c14n));
        let si_for_c14n = format!(
            "<{prefix}:SignedInfo xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\">\
             <{prefix}:CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>\
             <{prefix}:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/>\
             <{prefix}:Reference URI=\"\">\
             <{prefix}:Transforms>\
             <{prefix}:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/>\
             <{prefix}:Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>\
             </{prefix}:Transforms>\
             <{prefix}:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/>\
             <{prefix}:DigestValue>{digest}</{prefix}:DigestValue>\
             </{prefix}:Reference>\
             </{prefix}:SignedInfo>"
        );
        let c14n_si = canonicalize_xml_c14n(&si_for_c14n).expect("c14n SignedInfo");
        let sig_val = csd
            .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
            .expect("sign SignedInfo");
        let si_inner = si_for_c14n.replacen(
            &format!("<{prefix}:SignedInfo xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\">"),
            &format!("<{prefix}:SignedInfo>"),
            1,
        );
        // NOTE: NO xmlns:{prefix} on <{prefix}:Signature> — it is inherited from the root element!
        let sig_block = format!(
            "<{prefix}:Signature>{si_inner}<{prefix}:SignatureValue>{sig_val}</{prefix}:SignatureValue><{prefix}:KeyInfo><{prefix}:X509Data><{prefix}:X509Certificate>{}</{prefix}:X509Certificate></{prefix}:X509Data></{prefix}:KeyInfo></{prefix}:Signature>",
            csd.cert_der_b64
        );
        let pos = unsigned.rfind(closing_tag).unwrap();
        format!("{}{sig_block}{}", &unsigned[..pos], &unsigned[pos..])
    };

    let pac = MockPacTransport::new();
    for prefix in ["ds", "sig"] {
        // 1. <Cancelacion> with xmlns:{prefix} declared on root element
        let cancel_unsigned = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        );
        let cancel_xml = sign_with_root_prefix(&cancel_unsigned, "</Cancelacion>", prefix);
        let cancel_rep = verify_cancellation_xml(&cancel_xml).unwrap();
        assert!(
            cancel_rep.valid,
            "<Cancelacion> with root-declared xmlns:{prefix} MUST pass verification, got {:?}",
            cancel_rep.errors
        );

        // 2. <Acuse> with xmlns:{prefix} declared on root element
        let acuse_unsigned = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folios><UUID>{uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios></Acuse>\n"
        );
        let acuse_xml = sign_with_root_prefix(&acuse_unsigned, "</Acuse>", prefix);
        let acuse = AcuseCancelacion {
            rfc_emisor: "BMM200101AB1".into(),
            fecha: "2026-07-10T12:00:00".into(),
            folios: Vec::new(),
            xml: acuse_xml,
            digital_signature: String::new(),
        };
        assert!(
            pac.verify_acuse_signature(&acuse).unwrap(),
            "<Acuse> with root-declared xmlns:{prefix} MUST verify via MockPacTransport"
        );
    }
}

// ============================================================================
// Wave 8 Pass 7 Security Regression Tests (RT2-P7-P0-01)
// ============================================================================

#[test]
fn rt2_p7_p0_01_xxe_doctype_entity_blocked_across_all_eu_mx_xml_validators() {
    use bomcad_compliance::xml_util::{canonicalize_xml_c14n, validate_well_formed_xml};

    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cargo_toml = manifest_dir.join("Cargo.toml");
    assert!(cargo_toml.exists());
    let file_uri = format!("file://{}", cargo_toml.display());

    // Parameter-entity XXE payload (error-based local file disclosure against libxml2 --nonet).
    let xxe_param = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE x [<!ENTITY % f SYSTEM \"{file_uri}\">%f;]><x/>"
    );
    // General-entity XXE payload (full file expansion in xmllint --c14n).
    let xxe_general = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE a [<!ENTITY xxe SYSTEM \"{file_uri}\">]><a>&xxe;</a>"
    );
    // Billion Laughs entity-expansion DoS payload.
    let billion_laughs = "<?xml version=\"1.0\"?><!DOCTYPE lolz [<!ENTITY lol \"lol\"><!ENTITY lol2 \"&lol;&lol;&lol;&lol;\">]><lolz>&lol2;</lolz>";
    // UTF-16LE smuggled DOCTYPE payload.
    let utf16le_xxe: Vec<u8> = xxe_param
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();

    let assert_no_leak = |label: &str, valid: bool, errors: &[String]| {
        assert!(!valid, "{label} MUST reject XXE/DOCTYPE payload");
        assert!(
            errors.iter().any(|e| e.contains("[XML-Security]")),
            "{label} expected [XML-Security] rejection, got {errors:?}"
        );
        for err in errors {
            assert!(
                !err.contains("[package]") && !err.contains("bomcad-compliance"),
                "{label} LEAKED local Cargo.toml content in error: {err}"
            );
        }
    };

    // 1. validate_well_formed_xml
    for (name, bytes) in [
        ("well_formed param-xxe", xxe_param.as_bytes()),
        ("well_formed billion-laughs", billion_laughs.as_bytes()),
        ("well_formed utf16le", utf16le_xxe.as_slice()),
    ] {
        let out = validate_well_formed_xml(bytes).unwrap();
        assert_no_leak(name, out.valid, &out.errors);
    }

    // 2. canonicalize_xml_c14n MUST reject general-entity XXE and Billion Laughs before spawning xmllint.
    for (name, payload) in [
        ("c14n general-xxe", xxe_general.as_str()),
        ("c14n param-xxe", xxe_param.as_str()),
        ("c14n billion-laughs", billion_laughs),
    ] {
        let err = canonicalize_xml_c14n(payload).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("[XML-Security]"), "{name} expected [XML-Security], got {msg}");
        assert!(
            !msg.contains("[package]") && !msg.contains("bomcad-compliance"),
            "{name} leaked Cargo.toml content: {msg}"
        );
    }

    let dummy_artifact = |format: &str, filename: &str, bytes: &[u8]| ComplianceArtifact {
        format: format.into(),
        mime_type: "application/xml".into(),
        filename: filename.into(),
        content: bytes.to_vec(),
        fiscal_uuid: None,
        digital_signature: None,
        validation: None,
    };

    // 3. DE/EU UBL XSD + Schematron
    let de = DeEuCompliancePack::default();
    let rep_de = de
        .validate_artifact(&dummy_artifact("XRechnung-3.0", "x.xml", xxe_param.as_bytes()))
        .unwrap();
    assert_no_leak("DE XRechnung", rep_de.valid, &rep_de.errors);

    // 4. DE GoBD DTD: reject internal subset, ENTITY, and non-gdpdu external DOCTYPE.
    let gobd_internal_subset = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE DataSet SYSTEM \"gdpdu-01-08-2002.dtd\" [<!ENTITY % f SYSTEM \"{file_uri}\">%f;]>\n<DataSet/>"
    );
    let gobd_foreign_dtd = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE DataSet SYSTEM \"{file_uri}\">\n<DataSet/>"
    );
    for (name, payload) in [
        ("GoBD internal-subset", gobd_internal_subset.as_bytes()),
        ("GoBD foreign-dtd", gobd_foreign_dtd.as_bytes()),
        ("GoBD param-xxe", xxe_param.as_bytes()),
    ] {
        let rep = de.validate_gobd_index_xml(payload).unwrap();
        assert_no_leak(name, rep.valid, &rep.errors);
    }

    // 5. FR Factur-X CII
    let fr = FrFacturXPack::default();
    let rep_fr = fr
        .validate_artifact(&dummy_artifact("Factur-X-EN16931", "fr.xml", xxe_param.as_bytes()))
        .unwrap();
    assert_no_leak("FR Factur-X", rep_fr.valid, &rep_fr.errors);

    // 6. IT FatturaPA
    let it = ItFatturaPaPack::default();
    let rep_it = it
        .validate_artifact(&dummy_artifact("FatturaPA-1.2.2", "it.xml", xxe_param.as_bytes()))
        .unwrap();
    assert_no_leak("IT FatturaPA", rep_it.valid, &rep_it.errors);

    // 7. MX CFDI 4.0
    let mx = MxCfdiPack::default();
    let rep_mx = mx
        .validate_artifact(&dummy_artifact("CFDI-4.0", "mx.xml", xxe_param.as_bytes()))
        .unwrap();
    assert_no_leak("MX CFDI", rep_mx.valid, &rep_mx.errors);
}

#[test]
fn rt2_p8_p1_01_it_fatturapa_fpa12_split_payment_importo_pagamento() {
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

#[test]
fn rt2_p8_p1_02_us_sales_tax_credit_note_nets_filing_return_and_round_trips() {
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

    let mk_us_inv = |id: &str, kind: InvoiceKind, qty: Decimal, state: &str, country: &str| {
        TaxInvoice {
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
        }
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
        .build_filing_return(CompanyCode::from("US01"), "2026-07", &[sale.clone(), cn_pos])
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
    let mut cn_neg_qty = mk_us_inv("US-CN-NEGQTY", InvoiceKind::CreditNote, dec("-1"), "NE", "US");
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
        .build_filing_return(CompanyCode::from("US01"), "2026-07", &[sale.clone(), cn_neg_qty])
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
        .build_filing_return(CompanyCode::from("US01"), "2026-07", &[sale.clone(), cn_signed])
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
    assert!(legacy_rep.valid, "legacy Standard artifact must validate: {legacy_rep:?}");
}

// ============================================================================
// RT-2 Regression Tests: MX CFDI 4.0 Complete Annex 20 Cadena Original + Line-Wrapped Base64
// XMLDSig, and FR DGFiP Alphanumeric VAT Check-Key + FEC Date/Journal Invariants
// ============================================================================

fn wrap_base64_lines(b64: &str, width: usize) -> String {
    let mut out = String::with_capacity(b64.len() + b64.len() / width * 5);
    for (idx, chunk) in b64.as_bytes().chunks(width).enumerate() {
        if idx > 0 {
            out.push_str("\n    ");
        }
        out.push_str(std::str::from_utf8(chunk).unwrap());
    }
    out
}

fn replace_xml_attr_value(xml: &str, attr_name: &str, new_val: &str) -> String {
    let needle = format!("{attr_name}=\"");
    let start = xml.find(&needle).expect("attribute present") + needle.len();
    let end = xml[start..].find('"').expect("closing quote") + start;
    format!("{}{}{}", &xml[..start], new_val, &xml[end..])
}

#[test]
fn rt2_mx_cfdi_complete_annex20_cadena_original_and_line_wrapped_base64_xmldsig() {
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
    let injected_xml = base_xml.replacen(
        "  <cfdi:Emisor ",
        &format!("{rel_block}  <cfdi:Emisor "),
        1,
    );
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
    let pos_ig = rich_cadena.find("|01|06|2026|").expect("InformacionGlobal in cadena");
    let pos_rel = rich_cadena
        .find(&format!("|04|{rel_uuid}|"))
        .expect("CfdiRelacionados in cadena");
    let pos_emisor = rich_cadena.find("|BMM200101AB1|").expect("Emisor in cadena");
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
    let wrapped_dv = format!("\n      {}\n    ", wrap_base64_lines(&cancel_xml[dv_s..dv_e], 20));
    cancel_xml = format!("{}{}{}", &cancel_xml[..dv_s], wrapped_dv, &cancel_xml[dv_e..]);

    // Re-sign <ds:SignedInfo> (with xmlns:ds per sign_enveloped_xmldsig / C14N) over the wrapped <ds:DigestValue>.
    let si_s = cancel_xml.find("<ds:SignedInfo>").unwrap();
    let si_e = cancel_xml[si_s..].find("</ds:SignedInfo>").unwrap() + si_s + "</ds:SignedInfo>".len();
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
    let wrapped_cert = format!("\n    {}\n  ", wrap_base64_lines(&cancel_xml[cert_s..cert_e], 64));
    cancel_xml = format!("{}{}{}", &cancel_xml[..cert_s], wrapped_cert, &cancel_xml[cert_e..]);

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

#[test]
fn rt2_fr_alphanumeric_vat_check_key_and_fec_date_journal_invariants() {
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
        rep_post.errors.iter().any(|e| e.contains("exceeds FEC closing date")),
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

#[test]
fn rt3_p1_07_rt4_p1_6_hostile_decimal_overflow_all_five_validators() {
    let max_str = Decimal::MAX.to_string();

    // 1a. Mexico CFDI 4.0: hostile `Cantidad = 10^18 * ValorUnitario = 10^12` MUST NOT panic!
    {
        let mx_pack = MxCfdiPack::new();
        let inv = TaxInvoice {
            invoice_id: "MX-OVF-001".into(),
            company: CompanyCode::new("MX01"),
            kind: InvoiceKind::Standard,
            series: "A".into(),
            folio: "9901".into(),
            issue_datetime: dt(2026, 6, 15, 12, 0, 0),
            due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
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
                part_id: PartId::new("P-MX-OVF"),
                description: "Industrial Motor".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("41111900".into()),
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
        let art = mx_pack.generate_einvoice(&inv).unwrap();
        let xml = String::from_utf8(art.content.clone()).unwrap();
        let hostile_xml = xml
            .replacen("Cantidad=\"1\"", "Cantidad=\"1000000000000000000\"", 1)
            .replacen("Cantidad=\"1.00\"", "Cantidad=\"1000000000000000000\"", 1)
            .replacen("ValorUnitario=\"100.00\"", "ValorUnitario=\"1000000000000\"", 1)
            .replacen("SubTotal=\"100.00\"", &format!("SubTotal=\"{max_str}\""), 1)
            .replacen("Total=\"116.00\"", &format!("Total=\"{max_str}\""), 1);
        assert_ne!(hostile_xml, xml, "MX CFDI hostile XML substitution must apply");
        let rep = mx_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_xml.into_bytes(),
                ..art
            })
            .expect("hostile MX CFDI overflow must return Ok(ValidationReport) without panic");
        assert!(!rep.valid, "hostile MX CFDI overflow MUST return valid=false");
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for MX CFDI, got {:?}",
            rep.errors
        );
    }

    // 1b. Mexico Pagos 2.0: hostile `ImpPagado / EquivalenciaDR` (`10^25 / 0.0000000001`) MUST NOT panic!
    {
        let mx_pack = MxCfdiPack::new();
        let pagos_req = CfdiPaymentSupplementRequest {
            receipt_id: "MX-PAGO-OVF".into(),
            series: "P".into(),
            folio: "9902".into(),
            issue_datetime: dt(2026, 6, 20, 10, 0, 0),
            seller: mx_seller(),
            buyer: mx_buyer(),
            payments: vec![Pagos20PaymentEntry {
                fecha_pago: dt(2026, 6, 20, 9, 30, 0),
                forma_de_pago_p: "03".into(),
                moneda_p: Currency::MXN,
                tipo_cambio_p: None,
                monto: dec("1160.00"),
                num_operacion: None,
                rfc_emisor_cta_ord: None,
                nom_banco_ord_ext: None,
                cta_ordenante: None,
                rfc_emisor_cta_ben: None,
                cta_beneficiario: None,
                doctos_relacionados: vec![Pagos20RelatedDocument {
                    id_documento: "11111111-2222-4333-8444-555555555555".into(),
                    serie: Some("F".into()),
                    folio: Some("7701".into()),
                    moneda_dr: Currency::USD,
                    equivalencia_dr: Some(dec("0.05")),
                    num_parcialidad: 1,
                    imp_saldo_ant: dec("58.00"),
                    imp_pagado: dec("58.00"),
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
        let art = mx_pack.generate_pagos20_cfdi(&pagos_req).unwrap();
        let xml = String::from_utf8(art.content.clone()).unwrap();
        let hostile_pagos = xml
            .replacen(
                "ImpPagado=\"58.00\"",
                "ImpPagado=\"10000000000000000000000000\"",
                1,
            )
            .replacen("EquivalenciaDR=\"0.050000\"", "EquivalenciaDR=\"0.0000000001\"", 1)
            .replacen("EquivalenciaDR=\"0.05\"", "EquivalenciaDR=\"0.0000000001\"", 1);
        assert!(
            hostile_pagos.contains("EquivalenciaDR=\"0.0000000001\""),
            "Pagos 2.0 EquivalenciaDR substitution must apply in XML: {xml}"
        );
        let rep = mx_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_pagos.into_bytes(),
                ..art
            })
            .expect("hostile MX Pagos 2.0 division overflow must not panic");
        assert!(!rep.valid, "hostile MX Pagos 2.0 overflow MUST return valid=false");
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for MX Pagos 2.0, got {:?}",
            rep.errors
        );
    }

    // 2a. France DGFiP FEC: `Decimal::MAX + 1` in same `EcritureNum` MUST return valid=false without panic!
    {
        let header = FEC_HEADERS.join("|");
        let fec_ovf = format!(
            "{header}\n\
             VE|Journal Ventes|VE-2026-0001|20260615|411000|Clients|C01|Client SAS|FAC-1|20260615|Vente|{max_str}|0,00|||20260615||\n\
             VE|Journal Ventes|VE-2026-0001|20260615|411000|Clients|C01|Client SAS|FAC-1|20260615|Vente|1,00|0,00|||20260615||\n\
             VE|Journal Ventes|VE-2026-0001|20260615|707000|Ventes|||FAC-1|20260615|Vente|0,00|{max_str}|||20260615||\n"
        );
        let rep = validate_fec_export("732829320FEC20261231.txt", &fec_ovf);
        assert!(!rep.valid, "hostile FEC Decimal::MAX + 1 MUST return valid=false");
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for FR FEC, got {:?}",
            rep.errors
        );
    }

    // 2b. France Factur-X CII XML: hostile `BasisAmount = Decimal::MAX * RateApplicablePercent = 200000`
    //     and `TaxBasisTotalAmount + TaxTotalAmount` overflow MUST return valid=false without panic!
    {
        let fr_pack = FrFacturXPack::default();
        let inv = TaxInvoice {
            invoice_id: "FR-OVF-001".into(),
            company: CompanyCode::new("FR01"),
            kind: InvoiceKind::Standard,
            series: "FA".into(),
            folio: "9901".into(),
            issue_datetime: dt(2026, 6, 15, 10, 0, 0),
            due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
            currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            seller: fr_seller(),
            buyer: fr_buyer(),
            payment_terms: "30 jours".into(),
            payment_method: "SEPA".into(),
            payment_form: "58".into(),
            buyer_reference: Some("PO-FR-OVF".into()),
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("P-FR-OVF"),
                description: "Capteur".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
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
            reference_po: Some("PO-FR-OVF".into()),
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        let art = fr_pack.generate_einvoice(&inv).unwrap();
        let xml = String::from_utf8(art.content.clone()).unwrap();
        let hostile_cii = xml
            .replacen(
                "<ram:BasisAmount>100.00</ram:BasisAmount>",
                &format!("<ram:BasisAmount>{max_str}</ram:BasisAmount>"),
                1,
            )
            .replacen(
                "<ram:RateApplicablePercent>20.00</ram:RateApplicablePercent>",
                "<ram:RateApplicablePercent>200000</ram:RateApplicablePercent>",
                1,
            )
            .replacen(
                "<ram:TaxBasisTotalAmount>100.00</ram:TaxBasisTotalAmount>",
                &format!("<ram:TaxBasisTotalAmount>{max_str}</ram:TaxBasisTotalAmount>"),
                1,
            );
        assert_ne!(hostile_cii, xml, "FR CII hostile XML substitution must apply");
        let rep = fr_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_cii.into_bytes(),
                ..art
            })
            .expect("hostile FR Factur-X overflow must not panic");
        assert!(!rep.valid, "hostile FR Factur-X overflow MUST return valid=false");
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for FR Factur-X, got {:?}",
            rep.errors
        );
    }

    // 3. Germany / EU UBL (`de_eu`): hostile `10^28 * 19` in TaxSubtotal MUST return valid=false without panic!
    {
        let de_pack = DeEuCompliancePack::default();
        let inv = TaxInvoice {
            invoice_id: "DE-OVF-001".into(),
            company: CompanyCode::new("DE01"),
            kind: InvoiceKind::Standard,
            series: "RE".into(),
            folio: "9901".into(),
            issue_datetime: dt(2026, 6, 15, 10, 0, 0),
            due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
            currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            seller: PartyTaxInfo {
                legal_name: "BOMCAD Deutschland GmbH".into(),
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
            },
            buyer: de_buyer(),
            payment_terms: "30 Tage netto".into(),
            payment_method: "SEPA".into(),
            payment_form: "58".into(),
            buyer_reference: Some("991-12345-67".into()),
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("P-DE-OVF"),
                description: "Ventilblock".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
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
            reference_po: Some("PO-DE-OVF".into()),
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        let art = de_pack.generate_einvoice(&inv).unwrap();
        let xml = String::from_utf8(art.content.clone()).unwrap();
        let hostile_ubl = xml.replacen(
            "<cbc:TaxableAmount currencyID=\"EUR\">100.00</cbc:TaxableAmount>",
            "<cbc:TaxableAmount currencyID=\"EUR\">10000000000000000000000000000</cbc:TaxableAmount>",
            1,
        );
        assert_ne!(hostile_ubl, xml, "DE UBL hostile XML substitution must apply");
        let rep = de_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_ubl.into_bytes(),
                ..art
            })
            .expect("hostile DE UBL 10^28 * 19 overflow must not panic");
        assert!(!rep.valid, "hostile DE UBL overflow MUST return valid=false");
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for DE UBL, got {:?}",
            rep.errors
        );
    }

    // 4. Italy FatturaPA (`it_fatturapa`): hostile `Quantita = 10^20 * PrezzoUnitario = 10^20` +
    //    `ImponibileImporto = Decimal::MAX` overflow MUST return valid=false without panic!
    {
        let it_pack = ItFatturaPaPack::default();
        let inv = TaxInvoice {
            invoice_id: "IT-OVF-001".into(),
            company: CompanyCode::new("IT01"),
            kind: InvoiceKind::Standard,
            series: "FT".into(),
            folio: "9901".into(),
            issue_datetime: dt(2026, 6, 15, 10, 0, 0),
            due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
            currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            seller: it_seller(),
            buyer: it_buyer(),
            payment_terms: "30 gg".into(),
            payment_method: "Bonifico".into(),
            payment_form: "MP05".into(),
            buyer_reference: None,
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("P-IT-OVF"),
                description: "Pompa idraulica".into(),
                quantity: dec("1"),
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
            reference_po: None,
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        let art = it_pack.generate_einvoice(&inv).unwrap();
        let xml = String::from_utf8(art.content.clone()).unwrap();
        let hostile_it = xml
            .replacen("<Quantita>1.00</Quantita>", "<Quantita>100000000000000000000</Quantita>", 1)
            .replacen(
                "<PrezzoUnitario>100.00</PrezzoUnitario>",
                "<PrezzoUnitario>100000000000000000000</PrezzoUnitario>",
                1,
            )
            .replacen(
                "<ImponibileImporto>100.00</ImponibileImporto>",
                &format!("<ImponibileImporto>{max_str}</ImponibileImporto>"),
                1,
            );
        assert_ne!(hostile_it, xml, "IT FatturaPA hostile XML substitution must apply");
        let rep = it_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_it.into_bytes(),
                ..art
            })
            .expect("hostile IT FatturaPA overflow must not panic");
        assert!(!rep.valid, "hostile IT FatturaPA overflow MUST return valid=false");
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for IT FatturaPA, got {:?}",
            rep.errors
        );
    }

    // 5. US Sales Tax (`us_tax`): hostile `subtotal = Decimal::MAX + tax_total = 1` +
    //    `taxable_base = Decimal::MAX * rate = 10` + `breakdown_sum` overflow MUST return valid=false without panic!
    {
        let us_pack = UsSalesTaxPack::new(
            NexusConfig::default(),
            UsRateTable::with_default_hubs(),
        );
        let inv = TaxInvoice {
            invoice_id: "US-OVF-001".into(),
            company: CompanyCode::new("US01"),
            kind: InvoiceKind::Standard,
            series: "INV".into(),
            folio: "9901".into(),
            issue_datetime: dt(2026, 6, 15, 10, 0, 0),
            due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            seller: PartyTaxInfo {
                legal_name: "BOMCAD Manufacturing Inc.".into(),
                tax_id: "12-3456789".into(),
                country_iso2: "US".into(),
                postal_code: "68102".into(),
                state: "NE".into(),
                city: "Omaha".into(),
                street: "100 Farnam St".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            buyer: us_buyer(),
            payment_terms: "Net 30".into(),
            payment_method: "ACH".into(),
            payment_form: "30".into(),
            buyer_reference: None,
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("P-US-OVF"),
                description: "Valve Assembly".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "TAXABLE".into(),
                tax_rate: dec("0.07"),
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
        let art = us_pack.generate_einvoice(&inv).unwrap();
        let mut parsed: bomcad_compliance::UsSalesTaxArtifact =
            serde_json::from_slice(&art.content).unwrap();
        parsed.subtotal = Decimal::MAX;
        parsed.tax_total = dec("1.00");
        parsed.grand_total = Decimal::MAX;
        parsed.breakdown = vec![
            bomcad_erp_core::TaxBreakdownLine {
                jurisdiction: "US-NE".into(),
                tax_type: "STATE_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base: Decimal::MAX,
                rate: dec("10"),
                amount: Decimal::MAX,
                reverse_charge: false,
            },
            bomcad_erp_core::TaxBreakdownLine {
                jurisdiction: "US-NE-CITY-Omaha".into(),
                tax_type: "CITY_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base: Decimal::MAX,
                rate: dec("10"),
                amount: Decimal::MAX,
                reverse_charge: false,
            },
        ];
        let hostile_art = ComplianceArtifact {
            content: serde_json::to_vec(&parsed).unwrap(),
            ..art
        };
        let rep = us_pack
            .validate_artifact(&hostile_art)
            .expect("hostile US sales tax overflow must not panic");
        assert!(!rep.valid, "hostile US sales tax overflow MUST return valid=false");
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for US sales tax, got {:?}",
            rep.errors
        );
    }
}
