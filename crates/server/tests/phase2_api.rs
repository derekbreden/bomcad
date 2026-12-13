use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::time::Duration;

use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest,
    CfdiPaymentSupplementRequest, DeEuCompliancePack, FacturXProfile, FatturaPaFormat,
    FecExportRequest, FecJournalMetadata, FrFacturXPack, ItFatturaPaPack, MockPacTransport,
    MxCfdiPack, NexusConfig, Pagos20PaymentEntry, Pagos20RelatedDocTax, Pagos20RelatedDocument,
    UsSalesTaxPack, compute_fr_vat_id_from_siren,
};
use bomcad_compliance_global::{
    BrNfePack, InGstPack, MockNicIrpTransport, MockSefazTransport, compute_cnpj_with_check_digits,
    make_valid_gstin,
};
use bomcad_configurator::{
    CharacteristicValue, ConfigurationInput, ConfiguredQuoteEngine, volttrack_family,
};
use bomcad_docs_pdf::extract_embedded_xml;
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, ComplianceArtifact, CompliancePack,
    CostCenter, Currency, EInvoiceTransport, ErpOrigin, FiscalPeriod, InvoiceKind, JournalEntry,
    JournalLine, Money, PartId, PartyTaxInfo, PlantId, PlantProfile, Qty, Revision,
    SqliteWalServerStore, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, VendorId,
};
use bomcad_fit::Kind as FitKind;
use bomcad_maintenance::{
    ChecklistTask, Equipment, EquipmentCategory, EquipmentCriticality, EquipmentId,
    MaintenanceRegistry, PmPlan, PmPlanId, PmTrigger,
};
use bomcad_mes::{
    DispatchPriority, MesEngine, MesStation, StationId, StationQueueItem, StepFitSpec,
};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
};
use bomcad_ops::{
    ComponentReservation, Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId,
    WorkCenterKind, WorkOrder, WorkOrderId, WorkOrderStatus,
};
use bomcad_procure::{GoodsReceipt, GoodsReceiptLine, PoLine, PoStatus, PurchaseOrder, Vendor};
use bomcad_server::{
    AppState, ComplianceRecord, ErpStateSnapshot, ServerConfig, serve_on_listener,
};
use bomcad_wire::{Edi810, X12EnvelopeConfig};
use bomcad_wms::{AbcClass, BinLocation, ScanSession, WarehouseZone};
use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect to server");
    let body_bytes = body.map(str::as_bytes).unwrap_or(&[]);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body_bytes.len()
    );
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).await.expect("write headers");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write body");
    }
    stream.flush().await.expect("flush");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");

    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response separator");
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");

    let mut content_type = String::new();
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "content-type" {
                content_type = val.to_string();
            } else if kl == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
        }
    }

    let body_raw = &raw[split + 4..];
    let body_out = if is_chunked {
        decode_chunked(body_raw)
    } else {
        body_raw.to_vec()
    };
    (status, content_type, body_out)
}

fn decode_chunked(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = input.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_str = std::str::from_utf8(&input[..pos])
            .unwrap_or("0")
            .split(';')
            .next()
            .unwrap_or("0")
            .trim();
        let len = usize::from_str_radix(len_str, 16).unwrap_or(0);
        input = &input[pos + 2..];
        if len == 0 || input.len() < len {
            break;
        }
        out.extend_from_slice(&input[..len]);
        input = &input[len..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
    out
}

async fn http_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (u16, Value) {
    let body_str = body.map(|v| serde_json::to_string(v).expect("serialize body"));
    let (status, _ct, bytes) = http_request(addr, method, path, headers, body_str.as_deref()).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from {method} {path} (status {status}): {e}\nbody={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

async fn spawn_server(state: AppState) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = serve_on_listener(listener, state).await;
    });
    addr
}

// ============================================================================
// TEST 1: Printable PDFs (%PDF-1.7) & Hybrid PDF/A-3b Embedded Factur-X XML
// ============================================================================

#[tokio::test]
async fn test_phase2_pdf_downloads_and_hybrid_facturx_xml() {
    let tmp = tempfile::tempdir().unwrap();
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let (st, cat) = http_json(addr, "GET", "/api/docs/catalog", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(cat["ok"], true);
    let docs = cat["data"]["docs"].as_array().unwrap();
    assert_eq!(docs.len(), 6, "catalog must expose all 6 printable PDF kinds");

    for kind in [
        "po",
        "packing-slip",
        "commercial-invoice",
        "hybrid-facturx",
        "traveler",
    ] {
        let (st, ct, bytes) = http_request(
            addr,
            "GET",
            &format!("/api/docs/pdf/{kind}"),
            &[],
            None,
        )
        .await;
        assert_eq!(st, 200, "GET /api/docs/pdf/{kind} failed");
        assert!(
            ct.starts_with("application/pdf"),
            "expected application/pdf for {kind}, got {ct}"
        );
        assert!(
            bytes.starts_with(b"%PDF-1.7"),
            "PDF {kind} must begin with %PDF-1.7"
        );
        let tail = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(64)..]);
        assert!(tail.contains("%%EOF"), "PDF {kind} missing %%EOF trailer");

        if kind == "hybrid-facturx" {
            let (xml_name, xml_bytes) =
                extract_embedded_xml(&bytes).expect("extract embedded Factur-X XML from PDF/A-3b");
            assert_eq!(xml_name, "factur-x.xml");
            let report = FrFacturXPack::default()
                .validate_artifact(&ComplianceArtifact {
                    format: "factur-x-en16931-cii-xml".into(),
                    filename: xml_name,
                    mime_type: "application/xml".into(),
                    content: xml_bytes,
                    fiscal_uuid: None,
                    digital_signature: None,
                    validation: None,
                })
                .expect("FrFacturXPack validate");
            assert!(
                report.valid,
                "embedded Factur-X XML failed official XSD validation: {:?}",
                report.errors
            );
        }
    }

    // Honest CoC fail-closed gate: bare workspace with 0 physical QA measurements must NEVER fabricate 10.000mm PASS.
    let (coc_st, _coc_ct, coc_bytes) =
        http_request(addr, "GET", "/api/docs/pdf/coc", &[], None).await;
    assert!(
        coc_st == 400 || coc_st == 422,
        "GET /api/docs/pdf/coc on workspace with 0 inspections must fail closed, got {coc_st}"
    );
    let coc_body = String::from_utf8_lossy(&coc_bytes);
    assert!(
        coc_body.contains("COC_EVIDENCE_MISSING"),
        "expected COC_EVIDENCE_MISSING error, got: {coc_body}"
    );

    let (st_404, err) = http_json(addr, "GET", "/api/docs/pdf/nonexistent", &[], None).await;
    assert_eq!(st_404, 404);
    assert_eq!(err["ok"], false);
}

// ============================================================================
// TEST 2: 7-Country Global Statutory Compliance Validation (US, DE, MX+Pagos+Cancel, FR+FEC, IT, BR, IN)
// ============================================================================

#[tokio::test]
async fn test_phase2_seven_country_compliance_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let comp_dir = tmp.path().join("compliance");
    fs::create_dir_all(&comp_dir).unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let mut records: Vec<ComplianceRecord> = Vec::new();

    // 1. US Sales Tax JSON
    let us_pack = UsSalesTaxPack::with_default_rates(NexusConfig::new());
    let mut us_inv = TaxInvoice {
        invoice_id: "US-2026-0001".into(),
        company: CompanyCode::new("US01"),
        series: "US".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 3, 18)
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 4, 17),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack US Inc.".into(),
            tax_id: "47-4829104".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "1450 Industrial Pkwy".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Midwest Cranes LLC".into(),
            tax_id: "47-6120983".into(),
            country_iso2: "US".into(),
            postal_code: "68110".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "2210 Heavy Lift Blvd".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "ACH".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Cable Reel 600mm".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("5000.00"),
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: String::new(),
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
    us_pack.calculate_tax(&mut us_inv).unwrap();
    let us_art = us_pack.generate_einvoice(&us_inv).unwrap();
    fs::write(comp_dir.join("us-inv-001.json"), &us_art.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-US-01".into(),
        jurisdiction: "US".into(),
        format: us_art.format,
        filename: "compliance/us-inv-001.json".into(),
        invoice_id: us_inv.invoice_id,
        company: "US01".into(),
        ..Default::default()
    });

    // 2. DE XRechnung 3.0 UBL 2.1 XML
    let de_pack = DeEuCompliancePack::default();
    let mut de_inv = TaxInvoice {
        invoice_id: "DE-XR-2026-0001".into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 4, 10)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 5, 10),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack GmbH".into(),
            tax_id: "DE812345678".into(),
            country_iso2: "DE".into(),
            postal_code: "79576".into(),
            state: "BW".into(),
            city: "Weil am Rhein".into(),
            street: "Rheinstrasse 88".into(),
            tax_regime: None,
            email: Some("rechnung@volttrack.example".into()),
            electronic_address: Some("rechnung@volttrack.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Stuttgart Kranbau AG".into(),
            tax_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "70173".into(),
            state: "BW".into(),
            city: "Stuttgart".into(),
            street: "Koenigstrasse 42".into(),
            tax_regime: None,
            email: Some("ap@kranbau.example".into()),
            electronic_address: Some("ap@kranbau.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "30 Tage netto".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("LEITWEG-08111-2026".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-SLIPRING-8P"),
            description: "8-Pole Rotary Slip Ring".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("900.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030099".into()),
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
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    de_pack.calculate_tax(&mut de_inv).unwrap();
    let de_art = de_pack.generate_einvoice(&de_inv).unwrap();
    fs::write(comp_dir.join("de-xrechnung-001.xml"), &de_art.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-DE-XR".into(),
        jurisdiction: "DE".into(),
        format: de_art.format,
        filename: "compliance/de-xrechnung-001.xml".into(),
        invoice_id: de_inv.invoice_id,
        company: "DE01".into(),
        ..Default::default()
    });

    // 3. MX CFDI 4.0 + Pagos 2.0 + Cancellation Acuse
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let mx_seller = PartyTaxInfo {
        legal_name: "VOLTTRACK MOTION SYSTEMS DE MEXICO SA DE CV".into(),
        tax_id: "VTM200101AB1".into(),
        country_iso2: "MX".into(),
        postal_code: "64000".into(),
        state: "NL".into(),
        city: "Monterrey".into(),
        street: "Av Apodaca 410".into(),
        tax_regime: Some("601".into()),
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    };
    let mx_buyer = PartyTaxInfo {
        legal_name: "ACERO INDUSTRIAL DEL NORTE SA DE CV".into(),
        tax_id: "AIN150512CD3".into(),
        country_iso2: "MX".into(),
        postal_code: "64000".into(),
        state: "NL".into(),
        city: "Monterrey".into(),
        street: "Blvd Industria 100".into(),
        tax_regime: Some("601".into()),
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    };
    let mut mx_inv = TaxInvoice {
        invoice_id: "MX-CFDI-2026-0001".into(),
        company: CompanyCode::new("MX01"),
        series: "A".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 5, 10)
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 6, 9),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller.clone(),
        buyer: mx_buyer.clone(),
        payment_terms: "30 dias".into(),
        payment_method: "PPD".into(),
        payment_form: "99".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-FESTOON-TROLLEY"),
            description: "Carro Portacable Festoon".into(),
            quantity: dec("10"),
            unit: Unit::Ea,
            unit_price: dec("10000.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("24101600".into()),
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
    mx_pack.calculate_tax(&mut mx_inv).unwrap();
    let mx_stamped = pac.submit(mx_pack.generate_einvoice(&mx_inv).unwrap()).unwrap();
    let mx_uuid = mx_stamped.fiscal_uuid.clone().unwrap();
    fs::write(comp_dir.join("mx-cfdi-001.xml"), &mx_stamped.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-MX-CFDI".into(),
        jurisdiction: "MX".into(),
        format: mx_stamped.format,
        filename: "compliance/mx-cfdi-001.xml".into(),
        invoice_id: mx_inv.invoice_id.clone(),
        company: "MX01".into(),
        fiscal_uuid: Some(mx_uuid.clone()),
        ..Default::default()
    });

    // MX Pagos 2.0
    let pagos_pre = mx_pack
        .generate_pagos20_cfdi(&CfdiPaymentSupplementRequest {
            receipt_id: "MX-PAGOS20-001".into(),
            series: "P".into(),
            folio: "2001".into(),
            issue_datetime: d(2026, 6, 5)
                .and_time(NaiveTime::from_hms_opt(11, 0, 0).unwrap())
                .and_utc(),
            seller: mx_seller.clone(),
            buyer: mx_buyer,
            payments: vec![Pagos20PaymentEntry {
                fecha_pago: d(2026, 6, 5)
                    .and_time(NaiveTime::from_hms_opt(10, 30, 0).unwrap())
                    .and_utc(),
                forma_de_pago_p: "03".into(),
                moneda_p: Currency::MXN,
                tipo_cambio_p: None,
                monto: dec("58000.00"),
                num_operacion: Some("SPEI-001".into()),
                rfc_emisor_cta_ord: None,
                nom_banco_ord_ext: None,
                cta_ordenante: None,
                rfc_emisor_cta_ben: None,
                cta_beneficiario: None,
                doctos_relacionados: vec![Pagos20RelatedDocument {
                    id_documento: mx_uuid.clone(),
                    serie: Some("A".into()),
                    folio: Some("1001".into()),
                    moneda_dr: Currency::MXN,
                    equivalencia_dr: None,
                    num_parcialidad: 1,
                    imp_saldo_ant: dec("116000.00"),
                    imp_pagado: dec("58000.00"),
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
        })
        .unwrap();
    let pagos_stamped = pac.submit(pagos_pre).unwrap();
    fs::write(comp_dir.join("mx-pagos20-001.xml"), &pagos_stamped.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-MX-PAGOS20".into(),
        jurisdiction: "MX".into(),
        format: pagos_stamped.format,
        filename: "compliance/mx-pagos20-001.xml".into(),
        invoice_id: "MX-PAGOS20-001".into(),
        company: "MX01".into(),
        fiscal_uuid: pagos_stamped.fiscal_uuid,
        ..Default::default()
    });

    // MX Cancellation Acuse
    let cancel_req_art = mx_pack
        .generate_cancellation(&CfdiCancellationRequest {
            rfc_emisor: mx_seller.tax_id,
            fecha: d(2026, 5, 21)
                .and_time(NaiveTime::from_hms_opt(9, 0, 0).unwrap())
                .and_utc(),
            folios: vec![CfdiCancellationFolio {
                uuid: "11111111-2222-4333-8444-555555555555".into(),
                motivo: CfdiCancellationMotivo::ErrorsWithRelation,
                folio_sustitucion: Some(mx_uuid),
            }],
        })
        .unwrap();
    let acuse = pac.cancel_cfdi(&cancel_req_art).unwrap();
    fs::write(comp_dir.join("mx-cancel-001.xml"), acuse.xml.as_bytes()).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-MX-CANCEL".into(),
        jurisdiction: "MX".into(),
        format: "mx-cfdi-cancelacion-acuse-xml".into(),
        filename: "compliance/mx-cancel-001.xml".into(),
        invoice_id: "MX-CANCEL-001".into(),
        company: "MX01".into(),
        ..Default::default()
    });

    // 4. FR Factur-X EN 16931 CII XML + FR 18-column DGFiP FEC TXT
    let fr_pack = FrFacturXPack::default();
    let mut fr_inv = TaxInvoice {
        invoice_id: "FR-FX-2026-0001".into(),
        company: CompanyCode::new("FR01"),
        series: "FX".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 7, 15)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 8, 14),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack France SAS".into(),
            tax_id: compute_fr_vat_id_from_siren("732829320").unwrap(),
            country_iso2: "FR".into(),
            postal_code: "75008".into(),
            state: "IDF".into(),
            city: "Paris".into(),
            street: "25 Rue du Faubourg".into(),
            tax_regime: None,
            email: Some("facture@volttrack.example".into()),
            electronic_address: Some("facture@volttrack.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Lyon Port Systems SAS".into(),
            tax_id: compute_fr_vat_id_from_siren("552100554").unwrap(),
            country_iso2: "FR".into(),
            postal_code: "69002".into(),
            state: "ARA".into(),
            city: "Lyon".into(),
            street: "14 Rue Republique".into(),
            tax_regime: None,
            email: Some("ap@lyon-port.example".into()),
            electronic_address: Some("ap@lyon-port.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "30 jours net".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("BC-LYON-01".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Enrouleur ATEX 600mm".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("6000.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030099".into()),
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
    fr_pack.calculate_tax(&mut fr_inv).unwrap();
    let fr_art = fr_pack
        .generate_einvoice_with_profile(&fr_inv, FacturXProfile::En16931)
        .unwrap();
    fs::write(comp_dir.join("fr-facturx-001.xml"), &fr_art.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-FR-FACTURX".into(),
        jurisdiction: "FR".into(),
        format: fr_art.format,
        filename: "compliance/fr-facturx-001.xml".into(),
        invoice_id: fr_inv.invoice_id.clone(),
        company: "FR01".into(),
        ..Default::default()
    });

    // FR DGFiP FEC TXT
    let mut acc_labels = BTreeMap::new();
    acc_labels.insert("411000".into(), "Clients".into());
    acc_labels.insert("701000".into(), "Ventes".into());
    acc_labels.insert("445710".into(), "TVA collectee".into());
    let mut meta = BTreeMap::new();
    meta.insert(
        "VE-FR-001".into(),
        FecJournalMetadata {
            journal_code: "VE".into(),
            journal_lib: "Ventes".into(),
            comp_aux_num: Some("CLI-01".into()),
            comp_aux_lib: Some("Lyon Port".into()),
            ecriture_let: None,
            date_let: None,
            valid_date: Some(d(2026, 7, 15)),
        },
    );
    let fec = fr_pack
        .generate_fec_export(&FecExportRequest {
            company: CompanyCode::new("FR01"),
            siren: "732829320".into(),
            closing_date: d(2026, 12, 31),
            account_labels: acc_labels,
            entry_metadata: meta,
            journal_entries: vec![JournalEntry {
                id: "VE-FR-001".into(),
                company: CompanyCode::new("FR01"),
                posting_date: d(2026, 7, 15),
                document_date: d(2026, 7, 15),
                period: FiscalPeriod::new(2026, 7).unwrap(),
                reference: fr_inv.invoice_id,
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("411000", dec("7200.00"), Currency::EUR, "Facture"),
                    JournalLine::credit("701000", dec("6000.00"), Currency::EUR, "Vente"),
                    JournalLine::credit("445710", dec("1200.00"), Currency::EUR, "TVA 20%"),
                ],
                posted_by: "controller".into(),
            }],
        })
        .unwrap();
    fs::write(comp_dir.join(&fec.filename), &fec.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-FR-FEC".into(),
        jurisdiction: "FR".into(),
        format: "fr-fec-txt".into(),
        filename: format!("compliance/{}", fec.filename),
        invoice_id: fec.filename,
        company: "FR01".into(),
        ..Default::default()
    });

    // 5. IT FatturaPA v1.2.2 XML
    let it_pack = ItFatturaPaPack::default();
    let mut it_inv = TaxInvoice {
        invoice_id: "IT-FPA-2026-0001".into(),
        company: CompanyCode::new("IT01"),
        series: "IT".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 8, 12)
            .and_time(NaiveTime::from_hms_opt(11, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 9, 11),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Italia S.r.l.".into(),
            tax_id: "IT12345670157".into(),
            country_iso2: "IT".into(),
            postal_code: "20121".into(),
            state: "MI".into(),
            city: "Milano".into(),
            street: "Via Monte Napoleone 12".into(),
            tax_regime: Some("RF01".into()),
            email: None,
            electronic_address: Some("SUBM70N".into()),
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Automazione Genova S.p.A.".into(),
            tax_id: "IT09876540155".into(),
            country_iso2: "IT".into(),
            postal_code: "16121".into(),
            state: "GE".into(),
            city: "Genova".into(),
            street: "Via XX Settembre 44".into(),
            tax_regime: None,
            email: None,
            electronic_address: Some("SUBM70N".into()),
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "30 gg".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-SLIPRING-8P"),
            description: "Collettore rotante ATEX".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("920.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030099".into()),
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
    it_pack.calculate_tax(&mut it_inv).unwrap();
    let it_art = it_pack
        .generate_einvoice_with_format(&it_inv, FatturaPaFormat::Fpr12)
        .unwrap();
    fs::write(comp_dir.join("it-fatturapa-001.xml"), &it_art.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-IT-FATTURAPA".into(),
        jurisdiction: "IT".into(),
        format: it_art.format,
        filename: "compliance/it-fatturapa-001.xml".into(),
        invoice_id: it_inv.invoice_id,
        company: "IT01".into(),
        ..Default::default()
    });

    // 6. BR SEFAZ NF-e 4.00 XML
    let br_pack = BrNfePack::new();
    let sefaz = MockSefazTransport::new();
    let mut br_inv = TaxInvoice {
        invoice_id: "BR-NFE-2026-0001".into(),
        company: CompanyCode::new("BR01"),
        series: "1".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 9, 10)
            .and_time(NaiveTime::from_hms_opt(14, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 10, 10),
        currency: Currency::new("BRL").unwrap(),
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VOLTTRACK DO BRASIL LTDA".into(),
            tax_id: compute_cnpj_with_check_digits("112223330001").unwrap(),
            country_iso2: "BR".into(),
            postal_code: "01310-100".into(),
            state: "SP".into(),
            city: "Sao Paulo".into(),
            street: "Avenida Paulista, 1578".into(),
            tax_regime: Some("3".into()),
            email: None,
            electronic_address: Some("110042490114".into()),
            electronic_scheme: Some("IE".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "SANTOS TERMINAIS SA".into(),
            tax_id: compute_cnpj_with_check_digits("223334440001").unwrap(),
            country_iso2: "BR".into(),
            postal_code: "13010-111".into(),
            state: "SP".into(),
            city: "Campinas".into(),
            street: "Rua Barao 901".into(),
            tax_regime: Some("3".into()),
            email: None,
            electronic_address: Some("244123456118".into()),
            electronic_scheme: Some("IE".into()),
            exemption_certificate: None,
        },
        payment_terms: "30 dias".into(),
        payment_method: "BOLETO".into(),
        payment_form: "15".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Enrolador de Cabo ATEX".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("32000.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030090".into()),
            tax_category: String::new(),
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
    br_pack.calculate_tax(&mut br_inv).unwrap();
    let br_proc = sefaz
        .submit(br_pack.generate_einvoice(&br_inv).unwrap())
        .unwrap();
    fs::write(comp_dir.join("br-nfe-001.xml"), &br_proc.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-BR-NFE".into(),
        jurisdiction: "BR".into(),
        format: br_proc.format,
        filename: "compliance/br-nfe-001.xml".into(),
        invoice_id: br_inv.invoice_id,
        company: "BR01".into(),
        fiscal_uuid: br_proc.fiscal_uuid,
        ..Default::default()
    });

    // 7. IN NIC GST e-Invoice v1.1 JSON (IRP signed RS256 JWT)
    let in_pack = InGstPack::new();
    let nic_irp = MockNicIrpTransport::new();
    let mut in_inv = TaxInvoice {
        invoice_id: "IN-GST-2026-0001".into(),
        company: CompanyCode::new("IN01"),
        series: "VTIN".into(),
        folio: "2601".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 10, 14)
            .and_time(NaiveTime::from_hms_opt(9, 45, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 11, 13),
        currency: Currency::new("INR").unwrap(),
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack India Pvt Ltd".into(),
            tax_id: make_valid_gstin("29AABCV4829A1Z").unwrap(),
            country_iso2: "IN".into(),
            postal_code: "560001".into(),
            state: "KA".into(),
            city: "Bengaluru".into(),
            street: "42 Peenya Industrial Area".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Nhava Sheva Crane Drives Ltd".into(),
            tax_id: make_valid_gstin("27AADCM9012B1Z").unwrap(),
            country_iso2: "IN".into(),
            postal_code: "400001".into(),
            state: "MH".into(),
            city: "Mumbai".into(),
            street: "18 Nariman Point".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "RTGS".into(),
        payment_form: "RTGS".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "ATEX Motorized Cable Reel".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("520000.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030090".into()),
            tax_category: String::new(),
            tax_rate: dec("0.18"),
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
    in_pack.calculate_tax(&mut in_inv).unwrap();
    let in_signed = nic_irp
        .submit(in_pack.generate_einvoice(&in_inv).unwrap())
        .unwrap();
    fs::write(comp_dir.join("in-gst-001.json"), &in_signed.content).unwrap();
    records.push(ComplianceRecord {
        id: "COMP-IN-GST".into(),
        jurisdiction: "IN".into(),
        format: in_signed.format,
        filename: "compliance/in-gst-001.json".into(),
        invoice_id: in_inv.invoice_id,
        company: "IN01".into(),
        fiscal_uuid: in_signed.fiscal_uuid,
        ..Default::default()
    });

    let snap = ErpStateSnapshot {
        workspace_name: "7-Country Compliance Test".into(),
        compliance_records: records,
        ..ErpStateSnapshot::default()
    };
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // GET /api/compliance/artifacts covers all 7 countries
    let (st, list) = http_json(addr, "GET", "/api/compliance/artifacts", &[], None).await;
    assert_eq!(st, 200);
    let jurs: Vec<&str> = list["data"]["jurisdictions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(jurs, vec!["BR", "DE", "FR", "IN", "IT", "MX", "US"]);

    // Verify MIME types for XML, JSON, and FEC TXT downloads
    let (st_br, ct_br, _) =
        http_request(addr, "GET", "/api/compliance/artifact/COMP-BR-NFE/xml", &[], None).await;
    assert_eq!(st_br, 200);
    assert!(ct_br.contains("application/xml"));

    let (st_in, ct_in, _) =
        http_request(addr, "GET", "/api/compliance/artifact/COMP-IN-GST/xml", &[], None).await;
    assert_eq!(st_in, 200);
    assert!(ct_in.contains("application/json"));

    let (st_fec, ct_fec, _) =
        http_request(addr, "GET", "/api/compliance/artifact/COMP-FR-FEC/xml", &[], None).await;
    assert_eq!(st_fec, 200);
    assert!(ct_fec.contains("text/plain"));

    // POST /api/compliance/validate validates ALL 10 artifacts across ALL 7 countries live!
    let (st_val, val) = http_json(addr, "POST", "/api/compliance/validate", &[], Some(&json!({}))).await;
    assert_eq!(st_val, 200);
    assert_eq!(val["ok"], true);
    assert_eq!(val["data"]["validated_count"], 10);
    assert_eq!(
        val["data"]["failed_count"], 0,
        "one or more 7-country artifacts failed validation: {val}"
    );
    assert_eq!(val["data"]["passed_count"], 10);
}

// ============================================================================
// TEST 3: WMS Scan, MES 3D QA NCR Lock, and PM Breakdown APS CTP Slip
// ============================================================================

#[tokio::test]
async fn test_phase2_wms_mes_qa_lock_and_maintenance_aps_slip() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::create_dir_all(tmp.path().join("cad")).unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("phase2-seed");

    // 1. Seed WMS bins in US-01
    let wms_session = ScanSession::new("SEED-WMS", "US01", "US-01", admin.clone());
    wms_session
        .register_bin(
            &store,
            BinLocation::new(
                "US-A01-R01-L1",
                "US-01",
                "RAW1",
                WarehouseZone::ForwardPick,
                "A01",
                1,
                1,
                dec("3000"),
                dec("10.0"),
            )
            .with_abc_class(AbcClass::A)
            .with_dedicated_part("VT-MOTOR-IEC100"),
        )
        .unwrap();
    wms_session
        .register_bin(
            &store,
            BinLocation::new(
                "US-B01-R01-L1",
                "US-01",
                "RAW1",
                WarehouseZone::BulkStorage,
                "B01",
                1,
                1,
                dec("5000"),
                dec("18.0"),
            )
            .with_abc_class(AbcClass::B),
        )
        .unwrap();

    // 2. Seed real 3D mesh + MES station + work order with BOM reservation + routing + work center
    let (model, builder) = volttrack_family();
    let mut cfg = ConfigurationInput::new();
    cfg.set("drum_diameter_mm", CharacteristicValue::Int(600));
    cfg.set("motor_frame", CharacteristicValue::Enum("IEC100".into()));
    cfg.set("bracket_profile", CharacteristicValue::Enum("Standard".into()));
    cfg.set("travel_length_m", CharacteristicValue::Int(60));
    cfg.set("voltage", CharacteristicValue::Enum("400V".into()));
    cfg.set("slip_ring_poles", CharacteristicValue::Int(8));
    cfg.set("atex_zone", CharacteristicValue::Enum("Zone1".into()));
    let quote = ConfiguredQuoteEngine::new()
        .configure_and_verify(&model, &builder, &cfg)
        .unwrap();
    quote
        .write_mesh_file(&tmp.path().join("cad/vt-mcr-valid.mesh"))
        .unwrap();

    let wc_asm = WorkCenter {
        id: WorkCenterId::new("WC-US-ASM"),
        plant: PlantId::new("US-01"),
        name: "Omaha Heavy Assembly & CNC Bay".into(),
        kind: WorkCenterKind::Assembly,
        daily_capacity_minutes: 480,
        calendar: BusinessCalendar::standard_mon_fri("US-01-STD"),
        labor_rate_per_hr: dec("75.00"),
        machine_rate_per_hr: dec("110.00"),
        currency: Currency::USD,
        cost_center: Some(CostCenter::new("CC-US-ASM")),
    };
    let rtg = Routing {
        id: RoutingId::new("RTG-US-MCR600"),
        part_id: PartId::new("VT-MCR-600-ATEX"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: wc_asm.id.clone(),
            description: "Motor & Drum Final Assembly".into(),
            setup_minutes: dec("60"),
            run_minutes_per_unit: dec("180"),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
    };
    let wo = WorkOrder {
        id: WorkOrderId::new("WO-US-2026-001"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("VT-MCR-600-ATEX"),
        revision: Revision::new("A"),
        planned_qty: Qty::new(dec("3"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: rtg.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("4500.00"),
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 3),
        actual_start: None,
        actual_finish: None,
        git_commit: Some("test-sha".into()),
        reservations: vec![ComponentReservation {
            part_id: PartId::new("VT-MOTOR-IEC100"),
            required_qty: Qty::new(dec("3"), Unit::Ea),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: dec("950.00"),
            storage_location: StorageLocation::new("RAW1"),
            backflush: false,
        }],
        confirmations: Vec::new(),
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };

    let mut mes = MesEngine::new("seed-mes");
    let stn_id = StationId::new("STN-US-ASSY-01");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            stn_id.clone(),
            "US01",
            "US-01",
            "WC-US-ASM",
            "Omaha 3D Assembly Kiosk",
            true,
        ),
    )
    .unwrap();
    mes.station_login(
        &store,
        &admin,
        &stn_id,
        Utc.with_ymd_and_hms(2026, 6, 1, 7, 30, 0).unwrap(),
    )
    .unwrap();
    mes.register_work_order(&store, &admin, wo.clone(), Some(rtg.clone()))
        .unwrap();
    let fit_specs: Vec<StepFitSpec> = quote
        .fit_results
        .iter()
        .filter(|f| f.passed && f.fit_state == "fits")
        .take(1)
        .map(|f| {
            StepFitSpec::new(
                f.spec_id.clone(),
                f.name.clone(),
                f.side_a.clone(),
                f.side_b.clone(),
                FitKind::Clear,
            )
            .with_target_gap(f.target_min_gap_mm, (f.gap_mm * 2.0).max(20.0))
        })
        .collect();
    let q_item = StationQueueItem::from_work_order_step(
        &wo,
        &rtg.operations[0],
        DispatchPriority::High,
        Some("cad/vt-mcr-valid.mesh".into()),
        vec!["drive_motor".into(), "reel_drum".into()],
        fit_specs,
    );
    mes.dispatch_to_station(&store, &admin, &stn_id, q_item)
        .unwrap();

    // 3. Seed Plant Maintenance equipment bound to WC-US-ASM + 500h PM Plan
    let mut pm = MaintenanceRegistry::new("US-01", "seed-pm");
    let eq_id = EquipmentId::new("EQ-US-ASM-01");
    pm.register_equipment(
        &store,
        &admin,
        Equipment::new(
            eq_id.clone(),
            "US01",
            "US-01",
            "WC-US-ASM",
            "Omaha Heavy Assembly Press & Hoist",
            EquipmentCategory::AssemblyStation,
            "SN-EQ-ASM-01",
            "VoltTrack Automation",
            d(2024, 1, 1),
            EquipmentCriticality::Critical,
        ),
    )
    .unwrap();
    pm.register_pm_plan(
        &store,
        &admin,
        PmPlan::new(
            PmPlanId::new("PM-US-ASM-500H"),
            eq_id.clone(),
            "500h Lubrication & Torque Calibration",
            PmTrigger::RuntimeHoursInterval(dec("500")),
            vec![ChecklistTask::new(
                1,
                "Lubricate hoist bearings and calibrate torque wrench",
                true,
            )],
            120,
            Vec::new(),
            "CC-US-MAINT",
            d(2026, 1, 1),
        ),
    )
    .unwrap();

    // 4. Write ErpStateSnapshot with WorkCenter, Routing, WorkOrder, and MRP input
    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("VT-MCR-600-ATEX"), Decimal::ZERO);
    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-01-STD"),
        parts: vec![MrpPart {
            part_id: PartId::new("VT-MCR-600-ATEX"),
            plant: PlantId::new("US-01"),
            lead_days: 2,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Make,
            unit_cost: dec("4500.00"),
        }],
        bom_edges: Vec::new(),
        initial_stock: init_stock,
        scheduled_receipts: Vec::new(),
        independent_demands: vec![IndependentDemand {
            id: "SO-APS-01".into(),
            part_id: PartId::new("VT-MCR-600-ATEX"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 4),
            qty: dec("2"),
        }],
    };

    let snap = ErpStateSnapshot {
        workspace_name: "Phase 2 Ops Test".into(),
        companies: vec![CompanyProfile {
            code: CompanyCode::new("US01"),
            legal_name: "VoltTrack US Inc.".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "47-4829104".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::Native,
        }],
        plants: vec![PlantProfile {
            id: PlantId::new("US-01"),
            company: CompanyCode::new("US01"),
            name: "Omaha".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01-STD".into(),
            default_storage_location: StorageLocation::new("RAW1"),
        }],
        work_centers: vec![wc_asm],
        routings: vec![rtg],
        work_orders: vec![wo],
        mrp_input: Some(mrp_input),
        ..ErpStateSnapshot::default()
    };
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // ---- A. WMS: overview -> directed putaway -> RBAC 403 for Agent -> scan ConfirmPutaway + CycleCount ----
    let (st, wms_ov) = http_json(addr, "GET", "/api/wms/overview", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(wms_ov["data"]["conservation_verified"], true);
    assert_eq!(wms_ov["data"]["bins"].as_array().unwrap().len(), 2);

    let (st, put_sug) = http_json(
        addr,
        "POST",
        "/api/wms/putaway",
        &[],
        Some(&json!({
            "plant": "US-01",
            "part_id": "VT-MOTOR-IEC100",
            "lot_id": "LOT-M100-99",
            "qty": 5,
            "weight_kg": 240.0,
            "bucket": "unrestricted",
            "abc_class": "A"
        })),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(put_sug["data"]["recommended_bin"]["bin_id"], "US-A01-R01-L1");
    let rec_barcode = put_sug["data"]["recommended_bin"]["barcode"]
        .as_str()
        .unwrap()
        .to_string();

    // Agent denied on mutating WMS scan
    let (st_agent_403, _) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &[("X-Bomcad-Role", "agent"), ("X-Bomcad-Actor", "ai-bot")],
        Some(&json!({
            "plant": "US-01",
            "command": "ConfirmPutaway",
            "bin_barcode": rec_barcode,
            "part_id": "VT-MOTOR-IEC100",
            "lot_id": "LOT-M100-99",
            "qty": 5,
            "weight_kg": 240.0
        })),
    )
    .await;
    assert_eq!(st_agent_403, 403);

    // WarehouseOperator succeeds!
    let (st_scan, scan_res) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &[("X-Bomcad-Role", "warehouse"), ("X-Bomcad-Actor", "wh-op-1")],
        Some(&json!({
            "plant": "US-01",
            "command": "ConfirmPutaway",
            "bin_barcode": rec_barcode,
            "part_id": "VT-MOTOR-IEC100",
            "lot_id": "LOT-M100-99",
            "qty": 5,
            "weight_kg": 240.0
        })),
    )
    .await;
    assert_eq!(st_scan, 200, "WMS ConfirmPutaway failed: {scan_res}");
    assert_eq!(scan_res["data"]["conservation_verified"], true);
    assert_eq!(scan_res["data"]["outcome"]["outcome"], "putaway_confirmed");

    // CycleCountScan
    let (st_cc, cc_res) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &[("X-Bomcad-Role", "warehouse")],
        Some(&json!({
            "plant": "US-01",
            "command": "CycleCountScan",
            "bin_barcode": rec_barcode,
            "part_id": "VT-MOTOR-IEC100",
            "lot_id": "LOT-M100-99",
            "counted_qty": 5
        })),
    )
    .await;
    assert_eq!(st_cc, 200, "CycleCountScan failed: {cc_res}");
    assert_eq!(cc_res["data"]["outcome"]["variance_qty"], "0");

    // ---- B. MES: stations + 3D overlay -> start op -> genealogy -> out-of-tol QA -> NCR lock! ----
    let (st_mes, mes_stns) = http_json(addr, "GET", "/api/mes/stations", &[], None).await;
    assert_eq!(st_mes, 200);
    let q0 = &mes_stns["data"]["stations"][0]["dispatch_queue"][0];
    assert_eq!(q0["mesh_url"], "/cad/vt-mcr-valid.mesh");
    assert!(
        q0["clearance_overlay"]["items"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "expected live 3D bomcad-fit clearance overlay on MES station: {mes_stns}"
    );

    let (st_start, start_res) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &[("X-Bomcad-Role", "shop_floor"), ("X-Bomcad-Actor", "op-1")],
        Some(&json!({
            "station_id": "STN-US-ASSY-01",
            "work_order_id": "WO-US-2026-001",
            "operation_seq": 10,
            "parent_serial": "VT-MCR-2026-0002",
            "action": "start"
        })),
    )
    .await;
    assert_eq!(st_start, 200, "MES start failed: {start_res}");
    assert_eq!(start_res["data"]["execution"]["status"], "running");

    // Genealogy bind
    let (st_gen, gen_res) = http_json(
        addr,
        "POST",
        "/api/mes/genealogy",
        &[("X-Bomcad-Role", "shop_floor"), ("X-Bomcad-Actor", "op-1")],
        Some(&json!({
            "work_order_id": "WO-US-2026-001",
            "parent_serial": "VT-MCR-2026-0002",
            "component_part": "VT-MOTOR-IEC100",
            "child_lot_or_serial": "SN-MOTOR-9001",
            "qty": 1,
            "solid_name": "drive_motor"
        })),
    )
    .await;
    assert_eq!(st_gen, 200, "MES genealogy failed: {gen_res}");
    assert_eq!(gen_res["data"]["link"]["solid_name"], "drive_motor");

    // Out-of-tolerance QA check -> auto-opens NCR & LOCKS operation!
    let (st_qa, qa_res) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &[("X-Bomcad-Role", "admin"), ("X-Bomcad-Actor", "qa-eng")],
        Some(&json!({
            "work_order_id": "WO-US-2026-001",
            "parent_serial": "VT-MCR-2026-0002",
            "characteristic": "CH-FLANGE-TORQUE",
            "measured_value": 99.5,
            "unit": "Nm"
        })),
    )
    .await;
    assert_eq!(st_qa, 200, "MES QA failed: {qa_res}");
    assert_eq!(qa_res["data"]["verdict"], "fail");
    assert_eq!(qa_res["data"]["locked"], true);
    assert!(qa_res["data"]["ncr"]["id"].is_string());
    assert_eq!(qa_res["data"]["quarantine_intent"]["sap_movement_code"], "322");

    // Attempting to complete the NCR-locked operation MUST be rejected!
    let (st_blk, blk_res) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &[("X-Bomcad-Role", "shop_floor"), ("X-Bomcad-Actor", "op-1")],
        Some(&json!({
            "station_id": "STN-US-ASSY-01",
            "work_order_id": "WO-US-2026-001",
            "operation_seq": 10,
            "parent_serial": "VT-MCR-2026-0002",
            "action": "complete"
        })),
    )
    .await;
    assert_eq!(st_blk, 400, "expected NCR lock rejection, got {blk_res}");
    assert!(blk_res["error"].as_str().unwrap().contains("NCR"));

    // ---- C. Plant Maintenance: overview -> meter spawns PM -> breakdown triggers REAL APS CTP slip! ----
    let (st_pm, pm_ov) = http_json(addr, "GET", "/api/maintenance/overview", &[], None).await;
    assert_eq!(st_pm, 200);
    assert_eq!(pm_ov["data"]["equipment"].as_array().unwrap().len(), 1);

    let (st_mtr, mtr_res) = http_json(
        addr,
        "POST",
        "/api/maintenance/meter",
        &[],
        Some(&json!({
            "equipment_id": "EQ-US-ASM-01",
            "delta_hours": 520,
            "delta_cycles": 1400,
            "reading_date": "2026-05-20"
        })),
    )
    .await;
    assert_eq!(st_mtr, 200, "PM meter failed: {mtr_res}");
    assert_eq!(
        mtr_res["data"]["spawned_orders"].as_array().unwrap().len(),
        1,
        "exceeding 500h interval must auto-spawn PM order"
    );

    let (st_brk, brk_res) = http_json(
        addr,
        "POST",
        "/api/maintenance/breakdown",
        &[],
        Some(&json!({
            "equipment_id": "EQ-US-ASM-01",
            "duration_hours": 24,
            "reason": "Main press hydraulic manifold seizure",
            "reported_date": "2026-06-01"
        })),
    )
    .await;
    assert_eq!(st_brk, 200, "PM breakdown failed: {brk_res}");
    assert_eq!(brk_res["data"]["equipment"]["status"], "breakdown_down");
    let ctp = &brk_res["data"]["ctp_impact"];
    assert!(
        ctp["max_slip_days"].as_i64().unwrap() > 0,
        "breakdown must cause real finite-capacity APS CTP slip: {ctp}"
    );
    assert!(
        !ctp["delayed_orders"].as_array().unwrap().is_empty(),
        "expected delayed production orders in APS CTP impact: {ctp}"
    );
}

// ============================================================================
// TEST 4: Enterprise Wire Parse (X12 + IDoc) & Live S/4HANA OData v4 ($metadata + $filter + $expand + POST)
// ============================================================================

#[tokio::test]
async fn test_phase2_wire_parse_and_live_s4_odata_v4() {
    let tmp = tempfile::tempdir().unwrap();
    let s4_dir = tmp.path().join("sap/s4");
    fs::create_dir_all(&s4_dir).unwrap();
    fs::write(
        s4_dir.join("MARA.csv"),
        "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\n\
         VT-MCR-600-ATEX,FERT,EA,ATEX Cable Reel 600mm,285.0,KG\n\
         VT-SLIPRING-8P,HALB,EA,8-Pole Slip Ring,14.2,KG\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("MARC.csv"),
        "MATNR,WERKS,DISMM,PLIFZ,EISBE,BESKZ,SOBSL\n\
         VT-MCR-600-ATEX,US-01,PD,5,2,E,\n\
         VT-SLIPRING-8P,DE-01,PD,6,4,E,\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("EKKO.csv"),
        "EBELN,BUKRS,LIFNR,WAERS,BEDAT\nPO-S4-4500001,US01,VEND-STEEL,USD,2026-03-01\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("EKPO.csv"),
        "EBELN,EBELP,MATNR,MENGE,MEINS,NETPR,WERKS,KNTTP,PS_PSP_PNR\n\
         PO-S4-4500001,00010,VT-MCR-600-ATEX,4,EA,4500.00,US-01,,\n",
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // 1. GET /api/wire/samples
    let (st_samp, samp) = http_json(addr, "GET", "/api/wire/samples", &[], None).await;
    assert_eq!(st_samp, 200);
    let samples = samp["data"]["samples"].as_array().unwrap();
    assert!(samples.len() >= 4, "expected X12 + IDoc live samples");
    assert_eq!(samp["data"]["odata_endpoints"].as_array().unwrap().len(), 6);

    // 2. POST /api/wire/parse on real X12 850 & SAP IDoc INVOIC02 samples
    let x12_sample = samples.iter().find(|s| s["protocol"] == "x12").unwrap();
    let (st_p1, p1) = http_json(
        addr,
        "POST",
        "/api/wire/parse",
        &[],
        Some(&json!({
            "protocol": "x12",
            "payload": x12_sample["payload"]
        })),
    )
    .await;
    assert_eq!(st_p1, 200, "X12 parse failed: {p1}");
    assert_eq!(p1["data"]["valid"], true);

    let idoc_sample = samples.iter().find(|s| s["protocol"] == "idoc").unwrap();
    let (st_p2, p2) = http_json(
        addr,
        "POST",
        "/api/wire/parse",
        &[],
        Some(&json!({
            "protocol": "idoc",
            "payload": idoc_sample["payload"]
        })),
    )
    .await;
    assert_eq!(st_p2, 200, "IDoc parse failed: {p2}");
    assert_eq!(p2["data"]["valid"], true);

    // Invalid X12 rejected with HTTP 400
    let (st_bad, _) = http_json(
        addr,
        "POST",
        "/api/wire/parse",
        &[],
        Some(&json!({ "protocol": "x12", "payload": "ISA*BROKEN~" })),
    )
    .await;
    assert_eq!(st_bad, 400);

    // 3. LIVE Mounted S/4HANA OData v4 `$metadata`
    let (st_meta, ct_meta, meta_bytes) =
        http_request(addr, "GET", "/sap/opu/odata4/bomcad/$metadata", &[], None).await;
    assert_eq!(st_meta, 200);
    assert!(ct_meta.contains("application/xml"));
    let meta_xml = String::from_utf8(meta_bytes).unwrap();
    assert!(meta_xml.contains("<edmx:Edmx") && meta_xml.contains("Version=\"4.0\""));
    assert!(meta_xml.contains("A_Product") && meta_xml.contains("PurchaseOrder"));

    // 4. LIVE S/4HANA OData v4 `$filter` + `$count=true` on A_Product
    let (st_prod, prod_val) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Plant%20eq%20'US-01'&$count=true",
        &[],
        None,
    )
    .await;
    assert_eq!(st_prod, 200);
    assert_eq!(prod_val["@odata.count"], 1);
    assert_eq!(prod_val["value"][0]["Product"], "VT-MCR-600-ATEX");

    // 5. LIVE S/4HANA OData v4 `$expand` on PurchaseOrder
    let (st_po, po_val) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder?$expand=to_PurchaseOrderItem",
        &[],
        None,
    )
    .await;
    assert_eq!(st_po, 200);
    assert_eq!(po_val["value"][0]["PurchaseOrder"], "PO-S4-4500001");
    assert_eq!(
        po_val["value"][0]["to_PurchaseOrderItem"][0]["Material"],
        "VT-MCR-600-ATEX"
    );

    // 6. LIVE S/4HANA OData v4 POST A_SalesOrder (201 Created)
    let (st_so, so_val) = http_json(
        addr,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[],
        Some(&json!({
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-MIDWEST",
            "TransactionCurrency": "USD",
            "Plant": "US-01",
            "to_Item": [{
                "Material": "VT-MCR-600-ATEX",
                "RequestedQuantity": "2",
                "UnitPrice": "12000.00"
            }]
        })),
    )
    .await;
    assert_eq!(st_so, 201, "OData POST A_SalesOrder failed: {so_val}");
    assert_eq!(so_val["TotalNetAmount"], "24000.00");
}

// ============================================================================
// TEST 5: Full Agent-Proposes -> Agent-Approve-403 -> Human-Approves -> Executes
//         -> Double-Execute-Blocked (409) + Live SSE Broadcast Lifecycle!
// ============================================================================

#[tokio::test]
async fn test_phase2_copilot_rbac_idempotency_and_live_sse_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::create_dir_all(tmp.path().join("sap/s4")).unwrap();

    // Open server.sqlite so all copilot events persist across replay
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    // Dirty S/4 MARA.csv for SAP Repair Copilot
    fs::write(
        tmp.path().join("sap/s4/MARA.csv"),
        "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\nVT-BOLT-M10,ROH,PCSX,M10 Stainless Bolt,0.05,KG\n",
    )
    .unwrap();
    fs::write(
        tmp.path().join("sap/s4/MARC.csv"),
        "MATNR,WERKS,DISMM,PLIFZ,EISBE,BESKZ,SOBSL\nVT-BOLT-M10,US-01,PD,5,10,F,\n",
    )
    .unwrap();

    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("VT-MCR-600"), Decimal::ZERO);
    init_stock.insert(PartId::new("VT-MTR-IEC132"), Decimal::ZERO);
    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-01-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-MCR-600"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: dec("1"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("4500"),
            },
            MrpPart {
                part_id: PartId::new("VT-MTR-IEC132"),
                plant: PlantId::new("US-01"),
                lead_days: 15,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("950"),
            },
        ],
        bom_edges: vec![BomEdge::new("VT-MCR-600", "VT-MTR-IEC132", Decimal::ONE)],
        initial_stock: init_stock,
        scheduled_receipts: Vec::new(),
        independent_demands: vec![IndependentDemand {
            id: "SO-COP-1".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 5),
            qty: dec("4"),
        }],
    };

    let now = Utc::now();
    let po = PurchaseOrder {
        id: "PO-COP-MATCH-01".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("V-NORD"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Received,
        rfq_id: None,
        created_by: "buyer".into(),
        approved_by: Some("admin".into()),
        created_at: now,
        approved_at: Some(now),
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            description: "IEC132 Gearmotor".into(),
            ordered_qty: dec("4"),
            received_qty: dec("4"),
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("950.00"),
            weight_kg_per_unit: Some(dec("50")),
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        receipts: vec![GoodsReceipt {
            gr_id: "GR-COP-01".into(),
            po_id: "PO-COP-MATCH-01".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            vendor_id: VendorId::new("V-NORD"),
            receipt_date: d(2026, 6, 2),
            currency: Currency::USD,
            delivery_note: None,
            journal_entry_id: "JE-GR-01".into(),
            received_by: "warehouse".into(),
            lines: vec![GoodsReceiptLine {
                po_line_no: 1,
                part_id: PartId::new("VT-MTR-IEC132"),
                quantity_received: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("950.00"),
                extended_value: Money::new(dec("3800.00"), Currency::USD),
                lot_id: None,
                wbs_id: None,
                storage_location: Some("RAW1".into()),
            }],
        }],
        cancel_reason: None,
    };

    let snap = ErpStateSnapshot {
        workspace_name: "Copilot Lifecycle Test".into(),
        companies: vec![CompanyProfile {
            code: CompanyCode::new("US01"),
            legal_name: "VoltTrack US Inc.".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "47-4829104".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::Native,
        }],
        plants: vec![PlantProfile {
            id: PlantId::new("US-01"),
            company: CompanyCode::new("US01"),
            name: "Omaha".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01-STD".into(),
            default_storage_location: StorageLocation::new("RAW1"),
        }],
        vendors: vec![Vendor {
            id: VendorId::new("V-NORD"),
            name: "NordDrive Industrial".into(),
            country: "US".into(),
            tax_id: Some("42-1111111".into()),
            default_currency: Currency::USD,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: None,
            notes: None,
        }],
        purchase_orders: vec![po],
        mrp_input: Some(mrp_input),
        ..ErpStateSnapshot::default()
    };
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // Connect a live SSE client to `/api/stream` before copilot runs!
    let mut sse_stream = TcpStream::connect(addr).await.expect("connect sse");
    sse_stream
        .write_all(
            format!(
                "GET /api/stream HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut sse_reader = BufReader::new(sse_stream);
    // Drain headers + initial connected event
    let mut line = String::new();
    loop {
        line.clear();
        sse_reader.read_line(&mut line).await.unwrap();
        if line.contains("connected") {
            break;
        }
    }

    let agent_hdrs = [("X-Bomcad-Role", "agent"), ("X-Bomcad-Actor", "ai-copilot-1")];
    let admin_hdrs = [("X-Bomcad-Role", "admin"), ("X-Bomcad-Actor", "derek-admin")];

    // 1. Agent runs Shortage + 3D Substitute Fit Copilot
    let (st_short, short_res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/shortage",
        &agent_hdrs,
        Some(&json!({})),
    )
    .await;
    assert_eq!(st_short, 200, "Shortage copilot failed: {short_res}");
    assert!(
        !short_res["data"]["report"]["verified_substitutes"]
            .as_array()
            .unwrap()
            .is_empty(),
        "expected real 3D verified substitute"
    );
    assert!(
        !short_res["data"]["report"]["rejected_substitutes"]
            .as_array()
            .unwrap()
            .is_empty(),
        "expected real 3D clashing substitute rejected"
    );
    let proposals = short_res["data"]["report"]["proposals"].as_array().unwrap();
    assert!(!proposals.is_empty());
    let prop_id = proposals[0]["id"].as_str().unwrap().to_string();

    // 2. Agent runs Invoice 3-Way Match Copilot with real EDI X12 810
    let inv = TaxInvoice {
        invoice_id: "INV-X12-COP-01".into(),
        company: CompanyCode::new("US01"),
        series: "US".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 6, 3)
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 7, 3),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "NordDrive Industrial".into(),
            tax_id: "42-1111111".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "1 Motor Way".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "VoltTrack US Inc.".into(),
            tax_id: "47-4829104".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "1450 Industrial Pkwy".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "ACH".into(),
        buyer_reference: Some("PO-COP-MATCH-01".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            description: "IEC132 Gearmotor".into(),
            quantity: dec("4"),
            unit: Unit::Ea,
            unit_price: dec("950.00"),
            line_total: dec("3800.00"),
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec("3800.00"),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: dec("3800.00"),
        reference_po: Some("PO-COP-MATCH-01".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let raw_810 = Edi810::from_tax_invoice(&inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let (st_inv, inv_res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({
            "format": "x12_810",
            "payload": raw_810,
            "po_id_hint": "PO-COP-MATCH-01"
        })),
    )
    .await;
    assert_eq!(st_inv, 200, "Invoice match copilot failed: {inv_res}");
    assert_eq!(inv_res["data"]["report"]["approved_for_posting_proposal"], true);
    let inv_prop_id = inv_res["data"]["report"]["proposal"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. Agent runs SAP Dirty-Data Repair Copilot
    let (st_sap, sap_res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/sap-repair",
        &agent_hdrs,
        None,
    )
    .await;
    assert_eq!(st_sap, 200, "SAP repair copilot failed: {sap_res}");
    assert!(sap_res["data"]["report"]["actionable_proposals_enqueued"].as_u64().unwrap() >= 1);

    // 4. Agent attempting to approve, reject, or execute MUST get HTTP 403 Forbidden!
    let (st_a1, _) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop_id}/approve"),
        &agent_hdrs,
        Some(&json!({ "note": "self-approve attempt" })),
    )
    .await;
    assert_eq!(st_a1, 403, "Agent MUST be rejected with 403 on approve");

    let (st_a2, _) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop_id}/reject"),
        &agent_hdrs,
        Some(&json!({ "reason": "self-reject attempt" })),
    )
    .await;
    assert_eq!(st_a2, 403, "Agent MUST be rejected with 403 on reject");

    let (st_a3, _) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop_id}/execute"),
        &agent_hdrs,
        None,
    )
    .await;
    assert_eq!(st_a3, 403, "Agent MUST be rejected with 403 on execute");

    // 5. Human Admin approves -> executes -> double-execute blocked with HTTP 409!
    let (st_ok_app, app_res) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop_id}/approve"),
        &admin_hdrs,
        Some(&json!({ "note": "Verified 3D clearance & cost delta" })),
    )
    .await;
    assert_eq!(st_ok_app, 200, "Human approve failed: {app_res}");
    assert_eq!(app_res["data"]["proposal"]["status"], "approved");

    let (st_ok_exec, exec_res) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop_id}/execute"),
        &admin_hdrs,
        None,
    )
    .await;
    assert_eq!(st_ok_exec, 200, "Human execute failed: {exec_res}");
    assert_eq!(exec_res["data"]["proposal"]["status"], "executed");
    assert!(exec_res["data"]["proposal"]["execution_result"].is_object());

    // Double-execution MUST be strictly blocked (HTTP 409 Conflict)!
    let (st_dup, dup_res) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop_id}/execute"),
        &admin_hdrs,
        None,
    )
    .await;
    assert!(
        st_dup == 409 || st_dup == 400,
        "Double-execution must fail with 400/409, got {st_dup}: {dup_res}"
    );
    assert_eq!(st_dup, 409);

    // 6. Human Admin rejects another proposal
    let (st_rej, rej_res) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{inv_prop_id}/reject"),
        &admin_hdrs,
        Some(&json!({ "reason": "Deferring to next AP batch" })),
    )
    .await;
    assert_eq!(st_rej, 200);
    assert_eq!(rej_res["data"]["proposal"]["status"], "rejected");

    // 7. GET /api/copilots/queue reflects live Executed + Rejected + PendingApproval states
    let (st_q, q_res) = http_json(addr, "GET", "/api/copilots/queue", &[], None).await;
    assert_eq!(st_q, 200);
    assert_eq!(q_res["data"]["summary"]["executed"], 1);
    assert_eq!(q_res["data"]["summary"]["rejected"], 1);

    // 8. Verify live `/api/stream` SSE subscriber received copilot lifecycle events!
    let mut sse_buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        line.clear();
        match tokio::time::timeout(Duration::from_millis(250), sse_reader.read_line(&mut line)).await
        {
            Ok(Ok(n)) if n > 0 => {
                sse_buf.push_str(&line);
                if sse_buf.contains("copilot.proposed")
                    && sse_buf.contains("copilot.approved")
                    && sse_buf.contains("copilot.executed")
                    && sse_buf.contains("copilot.rejected")
                {
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(
        sse_buf.contains("copilot.proposed"),
        "SSE stream missing copilot.proposed: {sse_buf}"
    );
    assert!(
        sse_buf.contains("copilot.approved"),
        "SSE stream missing copilot.approved: {sse_buf}"
    );
    assert!(
        sse_buf.contains("copilot.executed"),
        "SSE stream missing copilot.executed: {sse_buf}"
    );
    assert!(
        sse_buf.contains("copilot.rejected"),
        "SSE stream missing copilot.rejected: {sse_buf}"
    );
}

// ============================================================================
// TEST 6: Bare / Tier 1 Workspace Graceful Fallback (No `phase2_state.json`)
// ============================================================================

#[tokio::test]
async fn test_phase2_bare_workspace_graceful_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    for path in [
        "/api/docs/catalog",
        "/api/wms/overview",
        "/api/mes/stations",
        "/api/maintenance/overview",
        "/api/wire/samples",
        "/api/copilots/queue",
    ] {
        let (st, body) = http_json(addr, "GET", path, &[], None).await;
        assert_eq!(st, 200, "bare workspace GET {path} failed: {body}");
        assert_eq!(body["ok"], true);
    }

    let (st_meta, _, bytes) =
        http_request(addr, "GET", "/sap/opu/odata4/bomcad/$metadata", &[], None).await;
    assert_eq!(st_meta, 200);
    assert!(String::from_utf8_lossy(&bytes).contains("A_Product"));
}
