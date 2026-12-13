use bomcad_compliance_global::{
    BrNfePack, InGstPack, MockNicIrpTransport, MockSefazTransport, NicIrpRegisteredEnvelope,
    RsaX509Credentials, compute_chave_dv, compute_cnpj_with_check_digits,
    compute_gstin_check_char, compute_irn, generate_chave_acesso, indian_financial_year,
    lookup_ibge_state, lookup_in_state, make_valid_gstin, resolve_ibge_municipality,
    sign_rs256_jwt, validate_cnpj, validate_gstin, verify_chave_acesso, verify_nfe_signature,
    verify_rs256_jwt,
};
use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, EInvoiceTransport, InvoiceKind,
    PartId, PartyTaxInfo, TaxInvoice, TaxInvoiceLine, Unit,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde_json::Value;

// ============================================================================
// Test Fixtures
// ============================================================================

fn br_sp_seller() -> PartyTaxInfo {
    let cnpj = compute_cnpj_with_check_digits("112223330001").expect("valid SP CNPJ");
    PartyTaxInfo {
        legal_name: "BOMCAD INDUSTRIA E COMPONENTES BRASIL LTDA".into(),
        tax_id: cnpj, // 11222333000181
        country_iso2: "BR".into(),
        postal_code: "01310-100".into(),
        state: "SP".into(),
        city: "Sao Paulo".into(),
        street: "Avenida Paulista, 1578".into(),
        tax_regime: Some("3".into()),
        email: Some("fiscal@bomcad.com.br".into()),
        electronic_address: Some("110042490114".into()),
        electronic_scheme: Some("IE".into()),
        exemption_certificate: None,
    }
}

fn br_sp_buyer() -> PartyTaxInfo {
    let cnpj = compute_cnpj_with_check_digits("223334440001").expect("valid SP buyer CNPJ");
    PartyTaxInfo {
        legal_name: "PAULISTA ROBOTICA E AUTOMACAO SA".into(),
        tax_id: cnpj,
        country_iso2: "BR".into(),
        postal_code: "13010-111".into(),
        state: "SP".into(),
        city: "Campinas".into(),
        street: "Rua Barao de Jaguara, 901".into(),
        tax_regime: Some("3".into()),
        email: Some("compras@paulistarobotica.com.br".into()),
        electronic_address: Some("244123456118".into()),
        electronic_scheme: Some("IE".into()),
        exemption_certificate: None,
    }
}

fn br_rj_buyer() -> PartyTaxInfo {
    let cnpj = compute_cnpj_with_check_digits("334445550001").expect("valid RJ buyer CNPJ");
    PartyTaxInfo {
        legal_name: "CARIOCA SISTEMAS ENERGETICOS LTDA".into(),
        tax_id: cnpj,
        country_iso2: "BR".into(),
        postal_code: "20040-002".into(),
        state: "RJ".into(),
        city: "Rio de Janeiro".into(),
        street: "Avenida Rio Branco, 156".into(),
        tax_regime: Some("3".into()),
        email: Some("nfe@cariocaenergia.com.br".into()),
        electronic_address: Some("77123456".into()),
        electronic_scheme: Some("IE".into()),
        exemption_certificate: None,
    }
}

fn br_ba_buyer() -> PartyTaxInfo {
    let cnpj = compute_cnpj_with_check_digits("445556660001").expect("valid BA buyer CNPJ");
    PartyTaxInfo {
        legal_name: "BAHIA EQUIPAMENTOS INDUSTRIAIS SA".into(),
        tax_id: cnpj,
        country_iso2: "BR".into(),
        postal_code: "40020-000".into(),
        state: "BA".into(),
        city: "Salvador".into(),
        street: "Avenida Sete de Setembro, 420".into(),
        tax_regime: Some("3".into()),
        email: Some("fiscal@bahiaequip.com.br".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn us_export_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "VOLTTRACK POWERTRAIN SYSTEMS INC".into(),
        tax_id: "US-EIN-84-2910441".into(),
        country_iso2: "US".into(),
        postal_code: "48226".into(),
        state: "MI".into(),
        city: "Detroit".into(),
        street: "1000 Woodward Ave, 500".into(),
        tax_regime: None,
        email: Some("ap@volttrack.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn make_br_invoice(
    invoice_id: &str,
    folio: &str,
    buyer: PartyTaxInfo,
    export_code: Option<&str>,
) -> TaxInvoice {
    let brl = Currency::new("BRL").expect("BRL currency");
    let issue_dt = Utc.with_ymd_and_hms(2026, 12, 12, 15, 30, 0).unwrap();
    TaxInvoice {
        invoice_id: invoice_id.into(),
        company: CompanyCode::new("BR01"),
        series: "1".into(),
        folio: folio.into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: NaiveDate::from_ymd_opt(2027, 1, 11).unwrap(),
        currency: brl,
        fx_rate_to_functional: Decimal::ONE,
        seller: br_sp_seller(),
        buyer,
        payment_terms: "30 dias boleto bancario".into(),
        payment_method: "BOLETO".into(),
        payment_form: "15".into(),
        buyer_reference: Some("PO-BR-2026-0091".into()),
        export_code: export_code.map(str::to_string),
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("VT-BMS-400V"),
                description: "Modulo Controlador BMS 400V Industrial".into(),
                quantity: Decimal::from(4),
                unit: Unit::Ea,
                unit_price: Decimal::new(250000, 2), // R$ 2,500.00
                line_total: Decimal::ZERO,
                commodity_code: Some("85371090".into()),
                tax_category: String::new(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("VT-HARN-HV"),
                description: "Chicote de Alta Tensao Blindado 3m".into(),
                quantity: Decimal::from(10),
                unit: Unit::Ea,
                unit_price: Decimal::new(45000, 2), // R$ 450.00
                line_total: Decimal::ZERO,
                commodity_code: Some("85444200".into()),
                tax_category: String::new(),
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
        reference_po: Some("PO-BR-2026-0091".into()),
        reference_so: Some("SO-BR-2026-0042".into()),
        wbs_id: None,
        partner_company: None,
    }
}

fn in_ka_seller() -> PartyTaxInfo {
    let gstin = make_valid_gstin("29AABCB1234F1Z").expect("valid KA GSTIN");
    PartyTaxInfo {
        legal_name: "BOMCAD PRECISION MANUFACTURING INDIA PRIVATE LIMITED".into(),
        tax_id: gstin,
        country_iso2: "IN".into(),
        postal_code: "560058".into(),
        state: "29".into(),
        city: "Bengaluru".into(),
        street: "Plot 42 Peenya Industrial Area Phase II".into(),
        tax_regime: Some("REGULAR".into()),
        email: Some("gst@bomcad.in".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn in_ka_buyer() -> PartyTaxInfo {
    let gstin = make_valid_gstin("29AACCV5678K1Z").expect("valid KA buyer GSTIN");
    PartyTaxInfo {
        legal_name: "DECCAN EV DRIVETRAIN SYSTEMS PRIVATE LIMITED".into(),
        tax_id: gstin,
        country_iso2: "IN".into(),
        postal_code: "560099".into(),
        state: "Karnataka".into(),
        city: "Bengaluru".into(),
        street: "18 Electronic City Phase 1".into(),
        tax_regime: Some("REGULAR".into()),
        email: Some("ap@deccanev.in".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn in_mh_buyer() -> PartyTaxInfo {
    let gstin = make_valid_gstin("27AADCM9012H1Z").expect("valid MH buyer GSTIN");
    PartyTaxInfo {
        legal_name: "SAHYADRI INDUSTRIAL AUTOMATION LIMITED".into(),
        tax_id: gstin,
        country_iso2: "IN".into(),
        postal_code: "411019".into(),
        state: "MH".into(),
        city: "Pune".into(),
        street: "MIDC Chinchwad Industrial Estate Block D".into(),
        tax_regime: Some("REGULAR".into()),
        email: Some("accounts@sahyadriauto.in".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn de_export_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "MUNCHEN ANTRIEBSTECHNIK GMBH".into(),
        tax_id: "DE299887766".into(),
        country_iso2: "DE".into(),
        postal_code: "80333".into(),
        state: "BY".into(),
        city: "Munich".into(),
        street: "Brienner Strasse 45".into(),
        tax_regime: None,
        email: Some("einkauf@muenchen-antrieb.de".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn make_in_invoice(
    invoice_id: &str,
    folio: &str,
    currency_code: &str,
    buyer: PartyTaxInfo,
    export_code: Option<&str>,
) -> TaxInvoice {
    let ccy = Currency::new(currency_code).expect("valid currency");
    let issue_dt = Utc.with_ymd_and_hms(2026, 12, 12, 10, 0, 0).unwrap();
    TaxInvoice {
        invoice_id: invoice_id.into(),
        company: CompanyCode::new("IN01"),
        series: "INV26".into(),
        folio: folio.into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: NaiveDate::from_ymd_opt(2027, 1, 11).unwrap(),
        currency: ccy,
        fx_rate_to_functional: Decimal::ONE,
        seller: in_ka_seller(),
        buyer,
        payment_terms: "Net 30 NEFT/RTGS".into(),
        payment_method: "RTGS".into(),
        payment_form: "30".into(),
        buyer_reference: Some("PO-IN-2026-771".into()),
        export_code: export_code.map(str::to_string),
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("IN-INV-800V"),
                description: "SiC Traction Inverter Assembly 800V".into(),
                quantity: Decimal::from(2),
                unit: Unit::Ea,
                unit_price: Decimal::new(7500000, 2), // 75,000.00
                line_total: Decimal::ZERO,
                commodity_code: Some("85044090".into()),
                tax_category: String::new(),
                tax_rate: Decimal::new(18, 2),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("IN-BUS-CU"),
                description: "Laminated Copper Busbar Kit".into(),
                quantity: Decimal::from(5),
                unit: Unit::Set,
                unit_price: Decimal::new(1000000, 2), // 10,000.00
                line_total: Decimal::ZERO,
                commodity_code: Some("85371000".into()),
                tax_category: String::new(),
                tax_rate: Decimal::new(18, 2),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-IN-2026-771".into()),
        reference_so: Some("SO-IN-2026-308".into()),
        wbs_id: None,
        partner_company: None,
    }
}

// ============================================================================
// Brazil SEFAZ NF-e 4.00 Tests
// ============================================================================

#[test]
fn br_cnpj_ibge_and_chave_acesso_validators() {
    // Known valid Brazilian CNPJ: 11.222.333/0001-81
    assert_eq!(validate_cnpj("11.222.333/0001-81").unwrap(), "11222333000181");
    assert_eq!(validate_cnpj("11222333000181").unwrap(), "11222333000181");
    assert!(validate_cnpj("11222333000182").is_err(), "corrupted CNPJ check digit must fail");
    assert!(validate_cnpj("11111111111111").is_err(), "repeated-digit CNPJ must fail");
    assert!(validate_cnpj("12345").is_err(), "short CNPJ must fail");

    // IBGE state & municipality codes
    assert_eq!(lookup_ibge_state("SP").unwrap().cuf, "35");
    assert_eq!(lookup_ibge_state("RJ").unwrap().cuf, "33");
    assert_eq!(lookup_ibge_state("PR").unwrap().cuf, "41");
    assert_eq!(resolve_ibge_municipality("SP", "São Paulo").unwrap().0, "3550308");
    assert_eq!(resolve_ibge_municipality("RJ", "Rio de Janeiro").unwrap().0, "3304557");
    assert_eq!(resolve_ibge_municipality("PR", "Curitiba").unwrap().0, "4106902");

    // 44-digit Chave de Acesso mod-11 check digit
    let (chave, parts) = generate_chave_acesso(
        "35",
        "2612",
        "11222333000181",
        "55",
        1,
        42,
        1,
        "12345678",
    )
    .expect("chave generation");
    assert_eq!(chave.len(), 44);
    assert_eq!(&chave[0..2], "35");
    assert_eq!(&chave[2..6], "2612");
    assert_eq!(&chave[6..20], "11222333000181");
    assert_eq!(&chave[20..22], "55");
    assert_eq!(&chave[22..25], "001");
    assert_eq!(&chave[25..34], "000000042");
    assert_eq!(&chave[34..35], "1");
    assert_eq!(&chave[35..43], "12345678");
    assert_eq!(compute_chave_dv(&chave[..43]).unwrap(), parts.cdv);
    assert!(verify_chave_acesso(&chave).is_ok());

    // Tamper the check digit
    let wrong_dv = (parts.cdv + 1) % 10;
    let bad_chave = format!("{}{}", &chave[..43], wrong_dv);
    assert!(verify_chave_acesso(&bad_chave).is_err());
}

#[test]
fn br_nfe_intrastate_sp_cfop_5101_real_xsd_signature_and_sefaz_auth() {
    let pack = BrNfePack::new();
    assert_eq!(pack.jurisdiction_code(), "BR");

    let mut inv = make_br_invoice("BR-SP-0001", "1001", br_sp_buyer(), None);
    let calc = pack.calculate_tax(&mut inv).expect("BR SP intra-state tax");

    // Subtotal = 4*2500 + 10*450 = 14,500.00 BRL
    assert_eq!(inv.subtotal, Decimal::new(1450000, 2));
    // ICMS 18% = 2,610.00; IPI 5% = 725.00; PIS 1.65% = 239.25; COFINS 7.60% = 1,102.00
    // Total taxes (vTotTrib) = 4,676.25; vNF = vProd + vIPI = 15,225.00
    assert_eq!(inv.tax_total, Decimal::new(467625, 2));
    assert_eq!(inv.grand_total, Decimal::new(1522500, 2));
    assert_eq!(calc.breakdown.len(), 4);
    assert_eq!(calc.breakdown[0].tax_type, "ICMS");
    assert_eq!(calc.breakdown[0].rate, Decimal::new(18, 2));
    assert_eq!(calc.breakdown[0].amount, Decimal::new(261000, 2));
    assert_eq!(calc.breakdown[1].tax_type, "IPI");
    assert_eq!(calc.breakdown[1].amount, Decimal::new(72500, 2));
    assert_eq!(calc.breakdown[2].tax_type, "PIS");
    assert_eq!(calc.breakdown[2].amount, Decimal::new(23925, 2));
    assert_eq!(calc.breakdown[3].tax_type, "COFINS");
    assert_eq!(calc.breakdown[3].amount, Decimal::new(110200, 2));

    // Generate NF-e 4.00 XML and verify offline via real xmllint + OpenSSL XMLDSig
    let artifact = pack.generate_einvoice(&inv).expect("generate BR SP NF-e");
    let report = artifact.validation.as_ref().expect("validation report");
    assert!(report.valid, "BR SP NF-e XSD/XMLDSig errors: {:?}", report.errors);

    let xml = std::str::from_utf8(&artifact.content).unwrap();
    assert!(xml.contains("<CFOP>5101</CFOP>"));
    assert!(xml.contains("<idDest>1</idDest>"));
    assert!(xml.contains("<pICMS>18.00</pICMS>"));
    assert!(xml.contains("<vICMS>2610.00</vICMS>"));
    assert!(xml.contains("<vIPI>725.00</vIPI>"));
    assert!(xml.contains("<vPIS>239.25</vPIS>"));
    assert!(xml.contains("<vCOFINS>1102.00</vCOFINS>"));
    assert!(xml.contains("<vNF>15225.00</vNF>"));
    assert!(xml.contains("<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">"));
    assert!(verify_nfe_signature(xml).unwrap(), "XMLDSig signature must verify via OpenSSL");

    let chave = artifact
        .fiscal_uuid
        .clone()
        .expect("44-digit chave");
    assert_eq!(chave.len(), 44);
    assert!(verify_chave_acesso(&chave).is_ok());

    // Authorize via MockSefazTransport -> `<nfeProc>` with `cStat=100` & 15-digit `nProt`
    let sefaz = MockSefazTransport::new();
    let authorized = sefaz.submit(artifact).expect("SEFAZ authorization");
    assert_eq!(authorized.format, "br-nfe-4.00-proc-xml");

    let proc_xml = std::str::from_utf8(&authorized.content).unwrap();
    assert!(proc_xml.contains("<nfeProc versao=\"4.00\""));
    assert!(proc_xml.contains("<cStat>100</cStat>"));
    assert!(proc_xml.contains("<xMotivo>Autorizado o uso da NF-e</xMotivo>"));
    assert!(proc_xml.contains(&format!("<chNFe>{chave}</chNFe>")));

    let proc_report = pack.validate_artifact(&authorized).expect("validate nfeProc");
    assert!(proc_report.valid, "nfeProc validation errors: {:?}", proc_report.errors);
    assert!(verify_nfe_signature(proc_xml).unwrap());
}

#[test]
fn br_nfe_interstate_sp_to_rj_cfop_6101_and_sp_to_ba_7pct() {
    let pack = BrNfePack::new();

    // 1. SP -> RJ (South/Southeast -> South/Southeast): CFOP 6101, ICMS 12%
    let mut inv_rj = make_br_invoice("BR-SPRJ-0002", "1002", br_rj_buyer(), None);
    let calc_rj = pack.calculate_tax(&mut inv_rj).expect("SP->RJ tax");
    assert_eq!(calc_rj.breakdown[0].rate, Decimal::new(12, 2));
    assert_eq!(calc_rj.breakdown[0].amount, Decimal::new(174000, 2)); // 14,500 * 12% = 1,740.00

    let art_rj = pack.generate_einvoice(&inv_rj).expect("generate SP->RJ NF-e");
    let rep_rj = art_rj.validation.as_ref().unwrap();
    assert!(rep_rj.valid, "SP->RJ NF-e errors: {:?}", rep_rj.errors);
    let xml_rj = std::str::from_utf8(&art_rj.content).unwrap();
    assert!(xml_rj.contains("<CFOP>6101</CFOP>"));
    assert!(xml_rj.contains("<idDest>2</idDest>"));
    assert!(xml_rj.contains("<pICMS>12.00</pICMS>"));
    assert!(verify_nfe_signature(xml_rj).unwrap());

    let auth_rj = MockSefazTransport::new().submit(art_rj).expect("SEFAZ auth SP->RJ");
    assert!(pack.validate_artifact(&auth_rj).unwrap().valid);

    // 2. SP -> BA (Southeast -> Northeast): CFOP 6101, ICMS 7%
    let mut inv_ba = make_br_invoice("BR-SPBA-0003", "1003", br_ba_buyer(), None);
    let calc_ba = pack.calculate_tax(&mut inv_ba).expect("SP->BA tax");
    assert_eq!(calc_ba.breakdown[0].rate, Decimal::new(7, 2));
    assert_eq!(calc_ba.breakdown[0].amount, Decimal::new(101500, 2)); // 14,500 * 7% = 1,015.00

    let art_ba = pack.generate_einvoice(&inv_ba).expect("generate SP->BA NF-e");
    let rep_ba = art_ba.validation.as_ref().unwrap();
    assert!(rep_ba.valid, "SP->BA NF-e errors: {:?}", rep_ba.errors);
    let xml_ba = std::str::from_utf8(&art_ba.content).unwrap();
    assert!(xml_ba.contains("<CFOP>6101</CFOP>"));
    assert!(xml_ba.contains("<pICMS>7.00</pICMS>"));
}

#[test]
fn br_nfe_export_cfop_7101_real_xsd_signature_and_sefaz_auth() {
    let pack = BrNfePack::new();
    let mut inv = make_br_invoice("BR-EXP-0004", "1004", us_export_buyer(), Some("02"));
    let calc = pack.calculate_tax(&mut inv).expect("BR export tax");

    assert_eq!(inv.subtotal, Decimal::new(1450000, 2));
    assert_eq!(inv.tax_total, Decimal::ZERO);
    assert_eq!(inv.grand_total, Decimal::new(1450000, 2));
    assert!(calc.exempt_reason.is_some());

    let art = pack.generate_einvoice(&inv).expect("generate BR export NF-e");
    let rep = art.validation.as_ref().unwrap();
    assert!(rep.valid, "BR export NF-e errors: {:?}", rep.errors);

    let xml = std::str::from_utf8(&art.content).unwrap();
    assert!(xml.contains("<CFOP>7101</CFOP>"));
    assert!(xml.contains("<idDest>3</idDest>"));
    assert!(xml.contains("<idEstrangeiro>"));
    assert!(xml.contains("<UF>EX</UF>"));
    assert!(xml.contains("<cMun>9999999</cMun>"));
    assert!(xml.contains("<cPais>2496</cPais>"));
    assert!(xml.contains("<ICMS40><orig>0</orig><CST>41</CST></ICMS40>"));
    assert!(xml.contains("<IPINT><CST>55</CST></IPINT>"));
    assert!(xml.contains("<PISNT><CST>08</CST></PISNT>"));
    assert!(xml.contains("<COFINSNT><CST>08</CST></COFINSNT>"));
    assert!(xml.contains("<exporta><UFSaidaPais>SP</UFSaidaPais>"));
    assert!(verify_nfe_signature(xml).unwrap());

    let auth = MockSefazTransport::new().submit(art).expect("SEFAZ auth export");
    let auth_rep = pack.validate_artifact(&auth).unwrap();
    assert!(auth_rep.valid, "export nfeProc errors: {:?}", auth_rep.errors);
}

#[test]
fn br_nfe_negative_tamper_tests() {
    let pack = BrNfePack::new();
    let sefaz = MockSefazTransport::new();
    let inv = make_br_invoice("BR-TAMP-0005", "1005", br_sp_buyer(), None);
    let art = pack.generate_einvoice(&inv).expect("generate baseline BR NF-e");
    let orig_xml = std::str::from_utf8(&art.content).unwrap().to_string();

    // 1. Bad XML tag violates official SEFAZ XSD (`xmllint --nonet --schema nfe_v4.00.xsd`)
    let mut bad_tag_art = art.clone();
    bad_tag_art.content = orig_xml
        .replacen("</infAdic>", "<illegalTag>tampered</illegalTag></infAdic>", 1)
        .into_bytes();
    let bad_tag_rep = pack.validate_artifact(&bad_tag_art).unwrap();
    assert!(!bad_tag_rep.valid);
    assert!(
        bad_tag_rep.errors.iter().any(|e| e.contains("[SEFAZ-XSD]")),
        "expected SEFAZ-XSD error, got {:?}",
        bad_tag_rep.errors
    );
    assert!(sefaz.submit(bad_tag_art).is_err());

    // 2. Corrupted `<SignatureValue>` fails OpenSSL RSA verification
    let mut bad_sig_art = art.clone();
    let sig_start = orig_xml.find("<SignatureValue>").unwrap() + "<SignatureValue>".len();
    let mut tampered_sig_xml = orig_xml.clone();
    let flipped = if &tampered_sig_xml[sig_start..sig_start + 1] == "A" {
        "B"
    } else {
        "A"
    };
    tampered_sig_xml.replace_range(sig_start..sig_start + 1, flipped);
    assert!(
        !verify_nfe_signature(&tampered_sig_xml).unwrap(),
        "corrupted SignatureValue must fail OpenSSL verify"
    );
    bad_sig_art.content = tampered_sig_xml.into_bytes();
    let bad_sig_rep = pack.validate_artifact(&bad_sig_art).unwrap();
    assert!(!bad_sig_rep.valid);
    assert!(
        bad_sig_rep.errors.iter().any(|e| e.contains("[XMLDSig]")),
        "expected XMLDSig error, got {:?}",
        bad_sig_rep.errors
    );
    assert!(sefaz.submit(bad_sig_art).is_err());

    // 3. Payload modification inside `<infNFe>` breaks XMLDSig digest & math
    let mut bad_payload_art = art.clone();
    bad_payload_art.content = orig_xml
        .replacen("<vProd>10000.00</vProd>", "<vProd>10000.01</vProd>", 1)
        .into_bytes();
    assert!(!verify_nfe_signature(std::str::from_utf8(&bad_payload_art.content).unwrap()).unwrap());
    let bad_payload_rep = pack.validate_artifact(&bad_payload_art).unwrap();
    assert!(!bad_payload_rep.valid);
    assert!(bad_payload_rep.errors.iter().any(|e| e.contains("[XMLDSig]")));

    // 4. Wrong mod-11 check digit in Chave de Acesso (`Id="NFe..."`)
    let chave = art.fiscal_uuid.as_deref().unwrap();
    let old_dv = chave.as_bytes()[43] - b'0';
    let wrong_dv = (old_dv + 1) % 10;
    let bad_chave = format!("{}{}", &chave[..43], wrong_dv);
    let mut bad_dv_art = art.clone();
    bad_dv_art.content = orig_xml.replace(chave, &bad_chave).into_bytes();
    let bad_dv_rep = pack.validate_artifact(&bad_dv_art).unwrap();
    assert!(!bad_dv_rep.valid);
    assert!(
        bad_dv_rep.errors.iter().any(|e| e.contains("[ChaveAcesso]")),
        "expected ChaveAcesso mod-11 error, got {:?}",
        bad_dv_rep.errors
    );
}

// ============================================================================
// India NIC GST e-Invoice v1.1 Tests
// ============================================================================

#[test]
fn in_gstin_mod36_and_state_code_validation() {
    assert_eq!(lookup_in_state("29").unwrap().name, "Karnataka");
    assert_eq!(lookup_in_state("27").unwrap().name, "Maharashtra");
    assert_eq!(lookup_in_state("07").unwrap().name, "Delhi");
    assert_eq!(lookup_in_state("33").unwrap().name, "Tamil Nadu");

    let ka = make_valid_gstin("29AABCV1234F1Z").unwrap();
    let mh = make_valid_gstin("27AACCT9876M1Z").unwrap();
    let dl = make_valid_gstin("07AAACD4321E1Z").unwrap();
    let tn = make_valid_gstin("33AABCT5555P1Z").unwrap();
    assert_eq!(ka.len(), 15);
    assert!(validate_gstin(&ka).is_ok());
    assert!(validate_gstin(&mh).is_ok());
    assert!(validate_gstin(&dl).is_ok());
    assert!(validate_gstin(&tn).is_ok());

    // Flip mod-36 check character
    let bad_check = if ka.ends_with('0') { '1' } else { '0' };
    let bad_ka = format!("{}{}", &ka[..14], bad_check);
    assert!(validate_gstin(&bad_ka).is_err(), "bad mod-36 check char must fail");

    // Malformed PAN & bad state code
    assert!(validate_gstin("2912345678901Z5").is_err());
    assert!(validate_gstin("99AABCV1234F1Z5").is_err());
}

#[test]
fn in_gst_intrastate_karnataka_cgst_sgst_real_schema_irn_and_rs256_jwt() {
    let pack = InGstPack::new();
    assert_eq!(pack.jurisdiction_code(), "IN");

    let mut inv = make_in_invoice("IN-KA-0001", "0001", "INR", in_ka_buyer(), None);
    let calc = pack.calculate_tax(&mut inv).expect("IN KA intra-state GST");

    // Subtotal = 2*75,000 + 5*10,000 = 200,000.00 INR
    // Intra-state 18% => CGST 9% = 18,000.00 + SGST 9% = 18,000.00 => total tax = 36,000.00, grand total = 236,000.00
    assert_eq!(inv.subtotal, Decimal::new(20000000, 2));
    assert_eq!(inv.tax_total, Decimal::new(3600000, 2));
    assert_eq!(inv.grand_total, Decimal::new(23600000, 2));
    assert_eq!(calc.breakdown.len(), 2);
    assert_eq!(calc.breakdown[0].tax_type, "CGST");
    assert_eq!(calc.breakdown[0].rate, Decimal::new(9, 2));
    assert_eq!(calc.breakdown[0].amount, Decimal::new(1800000, 2));
    assert_eq!(calc.breakdown[1].tax_type, "SGST");
    assert_eq!(calc.breakdown[1].rate, Decimal::new(9, 2));
    assert_eq!(calc.breakdown[1].amount, Decimal::new(1800000, 2));

    // Generate NIC v1.1 JSON & validate against REAL official NIC v1.1 JSON Schema
    let art = pack.generate_einvoice(&inv).expect("generate IN KA e-Invoice");
    let rep = art.validation.as_ref().unwrap();
    assert!(rep.valid, "IN KA schema validation errors: {:?}", rep.errors);

    let json_doc: Value = serde_json::from_slice(&art.content).unwrap();
    assert_eq!(json_doc["Version"], "1.1");
    assert_eq!(json_doc["TranDtls"]["SupTyp"], "B2B");
    assert_eq!(json_doc["SellerDtls"]["Stcd"], "29");
    assert_eq!(json_doc["BuyerDtls"]["Stcd"], "29");
    assert_eq!(json_doc["ValDtls"]["AssVal"], 200000.0);
    assert_eq!(json_doc["ValDtls"]["CgstVal"], 18000.0);
    assert_eq!(json_doc["ValDtls"]["SgstVal"], 18000.0);
    assert_eq!(json_doc["ValDtls"]["IgstVal"], 0.0);
    assert_eq!(json_doc["ValDtls"]["TotInvVal"], 236000.0);

    // Independently verify IRN = SHA-256(SellerGstin + DocTyp + DocNo + FinYear)
    let expected_fy = indian_financial_year(NaiveDate::from_ymd_opt(2026, 12, 12).unwrap());
    assert_eq!(expected_fy, "2026-27");
    let expected_irn = compute_irn(
        json_doc["SellerDtls"]["Gstin"].as_str().unwrap(),
        "INV",
        json_doc["DocDtls"]["No"].as_str().unwrap(),
        &expected_fy,
    );
    assert_eq!(expected_irn.len(), 64);
    assert_eq!(art.fiscal_uuid.as_deref(), Some(expected_irn.as_str()));

    // Register with MockNicIrpTransport -> real OpenSSL RSA-2048 RS256 SignedInvoice & SignedQRCode JWTs
    let irp = MockNicIrpTransport::new();
    let signed = irp.submit(art).expect("NIC IRP registration");
    assert_eq!(signed.format, "in-gst-einvoice-1.1-irp-signed-json");
    assert!(signed.validation.as_ref().unwrap().valid);

    let signed_str = std::str::from_utf8(&signed.content).unwrap();
    let qr_claims = irp.verify_signed_qr_code(signed_str).expect("RS256 QR JWT verify");
    assert_eq!(qr_claims["Irn"], expected_irn);
    assert_eq!(qr_claims["ItemCnt"], 2);
    assert_eq!(qr_claims["MainHsnCode"], "85044090");

    let inv_claims = irp
        .verify_signed_invoice(signed_str)
        .expect("RS256 SignedInvoice JWT verify");
    assert_eq!(inv_claims["Irn"], expected_irn);

    // Re-validate signed IRP artifact through CompliancePack::validate_artifact
    let signed_rep = pack.validate_artifact(&signed).unwrap();
    assert!(signed_rep.valid, "signed IRP validation errors: {:?}", signed_rep.errors);
}

#[test]
fn in_gst_interstate_karnataka_to_maharashtra_igst_real_schema_and_irp_jwt() {
    let pack = InGstPack::new();
    let mut inv = make_in_invoice("IN-KAMH-0002", "0002", "INR", in_mh_buyer(), None);
    let calc = pack.calculate_tax(&mut inv).expect("IN KA->MH IGST");

    assert_eq!(inv.subtotal, Decimal::new(20000000, 2));
    assert_eq!(inv.tax_total, Decimal::new(3600000, 2)); // 18% IGST
    assert_eq!(inv.grand_total, Decimal::new(23600000, 2));
    assert_eq!(calc.breakdown.len(), 1);
    assert_eq!(calc.breakdown[0].tax_type, "IGST");
    assert_eq!(calc.breakdown[0].rate, Decimal::new(18, 2));
    assert_eq!(calc.breakdown[0].amount, Decimal::new(3600000, 2));

    let art = pack.generate_einvoice(&inv).expect("generate IN KA->MH e-Invoice");
    let rep = art.validation.as_ref().unwrap();
    assert!(rep.valid, "IN KA->MH schema errors: {:?}", rep.errors);

    let json_doc: Value = serde_json::from_slice(&art.content).unwrap();
    assert_eq!(json_doc["TranDtls"]["SupTyp"], "B2B");
    assert_eq!(json_doc["SellerDtls"]["Stcd"], "29");
    assert_eq!(json_doc["BuyerDtls"]["Stcd"], "27");
    assert_eq!(json_doc["BuyerDtls"]["Pos"], "27");
    assert_eq!(json_doc["ValDtls"]["CgstVal"], 0.0);
    assert_eq!(json_doc["ValDtls"]["SgstVal"], 0.0);
    assert_eq!(json_doc["ValDtls"]["IgstVal"], 36000.0);

    let irp = MockNicIrpTransport::new();
    let signed = irp.submit(art).expect("IRP register KA->MH");
    assert!(pack.validate_artifact(&signed).unwrap().valid);
}

#[test]
fn in_gst_export_expwop_zero_tax_real_schema_and_irp_jwt() {
    let pack = InGstPack::new();
    let mut inv = make_in_invoice("IN-EXP-0003", "0003", "EUR", de_export_buyer(), Some("02"));
    let calc = pack.calculate_tax(&mut inv).expect("IN export EXPWOP");

    assert_eq!(inv.subtotal, Decimal::new(20000000, 2));
    assert_eq!(inv.tax_total, Decimal::ZERO);
    assert_eq!(inv.grand_total, Decimal::new(20000000, 2));
    assert!(calc.exempt_reason.is_some());

    let art = pack.generate_einvoice(&inv).expect("generate IN export e-Invoice");
    let rep = art.validation.as_ref().unwrap();
    assert!(rep.valid, "IN export schema errors: {:?}", rep.errors);

    let json_doc: Value = serde_json::from_slice(&art.content).unwrap();
    assert_eq!(json_doc["TranDtls"]["SupTyp"], "EXPWOP");
    assert_eq!(json_doc["BuyerDtls"]["Gstin"], "URP");
    assert_eq!(json_doc["BuyerDtls"]["Pos"], "96");
    assert_eq!(json_doc["BuyerDtls"]["Stcd"], "96");
    assert_eq!(json_doc["ExpDtls"]["CntCode"], "DE");
    assert_eq!(json_doc["ExpDtls"]["ForCur"], "EUR");
    assert_eq!(json_doc["ValDtls"]["CgstVal"], 0.0);
    assert_eq!(json_doc["ValDtls"]["SgstVal"], 0.0);
    assert_eq!(json_doc["ValDtls"]["IgstVal"], 0.0);
    assert_eq!(json_doc["ValDtls"]["TotInvVal"], 200000.0);

    let irp = MockNicIrpTransport::new();
    let signed = irp.submit(art).expect("IRP register export");
    assert!(pack.validate_artifact(&signed).unwrap().valid);
}

#[test]
fn in_gst_negative_tamper_tests() {
    let pack = InGstPack::new();
    let irp = MockNicIrpTransport::new();
    let inv = make_in_invoice("IN-TAMP-0004", "0004", "INR", in_ka_buyer(), None);
    let art = pack.generate_einvoice(&inv).expect("baseline IN e-Invoice");
    let base_val: Value = serde_json::from_slice(&art.content).unwrap();

    // 1. Official NIC v1.1 JSON Schema violation (invalid SupTyp enum + invalid HSN)
    let mut bad_schema = base_val.clone();
    bad_schema["TranDtls"]["SupTyp"] = serde_json::json!("INVALID_TYPE");
    bad_schema["ItemList"][0]["HsnCd"] = serde_json::json!("0000");
    let mut bad_schema_art = art.clone();
    bad_schema_art.content = serde_json::to_vec(&bad_schema).unwrap();
    let rep_schema = pack.validate_artifact(&bad_schema_art).unwrap();
    assert!(!rep_schema.valid);
    assert!(
        rep_schema.errors.iter().any(|e| e.contains("[NIC-Schema-v1.1]")),
        "expected NIC-Schema-v1.1 error, got {:?}",
        rep_schema.errors
    );
    assert!(irp.submit(bad_schema_art).is_err());

    // 2. Corrupted Buyer GSTIN mod-36 check character
    let mut bad_gstin = base_val.clone();
    let orig_buyer_gstin = bad_gstin["BuyerDtls"]["Gstin"].as_str().unwrap().to_string();
    let flipped_check = if orig_buyer_gstin.ends_with('0') { '1' } else { '0' };
    bad_gstin["BuyerDtls"]["Gstin"] =
        serde_json::json!(format!("{}{}", &orig_buyer_gstin[..14], flipped_check));
    let mut bad_gstin_art = art.clone();
    bad_gstin_art.content = serde_json::to_vec(&bad_gstin).unwrap();
    let rep_gstin = pack.validate_artifact(&bad_gstin_art).unwrap();
    assert!(!rep_gstin.valid);
    assert!(
        rep_gstin.errors.iter().any(|e| e.contains("[GSTIN-Buyer]")),
        "expected GSTIN-Buyer error, got {:?}",
        rep_gstin.errors
    );

    // 3. Corrupted tax math (ValDtls.TotInvVal mismatch)
    let mut bad_math = base_val.clone();
    bad_math["ValDtls"]["TotInvVal"] = serde_json::json!(236001.0);
    let mut bad_math_art = art.clone();
    bad_math_art.content = serde_json::to_vec(&bad_math).unwrap();
    let rep_math = pack.validate_artifact(&bad_math_art).unwrap();
    assert!(!rep_math.valid);
    assert!(
        rep_math.errors.iter().any(|e| e.contains("[GST-Math]")),
        "expected GST-Math error, got {:?}",
        rep_math.errors
    );

    // 4. Corrupted IRN SHA-256 hash
    let mut bad_irn = base_val.clone();
    bad_irn["Irn"] = serde_json::json!("f".repeat(64));
    let mut bad_irn_art = art.clone();
    bad_irn_art.content = serde_json::to_vec(&bad_irn).unwrap();
    let rep_irn = pack.validate_artifact(&bad_irn_art).unwrap();
    assert!(!rep_irn.valid);
    assert!(
        rep_irn.errors.iter().any(|e| e.contains("[IRN]")),
        "expected IRN error, got {:?}",
        rep_irn.errors
    );

    // 5. Corrupted RS256 JWT signature inside IRP-registered envelope
    let signed = irp.submit(art).expect("IRP register baseline");
    let mut env: NicIrpRegisteredEnvelope = serde_json::from_slice(&signed.content).unwrap();
    let qr_sig_idx = env.signed_qr_code.rfind('.').unwrap() + 1;
    let flip_char = if &env.signed_qr_code[qr_sig_idx..qr_sig_idx + 1] == "A" {
        "B"
    } else {
        "A"
    };
    env.signed_qr_code
        .replace_range(qr_sig_idx..qr_sig_idx + 1, flip_char);
    assert!(
        verify_rs256_jwt(&env.signed_qr_code, env.public_key_pem.as_bytes()).is_err(),
        "corrupted RS256 JWT must fail OpenSSL verify"
    );

    let mut bad_jwt_art = signed.clone();
    bad_jwt_art.content = serde_json::to_vec(&env).unwrap();
    let rep_jwt = pack.validate_artifact(&bad_jwt_art).unwrap();
    assert!(!rep_jwt.valid);
    assert!(
        rep_jwt.errors.iter().any(|e| e.contains("[IRP-JWT]")),
        "expected IRP-JWT error, got {:?}",
        rep_jwt.errors
    );
}

#[test]
fn br_nfe_zero_ipi_credit_note_and_tampered_nfeproc() {
    let pack = BrNfePack::new().with_ipi_rate(Decimal::ZERO);
    let mut inv = make_br_invoice("BR-CN-0006", "1006", br_sp_buyer(), None);
    inv.kind = InvoiceKind::CreditNote;

    pack.calculate_tax(&mut inv).expect("BR zero-IPI tax");
    assert_eq!(inv.grand_total, inv.subtotal); // No IPI added when IPI = 0%

    let art = pack.generate_einvoice(&inv).expect("generate BR CN NF-e");
    assert!(art.validation.as_ref().unwrap().valid);
    let xml = std::str::from_utf8(&art.content).unwrap();
    assert!(xml.contains("<finNFe>4</finNFe>"));
    assert!(xml.contains("<IPINT><CST>53</CST></IPINT>"));

    let auth = MockSefazTransport::new().submit(art).expect("SEFAZ auth CN");
    assert!(pack.validate_artifact(&auth).unwrap().valid);

    // Tamper cStat inside <protNFe>
    let mut bad_proc = auth.clone();
    let proc_xml = std::str::from_utf8(&auth.content).unwrap();
    bad_proc.content = proc_xml
        .replacen("<cStat>100</cStat>", "<cStat>204</cStat>", 1)
        .into_bytes();
    let bad_rep = pack.validate_artifact(&bad_proc).unwrap();
    assert!(!bad_rep.valid);
    assert!(bad_rep.errors.iter().any(|e| e.contains("[SEFAZ-Prot]")));
}

#[test]
fn in_gst_credit_note_pre_april_fy_and_tampered_signed_invoice_payload() {
    let pack = InGstPack::new();
    let irp = MockNicIrpTransport::new();
    let mut inv = make_in_invoice("IN-CRN-0005", "0005", "INR", in_ka_buyer(), None);
    inv.kind = InvoiceKind::CreditNote;
    // January 15, 2026 falls in Indian Financial Year 2025-26
    inv.issue_datetime = Utc.with_ymd_and_hms(2026, 1, 15, 8, 30, 0).unwrap();

    let art = pack.generate_einvoice(&inv).expect("generate IN CRN");
    assert!(art.validation.as_ref().unwrap().valid);
    let doc: Value = serde_json::from_slice(&art.content).unwrap();
    assert_eq!(doc["DocDtls"]["Typ"], "CRN");
    assert_eq!(doc["DocDtls"]["Dt"], "15/01/2026");

    let expected_irn = compute_irn(
        doc["SellerDtls"]["Gstin"].as_str().unwrap(),
        "CRN",
        doc["DocDtls"]["No"].as_str().unwrap(),
        "2025-26",
    );
    assert_eq!(art.fiscal_uuid.as_deref(), Some(expected_irn.as_str()));

    let signed = irp.submit(art).expect("IRP register CRN");
    assert!(pack.validate_artifact(&signed).unwrap().valid);

    // Tamper the Invoice inside the IRP envelope while keeping SignedInvoice JWT intact -> caught!
    let mut env: NicIrpRegisteredEnvelope = serde_json::from_slice(&signed.content).unwrap();
    env.invoice["BuyerDtls"]["Loc"] = serde_json::json!("TAMPERED CITY");
    let mut bad_env_art = signed.clone();
    bad_env_art.content = serde_json::to_vec(&env).unwrap();
    let rep = pack.validate_artifact(&bad_env_art).unwrap();
    assert!(!rep.valid);
    assert!(
        rep.errors.iter().any(|e| e.contains("[IRP-JWT]")),
        "expected IRP-JWT payload mismatch error, got {:?}",
        rep.errors
    );
}

#[test]
fn in_gstin_multibyte_utf8_15byte_inputs_return_error_without_panic() {
    // Regression test for RT2-P0-01: 15-byte multi-byte UTF-8 inputs must never panic on char boundaries.
    assert!(validate_gstin("€123456789012").is_err());
    assert!(validate_gstin("29AABCU9603éZ5").is_err());
    assert!(compute_gstin_check_char("€12345678901").is_err());
    assert!(compute_gstin_check_char("29AABCU9603éZ").is_err());

    let pack = InGstPack::new();
    for hostile_gstin in ["€123456789012", "29AABCU9603éZ5", "\u{2003}29AABCU9603R1ZM"] {
        let payload = serde_json::json!({
            "Version": "1.1",
            "SellerDtls": {
                "Gstin": hostile_gstin,
                "Stcd": "27"
            }
        });
        let art = ComplianceArtifact {
            format: "in-gst-einvoice-v1.1-json".into(),
            filename: "hostile-in.json".into(),
            mime_type: "application/json".into(),
            content: serde_json::to_vec(&payload).unwrap(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        let rep = pack
            .validate_artifact(&art)
            .expect("validate_artifact should return ValidationReport without panicking");
        assert!(
            !rep.valid,
            "hostile GSTIN '{hostile_gstin}' must fail validation"
        );
    }
}

#[test]
fn in_gst_short_utf8_legal_name_respects_char_min_length() {
    // Regression test for RT2-P1-05 (IN): 2-char / 3-byte UTF-8 "éa" must trigger fallback to meet NIC minLength=3.
    let pack = InGstPack::new();
    let mut inv = make_in_invoice("IN-UTF8-0001", "0001", "INR", in_ka_buyer(), None);
    inv.seller.legal_name = "éa".into();
    inv.buyer.city = "éa".into();

    let art = pack.generate_einvoice(&inv).expect("generate IN e-Invoice");
    let report = art.validation.as_ref().unwrap();
    assert!(
        report.valid,
        "NIC v1.1 schema must pass when 2-char UTF-8 legal_name falls back, got: {:?}",
        report.errors
    );
    let doc: Value = serde_json::from_slice(&art.content).unwrap();
    let lgl_nm = doc["SellerDtls"]["LglNm"].as_str().unwrap();
    assert!(
        lgl_nm.chars().count() >= 3,
        "SellerDtls.LglNm '{lgl_nm}' must have >= 3 Unicode chars"
    );
    let buyer_loc = doc["BuyerDtls"]["Loc"].as_str().unwrap();
    assert!(
        buyer_loc.chars().count() >= 3,
        "BuyerDtls.Loc '{buyer_loc}' must have >= 3 Unicode chars"
    );

    // Valid 3-char UTF-8 legal_name is preserved intact and validates cleanly.
    inv.seller.legal_name = "éab".into();
    let art2 = pack.generate_einvoice(&inv).expect("generate IN 3-char UTF-8");
    assert!(
        art2.validation.as_ref().unwrap().valid,
        "3-char UTF-8 legal_name should validate: {:?}",
        art2.validation
    );
    let doc2: Value = serde_json::from_slice(&art2.content).unwrap();
    assert_eq!(doc2["SellerDtls"]["LglNm"], "éab");
}

#[test]
fn br_nfe_sanitizes_emdash_newlines_and_trailing_space_truncation_to_valid_tstring() {
    // Regression test for RT2-P1-05 (BR): SEFAZ TString rejects >U+00FF (em-dash), newlines,
    // trailing spaces after 60-char truncation, and < minLength fields.
    let pack = BrNfePack::new();
    let mut buyer = br_sp_buyer();
    buyer.legal_name = "X".into(); // < minLength=2 for xNome
    buyer.email = Some("  compras@paulista.com.br\n  ".into());

    let mut inv = make_br_invoice("BR-TSTR-0001", "2001", buyer, None);
    // 64-char seller name with space at index 59 (60th char)
    inv.seller.legal_name = format!("{} LTDA", "A".repeat(59));
    inv.seller.street = "é".into(); // 1 char (2 UTF-8 bytes), < minLength=2 for xLgr
    inv.lines[0].description = "Servo — 10mm\nHigh-Torque\tMotor — €50".into();

    let art = pack
        .generate_einvoice(&inv)
        .expect("generate BR NF-e with sanitized TString values");
    let report = art.validation.as_ref().unwrap();
    assert!(
        report.valid,
        "BR NF-e must pass SEFAZ XSD TString validation, got: {:?}",
        report.errors
    );
    let xml = std::str::from_utf8(&art.content).unwrap();
    assert!(xml.contains(&format!("<xNome>{}</xNome>", "A".repeat(59))));
    assert!(!xml.contains('—'));
    assert!(!xml.contains('\n') || xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
    assert!(xml.contains("Servo - 10mm High-Torque Motor - EUR50"));

    // Must also authorize cleanly through MockSefazTransport + procNFe_v4.00.xsd.
    let auth = MockSefazTransport::new()
        .submit(art)
        .expect("SEFAZ authorization must succeed");
    assert!(pack.validate_artifact(&auth).unwrap().valid);
}

#[test]
fn rt2_p2_p0_01_br_nfe_rejects_xml_comment_wrapping_and_duplicate_elements() {
    // Regression test for RT2-P2-P0-01: placing a genuine signed <infNFe> inside an XML comment
    // immediately before a tampered <infNFe> (same Id) must NEVER pass verify_nfe_signature,
    // validate_artifact, or MockSefazTransport::submit.
    let pack = BrNfePack::new();
    let sefaz = MockSefazTransport::new();

    let mut inv = make_br_invoice("BR-WRAP-0001", "3001", br_sp_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("VT-BOLT-M8"),
        description: "Parafuso M8 Aco Inox".into(),
        quantity: Decimal::from(1),
        unit: Unit::Ea,
        unit_price: Decimal::new(10000, 2), // R$ 100.00 -> vNF = R$ 105.00
        line_total: Decimal::ZERO,
        commodity_code: Some("85371090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let genuine_art = pack.generate_einvoice(&inv).expect("generate genuine BR NF-e");
    assert!(genuine_art.validation.as_ref().unwrap().valid);
    let genuine_xml = std::str::from_utf8(&genuine_art.content).unwrap();

    let inf_start = genuine_xml.find("<infNFe").unwrap();
    let inf_end = genuine_xml.find("</infNFe>").unwrap() + "</infNFe>".len();
    let sig_start = genuine_xml.find("<Signature").unwrap();
    let sig_end = genuine_xml.find("</Signature>").unwrap() + "</Signature>".len();

    let orig_inf_nfe = &genuine_xml[inf_start..inf_end];
    let orig_sig = &genuine_xml[sig_start..sig_end];

    // Forge a schema-valid <infNFe> with the same Id="NFe<chave44>" but altered buyer, item, and vNF=1049998.95.
    let forged_inf_nfe = orig_inf_nfe
        .replace("PAULISTA ROBOTICA E AUTOMACAO SA", "ATTACKER SHELL CORP")
        .replace("Parafuso M8 Aco Inox", "FORGED GOLD BULLION")
        .replace("<vUnCom>100.0000</vUnCom>", "<vUnCom>999999.0000</vUnCom>")
        .replace("<vUnTrib>100.0000</vUnTrib>", "<vUnTrib>999999.0000</vUnTrib>")
        .replace("<vProd>100.00</vProd>", "<vProd>999999.00</vProd>")
        .replace("<vBC>100.00</vBC>", "<vBC>999999.00</vBC>")
        .replace("<vICMS>18.00</vICMS>", "<vICMS>179999.82</vICMS>")
        .replace("<vIPI>5.00</vIPI>", "<vIPI>49999.95</vIPI>")
        .replace("<vPIS>1.65</vPIS>", "<vPIS>16499.98</vPIS>")
        .replace("<vCOFINS>7.60</vCOFINS>", "<vCOFINS>75999.92</vCOFINS>")
        .replace("<vTotTrib>32.25</vTotTrib>", "<vTotTrib>322499.67</vTotTrib>")
        .replace("<vNF>105.00</vNF>", "<vNF>1049998.95</vNF>")
        .replace("<vOrig>105.00</vOrig>", "<vOrig>1049998.95</vOrig>")
        .replace("<vLiq>105.00</vLiq>", "<vLiq>1049998.95</vLiq>")
        .replace("<vPag>105.00</vPag>", "<vPag>1049998.95</vPag>");

    // 1. XML-comment signature wrapping attack: original signed <infNFe> inside <!-- ... -->
    let wrapped_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<NFe xmlns=\"http://www.portalfiscal.inf.br/nfe\"><!-- {orig_inf_nfe} -->{forged_inf_nfe}{orig_sig}</NFe>"
    );
    assert!(
        !verify_nfe_signature(&wrapped_xml).unwrap(),
        "XML-comment wrapped forged <infNFe> MUST fail verify_nfe_signature"
    );
    let wrapped_art = ComplianceArtifact {
        content: wrapped_xml.into_bytes(),
        ..genuine_art.clone()
    };
    let wrapped_rep = pack.validate_artifact(&wrapped_art).unwrap();
    assert!(
        !wrapped_rep.valid,
        "XML-comment wrapped forged NF-e MUST fail validate_artifact"
    );
    assert!(
        wrapped_rep.errors.iter().any(|e| e.contains("[XMLDSig]")),
        "expected [XMLDSig] error on comment-wrapped NF-e, got {:?}",
        wrapped_rep.errors
    );
    assert!(
        sefaz.submit(wrapped_art).is_err(),
        "MockSefazTransport MUST reject XML-comment wrapped forged NF-e"
    );

    // 2. Duplicate <infNFe> elements (two live children) MUST also be rejected.
    let dup_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<NFe xmlns=\"http://www.portalfiscal.inf.br/nfe\">{orig_inf_nfe}{forged_inf_nfe}{orig_sig}</NFe>"
    );
    assert!(
        !verify_nfe_signature(&dup_xml).unwrap(),
        "duplicate <infNFe> MUST fail verify_nfe_signature"
    );
    let dup_art = ComplianceArtifact {
        content: dup_xml.into_bytes(),
        ..genuine_art.clone()
    };
    let dup_rep = pack.validate_artifact(&dup_art).unwrap();
    assert!(!dup_rep.valid);
    assert!(dup_rep.errors.iter().any(|e| e.contains("[XMLDSig]")));

    // 3. Benign XML comment mentioning <nfeProc on a genuine <NFe> must NOT hijack is_proc dispatch.
    let commented_valid_xml = genuine_xml.replacen(
        "<NFe ",
        "<!-- <nfeProc decoy -->\n<NFe ",
        1,
    );
    let commented_valid_art = ComplianceArtifact {
        content: commented_valid_xml.into_bytes(),
        ..genuine_art
    };
    let commented_rep = pack.validate_artifact(&commented_valid_art).unwrap();
    assert!(
        commented_rep.valid,
        "genuine <NFe> with <!-- <nfeProc --> comment must validate cleanly, got {:?}",
        commented_rep.errors
    );
}

#[test]
fn rt2_p2_p0_03_in_gst_irp_envelope_rejects_forged_irn_and_tampered_qr_claims() {
    // Regression test for RT2-P2-P0-03: IRP envelope validation must recompute IRN from Invoice,
    // reject Invoice.Irn = null / forged envelope.Irn, and cross-check every SignedQRCode claim.
    let pack = InGstPack::new();
    let irp = MockNicIrpTransport::new();

    let inv = make_in_invoice("IN-IRP-SEC-001", "0101", "INR", in_ka_buyer(), None);
    let art = pack.generate_einvoice(&inv).expect("generate IN e-Invoice");
    let signed = irp.submit(art).expect("IRP register baseline");
    let baseline_env: Value = serde_json::from_slice(&signed.content).unwrap();
    let real_irn = baseline_env["Irn"].as_str().unwrap().to_string();

    let attacker_creds = RsaX509Credentials::generate_rsa2048(
        "ATTACKER-IRP",
        "Attacker Corp",
        "IN",
        Some("0xdeadbeef01"),
    )
    .expect("generate attacker RSA-2048 key");
    let attacker_pub_pem = String::from_utf8(attacker_creds.public_key_pem.clone()).unwrap();

    // Attack 1: Invoice.Irn = null + envelope.Irn = "FAKE_IRN_NOT_SHA256" + attacker-signed JWTs.
    let mut forged_env = baseline_env.clone();
    forged_env["Invoice"]["Irn"] = Value::Null;
    forged_env["Irn"] = serde_json::json!("FAKE_IRN_NOT_SHA256");
    forged_env["PublicKeyPem"] = serde_json::json!(attacker_pub_pem);

    let inv_data_str = serde_json::to_string(&forged_env["Invoice"]).unwrap();
    let forged_si = sign_rs256_jwt(
        &serde_json::json!({
            "iss": "NIC-IRP",
            "AckNo": forged_env["AckNo"],
            "AckDt": forged_env["AckDt"],
            "Irn": "FAKE_IRN_NOT_SHA256",
            "data": inv_data_str
        }),
        &attacker_creds,
    )
    .unwrap();
    let forged_qr = sign_rs256_jwt(
        &serde_json::json!({
            "SellerGstin": forged_env["Invoice"]["SellerDtls"]["Gstin"],
            "BuyerGstin": forged_env["Invoice"]["BuyerDtls"]["Gstin"],
            "DocNo": forged_env["Invoice"]["DocDtls"]["No"],
            "DocTyp": forged_env["Invoice"]["DocDtls"]["Typ"],
            "DocDt": forged_env["Invoice"]["DocDtls"]["Dt"],
            "TotInvVal": 999999.99,
            "ItemCnt": 2,
            "MainHsnCode": "85044090",
            "Irn": "FAKE_IRN_NOT_SHA256",
            "IrnDt": forged_env["AckDt"]
        }),
        &attacker_creds,
    )
    .unwrap();
    forged_env["SignedInvoice"] = serde_json::json!(forged_si);
    forged_env["SignedQRCode"] = serde_json::json!(forged_qr);

    let forged_art = ComplianceArtifact {
        content: serde_json::to_vec(&forged_env).unwrap(),
        ..signed.clone()
    };
    let forged_rep = pack.validate_artifact(&forged_art).unwrap();
    assert!(
        !forged_rep.valid,
        "forged envelope with null Invoice.Irn, fake Irn, and inflated QR TotInvVal MUST fail"
    );
    assert!(
        forged_rep.errors.iter().any(|e| e.contains("Invoice.Irn")),
        "expected Invoice.Irn error, got {:?}",
        forged_rep.errors
    );
    assert!(
        forged_rep.errors.iter().any(|e| e.contains("recomputed SHA-256 IRN")),
        "expected recomputed IRN mismatch error, got {:?}",
        forged_rep.errors
    );
    assert!(
        forged_rep.errors.iter().any(|e| e.contains("TotInvVal")),
        "expected SignedQRCode TotInvVal mismatch error, got {:?}",
        forged_rep.errors
    );

    // Attack 2: Valid IRN on envelope + Invoice, valid SignedInvoice, but tamper individual
    // SignedQRCode claims (TotInvVal, BuyerGstin, DocTyp, DocDt, ItemCnt, MainHsnCode).
    let valid_inv_str = serde_json::to_string(&baseline_env["Invoice"]).unwrap();
    let valid_si_attacker = sign_rs256_jwt(
        &serde_json::json!({
            "iss": "NIC-IRP",
            "AckNo": baseline_env["AckNo"],
            "AckDt": baseline_env["AckDt"],
            "Irn": real_irn,
            "data": valid_inv_str
        }),
        &attacker_creds,
    )
    .unwrap();

    let base_qr = serde_json::json!({
        "SellerGstin": baseline_env["Invoice"]["SellerDtls"]["Gstin"],
        "BuyerGstin": baseline_env["Invoice"]["BuyerDtls"]["Gstin"],
        "DocNo": baseline_env["Invoice"]["DocDtls"]["No"],
        "DocTyp": baseline_env["Invoice"]["DocDtls"]["Typ"],
        "DocDt": baseline_env["Invoice"]["DocDtls"]["Dt"],
        "TotInvVal": baseline_env["Invoice"]["ValDtls"]["TotInvVal"],
        "ItemCnt": 2,
        "MainHsnCode": "85044090",
        "Irn": real_irn,
        "IrnDt": baseline_env["AckDt"]
    });

    for (claim_key, bad_val) in [
        ("TotInvVal", serde_json::json!(999999.99)),
        ("BuyerGstin", serde_json::json!("27AADCM9012H1Z0")),
        ("DocTyp", serde_json::json!("CRN")),
        ("DocDt", serde_json::json!("01/01/2026")),
        ("ItemCnt", serde_json::json!(99)),
        ("MainHsnCode", serde_json::json!("99999999")),
    ] {
        let mut bad_qr_claims = base_qr.clone();
        bad_qr_claims[claim_key] = bad_val;
        let bad_qr_jwt = sign_rs256_jwt(&bad_qr_claims, &attacker_creds).unwrap();

        let mut env_tampered_qr = baseline_env.clone();
        env_tampered_qr["PublicKeyPem"] = serde_json::json!(attacker_pub_pem);
        env_tampered_qr["SignedInvoice"] = serde_json::json!(valid_si_attacker);
        env_tampered_qr["SignedQRCode"] = serde_json::json!(bad_qr_jwt);

        let art_t = ComplianceArtifact {
            content: serde_json::to_vec(&env_tampered_qr).unwrap(),
            ..signed.clone()
        };
        let rep_t = pack.validate_artifact(&art_t).unwrap();
        assert!(
            !rep_t.valid,
            "tampered SignedQRCode claim '{claim_key}' MUST fail validation"
        );
        assert!(
            rep_t.errors.iter().any(|e| e.contains(claim_key)),
            "expected error naming '{claim_key}', got {:?}",
            rep_t.errors
        );
    }
}

#[test]
fn rt2_p2_p1_05_multi_slab_tax_breakdown_reconciles_in_gst_and_br_nfe() {
    // Regression test for RT2-P2-P1-05: multi-slab invoices must emit one TaxBreakdownLine per
    // distinct tax rate slab so every breakdown line reconciles taxable_base * rate == amount.

    // 1. India GST Intra-State (18% slab + 5% slab)
    let in_pack = InGstPack::new();
    let mut in_intra = make_in_invoice("IN-MULTI-001", "0201", "INR", in_ka_buyer(), None);
    in_intra.lines = vec![
        TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("IN-SLAB-18"),
            description: "Controller 18% GST".into(),
            quantity: Decimal::from(1),
            unit: Unit::Ea,
            unit_price: Decimal::new(100000, 2), // 1,000.00
            line_total: Decimal::ZERO,
            commodity_code: Some("85371000".into()),
            tax_category: String::new(),
            tax_rate: Decimal::new(18, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        },
        TaxInvoiceLine {
            line_no: 2,
            part_id: PartId::new("IN-SLAB-05"),
            description: "Solar Module 5% GST".into(),
            quantity: Decimal::from(1),
            unit: Unit::Ea,
            unit_price: Decimal::new(100000, 2), // 1,000.00
            line_total: Decimal::ZERO,
            commodity_code: Some("85414011".into()),
            tax_category: String::new(),
            tax_rate: Decimal::new(5, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        },
    ];
    let in_intra_calc = in_pack
        .calculate_tax(&mut in_intra)
        .expect("IN multi-slab intra-state");
    assert_eq!(in_intra.subtotal, Decimal::new(200000, 2));
    assert_eq!(in_intra.tax_total, Decimal::new(23000, 2)); // 180 + 50
    assert_eq!(
        in_intra_calc.breakdown.len(),
        4,
        "expected 2 slabs x (CGST + SGST) = 4 breakdown lines, got {:?}",
        in_intra_calc.breakdown
    );
    let mut sum_in_intra = Decimal::ZERO;
    for b in &in_intra_calc.breakdown {
        let expected = (b.taxable_base * b.rate).round_dp(2);
        assert_eq!(
            b.amount, expected,
            "IN intra-state slab {} @ {} failed reconciliation: {} * {} != {}",
            b.tax_type, b.rate, b.taxable_base, b.rate, b.amount
        );
        sum_in_intra += b.amount;
    }
    assert_eq!(sum_in_intra, in_intra_calc.total_tax);

    // 2. India GST Inter-State (18% slab + 5% slab)
    let mut in_inter = make_in_invoice("IN-MULTI-002", "0202", "INR", in_mh_buyer(), None);
    in_inter.lines = in_intra.lines.clone();
    let in_inter_calc = in_pack
        .calculate_tax(&mut in_inter)
        .expect("IN multi-slab inter-state");
    assert_eq!(in_inter_calc.breakdown.len(), 2);
    let mut sum_in_inter = Decimal::ZERO;
    for b in &in_inter_calc.breakdown {
        assert_eq!(b.tax_type, "IGST");
        assert_eq!(b.amount, (b.taxable_base * b.rate).round_dp(2));
        sum_in_inter += b.amount;
    }
    assert_eq!(sum_in_inter, Decimal::new(23000, 2));

    // 3. Brazil SP NF-e Multi-Rate ICMS (18% slab + 12% slab)
    let br_pack = BrNfePack::new();
    let mut br_inv = make_br_invoice("BR-MULTI-001", "4001", br_sp_buyer(), None);
    br_inv.lines = vec![
        TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("BR-ICMS-18"),
            description: "Controlador 18% ICMS".into(),
            quantity: Decimal::from(1),
            unit: Unit::Ea,
            unit_price: Decimal::new(100000, 2), // R$ 1,000.00
            line_total: Decimal::ZERO,
            commodity_code: Some("85371090".into()),
            tax_category: String::new(),
            tax_rate: Decimal::new(18, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        },
        TaxInvoiceLine {
            line_no: 2,
            part_id: PartId::new("BR-ICMS-12"),
            description: "Equipamento Industrial 12% ICMS".into(),
            quantity: Decimal::from(1),
            unit: Unit::Ea,
            unit_price: Decimal::new(100000, 2), // R$ 1,000.00
            line_total: Decimal::ZERO,
            commodity_code: Some("85444200".into()),
            tax_category: String::new(),
            tax_rate: Decimal::new(12, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        },
    ];
    let br_calc = br_pack
        .calculate_tax(&mut br_inv)
        .expect("BR multi-rate ICMS");
    let icms_lines: Vec<_> = br_calc
        .breakdown
        .iter()
        .filter(|b| b.tax_type == "ICMS")
        .collect();
    assert_eq!(
        icms_lines.len(),
        2,
        "expected 2 distinct ICMS rate slabs (12% and 18%), got {:?}",
        icms_lines
    );
    let mut icms_sum = Decimal::ZERO;
    for b in &br_calc.breakdown {
        let expected = (b.taxable_base * b.rate).round_dp(2);
        assert_eq!(
            b.amount, expected,
            "BR breakdown {} @ {} failed reconciliation: {} * {} != {}",
            b.tax_type, b.rate, b.taxable_base, b.rate, b.amount
        );
        if b.tax_type == "ICMS" {
            icms_sum += b.amount;
        }
    }
    assert_eq!(icms_sum, Decimal::new(30000, 2)); // 180.00 + 120.00
}

// ============================================================================
// Wave 8 Pass 3 Regression Tests (RT2-P3-P1-04, 05, 06, 07, 10)
// ============================================================================

fn resign_nfe_inf(nfe_xml: &str, new_inf_nfe: &str, creds: &RsaX509Credentials) -> String {
    use bomcad_compliance_global::util::{DigestAlgorithm, canonicalize_xml_c14n, digest_base64};

    let id_marker = "Id=\"";
    let id_start = new_inf_nfe.find(id_marker).unwrap() + id_marker.len();
    let id_end = new_inf_nfe[id_start..].find('"').unwrap() + id_start;
    let inf_id = &new_inf_nfe[id_start..id_end];

    let inf_with_ns = new_inf_nfe.replacen(
        "<infNFe ",
        "<infNFe xmlns=\"http://www.portalfiscal.inf.br/nfe\" ",
        1,
    );
    let c14n_inf = canonicalize_xml_c14n(&inf_with_ns).expect("c14n infNFe");
    let digest_b64 = digest_base64(&c14n_inf, DigestAlgorithm::Sha1).expect("sha1 digest");

    let signed_info_with_ns = format!(
        "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\"><CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#rsa-sha1\"/><Reference URI=\"#{inf_id}\"><Transforms><Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></Transforms><DigestMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#sha1\"/><DigestValue>{digest_b64}</DigestValue></Reference></SignedInfo>"
    );
    let c14n_si = canonicalize_xml_c14n(&signed_info_with_ns).expect("c14n SignedInfo");
    let sig_val = creds
        .sign_base64(&c14n_si, DigestAlgorithm::Sha1)
        .expect("sign SignedInfo");

    let signed_info_inner = signed_info_with_ns.replacen(
        "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
        "<SignedInfo>",
        1,
    );
    let sig_block = format!(
        "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">{signed_info_inner}<SignatureValue>{sig_val}</SignatureValue><KeyInfo><X509Data><X509Certificate>{}</X509Certificate></X509Data></KeyInfo></Signature>",
        creds.cert_der_b64
    );

    let inf_pos = nfe_xml.find("<infNFe").unwrap();
    let close_nfe = nfe_xml.rfind("</NFe>").unwrap();
    format!("{}{new_inf_nfe}{sig_block}{}", &nfe_xml[..inf_pos], &nfe_xml[close_nfe..])
}

#[test]
fn rt2_p3_p1_04_compliance_global_escape_xml_strips_illegal_xml10_control_chars() {
    let dirty = "A\x00B\x08C\tD\nE\x0bF\x0cG\rH\x0eI\x1fJ\u{FFFE}K\u{FFFF}L & < >";
    let escaped = bomcad_compliance_global::util::escape_xml(dirty);
    assert_eq!(escaped, "ABC\tD\nEFG\rHIJKL &amp; &lt; &gt;");
}

#[test]
fn rt2_p3_p1_05_br_nfe_reconciles_icmstot_taxes_against_det_imposto() {
    // Regression test for RT2-P3-P1-05:
    // Tampering <ICMSTot> tax totals (vICMS, vBC, vIPI, vPIS, vCOFINS, vTotTrib) while
    // re-signing <infNFe> with a self-signed A1 key MUST be rejected by BrNfePack::validate_artifact.
    let a1 = RsaX509Credentials::generate_rsa2048("BR-TAMPER-TEST", "BOMCAD", "BR", None)
        .expect("generate self-signed A1");
    let pack = BrNfePack::new().with_a1_cert(a1.clone());

    let mut inv = make_br_invoice("BR-P3-05-01", "5001", br_rj_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("BR-TAX-01"),
        description: "Inversor Industrial 10kW".into(),
        quantity: Decimal::from(1),
        unit: Unit::Ea,
        unit_price: Decimal::new(100000, 2), // R$ 1,000.00 -> vICMS=120.00, vIPI=50.00, vPIS=16.50, vCOFINS=76.00, vTotTrib=262.50
        line_total: Decimal::ZERO,
        commodity_code: Some("85371090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = pack.generate_einvoice(&inv).expect("generate valid BR NF-e");
    assert!(art.validation.as_ref().unwrap().valid);
    let xml = String::from_utf8(art.content.clone()).unwrap();
    let inf_start = xml.find("<infNFe").unwrap();
    let inf_end = xml.find("</infNFe>").unwrap() + "</infNFe>".len();
    let orig_inf = &xml[inf_start..inf_end];
    let tot_start = orig_inf.find("<ICMSTot>").unwrap();

    let tamper_cases: &[(&str, &str, &str, &str)] = &[
        ("<vICMS>120.00</vICMS>", "<vICMS>0.00</vICMS>", "ICMSTot/vICMS", ""),
        ("<vBC>1000.00</vBC>", "<vBC>0.00</vBC>", "ICMSTot/vBC", ""),
        ("<vPIS>16.50</vPIS>", "<vPIS>0.00</vPIS>", "ICMSTot/vPIS", ""),
        ("<vCOFINS>76.00</vCOFINS>", "<vCOFINS>0.00</vCOFINS>", "ICMSTot/vCOFINS", ""),
        ("<vTotTrib>262.50</vTotTrib>", "<vTotTrib>0.00</vTotTrib>", "ICMSTot/vTotTrib", ""),
        // For vIPI, also update vNF & vPag so vNF equation still passes and ONLY ICMSTot/vIPI catches it!
        ("<vIPI>50.00</vIPI>", "<vIPI>0.00</vIPI>", "ICMSTot/vIPI", "adjust_vnf"),
    ];

    for &(from_tag, to_tag, expected_err, mode) in tamper_cases {
        let mut tampered_tot = orig_inf[tot_start..].replacen(from_tag, to_tag, 1);
        if mode == "adjust_vnf" {
            tampered_tot = tampered_tot
                .replace("<vNF>1050.00</vNF>", "<vNF>1000.00</vNF>")
                .replace("<vPag>1050.00</vPag>", "<vPag>1000.00</vPag>");
        }
        let tampered_inf = format!("{}{tampered_tot}", &orig_inf[..tot_start]);
        let resigned = resign_nfe_inf(&xml, &tampered_inf, &a1);
        assert!(
            verify_nfe_signature(&resigned).unwrap(),
            "re-signed NF-e for {expected_err} must have valid XMLDSig so math check is exercised"
        );
        let rep = pack
            .validate_artifact(&ComplianceArtifact {
                content: resigned.into_bytes(),
                ..art.clone()
            })
            .unwrap();
        assert!(
            !rep.valid,
            "tampering {expected_err} with valid re-signature MUST fail validation"
        );
        assert!(
            rep.errors.iter().any(|e| e.contains(expected_err)),
            "expected error mentioning '{expected_err}', got {:?}",
            rep.errors
        );
    }
}

#[test]
fn rt2_p3_p1_06_br_nfe_and_in_gst_credit_note_negative_qty_normalized_and_standard_rejected() {
    // Regression test for RT2-P3-P1-06:
    // (1) CreditNote with negative line quantity (-2) must normalize via .abs() so BR NF-e
    //     (finNFe=4) passes SEFAZ nfe_v4.00.xsd and IN GST (DocTyp=CRN) passes NIC v1.1 schema.
    // (2) Standard invoice with negative or zero line quantity must be rejected with Err.
    let br_pack = BrNfePack::new();
    let in_pack = InGstPack::new();

    // BR CreditNote with qty = -2 -> normalized to +2, passes XSD & validation
    let mut br_cn = make_br_invoice("BR-CRN-NEG-01", "6001", br_sp_buyer(), None);
    br_cn.kind = InvoiceKind::CreditNote;
    br_cn.lines = vec![br_cn.lines[0].clone()];
    br_cn.lines[0].quantity = Decimal::from(-2);

    let br_art = br_pack
        .generate_einvoice(&br_cn)
        .expect("BR CreditNote with negative qty must normalize and succeed");
    let br_xml = String::from_utf8(br_art.content.clone()).unwrap();
    assert!(br_xml.contains("<finNFe>4</finNFe>"));
    assert!(br_xml.contains("<qCom>2.0000</qCom>"));
    assert!(
        br_art.validation.as_ref().unwrap().valid,
        "BR CreditNote normalized from negative qty must pass nfe_v4.00.xsd, got {:?}",
        br_art.validation.as_ref().unwrap().errors
    );

    // BR Standard with qty = -2 or 0 -> rejected
    let mut br_std_neg = br_cn.clone();
    br_std_neg.kind = InvoiceKind::Standard;
    assert!(br_pack.generate_einvoice(&br_std_neg).is_err());
    br_std_neg.lines[0].quantity = Decimal::ZERO;
    assert!(br_pack.generate_einvoice(&br_std_neg).is_err());

    // IN CreditNote with qty = -2 -> normalized to +2, passes NIC JSON Schema & validation
    let mut in_cn = make_in_invoice("IN-CRN-NEG-01", "6001", "INR", in_mh_buyer(), None);
    in_cn.kind = InvoiceKind::CreditNote;
    in_cn.lines = vec![in_cn.lines[0].clone()];
    in_cn.lines[0].quantity = Decimal::from(-2);

    let in_art = in_pack
        .generate_einvoice(&in_cn)
        .expect("IN CreditNote with negative qty must normalize and succeed");
    let in_val: Value = serde_json::from_slice(&in_art.content).unwrap();
    assert_eq!(in_val["DocDtls"]["Typ"], "CRN");
    assert_eq!(in_val["ItemList"][0]["Qty"], 2.0);
    assert!(
        in_art.validation.as_ref().unwrap().valid,
        "IN CreditNote normalized from negative qty must pass NIC v1.1 schema, got {:?}",
        in_art.validation.as_ref().unwrap().errors
    );

    // IN Standard with qty = -2 or 0 -> rejected
    let mut in_std_neg = in_cn.clone();
    in_std_neg.kind = InvoiceKind::Standard;
    assert!(in_pack.generate_einvoice(&in_std_neg).is_err());
    in_std_neg.lines[0].quantity = Decimal::ZERO;
    assert!(in_pack.generate_einvoice(&in_std_neg).is_err());
}

#[test]
fn rt2_p3_p1_07_in_gst_accepts_state_and_non_advl_cess_and_rejects_cnl_irp_envelope() {
    // Regression test for RT2-P3-P1-07:
    // (1) Valid NIC v1.1 StateCesAmt / StateCesNonAdvlAmt / CesNonAdvlAmt + ValDtls.StCesVal
    //     must be accepted by InGstPack::validate_artifact.
    // (2) An IRP envelope with Status="CNL" (cancelled) or missing Status MUST be rejected.
    let in_pack = InGstPack::new();
    let irp = MockNicIrpTransport::new();

    let mut inv = make_in_invoice("IN-P3-07-01", "7001", "INR", in_mh_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("IN-CESS-01"),
        description: "Industrial Motor Controller".into(),
        quantity: Decimal::from(1),
        unit: Unit::Ea,
        unit_price: Decimal::new(100000, 2), // INR 1000.00 + 18% IGST (180.00) = 1180.00
        line_total: Decimal::ZERO,
        commodity_code: Some("85044090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::new(18, 2),
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = in_pack.generate_einvoice(&inv).expect("generate IN GST invoice");
    let mut doc: Value = serde_json::from_slice(&art.content).unwrap();

    // Add valid NIC v1.1 StateCesAmt=10.0, StateCesNonAdvlAmt=5.0, CesNonAdvlAmt=3.0 (+18.0 total)
    doc["ItemList"][0]["StateCesAmt"] = serde_json::json!(10.0);
    doc["ItemList"][0]["StateCesNonAdvlAmt"] = serde_json::json!(5.0);
    doc["ItemList"][0]["CesNonAdvlAmt"] = serde_json::json!(3.0);
    doc["ItemList"][0]["TotItemVal"] = serde_json::json!(1198.0);
    doc["ValDtls"]["CesVal"] = serde_json::json!(3.0);
    doc["ValDtls"]["StCesVal"] = serde_json::json!(15.0);
    doc["ValDtls"]["TotInvVal"] = serde_json::json!(1198.0);

    let cess_art = ComplianceArtifact {
        content: serde_json::to_vec_pretty(&doc).unwrap(),
        ..art.clone()
    };
    let cess_rep = in_pack.validate_artifact(&cess_art).unwrap();
    assert!(
        cess_rep.valid,
        "valid NIC v1.1 StateCesAmt/CesNonAdvlAmt + StCesVal must pass validation, got {:?}",
        cess_rep.errors
    );

    // Mismatched ValDtls.StCesVal must be rejected
    let mut bad_cess = doc.clone();
    bad_cess["ValDtls"]["StCesVal"] = serde_json::json!(0.0);
    let bad_cess_rep = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&bad_cess).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(!bad_cess_rep.valid);

    // Submit to MockNicIrpTransport, tamper Status -> "CNL" (cancelled) -> MUST be rejected!
    let registered = irp.submit(art).expect("register IN invoice on IRP");
    assert!(in_pack.validate_artifact(&registered).unwrap().valid);

    let mut env_cnl: Value = serde_json::from_slice(&registered.content).unwrap();
    env_cnl["Status"] = serde_json::json!("CNL");
    let cnl_rep = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&env_cnl).unwrap(),
            ..registered.clone()
        })
        .unwrap();
    assert!(
        !cnl_rep.valid,
        "cancelled IRP envelope (Status='CNL') MUST be rejected"
    );
    assert!(
        cnl_rep.errors.iter().any(|e| e.contains("Status")),
        "expected Status error, got {:?}",
        cnl_rep.errors
    );

    // Missing Status field must also be rejected!
    env_cnl.as_object_mut().unwrap().remove("Status");
    let missing_rep = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&env_cnl).unwrap(),
            ..registered
        })
        .unwrap();
    assert!(!missing_rep.valid, "IRP envelope missing Status MUST be rejected");
}

#[test]
fn rt2_p3_p1_10_in_gst_preserves_3dp_subcent_unit_price() {
    // Regression test for RT2-P3-P1-10 (IN GST):
    // qty=1000, unit_price=0.005 must preserve 3dp UnitPrice=0.005 (not 0.01) matching NIC v1.1.
    let in_pack = InGstPack::new();
    let mut inv = make_in_invoice("IN-SUBCENT-01", "8001", "INR", in_mh_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("IN-FASTENER-M2"),
        description: "M2 Stainless Micro Washer".into(),
        quantity: Decimal::from(1000),
        unit: Unit::Ea,
        unit_price: Decimal::new(5, 3), // 0.005 INR -> AssAmt = 5.00 INR
        line_total: Decimal::ZERO,
        commodity_code: Some("73182200".into()),
        tax_category: String::new(),
        tax_rate: Decimal::new(18, 2),
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = in_pack.generate_einvoice(&inv).expect("generate IN sub-cent GST");
    let doc: Value = serde_json::from_slice(&art.content).unwrap();
    assert_eq!(
        doc["ItemList"][0]["UnitPrice"], 0.005,
        "IN GST UnitPrice must preserve 3dp 0.005, got {}",
        doc["ItemList"][0]["UnitPrice"]
    );
    assert_eq!(doc["ItemList"][0]["AssAmt"], 5.0);
    assert!(
        art.validation.as_ref().unwrap().valid,
        "IN GST sub-cent invoice must validate cleanly, got {:?}",
        art.validation.as_ref().unwrap().errors
    );
}

// ============================================================================
// Wave 8 Pass 4 Regression Tests (RT2-P4-P1-08, RT2-P4-P1-09)
// ============================================================================

#[test]
fn rt2_p4_p1_08_br_nfe_enforces_det_tax_math_vpag_and_sefaz_rejects_unbalanced() {
    // Regression test for RT2-P4-P1-08:
    // (a) A1-signed BR NF-e 4.00 with 18% ICMS, 5% IPI, 1.65% PIS, 7.6% COFINS on vProd=1000.00
    //     where vICMS=0.00, vIPI=0.00, vPIS=0.00, vCOFINS=0.00, vTotTrib=0.00, vNF=1000.00, vPag=0.01
    //     (re-signed with XMLDSig) MUST fail det tax-rate math and vPag reconciliation.
    // (b) Tampered vNF=0.01 on vProd=1000.00 (re-signed) submitted to MockSefazTransport::submit
    //     MUST return Err instead of authorizing cStat=100 with validation.valid=true.
    let a1 = RsaX509Credentials::generate_rsa2048("BR-P4-08-TEST", "BOMCAD", "BR", None)
        .expect("generate A1 cert");
    let pack = BrNfePack::new().with_a1_cert(a1.clone());
    let sefaz = MockSefazTransport::new();

    let mut inv = make_br_invoice("BR-P4-08-01", "8008", br_sp_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("BR-P4-08-PART"),
        description: "Controlador Servo 5kW".into(),
        quantity: Decimal::from(10),
        unit: Unit::Ea,
        unit_price: Decimal::new(10000, 2), // 10 * 100.00 = 1000.00 -> ICMS 18%=180, IPI 5%=50, PIS 1.65%=16.50, COFINS 7.6%=76.00
        line_total: Decimal::ZERO,
        commodity_code: Some("85371090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = pack.generate_einvoice(&inv).expect("generate BR NF-e");
    assert!(art.validation.as_ref().unwrap().valid);
    let xml = String::from_utf8(art.content.clone()).unwrap();
    let inf_start = xml.find("<infNFe").unwrap();
    let inf_end = xml.find("</infNFe>").unwrap() + "</infNFe>".len();
    let orig_inf = &xml[inf_start..inf_end];

    // (a) Zero out vICMS, vIPI, vPIS, vCOFINS, vTotTrib everywhere, set vNF=1000.00, vPag=0.01, re-sign!
    let tampered_inf_a = orig_inf
        .replace("<vICMS>180.00</vICMS>", "<vICMS>0.00</vICMS>")
        .replace("<vIPI>50.00</vIPI>", "<vIPI>0.00</vIPI>")
        .replace("<vPIS>16.50</vPIS>", "<vPIS>0.00</vPIS>")
        .replace("<vCOFINS>76.00</vCOFINS>", "<vCOFINS>0.00</vCOFINS>")
        .replace("<vTotTrib>322.50</vTotTrib>", "<vTotTrib>0.00</vTotTrib>")
        .replace("<vNF>1050.00</vNF>", "<vNF>1000.00</vNF>")
        .replace("<vPag>1050.00</vPag>", "<vPag>0.01</vPag>");
    let resigned_a = resign_nfe_inf(&xml, &tampered_inf_a, &a1);
    assert!(verify_nfe_signature(&resigned_a).unwrap());

    let rep_a = pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned_a.clone().into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_a.valid,
        "BR NF-e zeroing det tax amounts and tampering vPag MUST be rejected"
    );
    for needle in ["ICMS vICMS", "IPI vIPI", "PIS vPIS", "COFINS vCOFINS", "vPag"] {
        assert!(
            rep_a.errors.iter().any(|e| e.contains(needle)),
            "expected error mentioning '{needle}', got {:?}",
            rep_a.errors
        );
    }

    // (b) Tamper vNF=0.01 on vProd=1000.00, re-sign, submit to MockSefazTransport -> MUST return Err!
    let tampered_inf_b = orig_inf.replace("<vNF>1050.00</vNF>", "<vNF>0.01</vNF>");
    let resigned_b = resign_nfe_inf(&xml, &tampered_inf_b, &a1);
    assert!(verify_nfe_signature(&resigned_b).unwrap());
    let sefaz_err = sefaz
        .submit(ComplianceArtifact {
            content: resigned_b.into_bytes(),
            ..art.clone()
        })
        .expect_err("MockSefazTransport::submit MUST reject unbalanced NF-e (vNF=0.01)");
    assert!(
        sefaz_err.to_string().contains("NFe-Math"),
        "expected NFe-Math rejection from SEFAZ, got: {sefaz_err}"
    );

    // (c) Tamper det qCom*vUnCom != vProd -> MUST be rejected!
    let tampered_inf_c = orig_inf.replace("<vUnCom>100.0000</vUnCom>", "<vUnCom>250.0000</vUnCom>");
    let resigned_c = resign_nfe_inf(&xml, &tampered_inf_c, &a1);
    let rep_c = pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned_c.into_bytes(),
            ..art
        })
        .unwrap();
    assert!(!rep_c.valid, "tampered det qCom*vUnCom != vProd MUST be rejected");
    assert!(
        rep_c.errors.iter().any(|e| e.contains("prod/vProd")),
        "expected prod/vProd error, got {:?}",
        rep_c.errors
    );
}

#[test]
fn rt2_p4_p1_09_in_gst_reconciles_totamt_discount_assamt_and_uses_place_of_supply() {
    // Regression test for RT2-P4-P1-09:
    // (a) Qty=10, UnitPrice=100, TotAmt=1000, Discount=0 with tampered AssAmt=10.0, CgstAmt=0.9,
    //     SgstAmt=0.9, TotItemVal=11.8 (and matching ValDtls) MUST be rejected.
    // (b) BuyerDtls.Pos="27" (Maharashtra) with SellerDtls.Stcd="29", BuyerDtls.Stcd="29" and
    //     legally required IGST=180.00, CGST=0, SGST=0 MUST be accepted (Place of Supply rule).
    let in_pack = InGstPack::new();

    let mut inv = make_in_invoice("IN-P4-09-01", "9009", "INR", in_ka_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("IN-P4-09-PART"),
        description: "Precision Valve Block".into(),
        quantity: Decimal::from(10),
        unit: Unit::Ea,
        unit_price: Decimal::new(10000, 2), // 10 * 100 = 1000.00
        line_total: Decimal::ZERO,
        commodity_code: Some("84818090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::new(18, 2),
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = in_pack.generate_einvoice(&inv).expect("generate IN GST invoice");
    assert!(art.validation.as_ref().unwrap().valid);
    let base_doc: Value = serde_json::from_slice(&art.content).unwrap();

    // (a) Tamper AssAmt=10.0 while Qty=10, UnitPrice=100, TotAmt=1000, Discount=0 -> MUST fail!
    let mut tampered_a = base_doc.clone();
    tampered_a["ItemList"][0]["AssAmt"] = serde_json::json!(10.0);
    tampered_a["ItemList"][0]["CgstAmt"] = serde_json::json!(0.9);
    tampered_a["ItemList"][0]["SgstAmt"] = serde_json::json!(0.9);
    tampered_a["ItemList"][0]["TotItemVal"] = serde_json::json!(11.8);
    tampered_a["ValDtls"]["AssVal"] = serde_json::json!(10.0);
    tampered_a["ValDtls"]["CgstVal"] = serde_json::json!(0.9);
    tampered_a["ValDtls"]["SgstVal"] = serde_json::json!(0.9);
    tampered_a["ValDtls"]["TotInvVal"] = serde_json::json!(11.8);

    let rep_a = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&tampered_a).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_a.valid,
        "IN GST invoice with AssAmt=10.0 vs TotAmt=1000.0 - Discount=0 MUST be rejected"
    );
    assert!(
        rep_a.errors.iter().any(|e| e.contains("AssAmt")),
        "expected AssAmt mismatch error, got {:?}",
        rep_a.errors
    );

    // Also tamper TotAmt=500.0 while Qty=10, UnitPrice=100 -> MUST fail Qty*UnitPrice check!
    let mut tampered_tot = base_doc.clone();
    tampered_tot["ItemList"][0]["TotAmt"] = serde_json::json!(500.0);
    tampered_tot["ItemList"][0]["AssAmt"] = serde_json::json!(500.0);
    tampered_tot["ItemList"][0]["CgstAmt"] = serde_json::json!(45.0);
    tampered_tot["ItemList"][0]["SgstAmt"] = serde_json::json!(45.0);
    tampered_tot["ItemList"][0]["TotItemVal"] = serde_json::json!(590.0);
    tampered_tot["ValDtls"]["AssVal"] = serde_json::json!(500.0);
    tampered_tot["ValDtls"]["CgstVal"] = serde_json::json!(45.0);
    tampered_tot["ValDtls"]["SgstVal"] = serde_json::json!(45.0);
    tampered_tot["ValDtls"]["TotInvVal"] = serde_json::json!(590.0);
    let rep_tot = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&tampered_tot).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_tot.valid,
        "IN GST invoice with TotAmt != Qty * UnitPrice MUST be rejected"
    );
    assert!(
        rep_tot.errors.iter().any(|e| e.contains("TotAmt")),
        "expected TotAmt mismatch error, got {:?}",
        rep_tot.errors
    );

    // (b) Inter-state by Place of Supply: SellerDtls.Stcd="29", BuyerDtls.Stcd="29", BuyerDtls.Pos="27"
    //     with IGST=180.00, CGST=0, SGST=0 MUST pass!
    let mut pos_igst = base_doc.clone();
    pos_igst["BuyerDtls"]["Pos"] = serde_json::json!("27");
    pos_igst["ItemList"][0]["IgstAmt"] = serde_json::json!(180.0);
    pos_igst["ItemList"][0]["CgstAmt"] = serde_json::json!(0.0);
    pos_igst["ItemList"][0]["SgstAmt"] = serde_json::json!(0.0);
    pos_igst["ValDtls"]["IgstVal"] = serde_json::json!(180.0);
    pos_igst["ValDtls"]["CgstVal"] = serde_json::json!(0.0);
    pos_igst["ValDtls"]["SgstVal"] = serde_json::json!(0.0);
    let rep_pos_ok = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&pos_igst).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        rep_pos_ok.valid,
        "IN GST with Seller.Stcd=29, Buyer.Stcd=29, Buyer.Pos=27 and IGST=180 MUST pass, got {:?}",
        rep_pos_ok.errors
    );

    // Conversely, charging CGST/SGST when Seller.Stcd=29 and Buyer.Pos=27 MUST be rejected!
    let mut pos_bad_cgst = base_doc;
    pos_bad_cgst["BuyerDtls"]["Pos"] = serde_json::json!("27");
    let rep_pos_bad = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&pos_bad_cgst).unwrap(),
            ..art
        })
        .unwrap();
    assert!(
        !rep_pos_bad.valid,
        "charging CGST/SGST when Seller.Stcd != Buyer.Pos MUST be rejected"
    );
    assert!(
        rep_pos_bad.errors.iter().any(|e| e.contains("inter-state")),
        "expected inter-state IGST error, got {:?}",
        rep_pos_bad.errors
    );
}

// ============================================================================
// Wave 8 Pass 5 Regression Tests (RT2-P5-02, RT2-P5-03, RT2-P5-04)
// ============================================================================

#[test]
fn rt2_p5_02_br_nfe_rejects_comment_split_and_cdata_tampering() {
    // Regression test for RT2-P5-02 (BR NF-e & MockSefazTransport):
    // XML comment splitting (`999999<!--x-->1050.00`, `999<!--x-->100`) and `<![CDATA[...]]>`
    // payloads in `<infNFe>` and `<protNFe>` MUST accumulate full element text and commit
    // strictly once on Event::End.
    let a1 = RsaX509Credentials::generate_rsa2048("BR-P5-02-TEST", "BOMCAD", "BR", None)
        .expect("generate A1 cert");
    let pack = BrNfePack::new().with_a1_cert(a1.clone());
    let sefaz = MockSefazTransport::new();

    let mut inv = make_br_invoice("BR-P5-02-01", "5002", br_sp_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("BR-P5-02-PART"),
        description: "Controlador Servo 5kW".into(),
        quantity: Decimal::from(10),
        unit: Unit::Ea,
        unit_price: Decimal::new(10000, 2), // vProd=1000.00, vIPI=50.00, vNF=1050.00, vTotTrib=322.50
        line_total: Decimal::ZERO,
        commodity_code: Some("85371090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = pack.generate_einvoice(&inv).expect("generate BR NF-e");
    assert!(art.validation.as_ref().unwrap().valid);
    let xml = String::from_utf8(art.content.clone()).unwrap();
    let inf_start = xml.find("<infNFe").unwrap();
    let inf_end = xml.find("</infNFe>").unwrap() + "</infNFe>".len();
    let orig_inf = &xml[inf_start..inf_end];

    // (a) Comment-split <vNF>999999<!--x-->1050.00</vNF> re-signed with XMLDSig -> rejected!
    let tampered_comment_inf = orig_inf.replace(
        "<vNF>1050.00</vNF>",
        "<vNF>999999<!--x-->1050.00</vNF>",
    );
    let resigned_comment = resign_nfe_inf(&xml, &tampered_comment_inf, &a1);
    assert!(verify_nfe_signature(&resigned_comment).unwrap());
    let rep_comment = pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned_comment.clone().into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_comment.valid,
        "BR NF-e comment-split <vNF>999999<!--x-->1050.00</vNF> MUST be rejected"
    );
    assert!(
        sefaz
            .submit(ComplianceArtifact {
                content: resigned_comment.into_bytes(),
                ..art.clone()
            })
            .is_err(),
        "MockSefazTransport::submit MUST reject comment-split <vNF>"
    );

    // (b) CDATA <vTotTrib><![CDATA[0.00]]></vTotTrib> in <ICMSTot> re-signed -> rejected!
    let tot_start = orig_inf.find("<ICMSTot>").unwrap();
    let tampered_cdata_tot = orig_inf[tot_start..].replacen(
        "<vTotTrib>322.50</vTotTrib>",
        "<vTotTrib><![CDATA[0.00]]></vTotTrib>",
        1,
    );
    let tampered_cdata_inf = format!("{}{tampered_cdata_tot}", &orig_inf[..tot_start]);
    let resigned_cdata = resign_nfe_inf(&xml, &tampered_cdata_inf, &a1);
    assert!(verify_nfe_signature(&resigned_cdata).unwrap());
    let rep_cdata = pack
        .validate_artifact(&ComplianceArtifact {
            content: resigned_cdata.clone().into_bytes(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_cdata.valid,
        "BR NF-e CDATA <vTotTrib><![CDATA[0.00]]></vTotTrib> MUST be rejected"
    );
    assert!(
        rep_cdata.errors.iter().any(|e| e.contains("vTotTrib")),
        "expected vTotTrib mismatch error, got {:?}",
        rep_cdata.errors
    );
    assert!(
        sefaz
            .submit(ComplianceArtifact {
                content: resigned_cdata.into_bytes(),
                ..art.clone()
            })
            .is_err(),
        "MockSefazTransport::submit MUST reject CDATA-tampered <vTotTrib>"
    );

    // (c) Tampered <protNFe> <cStat> via comment split AND CDATA -> MUST be rejected!
    let proc_art = sefaz.submit(art).expect("authorize valid BR NF-e");
    assert!(pack.validate_artifact(&proc_art).unwrap().valid);
    let proc_xml = String::from_utf8(proc_art.content.clone()).unwrap();

    let proc_comment_cstat = proc_xml.replace(
        "<cStat>100</cStat>",
        "<cStat>999<!--x-->100</cStat>",
    );
    let rep_proc_comment = pack
        .validate_artifact(&ComplianceArtifact {
            content: proc_comment_cstat.into_bytes(),
            ..proc_art.clone()
        })
        .unwrap();
    assert!(
        !rep_proc_comment.valid,
        "BR nfeProc comment-split <cStat>999<!--x-->100</cStat> MUST be rejected"
    );
    assert!(
        rep_proc_comment
            .errors
            .iter()
            .any(|e| e.contains("SEFAZ-Prot") || e.contains("cStat")),
        "expected SEFAZ-Prot cStat error, got {:?}",
        rep_proc_comment.errors
    );

    let proc_cdata_cstat = proc_xml.replace(
        "<cStat>100</cStat>",
        "<cStat><![CDATA[999]]></cStat>",
    );
    let rep_proc_cdata = pack
        .validate_artifact(&ComplianceArtifact {
            content: proc_cdata_cstat.into_bytes(),
            ..proc_art
        })
        .unwrap();
    assert!(
        !rep_proc_cdata.valid,
        "BR nfeProc CDATA <cStat><![CDATA[999]]></cStat> MUST be rejected"
    );
    assert!(
        rep_proc_cdata
            .errors
            .iter()
            .any(|e| e.contains("SEFAZ-Prot") || e.contains("cStat")),
        "expected SEFAZ-Prot cStat error for CDATA, got {:?}",
        rep_proc_cdata.errors
    );
}

#[test]
fn rt2_p5_03_br_nfe_and_in_gst_high_precision_qty_and_unit_price_roundtrip() {
    // Regression test for RT2-P5-03:
    // High-precision quantities and sub-cent unit prices MUST serialize consistently with
    // tax calculation so calculate_tax -> generate_einvoice -> validate_artifact ->
    // MockTransport::submit succeeds cleanly for both BR NF-e and IN GST.
    let br_pack = BrNfePack::new();
    let sefaz = MockSefazTransport::new();

    // (a) BR NF-e: qty=10000, unit_price=0.00255 -> vUnCom=0.00255 (TDec_1110v), vProd=25.50
    let mut br_inv_a = make_br_invoice("BR-P5-03-A", "5031", br_sp_buyer(), None);
    br_inv_a.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("BR-RES-0402"),
        description: "Resistor SMD 0402 10k".into(),
        quantity: Decimal::from(10000),
        unit: Unit::Ea,
        unit_price: Decimal::new(255, 5), // 0.00255
        line_total: Decimal::ZERO,
        commodity_code: Some("85332110".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];
    br_pack
        .calculate_tax(&mut br_inv_a)
        .expect("calculate_tax BR high-precision unit_price");
    assert_eq!(br_inv_a.subtotal, Decimal::new(2550, 2)); // 25.50
    let br_art_a = br_pack
        .generate_einvoice(&br_inv_a)
        .expect("generate BR NF-e for qty=10000, unit_price=0.00255");
    let br_xml_a = String::from_utf8(br_art_a.content.clone()).unwrap();
    assert!(
        br_xml_a.contains("<vUnCom>0.00255</vUnCom>"),
        "BR NF-e must preserve 5dp vUnCom=0.00255 per TDec_1110v"
    );
    assert!(br_xml_a.contains("<vProd>25.50</vProd>"));
    let br_rep_a = br_pack.validate_artifact(&br_art_a).unwrap();
    assert!(
        br_rep_a.valid,
        "BR NF-e (qty=10000, unit_price=0.00255) MUST validate cleanly, got {:?}",
        br_rep_a.errors
    );
    let br_proc_a = sefaz
        .submit(br_art_a)
        .expect("MockSefazTransport::submit MUST authorize qty=10000, unit_price=0.00255");
    assert!(br_proc_a.validation.as_ref().unwrap().valid);

    // (b) BR NF-e: qty=1.12345, unit_price=1000 -> qCom=1.1235 (TDec_1104v), vProd=1123.50
    let mut br_inv_b = make_br_invoice("BR-P5-03-B", "5032", br_sp_buyer(), None);
    br_inv_b.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("BR-ALLOY-KG"),
        description: "Liga de Titanio Grau 5".into(),
        quantity: Decimal::new(112345, 5), // 1.12345 -> rounds to 1.1235 at 4dp
        unit: Unit::Kg,
        unit_price: Decimal::from(1000),
        line_total: Decimal::ZERO,
        commodity_code: Some("81089000".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];
    br_pack
        .calculate_tax(&mut br_inv_b)
        .expect("calculate_tax BR 5dp qty");
    assert_eq!(br_inv_b.subtotal, Decimal::new(112350, 2)); // 1123.50
    let br_art_b = br_pack
        .generate_einvoice(&br_inv_b)
        .expect("generate BR NF-e for qty=1.12345, unit_price=1000");
    let br_xml_b = String::from_utf8(br_art_b.content.clone()).unwrap();
    assert!(br_xml_b.contains("<qCom>1.1235</qCom>"));
    assert!(br_xml_b.contains("<vProd>1123.50</vProd>"));
    let br_rep_b = br_pack.validate_artifact(&br_art_b).unwrap();
    assert!(
        br_rep_b.valid,
        "BR NF-e (qty=1.12345, unit_price=1000) MUST validate cleanly, got {:?}",
        br_rep_b.errors
    );
    let br_proc_b = sefaz
        .submit(br_art_b)
        .expect("MockSefazTransport::submit MUST authorize qty=1.12345, unit_price=1000");
    assert!(br_proc_b.validation.as_ref().unwrap().valid);

    // (c) IN GST: qty=1000, unit_price=0.0025 -> UnitPrice=0.0025, TotAmt=2.50
    let in_pack = InGstPack::new();
    let irp = MockNicIrpTransport::new();
    let mut in_inv = make_in_invoice("IN-P5-03-01", "5033", "INR", in_mh_buyer(), None);
    in_inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("IN-CAP-0402"),
        description: "MLCC Capacitor 0402 100nF".into(),
        quantity: Decimal::from(1000),
        unit: Unit::Ea,
        unit_price: Decimal::new(25, 4), // 0.0025 -> TotAmt = 2.50
        line_total: Decimal::ZERO,
        commodity_code: Some("85322400".into()),
        tax_category: String::new(),
        tax_rate: Decimal::new(18, 2),
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];
    in_pack
        .calculate_tax(&mut in_inv)
        .expect("calculate_tax IN 4dp unit_price");
    assert_eq!(in_inv.subtotal, Decimal::new(250, 2)); // 2.50
    let in_art = in_pack
        .generate_einvoice(&in_inv)
        .expect("generate IN GST for qty=1000, unit_price=0.0025");
    let in_doc: Value = serde_json::from_slice(&in_art.content).unwrap();
    assert_eq!(in_doc["ItemList"][0]["UnitPrice"], 0.0025);
    assert_eq!(in_doc["ItemList"][0]["TotAmt"], 2.5);
    assert_eq!(in_doc["ItemList"][0]["AssAmt"], 2.5);
    let in_rep = in_pack.validate_artifact(&in_art).unwrap();
    assert!(
        in_rep.valid,
        "IN GST (qty=1000, unit_price=0.0025) MUST validate cleanly, got {:?}",
        in_rep.errors
    );
    let in_reg = irp
        .submit(in_art)
        .expect("MockNicIrpTransport::submit MUST register qty=1000, unit_price=0.0025");
    assert!(in_reg.validation.as_ref().unwrap().valid);
}

#[test]
fn rt2_p5_04_in_gst_reconciles_item_othchrg_and_unconditional_totitemval() {
    // Regression test for RT2-P5-04:
    // (a) Tampered bypass: ItemList[0].OthChrg=50000, TotItemVal=50118, ValDtls.RndOffAmt=0.01,
    //     ValDtls.TotInvVal=118.01 MUST be rejected by BOTH InGstPack::validate_artifact and
    //     MockNicIrpTransport::submit.
    // (b) Valid invoice with item OthChrg=100.0, TotItemVal=218.0, TotInvVal=218.0 MUST pass
    //     both validate_artifact and MockNicIrpTransport::submit.
    let in_pack = InGstPack::new();
    let irp = MockNicIrpTransport::new();

    let mut inv = make_in_invoice("IN-P5-04-01", "5041", "INR", in_ka_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("IN-P5-04-PART"),
        description: "Machined Housing".into(),
        quantity: Decimal::from(1),
        unit: Unit::Ea,
        unit_price: Decimal::new(10000, 2), // 100.00 + 9% CGST (9.00) + 9% SGST (9.00) = 118.00
        line_total: Decimal::ZERO,
        commodity_code: Some("84818090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::new(18, 2),
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = in_pack.generate_einvoice(&inv).expect("generate IN GST invoice");
    assert!(art.validation.as_ref().unwrap().valid);
    let base_doc: Value = serde_json::from_slice(&art.content).unwrap();

    // (a) Tampered bypass: ItemList[0].OthChrg=50000, TotItemVal=50118, RndOffAmt=0.01, TotInvVal=118.01
    let mut tampered = base_doc.clone();
    tampered["ItemList"][0]["OthChrg"] = serde_json::json!(50000.0);
    tampered["ItemList"][0]["TotItemVal"] = serde_json::json!(50118.0);
    tampered["ValDtls"]["RndOffAmt"] = serde_json::json!(0.01);
    tampered["ValDtls"]["TotInvVal"] = serde_json::json!(118.01);
    let tampered_art = ComplianceArtifact {
        content: serde_json::to_vec_pretty(&tampered).unwrap(),
        ..art.clone()
    };
    let rep_tampered = in_pack.validate_artifact(&tampered_art).unwrap();
    assert!(
        !rep_tampered.valid,
        "tampered ItemList.OthChrg=50000 with RndOffAmt=0.01 & TotInvVal=118.01 MUST be rejected"
    );
    assert!(
        rep_tampered
            .errors
            .iter()
            .any(|e| e.contains("ValDtls.TotInvVal")),
        "expected ValDtls.TotInvVal reconciliation error, got {:?}",
        rep_tampered.errors
    );
    assert!(
        irp.submit(tampered_art).is_err(),
        "MockNicIrpTransport::submit MUST reject tampered ItemList.OthChrg bypass"
    );

    // (b) Valid invoice with item OthChrg=100.0, TotItemVal=218.0, TotInvVal=218.0 -> MUST PASS!
    let mut valid_oth = base_doc;
    valid_oth["ItemList"][0]["OthChrg"] = serde_json::json!(100.0);
    valid_oth["ItemList"][0]["TotItemVal"] = serde_json::json!(218.0);
    valid_oth["ValDtls"]["TotInvVal"] = serde_json::json!(218.0);
    let valid_oth_art = ComplianceArtifact {
        content: serde_json::to_vec_pretty(&valid_oth).unwrap(),
        ..art
    };
    let rep_valid_oth = in_pack.validate_artifact(&valid_oth_art).unwrap();
    assert!(
        rep_valid_oth.valid,
        "valid IN GST invoice with ItemList.OthChrg=100.0 and TotInvVal=218.0 MUST pass, got {:?}",
        rep_valid_oth.errors
    );
    let reg_valid_oth = irp
        .submit(valid_oth_art)
        .expect("MockNicIrpTransport::submit MUST register valid invoice with ItemList.OthChrg=100.0");
    assert!(reg_valid_oth.validation.as_ref().unwrap().valid);
}

#[test]
fn rt2_p6_p1_01_br_nfe_tpag_90_credit_note_roundtrip_and_standard_rejection() {
    let pack = BrNfePack::new();
    let sefaz = MockSefazTransport::new();

    // (1) CreditNote (finNFe="4") with payment_form="90" emits vPag=0.00, self-validates,
    //     and passes full MockSefazTransport round-trip!
    let mut cn = make_br_invoice("BR-P6-CN-90", "6001", br_sp_buyer(), None);
    cn.kind = InvoiceKind::CreditNote;
    cn.payment_form = "90".into();
    let cn_art = pack
        .generate_einvoice(&cn)
        .expect("BR CreditNote with payment_form='90' must generate cleanly");
    assert!(
        cn_art.validation.as_ref().unwrap().valid,
        "BR CreditNote with tPag='90' must self-validate, got {:?}",
        cn_art.validation.as_ref().unwrap().errors
    );
    let cn_xml = String::from_utf8(cn_art.content.clone()).unwrap();
    assert!(cn_xml.contains("<finNFe>4</finNFe>"));
    assert!(cn_xml.contains("<tPag>90</tPag><vPag>0.00</vPag>"));
    let auth = sefaz
        .submit(cn_art)
        .expect("MockSefazTransport must accept valid CreditNote with tPag='90' and vPag='0.00'");
    assert!(pack.validate_artifact(&auth).unwrap().valid);

    // (2) Standard invoice (finNFe="1") with payment_form="90" MUST be rejected at generation!
    let mut std_inv = make_br_invoice("BR-P6-STD-90", "6002", br_sp_buyer(), None);
    std_inv.kind = InvoiceKind::Standard;
    std_inv.payment_form = "90".into();
    let gen_err = pack
        .generate_einvoice(&std_inv)
        .expect_err("Standard BR NF-e (finNFe='1') must reject payment_form='90'");
    assert!(matches!(gen_err, bomcad_erp_core::ErpError::Validation(_)));

    // (3) External XML validation: finNFe="1" + tPag="90" (with non-zero vPag OR zero vPag) and
    //     mixed detPag list containing tPag="90" with non-zero vPag MUST be rejected!
    let mut std_ok = make_br_invoice("BR-P6-STD-15", "6003", br_sp_buyer(), None);
    std_ok.kind = InvoiceKind::Standard;
    std_ok.payment_form = "15".into();
    let ok_art = pack.generate_einvoice(&std_ok).unwrap();
    let ok_xml = String::from_utf8(ok_art.content.clone()).unwrap();

    // Tamper tPag 15 -> 90 on finNFe=1 (non-zero vPag)
    let bad_std_xml = ok_xml.replacen("<tPag>15</tPag>", "<tPag>90</tPag>", 1);
    let rep_bad_std = pack
        .validate_artifact(&ComplianceArtifact {
            content: bad_std_xml.into_bytes(),
            ..ok_art.clone()
        })
        .unwrap();
    assert!(!rep_bad_std.valid);
    assert!(
        rep_bad_std.errors.iter().any(|e| e.contains("YA02-20")),
        "expected YA02-20 error for finNFe=1 + tPag=90, got {:?}",
        rep_bad_std.errors
    );
    assert!(
        rep_bad_std.errors.iter().any(|e| e.contains("YA03-10")),
        "expected YA03-10 error for non-zero vPag on tPag=90, got {:?}",
        rep_bad_std.errors
    );

    // Mixed detPag on finNFe=4 where one detPag has tPag="90" and non-zero vPag must be rejected.
    let mixed_cn_xml = cn_xml.replacen(
        "<detPag><tPag>90</tPag><vPag>0.00</vPag></detPag>",
        "<detPag><tPag>90</tPag><vPag>10.00</vPag></detPag><detPag><tPag>15</tPag><vPag>10.00</vPag></detPag>",
        1,
    );
    let rep_mixed = pack
        .validate_artifact(&ComplianceArtifact {
            content: mixed_cn_xml.into_bytes(),
            ..ok_art
        })
        .unwrap();
    assert!(!rep_mixed.valid);
    assert!(
        rep_mixed.errors.iter().any(|e| e.contains("YA03-10")),
        "expected YA03-10 error on mixed detPag with non-zero tPag=90, got {:?}",
        rep_mixed.errors
    );
}

#[test]
fn rt2_p6_p1_02_and_03_in_gst_exact_state_code_match_and_sezwop_zero_tax() {
    let in_pack = InGstPack::new();
    let irp = MockNicIrpTransport::new();

    let mut inv = make_in_invoice("IN-P6-01", "6011", "INR", in_ka_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("IN-P6-PART"),
        description: "Controller Board".into(),
        quantity: Decimal::from(10),
        unit: Unit::Ea,
        unit_price: Decimal::new(10000, 2),
        line_total: Decimal::ZERO,
        commodity_code: Some("85371090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::new(18, 2),
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];
    let art = in_pack.generate_einvoice(&inv).unwrap();
    assert!(art.validation.as_ref().unwrap().valid);
    let base_doc: Value = serde_json::from_slice(&art.content).unwrap();

    // (RT2-P6-P1-02a) 1-digit SellerDtls.Stcd="2" against "29..." GSTIN + illegal IGST MUST be rejected!
    let mut bad_seller_stcd = base_doc.clone();
    bad_seller_stcd["SellerDtls"]["Stcd"] = serde_json::json!("2");
    bad_seller_stcd["ItemList"][0]["CgstAmt"] = serde_json::json!(0.0);
    bad_seller_stcd["ItemList"][0]["SgstAmt"] = serde_json::json!(0.0);
    bad_seller_stcd["ItemList"][0]["IgstAmt"] = serde_json::json!(180.0);
    bad_seller_stcd["ValDtls"]["CgstVal"] = serde_json::json!(0.0);
    bad_seller_stcd["ValDtls"]["SgstVal"] = serde_json::json!(0.0);
    bad_seller_stcd["ValDtls"]["IgstVal"] = serde_json::json!(180.0);
    let bad_seller_art = ComplianceArtifact {
        content: serde_json::to_vec_pretty(&bad_seller_stcd).unwrap(),
        ..art.clone()
    };
    let rep_seller = in_pack.validate_artifact(&bad_seller_art).unwrap();
    assert!(
        !rep_seller.valid,
        "1-digit SellerDtls.Stcd='2' against GSTIN '29...' MUST be rejected"
    );
    assert!(
        rep_seller
            .errors
            .iter()
            .any(|e| e.contains("[GSTIN-Seller]") && e.contains("Stcd")),
        "expected GSTIN-Seller Stcd mismatch, got {:?}",
        rep_seller.errors
    );
    assert!(irp.submit(bad_seller_art).is_err());

    // (RT2-P6-P1-02b) 1-digit BuyerDtls.Stcd="2" against "29..." buyer GSTIN MUST also be rejected!
    let mut bad_buyer_stcd = base_doc.clone();
    bad_buyer_stcd["BuyerDtls"]["Stcd"] = serde_json::json!("2");
    let rep_buyer = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&bad_buyer_stcd).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_buyer.valid,
        "1-digit BuyerDtls.Stcd='2' against buyer GSTIN '29...' MUST be rejected"
    );
    assert!(
        rep_buyer
            .errors
            .iter()
            .any(|e| e.contains("[GSTIN-Buyer]") && e.contains("Stcd")),
        "expected GSTIN-Buyer Stcd mismatch, got {:?}",
        rep_buyer.errors
    );

    // (RT2-P6-P1-03a) Compliant zero-tax SEZWOP (GstRt=18, IgstAmt=0, CgstAmt=0, SgstAmt=0) MUST PASS!
    let mut sezwop_ok = base_doc.clone();
    sezwop_ok["TranDtls"]["SupTyp"] = serde_json::json!("SEZWOP");
    sezwop_ok["ItemList"][0]["CgstAmt"] = serde_json::json!(0.0);
    sezwop_ok["ItemList"][0]["SgstAmt"] = serde_json::json!(0.0);
    sezwop_ok["ItemList"][0]["IgstAmt"] = serde_json::json!(0.0);
    sezwop_ok["ItemList"][0]["TotItemVal"] = serde_json::json!(1000.0);
    sezwop_ok["ValDtls"]["CgstVal"] = serde_json::json!(0.0);
    sezwop_ok["ValDtls"]["SgstVal"] = serde_json::json!(0.0);
    sezwop_ok["ValDtls"]["IgstVal"] = serde_json::json!(0.0);
    sezwop_ok["ValDtls"]["TotInvVal"] = serde_json::json!(1000.0);
    let rep_sezwop_ok = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&sezwop_ok).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        rep_sezwop_ok.valid,
        "valid zero-tax SEZWOP with statutory GstRt=18 MUST pass, got {:?}",
        rep_sezwop_ok.errors
    );

    // (RT2-P6-P1-03b) Illegal non-zero IGST=180 on SEZWOP MUST BE REJECTED!
    let mut sezwop_bad = sezwop_ok;
    sezwop_bad["ItemList"][0]["IgstAmt"] = serde_json::json!(180.0);
    sezwop_bad["ItemList"][0]["TotItemVal"] = serde_json::json!(1180.0);
    sezwop_bad["ValDtls"]["IgstVal"] = serde_json::json!(180.0);
    sezwop_bad["ValDtls"]["TotInvVal"] = serde_json::json!(1180.0);
    let rep_sezwop_bad = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&sezwop_bad).unwrap(),
            ..art
        })
        .unwrap();
    assert!(
        !rep_sezwop_bad.valid,
        "SEZWOP with illegal non-zero IGST=180 MUST be rejected"
    );
    assert!(
        rep_sezwop_bad
            .errors
            .iter()
            .any(|e| e.contains("SEZWOP") && e.contains("zero CGST/SGST/IGST")),
        "expected SEZWOP zero-tax error, got {:?}",
        rep_sezwop_bad.errors
    );
}

// ============================================================================
// Wave 8 Pass 7 Permanent Regression Tests (RT2-P7-P0-01, RT2-P7-P1-01)
// ============================================================================

#[test]
fn rt2_p7_p0_01_xxe_doctype_entity_blocked_in_br_nfe_and_c14n() {
    use bomcad_compliance_global::util::canonicalize_xml_c14n;

    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cargo_toml = manifest_dir.join("Cargo.toml");
    assert!(cargo_toml.exists());
    let file_uri = format!("file://{}", cargo_toml.display());

    let xxe_param = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE x [<!ENTITY % f SYSTEM \"{file_uri}\">%f;]><x/>"
    );
    let xxe_general = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE a [<!ENTITY xxe SYSTEM \"{file_uri}\">]><a>&xxe;</a>"
    );
    let utf16le_xxe: Vec<u8> = xxe_param
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();

    let br = BrNfePack::new();
    for (name, bytes) in [
        ("BR param-xxe", xxe_param.as_bytes()),
        ("BR general-xxe", xxe_general.as_bytes()),
        ("BR utf16le-xxe", utf16le_xxe.as_slice()),
    ] {
        let rep = br
            .validate_artifact(&ComplianceArtifact {
                format: "BR-NFe-4.00".into(),
                mime_type: "application/xml".into(),
                filename: "nfe.xml".into(),
                content: bytes.to_vec(),
                fiscal_uuid: None,
                digital_signature: None,
                validation: None,
            })
            .unwrap();
        assert!(!rep.valid, "{name} MUST reject XXE/DOCTYPE payload");
        assert!(
            rep.errors.iter().any(|e| e.contains("[XML-Security]")),
            "{name} expected [XML-Security] error, got {:?}",
            rep.errors
        );
        for err in &rep.errors {
            assert!(
                !err.contains("[package]") && !err.contains("bomcad-compliance-global"),
                "{name} leaked Cargo.toml content: {err}"
            );
        }
    }

    // c14n MUST reject DOCTYPE/ENTITY before spawning xmllint --c14n.
    let err = canonicalize_xml_c14n(&xxe_general).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("[XML-Security]"), "expected [XML-Security], got {msg}");
    assert!(
        !msg.contains("[package]") && !msg.contains("bomcad-compliance-global"),
        "c14n leaked Cargo.toml content: {msg}"
    );
}

#[test]
fn rt2_p7_p1_01_india_gst_rejects_sub_1e28_and_out_of_precision_json_floats() {
    let in_pack = InGstPack::new();
    let mut base_inv = make_in_invoice("IN-P7-MATH", "7001", "INR", in_ka_buyer(), None);
    base_inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("MOTOR-01"),
        description: "BLDC Motor Controller".into(),
        quantity: Decimal::from(100),
        unit: Unit::Ea,
        unit_price: Decimal::from(500),
        line_total: Decimal::ZERO,
        commodity_code: Some("85044090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::new(18, 2),
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = in_pack.generate_einvoice(&base_inv).unwrap();
    let baseline: serde_json::Value = serde_json::from_slice(&art.content).unwrap();
    let rep_base = in_pack.validate_artifact(&art).unwrap();
    assert!(rep_base.valid, "baseline IN GST invoice must pass: {:?}", rep_base.errors);

    // Repro 1: TotAmt = 1e-29 with fabricated AssAmt = 999999.00 & matching GST/ValDtls MUST FAIL!
    let mut forged_tot = baseline.clone();
    forged_tot["ItemList"][0]["TotAmt"] = serde_json::json!(1e-29_f64);
    forged_tot["ItemList"][0]["Discount"] = serde_json::json!(0.0);
    forged_tot["ItemList"][0]["AssAmt"] = serde_json::json!(999999.0);
    forged_tot["ItemList"][0]["CgstAmt"] = serde_json::json!(89999.91);
    forged_tot["ItemList"][0]["SgstAmt"] = serde_json::json!(89999.91);
    forged_tot["ItemList"][0]["IgstAmt"] = serde_json::json!(0.0);
    forged_tot["ItemList"][0]["TotItemVal"] = serde_json::json!(1179998.82);
    forged_tot["ValDtls"]["AssVal"] = serde_json::json!(999999.0);
    forged_tot["ValDtls"]["CgstVal"] = serde_json::json!(89999.91);
    forged_tot["ValDtls"]["SgstVal"] = serde_json::json!(89999.91);
    forged_tot["ValDtls"]["IgstVal"] = serde_json::json!(0.0);
    forged_tot["ValDtls"]["TotInvVal"] = serde_json::json!(1179998.82);
    // Re-sign is not present on unsigned artifact, validate directly.
    let rep_forged_tot = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&forged_tot).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_forged_tot.valid,
        "IN GST with TotAmt=1e-29 MUST NOT bypass [GST-Math]"
    );
    assert!(
        rep_forged_tot
            .errors
            .iter()
            .any(|e| e.contains("[GST-Math]") && e.contains("TotAmt")),
        "expected [GST-Math] error mentioning TotAmt, got {:?}",
        rep_forged_tot.errors
    );

    // Repro 2: UnitPrice = 1e-29 MUST FAIL with explicit [GST-Math] error!
    let mut forged_up = baseline.clone();
    forged_up["ItemList"][0]["UnitPrice"] = serde_json::json!(1e-29_f64);
    let rep_forged_up = in_pack
        .validate_artifact(&ComplianceArtifact {
            content: serde_json::to_vec_pretty(&forged_up).unwrap(),
            ..art.clone()
        })
        .unwrap();
    assert!(
        !rep_forged_up.valid,
        "IN GST with UnitPrice=1e-29 MUST NOT bypass [GST-Math]"
    );
    assert!(
        rep_forged_up
            .errors
            .iter()
            .any(|e| e.contains("[GST-Math]") && e.contains("UnitPrice")),
        "expected [GST-Math] error mentioning UnitPrice, got {:?}",
        rep_forged_up.errors
    );

    // Repro 3: Optional fields with sub-1e-28 floats (Qty, Discount, ValDtls.OthChrg) MUST FAIL!
    for (label, mut doc, needle) in [
        (
            "Qty=1e-29",
            {
                let mut d = baseline.clone();
                d["ItemList"][0]["Qty"] = serde_json::json!(1e-29_f64);
                d
            },
            "Qty",
        ),
        (
            "Discount=1e-29",
            {
                let mut d = baseline.clone();
                d["ItemList"][0]["Discount"] = serde_json::json!(1e-29_f64);
                d
            },
            "Discount",
        ),
        (
            "ValDtls.OthChrg=1e-29",
            {
                let mut d = baseline.clone();
                d["ValDtls"]["OthChrg"] = serde_json::json!(1e-29_f64);
                d
            },
            "OthChrg",
        ),
    ] {
        let rep = in_pack
            .validate_artifact(&ComplianceArtifact {
                content: serde_json::to_vec_pretty(&doc).unwrap(),
                ..art.clone()
            })
            .unwrap();
        assert!(!rep.valid, "{label} MUST be rejected");
        assert!(
            rep.errors
                .iter()
                .any(|e| e.contains("[GST-Math]") && e.contains(needle)),
            "{label} expected [GST-Math] error mentioning {needle}, got {:?}",
            rep.errors
        );
        let _ = &mut doc;
    }
}

// ============================================================================
// RT-2 Regression Test: Brazil SEFAZ NF-e 4.00 Full vNF Formula, indTot="0",
// and All 9 ChaveAcesso Cross-Checks
// ============================================================================

#[test]
fn rt2_br_nfe_full_vnf_formula_indtot_zero_and_all_9_chave_checks() {
    let a1 = RsaX509Credentials::generate_rsa2048("BR-RT2-TEST", "BOMCAD", "BR", None)
        .expect("generate self-signed A1");
    let pack = BrNfePack::new().with_a1_cert(a1.clone());

    let mut inv = make_br_invoice("BR-RT2-001", "8801", br_rj_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("BR-RT2-MOTOR"),
        description: "Motor Trifasico 15kW".into(),
        quantity: Decimal::from(1),
        unit: Unit::Ea,
        unit_price: Decimal::new(100000, 2), // R$ 1,000.00 -> vIPI=50.00 -> vNF=1050.00
        line_total: Decimal::ZERO,
        commodity_code: Some("85015210".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = pack.generate_einvoice(&inv).expect("generate valid BR NF-e");
    let base_xml = String::from_utf8(art.content.clone()).unwrap();
    assert!(pack.validate_artifact(&art).unwrap().valid);

    let inf_start = base_xml.find("<infNFe").unwrap();
    let inf_end = base_xml.find("</infNFe>").unwrap() + "</infNFe>".len();
    let base_inf = &base_xml[inf_start..inf_end];

    let validate_mutated = |mut_inf: &str| {
        let signed = resign_nfe_inf(&base_xml, mut_inf, &a1);
        pack.validate_artifact(&ComplianceArtifact {
            content: signed.into_bytes(),
            ..art.clone()
        })
        .unwrap()
    };

    // 1. Full SEFAZ NF-e 4.00 vNF formula:
    //    vNF = vProd - vDesc - vICMSDeson + vST + vFCPST + vFrete + vSeg + vOutro + vII + vIPI + vIPIDevol
    //    Baseline vProd=1000.00, vIPI=50.00 -> vNF=1050.00.
    //    With item-level + ICMSTot vICMSDeson=25.00, vFCPST=10.00, vIPIDevol=5.00 -> expected vNF = 1050 - 25 + 10 + 5 = 1040.00.
    let orig_icms00 = "<ICMS><ICMS00><orig>0</orig><CST>00</CST><modBC>3</modBC><vBC>1000.00</vBC><pICMS>12.00</pICMS><vICMS>120.00</vICMS></ICMS00></ICMS>";
    let icms90_with_fcpst_and_deson = "<ICMS><ICMS90><orig>0</orig><CST>90</CST><modBC>3</modBC><vBC>1000.00</vBC><pICMS>12.00</pICMS><vICMS>120.00</vICMS><modBCST>4</modBCST><vBCST>1000.00</vBCST><pICMSST>18.00</pICMSST><vICMSST>0.00</vICMSST><vBCFCPST>1000.00</vBCFCPST><pFCPST>1.00</pFCPST><vFCPST>10.00</vFCPST><vICMSDeson>25.00</vICMSDeson><motDesICMS>9</motDesICMS></ICMS90></ICMS>";
    let valid_vnf_inf = base_inf
        .replacen(orig_icms00, icms90_with_fcpst_and_deson, 1)
        .replacen(
            "</imposto></det>",
            "</imposto><impostoDevol><pDevol>10.00</pDevol><IPI><vIPIDevol>5.00</vIPIDevol></IPI></impostoDevol></det>",
            1,
        )
        .replacen("<vICMSDeson>0.00</vICMSDeson>", "<vICMSDeson>25.00</vICMSDeson>", 1)
        .replacen("<vBCST>0.00</vBCST>", "<vBCST>1000.00</vBCST>", 1)
        .replacen("<vFCPST>0.00</vFCPST>", "<vFCPST>10.00</vFCPST>", 1)
        .replacen("<vIPIDevol>0.00</vIPIDevol>", "<vIPIDevol>5.00</vIPIDevol>", 1)
        .replacen("<vNF>1050.00</vNF>", "<vNF>1040.00</vNF>", 1)
        .replacen("<vPag>1050.00</vPag>", "<vPag>1040.00</vPag>", 1);
    let rep_vnf_ok = validate_mutated(&valid_vnf_inf);
    assert!(
        rep_vnf_ok.valid,
        "NF-e with non-zero vICMSDeson/vFCPST/vIPIDevol reconciling vNF=1040.00 must validate: {:?}",
        rep_vnf_ok.errors
    );

    // Leaving vNF at 1050.00 when vICMSDeson=25.00 MUST FAIL [NFe-Math] ICMSTot/vNF!
    let icms90_deson_only = "<ICMS><ICMS90><orig>0</orig><CST>90</CST><modBC>3</modBC><vBC>1000.00</vBC><pICMS>12.00</pICMS><vICMS>120.00</vICMS><vICMSDeson>25.00</vICMSDeson><motDesICMS>9</motDesICMS></ICMS90></ICMS>";
    let bad_vnf_inf = base_inf
        .replacen(orig_icms00, icms90_deson_only, 1)
        .replacen("<vICMSDeson>0.00</vICMSDeson>", "<vICMSDeson>25.00</vICMSDeson>", 1);
    let rep_vnf_bad = validate_mutated(&bad_vnf_inf);
    assert!(
        !rep_vnf_bad.valid,
        "NF-e ignoring vICMSDeson in ICMSTot/vNF MUST fail validation"
    );
    assert!(
        rep_vnf_bad.errors.iter().any(|e| e.contains("ICMSTot/vNF")),
        "expected ICMSTot/vNF error, got {:?}",
        rep_vnf_bad.errors
    );

    // 2. <det><prod><indTot>0</indTot> MUST be excluded from sum_vprod reconciliation against ICMSTot/vProd!
    let det2_indtot_0 = "\
<det nItem=\"2\">\
<prod>\
<cProd>SAMPLE-NO-TOT</cProd>\
<cEAN>SEM GTIN</cEAN>\
<xProd>Amostra Sem Composicao Total</xProd>\
<NCM>85015210</NCM>\
<CFOP>6101</CFOP>\
<uCom>UN</uCom>\
<qCom>1.0000</qCom>\
<vUnCom>500.0000</vUnCom>\
<vProd>500.00</vProd>\
<cEANTrib>SEM GTIN</cEANTrib>\
<uTrib>UN</uTrib>\
<qTrib>1.0000</qTrib>\
<vUnTrib>500.0000</vUnTrib>\
<indTot>0</indTot>\
</prod>\
<imposto>\
<vTotTrib>0.00</vTotTrib>\
<ICMS><ICMS40><orig>0</orig><CST>41</CST></ICMS40></ICMS>\
<IPI><cEnq>999</cEnq><IPINT><CST>53</CST></IPINT></IPI>\
<PIS><PISNT><CST>08</CST></PISNT></PIS>\
<COFINS><COFINSNT><CST>08</CST></COFINSNT></COFINS>\
</imposto>\
</det>";
    let with_indtot_0 = base_inf.replacen("<total>", &format!("{det2_indtot_0}<total>"), 1);
    let rep_indtot_0 = validate_mutated(&with_indtot_0);
    assert!(
        rep_indtot_0.valid,
        "NF-e item with indTot=0 must NOT be added to sum_vprod: {:?}",
        rep_indtot_0.errors
    );

    // Flipping that exact item to indTot=1 without adding 500.00 to ICMSTot/vProd MUST FAIL!
    let with_indtot_1 = with_indtot_0.replacen("<indTot>0</indTot>", "<indTot>1</indTot>", 1);
    let rep_indtot_1 = validate_mutated(&with_indtot_1);
    assert!(
        !rep_indtot_1.valid,
        "NF-e item with indTot=1 omitted from ICMSTot/vProd MUST fail validation"
    );
    assert!(
        rep_indtot_1.errors.iter().any(|e| e.contains("ICMSTot/vProd")),
        "expected ICMSTot/vProd error, got {:?}",
        rep_indtot_1.errors
    );

    // 3. All 9 ChaveAcesso cross-checks against <ide> and <emit>:
    //    cUF, AAMM (from dhEmi), CNPJ, mod, serie, nNF, tpEmis, cNF, cDV!
    let chave_str = art.fiscal_uuid.as_deref().unwrap();
    let parts = verify_chave_acesso(chave_str).unwrap();

    let wrong_month = if parts.aamm.ends_with("01") { "02" } else { "01" };
    let wrong_dhemi = format!("20{}-{wrong_month}-15T10:00:00-03:00", &parts.aamm[..2]);
    let dh_start = base_inf.find("<dhEmi>").unwrap() + "<dhEmi>".len();
    let dh_end = base_inf[dh_start..].find("</dhEmi>").unwrap() + dh_start;
    let orig_dhemi = &base_inf[dh_start..dh_end];

    let wrong_cnf = if parts.cnf == "99999999" { "11111111" } else { "99999999" };
    let wrong_cdv = (parts.cdv + 1) % 10;
    let alt_cnpj = compute_cnpj_with_check_digits("556667770001").unwrap();

    let mutations: Vec<(&str, String)> = vec![
        ("cUF", base_inf.replacen(&format!("<cUF>{}</cUF>", parts.cuf), "<cUF>33</cUF>", 1)),
        ("dhEmi", base_inf.replacen(orig_dhemi, &wrong_dhemi, 1)),
        ("CNPJ", base_inf.replacen(&format!("<CNPJ>{}</CNPJ>", parts.cnpj), &format!("<CNPJ>{alt_cnpj}</CNPJ>"), 1)),
        ("mod", base_inf.replacen("<mod>55</mod>", "<mod>65</mod>", 1)),
        ("serie", base_inf.replacen("<serie>1</serie>", "<serie>2</serie>", 1)),
        ("nNF", base_inf.replacen("<nNF>8801</nNF>", "<nNF>8802</nNF>", 1)),
        ("tpEmis", base_inf.replacen("<tpEmis>1</tpEmis>", "<tpEmis>9</tpEmis>", 1)),
        ("cNF", base_inf.replacen(&format!("<cNF>{}</cNF>", parts.cnf), &format!("<cNF>{wrong_cnf}</cNF>"), 1)),
        ("cDV", base_inf.replacen(&format!("<cDV>{}</cDV>", parts.cdv), &format!("<cDV>{wrong_cdv}</cDV>"), 1)),
    ];

    for (field, mutated_inf) in mutations {
        let rep = validate_mutated(&mutated_inf);
        assert!(
            !rep.valid,
            "ChaveAcesso mismatch on <{field}> MUST fail validation"
        );
        assert!(
            rep.errors
                .iter()
                .any(|e| e.contains("[ChaveAcesso]") && e.contains(field)),
            "expected [ChaveAcesso] error mentioning '{field}', got {:?}",
            rep.errors
        );
    }
}

#[test]
fn rt2_p1_02_br_nfe_reconciles_all_9_det_adjustment_fields_against_icmstot() {
    let a1 = RsaX509Credentials::generate_rsa2048("BR-RT2-P1-02", "BOMCAD", "BR", None)
        .expect("generate self-signed A1");
    let pack = BrNfePack::new().with_a1_cert(a1.clone());
    let sefaz = MockSefazTransport::new();

    let mut inv = make_br_invoice("BR-RT2-P1-02", "8902", br_rj_buyer(), None);
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("BR-ADJ-VALVE"),
        description: "Valvula Proporcional Industrial".into(),
        quantity: Decimal::from(1),
        unit: Unit::Ea,
        unit_price: Decimal::new(1000000, 2), // R$ 10,000.00 -> vIPI=500.00 -> vNF=10500.00
        line_total: Decimal::ZERO,
        commodity_code: Some("84818090".into()),
        tax_category: String::new(),
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];

    let art = pack.generate_einvoice(&inv).expect("generate baseline BR NF-e");
    let base_xml = String::from_utf8(art.content.clone()).unwrap();
    assert!(pack.validate_artifact(&art).unwrap().valid);

    let inf_start = base_xml.find("<infNFe").unwrap();
    let inf_end = base_xml.find("</infNFe>").unwrap() + "</infNFe>".len();
    let base_inf = &base_xml[inf_start..inf_end];

    let resign_art = |mut_inf: &str| {
        let signed = resign_nfe_inf(&base_xml, mut_inf, &a1);
        ComplianceArtifact {
            content: signed.into_bytes(),
            ..art.clone()
        }
    };

    // 1. Fabricating ANY of the 9 ICMSTot adjustment fields (even while keeping vNF & vPag
    //    internally balanced!) MUST be rejected by BOTH validate_artifact and MockSefazTransport!
    let fabricated_cases: &[(&str, &str, &str)] = &[
        ("vDesc", "9999.00", "501.00"),          // 10500 - 9999 = 501.00
        ("vICMSDeson", "10000.00", "500.00"),    // 10500 - 10000 = 500.00
        ("vFrete", "250.00", "10750.00"),        // 10500 + 250 = 10750.00
        ("vSeg", "100.00", "10600.00"),          // 10500 + 100 = 10600.00
        ("vOutro", "75.00", "10575.00"),         // 10500 + 75 = 10575.00
        ("vST", "300.00", "10800.00"),           // 10500 + 300 = 10800.00
        ("vFCPST", "50.00", "10550.00"),         // 10500 + 50 = 10550.00
        ("vII", "400.00", "10900.00"),           // 10500 + 400 = 10900.00
        ("vIPIDevol", "80.00", "10580.00"),      // 10500 + 80 = 10580.00
    ];

    for &(tag, fake_val, new_vnf) in fabricated_cases {
        let mut_inf = base_inf
            .replacen(
                &format!("<{tag}>0.00</{tag}>"),
                &format!("<{tag}>{fake_val}</{tag}>"),
                1,
            )
            .replacen("<vNF>10500.00</vNF>", &format!("<vNF>{new_vnf}</vNF>"), 1)
            .replacen("<vPag>10500.00</vPag>", &format!("<vPag>{new_vnf}</vPag>"), 1);
        let mutated_art = resign_art(&mut_inf);

        let rep = pack.validate_artifact(&mutated_art).unwrap();
        assert!(
            !rep.valid,
            "fabricated header ICMSTot/{tag}={fake_val} without matching <det> MUST be rejected"
        );
        assert!(
            rep.errors
                .iter()
                .any(|e| e.contains("[NFe-Math]") && e.contains(&format!("ICMSTot/{tag}"))),
            "expected [NFe-Math] ICMSTot/{tag} mismatch error, got {:?}",
            rep.errors
        );
        assert!(
            sefaz.submit(mutated_art).is_err(),
            "MockSefazTransport::submit MUST reject fabricated ICMSTot/{tag}={fake_val}"
        );
    }

    // 2. Phantom discount on an `indTot="0"` item MUST NOT be accepted in ICMSTot/vDesc!
    let det2_indtot0_disc = "\
<det nItem=\"2\">\
<prod>\
<cProd>BONUS-INDTOT0</cProd>\
<cEAN>SEM GTIN</cEAN>\
<xProd>Amostra Nao Totalizada</xProd>\
<NCM>84818090</NCM>\
<CFOP>6101</CFOP>\
<uCom>UN</uCom>\
<qCom>1.0000</qCom>\
<vUnCom>500.0000</vUnCom>\
<vProd>500.00</vProd>\
<cEANTrib>SEM GTIN</cEANTrib>\
<uTrib>UN</uTrib>\
<qTrib>1.0000</qTrib>\
<vUnTrib>500.0000</vUnTrib>\
<vDesc>500.00</vDesc>\
<indTot>0</indTot>\
</prod>\
<imposto>\
<vTotTrib>0.00</vTotTrib>\
<ICMS><ICMS40><orig>0</orig><CST>41</CST></ICMS40></ICMS>\
<IPI><cEnq>999</cEnq><IPINT><CST>53</CST></IPINT></IPI>\
<PIS><PISNT><CST>08</CST></PISNT></PIS>\
<COFINS><COFINSNT><CST>08</CST></COFINSNT></COFINS>\
</imposto>\
</det>";
    let phantom_disc_inf = base_inf
        .replacen("<total>", &format!("{det2_indtot0_disc}<total>"), 1)
        .replacen("<vDesc>0.00</vDesc>", "<vDesc>500.00</vDesc>", 1)
        .replacen("<vNF>10500.00</vNF>", "<vNF>10000.00</vNF>", 1)
        .replacen("<vPag>10500.00</vPag>", "<vPag>10000.00</vPag>", 1);
    let rep_phantom = pack.validate_artifact(&resign_art(&phantom_disc_inf)).unwrap();
    assert!(
        !rep_phantom.valid,
        "vDesc on indTot=0 item MUST NOT reconcile with ICMSTot/vDesc"
    );
    assert!(
        rep_phantom.errors.iter().any(|e| e.contains("ICMSTot/vDesc")),
        "expected ICMSTot/vDesc error for indTot=0 discount, got {:?}",
        rep_phantom.errors
    );

    // 3. Legitimate NF-e with ALL 9 adjustment fields genuinely populated at <det> level and
    //    matching ICMSTot + vNF + vPag MUST pass offline XSD, validate_artifact, and SEFAZ submit!
    //    vProd=10000.00, vIPI=500.00, vFrete=40.00, vSeg=15.00, vDesc=30.00, vOutro=12.00,
    //    vICMSDeson=25.00, vICMSST=60.00, vFCPST=10.00, vII=80.00, vIPIDevol=5.00
    //    vNF = 10000 - 30 - 25 + 60 + 10 + 40 + 15 + 12 + 80 + 500 + 5 = 10667.00
    let orig_icms00 = "<ICMS><ICMS00><orig>0</orig><CST>00</CST><modBC>3</modBC><vBC>10000.00</vBC><pICMS>12.00</pICMS><vICMS>1200.00</vICMS></ICMS00></ICMS>";
    let icms90_full = "<ICMS><ICMS90><orig>0</orig><CST>90</CST><modBC>3</modBC><vBC>10000.00</vBC><pICMS>12.00</pICMS><vICMS>1200.00</vICMS><modBCST>4</modBCST><vBCST>10000.00</vBCST><pICMSST>18.00</pICMSST><vICMSST>60.00</vICMSST><vBCFCPST>10000.00</vBCFCPST><pFCPST>0.10</pFCPST><vFCPST>10.00</vFCPST><vICMSDeson>25.00</vICMSDeson><motDesICMS>9</motDesICMS></ICMS90></ICMS>";
    let valid_all9_inf = base_inf
        .replacen(
            "<indTot>1</indTot>",
            "<vFrete>40.00</vFrete><vSeg>15.00</vSeg><vDesc>30.00</vDesc><vOutro>12.00</vOutro><indTot>1</indTot>",
            1,
        )
        .replacen(orig_icms00, icms90_full, 1)
        .replacen(
            "</IPI>",
            "</IPI><II><vBC>1000.00</vBC><vDespAdu>0.00</vDespAdu><vII>80.00</vII><vIOF>0.00</vIOF></II>",
            1,
        )
        .replacen(
            "</imposto></det>",
            "</imposto><impostoDevol><pDevol>1.00</pDevol><IPI><vIPIDevol>5.00</vIPIDevol></IPI></impostoDevol></det>",
            1,
        )
        .replacen("<vICMSDeson>0.00</vICMSDeson>", "<vICMSDeson>25.00</vICMSDeson>", 1)
        .replacen("<vBCST>0.00</vBCST>", "<vBCST>10000.00</vBCST>", 1)
        .replacen("<vST>0.00</vST>", "<vST>60.00</vST>", 1)
        .replacen("<vFCPST>0.00</vFCPST>", "<vFCPST>10.00</vFCPST>", 1)
        .replacen("<vFrete>0.00</vFrete>", "<vFrete>40.00</vFrete>", 1)
        .replacen("<vSeg>0.00</vSeg>", "<vSeg>15.00</vSeg>", 1)
        .replacen("<vDesc>0.00</vDesc>", "<vDesc>30.00</vDesc>", 1)
        .replacen("<vII>0.00</vII>", "<vII>80.00</vII>", 1)
        .replacen("<vIPIDevol>0.00</vIPIDevol>", "<vIPIDevol>5.00</vIPIDevol>", 1)
        .replacen("<vOutro>0.00</vOutro>", "<vOutro>12.00</vOutro>", 1)
        .replacen("<vNF>10500.00</vNF>", "<vNF>10667.00</vNF>", 1)
        .replacen("<vPag>10500.00</vPag>", "<vPag>10667.00</vPag>", 1);

    let valid_all9_art = resign_art(&valid_all9_inf);
    let rep_all9 = pack.validate_artifact(&valid_all9_art).unwrap();
    assert!(
        rep_all9.valid,
        "NF-e with all 9 <det> adjustment fields matching ICMSTot MUST pass: {:?}",
        rep_all9.errors
    );
    let authorized = sefaz
        .submit(valid_all9_art)
        .expect("MockSefazTransport::submit must authorize balanced 9-adjustment NF-e");
    assert!(pack.validate_artifact(&authorized).unwrap().valid);
}

#[test]
fn rt3_p1_07_rt4_p1_6_hostile_decimal_overflow_br_nfe_and_in_gst() {
    // 1. India GST (`in_gst`): hostile AssAmt = Decimal::MAX * GstRt = 100000 (intra & inter)
    //    AND multi-item Decimal::MAX + Decimal::MAX sum overflow MUST return valid=false with ZERO panic!
    let in_pack = InGstPack::new();
    let base_intra_art = in_pack
        .generate_einvoice(&make_in_invoice(
            "INV-IN-OVF-1",
            "8801",
            "INR",
            in_ka_buyer(),
            None,
        ))
        .unwrap();
    let base_inter_art = in_pack
        .generate_einvoice(&make_in_invoice(
            "INV-IN-OVF-2",
            "8802",
            "INR",
            in_mh_buyer(),
            None,
        ))
        .unwrap();

    for (label, base_art) in [
        ("intra-state", &base_intra_art),
        ("inter-state", &base_inter_art),
    ] {
        let mut doc: Value = serde_json::from_slice(&base_art.content).unwrap();
        let max_str = Decimal::MAX.to_string();
        doc["ItemList"][0]["AssAmt"] = Value::String(max_str.clone());
        doc["ItemList"][0]["TotAmt"] = Value::String(max_str.clone());
        doc["ItemList"][0]["GstRt"] = serde_json::json!(100000);
        doc["ItemList"][0]["TotItemVal"] = Value::String(max_str.clone());
        doc["ValDtls"]["AssVal"] = Value::String(max_str.clone());
        doc["ValDtls"]["TotInvVal"] = Value::String(max_str.clone());
        // Add a second item with AssAmt = Decimal::MAX to trigger checked summation overflow too.
        let mut item2 = doc["ItemList"][0].clone();
        item2["SlNo"] = Value::String("2".into());
        doc["ItemList"].as_array_mut().unwrap().push(item2);

        let hostile_art = ComplianceArtifact {
            content: serde_json::to_vec(&doc).unwrap(),
            ..base_art.clone()
        };
        let rep = in_pack
            .validate_artifact(&hostile_art)
            .expect("hostile India GST overflow must return Ok(ValidationReport) without panic");
        assert!(
            !rep.valid,
            "hostile India GST ({label}) Decimal overflow MUST return valid=false"
        );
        assert!(
            rep.errors.iter().any(|e| e.contains("numeric overflow")),
            "expected numeric overflow error for India GST ({label}), got {:?}",
            rep.errors
        );
    }

    // 2. Brazil NF-e (`br_nfe`): hostile 10^20 * 10^20 (qCom * vUnCom), 10^28 * 18 (vBC * pICMS),
    //    and Decimal::MAX + Decimal::MAX sums MUST return valid=false with ZERO panic!
    let br_pack = BrNfePack::new();
    let br_art = br_pack
        .generate_einvoice(&make_br_invoice("BR-OVF-001", "8801", br_sp_buyer(), None))
        .unwrap();
    let br_xml = String::from_utf8(br_art.content.clone()).unwrap();
    let max_str = Decimal::MAX.to_string();
    let hostile_br_xml = br_xml
        .replacen("<qCom>4.0000</qCom>", "<qCom>100000000000000000000</qCom>", 1)
        .replacen(
            "<vUnCom>2500.0000</vUnCom>",
            "<vUnCom>100000000000000000000</vUnCom>",
            1,
        )
        .replacen(
            "<vBC>10000.00</vBC>",
            "<vBC>10000000000000000000000000000</vBC>",
            1,
        )
        .replacen(
            "<vProd>10000.00</vProd>",
            &format!("<vProd>{max_str}</vProd>"),
            1,
        )
        .replacen(
            "<vProd>4500.00</vProd>",
            &format!("<vProd>{max_str}</vProd>"),
            1,
        );
    assert_ne!(hostile_br_xml, br_xml, "BR hostile XML substitution must apply");
    let hostile_br_art = ComplianceArtifact {
        content: hostile_br_xml.into_bytes(),
        ..br_art
    };
    let br_rep = br_pack
        .validate_artifact(&hostile_br_art)
        .expect("hostile Brazil NF-e overflow must return Ok(ValidationReport) without panic");
    assert!(
        !br_rep.valid,
        "hostile Brazil NF-e Decimal overflow MUST return valid=false"
    );
    assert!(
        br_rep.errors.iter().any(|e| e.contains("numeric overflow")),
        "expected numeric overflow error for Brazil NF-e, got {:?}",
        br_rep.errors
    );
}
