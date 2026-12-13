//! Permanent Wave 8 security, RBAC, compliance, concurrency, and stub-elimination regression suite.
//!
//! Covers:
//! - RT2-P0-05: Cross-company RBAC on compliance listing, XML download, validation & no raw fallback
//! - RT2-P0-06: SAT `<Acuse>` XML well-formedness & structural validation (even with fresh X.509 sig)
//! - RT2-P1-02: Explicit jurisdiction-first routing (no filename/body substring hijacking)
//! - RT2-P1-07: US sales tax return full gross/taxable/exempt/per-line tax reconciliation
//! - RT3-P0-01 & RT4-P0-03: SAP OData v4 RBAC & company/plant scoping on GET and POST
//! - RT3-P0-02: Empty/whitespace/comma-only `X-Bomcad-Role` (and Companies/Plants) return HTTP 400
//! - RT3-P0-03: `/cad/{file}` blocks `server.sqlite` & symlinks; `safe_join_under` blocks symlinks
//! - RT3-P0-04: `POST /api/migrate/graduate` confines `source_dir` & `target_sqlite` to workspace
//! - RT3-P0-06: Systematic Phase 1 & Phase 2 cross-company/plant isolation & WMS scan spoofing guard
//! - RT3-P0-07: Multi-threaded concurrent `POST /api/copilots/proposals/{id}/execute` executes once
//! - RT3-P0-09: `POST /api/mes/qa` enforces RBAC before QualityEngine mutation & blocks ad-hoc plans
//! - RT3-P0-10: `POST /api/events` validates `journal.posted` balance/period & blocks copilot forgery
//! - RT3-P1-03: Non-VoltTrack workspace live PDFs contain zero VoltTrack demo fixture strings
//! - RT3-P1-04: Unscoped path params rejected on invoice-match (`sample_filename`) & HSM (`?path=`)
//! - RT-4 stub: Shortage copilot uses real workspace CAD `.mesh` instead of hardcoded 58mm/65mm stub

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;

use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest, DeEuCompliancePack,
    FrFacturXPack, MockPacTransport, MxCfdiPack, UsJurisdictionFilingLine, UsSalesTaxReturn,
    compute_fr_vat_id_from_siren,
};
use bomcad_configurator::{box_solid, finalize_scene, write_scene_mesh};
use bomcad_copilots::{
    ApprovalQueue, CopilotKind, ProposalAction, ProposalRequest, ProposalSeverity,
};
use bomcad_docs_pdf::extract_embedded_xml;
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, CompliancePack, Currency,
    EInvoiceTransport, ErpOrigin, EventEnvelope, EventFilter, EventStore, FiscalPeriod,
    InvoiceKind, JournalEntry, JournalLine, PartId, PartyTaxInfo, PlantId, PlantProfile, Qty,
    Revision, Role, SqliteWalServerStore, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit,
    VendorId, accounts,
};
use bomcad_maintenance::{
    Equipment, EquipmentCategory, EquipmentCriticality, EquipmentId, MaintenanceRegistry,
};
use bomcad_mes::{MesEngine, MesStation, StationId};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
};
use bomcad_ops::{
    Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind, WorkOrder,
    WorkOrderId, WorkOrderStatus,
};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_quality::InspectionPlanId;
use bomcad_server::{
    AppState, ComplianceRecord, ErpStateSnapshot, ServerConfig, serve_on_listener,
    validate_compliance_bytes,
};
use bomcad_wms::{AbcClass, BinLocation, ScanSession, WarehouseZone};
use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use flate2::read::ZlibDecoder;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

async fn spawn_server(state: AppState) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        let _ = serve_on_listener(listener, state).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    (addr, handle)
}

async fn http_raw(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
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

    stream.write_all(req.as_bytes()).await.expect("write head");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write body");
    }
    stream.flush().await.expect("flush");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");

    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header/body separator");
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
    let decoded = if is_chunked {
        decode_chunked(body_raw)
    } else {
        body_raw.to_vec()
    };
    (status, content_type, decoded)
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_str = std::str::from_utf8(&data[..pos]).unwrap_or("0").trim();
        let len_hex = len_str.split(';').next().unwrap_or("0").trim();
        let Ok(len) = usize::from_str_radix(len_hex, 16) else {
            break;
        };
        data = &data[pos + 2..];
        if len == 0 || data.len() < len {
            break;
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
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
    let body_str = body.map(|v| serde_json::to_string(v).unwrap());
    let (st, _ct, bytes) = http_raw(addr, method, path, headers, body_str.as_deref()).await;
    let parsed = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (st, parsed)
}

fn decompress_pdf_text_streams(pdf_bytes: &[u8]) -> String {
    let mut out = String::from_utf8_lossy(pdf_bytes).into_owned();
    let mut i = 0usize;
    let marker = b"stream";
    let end_marker = b"endstream";
    while i + marker.len() < pdf_bytes.len() {
        if &pdf_bytes[i..i + marker.len()] == marker {
            let mut start = i + marker.len();
            if start < pdf_bytes.len() && pdf_bytes[start] == b'\r' {
                start += 1;
            }
            if start < pdf_bytes.len() && pdf_bytes[start] == b'\n' {
                start += 1;
            }
            if let Some(rel_end) = pdf_bytes[start..]
                .windows(end_marker.len())
                .position(|w| w == end_marker)
            {
                let mut slice = &pdf_bytes[start..start + rel_end];
                while slice.ends_with(b"\n") || slice.ends_with(b"\r") {
                    slice = &slice[..slice.len() - 1];
                }
                let mut decoder = ZlibDecoder::new(slice);
                let mut buf = Vec::new();
                if decoder.read_to_end(&mut buf).is_ok() {
                    out.push('\n');
                    out.push_str(&String::from_utf8_lossy(&buf));
                }
                i = start + rel_end + end_marker.len();
                continue;
            }
        }
        i += 1;
    }
    out
}

fn make_de_xrechnung_bytes() -> Vec<u8> {
    let pack = DeEuCompliancePack::default();
    let mut inv = TaxInvoice {
        invoice_id: "DE-XR-2026-001".into(),
        company: CompanyCode::new("DE01"),
        series: "RE".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 5, 10)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 6, 9),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "ACME DE GmbH".into(),
            tax_id: "DE298765432".into(),
            country_iso2: "DE".into(),
            postal_code: "80331".into(),
            state: "BY".into(),
            city: "Munich".into(),
            street: "Industriestr. 10".into(),
            tax_regime: None,
            email: Some("billing@acme-de.example".into()),
            electronic_address: Some("billing@acme-de.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Bavaria Automation AG".into(),
            tax_id: "DE123456789".into(),
            country_iso2: "DE".into(),
            postal_code: "80333".into(),
            state: "BY".into(),
            city: "Munich".into(),
            street: "Kaufingerstr. 5".into(),
            tax_regime: None,
            email: Some("ap@bavaria-auto.example".into()),
            electronic_address: Some("ap@bavaria-auto.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("ACME-PUMP-900"),
            description: "Industrial Hydraulic Pump".into(),
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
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
    pack.calculate_tax(&mut inv).unwrap();
    pack.generate_einvoice(&inv).unwrap().content
}

fn make_valid_us_sales_tax_return() -> UsSalesTaxReturn {
    UsSalesTaxReturn {
        company: CompanyCode::new("US01"),
        period: "2026-Q1".into(),
        currency: Currency::USD,
        total_gross_sales: dec("1000.00"),
        total_exempt_sales: dec("0.00"),
        total_out_of_nexus_sales: dec("0.00"),
        total_taxable_sales: dec("1000.00"),
        total_tax_due: dec("70.00"),
        lines: vec![UsJurisdictionFilingLine {
            state: "NE".into(),
            county: "Douglas".into(),
            city: "Omaha".into(),
            gross_sales: dec("1000.00"),
            exempt_sales: dec("0.00"),
            taxable_sales: dec("1000.00"),
            state_tax: dec("55.00"),
            county_tax: dec("0.00"),
            city_tax: dec("15.00"),
            special_tax: dec("0.00"),
            total_tax_due: dec("70.00"),
            invoice_count: 1,
        }],
    }
}

fn make_multi_company_snapshot(name: &str) -> ErpStateSnapshot {
    ErpStateSnapshot {
        schema_version: 1,
        workspace_name: name.into(),
        fiscal_year: 2026,
        companies: vec![
            CompanyProfile {
                code: CompanyCode::new("US01"),
                legal_name: "ACME US Inc.".into(),
                country_iso2: "US".into(),
                functional_currency: Currency::USD,
                tax_id: "12-3456789".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::Native,
            },
            CompanyProfile {
                code: CompanyCode::new("DE01"),
                legal_name: "ACME DE GmbH".into(),
                country_iso2: "DE".into(),
                functional_currency: Currency::EUR,
                tax_id: "DE298765432".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::Native,
            },
        ],
        plants: vec![
            PlantProfile {
                id: PlantId::new("US-01"),
                company: CompanyCode::new("US01"),
                name: "Austin Plant".into(),
                city: "Austin".into(),
                country_iso2: "US".into(),
                calendar_id: "US-STD".into(),
                default_storage_location: StorageLocation::new("RAW1"),
            },
            PlantProfile {
                id: PlantId::new("DE-01"),
                company: CompanyCode::new("DE01"),
                name: "Munich Plant".into(),
                city: "Munich".into(),
                country_iso2: "DE".into(),
                calendar_id: "DE-STD".into(),
                default_storage_location: StorageLocation::new("RAW1"),
            },
        ],
        ..ErpStateSnapshot::default()
    }
}

// ============================================================================
// RT2-P0-05: Cross-company RBAC on compliance listing, XML download & validate
// ============================================================================

#[tokio::test]
async fn rt2_p0_05_compliance_cross_company_rbac_and_no_raw_path_fallback() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::create_dir_all(tmp.path().join("compliance")).unwrap();

    let de_xml = make_de_xrechnung_bytes();
    let us_json = serde_json::to_vec_pretty(&make_valid_us_sales_tax_return()).unwrap();
    fs::write(tmp.path().join("compliance/de-xr-001.xml"), &de_xml).unwrap();
    fs::write(tmp.path().join("compliance/us-tax-001.json"), &us_json).unwrap();
    fs::write(
        tmp.path().join("compliance/untracked.xml"),
        b"<Secret>UNTRACKED_BYPASS</Secret>",
    )
    .unwrap();

    let mut snap = make_multi_company_snapshot("RT2-P0-05 Workspace");
    snap.compliance_records = vec![
        ComplianceRecord {
            id: "COMP-US-TAX-01".into(),
            jurisdiction: "US".into(),
            company: "US01".into(),
            invoice_id: "US-Q1-2026".into(),
            format: "UsSalesTaxReturnJson".into(),
            filename: "compliance/us-tax-001.json".into(),
            valid: true,
            validator: "us-sales-tax-return".into(),
            fiscal_uuid: None,
            errors: vec![],
            warnings: vec![],
            summary: "US Q1 sales tax".into(),
        },
        ComplianceRecord {
            id: "COMP-DE-XR-01".into(),
            jurisdiction: "DE".into(),
            company: "DE01".into(),
            invoice_id: "DE-XR-2026-001".into(),
            format: "xrechnung-3.0-ubl-2.1".into(),
            filename: "compliance/de-xr-001.xml".into(),
            valid: true,
            validator: "xmllint-en16931".into(),
            fiscal_uuid: None,
            errors: vec![],
            warnings: vec![],
            summary: "DE XRechnung".into(),
        },
    ];
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let us_acct = [
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Companies", "US01"),
    ];
    let de_acct = [
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Companies", "DE01"),
    ];

    // 1. Listing filters strictly to authorized company US01.
    let (st_list, list_body) =
        http_json(addr, "GET", "/api/compliance/artifacts", &us_acct, None).await;
    assert_eq!(st_list, 200, "{list_body}");
    assert_eq!(list_body["data"]["total"], 1);
    assert_eq!(list_body["data"]["artifacts"][0]["id"], "COMP-US-TAX-01");

    // 2. US01 accountant MUST NOT download DE01 XML (403 Forbidden).
    let (st_leak, _ct, body_leak) = http_raw(
        addr,
        "GET",
        "/api/compliance/artifact/COMP-DE-XR-01/xml",
        &us_acct,
        None,
    )
    .await;
    assert_eq!(
        st_leak,
        403,
        "US01 accountant must get 403 on DE01 compliance XML: {}",
        String::from_utf8_lossy(&body_leak)
    );
    assert!(!String::from_utf8_lossy(&body_leak).contains("ACME DE GmbH"));

    // 3. DE01 accountant MUST succeed (200 OK) downloading DE01 XML.
    let (st_de_ok, _ct, body_de_ok) = http_raw(
        addr,
        "GET",
        "/api/compliance/artifact/COMP-DE-XR-01/xml",
        &de_acct,
        None,
    )
    .await;
    assert_eq!(st_de_ok, 200);
    assert!(String::from_utf8_lossy(&body_de_ok).contains("ACME DE GmbH"));

    // 4. Raw untracked filename fallback MUST return 404 (not 200 leaking untracked.xml).
    let (st_raw, _ct, body_raw) = http_raw(
        addr,
        "GET",
        "/api/compliance/artifact/untracked.xml/xml",
        &us_acct,
        None,
    )
    .await;
    assert_eq!(st_raw, 404, "raw id fallback must be removed");
    assert!(!String::from_utf8_lossy(&body_raw).contains("UNTRACKED_BYPASS"));

    // 5. Validation endpoint authorizes per-record company and filters batch validation.
    let (st_val_de, _) = http_json(
        addr,
        "POST",
        "/api/compliance/validate",
        &us_acct,
        Some(&json!({ "id": "COMP-DE-XR-01" })),
    )
    .await;
    assert_eq!(st_val_de, 403);

    let (st_val_all, val_all) = http_json(
        addr,
        "POST",
        "/api/compliance/validate",
        &us_acct,
        Some(&json!({})),
    )
    .await;
    assert_eq!(st_val_all, 200, "{val_all}");
    assert_eq!(val_all["data"]["validated_count"], 1);
    assert_eq!(val_all["data"]["results"][0]["id"], "COMP-US-TAX-01");

    task.abort();
}

// ============================================================================
// RT2-P0-06: SAT `<Acuse>` malformed XML rejected even with fresh X.509 sig
// ============================================================================

#[test]
fn rt2_p0_06_malformed_sat_acuse_rejected_even_with_self_signed_xmldsig() {
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let cancel_art = mx_pack
        .generate_cancellation(&CfdiCancellationRequest {
            rfc_emisor: "VTM200101AB1".into(),
            fecha: Utc.with_ymd_and_hms(2026, 5, 21, 9, 0, 0).unwrap(),
            folios: vec![CfdiCancellationFolio {
                uuid: "11111111-2222-4333-8444-555555555555".into(),
                motivo: CfdiCancellationMotivo::ErrorsWithoutRelation,
                folio_sustitucion: None,
            }],
        })
        .unwrap();
    let valid_acuse = pac.cancel_cfdi(&cancel_art).unwrap();

    // Baseline valid acuse passes.
    let ok_rep = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        valid_acuse.xml.as_bytes(),
    )
    .unwrap();
    assert!(ok_rep.valid, "valid SAT Acuse must pass: {:?}", ok_rep.errors);

    // Extract the valid `<ds:Signature ...>...</ds:Signature>` fragment signed by a fresh cert.
    let sig_start = valid_acuse.xml.find("<ds:Signature").unwrap();
    let sig_end = valid_acuse.xml.find("</ds:Signature>").unwrap() + "</ds:Signature>".len();
    let sig_fragment = &valid_acuse.xml[sig_start..sig_end];

    // Exact RT2-P0-06 repro: malformed non-XML outer `<Acuse>` wrapping a valid `<ds:Signature>`.
    let malformed = format!(
        "<Acuse><Folios><EstatusUUID><<<NOT_WELL_FORMED_XML\n  {sig_fragment}\n</Acuse>\n"
    );
    let bad_rep = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        malformed.as_bytes(),
    )
    .unwrap();
    assert!(
        !bad_rep.valid && !bad_rep.errors.is_empty(),
        "malformed non-XML Acuse must NEVER return valid=true: {bad_rep:?}"
    );

    // Well-formed `<Acuse>` with invalid UUID and missing RfcEmisor must also fail structurally.
    let bad_struct = format!(
        "<Acuse Fecha=\"2026-05-21T09:00:00\"><Folios><UUID>NOT-A-UUID</UUID><EstatusUUID>999</EstatusUUID></Folios>{sig_fragment}</Acuse>"
    );
    let bad_struct_rep = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        bad_struct.as_bytes(),
    )
    .unwrap();
    assert!(
        !bad_struct_rep.valid && !bad_struct_rep.errors.is_empty(),
        "structurally invalid Acuse must fail: {bad_struct_rep:?}"
    );
}

// ============================================================================
// RT2-P1-02: Explicit jurisdiction/format not hijacked by filename or body text
// ============================================================================

#[test]
fn rt2_p1_02_explicit_jurisdiction_not_hijacked_by_filename_or_content() {
    // 1. Valid MX CFDI containing `"CrossIndustryInvoice"` in line description passed with ("MX", ...).
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let mut mx_inv = TaxInvoice {
        invoice_id: "MX-CII-TEXT-01".into(),
        company: CompanyCode::new("MX01"),
        series: "F".into(),
        folio: "101".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 5, 15)
            .and_time(NaiveTime::from_hms_opt(11, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 6, 14),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "ACME MEXICO SA DE CV".into(),
            tax_id: "VTM200101AB1".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Av Industrial 100".into(),
            tax_regime: Some("601".into()),
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "CLIENTE INDUSTRIAL SA DE CV".into(),
            tax_id: "CIN190505CD2".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Calz Sur 50".into(),
            tax_regime: Some("601".into()),
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("MX-MOD-01"),
            description: "Adapter module compatible with CrossIndustryInvoice telemetry".into(),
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
    mx_pack.calculate_tax(&mut mx_inv).unwrap();
    let mx_art = mx_pack.generate_einvoice(&mx_inv).unwrap();
    let mx_stamped = pac.submit(mx_art).unwrap();
    let rep_mx = validate_compliance_bytes(
        "MX",
        "mx-cfdi-4.0-xml",
        "mx-cfdi-001.xml",
        &mx_stamped.content,
    )
    .unwrap();
    assert!(
        rep_mx.valid,
        "MX CFDI with 'CrossIndustryInvoice' in description must route to MX, got: {rep_mx:?}"
    );

    // 2 & 3. Valid DE XRechnung with filenames "in-2026-001.xml" and "conference-01.xml".
    let de_xml = make_de_xrechnung_bytes();
    let rep_in_name = validate_compliance_bytes(
        "DE",
        "xrechnung-3.0-ubl-2.1",
        "in-2026-001.xml",
        &de_xml,
    )
    .unwrap();
    assert!(
        rep_in_name.valid,
        "DE XRechnung named 'in-2026-001.xml' must not be hijacked by IN validator: {rep_in_name:?}"
    );
    let rep_nfe_name = validate_compliance_bytes(
        "DE",
        "xrechnung-3.0-ubl-2.1",
        "conference-01.xml",
        &de_xml,
    )
    .unwrap();
    assert!(
        rep_nfe_name.valid,
        "DE XRechnung named 'conference-01.xml' must not be hijacked by BR NF-e validator: {rep_nfe_name:?}"
    );

    // 4. Valid FR Factur-X with invoice_id "DEFECT-001" -> "DEFECT-001-facturx.xml".
    let fr_pack = FrFacturXPack::default();
    let buyer_vat = compute_fr_vat_id_from_siren("552100554").unwrap();
    let mut fr_inv = TaxInvoice {
        invoice_id: "DEFECT-001".into(),
        company: CompanyCode::new("FR01"),
        series: "DEFECT".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 6, 15)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 7, 15),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "ACME France SAS".into(),
            tax_id: "FR44732829320".into(),
            country_iso2: "FR".into(),
            postal_code: "75008".into(),
            state: "IDF".into(),
            city: "Paris".into(),
            street: "10 Rue Royale".into(),
            tax_regime: None,
            email: Some("billing@acme-fr.example".into()),
            electronic_address: Some("billing@acme-fr.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Client Lyon SAS".into(),
            tax_id: buyer_vat,
            country_iso2: "FR".into(),
            postal_code: "69002".into(),
            state: "ARA".into(),
            city: "Lyon".into(),
            street: "5 Rue Carnot".into(),
            tax_regime: None,
            email: Some("ap@client-lyon.example".into()),
            electronic_address: Some("ap@client-lyon.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("PO-FR-1".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("FR-PART-01"),
            description: "Spindle Bearing".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("400.00"),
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
    fr_pack.calculate_tax(&mut fr_inv).unwrap();
    let fr_art = fr_pack.generate_einvoice(&fr_inv).unwrap();
    let rep_fr = validate_compliance_bytes(
        "FR",
        "fr-facturx-en16931-cii",
        &fr_art.filename,
        &fr_art.content,
    )
    .unwrap();
    assert!(
        rep_fr.valid,
        "FR Factur-X named DEFECT-001-facturx.xml must validate as Factur-X CII: {rep_fr:?}"
    );
}

// ============================================================================
// RT2-P1-07: US sales tax return full gross/taxable/per-line reconciliation
// ============================================================================

#[test]
fn rt2_p1_07_us_sales_tax_return_rejects_imbalanced_totals_and_lines() {
    let base = make_valid_us_sales_tax_return();
    let ok = validate_compliance_bytes(
        "US",
        "UsSalesTaxReturnJson",
        "us-return.json",
        &serde_json::to_vec(&base).unwrap(),
    )
    .unwrap();
    assert!(ok.valid, "balanced US return must pass: {:?}", ok.errors);

    // Exact RT2-P1-07 repro: tampered total_gross_sales = "999999.00".
    let mut bad_gross = base.clone();
    bad_gross.total_gross_sales = dec("999999.00");
    let r_gross = validate_compliance_bytes(
        "US",
        "UsSalesTaxReturnJson",
        "us-return.json",
        &serde_json::to_vec(&bad_gross).unwrap(),
    )
    .unwrap();
    assert!(!r_gross.valid && !r_gross.errors.is_empty());

    // Tampered total_taxable_sales != sum(lines.taxable_sales).
    let mut bad_taxable = base.clone();
    bad_taxable.total_taxable_sales = dec("500.00");
    bad_taxable.total_exempt_sales = dec("500.00");
    let r_taxable = validate_compliance_bytes(
        "US",
        "UsSalesTaxReturnJson",
        "us-return.json",
        &serde_json::to_vec(&bad_taxable).unwrap(),
    )
    .unwrap();
    assert!(!r_taxable.valid && !r_taxable.errors.is_empty());

    // Tampered per-line tax breakdown: state + county + city + special != total_tax_due.
    let mut bad_line_tax = base.clone();
    bad_line_tax.lines[0].state_tax = dec("10.00");
    let r_line_tax = validate_compliance_bytes(
        "US",
        "UsSalesTaxReturnJson",
        "us-return.json",
        &serde_json::to_vec(&bad_line_tax).unwrap(),
    )
    .unwrap();
    assert!(!r_line_tax.valid && !r_line_tax.errors.is_empty());

    // Tampered per-line exempt + taxable != gross_sales.
    let mut bad_line_gross = base.clone();
    bad_line_gross.lines[0].exempt_sales = dec("250.00");
    let r_line_gross = validate_compliance_bytes(
        "US",
        "UsSalesTaxReturnJson",
        "us-return.json",
        &serde_json::to_vec(&bad_line_gross).unwrap(),
    )
    .unwrap();
    assert!(!r_line_gross.valid && !r_line_gross.errors.is_empty());

    // Negative totals rejected.
    let mut neg = base;
    neg.total_tax_due = dec("-5.00");
    let r_neg = validate_compliance_bytes(
        "US",
        "UsSalesTaxReturnJson",
        "us-return.json",
        &serde_json::to_vec(&neg).unwrap(),
    )
    .unwrap();
    assert!(!r_neg.valid && !r_neg.errors.is_empty());
}

// ============================================================================
// RT3-P0-01 & RT4-P0-03: Mounted SAP OData v4 RBAC & company/plant scoping
// ============================================================================

#[tokio::test]
async fn rt3_p0_01_and_rt4_p0_03_odata_v4_enforces_rbac_and_company_plant_scoping() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let snap = make_multi_company_snapshot("OData RBAC Test");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let so_us = json!({
        "SalesOrder": "SO-US-AUTH-01",
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-US-1",
        "TransactionCurrency": "USD",
        "TotalNetAmount": "5000.00",
        "to_Item": [{
            "Material": "PART-US",
            "RequestedQuantity": "5",
            "UnitPrice": "1000.00",
            "NetAmount": "5000.00",
            "ProductionPlant": "US-01"
        }]
    });
    let so_de = json!({
        "SalesOrder": "SO-DE-AUTH-01",
        "SalesOrganization": "DE01",
        "SoldToParty": "CUST-DE-1",
        "TransactionCurrency": "EUR",
        "TotalNetAmount": "7500.00",
        "to_Item": [{
            "Material": "PART-DE",
            "RequestedQuantity": "3",
            "UnitPrice": "2500.00",
            "NetAmount": "7500.00",
            "ProductionPlant": "DE-01"
        }]
    });
    let so_pwn = json!({
        "SalesOrder": "SO-BYPASS-AUDITOR",
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-PWN",
        "TransactionCurrency": "USD",
        "TotalNetAmount": "99999.00",
        "to_Item": [{
            "Material": "PART-US",
            "RequestedQuantity": "1",
            "UnitPrice": "99999.00",
            "NetAmount": "99999.00",
            "ProductionPlant": "US-01"
        }]
    });

    // 1. Auditor and Agent POST A_SalesOrder MUST return 403 Forbidden.
    let (st_aud, _) = http_json(
        addr,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", "DE01")],
        Some(&so_pwn),
    )
    .await;
    assert_eq!(st_aud, 403, "Auditor must be forbidden from POST A_SalesOrder");

    let (st_agent, _) = http_json(
        addr,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "agent")],
        Some(&so_pwn),
    )
    .await;
    assert_eq!(st_agent, 403, "Agent must be forbidden from POST A_SalesOrder");

    // 2. Completely invalid role on GET MUST return 400 Bad Request.
    let (st_inv, _) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "completely-invalid-role")],
        None,
    )
    .await;
    assert_eq!(st_inv, 400, "invalid X-Bomcad-Role must be rejected on OData GET");

    // 3. Cross-company SalesRep (DE01) attempting POST for US01 MUST return 403 Forbidden.
    let (st_cross, _) = http_json(
        addr,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "sales_rep"), ("X-Bomcad-Companies", "DE01")],
        Some(&so_us),
    )
    .await;
    assert_eq!(st_cross, 403, "DE01 sales_rep must not create US01 sales order");

    // 4. In-scope SalesRep creates US01 and DE01 orders -> 201 Created.
    let (st_ok_us, _) = http_json(
        addr,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "sales_rep"), ("X-Bomcad-Companies", "US01")],
        Some(&so_us),
    )
    .await;
    assert_eq!(st_ok_us, 201);

    let (st_ok_de, _) = http_json(
        addr,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "sales_rep"), ("X-Bomcad-Companies", "DE01")],
        Some(&so_de),
    )
    .await;
    assert_eq!(st_ok_de, 201);

    // 5. US01-scoped Auditor GET collection only sees US01 orders (zero DE01 / SO-BYPASS-AUDITOR).
    let (st_get_us, get_us) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", "US01")],
        None,
    )
    .await;
    assert_eq!(st_get_us, 200, "{get_us}");
    let items = get_us["value"].as_array().expect("value array");
    assert!(items.iter().all(|v| v["SalesOrganization"] == "US01"), "{items:?}");
    assert!(items.iter().any(|v| v["SalesOrder"] == "SO-US-AUTH-01"));
    assert!(!items.iter().any(|v| v["SalesOrder"] == "SO-DE-AUTH-01"));
    assert!(!items.iter().any(|v| v["SalesOrder"] == "SO-BYPASS-AUDITOR"));

    // 6. Direct single-entity lookup across company boundary MUST return 403 Forbidden.
    let (st_single, _) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder('SO-DE-AUTH-01')",
        &[("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", "US01")],
        None,
    )
    .await;
    assert_eq!(st_single, 403, "cross-company OData single-entity lookup must return 403");

    task.abort();
}

// ============================================================================
// RT3-P0-02: Empty / whitespace / comma-only X-Bomcad-Role rejected (HTTP 400)
// ============================================================================

#[tokio::test]
async fn rt3_p0_02_empty_whitespace_comma_role_headers_rejected_never_escalate() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&make_multi_company_snapshot("Role Header Test")).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let store_ref = state.store();
    let events_before = store_ref.query(&EventFilter::default()).unwrap().len();
    drop(store_ref);

    let (addr, task) = spawn_server(state.clone()).await;

    let admin_only_ev = json!({
        "company": "US01",
        "aggregate_type": "admin_only_custom",
        "aggregate_id": "ESCALATION-PROBE-1",
        "event_type": "admin.escalation_probe",
        "payload": { "pwn": true }
    });

    for bad_role in ["", "   ", " , , ", "\t"] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &[("X-Bomcad-Role", bad_role)],
            Some(&admin_only_ev),
        )
        .await;
        assert_eq!(
            st, 400,
            "X-Bomcad-Role={bad_role:?} must return 400 Bad Request, never escalate to Admin: {body}"
        );

        let (st_grad, body_grad) = http_json(
            addr,
            "POST",
            "/api/migrate/graduate",
            &[("X-Bomcad-Role", bad_role)],
            Some(&json!({})),
        )
        .await;
        assert_eq!(
            st_grad, 400,
            "X-Bomcad-Role={bad_role:?} on /api/migrate/graduate must return 400: {body_grad}"
        );
    }

    // Empty/comma-only X-Bomcad-Companies and X-Bomcad-Plants must also fail closed with 400.
    let (st_co, _) = http_json(
        addr,
        "GET",
        "/api/events",
        &[("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", " , ")],
        None,
    )
    .await;
    assert_eq!(st_co, 400);

    let (st_pl, _) = http_json(
        addr,
        "GET",
        "/api/events",
        &[("X-Bomcad-Role", "auditor"), ("X-Bomcad-Plants", "   ")],
        None,
    )
    .await;
    assert_eq!(st_pl, 400);

    let events_after = state.store().query(&EventFilter::default()).unwrap().len();
    assert_eq!(events_before, events_after, "zero events must be appended");

    task.abort();
}

// ============================================================================
// RT3-P0-03: /cad/{file} blocks server.sqlite and symlink escapes
// ============================================================================

#[tokio::test]
async fn rt3_p0_03_cad_route_blocks_sqlite_and_symlinks_outside_workspace() {
    let ws = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    fs::create_dir_all(ws.path().join("cad")).unwrap();
    fs::create_dir_all(ws.path().join("compliance")).unwrap();

    let secret_file = outside.path().join("secret.txt");
    fs::write(&secret_file, b"TOP_SECRET_OUTSIDE_WORKSPACE").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret_file, ws.path().join("cad/escaped.mesh")).unwrap();
        std::os::unix::fs::symlink(&secret_file, ws.path().join("compliance/escaped.xml")).unwrap();
    }
    fs::write(ws.path().join("cad/valid.mesh"), b"MESH-OK").unwrap();

    let mut snap = make_multi_company_snapshot("CAD Symlink Test");
    snap.compliance_records = vec![ComplianceRecord {
        id: "COMP-ESCAPED".into(),
        jurisdiction: "DE".into(),
        company: "US01".into(),
        invoice_id: "ESC-1".into(),
        format: "xrechnung-3.0-ubl-2.1".into(),
        filename: "compliance/escaped.xml".into(),
        valid: false,
        validator: "test".into(),
        fiscal_uuid: None,
        errors: vec![],
        warnings: vec![],
        summary: "symlink escape probe".into(),
    }];
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    // 1. GET /cad/server.sqlite with invalid role OR admin role MUST fail and never leak SQLite!
    let (st_inv, _ct, bytes_inv) = http_raw(
        addr,
        "GET",
        "/cad/server.sqlite",
        &[
            ("X-Bomcad-Role", "invalid-role-ignored"),
            ("X-Bomcad-Companies", "NONE"),
        ],
        None,
    )
    .await;
    assert_eq!(st_inv, 400);
    assert!(!bytes_inv.starts_with(b"SQLite format 3"));

    let (st_adm, _ct, bytes_adm) = http_raw(
        addr,
        "GET",
        "/cad/server.sqlite",
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert_eq!(st_adm, 400, "non-CAD extension .sqlite must be rejected even for admin");
    assert!(!bytes_adm.starts_with(b"SQLite format 3"));

    // 2. Symlink escapes in /cad/ and /api/compliance/artifact/.../xml MUST fail!
    #[cfg(unix)]
    {
        let (st_cad_sym, _ct, bytes_cad_sym) = http_raw(
            addr,
            "GET",
            "/cad/escaped.mesh",
            &[("X-Bomcad-Role", "admin")],
            None,
        )
        .await;
        assert!(st_cad_sym == 400 || st_cad_sym == 404, "got {st_cad_sym}");
        assert!(!String::from_utf8_lossy(&bytes_cad_sym).contains("TOP_SECRET_OUTSIDE_WORKSPACE"));

        let (st_comp_sym, _ct, bytes_comp_sym) = http_raw(
            addr,
            "GET",
            "/api/compliance/artifact/COMP-ESCAPED/xml",
            &[("X-Bomcad-Role", "admin")],
            None,
        )
        .await;
        assert!(st_comp_sym == 400 || st_comp_sym == 404, "got {st_comp_sym}");
        assert!(!String::from_utf8_lossy(&bytes_comp_sym).contains("TOP_SECRET_OUTSIDE_WORKSPACE"));
    }

    // 3. Legitimate in-workspace .mesh file succeeds for authenticated ReadAll actor.
    let (st_ok, _ct, bytes_ok) = http_raw(
        addr,
        "GET",
        "/cad/valid.mesh",
        &[("X-Bomcad-Role", "auditor")],
        None,
    )
    .await;
    assert_eq!(st_ok, 200);
    assert_eq!(bytes_ok, b"MESH-OK");

    task.abort();
}

// ============================================================================
// RT3-P0-04: POST /api/migrate/graduate confines source_dir & target_sqlite
// ============================================================================

#[tokio::test]
async fn rt3_p0_04_migrate_graduate_confines_source_and_target_to_workspace() {
    let ws = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&make_multi_company_snapshot("Graduate Confinement")).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    let outside_src = outside.path().join("outside-tier1");
    fs::create_dir_all(&outside_src).unwrap();
    let escaped_dir = outside.path().join("created_outside");
    let escaped_sqlite = escaped_dir.join("escaped.sqlite");

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let admin_hdrs = [("X-Bomcad-Role", "admin")];

    // 1. External source_dir + external target_sqlite -> 400 and ZERO external writes!
    let (st1, body1) = http_json(
        addr,
        "POST",
        "/api/migrate/graduate",
        &admin_hdrs,
        Some(&json!({
            "source_dir": outside_src.display().to_string(),
            "target_sqlite": escaped_sqlite.display().to_string(),
        })),
    )
    .await;
    assert_eq!(st1, 400, "external graduation paths must be rejected: {body1}");
    assert!(!escaped_dir.exists(), "must not create directories outside workspace");
    assert!(!outside_src.join(".bomcad").exists(), "must not touch outside source_dir");

    // 2. Relative `..` traversal -> 400.
    let (st2, _) = http_json(
        addr,
        "POST",
        "/api/migrate/graduate",
        &admin_hdrs,
        Some(&json!({
            "target_sqlite": "../escaped.sqlite",
        })),
    )
    .await;
    assert_eq!(st2, 400);

    // 3. Symlink directory inside workspace escaping outside -> 400.
    #[cfg(unix)]
    {
        let sym_dir = ws.path().join("escape_link");
        std::os::unix::fs::symlink(outside.path(), &sym_dir).unwrap();
        let (st3, _) = http_json(
            addr,
            "POST",
            "/api/migrate/graduate",
            &admin_hdrs,
            Some(&json!({
                "target_sqlite": sym_dir.join("via-symlink.sqlite").display().to_string(),
            })),
        )
        .await;
        assert_eq!(st3, 400);
        assert!(!outside.path().join("via-symlink.sqlite").exists());
    }

    task.abort();
}

// ============================================================================
// RT3-P0-06: Systematic cross-company & cross-plant RBAC scope isolation
// ============================================================================

#[tokio::test]
async fn rt3_p0_06_systematic_cross_company_and_plant_scope_isolation() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let snap = make_multi_company_snapshot("Scope Isolation Workspace");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("admin");
    let agent = Actor {
        id: "copilot-agent".into(),
        display_name: "Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };

    // Seed US01 + DE01 events, copilot proposals, WMS bins, Maintenance equipment, and MES stations.
    store
        .append(&[
            EventEnvelope::new(
                "US01",
                Some(PlantId::new("US-01")),
                "admin",
                "seed",
                "master",
                "P-US-1",
                "master.part_created",
                json!({"part": "US-ONLY"}),
            ),
            EventEnvelope::new(
                "DE01",
                Some(PlantId::new("DE-01")),
                "admin",
                "seed",
                "master",
                "P-DE-1",
                "master.part_created",
                json!({"part": "DE-SECRET"}),
            ),
        ])
        .unwrap();

    let mut queue = ApprovalQueue::new();
    queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-US-1".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "US Proposal".into(),
                summary: "US scope".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-US-1".into(),
                    vendor_id: VendorId::new("V-US"),
                    part_id: PartId::new("P-US"),
                    description: "US Part".into(),
                    quantity: Decimal::ONE,
                    unit: Unit::Ea,
                    unit_price: dec("10.00"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 7, 1),
                    lead_days: 5,
                    expedite: false,
                },
            },
        )
        .unwrap();
    queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-DE-1".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("DE01"),
                plant: Some(PlantId::new("DE-01")),
                title: "DE Secret Proposal".into(),
                summary: "DE scope".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-DE-1".into(),
                    vendor_id: VendorId::new("V-DE"),
                    part_id: PartId::new("P-DE"),
                    description: "DE Part".into(),
                    quantity: Decimal::ONE,
                    unit: Unit::Ea,
                    unit_price: dec("10.00"),
                    currency: Currency::EUR,
                    functional_currency: Currency::EUR,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 7, 1),
                    lead_days: 5,
                    expedite: false,
                },
            },
        )
        .unwrap();

    // Seed WMS bins in US-01 and DE-01.
    let wms_us = ScanSession::new("seed-wms-us", "US01", "US-01", admin.clone());
    wms_us
        .register_bin(
            &store,
            BinLocation::new(
                "US-01-A01-R01-L1",
                "US-01",
                "RAW1",
                WarehouseZone::BulkStorage,
                "A01",
                1,
                1,
                dec("500"),
                dec("2"),
            )
            .with_abc_class(AbcClass::A),
        )
        .unwrap();
    let wms_de = ScanSession::new("seed-wms-de", "DE01", "DE-01", admin.clone());
    wms_de
        .register_bin(
            &store,
            BinLocation::new(
                "DE-01-A01-R01-L1",
                "DE-01",
                "RAW1",
                WarehouseZone::BulkStorage,
                "A01",
                1,
                1,
                dec("500"),
                dec("2"),
            )
            .with_abc_class(AbcClass::A),
        )
        .unwrap();

    // Seed Maintenance equipment in US-01 and DE-01.
    let mut maint_us = MaintenanceRegistry::new("US-01", "seed-pm-us");
    maint_us
        .register_equipment(
            &store,
            &admin,
            Equipment::new(
                EquipmentId::new("EQ-US-1"),
                "US01",
                "US-01",
                WorkCenterId::new("WC-US-1"),
                "US Press",
                EquipmentCategory::CncMill,
                "SN-EQ-US-1",
                "ACME",
                d(2024, 1, 1),
                EquipmentCriticality::Critical,
            ),
        )
        .unwrap();
    let mut maint_de = MaintenanceRegistry::new("DE-01", "seed-pm-de");
    maint_de
        .register_equipment(
            &store,
            &admin,
            Equipment::new(
                EquipmentId::new("EQ-DE-1"),
                "DE01",
                "DE-01",
                WorkCenterId::new("WC-DE-1"),
                "DE Press",
                EquipmentCategory::CncMill,
                "SN-EQ-DE-1",
                "ACME",
                d(2024, 1, 1),
                EquipmentCriticality::Critical,
            ),
        )
        .unwrap();

    // Seed MES stations in US-01 and DE-01.
    let mut mes = MesEngine::new("seed-mes");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(StationId::new("STN-US-1"), "US01", "US-01", "WC-US-1", "US Station", true),
    )
    .unwrap();
    mes.register_station(
        &store,
        &admin,
        MesStation::new(StationId::new("STN-DE-1"), "DE01", "DE-01", "WC-DE-1", "DE Station", true),
    )
    .unwrap();
    drop(store);

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let us_auditor = [
        ("X-Bomcad-Role", "auditor"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1. GET /api/events must leak ZERO DE01 events.
    let (st_ev, ev_body) = http_json(addr, "GET", "/api/events", &us_auditor, None).await;
    assert_eq!(st_ev, 200);
    let evs = ev_body["data"]["events"].as_array().unwrap();
    assert!(evs.iter().all(|e| e["company"] == "US01"), "leaked DE01 event: {evs:?}");

    // 2. GET /api/events?company=US01&plant=DE-01 -> 403 Forbidden.
    let (st_ev_x, _) = http_json(
        addr,
        "GET",
        "/api/events?company=US01&plant=DE-01",
        &us_auditor,
        None,
    )
    .await;
    assert_eq!(st_ev_x, 403);

    // 3. GET /api/copilots/queue?company=DE01 -> 403, and unfiltered leaks ZERO DE01 proposals.
    let (st_cq_x, _) = http_json(
        addr,
        "GET",
        "/api/copilots/queue?company=DE01",
        &us_auditor,
        None,
    )
    .await;
    assert_eq!(st_cq_x, 403);

    let (st_cq, cq_body) = http_json(addr, "GET", "/api/copilots/queue", &us_auditor, None).await;
    assert_eq!(st_cq, 200);
    let props = cq_body["data"]["proposals"].as_array().unwrap();
    assert!(props.iter().all(|p| p["company"] == "US01"), "leaked DE01 proposal: {props:?}");

    // 4. GET /api/wms/overview leaks ZERO DE-01 bins.
    let (st_wms, wms_body) = http_json(addr, "GET", "/api/wms/overview", &us_auditor, None).await;
    assert_eq!(st_wms, 200);
    let bins = wms_body["data"]["bins"].as_array().unwrap();
    assert!(bins.iter().all(|b| b["plant"] == "US-01"), "leaked DE-01 bin: {bins:?}");

    // 5. GET /api/maintenance/overview leaks ZERO DE-01 equipment.
    let (st_pm, pm_body) =
        http_json(addr, "GET", "/api/maintenance/overview", &us_auditor, None).await;
    assert_eq!(st_pm, 200);
    let eqs = pm_body["data"]["equipment"].as_array().unwrap();
    assert!(eqs.iter().all(|e| e["plant"] == "US-01"), "leaked DE-01 equipment: {eqs:?}");

    // 6. GET /api/mes/stations leaks ZERO DE-01 stations.
    let (st_mes, mes_body) = http_json(addr, "GET", "/api/mes/stations", &us_auditor, None).await;
    assert_eq!(st_mes, 200);
    let stns = mes_body["data"]["stations"].as_array().unwrap();
    assert!(
        !stns.is_empty() && stns.iter().all(|s| s["station"]["plant"] == "US-01"),
        "leaked DE-01 station: {stns:?}"
    );

    // 7. GET /api/overview leaks ZERO DE01 companies or DE-01 plants.
    let (st_ov, ov_body) = http_json(addr, "GET", "/api/overview", &us_auditor, None).await;
    assert_eq!(st_ov, 200);
    let cos = ov_body["data"]["companies"].as_array().unwrap();
    assert!(cos.iter().all(|c| c["code"] == "US01"), "leaked DE01 company in overview: {cos:?}");

    // 8. Cross-plant write spoofing in POST /api/wms/scan:
    // US01-only warehouse operator spoofing `company: "US01", plant: "DE-01"` MUST get 403!
    let spoof_scan = json!({
        "command": "ConfirmPutaway",
        "company": "US01",
        "plant": "DE-01",
        "storage_location": "RAW1",
        "bin_id": "DE-01-A01-R01-L1",
        "part_id": "SPOOF-PART",
        "qty": "5",
        "unit": "ea"
    });
    let (st_spoof, spoof_body) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &[("X-Bomcad-Role", "warehouse"), ("X-Bomcad-Companies", "US01")],
        Some(&spoof_scan),
    )
    .await;
    assert_eq!(
        st_spoof, 403,
        "cross-plant WMS scan spoofing must return 403 Forbidden: {spoof_body}"
    );

    // Confirm ZERO stock was written to DE-01-A01-R01-L1!
    let (st_check, check_body) = http_json(
        addr,
        "GET",
        "/api/wms/overview?plant=DE-01",
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert_eq!(st_check, 200);
    let occs = check_body["data"]["occupancies"].as_array().unwrap();
    assert!(
        occs.iter()
            .filter(|o| o["bin_id"] == "DE-01-A01-R01-L1")
            .all(|o| o["total_qty"].as_str().unwrap_or("0") == "0"),
        "DE-01 bin must remain empty after spoof attempt: {occs:?}"
    );

    task.abort();
}

// ============================================================================
// RT3-P0-07: Multi-threaded parallel execute of approved proposal executes once
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn rt3_p0_07_concurrent_copilot_proposal_execute_exactly_once() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&make_multi_company_snapshot("Concurrent Execute Test"))
            .unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    let agent = Actor {
        id: "copilot-agent".into(),
        display_name: "Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let buyer = Actor {
        id: "human-buyer".into(),
        display_name: "Human Buyer".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };

    const ROUNDS: usize = 10;
    const WORKERS: usize = 8;

    for round in 0..ROUNDS {
        let prop_id = format!("PROP-RACE-{round:02}");
        let po_id = format!("PO-RACE-{round:02}");
        {
            let store = state.store();
            let mut queue = ApprovalQueue::replay(&*store).unwrap();
            queue
                .propose(
                    &*store,
                    &agent,
                    ProposalRequest {
                        id: Some(prop_id.clone()),
                        copilot_kind: CopilotKind::ShortageReschedule,
                        company: CompanyCode::new("US01"),
                        plant: Some(PlantId::new("US-01")),
                        title: format!("Race Test PO {round}"),
                        summary: "Concurrent double-execute guard".into(),
                        severity: ProposalSeverity::High,
                        required_human_roles: vec![Role::Buyer],
                        evidence: json!({ "round": round }),
                        action_payload: ProposalAction::DraftPo {
                            po_id: po_id.clone(),
                            vendor_id: VendorId::new("V-RACE"),
                            part_id: PartId::new("PART-RACE"),
                            description: "Race Test Part".into(),
                            quantity: dec("4"),
                            unit: Unit::Ea,
                            unit_price: dec("100.00"),
                            currency: Currency::USD,
                            functional_currency: Currency::USD,
                            fx_rate_to_functional: Decimal::ONE,
                            needed_by: d(2026, 7, 15),
                            lead_days: 5,
                            expedite: false,
                        },
                    },
                )
                .unwrap();
            queue
                .approve(&*store, &prop_id, &buyer, Some("Approved for execution".into()))
                .unwrap();
        }

        let barrier = Arc::new(Barrier::new(WORKERS));
        let mut handles = Vec::with_capacity(WORKERS);
        for _ in 0..WORKERS {
            let b = barrier.clone();
            let path = format!("/api/copilots/proposals/{prop_id}/execute");
            handles.push(tokio::spawn(async move {
                b.wait().await;
                let (st, _body) = http_json(
                    addr,
                    "POST",
                    &path,
                    &[("X-Bomcad-Role", "admin"), ("X-Bomcad-Actor", "exec-admin")],
                    Some(&json!({})),
                )
                .await;
                st
            }));
        }

        let mut ok_200 = 0usize;
        let mut conflict_409 = 0usize;
        for h in handles {
            let st = h.await.unwrap();
            match st {
                200 => ok_200 += 1,
                409 => conflict_409 += 1,
                other => {
                    panic!("round {round}: unexpected status {other} during parallel execute")
                }
            }
        }
        assert_eq!(ok_200, 1, "round {round}: expected exactly 1 winner HTTP 200, got {ok_200}");
        assert_eq!(
            conflict_409,
            WORKERS - 1,
            "round {round}: expected {} HTTP 409 conflicts",
            WORKERS - 1
        );

        let store = state.store();
        let prop_events = store
            .query(&EventFilter {
                aggregate_type: Some("copilot_proposal".into()),
                aggregate_id: Some(prop_id.clone()),
                ..Default::default()
            })
            .unwrap();
        let exec_count = prop_events
            .iter()
            .filter(|e| e.event_type == "copilot.executed")
            .count();
        assert_eq!(exec_count, 1, "round {round}: expected exactly 1 copilot.executed event");

        let po_events = store
            .query(&EventFilter {
                aggregate_type: Some("po".into()),
                aggregate_id: Some(po_id.clone()),
                ..Default::default()
            })
            .unwrap();
        let drafted_count = po_events
            .iter()
            .filter(|e| e.event_type == "po.drafted")
            .count();
        assert_eq!(drafted_count, 1, "round {round}: expected exactly 1 po.drafted event");
    }

    task.abort();
}

// ============================================================================
// RT3-P0-09 (HTTP): POST /api/mes/qa RBAC before mutation & no ad-hoc plans
// ============================================================================

#[tokio::test]
async fn rt3_p0_09_mes_qa_rbac_before_mutation_and_ncr_gate_immutability() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let wc_assy = WorkCenter {
        id: WorkCenterId::new("WC-ASSY"),
        plant: PlantId::new("US-01"),
        name: "Assembly Cell".into(),
        kind: WorkCenterKind::Assembly,
        daily_capacity_minutes: 480,
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        labor_rate_per_hr: dec("60"),
        machine_rate_per_hr: dec("20"),
        currency: Currency::USD,
        cost_center: None,
    };
    let routing = Routing {
        id: RoutingId::new("RTG-US-1"),
        part_id: PartId::new("PART-US"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: wc_assy.id.clone(),
                description: "Assembly".into(),
                setup_minutes: dec("5"),
                run_minutes_per_unit: dec("15"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: wc_assy.id.clone(),
                description: "Final Pack".into(),
                setup_minutes: dec("2"),
                run_minutes_per_unit: dec("5"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
        ],
    };
    let wo = WorkOrder {
        id: WorkOrderId::new("WO-MES-QA-1"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("PART-US"),
        revision: Revision::new("A"),
        planned_qty: Qty::each(1),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: routing.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("250.00"),
        planned_start: d(2026, 4, 1),
        planned_due: d(2026, 4, 10),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };

    let mut snap = make_multi_company_snapshot("MES QA RBAC Test");
    snap.work_orders = vec![wo.clone()];
    snap.routings = vec![routing.clone()];
    snap.work_centers = vec![wc_assy];
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("admin");
    let mut mes = MesEngine::new("seed-mes");
    let stn_id = StationId::new("STN-US-01");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn_id.clone(), "US01", "US-01", "WC-ASSY", "Cell 1", true),
    )
    .unwrap();
    mes.station_login(
        &store,
        &admin,
        &stn_id,
        Utc.with_ymd_and_hms(2026, 4, 1, 8, 0, 0).unwrap(),
    )
    .unwrap();
    mes.register_work_order(&store, &admin, wo, Some(routing)).unwrap();
    drop(store);

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    // 1. Agent & Auditor sending POST /api/mes/qa with custom characteristics MUST get 403
    //    AND must NOT mutate `state.inner.quality_engine`!
    for (role, ch) in [
        ("agent", "INJECTED_BY_AGENT"),
        ("auditor", "INJECTED_BY_AUDITOR"),
    ] {
        let (st, _) = http_json(
            addr,
            "POST",
            "/api/mes/qa",
            &[("X-Bomcad-Role", role)],
            Some(&json!({
                "station_id": "STN-US-01",
                "work_order_id": "WO-MES-QA-1",
                "routing_step_seq": 10,
                "parent_serial": "SN-TEST-01",
                "characteristic": ch,
                "measured_value": "50.00",
                "nominal": "50.00",
                "tol_plus": "0.10",
                "tol_minus": "-0.10"
            })),
        )
        .await;
        assert_eq!(st, 403, "role {role} must get 403 on POST /api/mes/qa");
    }

    {
        let qe = state.inner.quality_engine.read().unwrap();
        assert!(
            qe.plan(&InspectionPlanId::new("QP-MES-PART-US-INJECTED_BY_AGENT"))
                .is_none()
                && qe
                    .plan(&InspectionPlanId::new("QP-MES-PART-US-INJECTED_BY_AUDITOR"))
                    .is_none(),
            "unauthorized POST /api/mes/qa must never mutate quality_engine plans"
        );
    }

    // 2. Authorized operator CANNOT auto-register arbitrary ad-hoc characteristic (400).
    let op_hdrs = [
        ("X-Bomcad-Role", "operator"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let (st_adhoc, adhoc_body) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &op_hdrs,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-MES-QA-1",
            "routing_step_seq": 10,
            "parent_serial": "SN-TEST-01",
            "characteristic": "ARBITRARY_ADHOC_BYPASS",
            "measured_value": "1.00",
            "nominal": "1.00",
            "tol_plus": "10.00",
            "tol_minus": "-10.00"
        })),
    )
    .await;
    assert_eq!(
        st_adhoc, 400,
        "ad-hoc characteristic auto-registration must be rejected: {adhoc_body}"
    );

    // 3. Fail QA on canonical pre-registered characteristic -> BlockedByNcr;
    //    re-submitting a passing measurement on the same step MUST return 400!
    let (st_fail, fail_body) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &op_hdrs,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-MES-QA-1",
            "routing_step_seq": 10,
            "parent_serial": "SN-FAIL-01",
            "characteristic": "housing_bore_diameter_mm",
            "measured_value": "99.90"
        })),
    )
    .await;
    assert_eq!(st_fail, 200, "expected out-of-spec QA to open NCR: {fail_body}");
    assert_eq!(fail_body["data"]["locked"], true);
    assert_eq!(fail_body["data"]["verdict"], "fail");

    let (st_retry, retry_body) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &op_hdrs,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-MES-QA-1",
            "routing_step_seq": 10,
            "parent_serial": "SN-FAIL-01",
            "characteristic": "housing_bore_diameter_mm",
            "measured_value": "60.00"
        })),
    )
    .await;
    assert_eq!(
        st_retry, 400,
        "re-submitting passing QA on BlockedByNcr gate must be rejected with 400: {retry_body}"
    );

    task.abort();
}

// ============================================================================
// RT3-P0-10: Unvalidated POST /api/events rejects unbalanced/corrupt journals
// ============================================================================

#[tokio::test]
async fn rt3_p0_10_post_events_rejects_unbalanced_corrupt_and_closed_period_journals() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&make_multi_company_snapshot("Journal Guard Test")).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let acct_hdrs = [
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Companies", "US01"),
    ];

    // 1. Exact RT3-P0-10 repro: Accountant posts unbalanced JournalEntry (DR 5000, CR 0) -> 400!
    let unbalanced_je = JournalEntry {
        id: "JE-UNBALANCED-1".into(),
        company: CompanyCode::new("US01"),
        posting_date: d(2026, 6, 15),
        document_date: d(2026, 6, 15),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "UNBAL".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "acct".into(),
        lines: vec![JournalLine::debit(
            accounts::CASH,
            dec("5000.00"),
            Currency::USD,
            "One-sided debit",
        )],
    };
    let (st_unbal, body_unbal) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_hdrs,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-UNBALANCED-1",
            "event_type": "journal.posted",
            "payload": serde_json::to_value(&unbalanced_je).unwrap()
        })),
    )
    .await;
    assert_eq!(st_unbal, 400, "unbalanced journal.posted must return 400: {body_unbal}");

    // 2. Malformed payload `{"corrupt": true}` -> 400!
    let (st_corrupt, body_corrupt) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_hdrs,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-CORRUPT-1",
            "event_type": "journal.posted",
            "payload": { "corrupt": true }
        })),
    )
    .await;
    assert_eq!(st_corrupt, 400, "malformed journal.posted must return 400: {body_corrupt}");

    // Trial balance MUST remain healthy (200 OK, balanced)!
    let (st_tb, tb_body) = http_json(
        addr,
        "GET",
        "/api/finance/trial-balance?company=US01",
        &acct_hdrs,
        None,
    )
    .await;
    assert_eq!(st_tb, 200, "trial balance must remain healthy: {tb_body}");
    assert_eq!(tb_body["data"]["is_balanced"], true);

    // 3. Close fiscal period 2026-06, then posting a balanced JE in 2026-06 MUST return 400!
    let (st_close, _) = http_json(
        addr,
        "POST",
        "/api/events",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "company": "US01",
            "aggregate_type": "period",
            "aggregate_id": "2026-06",
            "event_type": "period.closed",
            "payload": { "status": "closed" }
        })),
    )
    .await;
    assert_eq!(st_close, 200);

    let balanced_closed = JournalEntry {
        id: "JE-CLOSED-PERIOD".into(),
        company: CompanyCode::new("US01"),
        posting_date: d(2026, 6, 20),
        document_date: d(2026, 6, 20),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "CLOSED".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "acct".into(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("100.00"), Currency::USD, "DR"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "CR"),
        ],
    };
    let (st_closed, _) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_hdrs,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-CLOSED-PERIOD",
            "event_type": "journal.posted",
            "payload": serde_json::to_value(&balanced_closed).unwrap()
        })),
    )
    .await;
    assert_eq!(st_closed, 400, "posting journal into closed period must fail");

    // 4. Forging copilot events via raw /api/events MUST return 403!
    let (st_forge, _) = http_json(
        addr,
        "POST",
        "/api/events",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "company": "US01",
            "aggregate_type": "copilot_proposal",
            "aggregate_id": "PROP-FORGED",
            "event_type": "copilot.approved",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(st_forge, 403);

    task.abort();
}

// ============================================================================
// RT3-P1-03: Non-VoltTrack workspace live PDFs contain ZERO VoltTrack demo data
// ============================================================================

#[tokio::test]
async fn rt3_p1_03_non_volttrack_workspace_pdfs_contain_zero_volttrack_demo_data() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let mut snap = make_multi_company_snapshot("ACME Precision Robotics");
    snap.purchase_orders = vec![PurchaseOrder {
        id: "PO-ACME-2026-001".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("VEND-ACME-PARTS"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Approved,
        rfq_id: None,
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::new("ACME-PUMP-900"),
            description: "ACME Axial Piston Pump 900".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("640.00"),
            weight_kg_per_unit: Some(dec("12.5")),
            wbs_id: None,
            expected_delivery: Some(d(2026, 7, 1)),
        }],
        receipts: vec![],
        cancel_reason: None,
        created_by: "buyer-acme".into(),
        created_at: Utc::now(),
        approved_by: Some("admin".into()),
        approved_at: Some(Utc::now()),
    }];
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let forbidden = [
        "VoltTrack",
        "Midwest Industrial Cranes",
        "Klara Weber",
        "Lyon Port Systems",
        "VT-MCR-600",
        "Elena Rostova",
        "Camille Laurent",
        "Heartland Steel",
    ];

    for kind in [
        "po",
        "packing-slip",
        "commercial-invoice",
        "hybrid-facturx",
        "traveler",
    ] {
        let (st, ct, bytes) = http_raw(
            addr,
            "GET",
            &format!("/api/docs/pdf/{kind}"),
            &[("X-Bomcad-Role", "admin")],
            None,
        )
        .await;
        assert_eq!(st, 200, "GET /api/docs/pdf/{kind} failed");
        assert!(ct.contains("application/pdf"));
        assert!(bytes.starts_with(b"%PDF-1.7"));

        let mut text = decompress_pdf_text_streams(&bytes);
        if kind == "hybrid-facturx" {
            let (_fname, embedded) = extract_embedded_xml(&bytes).unwrap();
            text.push('\n');
            text.push_str(&String::from_utf8_lossy(&embedded));
        }

        assert!(
            text.contains("ACME"),
            "server PDF '{kind}' should render ACME workspace data"
        );
        for bad in forbidden {
            assert!(
                !text.contains(bad),
                "server PDF '{kind}' leaked hardcoded VoltTrack demo string '{bad}'"
            );
        }
    }

    // Honest CoC fail-closed gate: workspace with 0 physical inspections must refuse to fabricate a passing CoC.
    let (coc_st, _coc_ct, coc_bytes) = http_raw(
        addr,
        "GET",
        "/api/docs/pdf/coc",
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert!(
        coc_st == 400 || coc_st == 422,
        "GET /api/docs/pdf/coc on workspace with 0 inspections must fail closed, got {coc_st}"
    );
    let coc_body = String::from_utf8_lossy(&coc_bytes);
    assert!(
        coc_body.contains("COC_EVIDENCE_MISSING"),
        "expected COC_EVIDENCE_MISSING, got: {coc_body}"
    );
    for bad in forbidden {
        assert!(!coc_body.contains(bad), "CoC error leaked demo string '{bad}'");
    }

    task.abort();
}

// ============================================================================
// RT3-P1-04: Unscoped file path params rejected on invoice-match & HSM
// ============================================================================

#[tokio::test]
async fn rt3_p1_04_unscoped_file_path_params_rejected_on_invoice_match_and_hsm() {
    let ws = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    fs::create_dir_all(ws.path().join("wire")).unwrap();
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&make_multi_company_snapshot("Path Param Scope Test")).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    let outside_xml = outside.path().join("secret.xml");
    fs::write(&outside_xml, b"<Secret>OUTSIDE_XML</Secret>").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_xml, ws.path().join("wire/escaped.xml")).unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let agent_hdrs = [("X-Bomcad-Role", "agent")];

    // 1. Reading `state/erp_state.json` via `sample_filename` -> 400!
    let (st1, _) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({ "sample_filename": "state/erp_state.json" })),
    )
    .await;
    assert_eq!(st1, 400);

    // 2. Path traversal `../outside.xml` via `sample_filename` -> 400!
    let (st2, _) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({ "sample_filename": "../outside.xml" })),
    )
    .await;
    assert_eq!(st2, 400);

    // 3. Symlink under `wire/escaped.xml` -> 400!
    #[cfg(unix)]
    {
        let (st3, _) = http_json(
            addr,
            "POST",
            "/api/copilots/run/invoice-match",
            &agent_hdrs,
            Some(&json!({ "sample_filename": "wire/escaped.xml" })),
        )
        .await;
        assert_eq!(st3, 400);
    }

    // 4. Arbitrary `?path=` override on GET /api/procure/homesodamachine -> 400!
    let (st_hsm, body_hsm) = http_json(
        addr,
        "GET",
        &format!("/api/procure/homesodamachine?path={}", outside.path().display()),
        &[("X-Bomcad-Role", "auditor")],
        None,
    )
    .await;
    assert_eq!(
        st_hsm, 400,
        "caller-supplied ?path= override on /api/procure/homesodamachine must return 400: {body_hsm}"
    );

    task.abort();
}

// ============================================================================
// RT-4 Stub Elimination: Shortage Copilot uses real workspace CAD `.mesh`
// ============================================================================

#[tokio::test]
async fn rt4_shortage_copilot_uses_real_workspace_cad_mesh_not_hardcoded_demo_cylinders() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("ACME-ASSY-100"), Decimal::ZERO);
    init_stock.insert(PartId::new("ACME-SUB-100"), Decimal::ZERO);
    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("ACME-ASSY-100"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: dec("1"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("2000"),
            },
            MrpPart {
                part_id: PartId::new("ACME-SUB-100"),
                plant: PlantId::new("US-01"),
                lead_days: 15,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("400"),
            },
        ],
        bom_edges: vec![BomEdge::new("ACME-ASSY-100", "ACME-SUB-100", Decimal::ONE)],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-ACME-SHORT".into(),
            part_id: PartId::new("ACME-ASSY-100"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 4),
            qty: dec("4"),
        }],
    };

    let mut snap = make_multi_company_snapshot("ACME Real CAD Shortage");
    snap.mrp_input = Some(mrp_input);
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    // Part A: With NO `<workspace>/cad/*.mesh` on a non-VT/HSM part, MUST NOT fabricate
    // hardcoded 58mm/65mm MOTOR-HOUSING cylinders!
    let state_no_cad = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr1, task1) = spawn_server(state_no_cad).await;
    let (st1, res1) = http_json(
        addr1,
        "POST",
        "/api/copilots/run/shortage",
        &[("X-Bomcad-Role", "agent")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st1, 200, "{res1}");
    assert!(
        res1["data"]["report"]["verified_substitutes"]
            .as_array()
            .unwrap()
            .is_empty(),
        "must not synthesize fake demo 3D substitutes when workspace has no CAD meshes: {res1}"
    );
    assert!(
        res1["data"]["report"]["rejected_substitutes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    task1.abort();

    // Part B: Write a REAL 2-solid CAD `.mesh` file under `<workspace>/cad/acme_fixture.mesh`,
    // and verify shortage copilot loads that REAL mesh and runs `bomcad-fit` on its actual solids!
    fs::create_dir_all(tmp.path().join("cad")).unwrap();
    let s1 = box_solid(
        "acme_rotor_block",
        [0.0, 0.0, 0.0],
        [20.0, 20.0, 20.0],
        Some([0.2, 0.5, 0.7]),
    )
    .unwrap();
    let s2 = box_solid(
        "acme_housing_frame",
        [25.0, 0.0, 0.0],
        [45.0, 20.0, 20.0],
        Some([0.6, 0.6, 0.6]),
    )
    .unwrap();
    let scene = finalize_scene(vec![s1, s2], json!({})).unwrap();
    write_scene_mesh(&scene, &tmp.path().join("cad/acme_fixture.mesh")).unwrap();

    let state_with_cad = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr2, task2) = spawn_server(state_with_cad).await;
    let (st2, res2) = http_json(
        addr2,
        "POST",
        "/api/copilots/run/shortage",
        &[("X-Bomcad-Role", "agent")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st2, 200, "{res2}");
    let verified = res2["data"]["report"]["verified_substitutes"]
        .as_array()
        .unwrap();
    let rejected = res2["data"]["report"]["rejected_substitutes"]
        .as_array()
        .unwrap();
    assert!(
        !verified.is_empty(),
        "real workspace CAD mesh must produce verified 3D fit substitute: {res2}"
    );
    assert!(
        !rejected.is_empty(),
        "real workspace CAD mesh overlap variant must produce rejected 3D clash: {res2}"
    );
    let serialized = serde_json::to_string(&res2).unwrap();
    assert!(
        !serialized.contains("MOTOR-HOUSING"),
        "must not contain hardcoded MOTOR-HOUSING stub solid"
    );
    task2.abort();
}

// ============================================================================
// Wave 8 Pass 2 Permanent Regression Tests
// ============================================================================

/// Helper building a 4-entity (`US01` with `US-01` & `US-02`, `DE01` with `DE-01`, `MX01` with
/// `MX-01`, `FR01` with `FR-01`) workspace snapshot for Pass 2 RBAC and OData isolation tests.
fn make_four_entity_pass2_snapshot(name: &str) -> ErpStateSnapshot {
    let now = Utc::now();
    let cal_us = BusinessCalendar::standard_mon_fri("US-STD");
    let cal_de = BusinessCalendar::standard_mon_fri("DE-STD");

    let wc_us = WorkCenter::new(
        "WC-US-01",
        PlantId::new("US-01"),
        "US Assembly Cell",
        WorkCenterKind::Assembly,
        480,
        dec("65"),
        dec("40"),
        cal_us.clone(),
    );
    let wc_de = WorkCenter::new(
        "WC-DE-01",
        PlantId::new("DE-01"),
        "DE Secret Assembly Cell",
        WorkCenterKind::Assembly,
        480,
        dec("75"),
        dec("50"),
        cal_de.clone(),
    );

    let rtg_us = Routing {
        id: RoutingId::new("RTG-US-01"),
        part_id: PartId::new("PART-US"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            description: "US Final Assembly".into(),
            work_center_id: WorkCenterId::new("WC-US-01"),
            setup_minutes: dec("15"),
            run_minutes_per_unit: dec("30"),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
    };
    let rtg_de = Routing {
        id: RoutingId::new("RTG-DE-01"),
        part_id: PartId::new("PART-DE-SECRET"),
        revision: Revision::new("A"),
        plant: PlantId::new("DE-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            description: "DE Secret Assembly".into(),
            work_center_id: WorkCenterId::new("WC-DE-01"),
            setup_minutes: dec("20"),
            run_minutes_per_unit: dec("45"),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
    };

    let wo_us = WorkOrder {
        id: WorkOrderId::new("WO-US-001"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("PART-US"),
        revision: Revision::new("A"),
        routing_id: rtg_us.id.clone(),
        planned_qty: Qty::new(dec("2"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("250.00"),
        status: WorkOrderStatus::Released,
        wbs_id: None,
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 10),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    let wo_de = WorkOrder {
        id: WorkOrderId::new("WO-DE-001"),
        company: CompanyCode::new("DE01"),
        plant: PlantId::new("DE-01"),
        part_id: PartId::new("PART-DE-SECRET"),
        revision: Revision::new("A"),
        routing_id: rtg_de.id.clone(),
        planned_qty: Qty::new(dec("2"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        currency: Currency::EUR,
        functional_currency: Currency::EUR,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("400.00"),
        status: WorkOrderStatus::Released,
        wbs_id: None,
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 10),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };

    let po_us01 = PurchaseOrder {
        id: "PO-US01-VISIBLE".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("V-US-01"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Approved,
        rfq_id: None,
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::new("PART-US"),
            description: "US Standard Part".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: Some(dec("2")),
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 15)),
        }],
        receipts: vec![],
        cancel_reason: None,
        created_by: "buyer-us".into(),
        created_at: now,
        approved_by: Some("admin".into()),
        approved_at: Some(now),
    };
    let po_us02 = PurchaseOrder {
        id: "PO-US02-SECRET".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-02"),
        vendor_id: VendorId::new("V-US-02"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Approved,
        rfq_id: None,
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::new("PART-US02-SECRET"),
            description: "US-02 Confidential Part".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("999.00"),
            weight_kg_per_unit: Some(dec("3")),
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 15)),
        }],
        receipts: vec![],
        cancel_reason: None,
        created_by: "buyer-us02".into(),
        created_at: now,
        approved_by: Some("admin".into()),
        approved_at: Some(now),
    };

    let so_us01 = bomcad_sales::SalesOrder {
        id: "SO-US01-VISIBLE".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        customer_id: bomcad_erp_core::CustomerId::new("CUST-US01"),
        quote_id: None,
        customer_po: Some("CPO-US01".into()),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        order_date: d(2026, 6, 1),
        requested_delivery_date: d(2026, 6, 20),
        promised_delivery_date: Some(d(2026, 6, 20)),
        status: bomcad_sales::SalesOrderStatus::Created,
        lines: vec![bomcad_sales::SalesOrderLine {
            line_no: 1,
            part_id: PartId::new("PART-US"),
            description: "US Widget".into(),
            ordered_qty: dec("2"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("500.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("500.00"),
            line_total: dec("1000.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(PlantId::new("US-01")),
            fulfillment_path: None,
            promised_date: Some(d(2026, 6, 20)),
        }],
        subtotal: dec("1000.00"),
        shipments: vec![],
        invoice_ids: vec![],
        partner_company: None,
        created_by: "sales-us".into(),
        created_at: now,
    };
    let so_us02 = bomcad_sales::SalesOrder {
        id: "SO-US02-SECRET".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-02"),
        customer_id: bomcad_erp_core::CustomerId::new("CUST-US02-VIP"),
        quote_id: None,
        customer_po: Some("CPO-US02-SECRET".into()),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        order_date: d(2026, 6, 1),
        requested_delivery_date: d(2026, 6, 20),
        promised_delivery_date: Some(d(2026, 6, 20)),
        status: bomcad_sales::SalesOrderStatus::Created,
        lines: vec![bomcad_sales::SalesOrderLine {
            line_no: 1,
            part_id: PartId::new("PART-US02-SECRET"),
            description: "US-02 Secret Assembly".into(),
            ordered_qty: dec("5"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("2000.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("2000.00"),
            line_total: dec("10000.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(PlantId::new("US-02")),
            fulfillment_path: None,
            promised_date: Some(d(2026, 6, 20)),
        }],
        subtotal: dec("10000.00"),
        shipments: vec![],
        invoice_ids: vec![],
        partner_company: None,
        created_by: "sales-us02".into(),
        created_at: now,
    };

    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("PART-US"), Decimal::ZERO);
    init_stock.insert(PartId::new("PART-DE-SECRET"), Decimal::ZERO);
    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: cal_us,
        parts: vec![
            MrpPart {
                part_id: PartId::new("PART-US"),
                plant: PlantId::new("US-01"),
                lead_days: 3,
                safety_stock: dec("1"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("250"),
            },
            MrpPart {
                part_id: PartId::new("PART-DE-SECRET"),
                plant: PlantId::new("DE-01"),
                lead_days: 5,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("900"),
            },
        ],
        bom_edges: vec![],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![
            IndependentDemand {
                id: "DEM-US-1".into(),
                part_id: PartId::new("PART-US"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 10),
                qty: dec("3"),
            },
            IndependentDemand {
                id: "DEM-DE-SECRET-1".into(),
                part_id: PartId::new("PART-DE-SECRET"),
                plant: PlantId::new("DE-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 10),
                qty: dec("4"),
            },
        ],
    };

    ErpStateSnapshot {
        schema_version: 1,
        workspace_name: name.into(),
        fiscal_year: 2026,
        companies: vec![
            CompanyProfile {
                code: CompanyCode::new("US01"),
                legal_name: "MultiCo US Inc.".into(),
                country_iso2: "US".into(),
                functional_currency: Currency::USD,
                tax_id: "12-3456789".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::SapS4Hana,
            },
            CompanyProfile {
                code: CompanyCode::new("DE01"),
                legal_name: "MultiCo DE GmbH".into(),
                country_iso2: "DE".into(),
                functional_currency: Currency::EUR,
                tax_id: "DE298765432".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::SapS4Hana,
            },
            CompanyProfile {
                code: CompanyCode::new("MX01"),
                legal_name: "MultiCo MX S.A. de C.V.".into(),
                country_iso2: "MX".into(),
                functional_currency: Currency::MXN,
                tax_id: "MCM200101AB1".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::SapBusinessOne,
            },
            CompanyProfile {
                code: CompanyCode::new("FR01"),
                legal_name: "MultiCo FR SAS".into(),
                country_iso2: "FR".into(),
                functional_currency: Currency::EUR,
                tax_id: compute_fr_vat_id_from_siren("732829320").unwrap(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::Native,
            },
        ],
        plants: vec![
            PlantProfile {
                id: PlantId::new("US-01"),
                company: CompanyCode::new("US01"),
                name: "Austin Plant".into(),
                city: "Austin".into(),
                country_iso2: "US".into(),
                calendar_id: "US-STD".into(),
                default_storage_location: StorageLocation::new("RAW1"),
            },
            PlantProfile {
                id: PlantId::new("US-02"),
                company: CompanyCode::new("US01"),
                name: "Dallas Secret Plant".into(),
                city: "Dallas".into(),
                country_iso2: "US".into(),
                calendar_id: "US-STD".into(),
                default_storage_location: StorageLocation::new("RAW1"),
            },
            PlantProfile {
                id: PlantId::new("DE-01"),
                company: CompanyCode::new("DE01"),
                name: "Munich Plant".into(),
                city: "Munich".into(),
                country_iso2: "DE".into(),
                calendar_id: "DE-STD".into(),
                default_storage_location: StorageLocation::new("RAW1"),
            },
            PlantProfile {
                id: PlantId::new("MX-01"),
                company: CompanyCode::new("MX01"),
                name: "Monterrey Plant".into(),
                city: "Monterrey".into(),
                country_iso2: "MX".into(),
                calendar_id: "MX-STD".into(),
                default_storage_location: StorageLocation::new("RAW1"),
            },
            PlantProfile {
                id: PlantId::new("FR-01"),
                company: CompanyCode::new("FR01"),
                name: "Lyon Plant".into(),
                city: "Lyon".into(),
                country_iso2: "FR".into(),
                calendar_id: "FR-STD".into(),
                default_storage_location: StorageLocation::new("RAW1"),
            },
        ],
        work_centers: vec![wc_us, wc_de],
        routings: vec![rtg_us, rtg_de],
        work_orders: vec![wo_us, wo_de],
        purchase_orders: vec![po_us01, po_us02],
        sales_orders: vec![so_us01, so_us02],
        mrp_input: Some(mrp_input),
        ..ErpStateSnapshot::default()
    }
}

#[tokio::test]
async fn rt3_p2_001_odata_percent_encoded_query_keys_and_missing_plant_fail_closed() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    let snap = make_four_entity_pass2_snapshot("OData Encoded Query RBAC");
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let us01_plant1 = [
        ("X-Bomcad-Role", "auditor"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1. `$%73elect` on A_SalesOrder collection & single-entity MUST NOT leak US-02's SO-US02-SECRET!
    let (st_so_list, so_list) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$%73elect=SalesOrder,SalesOrganization,SoldToParty,TotalNetAmount",
        &us01_plant1,
        None,
    )
    .await;
    assert_eq!(st_so_list, 200, "{so_list}");
    let so_str = serde_json::to_string(&so_list).unwrap();
    assert!(so_str.contains("SO-US01-VISIBLE"), "{so_list}");
    assert!(!so_str.contains("SO-US02-SECRET"), "US-02 SO leaked via $%73elect: {so_list}");

    let (st_so_one, so_one) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder('SO-US02-SECRET')?$%73elect=SalesOrder,SalesOrganization,SoldToParty",
        &us01_plant1,
        None,
    )
    .await;
    assert_eq!(st_so_one, 403, "US-02 single SO lookup must return 403: {so_one}");

    // 2. `$%73elect` on PurchaseOrder collection & single-entity MUST NOT leak PO-US02-SECRET!
    let (st_po_list, po_list) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder?$%73elect=PurchaseOrder,CompanyCode,Supplier",
        &us01_plant1,
        None,
    )
    .await;
    assert_eq!(st_po_list, 200, "{po_list}");
    let po_str = serde_json::to_string(&po_list).unwrap();
    assert!(po_str.contains("PO-US01-VISIBLE"), "{po_list}");
    assert!(!po_str.contains("PO-US02-SECRET"), "US-02 PO leaked via $%73elect: {po_list}");

    let (st_po_one, po_one) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder('PO-US02-SECRET')?$%73elect=PurchaseOrder,CompanyCode,Supplier",
        &us01_plant1,
        None,
    )
    .await;
    assert_eq!(st_po_one, 403, "US-02 single PO lookup must return 403: {po_one}");

    // 3. `$%74op=1` blind cross-company oracle MUST return identical results whether the
    //    foreign DE01 product exists or not (top applied strictly AFTER RBAC filtering)!
    let (st_oracle_real, oracle_real) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Product%20eq%20'PART-DE-SECRET'%20or%20Product%20eq%20'PART-US'&$orderby=Product%20asc&$%74op=1",
        &us01_plant1,
        None,
    )
    .await;
    let (st_oracle_fake, oracle_fake) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Product%20eq%20'PART-AA-NOPE'%20or%20Product%20eq%20'PART-US'&$orderby=Product%20asc&$%74op=1",
        &us01_plant1,
        None,
    )
    .await;
    assert_eq!(st_oracle_real, 200, "{oracle_real}");
    assert_eq!(st_oracle_fake, 200, "{oracle_fake}");
    assert_eq!(
        oracle_real["value"], oracle_fake["value"],
        "cross-company blind oracle via $%74op=1: real={oracle_real} vs fake={oracle_fake}"
    );
    assert_eq!(oracle_real["value"].as_array().unwrap().len(), 1);
    assert_eq!(oracle_real["value"][0]["Product"], "PART-US");

    // 4. Malformed percent-encoding and duplicate system query options MUST return 400!
    let (st_bad_pct, _) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$%ZZselect=Product",
        &us01_plant1,
        None,
    )
    .await;
    assert_eq!(st_bad_pct, 400);

    let (st_dup_opt, _) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$top=5&$%74op=1",
        &us01_plant1,
        None,
    )
    .await;
    assert_eq!(st_dup_opt, 400);

    task.abort();
}

#[tokio::test]
async fn rt3_p2_002_post_events_stock_plant_rbac_and_raw_injection_blocked() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    let snap = make_four_entity_pass2_snapshot("Stock Event Injection Test");
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let wh_us01 = [
        ("X-Bomcad-Role", "warehouse"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    let dest_us02 = bomcad_ledger::StockKey::new(
        "US01",
        "US-02",
        "RAW1",
        "PART-US",
        bomcad_ledger::StockBucket::Unrestricted,
        None,
        None,
    );
    let malicious_stock_payload = bomcad_ledger::StockEventPayload {
        movement_type: bomcad_ledger::MovementType::GoodsReceiptPo,
        sap_code: "101".into(),
        part_id: PartId::new("PART-US"),
        posting_date: d(2026, 6, 5),
        reference: "FORGED-NEG-500".into(),
        base_unit: Unit::Ea,
        base_qty: Decimal::ONE,
        tx_qty: Qty::new(Decimal::ONE, Unit::Ea),
        currency: Currency::USD,
        valuation_method: bomcad_ledger::ValuationMethod::Fifo,
        inventory_class: bomcad_ledger::InventoryClass::Raw,
        total_value: dec("-50000.00"),
        variance_account: None,
        variance_amount: None,
        source_key: None,
        dest_key: Some(dest_us02.clone()),
        lot_id: None,
        serial_no: None,
        order_id: None,
        wbs_id: None,
        partner_company: None,
        wip_delta: Decimal::ZERO,
        layer_deltas: vec![bomcad_ledger::LayerDelta {
            stock_key: dest_us02,
            layer_id: "LAYER-POISON-1".into(),
            received_at: Utc::now(),
            qty_delta: dec("-500"),
            value_delta: dec("-50000"),
            unit_cost: dec("100"),
            currency: Currency::USD,
            inventory_class: bomcad_ledger::InventoryClass::Raw,
            valuation_method: bomcad_ledger::ValuationMethod::Fifo,
            base_unit: Unit::Ea,
            source_event_id: bomcad_erp_core::EventId::now(),
        }],
        reservation_deltas: vec![],
        journal_event_id: None,
        paired_event_id: None,
        reason: Some("poison".into()),
    };

    // 1. US-01 warehouse operator with plant: null attempting US-02 stock injection -> 403 Forbidden!
    let (st1, body1) = http_json(
        addr,
        "POST",
        "/api/events",
        &wh_us01,
        Some(&json!({
            "company": "US01",
            "plant": null,
            "aggregate_type": "stock",
            "aggregate_id": "PART-US",
            "event_type": "stock.received",
            "payload": serde_json::to_value(&malicious_stock_payload).unwrap()
        })),
    )
    .await;
    assert_eq!(st1, 403, "plant-scoped warehouse actor must get 403: {body1}");

    // 2. US-01 warehouse operator with envelope plant: "US-01" but payload key plant: "US-02" -> 403!
    let (st2, body2) = http_json(
        addr,
        "POST",
        "/api/events",
        &wh_us01,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "stock",
            "aggregate_id": "PART-US",
            "event_type": "stock.received",
            "payload": serde_json::to_value(&malicious_stock_payload).unwrap()
        })),
    )
    .await;
    assert_eq!(st2, 403, "cross-plant stock key must get 403: {body2}");

    // 3. Even Admin cannot inject raw `stock.*` events directly via /api/events -> 400 Bad Request!
    let (st3, body3) = http_json(
        addr,
        "POST",
        "/api/events",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "company": "US01",
            "plant": "US-02",
            "aggregate_type": "stock",
            "aggregate_id": "PART-US",
            "event_type": "stock.received",
            "payload": serde_json::to_value(&malicious_stock_payload).unwrap()
        })),
    )
    .await;
    assert_eq!(st3, 400, "raw stock.* injection via /api/events must be rejected: {body3}");

    // 4. Stock ledger remains 100% reconciled and clean!
    let (st_lk, lk) = http_json(
        addr,
        "GET",
        "/api/ledger/stock?company=US01",
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert_eq!(st_lk, 200);
    assert_eq!(lk["data"]["all_reconciled"], true, "{lk}");
    assert!(lk["data"]["companies"][0]["positions"].as_array().unwrap().is_empty());

    task.abort();
}

#[tokio::test]
async fn rt3_p2_004_extreme_iso_dates_and_huge_breakdown_duration_return_400_without_panic() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    let snap = make_four_entity_pass2_snapshot("Extreme Date Safety");
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let store = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("admin");
    let mut pm = MaintenanceRegistry::new(PlantId::new("US-01"), "test-pm");
    pm.register_equipment(
        &store,
        &admin,
        Equipment::new(
            "EQ-US-01",
            CompanyCode::new("US01"),
            PlantId::new("US-01"),
            "WC-US-01",
            "US Assembly Station",
            EquipmentCategory::CncMill,
            "SN-US-01",
            "Haas",
            d(2026, 1, 1),
            EquipmentCriticality::Critical,
        ),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    // 1. GET /api/maintenance/overview?as_of=%2B262142-12-31 -> 400 (no panic!)
    let (st1, body1) = http_json(
        addr,
        "GET",
        "/api/maintenance/overview?as_of=%2B262142-12-31",
        &[("X-Bomcad-Role", "auditor")],
        None,
    )
    .await;
    assert_eq!(st1, 400, "extreme as_of must return 400 without panic: {body1}");

    // 2. POST /api/maintenance/breakdown with reported_date="+262142-12-30" -> 400!
    let (st2, body2) = http_json(
        addr,
        "POST",
        "/api/maintenance/breakdown",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "equipment_id": "EQ-US-01",
            "duration_hours": 48,
            "reason": "extreme date test",
            "reported_date": "+262142-12-30"
        })),
    )
    .await;
    assert_eq!(st2, 400, "extreme reported_date must return 400 without panic: {body2}");

    // 3. POST /api/maintenance/breakdown with huge duration_hours DoS -> 400!
    let (st3, body3) = http_json(
        addr,
        "POST",
        "/api/maintenance/breakdown",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "equipment_id": "EQ-US-01",
            "duration_hours": 10000000,
            "reason": "dos duration test",
            "reported_date": "2026-06-05"
        })),
    )
    .await;
    assert_eq!(st3, 400, "excessive duration_hours must return 400: {body3}");

    // 4. POST /api/mrp/what-if with outage_start_date="+262142-12-30" -> 400!
    let (st4, body4) = http_json(
        addr,
        "POST",
        "/api/mrp/what-if",
        &[("X-Bomcad-Role", "auditor")],
        Some(&json!({
            "scenario_name": "boom",
            "outage_work_center": "WC-US-01",
            "outage_start_date": "+262142-12-30"
        })),
    )
    .await;
    assert_eq!(st4, 400, "extreme outage_start_date must return 400 without panic: {body4}");

    // 5. POST /api/mrp/what-if with huge outage window DoS -> 400!
    let (st5, body5) = http_json(
        addr,
        "POST",
        "/api/mrp/what-if",
        &[("X-Bomcad-Role", "auditor")],
        Some(&json!({
            "scenario_name": "dos-span",
            "outage_work_center": "WC-US-01",
            "outage_start_date": "2026-01-01",
            "outage_end_date": "2050-01-01"
        })),
    )
    .await;
    assert_eq!(st5, 400, "multi-decade outage span must return 400: {body5}");

    task.abort();
}

#[tokio::test]
async fn rt3_p2_007_systematic_cross_company_and_cross_plant_rbac_isolation() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    fs::create_dir_all(ws.path().join("docs")).unwrap();
    fs::create_dir_all(ws.path().join("compliance")).unwrap();
    fs::create_dir_all(ws.path().join("wire")).unwrap();

    // Seed secret FR PDF & unregistered DE XML on disk!
    fs::write(ws.path().join("docs/fr-secret-invoice.pdf"), b"%PDF-1.7\n%FR01-CONFIDENTIAL-PDF\n%%EOF").unwrap();
    fs::write(
        ws.path().join("compliance/unregistered-secret.xml"),
        b"<ubl:Invoice><secret>UNREGISTERED-DE01-SECRET</secret></ubl:Invoice>",
    )
    .unwrap();

    let mut snap = make_four_entity_pass2_snapshot("Systematic RBAC Isolation");
    snap.sap_audit = Some(json!({
        "anomalies": [
            {
                "code": "ANOM-US",
                "severity": "error",
                "category": "dirty_master_data",
                "entities": ["US01"],
                "record_id": "PART-US",
                "description": "US anomaly",
                "remediation": "fix US"
            },
            {
                "code": "ANOM-DE",
                "severity": "critical",
                "category": "dirty_master_data",
                "entities": ["DE01"],
                "record_id": "PART-DE-SECRET",
                "description": "DE secret anomaly",
                "remediation": "fix DE"
            }
        ],
        "rescue_plans": [],
        "summary": {
            "total_anomalies": 2,
            "critical_count": 1,
            "error_count": 1,
            "warning_count": 0,
            "by_category": { "dirty_master_data": 2 },
            "rescue_plan_count": 0,
            "total_rescued_qty": "0"
        }
    }));
    snap.ecos = vec![
        bomcad_ecm::Eco {
            id: bomcad_ecm::EcoId::new("ECO-US-01"),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            part_id: PartId::new("PART-US"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "US ECO".into(),
            description: "US change".into(),
            reason: bomcad_ecm::EcoReason::DesignImprovement,
            interchangeability: bomcad_ecm::Interchangeability::DropIn,
            status: bomcad_ecm::EcoStatus::Approved,
            wbs_id: None,
            effective_date: d(2026, 6, 15),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: dec("100"),
            after_unit_cost: dec("110"),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
            blast_radius: None,
            drafted_by: "eng-us".into(),
            drafted_at: Utc::now(),
            analyzed_by: None,
            analyzed_at: None,
            submitted_by: None,
            submitted_at: None,
            approved_by: None,
            approved_at: None,
            implemented_by: None,
            implemented_at: None,
            rejected_by: None,
            rejected_at: None,
            rejection_reason: None,
        },
        bomcad_ecm::Eco {
            id: bomcad_ecm::EcoId::new("ECO-DE-SECRET"),
            company: CompanyCode::new("DE01"),
            plant: PlantId::new("DE-01"),
            part_id: PartId::new("PART-DE-SECRET"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "DE Secret ECO".into(),
            description: "DE confidential change".into(),
            reason: bomcad_ecm::EcoReason::DesignImprovement,
            interchangeability: bomcad_ecm::Interchangeability::DropIn,
            status: bomcad_ecm::EcoStatus::Approved,
            wbs_id: None,
            effective_date: d(2026, 6, 15),
            serial_from: None,
            git_commit: None,
            currency: Currency::EUR,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: dec("200"),
            after_unit_cost: dec("220"),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
            blast_radius: None,
            drafted_by: "eng-de".into(),
            drafted_at: Utc::now(),
            analyzed_by: None,
            analyzed_at: None,
            submitted_by: None,
            submitted_at: None,
            approved_by: None,
            approved_at: None,
            implemented_by: None,
            implemented_at: None,
            rejected_by: None,
            rejected_at: None,
            rejection_reason: None,
        },
    ];
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let store = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("admin");

    // Seed MES stations (US-01 and DE-01) and stock in BOTH US-01 and US-02!
    let mut mes = MesEngine::new("seed-mes");
    mes.register_station(
        &store,
        &admin,
        MesStation::new("STN-US-01", "US01", "US-01", "WC-US-01", "US Cell", false),
    )
    .unwrap();
    mes.register_station(
        &store,
        &admin,
        MesStation::new("STN-DE-01", "DE01", "DE-01", "WC-DE-01", "DE Cell", false),
    )
    .unwrap();

    let policy = bomcad_ledger::LedgerPolicy::new(Currency::USD).with_writer("seed-ledger");
    bomcad_ledger::LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        bomcad_ledger::MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "PART-US",
            Qty::new(dec("10"), Unit::Ea),
            dec("100.00"),
            d(2026, 6, 1),
            "GR-US01",
        ),
    )
    .unwrap();
    bomcad_ledger::LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        bomcad_ledger::MovementRequest::goods_receipt_po(
            "US01",
            "US-02",
            "RAW1",
            "PART-US",
            Qty::new(dec("50"), Unit::Ea),
            dec("1000.00"),
            d(2026, 6, 1),
            "GR-US02-SECRET",
        ),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    // Register a QA inspection plan for PART-US so QA test reaches station check cleanly.
    {
        let mut qe = state.inner.quality_engine.write().unwrap();
        qe.register_plan(bomcad_quality::InspectionPlan {
            id: InspectionPlanId::new("QP-MES-PART-US"),
            part_id: PartId::new("PART-US"),
            revision: Revision::new("A"),
            stage: bomcad_quality::InspectionStage::InProcess,
            title: "US In-Process".into(),
            characteristics: vec![bomcad_quality::Characteristic::bilateral(
                "CH-BORE-DIA",
                "Bore Dia",
                dec("50.00"),
                dec("-0.10"),
                dec("0.10"),
                Unit::Mm,
            )],
            required_digital_checks: vec![],
            atex_certificate_ref: None,
        })
        .unwrap();
    }
    let (addr, task) = spawn_server(state).await;

    let mx_auditor = [("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", "MX01")];
    let mx_agent = [
        ("X-Bomcad-Role", "agent"),
        ("X-Bomcad-Companies", "MX01"),
        ("X-Bomcad-Plants", "MX-01"),
    ];
    let us_auditor = [("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", "US01")];
    let de_auditor = [("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", "DE01")];
    let us01_shop = [
        ("X-Bomcad-Role", "shop_floor"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us01_qa = [
        ("X-Bomcad-Role", "quality"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us01_wh = [
        ("X-Bomcad-Role", "warehouse"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // (1) Docs RBAC: MX01-only auditor blocked from FR secret PDF, US01 PO PDF, FR hybrid Factur-X!
    let (st_fr_pdf, _, raw_fr_pdf) =
        http_raw(addr, "GET", "/api/docs/pdf/fr-secret-invoice.pdf", &mx_auditor, None).await;
    assert_eq!(st_fr_pdf, 403, "MX01 auditor must be blocked from FR PDF");
    assert!(!String::from_utf8_lossy(&raw_fr_pdf).contains("FR01-CONFIDENTIAL-PDF"));

    let (st_po_pdf, _, _) = http_raw(addr, "GET", "/api/docs/pdf/po", &mx_auditor, None).await;
    assert_eq!(st_po_pdf, 403, "MX01 auditor must be blocked from US01 PO PDF");

    let (st_fx_pdf, _, _) =
        http_raw(addr, "GET", "/api/docs/pdf/hybrid-facturx", &mx_auditor, None).await;
    assert_eq!(st_fx_pdf, 403, "MX01 auditor must be blocked from FR01 hybrid Factur-X PDF");

    let (st_cat, cat_body) = http_json(addr, "GET", "/api/docs/catalog", &mx_auditor, None).await;
    assert_eq!(st_cat, 200);
    let cat_str = serde_json::to_string(&cat_body).unwrap();
    assert!(!cat_str.contains("fr-secret-invoice"), "{cat_body}");
    assert!(!cat_str.contains("PO-US01-VISIBLE"), "{cat_body}");
    assert!(!cat_str.contains("PO-US02-SECRET"), "{cat_body}");

    // (2) Wire samples & unregistered compliance sample in invoice-match:
    let (st_wire, wire_body) = http_json(addr, "GET", "/api/wire/samples", &mx_auditor, None).await;
    assert_eq!(st_wire, 200);
    let wire_str = serde_json::to_string(&wire_body).unwrap();
    assert!(!wire_str.contains("PO-US01-VISIBLE") && !wire_str.contains("PO-US02-SECRET"), "{wire_body}");

    let (st_unreg, unreg_body) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &mx_agent,
        Some(&json!({
            "company": "MX01",
            "plant": "MX-01",
            "sample_filename": "compliance/unregistered-secret.xml"
        })),
    )
    .await;
    assert_eq!(st_unreg, 403, "unregistered compliance XML must fail closed with 403: {unreg_body}");
    assert!(!serde_json::to_string(&unreg_body).unwrap().contains("UNREGISTERED-DE01-SECRET"));

    // (3) MES operation & QA cross-company / cross-plant blocks:
    let (st_mes_op, mes_op_body) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &us01_shop,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-DE-001",
            "operation_seq": 10,
            "action": "start"
        })),
    )
    .await;
    assert_eq!(st_mes_op, 403, "US01 operator must not start DE01 WO: {mes_op_body}");

    let (st_mes_qa, mes_qa_body) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &us01_qa,
        Some(&json!({
            "work_order_id": "WO-US-001",
            "station_id": "STN-DE-01",
            "operation_seq": 10,
            "characteristic": "CH-BORE-DIA",
            "measured_value": 50.0
        })),
    )
    .await;
    assert_eq!(st_mes_qa, 403, "US01 QA must not target DE01 station: {mes_qa_body}");

    // (4) MRP MD04, What-If, ECM ECOs, SAP Audit scoped per actor (and DE01-only works without 403!):
    let (st_md_us, md_us) = http_json(addr, "GET", "/api/mrp/md04", &us_auditor, None).await;
    assert_eq!(st_md_us, 200);
    let md_us_str = serde_json::to_string(&md_us).unwrap();
    assert!(md_us_str.contains("PART-US"));
    assert!(!md_us_str.contains("PART-DE-SECRET") && !md_us_str.contains("WC-DE-01"), "{md_us}");

    let (st_md_de, md_de) = http_json(addr, "GET", "/api/mrp/md04", &de_auditor, None).await;
    assert_eq!(st_md_de, 200, "DE01-only auditor must NOT be 403'd on /api/mrp/md04: {md_de}");
    let md_de_str = serde_json::to_string(&md_de).unwrap();
    assert!(md_de_str.contains("PART-DE-SECRET"));
    assert!(!md_de_str.contains("PART-US") && !md_de_str.contains("WC-US-01"), "{md_de}");

    let (st_wi_cross, _) = http_json(
        addr,
        "POST",
        "/api/mrp/what-if",
        &us_auditor,
        Some(&json!({
            "scenario_name": "cross-plant-probe",
            "rush_plant": "DE-01",
            "rush_part_id": "PART-DE-SECRET",
            "rush_qty": 2
        })),
    )
    .await;
    assert_eq!(st_wi_cross, 403, "US01 auditor targeting DE-01 in what-if must return 403");

    let (st_wi_us, wi_us) = http_json(
        addr,
        "POST",
        "/api/mrp/what-if",
        &us_auditor,
        Some(&json!({ "scenario_name": "us-only" })),
    )
    .await;
    assert_eq!(st_wi_us, 200);
    let wi_us_str = serde_json::to_string(&wi_us).unwrap();
    assert!(!wi_us_str.contains("PART-DE-SECRET") && !wi_us_str.contains("WC-DE-01"), "{wi_us}");

    let (st_wi_de, wi_de) = http_json(
        addr,
        "POST",
        "/api/mrp/what-if",
        &de_auditor,
        Some(&json!({ "scenario_name": "de-only" })),
    )
    .await;
    assert_eq!(st_wi_de, 200, "DE01-only auditor must NOT be 403'd on what-if: {wi_de}");
    assert!(!serde_json::to_string(&wi_de).unwrap().contains("PART-US"));

    let (st_eco_de, eco_de) = http_json(addr, "GET", "/api/ecm/ecos", &de_auditor, None).await;
    assert_eq!(st_eco_de, 200, "{eco_de}");
    let eco_de_str = serde_json::to_string(&eco_de).unwrap();
    assert!(eco_de_str.contains("ECO-DE-SECRET") && !eco_de_str.contains("ECO-US-01"));

    let (st_sap_us, sap_us) = http_json(addr, "GET", "/api/sap/audit", &us_auditor, None).await;
    assert_eq!(st_sap_us, 200, "{sap_us}");
    assert_eq!(sap_us["data"]["anomalies_count"], 1);
    assert!(!serde_json::to_string(&sap_us).unwrap().contains("ANOM-DE"));

    let (st_sap_de, sap_de) = http_json(addr, "GET", "/api/sap/audit", &de_auditor, None).await;
    assert_eq!(st_sap_de, 200, "DE01-only auditor must NOT be 403'd on /api/sap/audit: {sap_de}");
    assert_eq!(sap_de["data"]["anomalies_count"], 1);
    assert!(!serde_json::to_string(&sap_de).unwrap().contains("ANOM-US"));

    // (5) Plant-scoped GET /api/ledger/stock?company=US01 MUST recompute buckets/part_summaries/reconciliation
    //     so US-01 warehouse actor sees ONLY US-01 ($1,000), NEVER US-02 ($50,000)!
    let (st_stk, stk) = http_json(
        addr,
        "GET",
        "/api/ledger/stock?company=US01",
        &us01_wh,
        None,
    )
    .await;
    assert_eq!(st_stk, 200, "{stk}");
    let co_stk = &stk["data"]["companies"][0];
    assert_eq!(co_stk["buckets"]["total_on_hand"], "10");
    assert_eq!(co_stk["buckets"]["total_stock_value"], "1000.00");
    assert_eq!(co_stk["buckets"]["total_inventory_value"], "1000.00");
    assert_eq!(co_stk["part_summaries"][0]["total_on_hand"], "10");
    assert_eq!(co_stk["part_summaries"][0]["total_value"], "1000.00");

    // (5b) RT3-P7-P1-01: Plant-scoped GET /api/overview MUST match /api/ledger/stock and NEVER
    //      leak sibling plant US-02's $50,000.00 stock valuation!
    let (st_ov, ov) = http_json(addr, "GET", "/api/overview", &us01_wh, None).await;
    assert_eq!(st_ov, 200, "{ov}");
    let us_ov = ov["data"]["stock_valuation"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["company"] == "US01")
        .expect("US01 overview entry");
    assert_eq!(us_ov["active_positions"], 1);
    assert_eq!(us_ov["total_stock_value"], "1000.00");
    assert_eq!(us_ov["total_inventory_value"], "1000.00");
    assert_eq!(us_ov["gl_inventory_total"], "1000.00");
    assert!(!serde_json::to_string(&ov).unwrap().contains("51000"));
    assert!(!serde_json::to_string(&ov).unwrap().contains("50000"));
    assert_eq!(co_stk["reconciliation"]["subledger_stock_value"], "1000.00");
    assert!(!serde_json::to_string(&stk).unwrap().contains("50000"));

    task.abort();

    // (6) Company-scoped Admin (`X-Bomcad-Companies: US01`) MUST get 403 on POST /api/migrate/graduate!
    let t1_ws = TempDir::new().unwrap();
    fs::create_dir_all(t1_ws.path().join("state")).unwrap();
    fs::write(
        t1_ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&make_multi_company_snapshot("Tier1 Grad Scope Test")).unwrap(),
    )
    .unwrap();
    {
        let jstore = bomcad_erp_core::JsonlSqliteStore::open(t1_ws.path()).unwrap();
        let ev_de = EventEnvelope::new(
            CompanyCode::new("DE01"),
            Some(PlantId::new("DE-01")),
            "admin",
            "seed",
            "master",
            "DE-PART-1",
            "master.part_created",
            json!({ "part": "DE-PART-1" }),
        );
        jstore.append(&[ev_de]).unwrap();
    }
    let t1_state = AppState::open(ServerConfig::new(t1_ws.path())).unwrap();
    let (t1_addr, t1_task) = spawn_server(t1_state).await;

    let (st_grad, grad_body) = http_json(
        t1_addr,
        "POST",
        "/api/migrate/graduate",
        &[("X-Bomcad-Role", "admin"), ("X-Bomcad-Companies", "US01")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(
        st_grad, 403,
        "US01-only admin MUST NOT graduate workspace containing DE01: {grad_body}"
    );
    assert!(!t1_ws.path().join("server.sqlite").exists());
    t1_task.abort();
}

#[tokio::test]
async fn rt4_p2_p0_01_and_02_invoice_match_forged_po_double_post_and_tolerance_bypass_blocked() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    let now = Utc::now();

    // Snapshot-only PO (`PO-SNAP-01`, absent from server.sqlite)
    let snap_po = PurchaseOrder {
        id: "PO-SNAP-01".into(),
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
        receipts: vec![bomcad_procure::GoodsReceipt {
            gr_id: "GR-SNAP-01".into(),
            po_id: "PO-SNAP-01".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            vendor_id: VendorId::new("V-NORD"),
            receipt_date: d(2026, 6, 2),
            currency: Currency::USD,
            delivery_note: None,
            journal_entry_id: "JE-GR-SNAP-01".into(),
            received_by: "wh".into(),
            lines: vec![bomcad_procure::GoodsReceiptLine {
                po_line_no: 1,
                part_id: PartId::new("VT-MTR-IEC132"),
                quantity_received: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("950.00"),
                extended_value: bomcad_erp_core::Money::new(dec("3800.00"), Currency::USD),
                lot_id: None,
                wbs_id: None,
                storage_location: Some("RAW1".into()),
            }],
        }],
        cancel_reason: None,
    };

    let mut snap = make_multi_company_snapshot("Invoice Match P0 Hardening");
    snap.vendors = vec![bomcad_procure::Vendor {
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
    }];
    snap.purchase_orders = vec![snap_po];
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    // Seed a REAL event-sourced PO (`PO-REAL-SQLITE-01`, qty=4 @ $950 = $3,800) in server.sqlite!
    let store = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("admin");
    let mut real_po = PurchaseOrder::draft(
        "PO-REAL-SQLITE-01",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("V-NORD"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            description: "IEC132 Gearmotor".into(),
            ordered_qty: dec("4"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("950.00"),
            weight_kg_per_unit: Some(dec("50")),
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &admin,
        &store,
        "test-seed",
    )
    .unwrap();
    real_po.approve(&admin, &store, "test-seed").unwrap();
    real_po
        .receive_goods(
            bomcad_procure::GoodsReceiptRequest {
                gr_id: "GR-REAL-01".into(),
                receipt_date: d(2026, 6, 2),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![bomcad_procure::GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("4"),
                    lot_id: None,
                    storage_location: Some("RAW1".into()),
                }],
            },
            &admin,
            &store,
            "test-seed",
        )
        .unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    let agent_hdrs = [("X-Bomcad-Role", "agent"), ("X-Bomcad-Actor", "agent-01")];
    let acct_hdrs = [("X-Bomcad-Role", "accountant"), ("X-Bomcad-Actor", "acct-01")];

    let make_810 = |inv_id: &str, po_id: &str, qty: Decimal, price: Decimal| -> String {
        let total = (qty * price).round_dp(2);
        let inv = TaxInvoice {
            invoice_id: inv_id.into(),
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
                legal_name: "ACME US Inc.".into(),
                tax_id: "12-3456789".into(),
                country_iso2: "US".into(),
                postal_code: "78701".into(),
                state: "TX".into(),
                city: "Austin".into(),
                street: "100 Main".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            payment_terms: "Net 30".into(),
            payment_method: "ACH".into(),
            payment_form: "ACH".into(),
            buyer_reference: Some(po_id.into()),
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("VT-MTR-IEC132"),
                description: "IEC132 Gearmotor".into(),
                quantity: qty,
                unit: Unit::Ea,
                unit_price: price,
                line_total: total,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            }],
            subtotal: total,
            tax_total: Decimal::ZERO,
            withholding_total: Decimal::ZERO,
            grand_total: total,
            reference_po: Some(po_id.into()),
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        bomcad_wire::Edi810::from_tax_invoice(&inv, None)
            .serialize(&bomcad_wire::X12EnvelopeConfig::default())
            .unwrap()
    };

    // 1. RT4-P2-P0-01 (Forged PO injection): passing fabricated `purchase_orders: [PO-FORGED-999]`
    //    is ignored -> NOT approved for posting!
    let forged_810 = make_810("INV-FORGED-999", "PO-FORGED-999", dec("50"), dec("1000.00"));
    let (st_forged, forged_res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "format": "x12_810",
            "payload": forged_810,
            "purchase_orders": [ { "id": "PO-FORGED-999" } ]
        })),
    )
    .await;
    assert_eq!(st_forged, 200, "{forged_res}");
    assert_eq!(
        forged_res["data"]["report"]["approved_for_posting_proposal"], false,
        "forged PO must NEVER queue PostApInvoice: {forged_res}"
    );

    // 2. RT4-P2-P0-01 (Snapshot-only PO absent from EventStore): executing proposal fails closed (404)!
    let snap_810 = make_810("INV-SNAP-001", "PO-SNAP-01", dec("4"), dec("950.00"));
    let (st_snap_m, snap_m) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "format": "x12_810",
            "payload": snap_810
        })),
    )
    .await;
    assert_eq!(st_snap_m, 200);
    let snap_prop_id = snap_m["data"]["report"]["proposal"]["id"].as_str().unwrap();
    let (st_sa, _) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{snap_prop_id}/approve"),
        &acct_hdrs,
        None,
    )
    .await;
    assert_eq!(st_sa, 200);
    let (st_se, se_body) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{snap_prop_id}/execute"),
        &acct_hdrs,
        None,
    )
    .await;
    assert_eq!(
        st_se, 404,
        "snapshot-only PO absent from EventStore must fail closed without blind GL post: {se_body}"
    );

    // 3. RT4-P2-P0-02 (Unbounded qty_tolerance_pct):
    //    Role::Agent trying qty_tolerance_pct="100" -> 403 Forbidden; Accountant trying "100" -> 400!
    let overbill_810 = make_810("INV-OVERBILL-10X", "PO-REAL-SQLITE-01", dec("40"), dec("950.00"));
    let (st_tol_agent, tol_agent_body) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "format": "x12_810",
            "payload": overbill_810,
            "qty_tolerance_pct": "100"
        })),
    )
    .await;
    assert_eq!(
        st_tol_agent, 403,
        "Role::Agent must be forbidden from widening tolerances: {tol_agent_body}"
    );

    let (st_tol_acct, tol_acct_body) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &acct_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "format": "x12_810",
            "payload": overbill_810,
            "qty_tolerance_pct": "100"
        })),
    )
    .await;
    assert_eq!(
        st_tol_acct, 400,
        "even human Accountant cannot exceed company AP tolerance cap: {tol_acct_body}"
    );

    // 4. RT4-P2-P0-01 (Duplicate AP double-posting prevention on real EventStore PO):
    //    Queue BOTH INV-DUP-001 and INV-DUP-002 ($3,800 each) against PO-REAL-SQLITE-01, approve both,
    //    execute first -> 200 ($3,800 AP), execute second -> 400 Blocked (AP stays strictly $3,800)!
    let dup1 = make_810("INV-DUP-001", "PO-REAL-SQLITE-01", dec("4"), dec("950.00"));
    let dup2 = make_810("INV-DUP-002", "PO-REAL-SQLITE-01", dec("4"), dec("950.00"));
    let (st_d1, d1_res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({ "company": "US01", "plant": "US-01", "format": "x12_810", "payload": dup1 })),
    )
    .await;
    let (st_d2, d2_res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &agent_hdrs,
        Some(&json!({ "company": "US01", "plant": "US-01", "format": "x12_810", "payload": dup2 })),
    )
    .await;
    assert_eq!(st_d1, 200);
    assert_eq!(st_d2, 200);
    let prop1 = d1_res["data"]["report"]["proposal"]["id"].as_str().unwrap();
    let prop2 = d2_res["data"]["report"]["proposal"]["id"].as_str().unwrap();

    assert_eq!(
        http_json(addr, "POST", &format!("/api/copilots/proposals/{prop1}/approve"), &acct_hdrs, None)
            .await
            .0,
        200
    );
    assert_eq!(
        http_json(addr, "POST", &format!("/api/copilots/proposals/{prop2}/approve"), &acct_hdrs, None)
            .await
            .0,
        200
    );
    let (st_exec1, exec1) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop1}/execute"),
        &acct_hdrs,
        None,
    )
    .await;
    assert_eq!(st_exec1, 200, "first valid AP invoice must execute: {exec1}");

    let (st_exec2, exec2) = http_json(
        addr,
        "POST",
        &format!("/api/copilots/proposals/{prop2}/execute"),
        &acct_hdrs,
        None,
    )
    .await;
    assert_eq!(
        st_exec2, 400,
        "second duplicate AP invoice against already-invoiced PO must block: {exec2}"
    );

    // Verify FinanceEngine trial balance: AP 2100 net credit == $3,800.00 (1x, NEVER 2x or $57,600)!
    let fin = bomcad_finance::FinanceEngine::new("verify");
    let tb = fin
        .trial_balance(&*state.store(), &CompanyCode::new("US01"), d(2026, 12, 31))
        .unwrap();
    assert!(tb.is_balanced);
    let ap_row = tb
        .lines
        .iter()
        .find(|r| r.account.as_str() == accounts::ACCOUNTS_PAYABLE)
        .expect("AP 2100 row must exist");
    assert_eq!(
        ap_row.total_credit - ap_row.total_debit,
        dec("3800.00"),
        "AP 2100 must hold exactly $3,800.00 (single legitimate invoice)"
    );

    task.abort();
}

#[tokio::test]
async fn rt2_p2_p1_01_hybrid_facturx_pdf_visual_matches_embedded_cii_xml() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    fs::create_dir_all(ws.path().join("compliance")).unwrap();

    // Place an unrelated valid FR XML (`REAL-FR-999` for EUR 9,999.00) in compliance/.
    let fr_pack = FrFacturXPack::default();
    let mut unrelated_inv = TaxInvoice {
        invoice_id: "REAL-FR-999".into(),
        company: CompanyCode::new("FR01"),
        series: "FR".into(),
        folio: "999".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 7, 1)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 7, 31),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "Unrelated French SAS".into(),
            tax_id: compute_fr_vat_id_from_siren("732829320").unwrap(),
            country_iso2: "FR".into(),
            postal_code: "75001".into(),
            state: String::new(),
            city: "Paris".into(),
            street: "1 Rue Rivoli".into(),
            tax_regime: None,
            email: Some("billing@unrelated.example".into()),
            electronic_address: Some("billing@unrelated.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Buyer FR SAS".into(),
            tax_id: compute_fr_vat_id_from_siren("552100554").unwrap(),
            country_iso2: "FR".into(),
            postal_code: "69001".into(),
            state: String::new(),
            city: "Lyon".into(),
            street: "2 Rue Bellecour".into(),
            tax_regime: None,
            email: Some("ap@buyer.example".into()),
            electronic_address: Some("ap@buyer.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("REF-999".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("FR-PART-999"),
            description: "Unrelated Item".into(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: dec("9999.00"),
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
    fr_pack.calculate_tax(&mut unrelated_inv).unwrap();
    let unrelated_xml = fr_pack
        .generate_einvoice_with_profile(&unrelated_inv, bomcad_compliance::FacturXProfile::En16931)
        .unwrap()
        .content;
    fs::write(ws.path().join("compliance/fr-facturx-999.xml"), &unrelated_xml).unwrap();

    let snap = make_four_entity_pass2_snapshot("Hybrid Factur-X Parity");
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let (st, _ct, pdf_bytes) = http_raw(
        addr,
        "GET",
        "/api/docs/pdf/hybrid-facturx",
        &[("X-Bomcad-Role", "auditor")],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert!(pdf_bytes.starts_with(b"%PDF-1.7"));

    let visual_text = decompress_pdf_text_streams(&pdf_bytes);
    let (xml_name, embedded_xml_bytes) = extract_embedded_xml(&pdf_bytes).unwrap();
    assert_eq!(xml_name, "factur-x.xml");
    let embedded_xml = String::from_utf8_lossy(&embedded_xml_bytes);

    assert!(visual_text.contains("FX-2026-0001"), "visual PDF should show FX-2026-0001");
    assert!(
        embedded_xml.contains("<ram:ID>FX-2026-0001</ram:ID>"),
        "embedded XML must match visual invoice FX-2026-0001: {embedded_xml}"
    );
    assert!(
        !embedded_xml.contains("REAL-FR-999") && !embedded_xml.contains("9999.00"),
        "embedded XML must NEVER pull unrelated workspace XML REAL-FR-999"
    );

    // Verify embedded XML also passes Factur-X EN 16931 validation!
    let rep = validate_compliance_bytes("FR", "pdfa3b-hybrid", "hybrid-facturx.pdf", &pdf_bytes).unwrap();
    assert!(rep.valid, "generated hybrid PDF/A-3b must pass Factur-X validation: {rep:?}");

    task.abort();
}

#[tokio::test]
async fn rt2_p2_p1_04_compliance_validate_all_isolates_corrupt_pdf_and_non_utf8() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    fs::create_dir_all(ws.path().join("compliance")).unwrap();

    // 1. Corrupt PDF in compliance/
    fs::write(
        ws.path().join("compliance/fr-00-corrupt-facturx.pdf"),
        b"%PDF-1.7\nCORRUPT-NOT-A-VALID-HYBRID-PDF",
    )
    .unwrap();
    // 2. Non-UTF-8 FEC file in compliance/
    fs::write(
        ws.path().join("compliance/fr-02-corrupt-fec.txt"),
        &[0xff, 0xfe, 0x00, 0x80],
    )
    .unwrap();
    // 3. Valid FR Factur-X XML in compliance/
    let fr_pack = FrFacturXPack::default();
    let mut valid_inv = TaxInvoice {
        invoice_id: "FR-VALID-001".into(),
        company: CompanyCode::new("FR01"),
        series: "FR".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 7, 1)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 7, 31),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "MultiCo FR SAS".into(),
            tax_id: compute_fr_vat_id_from_siren("732829320").unwrap(),
            country_iso2: "FR".into(),
            postal_code: "75001".into(),
            state: String::new(),
            city: "Paris".into(),
            street: "1 Rue Rivoli".into(),
            tax_regime: None,
            email: Some("billing@multico.example".into()),
            electronic_address: Some("billing@multico.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Client FR SAS".into(),
            tax_id: compute_fr_vat_id_from_siren("552100554").unwrap(),
            country_iso2: "FR".into(),
            postal_code: "69001".into(),
            state: String::new(),
            city: "Lyon".into(),
            street: "2 Rue Bellecour".into(),
            tax_regime: None,
            email: Some("ap@client.example".into()),
            electronic_address: Some("ap@client.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("REF-001".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("FR-PART-01"),
            description: "Valid Item".into(),
            quantity: Decimal::ONE,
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
    fr_pack.calculate_tax(&mut valid_inv).unwrap();
    let valid_xml = fr_pack
        .generate_einvoice_with_profile(&valid_inv, bomcad_compliance::FacturXProfile::En16931)
        .unwrap()
        .content;
    fs::write(ws.path().join("compliance/fr-01-valid-facturx.xml"), &valid_xml).unwrap();

    let snap = make_four_entity_pass2_snapshot("Compliance Batch Isolation");
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let (st, res) = http_json(
        addr,
        "POST",
        "/api/compliance/validate",
        &[("X-Bomcad-Role", "auditor")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st, 200, "validate-all must NOT abort with 400 on a corrupt PDF: {res}");
    assert_eq!(res["data"]["validated_count"], 3, "{res}");
    assert_eq!(res["data"]["passed_count"], 1, "{res}");
    assert_eq!(res["data"]["failed_count"], 2, "{res}");

    let results = res["data"]["results"].as_array().unwrap();
    let valid_rec = results
        .iter()
        .find(|r| r["filename"].as_str().unwrap().contains("fr-01-valid-facturx.xml"))
        .unwrap();
    assert_eq!(valid_rec["valid"], true);
    let corrupt_pdf_rec = results
        .iter()
        .find(|r| r["filename"].as_str().unwrap().contains("fr-00-corrupt-facturx.pdf"))
        .unwrap();
    assert_eq!(corrupt_pdf_rec["valid"], false);
    assert!(!corrupt_pdf_rec["errors"].as_array().unwrap().is_empty());

    task.abort();
}

#[tokio::test]
async fn rt3_p2_012_mes_operation_invalid_action_or_precondition_persists_zero_side_effect_events() {
    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("state")).unwrap();
    let snap = make_four_entity_pass2_snapshot("MES Prevalidation Test");
    fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let store = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("admin");
    let mut mes = MesEngine::new("seed-mes-preval");
    mes.register_station(
        &store,
        &admin,
        MesStation::new("STN-US-01", "US01", "US-01", "WC-US-01", "US Cell", false),
    )
    .unwrap();
    let baseline_events = store.query(&EventFilter::default()).unwrap().len();

    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    let op_hdrs = [
        ("X-Bomcad-Role", "shop_floor"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1. Invalid action -> 400 Bad Request, ZERO side-effect events persisted!
    let (st1, _) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &op_hdrs,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-US-001",
            "operation_seq": 10,
            "action": "invalid_action"
        })),
    )
    .await;
    assert_eq!(st1, 400);
    assert_eq!(
        state.store().query(&EventFilter::default()).unwrap().len(),
        baseline_events,
        "invalid action must persist zero mes.work_order_registered / mes.station_logged_in events"
    );

    // 2. Disallowed transition (`pause` before start) -> 404, ZERO side-effect events persisted!
    let (st2, _) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &op_hdrs,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-US-001",
            "operation_seq": 10,
            "action": "pause"
        })),
    )
    .await;
    assert_eq!(st2, 404);
    assert_eq!(
        state.store().query(&EventFilter::default()).unwrap().len(),
        baseline_events,
        "failed pause must persist zero side-effect events"
    );

    // 3. Invalid operation_seq on `start` -> 404, ZERO side-effect events persisted!
    let (st3, _) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &op_hdrs,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-US-001",
            "operation_seq": 999,
            "action": "start"
        })),
    )
    .await;
    assert_eq!(st3, 404);
    assert_eq!(
        state.store().query(&EventFilter::default()).unwrap().len(),
        baseline_events,
        "failed start on missing op seq must persist zero side-effect events"
    );

    // 4. Valid `start` succeeds and emits registration + login + operation_started cleanly!
    let (st4, res4) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &op_hdrs,
        Some(&json!({
            "station_id": "STN-US-01",
            "work_order_id": "WO-US-001",
            "operation_seq": 10,
            "action": "start"
        })),
    )
    .await;
    assert_eq!(st4, 200, "valid start failed: {res4}");
    assert_eq!(res4["data"]["execution"]["status"], "running");

    task.abort();
}

#[tokio::test]
async fn rt4_p2_p1_05_hsm_shortage_copilot_verifies_and_rejects_real_3d_substitutes() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("HSM-DISP-01"), Decimal::ZERO);
    init_stock.insert(PartId::new("HSM-PUMP-PERISTALTIC"), Decimal::ZERO);
    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("HSM-DISP-01"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: dec("1"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("1290"),
            },
            MrpPart {
                part_id: PartId::new("HSM-PUMP-PERISTALTIC"),
                plant: PlantId::new("US-01"),
                lead_days: 15,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("42"),
            },
        ],
        bom_edges: vec![BomEdge::new(
            "HSM-DISP-01",
            "HSM-PUMP-PERISTALTIC",
            Decimal::ONE,
        )],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-HSM-SHORT-1".into(),
            part_id: PartId::new("HSM-DISP-01"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 5),
            qty: dec("4"),
        }],
    };

    let mut snap = make_multi_company_snapshot("HSM 3D Substitute Test");
    snap.mrp_input = Some(mrp_input);
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    // Workspace intentionally has NO `cad/*.mesh` — Shortage Copilot MUST resolve parametric
    // `soda_dispenser_family()` CAD scenes with real `soda_dispenser_model()` characteristic names!
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let (st, res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/shortage",
        &[("X-Bomcad-Role", "agent")],
        Some(&json!({ "include_3d_substitutes": true })),
    )
    .await;
    assert_eq!(st, 200, "{res}");
    let verified = res["data"]["report"]["verified_substitutes"]
        .as_array()
        .unwrap();
    let rejected = res["data"]["report"]["rejected_substitutes"]
        .as_array()
        .unwrap();
    assert!(
        !verified.is_empty(),
        "HSM-* shortage must produce >= 1 verified 3D substitute: {res}"
    );
    assert!(
        !rejected.is_empty(),
        "HSM-* shortage must produce >= 1 rejected clashing 3D substitute: {res}"
    );

    task.abort();
}

// ============================================================================
// Wave 8 Pass 3 Permanent Regression Tests (RT3-P3 & RT4-P3)
// ============================================================================

#[tokio::test]
async fn regression_rt3_p3_p0_01_hostile_decimal_max_inputs_return_400_without_panicking() {
    use bomcad_wms::{CartonDimensionsCm, CartonSpec, HandlingUnitKind};

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("p3-admin");
    let us_co = CompanyCode::new("US01");
    let us_pl = PlantId::new("US-01");

    // 1. Seed US01 equipment with runtime_hours=10
    let mut pm_reg = MaintenanceRegistry::new(us_pl.clone(), "seed-pm");
    let mut eq = Equipment::new(
        "EQ-US-OVF",
        us_co.clone(),
        us_pl.clone(),
        "WC-OVF-1",
        "CNC Overflow Mill",
        EquipmentCategory::CncMill,
        "SN-OVF-1",
        "Haas",
        d(2025, 1, 1),
        EquipmentCriticality::Critical,
    );
    eq.runtime_hours = dec("10");
    pm_reg.register_equipment(&store, &admin, eq).unwrap();

    // 2. Seed open WMS HU (tare=0.5 kg) + bin
    let wms = ScanSession::new("seed-wms", "US01", "US-01", admin.clone());
    wms.register_bin(
        &store,
        BinLocation::new(
            "US-01-A01-R01-L1",
            "US-01",
            "RAW1",
            WarehouseZone::BulkStorage,
            "A01",
            1,
            1,
            dec("500"),
            dec("2"),
        )
        .with_abc_class(AbcClass::A),
    )
    .unwrap();
    let carton = CartonSpec::new(
        "BOX-STD",
        HandlingUnitKind::Carton,
        CartonDimensionsCm {
            length_cm: dec("40"),
            width_cm: dec("30"),
            height_cm: dec("25"),
        },
        dec("0.5"),
        dec("25.0"),
    )
    .unwrap();
    let (hu, _) = wms.create_handling_unit(&store, &carton).unwrap();

    // 3. Seed MES station, routing, WO, and started operation
    let mut mes = MesEngine::new("seed-mes");
    let wc = WorkCenterId::new("WC-OVF-1");
    let stn = StationId::new("STN-OVF-1");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn.clone(), us_co.clone(), us_pl.clone(), wc.clone(), "Assy 1", true),
    )
    .unwrap();
    let rtg = Routing {
        id: RoutingId::new("RTG-OVF-1"),
        part_id: PartId::new("PART-OVF-1"),
        revision: Revision::new("A"),
        plant: us_pl.clone(),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: wc.clone(),
                description: "Op 10".into(),
                setup_minutes: dec("5"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: wc.clone(),
                description: "Op 20".into(),
                setup_minutes: dec("5"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
        ],
    };
    let wo = WorkOrder {
        id: WorkOrderId::new("WO-OVF-1"),
        company: us_co.clone(),
        plant: us_pl.clone(),
        part_id: PartId::new("PART-OVF-1"),
        revision: Revision::new("A"),
        planned_qty: Qty::new(dec("5"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: rtg.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("100.00"),
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 15),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    mes.register_work_order(&store, &admin, wo.clone(), Some(rtg.clone()))
        .unwrap();

    let mut snap = make_multi_company_snapshot("RT3-P3-P0-01 Overflow Test");
    snap.work_orders = vec![wo];
    snap.routings = vec![rtg];
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;
    let admin_hdrs = [("X-Bomcad-Role", "admin")];
    let max_str = Decimal::MAX.to_string();

    // (1) POST /api/maintenance/meter with delta_hours = Decimal::MAX -> HTTP 400 (no panic!)
    let (st1, res1) = http_json(
        addr,
        "POST",
        "/api/maintenance/meter",
        &admin_hdrs,
        Some(&json!({
            "equipment_id": "EQ-US-OVF",
            "delta_hours": max_str,
            "delta_cycles": 0,
            "reading_date": "2026-06-02"
        })),
    )
    .await;
    assert_eq!(st1, 400, "maintenance meter Decimal::MAX must return 400: {res1}");

    // (2) POST /api/wms/scan PackToHandlingUnit with weight_kg = Decimal::MAX -> HTTP 400 (no panic!)
    let (st2, res2) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &admin_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "command": "PackToHandlingUnit",
            "lpn": hu.lpn,
            "part_id": "PART-OVF-1",
            "qty": "1",
            "weight_kg": max_str
        })),
    )
    .await;
    assert_eq!(st2, 400, "WMS PackToHandlingUnit Decimal::MAX must return 400: {res2}");

    // (3) POST /api/mes/operation start with machine_ratio = Decimal::MAX -> HTTP 400 (no panic!)
    let (st3, res3) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &admin_hdrs,
        Some(&json!({
            "action": "start",
            "station_id": "STN-OVF-1",
            "work_order_id": "WO-OVF-1",
            "operation_seq": 10,
            "machine_ratio": max_str
        })),
    )
    .await;
    assert_eq!(st3, 400, "MES start with machine_ratio=Decimal::MAX must return 400: {res3}");

    // Start cleanly with ratio 1, then POST /api/mes/operation complete with good_qty=Decimal::MAX, scrap_qty="1" -> HTTP 400!
    let (st_ok, res_ok) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &admin_hdrs,
        Some(&json!({
            "action": "start",
            "station_id": "STN-OVF-1",
            "work_order_id": "WO-OVF-1",
            "operation_seq": 10,
            "machine_ratio": "1"
        })),
    )
    .await;
    assert_eq!(st_ok, 200, "valid MES start failed: {res_ok}");

    let (st4, res4) = http_json(
        addr,
        "POST",
        "/api/mes/operation",
        &admin_hdrs,
        Some(&json!({
            "action": "complete",
            "station_id": "STN-OVF-1",
            "work_order_id": "WO-OVF-1",
            "operation_seq": 10,
            "good_qty": max_str,
            "scrap_qty": "1"
        })),
    )
    .await;
    assert_eq!(st4, 400, "MES complete with good_qty=Decimal::MAX + scrap_qty=1 must return 400: {res4}");

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p3_p0_02_and_rt4_p3_p1_04_sap_repair_and_queue_cross_company_rbac() {
    use bomcad_copilots::{CounterpartyOrderLineSpec, IntercompanyAlignSide, SapTargetSystem};
    use bomcad_sap_bridge::{
        AnomalyCategory, AnomalySeverity, AuditSummary, RescueTransferLeg, RescueTransferPlan,
        ShadowAnomaly, ShadowAuditResult,
    };

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("global-admin");

    let mut snap = make_multi_company_snapshot("RT3-P3-P0-02 SAP Repair & Queue RBAC");
    snap.companies.push(CompanyProfile {
        code: CompanyCode::new("MX01"),
        legal_name: "ACME MX SA de CV".into(),
        country_iso2: "MX".into(),
        functional_currency: Currency::MXN,
        tax_id: "ACM200101AB1".into(),
        fiscal_year_start_month: 1,
        erp_origin: ErpOrigin::SapBusinessOne,
    });
    snap.plants.push(PlantProfile {
        id: PlantId::new("MX-01"),
        company: CompanyCode::new("MX01"),
        name: "Monterrey Plant".into(),
        city: "Monterrey".into(),
        country_iso2: "MX".into(),
        calendar_id: "MX-STD".into(),
        default_storage_location: StorageLocation::new("WH01"),
    });

    let rescue_plan = RescueTransferPlan {
        b1_entity: CompanyCode::new("MX01"),
        b1_plant: PlantId::new("MX-01"),
        b1_doc_num: "B1-SO-777".into(),
        customer_code: "C-MX-9".into(),
        canonical_part_id: PartId::new("MOTOR-48V"),
        b1_item_code: "MX-MOTOR-48V".into(),
        demanded_qty: dec("10"),
        local_available_qty: Decimal::ZERO,
        shortfall_qty: dec("10"),
        rescued_qty: dec("10"),
        remaining_gap_qty: Decimal::ZERO,
        unit: Unit::Ea,
        legs: vec![RescueTransferLeg {
            from_company: CompanyCode::new("DE01"),
            from_plant: PlantId::new("DE-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_company: CompanyCode::new("MX01"),
            to_plant: PlantId::new("MX-01"),
            to_warehouse: StorageLocation::new("WH01"),
            canonical_part_id: PartId::new("MOTOR-48V"),
            b1_item_code: "MX-MOTOR-48V".into(),
            transfer_qty: dec("10"),
            unit: Unit::Ea,
            donor_unrestricted_before: dec("50"),
            donor_safety_stock: dec("5"),
            estimated_lead_days: 4,
        }],
    };
    let anomalies = vec![
        ShadowAnomaly {
            code: "MD-INVALID-UOM".into(),
            severity: AnomalySeverity::Warning,
            category: AnomalyCategory::DirtyMasterData,
            entities: vec![CompanyCode::new("US01")],
            record_id: "MARA:US-BOLT-1".into(),
            description: "Invalid UoM PCSX in US01".into(),
            remediation: "Standardize to EA".into(),
            rescue_plan: None,
        },
        ShadowAnomaly {
            code: "MD-INVALID-UOM".into(),
            severity: AnomalySeverity::Warning,
            category: AnomalyCategory::DirtyMasterData,
            entities: vec![CompanyCode::new("DE01")],
            record_id: "MARA:DE-BOLT-1".into(),
            description: "Invalid UoM PCSX in DE01".into(),
            remediation: "Standardize to EA".into(),
            rescue_plan: None,
        },
        ShadowAnomaly {
            code: "ATP-BLIND-B1-STOCKOUT".into(),
            severity: AnomalySeverity::Critical,
            category: AnomalyCategory::BlindRegionalAtpGap,
            entities: vec![CompanyCode::new("MX01"), CompanyCode::new("DE01")],
            record_id: "ORDR:MX01:B1-SO-777:MX-MOTOR-48V".into(),
            description: "MX01 stockout rescuable from DE01/DE-01".into(),
            remediation: "Intercompany STO from DE01/DE-01".into(),
            rescue_plan: Some(rescue_plan.clone()),
        },
    ];
    let audit = ShadowAuditResult {
        summary: AuditSummary::from_findings(&anomalies, std::slice::from_ref(&rescue_plan)),
        anomalies,
        rescue_plans: vec![rescue_plan.clone()],
    };
    snap.sap_audit = Some(serde_json::to_value(&audit).unwrap());
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    // 1. MX01/MX-01 Agent calls POST /api/copilots/run/sap-repair -> HTTP 200, 0 proposals, ZERO DE01 leak!
    let mx_agent = [
        ("X-Bomcad-Role", "agent"),
        ("X-Bomcad-Companies", "MX01"),
        ("X-Bomcad-Plants", "MX-01"),
    ];
    let (st_mx, res_mx) = http_json(
        addr,
        "POST",
        "/api/copilots/run/sap-repair",
        &mx_agent,
        None,
    )
    .await;
    assert_eq!(st_mx, 200, "MX01 sap-repair must return 200: {res_mx}");
    assert_eq!(res_mx["data"]["report"]["actionable_proposals_enqueued"], 0);
    let mx_dump = serde_json::to_string(&res_mx).unwrap();
    assert!(
        !mx_dump.contains("DE01") && !mx_dump.contains("donor_unrestricted_before"),
        "MX01 sap-repair leaked unauthorized DE01 donor stock: {mx_dump}"
    );
    assert_eq!(store.latest_seq().unwrap(), 0);

    // 2. RT4-P3-P1-04: US01-scoped Engineer calls POST /api/copilots/run/sap-repair -> HTTP 200
    //    (NOT 403 partial-write abort!), enqueuing ONLY the US01 anomaly!
    let us_eng = [
        ("X-Bomcad-Role", "engineer"),
        ("X-Bomcad-Companies", "US01"),
    ];
    let (st_us, res_us) = http_json(
        addr,
        "POST",
        "/api/copilots/run/sap-repair",
        &us_eng,
        None,
    )
    .await;
    assert_eq!(
        st_us, 200,
        "US01 Engineer sap-repair must succeed with US01-only proposals instead of 403 partial write: {res_us}"
    );
    assert_eq!(res_us["data"]["report"]["actionable_proposals_enqueued"], 1);
    assert_eq!(res_us["data"]["report"]["proposals"][0]["company"], "US01");

    // 3. Seed cross-company RescueB1Stockout, AlignIntercompanyPrice, CreateCounterpartyOrder as Admin,
    //    and verify MX01/MX-01 actor with planner,buyer,accountant roles CANNOT view, approve, or execute!
    let mut q = ApprovalQueue::replay(&store).unwrap();
    let p_rescue = q
        .propose(
            &store,
            &admin,
            ProposalRequest {
                id: Some("PROP-P3-RESCUE".into()),
                copilot_kind: CopilotKind::SapDirtyDataRepair,
                company: CompanyCode::new("MX01"),
                plant: Some(PlantId::new("MX-01")),
                title: "Rescue MX01 from DE01".into(),
                summary: "Drain DE01 stock".into(),
                severity: ProposalSeverity::Critical,
                required_human_roles: vec![Role::Planner, Role::Buyer],
                evidence: json!({ "rescue_plan": rescue_plan }),
                action_payload: ProposalAction::RescueB1Stockout {
                    b1_company: CompanyCode::new("MX01"),
                    b1_plant: PlantId::new("MX-01"),
                    b1_doc_num: "B1-SO-777".into(),
                    customer_code: "C-MX-9".into(),
                    canonical_part_id: PartId::new("MOTOR-48V"),
                    b1_item_code: "MX-MOTOR-48V".into(),
                    shortfall_qty: dec("10"),
                    rescued_qty: dec("10"),
                    unit: Unit::Ea,
                    legs: rescue_plan.legs.clone(),
                },
            },
        )
        .unwrap();
    let p_align = q
        .propose(
            &store,
            &admin,
            ProposalRequest {
                id: Some("PROP-P3-ALIGN".into()),
                copilot_kind: CopilotKind::SapDirtyDataRepair,
                company: CompanyCode::new("MX01"),
                plant: Some(PlantId::new("MX-01")),
                title: "Align MX01/US01 IC price".into(),
                summary: "Cross-company IC price".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer, Role::Accountant],
                evidence: json!({}),
                action_payload: ProposalAction::AlignIntercompanyPrice {
                    b1_company: CompanyCode::new("MX01"),
                    b1_po_doc_num: "PO-MX-1".into(),
                    s4_company: CompanyCode::new("US01"),
                    s4_so_vbeln: "SO-US-1".into(),
                    part_id: "MOTOR-48V".into(),
                    b1_item_code: "MX-MOTOR-48V".into(),
                    current_b1_unit_price: dec("90"),
                    b1_currency: Currency::USD,
                    target_unit_price: dec("100"),
                    s4_currency: Currency::USD,
                    align_side: IntercompanyAlignSide::AlignB1ToS4,
                },
            },
        )
        .unwrap();
    let p_cp = q
        .propose(
            &store,
            &admin,
            ProposalRequest {
                id: Some("PROP-P3-CP".into()),
                copilot_kind: CopilotKind::SapDirtyDataRepair,
                company: CompanyCode::new("MX01"),
                plant: Some(PlantId::new("MX-01")),
                title: "Create US01 counterparty SO".into(),
                summary: "Write onto US01".into(),
                severity: ProposalSeverity::Critical,
                required_human_roles: vec![Role::Buyer, Role::Accountant],
                evidence: json!({}),
                action_payload: ProposalAction::CreateCounterpartyOrder {
                    source_system: SapTargetSystem::BusinessOne,
                    source_company: CompanyCode::new("MX01"),
                    source_doc_num: "PO-MX-1".into(),
                    target_system: SapTargetSystem::S4Hana,
                    target_company: CompanyCode::new("US01"),
                    target_plant: Some(PlantId::new("US-01")),
                    counterparty_doc_num: "SO-IC-US-1".into(),
                    partner_code: "C-MX01".into(),
                    currency: Currency::USD,
                    doc_date: d(2026, 6, 1),
                    due_date: Some(d(2026, 6, 15)),
                    lines: vec![CounterpartyOrderLineSpec {
                        line_no: 10,
                        canonical_part_id: PartId::new("MOTOR-48V"),
                        target_item_code: "MOTOR-48V".into(),
                        quantity: dec("5"),
                        unit_price: dec("100"),
                        net_value: dec("500"),
                        unit: "EA".into(),
                        warehouse_or_plant: "US-01".into(),
                    }],
                },
            },
        )
        .unwrap();

    let mx_human = [
        ("X-Bomcad-Role", "planner,buyer,accountant"),
        ("X-Bomcad-Companies", "MX01"),
        ("X-Bomcad-Plants", "MX-01"),
    ];

    // Queue GET must hide all 3 cross-company proposals from MX01/MX-01!
    let (st_q, res_q) = http_json(addr, "GET", "/api/copilots/queue", &mx_human, None).await;
    assert_eq!(st_q, 200, "{res_q}");
    assert_eq!(res_q["data"]["count"], 0, "MX01 must not see cross-company proposals: {res_q}");

    for pid in [&p_rescue.id, &p_align.id, &p_cp.id] {
        let (st_app, res_app) = http_json(
            addr,
            "POST",
            &format!("/api/copilots/proposals/{pid}/approve"),
            &mx_human,
            Some(&json!({ "note": "cross-company bypass attempt" })),
        )
        .await;
        assert_eq!(st_app, 403, "MX01 must get 403 approving {pid}: {res_app}");

        // Even after global admin approves, MX01 MUST STILL get 403 on execute!
        q.approve(&store, pid, &admin, None).unwrap();
        let (st_ex, res_ex) = http_json(
            addr,
            "POST",
            &format!("/api/copilots/proposals/{pid}/execute"),
            &mx_human,
            None,
        )
        .await;
        assert_eq!(st_ex, 403, "MX01 must get 403 executing {pid}: {res_ex}");
    }

    let emitted_sto = store
        .query(&EventFilter {
            event_type: Some("sto.created".into()),
            ..Default::default()
        })
        .unwrap();
    let emitted_cp = store
        .query(&EventFilter {
            event_type: Some("sap.counterparty_order_created".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(emitted_sto.is_empty());
    assert!(emitted_cp.is_empty());

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p3_p0_03_cross_company_rbac_on_atp_shortage_breakdown_overview() {
    use bomcad_ecm::{Eco, EcoId, EcoReason, EcoStatus, Interchangeability as EcmInterchangeability};
    use bomcad_sales::TransferLane;
    use bomcad_sap_bridge::{
        AnomalyCategory, AnomalySeverity, AuditSummary, RescueTransferLeg, RescueTransferPlan,
        ShadowAnomaly, ShadowAuditResult,
    };

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("global-admin");

    // Seed 50 EA of MOTOR-48V in DE01/DE-01 unrestricted stock!
    let policy_de = bomcad_ledger::LedgerPolicy::new(Currency::EUR).with_writer("seed-de");
    bomcad_ledger::LedgerService::post_movement(
        &store,
        &admin,
        &policy_de,
        bomcad_ledger::MovementRequest::goods_receipt_po(
            "DE01",
            "DE-01",
            "FG01",
            "MOTOR-48V",
            Qty::new(dec("50"), Unit::Ea),
            dec("4750.00"),
            d(2026, 6, 1),
            "PO-DE-50",
        ),
    )
    .unwrap();

    // Seed US01 equipment EQ-US-1 tied to WC-US-1
    let mut pm_reg = MaintenanceRegistry::new(PlantId::new("US-01"), "seed-pm");
    let eq_us = Equipment::new(
        "EQ-US-1",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        WorkCenterId::new("WC-US-1"),
        "US Assembly Cell",
        EquipmentCategory::AssemblyStation,
        "SN-US-CELL-1",
        "Bosch",
        d(2025, 1, 1),
        EquipmentCriticality::Critical,
    );
    pm_reg.register_equipment(&store, &admin, eq_us).unwrap();

    let mut snap = make_multi_company_snapshot("RT3-P3-P0-03 Scope Leak Regression");
    snap.companies.push(CompanyProfile {
        code: CompanyCode::new("MX01"),
        legal_name: "ACME MX SA de CV".into(),
        country_iso2: "MX".into(),
        functional_currency: Currency::MXN,
        tax_id: "ACM200101AB1".into(),
        fiscal_year_start_month: 1,
        erp_origin: ErpOrigin::SapBusinessOne,
    });
    snap.plants.push(PlantProfile {
        id: PlantId::new("MX-01"),
        company: CompanyCode::new("MX01"),
        name: "Monterrey Plant".into(),
        city: "Monterrey".into(),
        country_iso2: "MX".into(),
        calendar_id: "MX-STD".into(),
        default_storage_location: StorageLocation::new("WH01"),
    });
    snap.transfer_lanes = vec![TransferLane {
        from_plant: PlantId::new("DE-01"),
        from_company: CompanyCode::new("DE01"),
        to_plant: PlantId::new("US-01"),
        to_company: CompanyCode::new("US01"),
        transit_working_days: 3,
        customs_days: 1,
        transfer_cost_per_unit: dec("15"),
        currency: Currency::USD,
        priority: 1,
    }];
    snap.work_centers = vec![
        WorkCenter::new(
            "WC-US-1",
            PlantId::new("US-01"),
            "US Cell 1",
            WorkCenterKind::Assembly,
            480,
            dec("50"),
            dec("40"),
            BusinessCalendar::standard_mon_fri("US-STD"),
        ),
        WorkCenter::new(
            "WC-DE-1",
            PlantId::new("DE-01"),
            "DE Cell 1",
            WorkCenterKind::Assembly,
            480,
            dec("50"),
            dec("40"),
            BusinessCalendar::standard_mon_fri("DE-STD"),
        ),
    ];
    snap.routings = vec![
        Routing {
            id: RoutingId::new("RTG-US-1"),
            part_id: PartId::new("MOTOR-48V"),
            revision: Revision::new("A"),
            plant: PlantId::new("US-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-US-1"),
                description: "US Assy".into(),
                setup_minutes: dec("15"),
                run_minutes_per_unit: dec("20"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        },
        Routing {
            id: RoutingId::new("RTG-DE-1"),
            part_id: PartId::new("SECRET-DE-PART"),
            revision: Revision::new("A"),
            plant: PlantId::new("DE-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-DE-1"),
                description: "DE Secret Assy".into(),
                setup_minutes: dec("15"),
                run_minutes_per_unit: dec("20"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        },
    ];
    snap.mrp_input = Some(MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("MOTOR-48V"),
                plant: PlantId::new("US-01"),
                lead_days: 10,
                safety_stock: dec("5"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("120"),
            },
            MrpPart {
                part_id: PartId::new("SECRET-DE-PART"),
                plant: PlantId::new("DE-01"),
                lead_days: 10,
                safety_stock: dec("5"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("95"),
            },
        ],
        bom_edges: vec![],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![
            IndependentDemand {
                id: "SO-US-1".into(),
                part_id: PartId::new("MOTOR-48V"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 4),
                qty: dec("50"),
            },
            IndependentDemand {
                id: "SO-DE-SECRET".into(),
                part_id: PartId::new("SECRET-DE-PART"),
                plant: PlantId::new("DE-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 4),
                qty: dec("50"),
            },
        ],
    });
    // DE01 ECO + MX01/DE01 SAP anomaly & rescue plan (none visible to US01!)
    snap.ecos = vec![Eco {
        id: EcoId::new("ECO-DE-SECRET-1"),
        company: CompanyCode::new("DE01"),
        plant: PlantId::new("DE-01"),
        part_id: PartId::new("SECRET-DE-PART"),
        from_rev: Revision::new("A"),
        to_rev: Revision::new("B"),
        title: "DE Secret ECO".into(),
        description: "DE01 only".into(),
        reason: EcoReason::DesignImprovement,
        interchangeability: EcmInterchangeability::DropIn,
        status: EcoStatus::Draft,
        wbs_id: None,
        effective_date: d(2026, 7, 1),
        serial_from: None,
        git_commit: None,
        currency: Currency::EUR,
        before_bom: vec![],
        after_bom: vec![],
        before_unit_cost: dec("95"),
        after_unit_cost: dec("98"),
        before_scene: None,
        after_scene: None,
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: "de-eng".into(),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: None,
        approved_at: None,
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    }];
    let mx_de_rescue = RescueTransferPlan {
        b1_entity: CompanyCode::new("MX01"),
        b1_plant: PlantId::new("MX-01"),
        b1_doc_num: "B1-1".into(),
        customer_code: "C-MX".into(),
        canonical_part_id: PartId::new("MOTOR-48V"),
        b1_item_code: "MX-P1".into(),
        demanded_qty: dec("5"),
        local_available_qty: Decimal::ZERO,
        shortfall_qty: dec("5"),
        rescued_qty: dec("5"),
        remaining_gap_qty: Decimal::ZERO,
        unit: Unit::Ea,
        legs: vec![RescueTransferLeg {
            from_company: CompanyCode::new("DE01"),
            from_plant: PlantId::new("DE-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_company: CompanyCode::new("MX01"),
            to_plant: PlantId::new("MX-01"),
            to_warehouse: StorageLocation::new("WH01"),
            canonical_part_id: PartId::new("MOTOR-48V"),
            b1_item_code: "MX-P1".into(),
            transfer_qty: dec("5"),
            unit: Unit::Ea,
            donor_unrestricted_before: dec("50"),
            donor_safety_stock: dec("5"),
            estimated_lead_days: 4,
        }],
    };
    let sap_anom = ShadowAnomaly {
        code: "ATP-BLIND-B1-STOCKOUT".into(),
        severity: AnomalySeverity::Critical,
        category: AnomalyCategory::BlindRegionalAtpGap,
        entities: vec![CompanyCode::new("MX01"), CompanyCode::new("DE01")],
        record_id: "ORDR:MX01:B1-1:MX-P1".into(),
        description: "MX01/DE01 anomaly".into(),
        remediation: "Transfer".into(),
        rescue_plan: Some(mx_de_rescue.clone()),
    };
    let audit = ShadowAuditResult {
        summary: AuditSummary::from_findings(
            std::slice::from_ref(&sap_anom),
            std::slice::from_ref(&mx_de_rescue),
        ),
        anomalies: vec![sap_anom],
        rescue_plans: vec![mx_de_rescue],
    };
    snap.sap_audit = Some(serde_json::to_value(&audit).unwrap());

    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let us_hdrs = [
        ("X-Bomcad-Role", "planner,sales,engineer,shop_floor"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let mx_hdrs = [
        ("X-Bomcad-Role", "agent"),
        ("X-Bomcad-Companies", "MX01"),
        ("X-Bomcad-Plants", "MX-01"),
    ];

    // (1) US01/US-01 actor calls POST /api/sales/atp for US-01 -> MUST NOT see DE-01 transferable stock!
    let (st_atp, res_atp) = http_json(
        addr,
        "POST",
        "/api/sales/atp",
        &us_hdrs,
        Some(&json!({
            "requesting_company": "US01",
            "requesting_plant": "US-01",
            "part_id": "MOTOR-48V",
            "quantity": "50",
            "requested_date": "2026-06-10"
        })),
    )
    .await;
    assert_eq!(st_atp, 200, "ATP failed: {res_atp}");
    let atp_dump = serde_json::to_string(&res_atp).unwrap();
    assert!(
        !atp_dump.contains("DE-01") && !atp_dump.contains("DE01"),
        "US01 ATP leaked unauthorized DE-01 transfer stock: {atp_dump}"
    );

    // (2) MX01/MX-01 actor calls POST /api/copilots/run/shortage -> ZERO US-01/DE-01 leak & spend == 0!
    let (st_sh, res_sh) = http_json(
        addr,
        "POST",
        "/api/copilots/run/shortage",
        &mx_hdrs,
        Some(&json!({})),
    )
    .await;
    assert_eq!(st_sh, 200, "MX01 shortage copilot failed: {res_sh}");
    let sh_dump = serde_json::to_string(&res_sh).unwrap();
    assert!(
        !sh_dump.contains("MOTOR-48V")
            && !sh_dump.contains("SECRET-DE-PART")
            && !sh_dump.contains("DE-01")
            && !sh_dump.contains("US-01"),
        "MX01 shortage copilot leaked foreign plants/parts/costs: {sh_dump}"
    );
    assert_eq!(res_sh["data"]["report"]["shortages_analyzed"], 0);
    assert!(
        res_sh["data"]["report"]["proposals"]
            .as_array()
            .unwrap()
            .is_empty(),
        "MX01 shortage copilot must enqueue 0 proposals: {res_sh}"
    );
    assert!(
        !sh_dump.contains("baseline_total_spend"),
        "MX01 shortage copilot must not leak foreign baseline_total_spend: {sh_dump}"
    );

    // (3) US01/US-01 actor calls POST /api/maintenance/breakdown on EQ-US-1 -> ZERO DE-01 SECRET-DE-PART!
    let (st_bd, res_bd) = http_json(
        addr,
        "POST",
        "/api/maintenance/breakdown",
        &us_hdrs,
        Some(&json!({
            "equipment_id": "EQ-US-1",
            "reported_date": "2026-06-02",
            "duration_hours": 8,
            "reason": "Motor drive fault"
        })),
    )
    .await;
    assert_eq!(st_bd, 200, "maintenance breakdown failed: {res_bd}");
    assert!(
        res_bd["data"]["ctp_impact"].is_object(),
        "expected real US-01 ctp_impact object: {res_bd}"
    );
    let bd_dump = serde_json::to_string(&res_bd).unwrap();
    assert!(
        !bd_dump.contains("SECRET-DE-PART") && !bd_dump.contains("DE-01"),
        "US01 breakdown ctp_impact leaked unauthorized DE-01 planned orders: {bd_dump}"
    );

    // (4) US01/US-01 actor calls GET /api/overview -> ecos_count=0, sap_anomalies_count=0, sap_rescue_plans_count=0!
    let (st_ov, res_ov) = http_json(addr, "GET", "/api/overview", &us_hdrs, None).await;
    assert_eq!(st_ov, 200, "overview failed: {res_ov}");
    assert_eq!(res_ov["data"]["ecos_count"], 0, "{res_ov}");
    assert_eq!(res_ov["data"]["sap_anomalies_count"], 0, "{res_ov}");
    assert_eq!(res_ov["data"]["sap_rescue_plans_count"], 0, "{res_ov}");

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p3_p0_06_mes_qa_blocks_cross_step_ncr_and_foreign_part_plan() {
    use bomcad_quality::{Characteristic, InspectionPlan, InspectionStage};

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("qa-admin");
    let us_co = CompanyCode::new("US01");
    let us_pl = PlantId::new("US-01");

    let mut mes = MesEngine::new("seed-mes-qa");
    let wc = WorkCenterId::new("WC-QA-1");
    let stn = StationId::new("STN-QA-1");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn, us_co.clone(), us_pl.clone(), wc.clone(), "QA Station 1", true),
    )
    .unwrap();
    let rtg = Routing {
        id: RoutingId::new("RTG-CRIT-1"),
        part_id: PartId::new("PART-CRITICAL"),
        revision: Revision::new("A"),
        plant: us_pl.clone(),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: wc.clone(),
                description: "Step 10".into(),
                setup_minutes: dec("5"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: wc,
                description: "Step 20".into(),
                setup_minutes: dec("5"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
        ],
    };
    let wo = WorkOrder {
        id: WorkOrderId::new("WO-US-1"),
        company: us_co,
        plant: us_pl,
        part_id: PartId::new("PART-CRITICAL"),
        revision: Revision::new("A"),
        planned_qty: Qty::new(dec("2"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: rtg.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("100.00"),
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 15),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    mes.register_work_order(&store, &admin, wo.clone(), Some(rtg.clone()))
        .unwrap();

    let mut snap = make_multi_company_snapshot("RT3-P3-P0-06 MES QA Guards");
    snap.work_orders = vec![wo];
    snap.routings = vec![rtg];
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    // Register a loose InspectionPlan belonging to OTHER-BRACKET!
    {
        let mut qe = state.inner.quality_engine.write().unwrap();
        qe.register_plan(InspectionPlan {
            id: InspectionPlanId::new("QP-MES-LOOSE-OTHER"),
            part_id: PartId::new("OTHER-BRACKET"),
            revision: Revision::new("A"),
            stage: InspectionStage::InProcess,
            title: "Loose Bracket Plan".into(),
            characteristics: vec![Characteristic::bilateral(
                "CH-LOOSE",
                "Loose Dim (mm)",
                dec("500.0"),
                dec("-500.0"),
                dec("500.0"),
                Unit::Mm,
            )],
            required_digital_checks: vec![],
            atex_certificate_ref: None,
        })
        .unwrap();
    }

    let (addr, task) = spawn_server(state).await;
    let qa_hdrs = [
        ("X-Bomcad-Role", "quality"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // (b) Submitting another part's InspectionPlan QP-MES-LOOSE-OTHER MUST return 400!
    let (st_other, res_other) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &qa_hdrs,
        Some(&json!({
            "work_order_id": "WO-US-1",
            "station_id": "STN-QA-1",
            "operation_seq": 10,
            "plan_id": "QP-MES-LOOSE-OTHER",
            "characteristic": "CH-LOOSE",
            "measured_value": "999"
        })),
    )
    .await;
    assert_eq!(
        st_other, 400,
        "POST /api/mes/qa must reject another part's InspectionPlan: {res_other}"
    );

    // (a) Fail QA on WO-US-1 step 10 (parent_serial=None) -> BlockedByNcr!
    let (st_fail, res_fail) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &qa_hdrs,
        Some(&json!({
            "work_order_id": "WO-US-1",
            "station_id": "STN-QA-1",
            "operation_seq": 10,
            "characteristic": "CH-BORE-DIA",
            "measured_value": "99.00"
        })),
    )
    .await;
    assert_eq!(st_fail, 200, "failing QA measurement failed: {res_fail}");
    assert_eq!(res_fail["data"]["verdict"], "fail");

    // Passing QA on step 20 (parent_serial=None) MUST be rejected with 400!
    let (st_s20, res_s20) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &qa_hdrs,
        Some(&json!({
            "work_order_id": "WO-US-1",
            "station_id": "STN-QA-1",
            "operation_seq": 20,
            "characteristic": "CH-BORE-DIA",
            "measured_value": "50.00"
        })),
    )
    .await;
    assert_eq!(
        st_s20, 400,
        "downstream step 20 QA must be blocked by active step 10 NCR: {res_s20}"
    );

    // Passing QA on step 10 with parent_serial="SN-1" MUST ALSO be rejected with 400!
    let (st_sn, res_sn) = http_json(
        addr,
        "POST",
        "/api/mes/qa",
        &qa_hdrs,
        Some(&json!({
            "work_order_id": "WO-US-1",
            "station_id": "STN-QA-1",
            "operation_seq": 10,
            "parent_serial": "SN-1",
            "characteristic": "CH-BORE-DIA",
            "measured_value": "50.00"
        })),
    )
    .await;
    assert_eq!(
        st_sn, 400,
        "serialized step 10 QA must be blocked by WO-level NCR: {res_sn}"
    );

    task.abort();
}

#[tokio::test]
async fn regression_rt4_p3_p0_02_http_invoice_match_blocks_vendor_override_and_blank_tax_id() {
    use bomcad_procure::{GoodsReceipt, GoodsReceiptLine, Vendor};
    use bomcad_wire::{Edi810, X12EnvelopeConfig};

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let now = Utc::now();
    let po = PurchaseOrder {
        id: "PO-BOSCH-100".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("V-LEGIT-BOSCH"),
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
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        receipts: vec![GoodsReceipt {
            gr_id: "GR-BOSCH-1".into(),
            po_id: "PO-BOSCH-100".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            vendor_id: VendorId::new("V-LEGIT-BOSCH"),
            receipt_date: d(2026, 6, 2),
            currency: Currency::USD,
            delivery_note: None,
            journal_entry_id: "JE-GR-BOSCH".into(),
            received_by: "warehouse".into(),
            lines: vec![GoodsReceiptLine {
                po_line_no: 1,
                part_id: PartId::new("VT-MTR-IEC132"),
                quantity_received: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                extended_value: bomcad_erp_core::Money::new(dec("400.00"), Currency::USD),
                lot_id: None,
                wbs_id: None,
                storage_location: Some("RAW1".into()),
            }],
        }],
        cancel_reason: None,
    };

    let mut snap = make_multi_company_snapshot("RT4-P3-P0-02 Invoice Vendor Spoof Test");
    snap.vendors = vec![Vendor {
        id: VendorId::new("V-LEGIT-BOSCH"),
        name: "Legit Nordwerk GmbH".into(),
        country: "DE".into(),
        tax_id: Some("DE111111111".into()),
        default_currency: Currency::USD,
        payment_terms: "Net 30".into(),
        preferred_rank: 1,
        active: true,
        email: None,
        notes: None,
    }];
    snap.purchase_orders = vec![po];
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let make_edi = |inv_id: &str, seller_tax_id: &str| {
        let inv = TaxInvoice {
            invoice_id: inv_id.into(),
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
                legal_name: "Fraud Co".into(),
                tax_id: seller_tax_id.into(),
                country_iso2: "DE".into(),
                postal_code: "80331".into(),
                state: "BY".into(),
                city: "Munich".into(),
                street: "1 Fraud Way".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            buyer: PartyTaxInfo {
                legal_name: "ACME US Inc.".into(),
                tax_id: "12-3456789".into(),
                country_iso2: "US".into(),
                postal_code: "78701".into(),
                state: "TX".into(),
                city: "Austin".into(),
                street: "100 Main St".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            payment_terms: "Net 30".into(),
            payment_method: "ACH".into(),
            payment_form: "ACH".into(),
            buyer_reference: Some("PO-BOSCH-100".into()),
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("VT-MTR-IEC132"),
                description: "IEC132 Gearmotor".into(),
                quantity: dec("4"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: dec("400.00"),
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            }],
            subtotal: dec("400.00"),
            tax_total: Decimal::ZERO,
            withholding_total: Decimal::ZERO,
            grand_total: dec("400.00"),
            reference_po: Some("PO-BOSCH-100".into()),
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        Edi810::from_tax_invoice(&inv, None)
            .serialize(&X12EnvelopeConfig::default())
            .unwrap()
    };

    let fraud_edi = make_edi("INV-FRAUD-HTTP-1", "DE999999999");

    // (a) Role::Agent passing vendor_id override MUST be rejected with HTTP 403 (both singular and plural role header)!
    for hdr_name in ["X-Bomcad-Role", "X-Bomcad-Roles"] {
        let (st_agent, res_agent) = http_json(
            addr,
            "POST",
            "/api/copilots/run/invoice-match",
            &[(hdr_name, "agent")],
            Some(&json!({
                "format": "x12_810",
                "payload": fraud_edi,
                "po_id_hint": "PO-BOSCH-100",
                "vendor_id": "V-LEGIT-BOSCH"
            })),
        )
        .await;
        assert_eq!(
            st_agent, 403,
            "Role::Agent ({hdr_name}) must not supply vendor_id override: {res_agent}"
        );
    }

    // (b) Even Accountant (with PostInvoice) passing vendor_id override CANNOT bypass unrecognized DE999999999!
    let (st_acct, res_acct) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &[("X-Bomcad-Role", "accountant")],
        Some(&json!({
            "format": "x12_810",
            "payload": fraud_edi,
            "po_id_hint": "PO-BOSCH-100",
            "vendor_id": "V-LEGIT-BOSCH"
        })),
    )
    .await;
    assert_eq!(st_acct, 200, "{res_acct}");
    assert_eq!(
        res_acct["data"]["report"]["approved_for_posting_proposal"],
        false,
        "unrecognized seller_tax_id DE999999999 must block even with Accountant vendor_id override: {res_acct}"
    );

    // (c) Blank seller tax ID on X12 810 MUST NOT impersonate V-LEGIT-BOSCH (which has DE111111111 on file)!
    let blank_edi = make_edi("INV-BLANK-HTTP-1", "");
    let (st_blank, res_blank) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &[("X-Bomcad-Role", "agent")],
        Some(&json!({
            "format": "x12_810",
            "payload": blank_edi,
            "po_id_hint": "PO-BOSCH-100"
        })),
    )
    .await;
    assert_eq!(st_blank, 200, "{res_blank}");
    assert_eq!(
        res_blank["data"]["report"]["approved_for_posting_proposal"],
        false,
        "blank tax ID must block as UNVERIFIED:MISSING_TAX_ID: {res_blank}"
    );
    assert_eq!(
        res_blank["data"]["report"]["proposal"]["action_payload"]["vendor_id"],
        "UNVERIFIED:MISSING_TAX_ID"
    );

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p3_p1_04_mes_genealogy_no_orphan_event_on_400_and_blocks_foreign_station() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("mes-admin");

    let mut mes = MesEngine::new("seed-gen");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            StationId::new("STN-US-1"),
            CompanyCode::new("US01"),
            PlantId::new("US-01"),
            WorkCenterId::new("WC-US-1"),
            "US Station",
            true,
        ),
    )
    .unwrap();
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            StationId::new("STN-DE-1"),
            CompanyCode::new("DE01"),
            PlantId::new("DE-01"),
            WorkCenterId::new("WC-DE-1"),
            "DE Station",
            true,
        ),
    )
    .unwrap();

    let make_wo = |id: &str| WorkOrder {
        id: WorkOrderId::new(id),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("VT-MCR-600"),
        revision: Revision::new("A"),
        planned_qty: Qty::new(dec("2"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: RoutingId::new("RTG-1"),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("100.00"),
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 15),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    let wo_reg = make_wo("WO-US-1");
    let wo_unreg = make_wo("WO-US-UNREG");
    mes.register_work_order(&store, &admin, wo_reg.clone(), None)
        .unwrap();

    let mut snap = make_multi_company_snapshot("RT3-P3-P1-04 Genealogy Validation");
    snap.work_orders = vec![wo_reg, wo_unreg];
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let us_hdrs = [
        ("X-Bomcad-Role", "shop_floor"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1. Invalid child_lot_or_serial on unregistered snapshot WO -> HTTP 400 AND latest_seq unchanged!
    let seq_before = store.latest_seq().unwrap();
    let (st_bad, res_bad) = http_json(
        addr,
        "POST",
        "/api/mes/genealogy",
        &us_hdrs,
        Some(&json!({
            "work_order_id": "WO-US-UNREG",
            "parent_serial": "SN-PARENT-1",
            "component_part": "VT-MTR-IEC132",
            "child_lot_or_serial": 12345,
            "solid_name": "motor_solid"
        })),
    )
    .await;
    assert_eq!(st_bad, 400, "invalid child_lot_or_serial must return 400: {res_bad}");
    assert_eq!(
        store.latest_seq().unwrap(),
        seq_before,
        "invalid POST /api/mes/genealogy must NOT persist orphaned mes.work_order_registered event"
    );

    // 2. US01/US-01 actor passing foreign station_id "STN-DE-1" -> HTTP 403 Forbidden!
    let (st_forbid, res_forbid) = http_json(
        addr,
        "POST",
        "/api/mes/genealogy",
        &us_hdrs,
        Some(&json!({
            "work_order_id": "WO-US-1",
            "parent_serial": "SN-PARENT-1",
            "component_part": "VT-MTR-IEC132",
            "child_lot_or_serial": "LOT-001",
            "solid_name": "motor_solid",
            "station_id": "STN-DE-1"
        })),
    )
    .await;
    assert_eq!(
        st_forbid, 403,
        "US01 actor must get 403 when binding genealogy with foreign DE01 station_id: {res_forbid}"
    );

    // 3. Even global Admin cannot bind a US01 WO to a DE01 station (cross-company mismatch -> 400)!
    let (st_mismatch, res_mismatch) = http_json(
        addr,
        "POST",
        "/api/mes/genealogy",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "work_order_id": "WO-US-1",
            "parent_serial": "SN-PARENT-1",
            "component_part": "VT-MTR-IEC132",
            "child_lot_or_serial": "LOT-001",
            "solid_name": "motor_solid",
            "station_id": "STN-DE-1"
        })),
    )
    .await;
    assert_eq!(
        st_mismatch, 400,
        "cross-company station_id mismatch must return 400 even for admin: {res_mismatch}"
    );

    task.abort();
}

#[tokio::test]
async fn regression_rt4_p3_p1_05_field_pick_spare_fx_commit_and_restart_replay() {
    use bomcad_erp_core::{CustomerId, FxRate, Money, SerialNo};
    use bomcad_field::{
        AsBuiltComponent, AssetStatus, InstalledAsset, Interchangeability, SiteLocation,
        SpareCatalog, SpareCatalogPrice, SupersessionMap, SupersessionRule,
    };

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let asset = InstalledAsset {
        asset_id: "ASSET-001".into(),
        serial_no: SerialNo::new("SN-001"),
        part_id: PartId::new("VT-MCR-600"),
        revision: Revision::new("A"),
        description: "Cable Reel 600".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        customer_id: CustomerId::new("CUST-US-1"),
        sales_order_id: Some("SO-1".into()),
        wbs_id: None,
        site_location: SiteLocation {
            site_name: "Austin Yard".into(),
            street: "100 Main St".into(),
            city: "Austin".into(),
            state: "TX".into(),
            country_iso2: "US".into(),
            postal_code: "78701".into(),
            coordinates: None,
            operating_environment: Some("Outdoor".into()),
        },
        ship_date: d(2025, 1, 15),
        warranty_end: d(2027, 1, 15),
        status: AssetStatus::InService,
        git_commit: "abc1234".into(),
        assembly_3d_path: "cad/reel.mesh".into(),
        as_built_bom: vec![AsBuiltComponent::new(
            "reel/seal_v1",
            vec!["seal_housing_solid".into()],
            "SEAL-OLD-V1",
            "A",
            "Legacy Rotary Seal",
            Qty::new(Decimal::ONE, Unit::Ea),
        )],
        certificates: vec![],
        service_history: vec![],
    };

    let mut supersessions = SupersessionMap::new();
    supersessions
        .add_rule(SupersessionRule::new(
            "SEAL-OLD-V1",
            "SEAL-NEW-V2",
            d(2025, 6, 1),
            Interchangeability::AdapterKitRequired(PartId::new("KIT-ADAPT-EU")),
            "ECO-SEAL-02",
            "Requires European flange adapter kit",
        ))
        .unwrap();

    let mut spare_catalog = SpareCatalog::new();
    spare_catalog.insert(SpareCatalogPrice::new(
        "SEAL-NEW-V2",
        "Upgraded Rotary Seal V2",
        Unit::Ea,
        Money::new(dec("200.00"), Currency::USD),
        3,
    ));
    spare_catalog.insert(SpareCatalogPrice::new(
        "KIT-ADAPT-EU",
        "EU Flange Adapter Kit",
        Unit::Ea,
        Money::new(dec("100.00"), Currency::EUR),
        5,
    ));

    let mut snap = make_multi_company_snapshot("RT4-P3-P1-05 Field FX & Restart");
    snap.field_assets = vec![asset];
    snap.supersessions = supersessions;
    snap.spare_catalog = Some(spare_catalog);
    snap.fx_table = bomcad_server::FxRateList(vec![FxRate {
        from: Currency::EUR,
        to: Currency::USD,
        rate: dec("1.10"),
        as_of: d(2026, 4, 1),
        source: "ECB".into(),
    }]);
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state1 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr1, task1) = spawn_server(state1).await;
    let hdrs = [("X-Bomcad-Role", "admin")];

    // (a) Preview with cross-currency EUR adapter kit on USD spare part -> 200 OK ($200 + €100*1.10 = $310)
    let (st_prev, res_prev) = http_json(
        addr1,
        "POST",
        "/api/field/pick-spare",
        &hdrs,
        Some(&json!({
            "serial_no": "SN-001",
            "picked_solid": "seal_housing_solid",
            "as_of": "2026-04-15",
            "preview_only": true
        })),
    )
    .await;
    assert_eq!(st_prev, 200, "preview failed: {res_prev}");
    assert_eq!(res_prev["data"]["quote"]["subtotal"]["amount"], "310.00");

    // Commit (preview_only: false) MUST ALSO succeed with identical FX-converted total ($310.00)!
    let (st_commit1, res_commit1) = http_json(
        addr1,
        "POST",
        "/api/field/pick-spare",
        &hdrs,
        Some(&json!({
            "serial_no": "SN-001",
            "picked_solid": "seal_housing_solid",
            "as_of": "2026-04-15",
            "preview_only": false
        })),
    )
    .await;
    assert_eq!(st_commit1, 200, "commit with EUR adapter kit failed: {res_commit1}");
    assert_eq!(res_commit1["data"]["quote"]["subtotal"]["amount"], "310.00");
    let first_quote_id = res_commit1["data"]["quote"]["quote_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(first_quote_id, "SQ-SN-001-20260415-1");

    task1.abort();

    // (b) Restart server by reopening AppState::open on the same workspace -> MUST replay field.*!
    let state2 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr2, task2) = spawn_server(state2).await;

    let (st_assets, res_assets) = http_json(addr2, "GET", "/api/field/assets", &hdrs, None).await;
    assert_eq!(st_assets, 200, "{res_assets}");
    let history = res_assets["data"]["assets"][0]["asset"]["service_history"]
        .as_array()
        .unwrap();
    assert_eq!(
        history.len(),
        1,
        "restarted server must replay persisted field.spare_resolved into service_history: {res_assets}"
    );
    assert_eq!(history[0]["quote_id"], "SQ-SN-001-20260415-1");

    // Second pick-spare after restart MUST advance sequence to -2 (no quote_id collision)!
    let (st_commit2, res_commit2) = http_json(
        addr2,
        "POST",
        "/api/field/pick-spare",
        &hdrs,
        Some(&json!({
            "serial_no": "SN-001",
            "picked_solid": "seal_housing_solid",
            "as_of": "2026-04-15",
            "preview_only": false
        })),
    )
    .await;
    assert_eq!(st_commit2, 200, "second commit after restart failed: {res_commit2}");
    assert_eq!(
        res_commit2["data"]["quote"]["quote_id"],
        "SQ-SN-001-20260415-2"
    );

    task2.abort();
}

#[tokio::test]
async fn regression_rt4_p3_odata_post_sales_order_persists_across_restart() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let snap = make_multi_company_snapshot("RT4 OData Persistence Regression");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state1 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr1, task1) = spawn_server(state1).await;
    let sales_hdrs = [
        ("X-Bomcad-Role", "sales"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    let (st_post, res_post) = http_json(
        addr1,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &sales_hdrs,
        Some(&json!({
            "SalesOrder": "SO-ODATA-PERSIST-1",
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-AUSTIN-1",
            "TransactionCurrency": "USD",
            "Plant": "US-01",
            "to_Item": [{
                "Material": "VT-MCR-600",
                "RequestedQuantity": "3",
                "UnitPrice": "1000.00"
            }]
        })),
    )
    .await;
    assert_eq!(st_post, 201, "OData POST A_SalesOrder failed: {res_post}");
    assert_eq!(res_post["SalesOrder"], "SO-ODATA-PERSIST-1");
    assert_eq!(res_post["TotalNetAmount"], "3000.00");

    task1.abort();

    // Reopen workspace from server.sqlite -> persisted OData sales order MUST still be queryable!
    let state2 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr2, task2) = spawn_server(state2).await;

    let (st_get, res_get) = http_json(
        addr2,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder(%27SO-ODATA-PERSIST-1%27)?$expand=to_Item",
        &sales_hdrs,
        None,
    )
    .await;
    assert_eq!(
        st_get, 200,
        "OData sales order must persist across server restarts: {res_get}"
    );
    assert_eq!(res_get["SalesOrder"], "SO-ODATA-PERSIST-1");
    assert_eq!(res_get["TotalNetAmount"], "3000.00");
    assert_eq!(res_get["to_Item"][0]["Material"], "VT-MCR-600");

    task2.abort();
}

#[tokio::test]
async fn regression_rt4_p3_shortage_copilot_zero_synthetic_demo_demand_on_calm_workspace() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("CALM-ASSY-1"), dec("100"));
    let mut snap = make_multi_company_snapshot("Calm Workspace Shortage Test");
    snap.mrp_input = Some(MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![MrpPart {
            part_id: PartId::new("CALM-ASSY-1"),
            plant: PlantId::new("US-01"),
            lead_days: 5,
            safety_stock: dec("2"),
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Make,
            unit_cost: dec("500"),
        }],
        bom_edges: vec![],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![],
    });
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let (st, res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/shortage",
        &[("X-Bomcad-Role", "agent")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st, 200, "{res}");
    assert_eq!(res["data"]["report"]["shortages_analyzed"], 0);
    assert!(
        res["data"]["report"]["proposals"]
            .as_array()
            .unwrap()
            .is_empty(),
        "calm workspace with zero shortages must not synthesize demo COPILOT-URGENT proposals: {res}"
    );

    task.abort();
}

// ============================================================================
// Wave 8 Pass 4 Regressions:
// - RT3-P4-P0-01: POST /api/events fail-closed namespace RBAC, protected events & plant guard
// - RT4-P0-02 & RT4-P1-05: OData A_Product multi-plant projection/filter oracle, item scoping, $select
// - RT2-P4-P1-11: MX SAT Acuse root xmlns, fractional Fecha, structural default-ns <Signature>
// - RT2-P4-P1-12: POST /api/compliance/validate inline FR format="fec" routing
// - RT3-P4-P1-02 & RT4-P1-05: /api/copilots/run/invoice-match plant-only & cross-company mismatch
// - RT3-P4-P1-03: Pre-RBAC existence oracles on PM/Field & Role::Agent field persistence block
// - RT4-P1-01: Shortage Copilot catches 3rd-solid interference in multi-solid workspace .mesh
// ============================================================================

#[tokio::test]
async fn regression_rt3_p4_p0_01_post_events_blocks_smuggling_protected_events_and_omitted_plant() {
    use bomcad_copilots::CopilotOperationsProjection;

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let snap = make_multi_company_snapshot("RT3-P4-P0-01 Event Hardening");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    let wh_hdrs = [
        ("X-Bomcad-Actor", "wh-op-1"),
        ("X-Bomcad-Role", "warehouse_operator"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let buyer_hdrs = [
        ("X-Bomcad-Actor", "buyer-1"),
        ("X-Bomcad-Role", "buyer"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let planner_hdrs = [
        ("X-Bomcad-Actor", "planner-us1"),
        ("X-Bomcad-Role", "planner"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let admin_hdrs = [("X-Bomcad-Actor", "admin-1"), ("X-Bomcad-Role", "admin")];

    // 1. Warehouse operator attempting to smuggle copilot/SAP events under `aggregate_type: "stock"` -> 403!
    for (agg_id, ev_type) in [
        ("SMUGGLED-BOM-SWAP", "bom.substitute_swapped"),
        ("SMUGGLED-SAP-REPAIR", "sap.bom_cycle_broken"),
        ("SMUGGLED-STO", "sto.created"),
        ("SMUGGLED-AP-BLK", "ap.invoice_blocked"),
        ("SMUGGLED-UNKNOWN", "unlisted_prefix.evil_op"),
        ("SMUGGLED-BARE", "no_dot_event"),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &wh_hdrs,
            Some(&json!({
                "company": "US01",
                "plant": "US-01",
                "aggregate_type": "stock",
                "aggregate_id": agg_id,
                "event_type": ev_type,
                "payload": { "forged": true }
            })),
        )
        .await;
        assert_eq!(
            st, 403,
            "warehouse_operator smuggling {ev_type} under stock must return 403: {body}"
        );
    }

    // Even Admin cannot inject raw copilot-executed or protected domain events via /api/events -> 403!
    for (agg_type, ev_type) in [
        ("bom", "bom.substitute_swapped"),
        ("sto", "sto.created"),
        ("ap", "ap.invoice_blocked"),
        ("sap", "sap.bom_cycle_broken"),
        ("po", "po.invoice_matched"),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &admin_hdrs,
            Some(&json!({
                "company": "US01",
                "plant": "US-01",
                "aggregate_type": agg_type,
                "aggregate_id": format!("FORGE-{agg_type}"),
                "event_type": ev_type,
                "payload": {}
            })),
        )
        .await;
        assert_eq!(
            st, 403,
            "raw injection of protected event {ev_type} must be blocked with 403 even for admin: {body}"
        );
    }

    // Smuggling protected `wo.released` under `master` is blocked with 403 (RT3-P9-P0-01).
    let (st_wo_smuggle, body_wo_smuggle) = http_json(
        addr,
        "POST",
        "/api/events",
        &admin_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "master",
            "aggregate_id": "MISMATCH-1",
            "event_type": "wo.released",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(
        st_wo_smuggle, 403,
        "smuggling protected wo.released under master must return 403: {body_wo_smuggle}"
    );

    // Even Admin cannot submit mismatched (aggregate_type, event_type) namespaces -> 400!
    let (st_mismatch, body_mismatch) = http_json(
        addr,
        "POST",
        "/api/events",
        &admin_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "master",
            "aggregate_id": "MISMATCH-2",
            "event_type": "telemetry.ping",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(
        st_mismatch, 400,
        "mismatched (aggregate_type, event_type) must return 400: {body_mismatch}"
    );

    // 2. Buyer (ApprovePo only, no PostInvoice) posting `po.invoice_matched` -> 403!
    let (st_buyer, body_buyer) = http_json(
        addr,
        "POST",
        "/api/events",
        &buyer_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "po",
            "aggregate_id": "PO-FORGED-MATCH",
            "event_type": "po.invoice_matched",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(
        st_buyer, 403,
        "buyer injecting po.invoice_matched without 3-way match must return 403: {body_buyer}"
    );

    // 3. Plant-scoped actors omitting `plant: null` on plant-scoped aggregates MUST return 403!
    let (st_wo_null, body_wo_null) = http_json(
        addr,
        "POST",
        "/api/events",
        &planner_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": null,
            "aggregate_type": "wo",
            "aggregate_id": "WO-US02-TARGET",
            "event_type": "wo.released",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(
        st_wo_null, 403,
        "plant-scoped planner omitting plant on wo event must return 403: {body_wo_null}"
    );

    let scoped_admin_hdrs = [
        ("X-Bomcad-Actor", "admin-us1"),
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    for (agg, ev) in [
        ("po", "po.approved"),
        ("eco", "eco.approved"),
        ("routing", "routing.updated"),
        ("wms", "wms.bin_checked"),
        ("mes", "mes.op_note"),
        ("pm", "pm.checked"),
        ("qm", "qm.lot_checked"),
        ("field", "field.note"),
        ("sales_order", "sales_order.confirmed"),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &scoped_admin_hdrs,
            Some(&json!({
                "company": "US01",
                "plant": null,
                "aggregate_type": agg,
                "aggregate_id": format!("ID-{agg}"),
                "event_type": ev,
                "payload": {}
            })),
        )
        .await;
        assert_eq!(
            st, 403,
            "plant-scoped actor omitting plant on '{agg}' event must return 403: {body}"
        );
    }

    // Raw wo.* injection via POST /api/events is blocked even with matching plant (RT3-P9-P0-01).
    let (st_wo_blocked, body_wo_blocked) = http_json(
        addr,
        "POST",
        "/api/events",
        &planner_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "wo",
            "aggregate_id": "WO-US01-LEGIT",
            "event_type": "wo.released",
            "payload": { "qty": 5 }
        })),
    )
    .await;
    assert_eq!(
        st_wo_blocked, 403,
        "raw wo.released via POST /api/events must return 403: {body_wo_blocked}"
    );

    // Legitimate in-scope matching benign telemetry event WITH authorized plant succeeds -> 200 OK!
    let (st_ok, body_ok) = http_json(
        addr,
        "POST",
        "/api/events",
        &scoped_admin_hdrs,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "master",
            "aggregate_id": "part:VT-US01-LEGIT",
            "event_type": "master.part_created",
            "payload": { "part_id": "VT-US01-LEGIT" }
        })),
    )
    .await;
    assert_eq!(st_ok, 200, "authorized matching plant-scoped master telemetry event must succeed: {body_ok}");

    // CopilotOperationsProjection must contain ZERO smuggled swaps/STOs/blocks/SAP repairs!
    let proj = CopilotOperationsProjection::replay(&*state.store()).unwrap();
    assert!(proj.substitute_swaps.is_empty());
    assert!(proj.stock_transfers.is_empty());
    assert!(proj.blocked_invoices.is_empty());
    assert!(proj.sap_repairs.is_empty());

    task.abort();
}

#[tokio::test]
async fn regression_rt4_p0_02_and_rt4_p1_05_odata_product_reprojection_item_scoping_and_select_validation()
{
    use bomcad_wire::{
        ProductEntity, ProductPlantEntity, PurchaseOrderEntity, PurchaseOrderItemEntity,
        SalesOrderEntity, SalesOrderItemEntity,
    };

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let snap = make_multi_company_snapshot("RT4-P0-02 OData RBAC Isolation");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();

    // Seed multi-plant A_Product('PHANTOM-TEST') with DE-01 primary first and US-01 secondary.
    state.inner.odata_dataset.add_product(ProductEntity {
        product: "PHANTOM-TEST".into(),
        product_type: "HALB".into(),
        base_unit: "EA".into(),
        product_description: "Dual-Plant Subassembly".into(),
        gross_weight: dec("12.5"),
        weight_unit: "KG".into(),
        plant: "DE-01".into(),
        mrp_type: "ND-SECRET-DE".into(),
        planned_delivery_days: 88,
        safety_stock_qty: dec("777"),
        is_phantom: true,
        to_plant: vec![
            ProductPlantEntity {
                product: "PHANTOM-TEST".into(),
                plant: "DE-01".into(),
                mrp_type: "ND-SECRET-DE".into(),
                planned_delivery_days: 88,
                safety_stock_qty: dec("777"),
                procurement_type: "E".into(),
                special_procurement_type: "50".into(),
                is_phantom: true,
            },
            ProductPlantEntity {
                product: "PHANTOM-TEST".into(),
                plant: "US-01".into(),
                mrp_type: "PD".into(),
                planned_delivery_days: 3,
                safety_stock_qty: dec("5"),
                procurement_type: "F".into(),
                special_procurement_type: "".into(),
                is_phantom: false,
            },
        ],
    });
    state.inner.odata_dataset.add_product(ProductEntity {
        product: "US-CONTROL-50".into(),
        product_type: "ROH".into(),
        base_unit: "EA".into(),
        product_description: "US Control Part".into(),
        gross_weight: dec("2.0"),
        weight_unit: "KG".into(),
        plant: "US-01".into(),
        mrp_type: "PD".into(),
        planned_delivery_days: 7,
        safety_stock_qty: dec("50"),
        is_phantom: false,
        to_plant: vec![ProductPlantEntity {
            product: "US-CONTROL-50".into(),
            plant: "US-01".into(),
            mrp_type: "PD".into(),
            planned_delivery_days: 7,
            safety_stock_qty: dec("50"),
            procurement_type: "F".into(),
            special_procurement_type: "".into(),
            is_phantom: false,
        }],
    });

    // Seed US01 SalesOrder 'SO-CROSS-01' containing US-01, DE-01, and unknown-plant items.
    state.inner.odata_dataset.add_sales_order(SalesOrderEntity {
        sales_order: "SO-CROSS-01".into(),
        sales_order_type: "OR".into(),
        sales_organization: "US01".into(),
        sold_to_party: "CUST-US-1".into(),
        purchase_order_by_customer: "PO-CUST-1".into(),
        transaction_currency: "USD".into(),
        total_net_amount: dec("1500.00"),
        sales_order_date: Some(d(2026, 6, 1)),
        requested_delivery_date: Some(d(2026, 6, 20)),
        overall_status: "A".into(),
        plant: "US-01".into(),
        to_item: vec![
            SalesOrderItemEntity {
                sales_order: "SO-CROSS-01".into(),
                sales_order_item: "10".into(),
                material: "VISIBLE-US-PART".into(),
                item_text: "US part".into(),
                requested_quantity: dec("1"),
                requested_quantity_unit: "EA".into(),
                net_amount: dec("500.00"),
                production_plant: "US-01".into(),
            },
            SalesOrderItemEntity {
                sales_order: "SO-CROSS-01".into(),
                sales_order_item: "20".into(),
                material: "SECRET-DE-PART".into(),
                item_text: "DE part".into(),
                requested_quantity: dec("1"),
                requested_quantity_unit: "EA".into(),
                net_amount: dec("500.00"),
                production_plant: "DE-01".into(),
            },
            SalesOrderItemEntity {
                sales_order: "SO-CROSS-01".into(),
                sales_order_item: "30".into(),
                material: "UNKNOWN-PLANT-PART".into(),
                item_text: "Unknown plant part".into(),
                requested_quantity: dec("1"),
                requested_quantity_unit: "EA".into(),
                net_amount: dec("500.00"),
                production_plant: "ZZ-99".into(),
            },
        ],
    });

    // Seed US01 PurchaseOrder 'PO-CROSS-01' containing US-01, DE-01, and unknown-plant items.
    state
        .inner
        .odata_dataset
        .add_purchase_order(PurchaseOrderEntity {
            purchase_order: "PO-CROSS-01".into(),
            company_code: "US01".into(),
            purchase_order_type: "NB".into(),
            supplier: "VEND-US-1".into(),
            document_currency: "USD".into(),
            purchase_order_date: Some(d(2026, 6, 1)),
            total_net_amount: dec("900.00"),
            plant: "US-01".into(),
            status: "05".into(),
            to_purchase_order_item: vec![
                PurchaseOrderItemEntity {
                    purchase_order: "PO-CROSS-01".into(),
                    purchase_order_item: "10".into(),
                    material: "VISIBLE-US-PO-PART".into(),
                    item_text: "US PO part".into(),
                    order_quantity: dec("3"),
                    quantity_unit: "EA".into(),
                    net_price_amount: dec("100.00"),
                    plant: "US-01".into(),
                    account_assignment_category: "".into(),
                    wbs_element: "".into(),
                },
                PurchaseOrderItemEntity {
                    purchase_order: "PO-CROSS-01".into(),
                    purchase_order_item: "20".into(),
                    material: "SECRET-DE-PO-PART".into(),
                    item_text: "DE PO part".into(),
                    order_quantity: dec("3"),
                    quantity_unit: "EA".into(),
                    net_price_amount: dec("100.00"),
                    plant: "DE-01".into(),
                    account_assignment_category: "".into(),
                    wbs_element: "".into(),
                },
                PurchaseOrderItemEntity {
                    purchase_order: "PO-CROSS-01".into(),
                    purchase_order_item: "30".into(),
                    material: "UNKNOWN-PLANT-PO-PART".into(),
                    item_text: "Unknown PO part".into(),
                    order_quantity: dec("3"),
                    quantity_unit: "EA".into(),
                    net_price_amount: dec("100.00"),
                    plant: "ZZ-99".into(),
                    account_assignment_category: "".into(),
                    wbs_element: "".into(),
                },
            ],
        });

    let (addr, task) = spawn_server(state).await;

    let us_plant_planner = [
        ("X-Bomcad-Role", "planner"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us_company_planner = [("X-Bomcad-Role", "planner"), ("X-Bomcad-Companies", "US01")];

    // 1a. Single-entity GET A_Product('PHANTOM-TEST') re-projects ALL 5 plant-scoped fields from US-01!
    let (st_one, body_one) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product('PHANTOM-TEST')",
        &us_plant_planner,
        None,
    )
    .await;
    assert_eq!(st_one, 200, "{body_one}");
    assert_eq!(body_one["Plant"], "US-01");
    assert_eq!(body_one["MRPType"], "PD", "DE-01 MRPType leaked: {body_one}");
    assert_eq!(body_one["PlannedDeliveryDurationInDays"], 3);
    assert_eq!(body_one["SafetyStockQuantity"], "5");
    assert_eq!(body_one["IsPhantom"], false);
    assert!(body_one.get("to_Plant").is_none());

    // 1b. Cross-plant $filter oracle MUST return 0 rows!
    let (st_oracle, body_oracle) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Plant%20eq%20'DE-01'%20and%20SafetyStockQuantity%20eq%20777&$count=true",
        &us_plant_planner,
        None,
    )
    .await;
    assert_eq!(st_oracle, 200, "{body_oracle}");
    assert_eq!(body_oracle["@odata.count"], 0, "cross-plant filter oracle leaked DE-01: {body_oracle}");
    assert!(body_oracle["value"].as_array().unwrap().is_empty());

    // 1c. Authorized US-01 $filter MUST match PHANTOM-TEST (and US-CONTROL-50) with US-01 fields!
    let (st_us_flt, body_us_flt) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Plant%20eq%20'US-01'%20and%20Product%20eq%20'PHANTOM-TEST'&$count=true",
        &us_plant_planner,
        None,
    )
    .await;
    assert_eq!(st_us_flt, 200, "{body_us_flt}");
    assert_eq!(body_us_flt["@odata.count"], 1, "{body_us_flt}");
    assert_eq!(body_us_flt["value"][0]["MRPType"], "PD");
    assert_eq!(body_us_flt["value"][0]["SafetyStockQuantity"], "5");
    assert_eq!(body_us_flt["value"][0]["IsPhantom"], false);

    // 1d. $orderby=SafetyStockQuantity asc MUST sort using US-01's 5 (before US-CONTROL-50's 50), not DE-01's 777!
    let (st_ord, body_ord) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Product%20eq%20'PHANTOM-TEST'%20or%20Product%20eq%20'US-CONTROL-50'&$orderby=SafetyStockQuantity%20asc",
        &us_plant_planner,
        None,
    )
    .await;
    assert_eq!(st_ord, 200, "{body_ord}");
    let ord_vals = body_ord["value"].as_array().unwrap();
    assert_eq!(ord_vals.len(), 2, "{body_ord}");
    assert_eq!(
        ord_vals[0]["Product"], "PHANTOM-TEST",
        "PHANTOM-TEST (US-01 safety stock 5) must sort before US-CONTROL-50 (50): {body_ord}"
    );

    // 2. US01 company-scoped planner (no X-Bomcad-Plants) MUST NOT see DE-01 or unknown-plant items!
    let (st_so, body_so) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder('SO-CROSS-01')?$expand=to_Item",
        &us_company_planner,
        None,
    )
    .await;
    assert_eq!(st_so, 200, "{body_so}");
    let so_items = body_so["to_Item"].as_array().unwrap();
    assert_eq!(so_items.len(), 1, "DE-01 and unknown-plant items must be stripped: {body_so}");
    assert_eq!(so_items[0]["Material"], "VISIBLE-US-PART");

    let (st_po, body_po) = http_json(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder('PO-CROSS-01')?$expand=to_PurchaseOrderItem",
        &us_company_planner,
        None,
    )
    .await;
    assert_eq!(st_po, 200, "{body_po}");
    let po_items = body_po["to_PurchaseOrderItem"].as_array().unwrap();
    assert_eq!(po_items.len(), 1, "DE-01 and unknown-plant PO items must be stripped: {body_po}");
    assert_eq!(po_items[0]["Material"], "VISIBLE-US-PO-PART");

    // 3. RT4-P1-05: Scoped actor $select=NonExistentField MUST return HTTP 400 (matching admin)!
    for uri in [
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$select=NonExistentField",
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product('PHANTOM-TEST')?$select=NonExistentField",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$select=NonExistentField",
    ] {
        let (st_bad_sel, body_bad_sel) =
            http_json(addr, "GET", uri, &us_plant_planner, None).await;
        assert_eq!(
            st_bad_sel, 400,
            "scoped actor $select=NonExistentField on {uri} must return 400: {body_bad_sel}"
        );
    }

    task.abort();
}

#[test]
fn regression_rt2_p4_p1_11_mx_acuse_xmlns_fecha_and_default_namespace_signature() {
    use bomcad_compliance::{CsdCredentials, xml_util::canonicalize_xml_c14n};
    use std::io::Write;
    use std::process::{Command, Stdio};

    let sha256_b64 = |data: &[u8]| -> String {
        let mut dgst = Command::new("openssl")
            .args(["dgst", "-sha256", "-binary"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn openssl dgst");
        dgst.stdin.as_mut().unwrap().write_all(data).unwrap();
        let digest_out = dgst.wait_with_output().unwrap();
        assert!(digest_out.status.success());

        let mut b64 = Command::new("openssl")
            .args(["base64", "-A"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn openssl base64");
        b64.stdin
            .as_mut()
            .unwrap()
            .write_all(&digest_out.stdout)
            .unwrap();
        let b64_out = b64.wait_with_output().unwrap();
        assert!(b64_out.status.success());
        String::from_utf8(b64_out.stdout).unwrap().trim().to_string()
    };

    let csd = CsdCredentials::generate_rsa2048("BMM200101AB1", "TEST", "30001000000500003416")
        .expect("generate test CSD");

    let sign_acuse = |unsigned: &str, default_ns: bool| -> String {
        let c14n = canonicalize_xml_c14n(unsigned).expect("c14n unsigned");
        let digest = sha256_b64(&c14n);
        let (si_c14n_in, sig_xml) = if default_ns {
            let si = format!(
                "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\"><CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><Reference URI=\"\"><Transforms><Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></Transforms><DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><DigestValue>{digest}</DigestValue></Reference></SignedInfo>"
            );
            let si_inner = si.replacen(
                "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
                "<SignedInfo>",
                1,
            );
            let c14n_si = canonicalize_xml_c14n(&si).unwrap();
            let sig_val = csd
                .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
                .unwrap();
            (
                si,
                format!(
                    "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<SignatureValue>{sig_val}</SignatureValue><KeyInfo><X509Data><X509Certificate>{}</X509Certificate></X509Data></KeyInfo></Signature>",
                    csd.cert_der_b64
                ),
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
            let c14n_si = canonicalize_xml_c14n(&si).unwrap();
            let sig_val = csd
                .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
                .unwrap();
            (
                si,
                format!(
                    "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<ds:SignatureValue>{sig_val}</ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>",
                    csd.cert_der_b64
                ),
            )
        };
        let _ = si_c14n_in;
        let pos = unsigned.rfind("</Acuse>").unwrap();
        format!("{}{}{}", &unsigned[..pos], sig_xml, &unsigned[pos..])
    };

    let uuid = "11111111-2222-4333-8444-555555555555";

    // (a) Self-signed Acuse missing xmlns AND having garbage fractional Fecha MUST be rejected!
    let bad_acuse = sign_acuse(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00.GARBAGE_NOT_DIGITS\"><Folios><UUID>{uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios></Acuse>\n"
        ),
        false,
    );
    let rep_bad = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        bad_acuse.as_bytes(),
    )
    .unwrap();
    assert!(!rep_bad.valid, "missing xmlns & garbage Fecha must fail: {rep_bad:?}");
    assert!(
        rep_bad.errors.iter().any(|e| e.contains("xmlns")),
        "expected missing xmlns error: {:?}",
        rep_bad.errors
    );
    assert!(
        rep_bad.errors.iter().any(|e| e.contains("Fecha")),
        "expected invalid Fecha error: {:?}",
        rep_bad.errors
    );

    // (b) Valid Acuse signed with default-namespace `<Signature xmlns="http://www.w3.org/2000/09/xmldsig#">`
    //     and a decoy XML comment `<!--<ds:Signature>decoy</ds:Signature>-->` MUST pass!
    let valid_default_ns = sign_acuse(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00.123456\"><!--<ds:Signature>decoy</ds:Signature>--><Folios><UUID>{uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios></Acuse>\n"
        ),
        true,
    );
    let rep_default_ns = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        valid_default_ns.as_bytes(),
    )
    .unwrap();
    assert!(
        rep_default_ns.valid && rep_default_ns.errors.is_empty(),
        "valid Acuse with default-namespace <Signature> and comment decoy must pass: {rep_default_ns:?}"
    );
}

#[tokio::test]
async fn regression_rt2_p4_p1_12_compliance_validate_inline_fr_fec_not_misrouted_to_xml() {
    use bomcad_compliance::{FecExportRequest, FecJournalMetadata};
    use bomcad_server::validate_compliance_bytes_with_hint;

    let mut acc_labels = BTreeMap::new();
    acc_labels.insert("411000".to_string(), "Clients".to_string());
    acc_labels.insert("701000".to_string(), "Ventes de produits finis".to_string());
    let mut entry_meta = BTreeMap::new();
    entry_meta.insert(
        "VE-FR-001".to_string(),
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
    let fec = FrFacturXPack::default()
        .generate_fec_export(&FecExportRequest {
            company: CompanyCode::new("FR01"),
            siren: "732829320".into(),
            closing_date: d(2026, 12, 31),
            account_labels: acc_labels,
            entry_metadata: entry_meta,
            journal_entries: vec![JournalEntry {
                id: "VE-FR-001".into(),
                company: CompanyCode::new("FR01"),
                posting_date: d(2026, 7, 15),
                document_date: d(2026, 7, 15),
                period: FiscalPeriod::new(2026, 7).unwrap(),
                reference: "FAC-2026-001".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: "acct".into(),
                lines: vec![
                    JournalLine::debit("411000", dec("1200.00"), Currency::EUR, "Client"),
                    JournalLine::credit("701000", dec("1200.00"), Currency::EUR, "Vente"),
                ],
            }],
        })
        .expect("generate valid FR FEC export");

    // 1. Direct repro: format="fec" with fallback "inline.xml" MUST route to FEC validator, not CII XML!
    let direct_rep = validate_compliance_bytes_with_hint(
        "FR",
        "fec",
        "inline.xml",
        Some(&fec.filename),
        fec.content.as_bytes(),
    )
    .unwrap();
    assert!(
        direct_rep.valid,
        "FR format='fec' with inline.xml fallback must pass FEC validator: {direct_rep:?}"
    );
    assert!(
        direct_rep.validator.contains("fec"),
        "expected FEC validator, got {}",
        direct_rep.validator
    );

    // 2. Negative guard: filename "DEFECT-001-facturx.xml" with empty/non-FEC format MUST still route to XML!
    let xml_rep = validate_compliance_bytes_with_hint(
        "FR",
        "",
        "DEFECT-001-facturx.xml",
        None,
        b"not xml",
    )
    .unwrap();
    assert!(!xml_rep.valid);
    assert!(
        !xml_rep.validator.contains("fec"),
        "DEFECT-001-facturx.xml must not hijack into FEC validator: {}",
        xml_rep.validator
    );

    // 3. Live HTTP POST /api/compliance/validate omitting `filename` MUST pass FR format="fec"!
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let snap = make_multi_company_snapshot("RT2-P4-P1-12 Inline FEC");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let (st, res) = http_json(
        addr,
        "POST",
        "/api/compliance/validate",
        &[("X-Bomcad-Role", "accountant")],
        Some(&json!({
            "jurisdiction": "FR",
            "format": "fec",
            "invoice_id": fec.filename,
            "content": fec.content
        })),
    )
    .await;
    assert_eq!(st, 200, "{res}");
    assert_eq!(res["data"]["passed_count"], 1, "inline FR FEC failed: {res}");
    assert_eq!(res["data"]["report"]["valid"], true, "{res}");

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p4_p1_02_and_rt4_p1_05_invoice_match_company_plant_scope_sync() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let snap = make_multi_company_snapshot("RT3-P4-P1-02 Invoice Match Scope Sync");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    // 1a. DE01/DE-01 Agent omitting `company` and supplying `plant: "DE-01"` MUST succeed (200 OK)
    //     with proposal scoped to company="DE01", plant="DE-01"!
    let (st_agent, res_agent) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &[
            ("X-Bomcad-Actor", "de-agent"),
            ("X-Bomcad-Role", "agent"),
            ("X-Bomcad-Companies", "DE01"),
            ("X-Bomcad-Plants", "DE-01"),
        ],
        Some(&json!({
            "plant": "DE-01",
            "payload": "<Invoice/>"
        })),
    )
    .await;
    assert_eq!(
        st_agent, 200,
        "DE01/DE-01 agent plant-only invoice-match must not fail with bogus US01 403: {res_agent}"
    );
    assert_eq!(res_agent["data"]["report"]["proposal"]["company"], "DE01");
    assert_eq!(res_agent["data"]["report"]["proposal"]["plant"], "DE-01");

    // 1b. DE01/DE-01 Accountant omitting `company` and supplying `plant: "DE-01"` MUST also succeed!
    let (st_acct, res_acct) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &[
            ("X-Bomcad-Actor", "de-acct"),
            ("X-Bomcad-Role", "accountant"),
            ("X-Bomcad-Companies", "DE01"),
            ("X-Bomcad-Plants", "DE-01"),
        ],
        Some(&json!({
            "plant": "DE-01",
            "payload": "<Invoice/>"
        })),
    )
    .await;
    assert_eq!(
        st_acct, 200,
        "DE01/DE-01 accountant plant-only invoice-match must succeed: {res_acct}"
    );
    assert_eq!(res_acct["data"]["report"]["proposal"]["company"], "DE01");
    assert_eq!(res_acct["data"]["report"]["proposal"]["plant"], "DE-01");

    let events_before_mismatch = state.store().query(&EventFilter::default()).unwrap().len();

    // 2. Admin sending mismatched `company: "US01", plant: "DE-01"` MUST return HTTP 400
    //    and persist ZERO corrupted cross-company proposals!
    let (st_bad, res_bad) = http_json(
        addr,
        "POST",
        "/api/copilots/run/invoice-match",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "company": "US01",
            "plant": "DE-01",
            "payload": "<Invoice/>"
        })),
    )
    .await;
    assert_eq!(
        st_bad, 400,
        "mismatched (company=US01, plant=DE-01) must be rejected with 400: {res_bad}"
    );
    let events_after_mismatch = state.store().query(&EventFilter::default()).unwrap().len();
    assert_eq!(
        events_before_mismatch, events_after_mismatch,
        "rejected cross-company mismatch must persist 0 events"
    );

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p4_p1_03_pm_field_pre_rbac_oracles_and_agent_field_persist_blocked() {
    use bomcad_erp_core::{CustomerId, Money, SerialNo};
    use bomcad_field::{
        AsBuiltComponent, AssetStatus, InstalledAsset, SiteLocation, SpareCatalog,
        SpareCatalogPrice,
    };

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("seed-admin");

    // Seed foreign DE01 equipment `EQ-DE-SECRET` in MaintenanceRegistry.
    let mut maint_de = MaintenanceRegistry::new("DE-01", "seed-pm-de");
    maint_de
        .register_equipment(
            &store,
            &admin,
            Equipment::new(
                EquipmentId::new("EQ-DE-SECRET"),
                "DE01",
                "DE-01",
                WorkCenterId::new("WC-DE-1"),
                "Secret DE CNC",
                EquipmentCategory::CncMill,
                "SN-EQ-DE-SECRET",
                "ACME",
                d(2025, 1, 1),
                EquipmentCriticality::Critical,
            ),
        )
        .unwrap();

    // Seed foreign DE01 field asset `SN-DE-SECRET-01` in snapshot.
    let asset_de = InstalledAsset {
        asset_id: "ASSET-DE-001".into(),
        serial_no: SerialNo::new("SN-DE-SECRET-01"),
        part_id: PartId::new("VT-MCR-DE"),
        revision: Revision::new("A"),
        description: "DE Cable Reel".into(),
        company: CompanyCode::new("DE01"),
        plant: PlantId::new("DE-01"),
        customer_id: CustomerId::new("CUST-DE-1"),
        sales_order_id: Some("SO-DE-1".into()),
        wbs_id: None,
        site_location: SiteLocation {
            site_name: "Hamburg".into(),
            street: "1 Hafenstr".into(),
            city: "Hamburg".into(),
            state: "HH".into(),
            country_iso2: "DE".into(),
            postal_code: "20095".into(),
            coordinates: None,
            operating_environment: Some("Marine".into()),
        },
        ship_date: d(2025, 3, 1),
        warranty_end: d(2027, 3, 1),
        status: AssetStatus::InService,
        git_commit: "deadbeef".into(),
        assembly_3d_path: "cad/reel.mesh".into(),
        as_built_bom: vec![AsBuiltComponent::new(
            "node-1",
            vec!["seal_de_solid".into()],
            "DE-SEAL-V1",
            "A",
            "DE Seal",
            Qty::new(Decimal::ONE, Unit::Ea),
        )],
        certificates: vec![],
        service_history: vec![],
    };

    let mut spare_catalog = SpareCatalog::new();
    spare_catalog.insert(SpareCatalogPrice::new(
        "DE-SEAL-V1",
        "DE Seal V1",
        Unit::Ea,
        Money::new(dec("120.00"), Currency::EUR),
        3,
    ));

    let mut snap = make_multi_company_snapshot("RT3-P4-P1-03 PM/Field RBAC");
    snap.field_assets = vec![asset_de];
    snap.spare_catalog = Some(spare_catalog);
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    let us_auditor = [
        ("X-Bomcad-Actor", "us-auditor"),
        ("X-Bomcad-Role", "auditor"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us_planner = [
        ("X-Bomcad-Actor", "us-planner"),
        ("X-Bomcad-Role", "planner"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let de_agent = [
        ("X-Bomcad-Actor", "de-agent"),
        ("X-Bomcad-Role", "agent"),
        ("X-Bomcad-Companies", "DE01"),
        ("X-Bomcad-Plants", "DE-01"),
    ];

    // 1a. US01-scoped Auditor: POST /api/maintenance/meter returns identical 403 for BOTH existing
    //     foreign DE01 equipment and non-existent equipment (zero 403-vs-404 oracle!).
    for eq in ["EQ-DE-SECRET", "EQ-NO-SUCH"] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/maintenance/meter",
            &us_auditor,
            Some(&json!({
                "equipment_id": eq,
                "delta_hours": 10,
                "delta_cycles": 5
            })),
        )
        .await;
        assert_eq!(st, 403, "auditor on /api/maintenance/meter ({eq}) must return 403: {body}");
    }

    // 1b. US01-scoped Auditor: POST /api/maintenance/breakdown (with negative duration_hours)
    //     returns identical 403 for BOTH existing foreign DE01 and non-existent (zero 400-vs-404 oracle!).
    for eq in ["EQ-DE-SECRET", "EQ-NO-SUCH"] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/maintenance/breakdown",
            &us_auditor,
            Some(&json!({
                "equipment_id": eq,
                "duration_hours": "-5",
                "reason": "probe"
            })),
        )
        .await;
        assert_eq!(
            st, 403,
            "auditor on /api/maintenance/breakdown ({eq}) must return 403 before validation: {body}"
        );
    }

    // Even a US01-scoped Planner (with ReleaseProduction) gets identical 404 for foreign vs missing ID
    // without plant hint, and identical 403 when explicitly targeting plant="DE-01"!
    for eq in ["EQ-DE-SECRET", "EQ-NO-SUCH"] {
        let (st_hidden, _) = http_json(
            addr,
            "POST",
            "/api/maintenance/breakdown",
            &us_planner,
            Some(&json!({
                "equipment_id": eq,
                "duration_hours": "-5",
                "reason": "probe"
            })),
        )
        .await;
        assert_eq!(st_hidden, 404, "US01 planner must not distinguish foreign vs missing {eq}");

        let (st_explicit, _) = http_json(
            addr,
            "POST",
            "/api/maintenance/meter",
            &us_planner,
            Some(&json!({
                "equipment_id": eq,
                "plant": "DE-01",
                "delta_hours": 5
            })),
        )
        .await;
        assert_eq!(st_explicit, 403, "US01 planner targeting DE-01 must get 403 for {eq}");
    }

    // 1c. US01-scoped Auditor: POST /api/field/pick-spare (preview_only: false) returns identical 403
    //     for BOTH existing foreign DE01 asset and non-existent asset; and preview_only: true returns
    //     identical 404 for BOTH!
    for sn in ["SN-DE-SECRET-01", "SN-NO-SUCH"] {
        let (st_persist, body_persist) = http_json(
            addr,
            "POST",
            "/api/field/pick-spare",
            &us_auditor,
            Some(&json!({
                "serial_no": sn,
                "picked_solid": "seal_de_solid",
                "preview_only": false
            })),
        )
        .await;
        assert_eq!(
            st_persist, 403,
            "auditor persisting /api/field/pick-spare ({sn}) must return 403: {body_persist}"
        );

        let (st_preview, _) = http_json(
            addr,
            "POST",
            "/api/field/pick-spare",
            &us_auditor,
            Some(&json!({
                "serial_no": sn,
                "picked_solid": "seal_de_solid",
                "preview_only": true
            })),
        )
        .await;
        assert_eq!(
            st_preview, 404,
            "US01 auditor previewing foreign/missing asset ({sn}) must return identical 404"
        );
    }

    // 2. DE01-scoped Role::Agent CANNOT directly persist field.spare_resolved (preview_only: false -> 403),
    //    persisting ZERO events and mutating ZERO field_assets, while preview_only: true succeeds (200 OK)!
    let events_before = state.store().query(&EventFilter::default()).unwrap().len();
    let (st_agent_persist, body_agent_persist) = http_json(
        addr,
        "POST",
        "/api/field/pick-spare",
        &de_agent,
        Some(&json!({
            "serial_no": "SN-DE-SECRET-01",
            "picked_solid": "seal_de_solid",
            "as_of": "2026-06-15",
            "preview_only": false
        })),
    )
    .await;
    assert_eq!(
        st_agent_persist, 403,
        "Role::Agent must be blocked from directly persisting field.spare_resolved: {body_agent_persist}"
    );
    let events_after = state.store().query(&EventFilter::default()).unwrap().len();
    assert_eq!(events_before, events_after, "blocked Agent pick-spare must persist 0 events");
    assert!(
        state.inner.field_assets.read().unwrap()[0]
            .service_history
            .is_empty(),
        "blocked Agent pick-spare must not mutate in-memory field_assets"
    );

    let (st_agent_preview, body_agent_preview) = http_json(
        addr,
        "POST",
        "/api/field/pick-spare",
        &de_agent,
        Some(&json!({
            "serial_no": "SN-DE-SECRET-01",
            "picked_solid": "seal_de_solid",
            "as_of": "2026-06-15",
            "preview_only": true
        })),
    )
    .await;
    assert_eq!(
        st_agent_preview, 200,
        "Role::Agent read-only preview_only: true must still succeed: {body_agent_preview}"
    );
    assert_eq!(body_agent_preview["data"]["resolved_part"], "DE-SEAL-V1");

    task.abort();
}

#[tokio::test]
async fn regression_rt4_p1_01_shortage_copilot_catches_third_solid_clash_in_workspace_mesh() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::create_dir_all(tmp.path().join("cad")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    // Build a 3-solid watertight `.mesh` where solids[0] ("motor") and solids[1] ("bracket")
    // have generous 50 mm clearance, while solids[2] ("baffle_plate") collides directly with "motor"!
    let motor = box_solid("motor", [0.0, 0.0, 0.0], [40.0, 40.0, 40.0], None).unwrap();
    let bracket = box_solid("bracket", [90.0, 0.0, 0.0], [130.0, 40.0, 40.0], None).unwrap();
    let baffle_clash =
        box_solid("baffle_plate", [10.0, 10.0, 10.0], [50.0, 50.0, 50.0], None).unwrap();
    let scene = finalize_scene(vec![motor, bracket, baffle_clash], json!({})).unwrap();
    write_scene_mesh(&scene, &tmp.path().join("cad/multi_solid_3part.mesh"))
        .expect("write 3-solid workspace .mesh");

    let mut snap = make_multi_company_snapshot("RT4-P1-01 Multi-Solid 3D Interference Test");
    snap.mrp_input = Some(MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("ASSY-MULTI-3"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("1000"),
            },
            MrpPart {
                part_id: PartId::new("COMP-MTR-3"),
                plant: PlantId::new("US-01"),
                lead_days: 30,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("250"),
            },
        ],
        bom_edges: vec![BomEdge {
            parent: PartId::new("ASSY-MULTI-3"),
            child: PartId::new("COMP-MTR-3"),
            qty_per: dec("1"),
            scrap_rate: Decimal::ZERO,
        }],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-3SOLID-1".into(),
            part_id: PartId::new("ASSY-MULTI-3"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 5),
            qty: dec("5"),
        }],
    });
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let (st, res) = http_json(
        addr,
        "POST",
        "/api/copilots/run/shortage",
        &[("X-Bomcad-Role", "agent")],
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "include_3d_substitutes": true
        })),
    )
    .await;
    assert_eq!(st, 200, "{res}");
    let verified = res["data"]["report"]["verified_substitutes"]
        .as_array()
        .unwrap();
    let rejected = res["data"]["report"]["rejected_substitutes"]
        .as_array()
        .unwrap();
    assert!(
        verified.is_empty(),
        "3-solid workspace .mesh with colliding solids[2] (baffle_plate vs motor) must NOT be verified: {res}"
    );
    let rej_str = serde_json::to_string(rejected).unwrap();
    assert!(
        rej_str.contains("baffle_plate") && rej_str.contains("motor"),
        "all-pairs sweep must report colliding solids[2] 'baffle_plate' vs 'motor': {rejected:?}"
    );

    task.abort();
}

// ============================================================================
// Wave 8 Pass 5 Regressions:
// - RT2-P5-02: MX SAT Acuse XML comment splitting & CDATA accumulation
// - RT3-P5-P1-02: POST /api/wms/scan ConfirmPutaway enforces is_hazmat without optional fields
// - RT3-P5-P1-03: Plant-only X-Bomcad-Plants headers derive/enforce company RBAC & fail closed
// - RT3-P5-P1-04: GET /api/overview suppresses global fiscal_year_summary & HSM for scoped actors
// ============================================================================

#[test]
fn regression_rt2_p5_02_mx_acuse_comment_splitting_and_cdata_accumulation() {
    use bomcad_compliance::{CsdCredentials, xml_util::canonicalize_xml_c14n};
    use std::io::Write;
    use std::process::{Command, Stdio};

    let sha256_b64 = |data: &[u8]| -> String {
        let mut dgst = Command::new("openssl")
            .args(["dgst", "-sha256", "-binary"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn openssl dgst");
        dgst.stdin.as_mut().unwrap().write_all(data).unwrap();
        let digest_out = dgst.wait_with_output().unwrap();
        assert!(digest_out.status.success());

        let mut b64 = Command::new("openssl")
            .args(["base64", "-A"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn openssl base64");
        b64.stdin
            .as_mut()
            .unwrap()
            .write_all(&digest_out.stdout)
            .unwrap();
        let b64_out = b64.wait_with_output().unwrap();
        assert!(b64_out.status.success());
        String::from_utf8(b64_out.stdout).unwrap().trim().to_string()
    };

    let csd = CsdCredentials::generate_rsa2048("BMM200101AB1", "TEST", "30001000000500003416")
        .expect("generate test CSD");

    let sign_acuse = |unsigned: &str| -> String {
        let c14n = canonicalize_xml_c14n(unsigned).expect("c14n unsigned");
        let digest = sha256_b64(&c14n);
        let si = format!(
            "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\"><ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><ds:Reference URI=\"\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><ds:Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></ds:Transforms><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
        );
        let si_inner = si.replacen(
            "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
            "<ds:SignedInfo>",
            1,
        );
        let c14n_si = canonicalize_xml_c14n(&si).unwrap();
        let sig_val = csd
            .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
            .unwrap();
        let sig_xml = format!(
            "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<ds:SignatureValue>{sig_val}</ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>",
            csd.cert_der_b64
        );
        let pos = unsigned.rfind("</Acuse>").unwrap();
        format!("{}{}{}", &unsigned[..pos], sig_xml, &unsigned[pos..])
    };

    let uuid = "550E8400-E29B-41D4-A716-446655440000";
    let expected_fake_uuid = format!("FAKE-{uuid}");

    // 1. Comment-split <EstatusUUID> `999<!--x-->201` (C14N signs `999201`) MUST fail!
    let split_status = sign_acuse(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><Folios><UUID>{uuid}</UUID><EstatusUUID>999<!--x-->201</EstatusUUID></Folios></Acuse>\n"
    ));
    let rep_split_status = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        split_status.as_bytes(),
    )
    .unwrap();
    assert!(
        !rep_split_status.valid
            && rep_split_status
                .errors
                .iter()
                .any(|e| e.contains("EstatusUUID") && e.contains("999201")),
        "comment-split <EstatusUUID>999<!--x-->201</EstatusUUID> must fail with accumulated '999201': {rep_split_status:?}"
    );

    // 2. Comment-split whitespace `<EstatusUUID>20 <!--x--> 1</EstatusUUID>` must NOT collapse to `201`!
    let split_ws_status = sign_acuse(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><Folios><UUID>{uuid}</UUID><EstatusUUID>20 <!--x--> 1</EstatusUUID></Folios></Acuse>\n"
    ));
    let rep_split_ws = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        split_ws_status.as_bytes(),
    )
    .unwrap();
    assert!(
        !rep_split_ws.valid
            && rep_split_ws
                .errors
                .iter()
                .any(|e| e.contains("EstatusUUID")),
        "comment-split whitespace <EstatusUUID>20 <!--x--> 1</EstatusUUID> must fail: {rep_split_ws:?}"
    );

    // 3. Comment-split <UUID> `FAKE-<!--x-->550E8400-...` MUST fail!
    let split_uuid = sign_acuse(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><Folios><UUID>FAKE-<!--x-->{uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios></Acuse>\n"
    ));
    let rep_split_uuid = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        split_uuid.as_bytes(),
    )
    .unwrap();
    assert!(
        !rep_split_uuid.valid
            && rep_split_uuid
                .errors
                .iter()
                .any(|e| e.contains("UUID") && e.contains(expected_fake_uuid.as_str())),
        "comment-split <UUID>FAKE-<!--x-->... must fail with accumulated value: {rep_split_uuid:?}"
    );

    // 4. CDATA prefix smuggling `<EstatusUUID><![CDATA[999]]>201</EstatusUUID>` MUST fail!
    let cdata_smuggle_status = sign_acuse(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><Folios><UUID>{uuid}</UUID><EstatusUUID><![CDATA[999]]>201</EstatusUUID></Folios></Acuse>\n"
    ));
    let rep_cdata_status = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        cdata_smuggle_status.as_bytes(),
    )
    .unwrap();
    assert!(
        !rep_cdata_status.valid
            && rep_cdata_status
                .errors
                .iter()
                .any(|e| e.contains("EstatusUUID") && e.contains("999201")),
        "CDATA-smuggled <EstatusUUID><![CDATA[999]]>201</EstatusUUID> must fail with '999201': {rep_cdata_status:?}"
    );

    // 5. CDATA prefix smuggling `<UUID><![CDATA[FAKE-]]>550E8400-...</UUID>` MUST fail!
    let cdata_smuggle_uuid = sign_acuse(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><Folios><UUID><![CDATA[FAKE-]]>{uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios></Acuse>\n"
    ));
    let rep_cdata_uuid = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        cdata_smuggle_uuid.as_bytes(),
    )
    .unwrap();
    assert!(
        !rep_cdata_uuid.valid
            && rep_cdata_uuid
                .errors
                .iter()
                .any(|e| e.contains("UUID") && e.contains(expected_fake_uuid.as_str())),
        "CDATA-smuggled <UUID><![CDATA[FAKE-]]>...</UUID> must fail with accumulated value: {rep_cdata_uuid:?}"
    );

    // 6. Valid CDATA inside <UUID> and <EstatusUUID> MUST be read and pass cleanly!
    let cdata_valid = sign_acuse(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><Folios><UUID><![CDATA[{uuid}]]></UUID><EstatusUUID><![CDATA[201]]></EstatusUUID></Folios></Acuse>\n"
    ));
    let rep_cdata_valid = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        cdata_valid.as_bytes(),
    )
    .unwrap();
    assert!(
        rep_cdata_valid.valid && rep_cdata_valid.errors.is_empty(),
        "valid CDATA <UUID> and <EstatusUUID> must pass: {rep_cdata_valid:?}"
    );

    // 7. Invalid CDATA-only <UUID> and <EstatusUUID> MUST fail as invalid values (not silently dropped)!
    let cdata_invalid = sign_acuse(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><Folios><UUID><![CDATA[NOT-A-UUID]]></UUID><EstatusUUID><![CDATA[999]]></EstatusUUID></Folios></Acuse>\n",
    );
    let rep_cdata_invalid = validate_compliance_bytes(
        "MX",
        "mx-cfdi-cancelacion-acuse-xml",
        "acuse.xml",
        cdata_invalid.as_bytes(),
    )
    .unwrap();
    assert!(
        !rep_cdata_invalid.valid
            && rep_cdata_invalid
                .errors
                .iter()
                .any(|e| e.contains("NOT-A-UUID"))
            && rep_cdata_invalid
                .errors
                .iter()
                .any(|e| e.contains("'999'")),
        "invalid CDATA-only <UUID> and <EstatusUUID> must report actual CDATA contents: {rep_cdata_invalid:?}"
    );
}

#[tokio::test]
async fn regression_rt3_p5_p1_02_wms_scan_confirm_putaway_enforces_hazmat_without_optional_fields() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("seed-wms-hazmat");

    let snap = make_multi_company_snapshot("RT3-P5-P1-02 WMS Hazmat Putaway");
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let wms = ScanSession::new("seed-wms", "US01", "US-01", admin);
    let std_bin = BinLocation::new(
        "US-01-STD-01",
        "US-01",
        "RAW1",
        WarehouseZone::BulkStorage,
        "A01",
        1,
        1,
        dec("500"),
        dec("2"),
    )
    .with_abc_class(AbcClass::A);
    let std_barcode = std_bin.barcode.clone();
    wms.register_bin(&store, std_bin).unwrap();

    let haz_bin = BinLocation::new(
        "US-01-HAZ-01",
        "US-01",
        "HAZ1",
        WarehouseZone::BulkStorage,
        "H01",
        1,
        1,
        dec("500"),
        dec("2"),
    )
    .with_hazmat(true);
    let haz_barcode = haz_bin.barcode.clone();
    wms.register_bin(&store, haz_bin).unwrap();

    let qa_bin = BinLocation::new(
        "US-01-QA-01",
        "US-01",
        "QA1",
        WarehouseZone::QuarantineZone,
        "Q01",
        1,
        1,
        dec("500"),
        dec("2"),
    );
    let qa_barcode = qa_bin.barcode.clone();
    wms.register_bin(&store, qa_bin).unwrap();
    drop(store);

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    let wh_hdrs = [
        ("X-Bomcad-Actor", "wh-op-1"),
        ("X-Bomcad-Role", "warehouse"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    let seq_before = state.store().latest_seq().unwrap();

    // (a) ConfirmPutaway with `is_hazmat: true` and omitted `bucket`/`volume_m3`/`unit`
    //     into a `hazmat_allowed: false` bin MUST return HTTP 400 and persist 0 events!
    let (st_haz_block, body_haz_block) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &wh_hdrs,
        Some(&json!({
            "plant": "US-01",
            "command": "ConfirmPutaway",
            "bin_barcode": std_barcode,
            "part_id": "CHEM-SOLVENT-99",
            "qty": 5,
            "weight_kg": 10,
            "is_hazmat": true
        })),
    )
    .await;
    assert_eq!(
        st_haz_block, 400,
        "hazmat ConfirmPutaway into non-hazmat bin without bucket/unit/volume_m3 must return 400: {body_haz_block}"
    );
    assert_eq!(
        state.store().latest_seq().unwrap(),
        seq_before,
        "blocked hazmat ConfirmPutaway must persist 0 events"
    );

    // (b) ConfirmPutaway with non-boolean `is_hazmat` ("true" string or integer 1) MUST return HTTP 400!
    for bad_val in [json!("true"), json!(1)] {
        let (st_bad_type, body_bad_type) = http_json(
            addr,
            "POST",
            "/api/wms/scan",
            &wh_hdrs,
            Some(&json!({
                "plant": "US-01",
                "command": "ConfirmPutaway",
                "bin_barcode": std_barcode,
                "part_id": "CHEM-SOLVENT-99",
                "qty": 5,
                "weight_kg": 10,
                "is_hazmat": bad_val
            })),
        )
        .await;
        assert_eq!(
            st_bad_type, 400,
            "non-boolean is_hazmat ({bad_val}) must return 400 instead of coercing to false: {body_bad_type}"
        );
    }
    assert_eq!(
        state.store().latest_seq().unwrap(),
        seq_before,
        "invalid is_hazmat requests must persist 0 events"
    );

    // (c) ConfirmPutaway with `is_hazmat: true` and omitted `bucket`/`volume_m3`/`unit`
    //     into a `hazmat_allowed: true` bin succeeds (200) and persists `is_hazmat: true`.
    let (st_haz_ok, body_haz_ok) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &wh_hdrs,
        Some(&json!({
            "plant": "US-01",
            "command": "ConfirmPutaway",
            "bin_barcode": haz_barcode,
            "part_id": "CHEM-SOLVENT-99",
            "qty": 5,
            "weight_kg": 10,
            "is_hazmat": true
        })),
    )
    .await;
    assert_eq!(
        st_haz_ok, 200,
        "hazmat ConfirmPutaway into hazmat-allowed bin must succeed: {body_haz_ok}"
    );
    let haz_events = state
        .store()
        .query(&EventFilter {
            event_type: Some("wms.putaway_confirmed".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(haz_events.len(), 1);
    assert_eq!(haz_events[0].payload["is_hazmat"], true);

    // (d) ConfirmPutaway with omitted `bucket`/`unit` into `QuarantineZone` still infers Quarantine bucket.
    let (st_qa_ok, body_qa_ok) = http_json(
        addr,
        "POST",
        "/api/wms/scan",
        &wh_hdrs,
        Some(&json!({
            "plant": "US-01",
            "command": "ConfirmPutaway",
            "bin_barcode": qa_barcode,
            "part_id": "INSPECT-PART-01",
            "qty": 2,
            "weight_kg": 4
        })),
    )
    .await;
    assert_eq!(
        st_qa_ok, 200,
        "QuarantineZone ConfirmPutaway with omitted bucket/unit must succeed: {body_qa_ok}"
    );
    assert_eq!(
        body_qa_ok["data"]["outcome"]["bucket"]["kind"], "quarantine",
        "QuarantineZone putaway must infer Quarantine bucket: {body_qa_ok}"
    );

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p5_p1_03_plant_only_headers_enforce_company_rbac_and_fail_closed() {
    use bomcad_erp_core::{CustomerId, WbsId};
    use bomcad_eto::{EtoProject, ProgressiveBom, ProjectStatus, WbsElement, WbsPhase};
    use bomcad_finance::FinanceEngine;

    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    fs::create_dir_all(tmp.path().join("compliance")).unwrap();
    fs::write(
        tmp.path().join("compliance/us-tax-p5.json"),
        b"{\"jurisdiction\":\"US\"}",
    )
    .unwrap();
    fs::write(
        tmp.path().join("compliance/de-xrechnung-p5.xml"),
        b"<Invoice><Secret>DE01-ONLY</Secret></Invoice>",
    )
    .unwrap();

    let store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("seed-p5-rbac");

    // Seed balanced company-level journals (`plant: None`) for US01 and DE01.
    let fin = FinanceEngine::new("seed-p5-fin");
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-US01-P5-1".into(),
            company: CompanyCode::new("US01"),
            posting_date: d(2026, 6, 10),
            document_date: d(2026, 6, 10),
            period: FiscalPeriod::new(2026, 6).unwrap(),
            reference: "US-OPENING".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: "seed-p5-rbac".into(),
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("1000.00"), Currency::USD, "US Cash"),
                JournalLine::credit(
                    accounts::COMMON_STOCK,
                    dec("1000.00"),
                    Currency::USD,
                    "US Equity",
                ),
            ],
        },
    )
    .unwrap();
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-DE01-P5-SECRET".into(),
            company: CompanyCode::new("DE01"),
            posting_date: d(2026, 6, 10),
            document_date: d(2026, 6, 10),
            period: FiscalPeriod::new(2026, 6).unwrap(),
            reference: "DE-SECRET-GL".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: "seed-p5-rbac".into(),
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("2500.00"), Currency::EUR, "DE Cash"),
                JournalLine::credit(
                    accounts::COMMON_STOCK,
                    dec("2500.00"),
                    Currency::EUR,
                    "DE Equity",
                ),
            ],
        },
    )
    .unwrap();

    // Seed a company-level (`plant: None`) DE01 copilot proposal.
    let mut queue = ApprovalQueue::new();
    let agent = Actor {
        id: "seed-agent".into(),
        display_name: "Seed Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let de_prop = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-DE-CO-P5".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("DE01"),
                plant: None,
                title: "DE01 Company-Level Proposal".into(),
                summary: "Company-level DE01 PO".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-DE-CO-P5".into(),
                    vendor_id: VendorId::new("V-DE-1"),
                    part_id: PartId::new("PART-DE-1"),
                    description: "DE secret part".into(),
                    quantity: Decimal::ONE,
                    unit: Unit::Ea,
                    unit_price: dec("50.00"),
                    currency: Currency::EUR,
                    functional_currency: Currency::EUR,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 7, 1),
                    lead_days: 5,
                    expedite: false,
                },
            },
        )
        .unwrap();
    drop(store);

    let mut snap = make_multi_company_snapshot("RT3-P5-P1-03 Plant-Only Scope RBAC");
    // Give US01 a second plant (`US-02`) to verify multi-plant company-wide mutation guards.
    snap.plants.push(PlantProfile {
        id: PlantId::new("US-02"),
        company: CompanyCode::new("US01"),
        name: "US Plant 2".into(),
        city: "Austin".into(),
        country_iso2: "US".into(),
        calendar_id: "US-STD".into(),
        default_storage_location: StorageLocation::new("RAW1"),
    });
    snap.compliance_records = vec![
        ComplianceRecord {
            id: "us-tax-p5".into(),
            jurisdiction: "US".into(),
            format: "us-sales-tax-json-v1".into(),
            filename: "us-tax-p5.json".into(),
            invoice_id: "INV-US-P5".into(),
            company: "US01".into(),
            fiscal_uuid: None,
            valid: true,
            validator: "us-tax".into(),
            errors: vec![],
            warnings: vec![],
            summary: "US01 tax".into(),
        },
        ComplianceRecord {
            id: "de-xrechnung-p5".into(),
            jurisdiction: "DE".into(),
            format: "xrechnung-3.0-ubl-2.1".into(),
            filename: "de-xrechnung-p5.xml".into(),
            invoice_id: "INV-DE-P5".into(),
            company: "DE01".into(),
            fiscal_uuid: None,
            valid: true,
            validator: "xrechnung".into(),
            errors: vec![],
            warnings: vec![],
            summary: "DE01 secret tax".into(),
        },
    ];
    let mk_eto = |id: &str, co: &str, pl: &str, ccy: Currency| -> EtoProject {
        let root_wbs = WbsId::new(format!("WBS-{id}"));
        let mut elements = BTreeMap::new();
        elements.insert(
            root_wbs.clone(),
            WbsElement::new(
                root_wbs.clone(),
                None,
                format!("WBS-{id}"),
                format!("Root {id}"),
                WbsPhase::Engineering,
                d(2026, 1, 1),
                d(2026, 12, 31),
                dec("10000"),
            ),
        );
        EtoProject {
            id: id.into(),
            root_wbs,
            name: format!("Project {id}"),
            company: CompanyCode::new(co),
            plant: PlantId::new(pl),
            customer_id: CustomerId::new(format!("CUST-{co}")),
            currency: ccy,
            functional_currency: ccy,
            fx_rate_to_functional: Decimal::ONE,
            contract_value: dec("50000"),
            status: ProjectStatus::Active,
            planned_start: d(2026, 1, 1),
            planned_finish: d(2026, 12, 31),
            elements,
            milestones: vec![],
            progressive_bom: ProgressiveBom::new(id, Revision::new("A")),
            git_commit: None,
        }
    };
    snap.eto_projects = vec![
        mk_eto("ETO-US-1", "US01", "US-01", Currency::USD),
        mk_eto("ETO-US-2", "US01", "US-02", Currency::USD),
        mk_eto("ETO-DE-1", "DE01", "DE-01", Currency::EUR),
    ];

    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    // Plant-only headers (NO X-Bomcad-Companies!)
    let us1_only_admin = [
        ("X-Bomcad-Actor", "plant-only-us1"),
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us1_only_acct = [
        ("X-Bomcad-Actor", "acct-us1"),
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us_all_plants_acct = [
        ("X-Bomcad-Actor", "acct-us-all"),
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Plants", "US-01,US-02"),
    ];
    let nonexistent_plant = [
        ("X-Bomcad-Actor", "ghost-plant"),
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Plants", "NONEXISTENT"),
    ];
    let prefix_spoof_plant = [
        ("X-Bomcad-Actor", "spoof-de-plant"),
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Plants", "DE-FAKE"),
    ];
    let disjoint_headers = [
        ("X-Bomcad-Actor", "disjoint-actor"),
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Companies", "DE01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1. Finance endpoints: US-01 partial-plant MUST get 403 on DE01, consolidation, AND 2-plant US01
    //    company-wide statements/TB (RT-3 P0-3); full-company plant scope (`US-01,US-02`) gets 200 on US01.
    for uri in [
        "/api/finance/trial-balance?company=DE01",
        "/api/finance/statements?company=DE01",
        "/api/finance/trial-balance?company=US01",
        "/api/finance/statements?company=US01",
        "/api/finance/consolidation",
    ] {
        let (st, body) = http_json(addr, "GET", uri, &us1_only_admin, None).await;
        assert_eq!(st, 403, "partial-plant US-01 must get 403 on {uri}: {body}");
    }
    let (st_us_tb, body_us_tb) = http_json(
        addr,
        "GET",
        "/api/finance/trial-balance?company=US01",
        &us_all_plants_acct,
        None,
    )
    .await;
    assert_eq!(
        st_us_tb, 200,
        "all-plants US-01,US-02 actor may read own company US01 TB: {body_us_tb}"
    );

    // 2. Period close & Journal post: DE01 -> 403; US01 partial-plant -> 403; US01 all-plants -> 200.
    let de_period_body = json!({
        "company": "DE01",
        "aggregate_type": "period",
        "aggregate_id": "2026-05",
        "event_type": "period.closed",
        "payload": { "status": "closed" }
    });
    let (st_de_per, body_de_per) =
        http_json(addr, "POST", "/api/events", &us1_only_acct, Some(&de_period_body)).await;
    assert_eq!(st_de_per, 403, "plant-only US-01 must get 403 closing DE01 period: {body_de_per}");

    let de_je = JournalEntry {
        id: "JE-DE01-BYPASS".into(),
        company: CompanyCode::new("DE01"),
        posting_date: d(2026, 6, 15),
        document_date: d(2026, 6, 15),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "BYPASS".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "acct-us1".into(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("10.00"), Currency::EUR, "DR"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("10.00"), Currency::EUR, "CR"),
        ],
    };
    let (st_de_je, body_de_je) = http_json(
        addr,
        "POST",
        "/api/events",
        &us1_only_acct,
        Some(&json!({
            "company": "DE01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-DE01-BYPASS",
            "event_type": "journal.posted",
            "payload": serde_json::to_value(&de_je).unwrap()
        })),
    )
    .await;
    assert_eq!(st_de_je, 403, "plant-only US-01 must get 403 posting DE01 journal: {body_de_je}");

    // Single-plant US-01 actor cannot close period or post company-wide GL journal for 2-plant US01!
    let us_period_body = json!({
        "company": "US01",
        "aggregate_type": "period",
        "aggregate_id": "2026-05",
        "event_type": "period.closed",
        "payload": { "status": "closed" }
    });
    let (st_us_partial_per, body_us_partial_per) =
        http_json(addr, "POST", "/api/events", &us1_only_acct, Some(&us_period_body)).await;
    assert_eq!(
        st_us_partial_per, 403,
        "partial-plant US-01 actor must get 403 on multi-plant US01 period.closed: {body_us_partial_per}"
    );
    let us_je = JournalEntry {
        id: "JE-US01-PARTIAL".into(),
        company: CompanyCode::new("US01"),
        posting_date: d(2026, 6, 15),
        document_date: d(2026, 6, 15),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "PARTIAL".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "acct-us1".into(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("10.00"), Currency::USD, "DR"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("10.00"), Currency::USD, "CR"),
        ],
    };
    let (st_us_partial_je, body_us_partial_je) = http_json(
        addr,
        "POST",
        "/api/events",
        &us1_only_acct,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-US01-PARTIAL",
            "event_type": "journal.posted",
            "payload": serde_json::to_value(&us_je).unwrap()
        })),
    )
    .await;
    assert_eq!(
        st_us_partial_je, 403,
        "partial-plant US-01 actor must get 403 on multi-plant US01 journal.posted: {body_us_partial_je}"
    );

    // Covering all US01 plants (`US-01,US-02`) allows US01 period close while STILL denying DE01!
    let (st_us_all_per, body_us_all_per) =
        http_json(addr, "POST", "/api/events", &us_all_plants_acct, Some(&us_period_body)).await;
    assert_eq!(
        st_us_all_per, 200,
        "actor covering all US01 plants should close US01 period: {body_us_all_per}"
    );
    let (st_us_all_de, _) =
        http_json(addr, "POST", "/api/events", &us_all_plants_acct, Some(&de_period_body)).await;
    assert_eq!(st_us_all_de, 403, "US-01,US-02 actor must still get 403 on DE01 period.closed");

    // 3. Compliance: US-01 plant-only sees ONLY US01 artifacts, gets 403 on DE01 XML.
    let (st_comp, body_comp) =
        http_json(addr, "GET", "/api/compliance/artifacts", &us1_only_admin, None).await;
    assert_eq!(st_comp, 200, "{body_comp}");
    let arts = body_comp["data"]["artifacts"].as_array().unwrap();
    assert_eq!(arts.len(), 1, "must only see US01 compliance record: {arts:?}");
    assert_eq!(arts[0]["company"], "US01");
    let (st_de_xml, _, _) = http_raw(
        addr,
        "GET",
        "/api/compliance/artifact/de-xrechnung-p5/xml",
        &us1_only_admin,
        None,
    )
    .await;
    assert_eq!(st_de_xml, 403, "plant-only US-01 must get 403 on DE01 compliance artifact XML");

    // 4. ETO: US-01 plant-only sees ONLY ETO-US-1 (ZERO DE01, ZERO sibling US-02!).
    let (st_eto, body_eto) =
        http_json(addr, "GET", "/api/eto/projects", &us1_only_admin, None).await;
    assert_eq!(st_eto, 200, "{body_eto}");
    let projs = body_eto["data"]["projects"].as_array().unwrap();
    assert_eq!(projs.len(), 1, "must only see US-01 ETO project: {projs:?}");
    assert_eq!(projs[0]["project"]["id"], "ETO-US-1");

    // 5. Events: DE01 query -> 403; unfiltered -> ZERO DE01 events (even plant: None GL journals!).
    let (st_ev_de, body_ev_de) =
        http_json(addr, "GET", "/api/events?company=DE01", &us1_only_admin, None).await;
    assert_eq!(st_ev_de, 403, "plant-only US-01 must get 403 on /api/events?company=DE01: {body_ev_de}");
    let (st_ev_all, body_ev_all) =
        http_json(addr, "GET", "/api/events", &us1_only_admin, None).await;
    assert_eq!(st_ev_all, 200, "{body_ev_all}");
    let evs = body_ev_all["data"]["events"].as_array().unwrap();
    assert!(
        evs.iter().all(|e| e["company"] == "US01"),
        "plant-only US-01 leaked foreign company event: {evs:?}"
    );

    // 6. Overview: US-01 plant-only sees ONLY US01 & US-01 (ZERO DE01).
    let (st_ov, body_ov) = http_json(addr, "GET", "/api/overview", &us1_only_admin, None).await;
    assert_eq!(st_ov, 200, "{body_ov}");
    let ov_cos = body_ov["data"]["companies"].as_array().unwrap();
    assert_eq!(ov_cos.len(), 1);
    assert_eq!(ov_cos[0]["code"], "US01");
    let ov_plants = body_ov["data"]["plants"].as_array().unwrap();
    assert_eq!(ov_plants.len(), 1);
    assert_eq!(ov_plants[0]["id"], "US-01");
    assert_eq!(body_ov["data"]["eto_projects_count"], 1);
    assert_eq!(body_ov["data"]["compliance"]["total"], 1);

    // 7. Copilot queue & approvals: DE01 company-level (`plant: None`) proposal hidden & 403!
    let (st_q_de, _) =
        http_json(addr, "GET", "/api/copilots/queue?company=DE01", &us1_only_admin, None).await;
    assert_eq!(st_q_de, 403);
    let (st_q_all, body_q_all) =
        http_json(addr, "GET", "/api/copilots/queue", &us1_only_admin, None).await;
    assert_eq!(st_q_all, 200, "{body_q_all}");
    assert_eq!(
        body_q_all["data"]["proposals"].as_array().unwrap().len(),
        0,
        "DE01 company-level proposal must be hidden from US-01 plant-only actor: {body_q_all}"
    );
    for action in ["approve", "reject", "execute"] {
        let (st_act, body_act) = http_json(
            addr,
            "POST",
            &format!("/api/copilots/proposals/{}/{action}", de_prop.id),
            &us1_only_admin,
            Some(&json!({})),
        )
        .await;
        assert_eq!(
            st_act, 403,
            "plant-only US-01 must get 403 on DE01 proposal {action}: {body_act}"
        );
    }

    // 8. Fail-closed 403 for unknown plant (`NONEXISTENT`), prefix-spoofed (`DE-FAKE`),
    //    and contradictory (`Companies: DE01` + `Plants: US-01`) headers across ALL endpoints!
    let approve_de_uri = format!("/api/copilots/proposals/{}/approve", de_prop.id);
    let empty_obj = json!({});
    for bad_hdrs in [&nonexistent_plant[..], &prefix_spoof_plant[..], &disjoint_headers[..]] {
        for (method, uri, payload) in [
            ("GET", "/api/finance/trial-balance?company=DE01", None),
            ("GET", "/api/finance/statements?company=DE01", None),
            ("GET", "/api/finance/consolidation", None),
            ("POST", "/api/events", Some(&de_period_body)),
            ("GET", "/api/compliance/artifacts", None),
            ("GET", "/api/eto/projects", None),
            ("GET", "/api/events?company=DE01", None),
            ("GET", "/api/overview", None),
            ("GET", "/api/copilots/queue", None),
            ("POST", approve_de_uri.as_str(), Some(&empty_obj)),
        ] {
            let (st, body) = http_json(addr, method, uri, bad_hdrs, payload).await;
            assert_eq!(
                st, 403,
                "invalid/unmapped plant headers {bad_hdrs:?} must fail closed with 403 on {method} {uri}: {body}"
            );
        }
    }

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p5_p1_04_overview_suppresses_global_fiscal_year_summary_and_hsm_for_scoped_actors()
{
    use bomcad_server::FiscalYearSummary;

    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    let fake_hsm = tmp.path().join("host_hsm_repo");
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(fake_hsm.join("hardware/ledger")).unwrap();
    fs::write(fake_hsm.join("hardware/ledger/materials.json"), b"{}").unwrap();

    let _store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    let mut snap = make_multi_company_snapshot("RT3-P5-P1-04 Overview Summary Isolation");
    snap.companies.push(CompanyProfile {
        code: CompanyCode::new("MX01"),
        legal_name: "ACME MX SA de CV".into(),
        country_iso2: "MX".into(),
        functional_currency: Currency::MXN,
        tax_id: "ACM200101AB1".into(),
        fiscal_year_start_month: 1,
        erp_origin: ErpOrigin::SapBusinessOne,
    });
    snap.plants.push(PlantProfile {
        id: PlantId::new("MX-01"),
        company: CompanyCode::new("MX01"),
        name: "Monterrey Plant".into(),
        city: "Monterrey".into(),
        country_iso2: "MX".into(),
        calendar_id: "MX-STD".into(),
        default_storage_location: StorageLocation::new("WH01"),
    });
    snap.fiscal_year_summary = Some(FiscalYearSummary {
        months_closed: 12,
        total_events: 999,
        consolidation_currency: "USD".into(),
        consolidation_balanced: true,
        intercompany_eliminations_count: 14,
        compliance_passed: 9,
        compliance_total: 10,
        sap_anomalies_detected: 7,
        cpq_verified_quotes: 5,
        cpq_blocked_clashes: 3,
    });
    fs::write(
        ws.join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(&ws).with_hsm_path(Some(fake_hsm))).unwrap();
    let (addr, task) = spawn_server(state).await;

    // 1. Company-scoped US01 auditor MUST receive fiscal_year_summary == None and HSM unavailable.
    let (st_us_co, res_us_co) = http_json(
        addr,
        "GET",
        "/api/overview",
        &[("X-Bomcad-Role", "auditor"), ("X-Bomcad-Companies", "US01")],
        None,
    )
    .await;
    assert_eq!(st_us_co, 200, "{res_us_co}");
    assert!(
        res_us_co["data"].get("fiscal_year_summary").is_none(),
        "US01-scoped actor must NOT receive global fiscal_year_summary: {res_us_co}"
    );
    assert_eq!(
        res_us_co["data"]["homesodamachine"]["available"], false,
        "US01-scoped actor must NOT receive host HSM availability: {res_us_co}"
    );
    assert!(
        res_us_co["data"]["homesodamachine"].get("path").is_none(),
        "US01-scoped actor must NOT receive host HSM path: {res_us_co}"
    );
    let dump_us = serde_json::to_string(&res_us_co).unwrap();
    assert!(
        !dump_us.contains("host_hsm_repo") && !dump_us.contains("DE01") && !dump_us.contains("MX01"),
        "US01-scoped overview leaked host HSM path or DE01/MX01 data: {dump_us}"
    );

    // 2. Plant-only US-01 auditor MUST also receive fiscal_year_summary == None and HSM unavailable.
    let (st_us_pl, res_us_pl) = http_json(
        addr,
        "GET",
        "/api/overview",
        &[("X-Bomcad-Role", "auditor"), ("X-Bomcad-Plants", "US-01")],
        None,
    )
    .await;
    assert_eq!(st_us_pl, 200, "{res_us_pl}");
    assert!(
        res_us_pl["data"].get("fiscal_year_summary").is_none(),
        "plant-only scoped actor must NOT receive global fiscal_year_summary: {res_us_pl}"
    );
    assert_eq!(res_us_pl["data"]["homesodamachine"]["available"], false);
    assert!(res_us_pl["data"]["homesodamachine"].get("path").is_none());

    // 3. Unscoped admin MUST still receive full global fiscal_year_summary and HSM metadata.
    let (st_admin, res_admin) = http_json(
        addr,
        "GET",
        "/api/overview",
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert_eq!(st_admin, 200, "{res_admin}");
    assert_eq!(res_admin["data"]["fiscal_year_summary"]["total_events"], 999);
    assert_eq!(
        res_admin["data"]["fiscal_year_summary"]["intercompany_eliminations_count"],
        14
    );
    assert_eq!(
        res_admin["data"]["fiscal_year_summary"]["sap_anomalies_detected"],
        7
    );
    assert_eq!(res_admin["data"]["homesodamachine"]["available"], true);
    assert!(
        res_admin["data"]["homesodamachine"]["path"]
            .as_str()
            .is_some_and(|p| p.contains("host_hsm_repo")),
        "unscoped admin must still receive HSM path metadata: {res_admin}"
    );

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p6_p0_01_and_p1_01_02_period_close_immutability_ap_ar_block_and_hsm_scope()
{
    use bomcad_finance::FinanceEngine;
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    let fake_hsm = tmp.path().join("host_hsm_repo");
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(fake_hsm.join("hardware/ledger")).unwrap();
    fs::write(fake_hsm.join("hardware/ledger/materials.json"), b"{}").unwrap();

    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let engine = FinanceEngine::new("test-seed");
    let admin = Actor::system_admin("seed-admin");
    let us01 = CompanyCode::new("US01");

    // Seed a balanced $1,000.00 journal in 2025-01 and hard-close 2025-01 (sealing Checkpoint).
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-2025-01-SEED".into(),
                company: us01.clone(),
                posting_date: d(2025, 1, 10),
                document_date: d(2025, 1, 10),
                period: FiscalPeriod::new(2025, 1).unwrap(),
                reference: "SEED".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: "seed-admin".into(),
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("1000.00"), Currency::USD, "Seed DR"),
                    JournalLine::credit(
                        accounts::COMMON_STOCK,
                        dec("1000.00"),
                        Currency::USD,
                        "Seed CR",
                    ),
                ],
            },
        )
        .unwrap();
    let ckpt = engine
        .close_period(&store, &admin, &us01, FiscalPeriod::new(2025, 1).unwrap())
        .unwrap();
    assert_eq!(ckpt.state_json["total_debits"], "1000.00");

    let snap = make_multi_company_snapshot("RT3-P6 Server Hardening");
    fs::write(
        ws.join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(&ws).with_hsm_path(Some(fake_hsm))).unwrap();
    let (addr, task) = spawn_server(state.clone()).await;

    let acct_us = [
        ("X-Bomcad-Actor", "acct-us"),
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Companies", "US01"),
    ];
    let de_auditor = [
        ("X-Bomcad-Actor", "aud-de"),
        ("X-Bomcad-Role", "auditor"),
        ("X-Bomcad-Companies", "DE01"),
    ];
    let plant_auditor = [
        ("X-Bomcad-Actor", "aud-pl"),
        ("X-Bomcad-Role", "auditor"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1) RT3-P6-P0-01: POST /api/events with period.opened / period.soft_closed / period.closed on
    //    hard-closed 2025-01 MUST fail (400 ClosedPeriod), never reopen the period!
    for ev_type in ["period.opened", "period.soft_closed", "period.closed"] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &acct_us,
            Some(&json!({
                "company": "US01",
                "aggregate_type": "period",
                "aggregate_id": "2025-01",
                "event_type": ev_type,
                "payload": {}
            })),
        )
        .await;
        assert_eq!(
            st, 400,
            "{ev_type} on hard-closed 2025-01 must fail with 400 ClosedPeriod, got {st}: {body}"
        );
    }

    // Backdated $5,000 journal into 2025-01 MUST STILL BE REJECTED; trial balance stays 1000.00!
    let tamper_je = JournalEntry {
        id: "JE-TAMPER-2025-01".into(),
        company: us01.clone(),
        posting_date: d(2025, 1, 15),
        document_date: d(2025, 1, 15),
        period: FiscalPeriod::new(2025, 1).unwrap(),
        reference: "TAMPER".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "acct-us".into(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("5000.00"), Currency::USD, "Tamper DR"),
            JournalLine::credit(
                accounts::COMMON_STOCK,
                dec("5000.00"),
                Currency::USD,
                "Tamper CR",
            ),
        ],
    };
    let (st_je, body_je) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_us,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-TAMPER-2025-01",
            "event_type": "journal.posted",
            "payload": serde_json::to_value(&tamper_je).unwrap()
        })),
    )
    .await;
    assert_eq!(
        st_je, 400,
        "backdated journal into hard-closed 2025-01 must remain rejected: {body_je}"
    );
    let tb = engine
        .trial_balance(&*state.store(), &us01, d(2025, 1, 31))
        .unwrap();
    assert_eq!(tb.total_debits, dec("1000.00"));

    // Closing an open period 2025-02 via POST /api/events delegates to FinanceEngine::close_period
    // and seals a real cryptographic Checkpoint!
    let (st_close2, body_close2) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_us,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "period",
            "aggregate_id": "2025-02",
            "event_type": "period.closed",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(st_close2, 200, "closing open 2025-02 should succeed: {body_close2}");
    let latest_ckpt = state
        .store()
        .latest_checkpoint(&us01)
        .unwrap()
        .expect("POST /api/events period.closed must seal a cryptographic Checkpoint");
    assert_ne!(latest_ckpt.cutoff_event_id, ckpt.cutoff_event_id);
    assert_eq!(latest_ckpt.period, FiscalPeriod::new(2025, 2).unwrap());

    // 2) RT3-P6-P1-01: Raw ap.*/ar.* subledger event injection MUST return 403 FORBIDDEN!
    for (agg, ev) in [
        ("ap", "ap.invoice_posted"),
        ("ap", "ap.payment_posted"),
        ("ap", "ap.credit_note_applied"),
        ("ar", "ar.invoice_posted"),
        ("ar", "ar.receipt_posted"),
        ("ar", "ar.credit_note_applied"),
    ] {
        let (st_sub, body_sub) = http_json(
            addr,
            "POST",
            "/api/events",
            &acct_us,
            Some(&json!({
                "company": "US01",
                "aggregate_type": agg,
                "aggregate_id": format!("POISON-{agg}"),
                "event_type": ev,
                "payload": {}
            })),
        )
        .await;
        assert_eq!(
            st_sub, 403,
            "raw {ev} injection via /api/events must return 403, got {st_sub}: {body_sub}"
        );
    }
    // Confirm FinanceEngine::ap_aging_report and ar_aging_report remain healthy (no DoS).
    assert!(engine.ap_aging_report(&*state.store(), &us01, d(2025, 1, 31)).is_ok());
    assert!(engine.ar_aging_report(&*state.store(), &us01, d(2025, 1, 31)).is_ok());

    // 3) RT3-P6-P1-02: GET /api/procure/homesodamachine (with or without ?refresh=true) MUST
    //    return 403 Forbidden for company-scoped and plant-scoped actors (leaking zero host path).
    for (label, hdrs) in [
        ("company-scoped DE01", &de_auditor[..]),
        ("plant-scoped US-01", &plant_auditor[..]),
    ] {
        for path in [
            "/api/procure/homesodamachine",
            "/api/procure/homesodamachine?refresh=true",
        ] {
            let (st_hsm, body_hsm) = http_json(addr, "GET", path, hdrs, None).await;
            assert_eq!(
                st_hsm, 403,
                "{label} actor on {path} must get 403 Forbidden, got {st_hsm}: {body_hsm}"
            );
            let dump = serde_json::to_string(&body_hsm).unwrap();
            assert!(
                !dump.contains("host_hsm_repo"),
                "{label} actor 403 response must not leak host HSM path: {dump}"
            );
        }
    }

    task.abort();
}

// ============================================================================
// Wave 8 Pass 7 Security Regression Tests (RT2-P7-P0-01, RT3-P7-P0-01, RT3-P7-P0-02)
// ============================================================================

#[tokio::test]
async fn rt2_p7_p0_01_http_compliance_validate_blocks_xxe_doctype_entity_without_leaking_files() {
    let ws = TempDir::new().unwrap();
    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cargo_toml = manifest_dir.join("Cargo.toml");
    assert!(cargo_toml.exists());
    let file_uri = format!("file://{}", cargo_toml.display());

    let xxe_param = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE x [<!ENTITY % f SYSTEM \"{file_uri}\">%f;]><x/>"
    );
    let xxe_gobd = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE DataSet SYSTEM \"gdpdu-01-08-2002.dtd\" [<!ENTITY % f SYSTEM \"{file_uri}\">%f;]><DataSet/>"
    );
    let xxe_acuse = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE Acuse [<!ENTITY % f SYSTEM \"{file_uri}\">%f;]><Acuse/>"
    );

    let auditor = [
        ("X-Bomcad-Actor", "aud-xxe"),
        ("X-Bomcad-Role", "auditor"),
        ("X-Bomcad-Companies", "US01"),
    ];

    for (label, jur, fmt, fname, content) in [
        ("DE UBL", "DE", "XRechnung-3.0", "inv.xml", xxe_param.as_str()),
        ("DE GoBD", "DE", "GoBD-index", "index.xml", xxe_gobd.as_str()),
        ("FR Factur-X", "FR", "Factur-X-EN16931", "fr.xml", xxe_param.as_str()),
        ("IT FatturaPA", "IT", "FatturaPA-1.2.2", "it.xml", xxe_param.as_str()),
        ("MX CFDI", "MX", "CFDI-4.0", "mx.xml", xxe_param.as_str()),
        ("MX Acuse", "MX", "SAT-Acuse", "acuse.xml", xxe_acuse.as_str()),
        ("BR NF-e", "BR", "BR-NFe-4.00", "br.xml", xxe_param.as_str()),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/compliance/validate",
            &auditor,
            Some(&json!({
                "jurisdiction": jur,
                "format": fmt,
                "filename": fname,
                "content": content,
            })),
        )
        .await;
        assert_eq!(st, 200, "{label} validate response: {body}");
        assert_eq!(body["data"]["report"]["valid"], false, "{label} MUST reject XXE");
        let dump = serde_json::to_string(&body).unwrap();
        assert!(
            dump.contains("[XML-Security]"),
            "{label} expected [XML-Security] error in response: {dump}"
        );
        assert!(
            !dump.contains("[package]") && !dump.contains("bomcad-server"),
            "{label} LEAKED local Cargo.toml contents over HTTP: {dump}"
        );
    }

    task.abort();
}

#[tokio::test]
async fn rt3_p7_p0_01_and_02_block_raw_domain_events_and_enforce_replay_tenant_isolation() {
    use bomcad_erp_core::{EventEnvelope, PartId, PlantId, Qty, Revision, SerialNo, Unit};
    use bomcad_mes::{MesEngine, MesStation, OperationGate};
    use bomcad_ops::{RoutingId, WorkOrder, WorkOrderId, WorkOrderStatus};
    use bomcad_procure::{PoLine, PurchaseOrder};
    use bomcad_quality::{Disposition, NcrId, NcrSeverity, QualityEngine};

    let ws = TempDir::new().unwrap();
    fs::create_dir_all(ws.path().join("ledger/events")).unwrap();
    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let admin = Actor::system_admin("seed-admin");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");

    // Seed a real US-02 PO in US01 to verify Buyer in US-01 cannot hijack or wipe it.
    let mut po_us02 = PurchaseOrder::draft(
        "PO-US02-001",
        us01.clone(),
        PlantId::new("US-02"),
        bomcad_erp_core::VendorId::new("V-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("MOTOR-1"),
            description: "Motor".into(),
            ordered_qty: Decimal::from(10),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 30)),
        }],
        &admin,
        &*state.store(),
        "test",
    )
    .unwrap();
    po_us02.approve(&admin, &*state.store(), "test").unwrap();

    // Seed a DE01 MES work order + station + NCR lock.
    let wo_de = {
        let mut mes = MesEngine::new("seed-mes");
        mes.register_station(
            &*state.store(),
            &admin,
            MesStation::new("STN-DE-P7", "DE01", "DE-01", "WC-DE-P7", "DE Cell", false),
        )
        .unwrap();
        let wo_de = WorkOrder {
            id: WorkOrderId::new("WO-DE-2026-P7"),
            company: de01.clone(),
            plant: PlantId::new("DE-01"),
            part_id: PartId::new("PACK-DE"),
            revision: Revision::new("A"),
            routing_id: RoutingId::new("RTG-DE-P7"),
            planned_qty: Qty::each(1),
            completed_qty: Decimal::ZERO,
            scrapped_qty: Decimal::ZERO,
            currency: Currency::EUR,
            functional_currency: Currency::EUR,
            fx_rate: Decimal::ONE,
            standard_unit_cost: dec("400.00"),
            status: WorkOrderStatus::Released,
            wbs_id: None,
            planned_start: d(2026, 6, 1),
            planned_due: d(2026, 6, 30),
            actual_start: None,
            actual_finish: None,
            git_commit: None,
            reservations: vec![],
            confirmations: vec![],
            wip_material_cost: Decimal::ZERO,
            wip_labor_cost: Decimal::ZERO,
            wip_machine_cost: Decimal::ZERO,
            wip_scrapped_cost: Decimal::ZERO,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        };
        mes.register_work_order(&*state.store(), &admin, wo_de.clone(), None)
            .unwrap();
        wo_de
    };

    let (addr, task) = spawn_server(state.clone()).await;

    let buyer_us01 = [
        ("X-Bomcad-Actor", "buyer-us01"),
        ("X-Bomcad-Role", "buyer"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let admin_us01 = [
        ("X-Bomcad-Actor", "admin-us01"),
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1. RT3-P7-P0-01: Role::Buyer MUST get HTTP 403 for ANY raw po.* event via POST /api/events.
    for ev_type in [
        "po.drafted",
        "po.approved",
        "po.received",
        "po.invoice_matched",
        "po.closed",
        "po.cancelled",
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &buyer_us01,
            Some(&json!({
                "company": "US01",
                "plant": "US-01",
                "aggregate_type": "po",
                "aggregate_id": "PO-US02-001",
                "event_type": ev_type,
                "payload": {}
            })),
        )
        .await;
        assert_eq!(
            st, 403,
            "Buyer raw {ev_type} via POST /api/events MUST return 403, got {st}: {body}"
        );
    }

    // 2. RT3-P7-P0-02: Scoped Role::Admin MUST get HTTP 403 for raw mes.*/wms.*/pm.*/qm.*/ncr.*/capa.*/field.*/sales_order.*/so.* events.
    for (agg, ev_type) in [
        ("mes", "mes.mrb_gate_unlocked"),
        ("mes", "mes.mrb_gate_rejected"),
        ("mes", "mes.qa_passed"),
        ("wms", "wms.bin_created"),
        ("pm", "pm.work_order_created"),
        ("qm", "qm.inspection_recorded"),
        ("ncr", "ncr.dispositioned"),
        ("capa", "capa.closed"),
        ("field", "field.part_replaced"),
        ("field", "field.asset_registered"),
        ("sales_order", "sales_order.odata_created"),
        ("so", "so.created"),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &admin_us01,
            Some(&json!({
                "company": "US01",
                "plant": "US-01",
                "aggregate_type": agg,
                "aggregate_id": format!("FORGED-{agg}"),
                "event_type": ev_type,
                "payload": {}
            })),
        )
        .await;
        assert_eq!(
            st, 403,
            "Scoped Admin raw {ev_type} via POST /api/events MUST return 403, got {st}: {body}"
        );
    }

    // 3. Defense-in-depth replay tests: directly inject forged cross-plant / cross-company events
    //    into EventStore and verify every replay consumer ignores them!
    // 3a. PO replay ignores duplicate `po.drafted` and cross-plant `po.cancelled` from US-01.
    let mut forged_po = po_us02.clone();
    forged_po.status = bomcad_procure::PoStatus::Draft;
    state
        .store()
        .append(&[
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::new("US-02")),
                "rogue",
                "test",
                "po",
                "PO-US02-001",
                "po.drafted",
                serde_json::to_value(&forged_po).unwrap(),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::new("US-01")),
                "rogue-us01",
                "test",
                "po",
                "PO-US02-001",
                "po.cancelled",
                json!({ "cancelled_by": "rogue-us01", "reason": "cross-plant hijack" }),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::new("US-01")),
                "rogue-us01",
                "test",
                "po",
                "PO-US02-001",
                "po.cancelled",
                json!({ "malformed": true }),
            ),
        ])
        .unwrap();
    let replayed_po =
        PurchaseOrder::replay_from_store_for_company(&*state.store(), &us01, "PO-US02-001")
            .unwrap();
    assert_eq!(
        replayed_po.status,
        bomcad_procure::PoStatus::Approved,
        "duplicate po.drafted and cross-plant po.cancelled must be ignored on replay"
    );

    // 3b & 3c. QualityEngine and MesEngine replay ignore US01 cross-company NCR disposition
    //          and MRB gate unlock targeting DE01 work order WO-DE-2026-P7 / NCR-DE-ISO-1.
    let mut qe = QualityEngine::new("seed-qe");
    let ncr_de = qe
        .open_ncr(
            &*state.store(),
            &admin,
            bomcad_quality::OpenNcrInput {
                id: NcrId::new("NCR-DE-ISO-1"),
                company: de01.clone(),
                plant: PlantId::new("DE-01"),
                inspection_record_id: None,
                part_id: PartId::new("PACK-DE"),
                revision: Revision::new("A"),
                lot_id: None,
                serial_no: Some(SerialNo::new("SN-DE-P7")),
                affected_qty: Qty::each(1),
                unit_cost: dec("100.00"),
                currency: Currency::EUR,
                source_inventory_account: bomcad_erp_core::accounts::INVENTORY_RAW.into(),
                severity: NcrSeverity::Major,
                description: "Crack".into(),
                defect_codes: vec!["DEF-1".into()],
                opened_at: d(2026, 6, 1),
                wbs_id: None,
            },
        )
        .unwrap();
    let de_key = bomcad_mes::ExecutionKey {
        work_order_id: WorkOrderId::new("WO-DE-2026-P7"),
        parent_serial: Some(SerialNo::new("SN-DE-P7")),
        routing_step_seq: 10,
    };
    let quarantine_intent = bomcad_mes::QuarantineMovementIntent::for_ncr(
        &wo_de,
        10,
        StorageLocation::new("MAIN"),
        &ncr_de.ncr,
        "Out of spec".into(),
        d(2026, 6, 1),
    );
    state
        .store()
        .append(&[
            EventEnvelope::new(
                de01.clone(),
                Some(PlantId::new("DE-01")),
                "de-qa",
                "test",
                "mes",
                "WO-DE-2026-P7",
                "mes.qa_failed_ncr_locked",
                json!({
                    "key": de_key,
                    "station_id": "STN-DE-P7",
                    "inspection_record_id": "INSP-DE-P7",
                    "ncr_id": "NCR-DE-ISO-1",
                    "gate": { "blocked_by_ncr": "NCR-DE-ISO-1" },
                    "quarantine_intent": quarantine_intent,
                    "measured_at": "2026-06-01T10:00:00Z",
                    "pre_lock_status": null,
                    "updated_execution": null
                }),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::new("US-01")),
                "rogue-us-admin",
                "test",
                "mes",
                "forged-mrb",
                "mes.mrb_gate_unlocked",
                json!({
                    "key": de_key,
                    "ncr_id": "NCR-DE-ISO-1",
                    "disposition": "use_as_is",
                    "gate": OperationGate::UnlockedByMrb {
                        ncr_id: NcrId::new("NCR-DE-ISO-1"),
                        disposition: Disposition::UseAsIs,
                        decided_by: "rogue-us-admin".into(),
                        rework_routing_id: None,
                    },
                    "unlocked_at": "2026-06-01T12:00:00Z"
                }),
            ),
        ])
        .unwrap();
    let mut replayed_mes = MesEngine::new("verify-mes");
    replayed_mes.replay_from_store(&*state.store(), None).unwrap();
    assert!(
        matches!(
            replayed_mes.gates().get(&de_key),
            Some(OperationGate::BlockedByNcr(_))
        ),
        "US01 mes.mrb_gate_unlocked MUST NOT unlock DE01 NCR gate, got {:?}",
        replayed_mes.gates().get(&de_key)
    );
    state
        .store()
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(PlantId::new("US-01")),
            "rogue-us-admin",
            "test",
            "ncr",
            "NCR-DE-ISO-1",
            "ncr.dispositioned",
            json!({
                "ncr_id": "NCR-DE-ISO-1",
                "decision": bomcad_quality::DispositionDecision {
                    disposition: Disposition::UseAsIs,
                    decided_by: "rogue-us-admin".into(),
                    decided_at: d(2026, 6, 2),
                    rationale: "cross-company tamper".into(),
                    concession_approver: None,
                    rework_routing_id: None,
                    vendor_rma_ref: None,
                    financial_impact: None,
                },
                "journal_entry_id": null
            }),
        )])
        .unwrap();
    let mut replayed_qe = QualityEngine::new("verify-qe");
    replayed_qe.replay_from_store(&*state.store(), None).unwrap();
    let ncr = replayed_qe.ncr(&NcrId::new("NCR-DE-ISO-1")).unwrap();
    assert_eq!(
        ncr.status,
        bomcad_quality::NcrStatus::Open,
        "US01 ncr.dispositioned MUST NOT modify DE01 NCR"
    );

    // 3d. OData sales_order hydration keeps legitimate DE01 order and ignores forged DE01 order
    //     carrying a US01 envelope.
    state
        .store()
        .append(&[
            EventEnvelope::new(
                de01.clone(),
                Some(PlantId::new("DE-01")),
                "de-sales",
                "test",
                "sales_order",
                "SO-DE-LEGIT-P7",
                "sales_order.odata_created",
                json!({
                    "SalesOrder": "SO-DE-LEGIT-P7",
                    "SalesOrderType": "OR",
                    "SalesOrganization": "DE01",
                    "SoldToParty": "CUST-DE-1",
                    "PurchaseOrderByCustomer": "LEGIT",
                    "TransactionCurrency": "EUR",
                    "TotalNetAmount": "1200.00",
                    "OverallSDProcessStatus": "A",
                    "Plant": "DE-01",
                    "to_Item": []
                }),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::new("US-01")),
                "rogue-us-admin",
                "test",
                "sales_order",
                "SO-DE-FORGED-P7",
                "sales_order.odata_created",
                json!({
                    "SalesOrder": "SO-DE-FORGED-P7",
                    "SalesOrderType": "OR",
                    "SalesOrganization": "DE01",
                    "SoldToParty": "CUST-DE-1",
                    "PurchaseOrderByCustomer": "FORGED",
                    "TransactionCurrency": "EUR",
                    "TotalNetAmount": "9999.00",
                    "OverallSDProcessStatus": "A",
                    "Plant": "DE-01",
                    "to_Item": []
                }),
            ),
        ])
        .unwrap();
    // 3e. Field asset hydration ignores cross-company `field.part_replaced` targeting a DE01 asset.
    let de_asset_seed = bomcad_field::InstalledAsset {
        asset_id: "ASSET-DE-P7".into(),
        serial_no: SerialNo::new("SN-DE-ASSET-P7"),
        part_id: PartId::new("PACK-DE"),
        revision: Revision::new("A"),
        description: "DE Pack".into(),
        company: de01.clone(),
        plant: PlantId::new("DE-01"),
        customer_id: bomcad_erp_core::CustomerId::new("CUST-DE-1"),
        sales_order_id: None,
        wbs_id: None,
        site_location: bomcad_field::SiteLocation {
            site_name: "Munich Plant".into(),
            street: "Industriestr 1".into(),
            city: "Munich".into(),
            state: "BY".into(),
            country_iso2: "DE".into(),
            postal_code: "80331".into(),
            coordinates: None,
            operating_environment: None,
        },
        ship_date: d(2026, 6, 1),
        warranty_end: d(2028, 6, 1),
        status: bomcad_field::AssetStatus::InService,
        git_commit: "deadbeef".into(),
        assembly_3d_path: "pack.mesh".into(),
        as_built_bom: vec![bomcad_field::AsBuiltComponent::new(
            "pack/cell_01",
            vec!["cell_01".into()],
            "CELL-ORIG",
            "A",
            "Original Cell",
            Qty::each(1),
        )],
        certificates: vec![],
        service_history: vec![],
    };
    let forged_swap = bomcad_field::ServiceRecord {
        service_id: "SRV-FORGED-P7".into(),
        service_date: d(2026, 6, 2),
        technician: "rogue-us-admin".into(),
        action: bomcad_field::ServiceAction::PartReplaced,
        picked_solid_or_part: None,
        node_id: Some("pack/cell_01".into()),
        old_part_id: Some(PartId::new("CELL-ORIG")),
        new_part_id: Some(PartId::new("CELL-TAMPERED")),
        new_revision: Some(Revision::new("Z")),
        installed_lot_id: None,
        installed_serial_no: None,
        firmware_version: None,
        calibration_cert: None,
        quote_id: None,
        notes: "cross-company forged swap".into(),
    };
    state
        .store()
        .append(&[
            EventEnvelope::new(
                de01.clone(),
                Some(PlantId::new("DE-01")),
                "de-field",
                "test",
                "field",
                "SN-DE-ASSET-P7",
                "field.asset_registered",
                serde_json::to_value(&de_asset_seed).unwrap(),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::new("US-01")),
                "rogue-us-admin",
                "test",
                "field",
                "SN-DE-ASSET-P7",
                "field.part_replaced",
                serde_json::to_value(&forged_swap).unwrap(),
            ),
        ])
        .unwrap();
    let reopened = AppState::open(ServerConfig::new(ws.path())).unwrap();
    assert_eq!(
        reopened.inner.odata_dataset.sales_order_count(),
        1,
        "only the legitimate DE01 OData sales order should hydrate; forged US01->DE01 order MUST be ignored"
    );
    let de_asset = reopened
        .inner
        .field_assets
        .read()
        .unwrap()
        .iter()
        .find(|a| a.serial_no.as_str() == "SN-DE-ASSET-P7")
        .cloned()
        .expect("DE01 field asset should hydrate cleanly");
    assert!(
        de_asset.service_history.is_empty(),
        "US01 field.part_replaced MUST NOT mutate DE01 field asset, got {:?}",
        de_asset.service_history
    );
    assert_eq!(
        de_asset.as_built_bom[0].part_id.as_str(),
        "CELL-ORIG",
        "US01 field.part_replaced MUST NOT overwrite DE01 as-built BOM"
    );

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p9_p0_01_blocks_raw_wo_eco_wbs_vendor_master_catalog_event_injection() {
    let ws = TempDir::new().unwrap();
    let state = AppState::open(ServerConfig::new(ws.path())).unwrap();
    let (addr, task) = spawn_server(state).await;

    let planner_us01 = [
        ("X-Bomcad-Actor", "planner-us01"),
        ("X-Bomcad-Role", "planner"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let eng_us01 = [
        ("X-Bomcad-Actor", "eng-us01"),
        ("X-Bomcad-Role", "engineer"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let buyer_us01 = [
        ("X-Bomcad-Actor", "buyer-us01"),
        ("X-Bomcad-Role", "buyer"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let admin_us01 = [
        ("X-Bomcad-Actor", "admin-us01"),
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    for (hdrs, agg, id, ev_type) in [
        (&planner_us01[..], "wo", "WO-US02-001", "wo.created"),
        (&planner_us01[..], "wo", "WO-US02-001", "wo.kitted"),
        (&planner_us01[..], "wo", "WO-US02-001", "wo.completed"),
        (&planner_us01[..], "wo", "WO-US02-001", "wo.closed"),
        (&planner_us01[..], "routing", "RTG-US02", "routing.updated"),
        (&eng_us01[..], "eco", "ECO-US02-001", "eco.approved"),
        (&eng_us01[..], "eco", "ECO-US02-001", "eco.implemented"),
        (&admin_us01[..], "wbs", "WBS-DE-001", "wbs.created"),
        (&buyer_us01[..], "vendor", "V-001", "vendor.upserted"),
        (&buyer_us01[..], "vendor", "PIR-001", "pir.upserted"),
        (&buyer_us01[..], "rfq", "RFQ-001", "rfq.created"),
        (&admin_us01[..], "invoice", "INV-001", "invoice.posted"),
        (&buyer_us01[..], "master", "customer:CUST-1", "master.customer_upserted"),
        (&admin_us01[..], "master", "price_list:PL-1", "master.price_list_upserted"),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            hdrs,
            Some(&json!({
                "company": "US01",
                "plant": "US-01",
                "aggregate_type": agg,
                "aggregate_id": id,
                "event_type": ev_type,
                "payload": {}
            })),
        )
        .await;
        assert_eq!(
            st, 403,
            "raw {agg}/{ev_type} injection via POST /api/events MUST return 403, got {st}: {body}"
        );
    }

    // Benign admin telemetry (master.part_created) used by SSE tests remains permitted.
    let (st_ok, body_ok) = http_json(
        addr,
        "POST",
        "/api/events",
        &admin_us01,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "master",
            "aggregate_id": "part:VT-TELEM-01",
            "event_type": "master.part_created",
            "payload": { "part_id": "VT-TELEM-01" }
        })),
    )
    .await;
    assert_eq!(st_ok, 200, "benign master.part_created telemetry must still return 200: {body_ok}");

    task.abort();
}

#[tokio::test]
async fn regression_rt3_p10_p1_01_multi_plant_odata_sales_order_persists_across_restart() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("state")).unwrap();
    let _store = SqliteWalServerStore::open(tmp.path().join("server.sqlite")).unwrap();

    // Workspace where US01 owns BOTH US-01 and US-02, while DE01 owns DE-01.
    let mut snap = make_multi_company_snapshot("RT3 P10 Multi-Plant OData SO Persistence");
    if !snap.plants.iter().any(|p| p.id == PlantId::new("US-02")) {
        let mut us02 = snap
            .plants
            .iter()
            .find(|p| p.id == PlantId::new("US-01"))
            .cloned()
            .unwrap();
        us02.id = PlantId::new("US-02");
        us02.name = "US Plant 2".into();
        snap.plants.push(us02);
    }
    fs::write(
        tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snap).unwrap(),
    )
    .unwrap();

    let state1 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr1, task1) = spawn_server(state1).await;
    let multi_plant_hdrs = [
        ("X-Bomcad-Role", "sales"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01,US-02"),
    ];

    // 1. Cross-company item ProductionPlant (DE-01 under US01 SalesOrganization) MUST be rejected on POST.
    let (st_bad_co, _) = http_json(
        addr1,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[("X-Bomcad-Role", "admin")],
        Some(&json!({
            "SalesOrder": "SO-CROSS-CO-ITEM",
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-1",
            "TransactionCurrency": "USD",
            "Plant": "US-01",
            "to_Item": [{
                "Material": "P1",
                "RequestedQuantity": "1",
                "UnitPrice": "100.00",
                "ProductionPlant": "DE-01"
            }]
        })),
    )
    .await;
    assert_eq!(st_bad_co, 400, "cross-company item ProductionPlant must be rejected with 400");

    // 2. Valid multi-plant US01 Sales Order (header US-01, lines in US-01 and US-02) returns 201.
    let (st_post, res_post) = http_json(
        addr1,
        "POST",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &multi_plant_hdrs,
        Some(&json!({
            "SalesOrder": "SO-MULTI-01",
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-1",
            "TransactionCurrency": "USD",
            "Plant": "US-01",
            "to_Item": [
                {
                    "Material": "P1",
                    "RequestedQuantity": "1",
                    "UnitPrice": "100.00",
                    "ProductionPlant": "US-01"
                },
                {
                    "Material": "P2",
                    "RequestedQuantity": "2",
                    "UnitPrice": "50.00",
                    "ProductionPlant": "US-02"
                }
            ]
        })),
    )
    .await;
    assert_eq!(st_post, 201, "multi-plant POST A_SalesOrder failed: {res_post}");
    assert_eq!(res_post["SalesOrder"], "SO-MULTI-01");
    assert_eq!(res_post["TotalNetAmount"], "200.00");

    task1.abort();

    // 3. Restart server -> SO-MULTI-01 with both US-01 and US-02 items MUST survive replay!
    let state2 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let (addr2, task2) = spawn_server(state2).await;

    let (st_get, res_get) = http_json(
        addr2,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder(%27SO-MULTI-01%27)?$expand=to_Item",
        &multi_plant_hdrs,
        None,
    )
    .await;
    assert_eq!(
        st_get, 200,
        "multi-plant OData Sales Order must survive server restart replay: {res_get}"
    );
    assert_eq!(res_get["SalesOrder"], "SO-MULTI-01");
    assert_eq!(res_get["TotalNetAmount"], "200.00");
    let items = res_get["to_Item"].as_array().expect("to_Item array");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["ProductionPlant"], "US-01");
    assert_eq!(items[1]["ProductionPlant"], "US-02");

    task2.abort();
}
