//! Wave 10 Deep SAP Interactive Transactions & Material Master 360° integration tests.
//!
//! Exercises all 9 live Phase 3 endpoints against a full 3-entity VoltTrack workspace (`US01` USD,
//! `DE01` EUR, `MX01` MXN) with 12 closed FY2026 periods (`OB52`), live `StockLedger`, live
//! `FinanceEngine`, live `MrpInput`, real 3D `.mesh` + `parts.json`, and live SAP S/4 + B1
//! shadow-diff audit anomalies — verifying RBAC `403`, `OB52` closed-period `422`, unbalanced
//! `422`, double-reversal `409`, SSE broadcasts, and exact `0.00` Subledger == GL reconciliation.

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use bomcad_configurator::{ConfigurationInput, ConfiguredQuoteEngine, volttrack_family};
use bomcad_erp_core::{
    AccountCode, Actor, BusinessCalendar, CompanyCode, CompanyProfile, Currency, CustomerId,
    ErpOrigin, EventStore, FiscalPeriod, FxTable, InvoiceKind, JournalEntry, JournalLine, PartId,
    PartyTaxInfo, PlantId, PlantProfile, Qty, Revision, SqliteWalServerStore, StorageLocation,
    TaxInvoice, TaxInvoiceLine, Unit, VendorId, WbsId, accounts,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
    ValuationMethod,
};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    ScheduledReceipt, SupplySource,
};
use bomcad_ops::{
    ComponentReservation, Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId,
    WorkCenterKind, WorkOrder, WorkOrderId, WorkOrderStatus,
};
use bomcad_procure::{PoLine, PurchaseOrder, Vendor};
use bomcad_sales::{SalesOrder, SalesOrderLine, TransferLane};
use bomcad_sap_bridge::{
    B1Extract, MaraRow, MarcRow, MardRow, OitmRow, OrdrRow, Rdr1Row, S4Extract,
    SapLandscapeSnapshot, federate_and_audit,
};
use bomcad_server::{
    AppState, ErpStateSnapshot, FiscalYearSummary, FxRateList, ServerConfig, serve_on_listener,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

async fn spawn_server(state: AppState) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = serve_on_listener(listener, state).await;
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    addr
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
        .expect("HTTP separator");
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
    let (status, _ct, bytes) = http_raw(addr, method, path, headers, body_str.as_deref()).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from {method} {path} (status {status}): {e}\nbody={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

/// Generates a full live 3-entity VoltTrack workspace (`US01`, `DE01`, `MX01`) with:
/// - 12 closed FY2026 periods (`2026-01`..`2026-12`) + open `2027-01`
/// - Reconciled live `StockLedger` positions across all 3 entities (`0.00` variance)
/// - Multi-currency balanced `FinanceEngine` journals + open foreign-currency AR item (`FAGL_FCV`)
/// - Real `FxTable` with Jan..Dec FX drift (`EUR/USD`, `USD/MXN`, `EUR/MXN`)
/// - Real multi-level `MrpInput`, `WorkCenter`s, `Routing`s, `WorkOrder`s, `PurchaseOrder`s, `SalesOrder`s
/// - Real watertight `.mesh` file (`cad/vt-mcr-valid.mesh`) + `parts.json`
/// - Real `bomcad-sap-bridge` shadow-diff audit report referencing VoltTrack parts
fn build_volttrack_phase3_workspace(root: &Path) {
    fs::create_dir_all(root.join("state")).unwrap();
    fs::create_dir_all(root.join("cad")).unwrap();

    let store = SqliteWalServerStore::open(root.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("volttrack-controller");

    let companies = vec![
        CompanyProfile {
            code: CompanyCode::from("US01"),
            legal_name: "VoltTrack Motion Systems Inc.".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "47-4829104".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::from("DE01"),
            legal_name: "VoltTrack Motion Systems GmbH".into(),
            country_iso2: "DE".into(),
            functional_currency: Currency::EUR,
            tax_id: "DE812345678".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::from("MX01"),
            legal_name: "VoltTrack Motion Systems de Mexico S.A. de C.V.".into(),
            country_iso2: "MX".into(),
            functional_currency: Currency::MXN,
            tax_id: "VTM200101AB1".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapBusinessOne,
        },
    ];

    let plants = vec![
        PlantProfile {
            id: PlantId::from("US-01"),
            company: CompanyCode::from("US01"),
            name: "Omaha Heavy Reel & ETO Crane Plant".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
        PlantProfile {
            id: PlantId::from("DE-01"),
            company: CompanyCode::from("DE01"),
            name: "Weil am Rhein Master Engineering & Rail HQ".into(),
            city: "Weil am Rhein".into(),
            country_iso2: "DE".into(),
            calendar_id: "DE-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
        PlantProfile {
            id: PlantId::from("MX-01"),
            company: CompanyCode::from("MX01"),
            name: "Monterrey Festoon & Harness Subsidiary (SAP B1)".into(),
            city: "Monterrey".into(),
            country_iso2: "MX".into(),
            calendar_id: "MX-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
    ];

    // 1. 12-month FX Table with realistic drift from Jan to Dec 2026
    let mut fx = FxTable::new();
    let mut fx_rates_vec = Vec::new();
    let monthly_fx = [
        (1u32, "1.0800", "17.2000"),
        (3, "1.0950", "17.7000"),
        (6, "1.1080", "18.1500"),
        (9, "1.1180", "18.4500"),
        (12, "1.1250", "18.6000"),
    ];
    for (m, eur_usd_s, usd_mxn_s) in monthly_fx {
        let eur_usd = dec(eur_usd_s);
        let usd_mxn = dec(usd_mxn_s);
        let eur_mxn = (eur_usd * usd_mxn).round_dp(6);
        let dt = if m == 12 { d(2026, 12, 31) } else { d(2026, m, 1) };
        fx.add_rate(Currency::EUR, Currency::USD, eur_usd, dt, "ECB").unwrap();
        fx.add_rate(Currency::USD, Currency::MXN, usd_mxn, dt, "BANXICO").unwrap();
        fx.add_rate(Currency::EUR, Currency::MXN, eur_mxn, dt, "ECB-CROSS").unwrap();
        fx_rates_vec.push(bomcad_erp_core::FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: eur_usd,
            as_of: dt,
            source: "ECB".into(),
        });
        fx_rates_vec.push(bomcad_erp_core::FxRate {
            from: Currency::USD,
            to: Currency::MXN,
            rate: usd_mxn,
            as_of: dt,
            source: "BANXICO".into(),
        });
        fx_rates_vec.push(bomcad_erp_core::FxRate {
            from: Currency::EUR,
            to: Currency::MXN,
            rate: eur_mxn,
            as_of: dt,
            source: "ECB-CROSS".into(),
        });
    }

    // 2. Unified 3-company LedgerPolicy + live StockLedger movements (0.00 variance)
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer("phase3-test-sim")
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);
    policy.fx_table = fx.clone();
    for (pid, unit, cls, method) in [
        ("VT-MCR-600-ATEX", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::Fifo),
        ("VT-MOTOR-IEC100", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-DRUM-600", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-CABLE-400V", Unit::M, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-SLIPRING-8P", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-CR-4P-400A", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-CU-BUSBAR", Unit::M, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-BRUSH-V4", Unit::Ea, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-FESTOON-TROLLEY", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
    ] {
        policy.register_part(PartValuationConfig::new(pid, unit, method, cls, Currency::USD));
    }

    let receipts = [
        ("US01", "US-01", "FG01", "VT-MCR-600-ATEX", dec("6"), Unit::Ea, dec("3800.00"), d(2026, 2, 10), "PO-US-2026-001"),
        ("US01", "US-01", "RAW1", "VT-MOTOR-IEC100", dec("25"), Unit::Ea, dec("1180.00"), d(2026, 2, 12), "PO-US-2026-002"),
        ("US01", "US-01", "RAW1", "VT-DRUM-600", dec("10"), Unit::Ea, dec("490.00"), d(2026, 2, 14), "PO-US-2026-003"),
        ("US01", "US-01", "RAW1", "VT-CABLE-400V", dec("400"), Unit::M, dec("19.50"), d(2026, 2, 15), "PO-US-2026-004"),
        ("DE01", "DE-01", "FG01", "VT-SLIPRING-8P", dec("12"), Unit::Ea, dec("520.00"), d(2026, 3, 4), "PO-DE-2026-001"),
        ("DE01", "DE-01", "RAW1", "VT-CU-BUSBAR", dec("120"), Unit::M, dec("38.00"), d(2026, 3, 5), "PO-DE-2026-002"),
        ("DE01", "DE-01", "RAW1", "VT-BRUSH-V4", dec("150"), Unit::Ea, dec("23.50"), d(2026, 3, 6), "PO-DE-2026-003"),
        ("DE01", "DE-01", "FG01", "VT-MOTOR-IEC100", dec("18"), Unit::Ea, dec("1080.00"), d(2026, 3, 8), "PO-DE-2026-004"),
        ("MX01", "MX-01", "FG01", "VT-FESTOON-TROLLEY", dec("15"), Unit::Ea, dec("4500.00"), d(2026, 4, 2), "PO-MX-2026-001"),
        ("MX01", "MX-01", "RAW1", "VT-MOTOR-IEC100", dec("2"), Unit::Ea, dec("21000.00"), d(2026, 4, 3), "PO-MX-2026-002"),
    ];
    for (co, pl, sloc, part, qty, unit, uc, dt, po_ref) in receipts {
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(co, pl, sloc, part, Qty::new(qty, unit), uc, dt, po_ref),
        )
        .unwrap();
    }

    // 3. Live balanced FinanceEngine journals across US01, DE01, MX01 (with WBS + open foreign AR for FAGL_FCV)
    let fin = FinanceEngine::new("phase3-test-sim");

    let je_us = JournalEntry {
        id: "JE-US-2026-001".into(),
        company: CompanyCode::from("US01"),
        posting_date: d(2026, 3, 15),
        document_date: d(2026, 3, 15),
        period: FiscalPeriod::new(2026, 3).unwrap(),
        reference: "INV-US-2026-001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("48000.00"), Currency::USD, "Customer receipt Omaha")
                .with_wbs(Some(WbsId::new("WBS-CRANE-2026.20"))),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec("48000.00"), Currency::USD, "Motorized Reel revenue")
                .with_wbs(Some(WbsId::new("WBS-CRANE-2026.20"))),
        ],
    };
    fin.post_journal(&store, &admin, je_us).unwrap();

    let je_de = JournalEntry {
        id: "JE-DE-2026-001".into(),
        company: CompanyCode::from("DE01"),
        posting_date: d(2026, 4, 10),
        document_date: d(2026, 4, 10),
        period: FiscalPeriod::new(2026, 4).unwrap(),
        reference: "INV-DE-2026-001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("32000.00"), Currency::EUR, "EU customer receipt"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec("32000.00"), Currency::EUR, "Conductor Rail revenue"),
        ],
    };
    fin.post_journal(&store, &admin, je_de).unwrap();

    // Post an open foreign-currency USD AR invoice in MX01 (functional MXN) on 2026-03-10 at 17.70 MXN/USD
    // so FAGL_FCV preview revalues it at 2026-12-31 closing rate 18.60 MXN/USD -> positive unrealized FX gain (6110)!
    let mx_export_invoice = TaxInvoice {
        invoice_id: "AR-MX-EXPORT-USD-01".into(),
        company: CompanyCode::from("MX01"),
        series: "EX".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 3, 10).and_hms_opt(12, 0, 0).unwrap().and_utc(),
        due_date: d(2026, 4, 9),
        currency: Currency::USD,
        fx_rate_to_functional: dec("17.70"),
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Mexico S.A. de C.V.".into(),
            tax_id: "VTM200101AB1".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Av. Industrial 200".into(),
            tax_regime: Some("601".into()),
            email: Some("facturacion@volttrack.mx".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "US Port Logistics Corp".into(),
            tax_id: "88-1234567".into(),
            country_iso2: "US".into(),
            postal_code: "77001".into(),
            state: "TX".into(),
            city: "Houston".into(),
            street: "100 Harbor Way".into(),
            tax_regime: None,
            email: Some("ap@usport.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "PPD".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G01".into()),
        export_code: Some("02".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("VT-MCR-600"),
            description: "VoltTrack 600A Modular Conductor Rail".into(),
            quantity: dec("10"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            line_total: dec("10000.00"),
            commodity_code: Some("26121600".into()),
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec("10000.00"),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: dec("10000.00"),
        reference_po: None,
        reference_so: Some("SO-MX-EXPORT-01".into()),
        wbs_id: None,
        partner_company: None,
    };
    fin.post_ar_invoice(
        &store,
        &admin,
        &mx_export_invoice,
        Currency::MXN,
        Some(AccountCode::from(accounts::PRODUCT_REVENUE)),
    )
    .unwrap();

    // 4. Close ALL 12 FY2026 periods (OB52) across US01, DE01, MX01 — leaving 2027-01 OPEN!
    for co_code in ["US01", "DE01", "MX01"] {
        let co = CompanyCode::from(co_code);
        for m in 1u8..=12 {
            let p = FiscalPeriod::new(2026, m).unwrap();
            fin.close_period(&store, &admin, &co, p).unwrap();
        }
    }

    // 5. Real PurchaseOrder drafted & approved in EventStore
    let mut po_seed = PurchaseOrder::draft(
        "PO-US-SEED-01",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-NORDDRIVE-DE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1180.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2027, 1, 20)),
        }],
        &admin,
        &store,
        "phase3-test-sim",
    )
    .unwrap();
    po_seed.approve(&admin, &store, "phase3-test-sim").unwrap();

    // 6. Real watertight 3D .mesh + parts.json
    let (vt_model, vt_builder) = volttrack_family();
    let cfg_engine = ConfiguredQuoteEngine::new();
    let vt_quote = cfg_engine
        .configure_and_verify(
            &vt_model,
            &vt_builder,
            &ConfigurationInput::new()
                .with("drum_diameter_mm", 600)
                .with("motor_frame", "IEC100")
                .with("bracket_profile", "Standard")
                .with("travel_length_m", 60)
                .with("voltage", "400V")
                .with("slip_ring_poles", 8)
                .with("atex_zone", "Zone1"),
        )
        .unwrap();
    let mesh_bytes = bomcad_io::write_payload(&vt_quote.scene).unwrap();
    fs::write(root.join("cad/vt-mcr-valid.mesh"), mesh_bytes).unwrap();

    let parts_json = json!({
        "schema": 1,
        "roots": ["VT-MCR-600-ATEX"],
        "parts": [
            {
                "id": "VT-MCR-600-ATEX",
                "name": "VoltTrack ATEX Motorized Cable Reel 600mm",
                "kind": "assembly",
                "unit": "ea",
                "models": [{ "file": "cad/vt-mcr-valid.mesh", "solids": ["drum", "motor"] }],
                "bom": [
                    { "part": "VT-MOTOR-IEC100", "quantity": 1, "unit": "ea" },
                    { "part": "VT-SLIPRING-8P", "quantity": 1, "unit": "ea" },
                    { "part": "VT-DRUM-600", "quantity": 1, "unit": "ea" },
                    { "part": "VT-CABLE-400V", "quantity": 60, "unit": "m" }
                ]
            },
            {
                "id": "VT-MOTOR-IEC100",
                "name": "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V",
                "kind": "bought",
                "unit": "ea",
                "buy": [{ "from": "NordDrive Industrial GmbH", "number": "ND-IEC100-EX", "price": 1180.0, "lead_days": 14 }]
            },
            {
                "id": "VT-SLIPRING-8P",
                "name": "8-Pole 400A ATEX Rotary Slip Ring Assembly",
                "kind": "made",
                "unit": "ea",
                "bom": [
                    { "part": "VT-CU-BUSBAR", "quantity": 4, "unit": "m" },
                    { "part": "VT-BRUSH-V4", "quantity": 8, "unit": "ea" }
                ]
            },
            {
                "id": "VT-CU-BUSBAR",
                "name": "C11000 Electrolytic Copper Busbar Profile",
                "kind": "bought",
                "unit": "m",
                "buy": [{ "from": "Midwest Copper Metals LLC", "number": "MCM-CU-40X10", "price": 38.0, "lead_days": 10 }]
            },
            {
                "id": "VT-BRUSH-V4",
                "name": "Silver-Graphite Slip Ring Brush Block Rev D",
                "kind": "bought",
                "unit": "ea",
                "buy": [{ "from": "Schwarzwald Carbon AG", "number": "SC-AG-V4", "price": 23.5, "lead_days": 7 }]
            },
            {
                "id": "VT-CR-4P-400A",
                "name": "4-Pole 400A Enclosed Conductor Rail Assembly",
                "kind": "assembly",
                "unit": "ea",
                "bom": [
                    { "part": "VT-CU-BUSBAR", "quantity": 4, "unit": "m" },
                    { "part": "VT-BRUSH-V4", "quantity": 4, "unit": "ea" }
                ]
            }
        ]
    });
    fs::write(
        root.join("parts.json"),
        serde_json::to_string_pretty(&parts_json).unwrap(),
    )
    .unwrap();

    // 7. Work centers, routings, work orders, sales orders, MRP input
    let cal_us = BusinessCalendar::standard_mon_fri("US-01");
    let cal_de = BusinessCalendar::standard_mon_fri("DE-01");
    let work_centers = vec![
        WorkCenter::new(
            "WC-US-ASM",
            PlantId::from("US-01"),
            "Omaha Heavy Motorized Reel Assembly",
            WorkCenterKind::Assembly,
            480,
            dec("72.00"),
            dec("30.00"),
            cal_us.clone(),
        )
        .with_currency(Currency::USD),
        WorkCenter::new(
            "WC-DE-CNC",
            PlantId::from("DE-01"),
            "Weil am Rhein Copper Rail CNC",
            WorkCenterKind::Cnc,
            480,
            dec("82.00"),
            dec("55.00"),
            cal_de,
        )
        .with_currency(Currency::EUR),
    ];
    let routings = vec![
        Routing {
            id: RoutingId::new("RTG-US-MCR600"),
            part_id: PartId::from("VT-MCR-600-ATEX"),
            plant: PlantId::from("US-01"),
            revision: Revision::new("A"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-US-ASM"),
                description: "Assemble ATEX 600mm reel".into(),
                setup_minutes: dec("30"),
                run_minutes_per_unit: dec("120"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        },
        Routing {
            id: RoutingId::new("RTG-DE-SLIPRING"),
            part_id: PartId::from("VT-SLIPRING-8P"),
            plant: PlantId::from("DE-01"),
            revision: Revision::new("A"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-DE-CNC"),
                description: "Machine slip-ring rotor".into(),
                setup_minutes: dec("20"),
                run_minutes_per_unit: dec("60"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        },
    ];

    let work_orders = vec![WorkOrder {
        id: WorkOrderId::new("WO-US-2027-001"),
        company: CompanyCode::from("US01"),
        plant: PlantId::from("US-01"),
        part_id: PartId::from("VT-MCR-600-ATEX"),
        revision: Revision::new("A"),
        planned_qty: Qty::new(dec("4"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: RoutingId::new("RTG-US-MCR600"),
        wbs_id: Some(WbsId::new("WBS-CRANE-2026.20")),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("3800.00"),
        planned_start: d(2027, 1, 6),
        planned_due: d(2027, 1, 18),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![ComponentReservation {
            part_id: PartId::from("VT-MOTOR-IEC100"),
            required_qty: Qty::new(dec("4"), Unit::Ea),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: dec("1180.00"),
            storage_location: StorageLocation::from("RAW1"),
            backflush: false,
        }],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    }];

    let sales_order = SalesOrder::create(
        "SO-US-2027-001",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        CustomerId::from("CUST-US-OMAHA-TAX"),
        None,
        Some("CUST-PO-889".into()),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2027, 1, 5),
        d(2027, 2, 10),
        vec![SalesOrderLine {
            line_no: 1,
            part_id: PartId::from("VT-MCR-600-ATEX"),
            description: "VoltTrack ATEX Motorized Cable Reel 600mm".into(),
            ordered_qty: dec("10"),
            allocated_qty: dec("6"),
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("6200.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("6200.00"),
            line_total: dec("62000.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(PlantId::from("US-01")),
            fulfillment_path: None,
            promised_date: Some(d(2027, 2, 10)),
        }],
        None,
        &admin,
        &store,
        "phase3-test-sim",
    )
    .unwrap();

    let mut initial_stock = BTreeMap::new();
    initial_stock.insert(PartId::from("VT-MCR-600-ATEX"), dec("6"));
    initial_stock.insert(PartId::from("VT-MOTOR-IEC100"), dec("45"));
    initial_stock.insert(PartId::from("VT-DRUM-600"), dec("10"));
    initial_stock.insert(PartId::from("VT-CABLE-400V"), dec("400"));
    initial_stock.insert(PartId::from("VT-SLIPRING-8P"), dec("12"));
    initial_stock.insert(PartId::from("VT-CU-BUSBAR"), dec("120"));
    initial_stock.insert(PartId::from("VT-BRUSH-V4"), dec("150"));
    initial_stock.insert(PartId::from("VT-FESTOON-TROLLEY"), dec("15"));

    let mrp_input = MrpInput {
        planning_date: d(2027, 1, 5),
        calendar: BusinessCalendar::standard_mon_fri("VOLTTRACK-GLOBAL"),
        parts: vec![
            MrpPart { part_id: PartId::from("VT-MCR-600-ATEX"), plant: PlantId::from("US-01"), lead_days: 5, safety_stock: dec("2"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Make, unit_cost: dec("3800.00") },
            MrpPart { part_id: PartId::from("VT-MOTOR-IEC100"), plant: PlantId::from("US-01"), lead_days: 14, safety_stock: dec("5"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Buy, unit_cost: dec("1180.00") },
            MrpPart { part_id: PartId::from("VT-DRUM-600"), plant: PlantId::from("US-01"), lead_days: 12, safety_stock: dec("3"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Buy, unit_cost: dec("490.00") },
            MrpPart { part_id: PartId::from("VT-CABLE-400V"), plant: PlantId::from("US-01"), lead_days: 10, safety_stock: dec("200"), lot_sizing: LotSizingRule::PackMultiple(dec("100")), make_or_buy: MakeOrBuy::Buy, unit_cost: dec("19.50") },
            MrpPart { part_id: PartId::from("VT-SLIPRING-8P"), plant: PlantId::from("DE-01"), lead_days: 6, safety_stock: dec("4"), lot_sizing: LotSizingRule::FixedOrderQty(dec("8")), make_or_buy: MakeOrBuy::Make, unit_cost: dec("520.00") },
            MrpPart { part_id: PartId::from("VT-CR-4P-400A"), plant: PlantId::from("DE-01"), lead_days: 4, safety_stock: dec("6"), lot_sizing: LotSizingRule::FixedOrderQty(dec("10")), make_or_buy: MakeOrBuy::Make, unit_cost: dec("390.00") },
            MrpPart { part_id: PartId::from("VT-CU-BUSBAR"), plant: PlantId::from("DE-01"), lead_days: 10, safety_stock: dec("40"), lot_sizing: LotSizingRule::PackMultiple(dec("20")), make_or_buy: MakeOrBuy::Buy, unit_cost: dec("38.00") },
            MrpPart { part_id: PartId::from("VT-BRUSH-V4"), plant: PlantId::from("DE-01"), lead_days: 7, safety_stock: dec("40"), lot_sizing: LotSizingRule::PackMultiple(dec("20")), make_or_buy: MakeOrBuy::Buy, unit_cost: dec("23.50") },
            MrpPart { part_id: PartId::from("VT-FESTOON-TROLLEY"), plant: PlantId::from("MX-01"), lead_days: 4, safety_stock: dec("5"), lot_sizing: LotSizingRule::FixedOrderQty(dec("10")), make_or_buy: MakeOrBuy::Make, unit_cost: dec("260.00") },
        ],
        bom_edges: vec![
            BomEdge::new("VT-MCR-600-ATEX", "VT-MOTOR-IEC100", dec("1")),
            BomEdge::new("VT-MCR-600-ATEX", "VT-DRUM-600", dec("1")),
            BomEdge::new("VT-MCR-600-ATEX", "VT-SLIPRING-8P", dec("1")),
            BomEdge::new("VT-MCR-600-ATEX", "VT-CABLE-400V", dec("60")).with_scrap_rate(dec("0.02")),
            BomEdge::new("VT-SLIPRING-8P", "VT-CU-BUSBAR", dec("4")).with_scrap_rate(dec("0.05")),
            BomEdge::new("VT-SLIPRING-8P", "VT-BRUSH-V4", dec("8")),
            BomEdge::new("VT-CR-4P-400A", "VT-CU-BUSBAR", dec("4")),
            BomEdge::new("VT-CR-4P-400A", "VT-BRUSH-V4", dec("4")),
        ],
        initial_stock,
        scheduled_receipts: vec![ScheduledReceipt {
            id: "PO-US-SEED-01".into(),
            part_id: PartId::from("VT-MOTOR-IEC100"),
            plant: PlantId::from("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(2027, 1, 20),
            qty: dec("10"),
        }],
        independent_demands: vec![IndependentDemand {
            id: "SO-US-2027-001".into(),
            part_id: PartId::from("VT-MCR-600-ATEX"),
            plant: PlantId::from("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 2, 10),
            qty: dec("12"),
        }],
    };

    // 8. Real SAP S/4 + B1 Shadow Audit referencing VT-MOTOR-IEC100 & VT-CU-BUSBAR
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01");
    s4.mara = vec![
        MaraRow {
            matnr: "VT-MOTOR-IEC100".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "IEC100 ATEX Gearmotor".into(),
            brgew: dec("48.5"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-CU-BUSBAR".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "C11000 Copper Busbar".into(),
            brgew: dec("3.6"),
            gewei: "KG".into(),
        },
    ];
    s4.marc = vec![MarcRow {
        matnr: "VT-MOTOR-IEC100".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        plifz: 4,
        eisbe: dec("5"),
        beskz: "F".into(),
        sobsl: String::new(),
    }];
    s4.mard = vec![MardRow {
        matnr: "VT-MOTOR-IEC100".into(),
        werks: "US-01".into(),
        lgort: "RAW1".into(),
        labst: dec("25"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    }];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "MX-MOTOR-IEC100".into(),
            item_name: "Motorreductor ATEX IEC100".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("21000.00"),
            on_hand: dec("2"),
            u_corp_matnr: "VT-MOTOR-IEC100".into(),
        },
        // Intentional UoM dimension mismatch (EA in B1 vs M in S/4) on VT-CU-BUSBAR!
        OitmRow {
            item_code: "MX-CU-BUSBAR".into(),
            item_name: "Barra Colectora Cobre".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("780.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "VT-CU-BUSBAR".into(),
        },
    ];
    // Open B1 sales order exceeding local stock -> Blind Regional B1 ATP Gap on VT-MOTOR-IEC100!
    b1.ordr = vec![OrdrRow {
        doc_entry: 9001,
        doc_num: "MX-SO-9001".into(),
        card_code: "CUST-MX-MONTERREY".into(),
        doc_date: d(2026, 12, 10),
        doc_due_date: d(2026, 12, 22),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 9001,
        line_num: 0,
        item_code: "MX-MOTOR-IEC100".into(),
        quantity: dec("10"),
        open_qty: Some(dec("10")),
        price: dec("28000.00"),
        whs_code: "RAW1".into(),
        ship_date: Some(d(2026, 12, 20)),
    }];

    let shadow_store = bomcad_erp_core::InMemoryEventStore::new();
    let sap_landscape = SapLandscapeSnapshot::new("PHASE3-SHADOW-AUDIT", d(2026, 12, 15))
        .with_s4(s4)
        .with_b1(b1)
        .with_fx_table(fx.clone());
    let fed_report = federate_and_audit(&sap_landscape, &shadow_store).unwrap();
    assert!(
        !fed_report.anomalies.is_empty(),
        "SAP shadow audit must produce live anomalies"
    );

    let mut valuation_policies = BTreeMap::new();
    let pol_val = serde_json::json!({
        "default_currency": policy.default_currency,
        "default_base_unit": policy.default_base_unit,
        "default_valuation": policy.default_valuation,
        "default_inventory_class": policy.default_inventory_class,
        "writer_id": policy.writer_id,
        "parts": policy.parts,
        "company_currencies": policy.company_currencies,
        "fx_table": FxRateList::from_rates(fx_rates_vec.clone()),
    });
    for co in ["US01", "DE01", "MX01"] {
        valuation_policies.insert(co.to_string(), pol_val.clone());
    }

    let vendors = vec![Vendor {
        id: VendorId::from("VEND-NORDDRIVE-DE"),
        name: "NordDrive Industrial GmbH".into(),
        country: "DE".into(),
        tax_id: Some("DE555444333".into()),
        default_currency: Currency::EUR,
        payment_terms: "Net 30".into(),
        preferred_rank: 1,
        active: true,
        email: Some("vertrieb@norddrive.example".into()),
        notes: None,
    }];

    let transfer_lanes = vec![
        TransferLane {
            from_plant: PlantId::from("US-01"),
            from_company: CompanyCode::from("US01"),
            to_plant: PlantId::from("MX-01"),
            to_company: CompanyCode::from("MX01"),
            transit_working_days: 3,
            customs_days: 1,
            transfer_cost_per_unit: dec("45.00"),
            currency: Currency::USD,
            priority: 1,
        },
        TransferLane {
            from_plant: PlantId::from("DE-01"),
            from_company: CompanyCode::from("DE01"),
            to_plant: PlantId::from("MX-01"),
            to_company: CompanyCode::from("MX01"),
            transit_working_days: 5,
            customs_days: 2,
            transfer_cost_per_unit: dec("60.00"),
            currency: Currency::EUR,
            priority: 2,
        },
    ];

    // Match volttrack-sim's canonical `sap_audit_serde` JSON layout for `state/erp_state.json`.
    let sap_audit_json = serde_json::json!({
        "summary": fed_report.summary,
        "anomalies": fed_report.anomalies,
        "rescue_plans": fed_report.rescue_plans,
        "graph": {
            "snapshot_id": fed_report.graph.snapshot_id,
            "as_of_date": fed_report.graph.as_of_date,
            "entities": fed_report.graph.entities,
            "parts": fed_report.graph.parts,
            "federation_stats": fed_report.graph.federation_stats,
        },
    });

    let snapshot = ErpStateSnapshot {
        schema_version: 1,
        workspace_name: "VoltTrack Motion Systems".into(),
        fiscal_year: 2026,
        companies,
        plants,
        fx_table: FxRateList::from_rates(fx_rates_vec),
        valuation_policies,
        work_centers,
        routings,
        work_orders,
        vendors,
        purchase_orders: vec![po_seed],
        mrp_input: Some(mrp_input),
        sales_orders: vec![sales_order],
        transfer_lanes,
        sap_audit: Some(sap_audit_json),
        fiscal_year_summary: Some(FiscalYearSummary {
            months_closed: 12,
            total_events: store.latest_seq().unwrap_or(0),
            consolidation_currency: "USD".into(),
            consolidation_balanced: true,
            sap_anomalies_detected: fed_report.anomalies.len(),
            ..Default::default()
        }),
        ..Default::default()
    };

    fs::write(
        root.join("state/erp_state.json"),
        serde_json::to_string_pretty(&snapshot).unwrap(),
    )
    .unwrap();
}

// ============================================================================
// TEST 1 & 2: MM03 Parts Directory + Material Master 360° Cockpit (CS03/CS15/CK11N/MD04/3D/SAP)
// ============================================================================

#[tokio::test]
async fn test_phase3_parts_directory_and_material_360() {
    let tmp = tempfile::tempdir().unwrap();
    build_volttrack_phase3_workspace(tmp.path());
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // 1. GET /api/parts directory
    let (st, dir) = http_json(addr, "GET", "/api/parts", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(dir["ok"], true);
    let parts = dir["data"]["parts"].as_array().unwrap();
    assert!(parts.len() >= 8, "expected full VoltTrack part catalog, got {}", parts.len());

    let mcr = parts
        .iter()
        .find(|p| p["part_id"] == "VT-MCR-600-ATEX")
        .expect("VT-MCR-600-ATEX in directory");
    assert_eq!(mcr["mesh_url"], "/cad/vt-mcr-valid.mesh");
    assert_eq!(mcr["on_hand_total"], "6");
    assert_eq!(mcr["open_wo_count"], 1);
    assert_eq!(mcr["open_so_count"], 1);

    let motor = parts
        .iter()
        .find(|p| p["part_id"] == "VT-MOTOR-IEC100")
        .expect("VT-MOTOR-IEC100 in directory");
    assert_eq!(motor["has_sap_anomalies"], true);
    assert_eq!(motor["open_po_count"], 1);

    // ⌘K autocomplete search (?q=BUSBAR)
    let (st_q, dir_q) = http_json(addr, "GET", "/api/parts?q=busbar", &[], None).await;
    assert_eq!(st_q, 200);
    let q_parts = dir_q["data"]["parts"].as_array().unwrap();
    assert_eq!(q_parts.len(), 1);
    assert_eq!(q_parts[0]["part_id"], "VT-CU-BUSBAR");
    assert_eq!(q_parts[0]["has_sap_anomalies"], true);

    // Company-scoped RBAC on GET /api/parts (MX01 actor must NOT see US01-only VT-DRUM-600)
    let mx_hdr = [
        ("X-Bomcad-Actor", "mx-user"),
        ("X-Bomcad-Role", "planner"),
        ("X-Bomcad-Companies", "MX01"),
    ];
    let (st_mx, dir_mx) = http_json(addr, "GET", "/api/parts", &mx_hdr, None).await;
    assert_eq!(st_mx, 200);
    let mx_parts = dir_mx["data"]["parts"].as_array().unwrap();
    assert!(
        mx_parts.iter().any(|p| p["part_id"] == "VT-FESTOON-TROLLEY"),
        "MX01 actor should see MX01 parts"
    );
    assert!(
        !mx_parts.iter().any(|p| p["part_id"] == "VT-DRUM-600"),
        "MX01 actor must not see US01-only VT-DRUM-600"
    );

    // 2. GET /api/parts/VT-MCR-600-ATEX/360 (top-level assembly)
    let (st360, body360) = http_json(addr, "GET", "/api/parts/VT-MCR-600-ATEX/360", &[], None).await;
    assert_eq!(st360, 200);
    assert_eq!(body360["ok"], true);
    let d360 = &body360["data"];
    assert_eq!(d360["part"]["part_id"], "VT-MCR-600-ATEX");
    assert_eq!(d360["part"]["mesh_url"], "/cad/vt-mcr-valid.mesh");
    assert!(!d360["stock_positions"].as_array().unwrap().is_empty());
    assert!(
        !d360["stock_positions"][0]["layers"].as_array().unwrap().is_empty(),
        "must include open FIFO cost layers"
    );
    // CS03 BOM children
    let bom = d360["bom_components"].as_array().unwrap();
    assert!(bom.iter().any(|c| c["part_id"] == "VT-MOTOR-IEC100"));
    assert!(bom.iter().any(|c| c["part_id"] == "VT-SLIPRING-8P"));
    // CK11N Cost Rollup: material > 0 AND conversion (routing labor + overhead) > 0
    let mat_cost = dec(d360["cost_rollup"]["material_cost"].as_str().unwrap());
    let conv_cost = dec(d360["cost_rollup"]["conversion_cost"].as_str().unwrap());
    let tot_cost = dec(d360["cost_rollup"]["total_unit_cost"].as_str().unwrap());
    assert!(mat_cost > Decimal::ZERO, "CK11N material cost must be > 0");
    assert!(conv_cost > Decimal::ZERO, "CK11N routing conversion cost must be > 0");
    assert_eq!(tot_cost, mat_cost + conv_cost);
    // CO03 & VA03 & MD04
    assert_eq!(d360["open_work_orders"].as_array().unwrap().len(), 1);
    assert_eq!(d360["open_sales_orders"].as_array().unwrap().len(), 1);
    assert_eq!(d360["md04"]["available"], true);
    assert!(!d360["md04"]["list"]["rows"].as_array().unwrap().is_empty());

    // CS15 Multi-level Where-Used on leaf component VT-CU-BUSBAR (depth 1 -> VT-SLIPRING-8P & VT-CR-4P-400A, depth 2 -> VT-MCR-600-ATEX)
    let (st_cu, body_cu) = http_json(addr, "GET", "/api/parts/VT-CU-BUSBAR/360", &[], None).await;
    assert_eq!(st_cu, 200);
    let where_used = body_cu["data"]["where_used"].as_array().unwrap();
    assert!(
        where_used
            .iter()
            .any(|w| w["parent_part_id"] == "VT-SLIPRING-8P" && w["depth"] == 1),
        "CS15 must report direct parent VT-SLIPRING-8P at depth 1: {where_used:?}"
    );
    assert!(
        where_used
            .iter()
            .any(|w| w["parent_part_id"] == "VT-MCR-600-ATEX" && w["depth"] == 2),
        "CS15 must report grandparent VT-MCR-600-ATEX at depth 2: {where_used:?}"
    );
    assert!(
        !body_cu["data"]["sap_anomalies"].as_array().unwrap().is_empty(),
        "VT-CU-BUSBAR 360 must surface SAP UoM mismatch anomaly"
    );

    // 404 on unknown part, 400 on invalid path chars, 404 on foreign-tenant part
    let (st_404, err_404) = http_json(addr, "GET", "/api/parts/NO-SUCH-PART/360", &[], None).await;
    assert_eq!(st_404, 404);
    assert_eq!(err_404["ok"], false);

    let (st_bad, _) = http_json(addr, "GET", "/api/parts/..%5Cetc/360", &[], None).await;
    assert_eq!(st_bad, 400);

    let (st_foreign, _) = http_json(addr, "GET", "/api/parts/VT-DRUM-600/360", &mx_hdr, None).await;
    assert_eq!(st_foreign, 404, "foreign-only part must not be exposed to MX01 actor");
}

// ============================================================================
// TEST 3, 4, 5 & 6: ACDOCA Explorer, FB01/FB50 Live Journal, FB08 Reversal, OB52 + FAGL_FCV
// ============================================================================

#[tokio::test]
async fn test_phase3_finance_journal_fb50_fb08_ob52_and_fagl_fcv() {
    let tmp = tempfile::tempdir().unwrap();
    build_volttrack_phase3_workspace(tmp.path());
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let store = state.store();
    let addr = spawn_server(state).await;

    // 3. GET /api/finance/journal (ACDOCA Explorer) with filters
    let (st_j, j_all) = http_json(addr, "GET", "/api/finance/journal?company=US01", &[], None).await;
    assert_eq!(st_j, 200);
    assert_eq!(j_all["data"]["summary"]["balanced"], true);
    assert!(j_all["data"]["summary"]["entry_count"].as_u64().unwrap() >= 5);
    assert_eq!(
        j_all["data"]["summary"]["total_debit"],
        j_all["data"]["summary"]["total_credit"]
    );

    let (st_wbs, j_wbs) = http_json(
        addr,
        "GET",
        "/api/finance/journal?company=US01&wbs=WBS-CRANE-2026.20&period=2026-03",
        &[],
        None,
    )
    .await;
    assert_eq!(st_wbs, 200);
    let wbs_entries = j_wbs["data"]["entries"].as_array().unwrap();
    assert_eq!(wbs_entries.len(), 1);
    assert_eq!(wbs_entries[0]["id"], "JE-US-2026-001");

    // Cross-company read blocked with 403
    let us_acct_hdr = [
        ("X-Bomcad-Actor", "us-acct"),
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Companies", "US01"),
    ];
    let (st_403_read, _) =
        http_json(addr, "GET", "/api/finance/journal?company=DE01", &us_acct_hdr, None).await;
    assert_eq!(st_403_read, 403);

    // 6. GET /api/finance/periods (OB52 12-Period Close Matrix + Non-Mutating FAGL_FCV Preview)
    let seq_before_periods = store.latest_seq().unwrap();
    let (st_p, periods_body) = http_json(addr, "GET", "/api/finance/periods", &[], None).await;
    assert_eq!(st_p, 200);
    assert_eq!(
        store.latest_seq().unwrap(),
        seq_before_periods,
        "GET /api/finance/periods MUST be strictly non-mutating"
    );
    let p_data = &periods_body["data"];
    assert_eq!(p_data["next_open_period"], "2027-01");
    let cos = p_data["companies"].as_array().unwrap();
    assert_eq!(cos.len(), 3, "expected US01, DE01, MX01 in OB52 matrix");
    for co_row in cos {
        assert_eq!(co_row["closed_count"], 12);
        assert_eq!(co_row["open_count"], 2); // 2026-13 (adj) + 2027-01
        let p_cells = co_row["periods"].as_array().unwrap();
        assert_eq!(p_cells.len(), 14);
        assert_eq!(p_cells[0]["period"], "2026-01");
        assert_eq!(p_cells[0]["status"], "closed");
        assert_eq!(p_cells[0]["posting_allowed"], false);
        assert_eq!(p_cells[12]["period"], "2026-13");
        assert_eq!(p_cells[12]["is_adjustment_period"], true);
        assert_eq!(p_cells[12]["status"], "open");
        assert_eq!(p_cells[13]["period"], "2027-01");
        assert_eq!(p_cells[13]["status"], "open");
        assert_eq!(p_cells[13]["posting_allowed"], true);
    }
    let fcv = &p_data["fx_revaluation_preview"];
    assert_eq!(fcv["non_mutating"], true);
    let fcv_entities = fcv["entities"].as_array().unwrap();
    assert_eq!(fcv_entities.len(), 2, "expected DE01 (EUR) and MX01 (MXN) in FAGL_FCV preview");
    assert!(fcv_entities.iter().any(|e| e["company"] == "DE01" && e["functional_currency"] == "EUR"));
    assert!(fcv_entities.iter().any(|e| e["company"] == "MX01" && e["functional_currency"] == "MXN"));
    let open_fx_items = fcv["open_foreign_items"].as_array().unwrap();
    assert_eq!(open_fx_items.len(), 1, "expected MX01 open USD AR item in FAGL_FCV 6110 preview");
    assert_eq!(open_fx_items[0]["invoice_id"], "AR-MX-EXPORT-USD-01");
    assert_eq!(open_fx_items[0]["target_account"], "6110");
    assert!(dec(open_fx_items[0]["unrealized_delta"].as_str().unwrap()) > Decimal::ZERO);

    // 4. POST /api/finance/journal (FB01/FB50)
    let valid_je_req = json!({
        "company": "US01",
        "posting_date": "2027-01-05",
        "description": "Q1 engineering consulting accrual",
        "currency": "USD",
        "reference": "FB50-2027-001",
        "lines": [
            { "account": "5300", "side": "debit", "amount": "2450.75", "cost_center": "CC-ENG", "text": "Q1 consulting accrual" },
            { "account": "2100", "side": "credit", "amount": "2450.75", "text": "AP accrual" }
        ]
    });

    // RBAC 403 for Agent, Sales, ShopFloor, Buyer, and foreign-company Accountant
    for role in ["agent", "sales", "shop_floor", "buyer", "auditor"] {
        let hdrs = [("X-Bomcad-Actor", "blocked-user"), ("X-Bomcad-Role", role)];
        let (st, err) =
            http_json(addr, "POST", "/api/finance/journal", &hdrs, Some(&valid_je_req)).await;
        assert_eq!(st, 403, "role '{role}' must get 403 on POST /api/finance/journal: {err}");
    }
    let de_acct_hdr = [
        ("X-Bomcad-Actor", "de-acct"),
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Companies", "DE01"),
    ];
    let (st_xco, _) =
        http_json(addr, "POST", "/api/finance/journal", &de_acct_hdr, Some(&valid_je_req)).await;
    assert_eq!(st_xco, 403, "DE01 accountant must not post to US01");

    // OB52 closed-period protection -> HTTP 422 with exact OB52 message!
    let closed_req = json!({
        "company": "US01",
        "posting_date": "2026-06-15",
        "description": "Retroactive closed-period entry",
        "lines": [
            { "account": "5300", "side": "debit", "amount": "100.00" },
            { "account": "2100", "side": "credit", "amount": "100.00" }
        ]
    });
    let (st_closed, err_closed) =
        http_json(addr, "POST", "/api/finance/journal", &us_acct_hdr, Some(&closed_req)).await;
    assert_eq!(st_closed, 422, "closed OB52 period must return 422: {err_closed}");
    assert_eq!(
        err_closed["error"],
        "Fiscal period 2026-06 is closed (OB52); post in an open period (e.g. 2027-01)"
    );

    // Unbalanced journal -> HTTP 422!
    let unbal_req = json!({
        "company": "US01",
        "posting_date": "2027-01-05",
        "description": "Unbalanced test",
        "lines": [
            { "account": "5300", "side": "debit", "amount": "500.00" },
            { "account": "2100", "side": "credit", "amount": "499.99" }
        ]
    });
    let (st_unbal, err_unbal) =
        http_json(addr, "POST", "/api/finance/journal", &us_acct_hdr, Some(&unbal_req)).await;
    assert_eq!(st_unbal, 422, "unbalanced journal must return 422: {err_unbal}");

    // Subscribe to live /api/stream SSE before posting to verify live event broadcast
    let mut sse_stream = TcpStream::connect(addr).await.unwrap();
    sse_stream
        .write_all(
            format!("GET /api/stream HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut sse_reader = BufReader::new(sse_stream);
    let mut line = String::new();
    // Drain headers + initial connected event
    loop {
        line.clear();
        sse_reader.read_line(&mut line).await.unwrap();
        if line.contains("connected") {
            break;
        }
    }

    // Valid FB50 manual posting by US01 Accountant in open period 2027-01!
    let (st_ok, posted_body) =
        http_json(addr, "POST", "/api/finance/journal", &us_acct_hdr, Some(&valid_je_req)).await;
    assert_eq!(st_ok, 200, "valid FB50 journal failed: {posted_body}");
    assert_eq!(posted_body["ok"], true);
    let created_je_id = posted_body["data"]["entry"]["id"].as_str().unwrap().to_string();
    assert_eq!(posted_body["data"]["trial_balance"]["is_balanced"], true);
    assert_eq!(posted_body["data"]["trial_balance"]["variance"], "0.00");
    assert_eq!(posted_body["data"]["events_emitted"], 1);

    // Confirm live SSE received the journal.posted event
    let sse_got_journal = tokio::time::timeout(Duration::from_secs(2), async {
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = sse_reader.read_line(&mut buf).await.unwrap();
            if n == 0 {
                return false;
            }
            if buf.contains(&created_je_id) && buf.contains("journal.posted") {
                return true;
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(sse_got_journal, "SSE /api/stream must broadcast live journal.posted event");

    // 5. POST /api/finance/journal/{id}/reverse (FB08)
    // RBAC 403 for Agent / Sales
    let (st_rev_403, _) = http_json(
        addr,
        "POST",
        &format!("/api/finance/journal/{created_je_id}/reverse"),
        &[("X-Bomcad-Actor", "bot"), ("X-Bomcad-Role", "agent")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st_rev_403, 403);

    // Missing journal -> 404
    let (st_rev_404, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal/JE-DOES-NOT-EXIST/reverse",
        &us_acct_hdr,
        Some(&json!({})),
    )
    .await;
    assert_eq!(st_rev_404, 404);

    // Closed reversal_date -> 422 OB52
    let (st_rev_closed, err_rev_closed) = http_json(
        addr,
        "POST",
        "/api/finance/journal/JE-US-2026-001/reverse",
        &us_acct_hdr,
        Some(&json!({ "reversal_date": "2026-12-20" })),
    )
    .await;
    assert_eq!(st_rev_closed, 422, "closed reversal period must return 422: {err_rev_closed}");
    assert!(err_rev_closed["error"].as_str().unwrap().contains("OB52"));

    // Valid reversal in open 2027-01
    let (st_rev_ok, rev_body) = http_json(
        addr,
        "POST",
        &format!("/api/finance/journal/{created_je_id}/reverse"),
        &us_acct_hdr,
        Some(&json!({ "reversal_date": "2027-01-06", "reason": "Accrual reclassification" })),
    )
    .await;
    assert_eq!(st_rev_ok, 200, "FB08 reversal failed: {rev_body}");
    assert_eq!(rev_body["data"]["reversal_of"], created_je_id);
    assert_eq!(rev_body["data"]["entry"]["reverses_entry_id"], created_je_id);
    assert_eq!(rev_body["data"]["trial_balance"]["is_balanced"], true);
    assert_eq!(rev_body["data"]["trial_balance"]["variance"], "0.00");
    // Verify Debit <-> Credit exact mirror
    let rev_lines = rev_body["data"]["entry"]["lines"].as_array().unwrap();
    assert_eq!(rev_lines[0]["account"], "5300");
    assert_eq!(rev_lines[0]["credit"], "2450.75");
    assert_eq!(rev_lines[0]["debit"], "0");
    assert_eq!(rev_lines[1]["account"], "2100");
    assert_eq!(rev_lines[1]["debit"], "2450.75");
    assert_eq!(rev_lines[1]["credit"], "0");

    // Double reversal MUST fail with HTTP 409 CONFLICT!
    let (st_rev_409, err_rev_409) = http_json(
        addr,
        "POST",
        &format!("/api/finance/journal/{created_je_id}/reverse"),
        &us_acct_hdr,
        Some(&json!({ "reversal_date": "2027-01-07" })),
    )
    .await;
    assert_eq!(st_rev_409, 409, "double reversal must return 409: {err_rev_409}");

    // Verify GET /api/finance/journal marks original entry as reversed
    let (st_chk, chk_body) = http_json(
        addr,
        "GET",
        &format!("/api/finance/journal?company=US01&period=2027-01&q={created_je_id}"),
        &us_acct_hdr,
        None,
    )
    .await;
    assert_eq!(st_chk, 200);
    let orig_row = chk_body["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == created_je_id)
        .expect("original entry in explorer");
    assert_eq!(orig_row["is_reversed"], true);
    assert_eq!(orig_row["reversed_by"], format!("REV-{created_je_id}"));
}

// ============================================================================
// TEST 7, 8 & 9: ME21N PO Create+Approve, MIGO 101 GR, Cross-Plant S/4->B1 STO Rescue (0.00 GL)
// ============================================================================

#[tokio::test]
async fn test_phase3_procure_me21n_migo101_and_intercompany_sto_rescue() {
    let tmp = tempfile::tempdir().unwrap();
    build_volttrack_phase3_workspace(tmp.path());
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let us_buyer_hdr = [
        ("X-Bomcad-Actor", "us-buyer"),
        ("X-Bomcad-Role", "buyer"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us_wh_hdr = [
        ("X-Bomcad-Actor", "us-warehouse"),
        ("X-Bomcad-Role", "warehouse"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let global_wh_hdr = [
        ("X-Bomcad-Actor", "global-warehouse"),
        ("X-Bomcad-Role", "warehouse"),
    ];

    // ---- 7. POST /api/procure/orders (ME21N) ----
    let po_req = json!({
        "po_id": "PO-US-ME21N-900",
        "company": "US01",
        "plant": "US-01",
        "vendor_id": "VEND-NORDDRIVE-DE",
        "currency": "USD",
        "auto_approve": true,
        "lines": [
            {
                "part_id": "VT-MOTOR-IEC100",
                "qty": "8",
                "unit": "ea",
                "unit_price": "1210.50"
            }
        ]
    });

    // RBAC 403 for Agent, Sales, ShopFloor, Auditor, Planner (auto_approve=true), and foreign Buyer
    for role in ["agent", "sales", "shop_floor", "auditor", "planner"] {
        let (st, err) = http_json(
            addr,
            "POST",
            "/api/procure/orders",
            &[("X-Bomcad-Actor", "blocked"), ("X-Bomcad-Role", role)],
            Some(&po_req),
        )
        .await;
        assert_eq!(st, 403, "role '{role}' must get 403 on ME21N auto_approve: {err}");
    }
    let (st_foreign_buyer, _) = http_json(
        addr,
        "POST",
        "/api/procure/orders",
        &[
            ("X-Bomcad-Actor", "de-buyer"),
            ("X-Bomcad-Role", "buyer"),
            ("X-Bomcad-Plants", "DE-01"),
        ],
        Some(&po_req),
    )
    .await;
    assert_eq!(st_foreign_buyer, 403);

    // Validation: non-positive qty/unit_price -> 422
    let (st_bad_po, _) = http_json(
        addr,
        "POST",
        "/api/procure/orders",
        &us_buyer_hdr,
        Some(&json!({
            "plant": "US-01",
            "vendor_id": "VEND-NORDDRIVE-DE",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "5",
            "unit_price": "0"
        })),
    )
    .await;
    assert_eq!(st_bad_po, 422);

    // Valid Buyer creates + auto-approves PO
    let (st_po_ok, po_body) =
        http_json(addr, "POST", "/api/procure/orders", &us_buyer_hdr, Some(&po_req)).await;
    assert_eq!(st_po_ok, 200, "ME21N create+approve failed: {po_body}");
    assert_eq!(po_body["data"]["purchase_order"]["id"], "PO-US-ME21N-900");
    assert_eq!(po_body["data"]["purchase_order"]["status"], "approved");
    assert_eq!(po_body["data"]["total_ordered"], "9684.00");
    assert_eq!(po_body["data"]["events_emitted"], 2);

    // Verify GET /api/procure/orders immediately shows live created PO
    let (st_po_list, po_list) =
        http_json(addr, "GET", "/api/procure/orders", &us_buyer_hdr, None).await;
    assert_eq!(st_po_list, 200);
    assert!(
        po_list["data"]["purchase_orders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "PO-US-ME21N-900" && p["status"] == "approved")
    );

    // ---- 8. POST /api/procure/receive (MIGO 101) ----
    let gr_req = json!({
        "po_id": "PO-US-ME21N-900",
        "part_id": "VT-MOTOR-IEC100",
        "qty": "5",
        "sloc": "RAW1",
        "posting_date": "2027-01-05"
    });

    // RBAC 403 for Agent, Sales, Buyer, Accountant
    for role in ["agent", "sales", "buyer", "accountant", "auditor"] {
        let (st, err) = http_json(
            addr,
            "POST",
            "/api/procure/receive",
            &[("X-Bomcad-Actor", "blocked"), ("X-Bomcad-Role", role)],
            Some(&gr_req),
        )
        .await;
        assert_eq!(st, 403, "role '{role}' must get 403 on MIGO 101: {err}");
    }

    // Closed OB52 period rejected with 422
    let (st_gr_closed, err_gr_closed) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh_hdr,
        Some(&json!({
            "po_id": "PO-US-ME21N-900",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "5",
            "sloc": "RAW1",
            "posting_date": "2026-11-15"
        })),
    )
    .await;
    assert_eq!(st_gr_closed, 422);
    assert!(err_gr_closed["error"].as_str().unwrap().contains("OB52"));

    // Valid MIGO 101 receipt by US-01 WarehouseOperator -> exact 0.00 Subledger == GL variance!
    let (st_gr_ok, gr_body) =
        http_json(addr, "POST", "/api/procure/receive", &us_wh_hdr, Some(&gr_req)).await;
    assert_eq!(st_gr_ok, 200, "MIGO 101 failed: {gr_body}");
    assert_eq!(gr_body["data"]["movement"]["sap_code"], "101");
    assert_eq!(gr_body["data"]["movement"]["qty"], "5");
    assert_eq!(gr_body["data"]["movement"]["total_value"], "6052.50");
    assert!(gr_body["data"]["journal_id"].as_str().is_some());
    assert_eq!(gr_body["data"]["subledger_gl_variance"], "0.00");
    assert_eq!(gr_body["data"]["is_reconciled"], true);
    assert_eq!(gr_body["data"]["updated_position"]["on_hand"], "30"); // 25 initial + 5 received
    assert_eq!(gr_body["data"]["po_status"], "partially_received");

    // Verify paired journal entry debits 1300 Raw Inventory & credits 2110 GR/IR Clearing
    let gr_je_lines = gr_body["data"]["journal_entry"]["lines"].as_array().unwrap();
    assert!(gr_je_lines.iter().any(|l| l["account"] == "1300" && l["debit"] == "6052.50"));
    assert!(gr_je_lines.iter().any(|l| l["account"] == "2110" && l["credit"] == "6052.50"));

    // ---- 9. POST /api/sales/sto-rescue (Live Cross-Plant S/4 US-01 -> B1 MX-01 Rescue) ----
    let sto_req = json!({
        "from_plant": "US-01",
        "to_plant": "MX-01",
        "part_id": "VT-MOTOR-IEC100",
        "qty": "6",
        "to_sloc": "RAW1",
        "posting_date": "2027-01-05"
    });

    // RBAC 403 for Agent / Auditor / Accountant
    for role in ["agent", "auditor", "accountant"] {
        let (st, _) = http_json(
            addr,
            "POST",
            "/api/sales/sto-rescue",
            &[("X-Bomcad-Actor", "blocked"), ("X-Bomcad-Role", role)],
            Some(&sto_req),
        )
        .await;
        assert_eq!(st, 403, "role '{role}' must get 403 on STO rescue");
    }

    // Single-plant scoped warehouse actor (US-01 only) MUST get 403 because they lack MX-01 scope!
    let (st_single_plant, _) =
        http_json(addr, "POST", "/api/sales/sto-rescue", &us_wh_hdr, Some(&sto_req)).await;
    assert_eq!(
        st_single_plant, 403,
        "US-01-only actor must be denied cross-plant rescue into MX-01"
    );

    // Insufficient stock rejected with 422
    let (st_insuff, _) = http_json(
        addr,
        "POST",
        "/api/sales/sto-rescue",
        &global_wh_hdr,
        Some(&json!({
            "from_plant": "US-01",
            "to_plant": "MX-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "9999",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_insuff, 422);

    // Closed OB52 period rejected with 422
    let (st_sto_closed, err_sto_closed) = http_json(
        addr,
        "POST",
        "/api/sales/sto-rescue",
        &global_wh_hdr,
        Some(&json!({
            "from_plant": "US-01",
            "to_plant": "MX-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "6",
            "posting_date": "2026-12-10"
        })),
    )
    .await;
    assert_eq!(st_sto_closed, 422);
    assert!(err_sto_closed["error"].as_str().unwrap().contains("OB52"));

    // Valid cross-entity S/4 (US01 USD) -> B1 (MX01 MXN) Intercompany STO Rescue!
    let (st_sto_ok, sto_body) =
        http_json(addr, "POST", "/api/sales/sto-rescue", &global_wh_hdr, Some(&sto_req)).await;
    assert_eq!(st_sto_ok, 200, "STO rescue failed: {sto_body}");
    assert_eq!(sto_body["data"]["intercompany"], true);
    assert_eq!(sto_body["data"]["from_plant"], "US-01");
    assert_eq!(sto_body["data"]["to_plant"], "MX-01");
    assert_eq!(sto_body["data"]["part_id"], "VT-MOTOR-IEC100");
    assert_eq!(sto_body["data"]["qty"], "6");
    assert_eq!(sto_body["data"]["donor_remaining"], "24"); // 30 - 6 = 24
    assert_eq!(sto_body["data"]["receiver_on_hand"], "8"); // 2 initial + 6 rescued = 8
    assert_eq!(sto_body["data"]["donor_subledger_gl_variance"], "0.00");
    assert_eq!(sto_body["data"]["receiver_subledger_gl_variance"], "0.00");
    assert_eq!(sto_body["data"]["all_gl_reconciled"], true);
    assert!(sto_body["data"]["events_emitted"].as_u64().unwrap() >= 6);

    // Independently prove live /api/ledger/stock AND /api/finance/trial-balance across ALL entities
    // remain 100% reconciled (0.00 variance) and balanced after MIGO 101 + Intercompany STO Rescue!
    let (st_stock, stock_body) = http_json(addr, "GET", "/api/ledger/stock", &[], None).await;
    assert_eq!(st_stock, 200);
    assert_eq!(
        stock_body["data"]["all_reconciled"], true,
        "all companies must reconcile subledger == GL to 0.00: {stock_body}"
    );
    for co_stock in stock_body["data"]["companies"].as_array().unwrap() {
        assert_eq!(
            dec(co_stock["reconciliation"]["difference"].as_str().unwrap()),
            Decimal::ZERO,
            "non-zero subledger/GL variance for {}",
            co_stock["company"]
        );
    }

    for co in ["US01", "DE01", "MX01"] {
        let (st_tb, tb_body) = http_json(
            addr,
            "GET",
            &format!("/api/finance/trial-balance?company={co}&as_of=2027-01-31"),
            &[],
            None,
        )
        .await;
        assert_eq!(st_tb, 200);
        assert_eq!(
            tb_body["data"]["is_balanced"], true,
            "{co} trial balance must stay balanced after MIGO 101 + STO rescue"
        );
        assert_eq!(
            tb_body["data"]["total_debits"],
            tb_body["data"]["total_credits"]
        );
    }
}
