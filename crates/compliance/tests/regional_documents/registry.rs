use super::*;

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

#[test]
fn xxe_doctype_entity_blocked_across_all_eu_mx_xml_validators() {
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
        assert!(
            msg.contains("[XML-Security]"),
            "{name} expected [XML-Security], got {msg}"
        );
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
        .validate_artifact(&dummy_artifact(
            "XRechnung-3.0",
            "x.xml",
            xxe_param.as_bytes(),
        ))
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
        .validate_artifact(&dummy_artifact(
            "Factur-X-EN16931",
            "fr.xml",
            xxe_param.as_bytes(),
        ))
        .unwrap();
    assert_no_leak("FR Factur-X", rep_fr.valid, &rep_fr.errors);

    // 6. IT FatturaPA
    let it = ItFatturaPaPack::default();
    let rep_it = it
        .validate_artifact(&dummy_artifact(
            "FatturaPA-1.2.2",
            "it.xml",
            xxe_param.as_bytes(),
        ))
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
fn hostile_decimal_overflow_all_five_validators() {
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
            .replacen(
                "ValorUnitario=\"100.00\"",
                "ValorUnitario=\"1000000000000\"",
                1,
            )
            .replacen("SubTotal=\"100.00\"", &format!("SubTotal=\"{max_str}\""), 1)
            .replacen("Total=\"116.00\"", &format!("Total=\"{max_str}\""), 1);
        assert_ne!(
            hostile_xml, xml,
            "MX CFDI hostile XML substitution must apply"
        );
        let rep = mx_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_xml.into_bytes(),
                ..art
            })
            .expect("hostile MX CFDI overflow must return Ok(ValidationReport) without panic");
        assert!(
            !rep.valid,
            "hostile MX CFDI overflow MUST return valid=false"
        );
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
            .replacen(
                "EquivalenciaDR=\"0.050000\"",
                "EquivalenciaDR=\"0.0000000001\"",
                1,
            )
            .replacen(
                "EquivalenciaDR=\"0.05\"",
                "EquivalenciaDR=\"0.0000000001\"",
                1,
            );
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
        assert!(
            !rep.valid,
            "hostile MX Pagos 2.0 overflow MUST return valid=false"
        );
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
        assert!(
            !rep.valid,
            "hostile FEC Decimal::MAX + 1 MUST return valid=false"
        );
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
        assert_ne!(
            hostile_cii, xml,
            "FR CII hostile XML substitution must apply"
        );
        let rep = fr_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_cii.into_bytes(),
                ..art
            })
            .expect("hostile FR Factur-X overflow must not panic");
        assert!(
            !rep.valid,
            "hostile FR Factur-X overflow MUST return valid=false"
        );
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
        assert_ne!(
            hostile_ubl, xml,
            "DE UBL hostile XML substitution must apply"
        );
        let rep = de_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_ubl.into_bytes(),
                ..art
            })
            .expect("hostile DE UBL 10^28 * 19 overflow must not panic");
        assert!(
            !rep.valid,
            "hostile DE UBL overflow MUST return valid=false"
        );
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
            .replacen(
                "<Quantita>1.00</Quantita>",
                "<Quantita>100000000000000000000</Quantita>",
                1,
            )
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
        assert_ne!(
            hostile_it, xml,
            "IT FatturaPA hostile XML substitution must apply"
        );
        let rep = it_pack
            .validate_artifact(&ComplianceArtifact {
                content: hostile_it.into_bytes(),
                ..art
            })
            .expect("hostile IT FatturaPA overflow must not panic");
        assert!(
            !rep.valid,
            "hostile IT FatturaPA overflow MUST return valid=false"
        );
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for IT FatturaPA, got {:?}",
            rep.errors
        );
    }

    // 5. US Sales Tax (`us_tax`): hostile `subtotal = Decimal::MAX + tax_total = 1` +
    //    `taxable_base = Decimal::MAX * rate = 10` + `breakdown_sum` overflow MUST return valid=false without panic!
    {
        let us_pack = UsSalesTaxPack::new(NexusConfig::default(), UsRateTable::with_default_hubs());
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
        assert!(
            !rep.valid,
            "hostile US sales tax overflow MUST return valid=false"
        );
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for US sales tax, got {:?}",
            rep.errors
        );
    }
}
