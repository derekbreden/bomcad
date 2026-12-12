use bomcad_compliance_global::{
    BrNfePack, InGstPack, MockNicIrpTransport, MockSefazTransport, NicIrpRegisteredEnvelope,
    compute_chave_dv, compute_cnpj_with_check_digits, compute_irn, generate_chave_acesso,
    indian_financial_year, lookup_ibge_state, lookup_in_state, make_valid_gstin,
    resolve_ibge_municipality, validate_cnpj, validate_gstin, verify_chave_acesso,
    verify_nfe_signature, verify_rs256_jwt,
};
use bomcad_erp_core::{
    CompanyCode, CompliancePack, Currency, EInvoiceTransport, InvoiceKind, PartId, PartyTaxInfo,
    TaxInvoice, TaxInvoiceLine, Unit,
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
