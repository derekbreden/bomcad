use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use bomcad_compliance::{DeEuCompliancePack, MockPacTransport, MxCfdiPack};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, CompliancePack, Currency, CustomerId,
    EInvoiceTransport, ErpOrigin, EventEnvelope, EventStore, FiscalPeriod, FxRate, InvoiceKind,
    JournalEntry, JournalLine, JsonlSqliteStore, Money, PartId, PartyTaxInfo, PlantId,
    PlantProfile, Qty, Revision, SerialNo, SqliteWalServerStore, StorageLocation, TaxInvoice,
    TaxInvoiceLine, Unit, accounts,
};
use bomcad_field::{
    AsBuiltComponent, AssetStatus, InstalledAsset, Interchangeability, SiteLocation,
    SupersessionMap, SupersessionRule,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, ValuationMethod};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
};
use bomcad_ops::{Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind};
use bomcad_sales::TransferLane;
use bomcad_server::{
    AppState, ComplianceRecord, DEFAULT_HSM_PATH, ErpStateSnapshot, FiscalYearSummary, FxRateList,
    ServerConfig, serve_on_listener,
};
use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

fn dec(v: i64) -> Decimal {
    Decimal::from(v)
}

/// Minimal HTTP/1.1 client over real TCP returning `(status_code, content_type, body_bytes)`.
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

/// Builds a rich multi-entity VoltTrack enterprise test workspace with REAL stock movements,
/// REAL multi-currency balanced journals + intercompany eliminations, REAL MRP + APS data,
/// REAL multi-plant ATP transfer lanes, REAL 10-year-old field asset + multi-hop supersession,
/// and REAL signed + xmllint-valid DE XRechnung + MX CFDI 4.0 XML compliance artifacts!
fn build_enterprise_workspace(root: &Path) {
    fs::create_dir_all(root.join("state")).unwrap();
    fs::create_dir_all(root.join("cad")).unwrap();
    fs::create_dir_all(root.join("compliance")).unwrap();
    fs::create_dir_all(root.join("sap/s4")).unwrap();
    fs::create_dir_all(root.join("sap/b1")).unwrap();

    let store = SqliteWalServerStore::open(root.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("sim-admin");

    // 1. Live StockLedger movements in US01 (US-01) and DE01 (DE-01) with exact GL reconciliation
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer("test-sim")
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);
    policy.register_part(PartValuationConfig::new(
        "VT-MTR-IEC132",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "VT-MCR-600",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));

    let gr_us = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "FG",
        "VT-MCR-600",
        Qty::new(dec(12), Unit::Ea),
        dec(4500),
        d(2026, 2, 10),
        "PO-US-1001",
    );
    LedgerService::post_movement(&store, &admin, &policy, gr_us).unwrap();

    let gr_motor = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "VT-MTR-IEC132",
        Qty::new(dec(8), Unit::Ea),
        dec(950),
        d(2026, 2, 12),
        "PO-US-1002",
    );
    LedgerService::post_movement(&store, &admin, &policy, gr_motor).unwrap();

    // 2. Live balanced Universal Journals across US01 (USD) and DE01 (EUR) with intercompany pair
    let fin = FinanceEngine::new("test-sim");

    // US01 sells product externally ($25,000) and sells intercompany to DE01 ($10,000)
    let je_us_rev = JournalEntry {
        id: "JE-US-001".into(),
        company: CompanyCode::new("US01"),
        posting_date: d(2026, 3, 15),
        document_date: d(2026, 3, 15),
        period: FiscalPeriod::new(2026, 3).unwrap(),
        reference: "INV-US-001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec(25_000), Currency::USD, "External customer cash"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec(25_000), Currency::USD, "External product revenue"),
            JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec(10_000), Currency::USD, "IC AR from DE01")
                .with_partner(Some(CompanyCode::new("DE01"))),
            JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec(10_000), Currency::USD, "IC Revenue to DE01")
                .with_partner(Some(CompanyCode::new("DE01"))),
        ],
    };
    fin.post_journal(&store, &admin, je_us_rev).unwrap();

    // DE01 books matching intercompany AP & COGS in EUR at 1 EUR = 1.10 USD (9090.91 EUR -> 10,000 USD)
    let eur_ic = Decimal::new(909091, 2);
    let je_de_ic = JournalEntry {
        id: "JE-DE-001".into(),
        company: CompanyCode::new("DE01"),
        posting_date: d(2026, 3, 15),
        document_date: d(2026, 3, 15),
        period: FiscalPeriod::new(2026, 3).unwrap(),
        reference: "IC-DE-001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(accounts::INTERCOMPANY_COGS, eur_ic, Currency::EUR, "IC COGS from US01")
                .with_partner(Some(CompanyCode::new("US01"))),
            JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, eur_ic, Currency::EUR, "IC AP to US01")
                .with_partner(Some(CompanyCode::new("US01"))),
            JournalLine::debit(accounts::CASH, dec(15_000), Currency::EUR, "EU customer cash"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec(15_000), Currency::EUR, "EU product revenue"),
        ],
    };
    fin.post_journal(&store, &admin, je_de_ic).unwrap();

    // 3. Real compliance artifacts (DE XRechnung 3.0 UBL 2.1 + MX CFDI 4.0 signed + timbrado)
    let mut compliance_records = Vec::new();

    // DE XRechnung 3.0 XML
    let de_pack = DeEuCompliancePack::default();
    let de_inv = TaxInvoice {
        invoice_id: "INV-DE-2026-001".into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 3, 15)
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 4, 14),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Europe GmbH".into(),
            tax_id: "DE123456789".into(),
            country_iso2: "DE".into(),
            postal_code: "80331".into(),
            state: "BY".into(),
            city: "Munich".into(),
            street: "Industriestr. 10".into(),
            tax_regime: None,
            email: Some("billing@volttrack.de".into()),
            electronic_address: Some("billing@volttrack.de".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Hafenkrane Hamburg GmbH".into(),
            tax_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "20457".into(),
            state: "HH".into(),
            city: "Hamburg".into(),
            street: "Kaimauer 5".into(),
            tax_regime: None,
            email: Some("ap@hafenkrane.de".into()),
            electronic_address: Some("04011000-12345-03".into()),
            electronic_scheme: Some("0204".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("04011000-12345-03".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "VoltTrack 600mm Motorized Cable Reel".into(),
            quantity: dec(2),
            unit: Unit::Ea,
            unit_price: dec(7500),
            line_total: dec(15_000),
            commodity_code: Some("26121600".into()),
            tax_category: "S".into(),
            tax_rate: Decimal::new(19, 2),
            tax_amount: dec(2850),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(15_000),
        tax_total: dec(2850),
        withholding_total: Decimal::ZERO,
        grand_total: dec(17_850),
        reference_po: Some("PO-HH-99".into()),
        reference_so: Some("SO-DE-101".into()),
        wbs_id: None,
        partner_company: None,
    };
    let de_art = de_pack.generate_einvoice(&de_inv).expect("generate valid XRechnung");
    assert!(de_art.validation.as_ref().unwrap().valid);
    let de_fname = "de-xrechnung-001.xml";
    fs::write(root.join("compliance").join(de_fname), &de_art.content).unwrap();
    compliance_records.push(ComplianceRecord {
        id: "de-xrechnung-001".into(),
        jurisdiction: "DE".into(),
        format: de_art.format.clone(),
        filename: de_fname.into(),
        invoice_id: de_inv.invoice_id.clone(),
        company: "DE01".into(),
        fiscal_uuid: None,
        valid: true,
        validator: de_art.validation.as_ref().unwrap().validator.clone(),
        errors: vec![],
        warnings: vec![],
        summary: "XRechnung 3.0 UBL 2.1 Invoice".into(),
    });

    // MX CFDI 4.0 XML (signed + MockPac timbrado)
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::default();
    let mut mx_inv = TaxInvoice {
        invoice_id: "INV-MX-2026-001".into(),
        company: CompanyCode::new("MX01"),
        series: "MX".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 3, 20)
            .and_time(NaiveTime::from_hms_opt(14, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 4, 19),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VOLTTRACK MEXICO SA DE CV".into(),
            tax_id: "VTM200101AB1".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Av. Industrial 500".into(),
            tax_regime: Some("601".into()),
            email: Some("facturacion@volttrack.mx".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "ACEROS DEL NORTE SA DE CV".into(),
            tax_id: "ADN150505CD2".into(),
            country_iso2: "MX".into(),
            postal_code: "64010".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Blvd. Acero 120".into(),
            tax_regime: Some("601".into()),
            email: Some("cxp@aceros.mx".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Contado".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G01".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Carrete Motorizado VoltTrack 600mm".into(),
            quantity: dec(1),
            unit: Unit::Ea,
            unit_price: dec(120_000),
            line_total: dec(120_000),
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: Decimal::new(16, 2),
            tax_amount: dec(19_200),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(120_000),
        tax_total: dec(19_200),
        withholding_total: Decimal::ZERO,
        grand_total: dec(139_200),
        reference_po: None,
        reference_so: Some("SO-MX-101".into()),
        wbs_id: None,
        partner_company: None,
    };
    mx_pack.calculate_tax(&mut mx_inv).unwrap();
    let mx_signed = mx_pack.generate_einvoice(&mx_inv).unwrap();
    let mx_stamped = pac.submit(mx_signed).expect("PAC timbrado");
    assert!(mx_stamped.validation.as_ref().unwrap().valid);
    let mx_fname = "mx-cfdi-001.xml";
    fs::write(root.join("compliance").join(mx_fname), &mx_stamped.content).unwrap();
    compliance_records.push(ComplianceRecord {
        id: "mx-cfdi-001".into(),
        jurisdiction: "MX".into(),
        format: mx_stamped.format.clone(),
        filename: mx_fname.into(),
        invoice_id: mx_inv.invoice_id.clone(),
        company: "MX01".into(),
        fiscal_uuid: mx_stamped.fiscal_uuid.clone(),
        valid: true,
        validator: mx_stamped.validation.as_ref().unwrap().validator.clone(),
        errors: vec![],
        warnings: vec![],
        summary: "SAT CFDI 4.0 Timbrado".into(),
    });

    // 4. MRP + Finite-Capacity APS setup
    let cal = BusinessCalendar::standard_mon_fri("US-01-STD");
    let wc_cnc = WorkCenter::new(
        "WC-CNC-01",
        "US-01",
        "5-Axis Horizontal Boring Mill",
        WorkCenterKind::Cnc,
        480,
        dec(95),
        dec(125),
        cal.clone(),
    );
    let routing_reel = Routing {
        id: RoutingId::new("RTG-VT-MCR-600"),
        part_id: PartId::new("VT-MCR-600"),
        revision: Revision::new("B"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-CNC-01"),
            description: "Machine drum hub & assemble".into(),
            setup_minutes: dec(60),
            run_minutes_per_unit: dec(180),
            queue_minutes: dec(30),
            linked_plate_or_guide: None,
        }],
    };
    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("VT-MCR-600"), dec(2));
    init_stock.insert(PartId::new("VT-MTR-IEC132"), dec(2));

    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: cal,
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-MCR-600"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: dec(1),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec(4500),
            },
            MrpPart {
                part_id: PartId::new("VT-MTR-IEC132"),
                plant: PlantId::new("US-01"),
                lead_days: 10,
                safety_stock: dec(2),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec(950),
            },
        ],
        bom_edges: vec![BomEdge::new("VT-MCR-600", "VT-MTR-IEC132", dec(1))],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-BASE-1".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 25),
            qty: dec(4),
        }],
    };

    // 5. Field Digital Twin + Multi-Hop Supersession with Required Adapter Kit
    let asset = InstalledAsset {
        asset_id: "ASSET-2016-0042".into(),
        serial_no: SerialNo::new("SN-VT-2016-0042"),
        part_id: PartId::new("VT-MCR-600"),
        revision: Revision::new("A"),
        description: "2016 VoltTrack 600mm Motorized Cable Reel".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        customer_id: CustomerId::new("CUST-PORT-01"),
        sales_order_id: Some("SO-2016-088".into()),
        wbs_id: None,
        site_location: SiteLocation {
            site_name: "Port of Savannah Berth 4".into(),
            street: "2 Main St".into(),
            city: "Savannah".into(),
            state: "GA".into(),
            country_iso2: "US".into(),
            postal_code: "31401".into(),
            coordinates: None,
            operating_environment: Some("Marine Salt Spray".into()),
        },
        ship_date: d(2016, 4, 10),
        warranty_end: d(2018, 4, 10),
        status: AssetStatus::InService,
        git_commit: "a1b2c3d4e5f6".into(),
        assembly_3d_path: "cad/vt_mcr_2016.mesh".into(),
        as_built_bom: vec![AsBuiltComponent::new(
            "reel_assy/slip_ring_assy/slip_ring_brush_01",
            vec!["slip_ring_brush_01".into()],
            "VT-SEAL-V1",
            "A",
            "Gen-1 Slip Ring Rotary Seal",
            Qty::new(dec(1), Unit::Ea),
        )],
        certificates: vec![],
        service_history: vec![],
    };

    let mut supersessions = SupersessionMap::new();
    supersessions
        .add_rule(SupersessionRule::new(
            "VT-SEAL-V1",
            "VT-SEAL-V2",
            d(2019, 1, 1),
            Interchangeability::DropIn,
            "ECO-2019-01",
            "Upgraded Viton compound",
        ))
        .unwrap();
    supersessions
        .add_rule(SupersessionRule::new(
            "VT-SEAL-V2",
            "VT-SEAL-V3",
            d(2024, 6, 1),
            Interchangeability::AdapterKitRequired(PartId::new("VT-ADAPTER-KIT-01")),
            "ECO-2024-09",
            "Metric flange housing requires adapter kit on pre-2024 reels",
        ))
        .unwrap();

    let mut spare_prices = BTreeMap::new();
    spare_prices.insert(
        "VT-SEAL-V3".to_string(),
        Money::new(dec(420), Currency::USD),
    );
    spare_prices.insert(
        "VT-ADAPTER-KIT-01".to_string(),
        Money::new(dec(95), Currency::USD),
    );

    // 6. Multi-entity companies, plants, FX table, transfer lane US-01 -> MX-01
    let snapshot = ErpStateSnapshot {
        schema_version: 1,
        workspace_name: "VoltTrack Motion Systems (Test)".into(),
        fiscal_year: 2026,
        companies: vec![
            CompanyProfile {
                code: CompanyCode::new("US01"),
                legal_name: "VoltTrack Motion Systems Inc.".into(),
                country_iso2: "US".into(),
                functional_currency: Currency::USD,
                tax_id: "47-1234567".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::Native,
            },
            CompanyProfile {
                code: CompanyCode::new("DE01"),
                legal_name: "VoltTrack Europe GmbH".into(),
                country_iso2: "DE".into(),
                functional_currency: Currency::EUR,
                tax_id: "DE123456789".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::SapS4Hana,
            },
            CompanyProfile {
                code: CompanyCode::new("MX01"),
                legal_name: "VoltTrack Mexico SA de CV".into(),
                country_iso2: "MX".into(),
                functional_currency: Currency::MXN,
                tax_id: "VTM200101AB1".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::SapBusinessOne,
            },
        ],
        plants: vec![
            PlantProfile {
                id: PlantId::new("US-01"),
                company: CompanyCode::new("US01"),
                name: "Omaha HQ Factory".into(),
                city: "Omaha".into(),
                country_iso2: "US".into(),
                calendar_id: "US-01-STD".into(),
                default_storage_location: StorageLocation::new("FG"),
            },
            PlantProfile {
                id: PlantId::new("DE-01"),
                company: CompanyCode::new("DE01"),
                name: "Munich Plant".into(),
                city: "Munich".into(),
                country_iso2: "DE".into(),
                calendar_id: "DE-01-STD".into(),
                default_storage_location: StorageLocation::new("FG"),
            },
            PlantProfile {
                id: PlantId::new("MX-01"),
                company: CompanyCode::new("MX01"),
                name: "Monterrey Distribution Hub".into(),
                city: "Monterrey".into(),
                country_iso2: "MX".into(),
                calendar_id: "MX-01-STD".into(),
                default_storage_location: StorageLocation::new("FG"),
            },
        ],
        fx_table: FxRateList::from_rates(vec![
            FxRate {
                from: Currency::EUR,
                to: Currency::USD,
                rate: Decimal::new(110, 2),
                as_of: d(2026, 1, 1),
                source: "ECB".into(),
            },
            FxRate {
                from: Currency::MXN,
                to: Currency::USD,
                rate: Decimal::new(58, 3),
                as_of: d(2026, 1, 1),
                source: "BANXICO".into(),
            },
        ]),
        work_centers: vec![wc_cnc],
        routings: vec![routing_reel],
        mrp_input: Some(mrp_input),
        transfer_lanes: vec![TransferLane {
            from_plant: PlantId::new("US-01"),
            from_company: CompanyCode::new("US01"),
            to_plant: PlantId::new("MX-01"),
            to_company: CompanyCode::new("MX01"),
            transit_working_days: 3,
            customs_days: 1,
            transfer_cost_per_unit: dec(140),
            currency: Currency::USD,
            priority: 1,
        }],
        field_assets: vec![asset],
        supersessions,
        spare_prices,
        compliance_records,
        fiscal_year_summary: Some(FiscalYearSummary {
            months_closed: 12,
            total_events: store.latest_seq().unwrap(),
            consolidation_currency: "USD".into(),
            consolidation_balanced: true,
            intercompany_eliminations_count: 2,
            compliance_passed: 2,
            compliance_total: 2,
            sap_anomalies_detected: 0,
            cpq_verified_quotes: 1,
            cpq_blocked_clashes: 1,
        }),
        ..ErpStateSnapshot::default()
    };

    fs::write(
        root.join("state/erp_state.json"),
        serde_json::to_string_pretty(&snapshot).unwrap(),
    )
    .unwrap();
}

async fn spawn_server(workspace: &Path) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let state = AppState::open(ServerConfig::new(workspace)).expect("open AppState");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = serve_on_listener(listener, state).await;
    });
    (addr, handle)
}

#[tokio::test]
async fn live_enterprise_http_endpoints_and_rbac_enforcement() {
    let tmp = tempfile::tempdir().unwrap();
    build_enterprise_workspace(tmp.path());
    let (addr, server_task) = spawn_server(tmp.path()).await;

    // 1. Health & Overview
    let (st, health) = http_json(addr, "GET", "/api/health", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(health["ok"], true);
    assert_eq!(health["data"]["mode"], "server_sqlite");
    assert!(health["data"]["event_count"].as_u64().unwrap() >= 4);

    let (st, overview) = http_json(
        addr,
        "GET",
        "/api/overview",
        &[("X-Bomcad-Actor", "auditor-1"), ("X-Bomcad-Role", "auditor")],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(overview["ok"], true);
    assert_eq!(overview["data"]["all_stock_reconciled"], true);
    assert_eq!(overview["data"]["consolidation"]["is_balanced"], true);
    assert!(overview["data"]["consolidation"]["eliminations_count"].as_u64().unwrap() >= 2);

    // 2. Live StockLedger replay + exact 0.00 GL reconciliation
    let (st, stock) = http_json(addr, "GET", "/api/ledger/stock?company=US01", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(stock["data"]["all_reconciled"], true);
    let stock_diff: Decimal = stock["data"]["companies"][0]["reconciliation"]["difference"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(stock_diff.is_zero(), "expected 0.00 stock-to-GL difference, got {stock_diff}");
    assert_eq!(stock["data"]["companies"][0]["reconciliation"]["is_reconciled"], true);

    // 3. Live Finance: Trial Balance, Statements, Multi-Entity Consolidation
    let (st, tb) = http_json(
        addr,
        "GET",
        "/api/finance/trial-balance?company=US01&as_of=2026-12-31",
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(tb["data"]["is_balanced"], true);

    let (st, stmts) = http_json(
        addr,
        "GET",
        "/api/finance/statements?company=US01&from=2026-01-01&to=2026-12-31",
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(stmts["data"]["balance_sheet"]["is_balanced"], true);
    assert_eq!(stmts["data"]["cash_flow"]["reconciles_to_gl"], true);

    let (st, cons) = http_json(
        addr,
        "GET",
        "/api/finance/consolidation?reporting_currency=USD&from=2026-01-01&to=2026-12-31",
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(cons["data"]["balance_sheet"]["is_balanced"], true);
    let cons_diff: Decimal = cons["data"]["balance_sheet"]["balance_difference"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(cons_diff.is_zero(), "expected 0.00 consolidation diff, got {cons_diff}");
    assert!(
        !cons["data"]["eliminations"].as_array().unwrap().is_empty(),
        "expected automatic intercompany eliminations: {cons}"
    );

    // 4. Live MRP MD04 & Branchable What-If
    let (st, md04) = http_json(addr, "GET", "/api/mrp/md04?plant=US-01", &[], None).await;
    assert_eq!(st, 200);
    assert!(md04["data"]["md04"]["VT-MCR-600"].is_object());

    let (st, what_if) = http_json(
        addr,
        "POST",
        "/api/mrp/what-if",
        &[("X-Bomcad-Actor", "agent-01"), ("X-Bomcad-Role", "agent")],
        Some(&json!({
            "scenario_name": "Rush 8 Reels + 14d Lead Spike + CNC Outage",
            "rush_part_id": "VT-MCR-600",
            "rush_qty": 8,
            "rush_due_date": "2026-06-12",
            "lead_time_delta_days": 14,
            "outage_work_center": "WC-CNC-01"
        })),
    )
    .await;
    assert_eq!(st, 200, "{what_if}");
    assert_eq!(what_if["ok"], true);
    let delta_spend: Decimal = what_if["data"]["diff"]["delta_spend"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(delta_spend > Decimal::ZERO, "expected positive spend delta: {what_if}");
    assert!(
        !what_if["data"]["diff"]["new_shortages"].as_array().unwrap().is_empty()
            || !what_if["data"]["diff"]["delayed_root_orders"].as_array().unwrap().is_empty(),
        "expected shortage or delayed root order in what-if diff: {what_if}"
    );

    // 5. Live Multi-Plant ATP/CTP: MX-01 has 0 stock -> automatically rescued via US-01 intercompany STO!
    let (st, atp) = http_json(
        addr,
        "POST",
        "/api/sales/atp",
        &[("X-Bomcad-Actor", "sales-mx"), ("X-Bomcad-Role", "sales")],
        Some(&json!({
            "requesting_plant": "MX-01",
            "part_id": "VT-MCR-600",
            "quantity": 5,
            "requested_date": "2026-06-15"
        })),
    )
    .await;
    assert_eq!(st, 200, "{atp}");
    assert_eq!(atp["ok"], true);
    assert_eq!(atp["data"]["shortage_qty"], "0");
    assert_eq!(atp["data"]["on_time"], true);
    assert_eq!(atp["data"]["fulfillment_path"], "intercompany_sto");
    assert_eq!(atp["data"]["source_plant"], "US-01");
    assert_eq!(atp["data"]["legs"][0]["source_plant"], "US-01");

    // 6. Live Field 3D Pick -> Multi-Hop ECO Supersession + Required Adapter Kit Quote
    let (st, assets) = http_json(addr, "GET", "/api/field/assets", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(assets["data"]["assets"].as_array().unwrap().len(), 1);

    // Role::Agent can preview 3D spare picks read-only, while direct persistence requires human role.
    let (st_agent_persist, agent_persist_err) = http_json(
        addr,
        "POST",
        "/api/field/pick-spare",
        &[("X-Bomcad-Actor", "field-agent"), ("X-Bomcad-Role", "agent")],
        Some(&json!({
            "serial_no": "SN-VT-2016-0042",
            "picked_solid": "slip_ring_brush_01@face:3",
            "as_of": "2026-06-15",
            "preview_only": false
        })),
    )
    .await;
    assert_eq!(
        st_agent_persist, 403,
        "Role::Agent must be blocked from directly persisting field.spare_resolved: {agent_persist_err}"
    );

    let (st, spare) = http_json(
        addr,
        "POST",
        "/api/field/pick-spare",
        &[("X-Bomcad-Actor", "field-sales"), ("X-Bomcad-Role", "sales_rep")],
        Some(&json!({
            "serial_no": "SN-VT-2016-0042",
            "picked_solid": "slip_ring_brush_01@face:3",
            "as_of": "2026-06-15"
        })),
    )
    .await;
    assert_eq!(st, 200, "{spare}");
    assert_eq!(spare["data"]["as_built_part"], "VT-SEAL-V1");
    assert_eq!(spare["data"]["resolved_part"], "VT-SEAL-V3");
    assert_eq!(
        spare["data"]["required_adapter_kits"][0]["resolved_kit_part"],
        "VT-ADAPTER-KIT-01"
    );
    let spare_sub: Decimal = spare["data"]["quote"]["subtotal"]["amount"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(spare_sub, dec(515));

    // 7. Live Compliance Artifacts, XML preview, and on-demand xmllint validation!
    let (st, comp_list) = http_json(addr, "GET", "/api/compliance/artifacts", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(comp_list["data"]["total"], 2);

    let (st, ct, xml_bytes) =
        http_request(addr, "GET", "/api/compliance/artifact/mx-cfdi-001/xml", &[], None).await;
    assert_eq!(st, 200);
    assert!(ct.contains("xml"));
    let xml_str = String::from_utf8(xml_bytes).unwrap();
    assert!(xml_str.contains("cfdi:Comprobante") && xml_str.contains("TimbreFiscalDigital"));

    let (st, validated) = http_json(addr, "POST", "/api/compliance/validate", &[], Some(&json!({}))).await;
    assert_eq!(st, 200, "{validated}");
    assert_eq!(validated["data"]["validated_count"], 2);
    assert_eq!(validated["data"]["passed_count"], 2);
    assert_eq!(validated["data"]["failed_count"], 0);

    // 7b. Verify remaining ERP read endpoints & events explorer
    for path in [
        "/api/events?company=US01&limit=50",
        "/api/ops/work-orders",
        "/api/procure/orders",
        "/api/ecm/ecos",
        "/api/eto/projects",
        "/api/sales/orders",
        "/api/sap/audit",
    ] {
        let (st, resp) = http_json(addr, "GET", path, &[], None).await;
        assert_eq!(st, 200, "GET {path} failed: {resp}");
        assert_eq!(resp["ok"], true, "GET {path} returned ok=false: {resp}");
    }

    // 7c. Static viewer route serves `<bomcad-viewer>` JS bundle from web/viewer/
    let (st, _ct, viewer_bytes) = http_request(addr, "GET", "/viewer/viewer.js", &[], None).await;
    if Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("web/viewer/viewer.js")
        .is_file()
    {
        assert_eq!(st, 200, "expected /viewer/viewer.js to be served");
        assert!(!viewer_bytes.is_empty());
    }

    // 8. Strict RBAC 403 Enforcement across Agent & Auditor roles!
    // Agent CANNOT run admin graduation or post stock/journal mutations
    let (st, denied_agent_grad) = http_json(
        addr,
        "POST",
        "/api/migrate/graduate",
        &[("X-Bomcad-Actor", "agent-01"), ("X-Bomcad-Role", "agent")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st, 403, "agent must be blocked from graduation: {denied_agent_grad}");
    assert_eq!(denied_agent_grad["ok"], false);

    let (st, denied_agent_post) = http_json(
        addr,
        "POST",
        "/api/events",
        &[("X-Bomcad-Actor", "agent-01"), ("X-Bomcad-Role", "agent")],
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-ROGUE-1",
            "event_type": "journal.posted",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(st, 403, "agent must be blocked from posting journal events: {denied_agent_post}");

    // Auditor CANNOT configure quotes or run admin graduation
    let (st, denied_auditor_cpq) = http_json(
        addr,
        "POST",
        "/api/configurator/configure",
        &[("X-Bomcad-Actor", "auditor-1"), ("X-Bomcad-Role", "auditor")],
        Some(&json!({
            "family_id": "VT-MCR",
            "selections": {}
        })),
    )
    .await;
    assert_eq!(st, 403, "auditor must be blocked from CPQ configure: {denied_auditor_cpq}");

    let (st, denied_auditor_grad) = http_json(
        addr,
        "POST",
        "/api/migrate/graduate",
        &[("X-Bomcad-Actor", "auditor-1"), ("X-Bomcad-Role", "auditor")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st, 403, "auditor must be blocked from graduation: {denied_auditor_grad}");

    server_task.abort();
}

#[tokio::test]
async fn live_cpq_valid_and_clash_blocked_mesh_generation_over_http() {
    let tmp = tempfile::tempdir().unwrap();
    build_enterprise_workspace(tmp.path());
    let (addr, server_task) = spawn_server(tmp.path()).await;

    // 1. Families catalog
    let (st, fams) = http_json(addr, "GET", "/api/configurator/families", &[], None).await;
    assert_eq!(st, 200);
    let ids: Vec<&str> = fams["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["family_id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"VT-MCR"));
    assert!(ids.contains(&"HSM-CFG"));

    // 2. Valid VT-MCR ATEX Zone 1 quote -> status == "verified", real .mesh downloadable & decodable!
    let (st, valid) = http_json(
        addr,
        "POST",
        "/api/configurator/configure",
        &[("X-Bomcad-Actor", "sales-agent"), ("X-Bomcad-Role", "agent")],
        Some(&json!({
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 600,
                "motor_frame": "IEC132",
                "bracket_profile": "Standard",
                "travel_length_m": 100,
                "voltage": "400V",
                "slip_ring_poles": 8,
                "atex_zone": "Zone1"
            }
        })),
    )
    .await;
    assert_eq!(st, 200, "{valid}");
    assert_eq!(valid["data"]["status"], "verified");
    assert_eq!(valid["data"]["selling_price"]["amount"], "12366.40");
    assert_eq!(valid["data"]["fit_results"].as_array().unwrap().len(), 6);
    assert!(valid["data"]["violations"].as_array().unwrap().is_empty());

    let mesh_url = valid["data"]["mesh_url"].as_str().expect("mesh_url");
    assert!(mesh_url.starts_with("/cad/cpq-"));
    let (mesh_st, _ct, mesh_bytes) = http_request(addr, "GET", mesh_url, &[], None).await;
    assert_eq!(mesh_st, 200);
    assert!(mesh_bytes.len() > 256);

    // Round-trip decode the HTTP-served `.mesh` through real `bomcad_io::load`!
    let verify_path = tmp.path().join("downloaded_verified.mesh");
    fs::write(&verify_path, &mesh_bytes).unwrap();
    let scene = bomcad_io::load(&verify_path, &bomcad_io::LoadOptions::default())
        .expect("HTTP-served .mesh must decode cleanly");
    assert_eq!(scene.solids.len(), 6);

    // 3. Clashing VT-MCR config (400mm drum + IEC132 + Compact bracket) -> blocked_by_geometry!
    let (st, blocked) = http_json(
        addr,
        "POST",
        "/api/configurator/configure",
        &[("X-Bomcad-Actor", "sales-agent"), ("X-Bomcad-Role", "agent")],
        Some(&json!({
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 400,
                "motor_frame": "IEC132",
                "bracket_profile": "Compact",
                "travel_length_m": 50,
                "voltage": "400V",
                "slip_ring_poles": 8,
                "atex_zone": "None"
            }
        })),
    )
    .await;
    assert_eq!(st, 200, "{blocked}");
    assert_eq!(blocked["data"]["status"], "blocked_by_geometry");
    let violations = blocked["data"]["violations"].as_array().unwrap();
    assert!(!violations.is_empty());
    assert!(
        violations
            .iter()
            .any(|v| v["fit_state"] == "cuts" && v["interference_mm3"].as_f64().unwrap() > 1000.0),
        "expected real 3D interference collision: {blocked}"
    );
    let clash_mesh_url = blocked["data"]["mesh_url"].as_str().expect("diagnostic mesh_url");
    let (clash_st, _ct, clash_bytes) = http_request(addr, "GET", clash_mesh_url, &[], None).await;
    assert_eq!(clash_st, 200);
    assert!(clash_bytes.len() > 256);

    // 4. Invalid declarative rule combination -> invalid_constraints (R-VT-01)
    let (st, invalid) = http_json(
        addr,
        "POST",
        "/api/configurator/configure",
        &[],
        Some(&json!({
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 400,
                "motor_frame": "IEC100",
                "bracket_profile": "Standard",
                "travel_length_m": 100,
                "voltage": "400V",
                "slip_ring_poles": 8,
                "atex_zone": "None"
            }
        })),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(invalid["data"]["status"], "invalid_constraints");
    assert_eq!(invalid["data"]["constraint_violations"][0]["rule_id"], "R-VT-01");

    server_task.abort();
}

#[tokio::test]
async fn live_tier1_solo_to_server_graduation_and_sse_delivery() {
    // 1. Create a real Tier 1 workspace backed by JsonlSqliteStore (no server.sqlite yet!)
    let tmp = tempfile::tempdir().unwrap();
    let jsonl = JsonlSqliteStore::open(tmp.path()).unwrap();
    let ev1 = EventEnvelope::new(
        "US01",
        Some(PlantId::new("US-01")),
        "solo-maker",
        "laptop-1",
        "master",
        "part:VT-DRUM-600",
        "master.part_created",
        json!({ "part_id": "VT-DRUM-600", "name": "600mm Flange Drum" }),
    );
    let ev2 = EventEnvelope::new(
        "US01",
        Some(PlantId::new("US-01")),
        "solo-maker",
        "laptop-1",
        "master",
        "part:VT-MTR-IEC132",
        "master.part_created",
        json!({ "part_id": "VT-MTR-IEC132", "name": "IEC132 Drive Motor" }),
    );
    jsonl.append(&[ev1, ev2]).unwrap();
    drop(jsonl);

    let (addr, server_task) = spawn_server(tmp.path()).await;

    // Starts in tier1_jsonl mode with both events visible
    let (st, health_before) = http_json(addr, "GET", "/api/health", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(health_before["data"]["mode"], "tier1_jsonl");
    assert_eq!(health_before["data"]["event_count"], 2);

    // 2. Open a live SSE stream to GET /api/stream BEFORE mutating!
    let mut sse_stream = TcpStream::connect(addr).await.unwrap();
    sse_stream
        .write_all(
            format!(
                "GET /api/stream HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    sse_stream.flush().await.unwrap();

    let mut sse_reader = BufReader::new(sse_stream);
    let mut header_buf = String::new();
    loop {
        let mut line = String::new();
        sse_reader.read_line(&mut line).await.unwrap();
        header_buf.push_str(&line);
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    assert!(
        header_buf.contains("200 OK") && header_buf.to_ascii_lowercase().contains("text/event-stream"),
        "expected SSE 200 text/event-stream, got: {header_buf}"
    );

    // Wait for initial `event: connected`
    let mut connected_seen = false;
    let init_read = tokio::time::timeout(Duration::from_secs(5), async {
        for _ in 0..20 {
            let mut line = String::new();
            sse_reader.read_line(&mut line).await.unwrap();
            if line.contains("event: connected") {
                connected_seen = true;
                break;
            }
        }
    })
    .await;
    assert!(init_read.is_ok() && connected_seen, "expected initial SSE connected event");

    // 3. Graduate Tier 1 JSONL -> Server SQLite WAL as Admin!
    let (st, grad) = http_json(
        addr,
        "POST",
        "/api/migrate/graduate",
        &[("X-Bomcad-Actor", "ops-admin"), ("X-Bomcad-Role", "admin")],
        Some(&json!({})),
    )
    .await;
    assert_eq!(st, 200, "{grad}");
    assert_eq!(grad["data"]["graduated_events"], 2);
    assert_eq!(grad["data"]["mode"], "server_sqlite");
    assert!(tmp.path().join("server.sqlite").is_file());

    let (st, health_after) = http_json(addr, "GET", "/api/health", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(health_after["data"]["mode"], "server_sqlite");
    assert_eq!(health_after["data"]["event_count"], 2);

    // 4. Post a brand-new event as Admin and verify LIVE delivery over the open SSE connection!
    let (st, posted) = http_json(
        addr,
        "POST",
        "/api/events",
        &[("X-Bomcad-Actor", "ops-admin"), ("X-Bomcad-Role", "admin")],
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "aggregate_type": "master",
            "aggregate_id": "part:VT-SSE-TEST",
            "event_type": "master.part_created",
            "payload": { "part_id": "VT-SSE-TEST", "note": "live SSE proof" }
        })),
    )
    .await;
    assert_eq!(st, 200, "{posted}");
    let posted_id = posted["data"]["id"].as_str().unwrap().to_string();

    let mut received_posted_id = false;
    let sse_wait = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let mut line = String::new();
            let n = sse_reader.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
            if line.contains(&posted_id) && line.contains("VT-SSE-TEST") {
                received_posted_id = true;
                break;
            }
        }
    })
    .await;
    assert!(
        sse_wait.is_ok() && received_posted_id,
        "SSE stream did not receive live posted EventEnvelope {posted_id}"
    );

    server_task.abort();
}

#[tokio::test]
async fn live_readonly_homesodamachine_workspace_and_reconciliation() {
    let hsm_path = Path::new(DEFAULT_HSM_PATH);
    if !hsm_path.join("hardware/ledger/materials.json").is_file() {
        return;
    }

    let (addr, server_task) = spawn_server(hsm_path).await;

    let (st, health) = http_json(addr, "GET", "/api/health", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(health["data"]["mode"], "bare_readonly");

    let (st, hsm) = http_json(addr, "GET", "/api/procure/homesodamachine", &[], None).await;
    assert_eq!(st, 200, "{hsm}");
    assert_eq!(hsm["data"]["available"], true);
    assert_eq!(hsm["data"]["is_clean"], true);
    assert_eq!(hsm["data"]["purchase_spend_delta"]["amount"], "0.00");
    assert!(hsm["data"]["parts_total"].as_u64().unwrap() > 100);
    assert!(hsm["data"]["events_ingested"].as_u64().unwrap() > 100);

    // Ensure ZERO server files were created inside read-only homesodamachine!
    assert!(!hsm_path.join("server.sqlite").exists());

    server_task.abort();
}

#[tokio::test]
async fn erp_convenience_routes_redirect_to_root_when_spa_mounted() {
    let tmp = tempfile::tempdir().unwrap();
    let web_dir = tmp.path().join("web_erp");
    fs::create_dir_all(&web_dir).unwrap();
    fs::write(
        web_dir.join("index.html"),
        "<!doctype html><html><body><script type=\"module\" src=\"./app.js\"></script></body></html>",
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path()).with_web_dir(Some(web_dir)))
        .expect("open AppState with web_dir");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = serve_on_listener(listener, state).await;
    });

    for path in ["/erp", "/erp/"] {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let head = String::from_utf8_lossy(&raw);
        let status_line = head.lines().next().unwrap_or("");
        assert!(
            status_line.contains(" 307 "),
            "expected 307 Temporary Redirect on {path}, got: {head}"
        );
        assert!(
            head.lines().any(|l| {
                l.split_once(':')
                    .is_some_and(|(k, v)| k.eq_ignore_ascii_case("location") && v.trim() == "/")
            }),
            "expected Location: / on {path}, got: {head}"
        );
    }

    let (st, ct, body) = http_request(addr, "GET", "/", &[], None).await;
    assert_eq!(st, 200);
    assert!(ct.contains("text/html"), "unexpected content-type: {ct}");
    assert!(String::from_utf8_lossy(&body).contains("./app.js"));

    server_task.abort();
}
