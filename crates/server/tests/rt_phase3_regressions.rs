//! Permanent RT-1 & RT-3 Red-Team Regression Suite for Phase 3 Interactive SAP Endpoints,
//! OData RBAC HEAD enforcement, CAD symlink isolation, multi-currency accounting, and concurrency.

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bomcad_erp_core::{
    AccountCode, Actor, BusinessCalendar, Checkpoint, CompanyCode, CompanyProfile, Currency,
    CustomerId, ErpError, ErpOrigin, ErpResult, EventEnvelope, EventFilter, EventId, EventStore,
    FiscalPeriod, FxRate, FxTable, InvoiceKind, JournalEntry, JournalLine, PartId, PartyTaxInfo,
    PlantId, PlantProfile, Qty, SqliteWalServerStore, StorageLocation, TaxInvoice, TaxInvoiceLine,
    Unit, VendorId, accounts,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_mrp::{
    BomEdge, LotSizingRule, MakeOrBuy, MrpInput, MrpPart, ScheduledReceipt, SupplySource,
};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder, Vendor};
use bomcad_sales::{SalesOrder, SalesOrderLine};
use bomcad_server::{
    AppState, ErpStateSnapshot, FxRateList, ServerConfig, serve_on_listener,
};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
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
) -> (u16, BTreeMap<String, String>, Vec<u8>) {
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

    let mut hdr_map = BTreeMap::new();
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if kl == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
            hdr_map.insert(kl, val);
        }
    }

    let body_raw = &raw[split + 4..];
    let body_out = if is_chunked {
        decode_chunked(body_raw)
    } else {
        body_raw.to_vec()
    };
    (status, hdr_map, body_out)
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
    let (status, _hdrs, bytes) = http_raw(addr, method, path, headers, body_str.as_deref()).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from {method} {path} (status {status}): {e}\nbody={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

fn make_ar_invoice(
    invoice_id: &str,
    company: &str,
    tx_ccy: Currency,
    fx_rate: Decimal,
    issue_date: NaiveDate,
    amount: Decimal,
) -> TaxInvoice {
    TaxInvoice {
        invoice_id: invoice_id.into(),
        company: CompanyCode::from(company),
        series: "EX".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_date.and_hms_opt(12, 0, 0).unwrap().and_utc(),
        due_date: issue_date + chrono::Duration::days(30),
        currency: tx_ccy,
        fx_rate_to_functional: fx_rate,
        seller: PartyTaxInfo {
            legal_name: format!("VoltTrack {company}"),
            tax_id: format!("TAX-{company}"),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "100 Main".into(),
            tax_regime: Some("601".into()),
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "External Buyer".into(),
            tax_id: "EXT-999".into(),
            country_iso2: "US".into(),
            postal_code: "77001".into(),
            state: "TX".into(),
            city: "Houston".into(),
            street: "200 Port".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "PPD".into(),
        payment_form: "03".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("VT-MCR-600"),
            description: "Export sale".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: amount,
            line_total: amount,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: amount,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: amount,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    }
}

/// Builds a rich multi-entity workspace (`US01` USD with `US-01` & `US-02`, `DE01` EUR with `DE-01`,
/// `MX01` MXN with `MX-01`, and optional `JP01` JPY with `JP-01` having NO FX rates) for RT-1 & RT-3
/// regression verification.
fn build_rt_workspace(root: &Path, include_jp_missing_fx: bool, close_december_2026: bool) {
    fs::create_dir_all(root.join("state")).unwrap();
    fs::create_dir_all(root.join("cad")).unwrap();

    let store = SqliteWalServerStore::open(root.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("rt-controller");

    let mut companies = vec![
        CompanyProfile {
            code: CompanyCode::from("US01"),
            legal_name: "VoltTrack US Inc.".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "47-1111111".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::from("DE01"),
            legal_name: "VoltTrack DE GmbH".into(),
            country_iso2: "DE".into(),
            functional_currency: Currency::EUR,
            tax_id: "DE111111111".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::from("MX01"),
            legal_name: "VoltTrack MX S.A.".into(),
            country_iso2: "MX".into(),
            functional_currency: Currency::MXN,
            tax_id: "VTM200101AB1".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapBusinessOne,
        },
    ];
    let mut plants = vec![
        PlantProfile {
            id: PlantId::from("US-01"),
            company: CompanyCode::from("US01"),
            name: "Omaha Primary".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
        PlantProfile {
            id: PlantId::from("US-02"),
            company: CompanyCode::from("US01"),
            name: "Chicago Annex".into(),
            city: "Chicago".into(),
            country_iso2: "US".into(),
            calendar_id: "US-02".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
        PlantProfile {
            id: PlantId::from("DE-01"),
            company: CompanyCode::from("DE01"),
            name: "Weil am Rhein".into(),
            city: "Weil".into(),
            country_iso2: "DE".into(),
            calendar_id: "DE-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
        PlantProfile {
            id: PlantId::from("MX-01"),
            company: CompanyCode::from("MX01"),
            name: "Monterrey".into(),
            city: "Monterrey".into(),
            country_iso2: "MX".into(),
            calendar_id: "MX-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
    ];
    if include_jp_missing_fx {
        companies.push(CompanyProfile {
            code: CompanyCode::from("JP01"),
            legal_name: "VoltTrack Japan KK".into(),
            country_iso2: "JP".into(),
            functional_currency: Currency::JPY,
            tax_id: "JP123456789".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        });
        plants.push(PlantProfile {
            id: PlantId::from("JP-01"),
            company: CompanyCode::from("JP01"),
            name: "Osaka".into(),
            city: "Osaka".into(),
            country_iso2: "JP".into(),
            calendar_id: "JP-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        });
    }

    let mut fx = FxTable::new();
    let mut fx_rates_vec = Vec::new();
    for (dt, eur_usd_s, usd_mxn_s) in [
        (d(2026, 1, 1), "1.0800", "17.2000"),
        (d(2026, 3, 1), "1.0950", "17.7000"),
        (d(2026, 6, 30), "1.1080", "18.1500"),
        (d(2026, 12, 31), "1.1250", "18.6000"),
        (d(2027, 1, 5), "1.0833", "18.6000"),
    ] {
        let eur_usd = dec(eur_usd_s);
        let usd_mxn = dec(usd_mxn_s);
        let eur_mxn = (eur_usd * usd_mxn).round_dp(6);
        fx.add_rate(Currency::EUR, Currency::USD, eur_usd, dt, "ECB").unwrap();
        fx.add_rate(Currency::USD, Currency::MXN, usd_mxn, dt, "BANXICO").unwrap();
        fx.add_rate(Currency::EUR, Currency::MXN, eur_mxn, dt, "CROSS").unwrap();
        fx_rates_vec.push(FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: eur_usd,
            as_of: dt,
            source: "ECB".into(),
        });
        fx_rates_vec.push(FxRate {
            from: Currency::USD,
            to: Currency::MXN,
            rate: usd_mxn,
            as_of: dt,
            source: "BANXICO".into(),
        });
        fx_rates_vec.push(FxRate {
            from: Currency::EUR,
            to: Currency::MXN,
            rate: eur_mxn,
            as_of: dt,
            source: "CROSS".into(),
        });
    }

    // Company-specific valuation policies: DE01 holds VT-DUAL-STD as FinishedGoods StandardCost(100 EUR)
    // while MX01 holds VT-DUAL-STD as Raw StandardCost(2000 MXN)!
    let mut base_policy = LedgerPolicy::new(Currency::USD)
        .with_writer("rt-seed")
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);
    if include_jp_missing_fx {
        base_policy.register_company_currency("JP01", Currency::JPY);
    }
    base_policy.fx_table = fx.clone();
    base_policy.register_part(PartValuationConfig::new(
        "VT-MOTOR-IEC100",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    base_policy.register_part(PartValuationConfig::new(
        "VT-CABLE-400V",
        Unit::M,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    base_policy.register_part(PartValuationConfig::new(
        "VT-SLIPRING-8P",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::EUR,
    ));
    base_policy.register_part(PartValuationConfig::new(
        "VT-MCR-600-ATEX",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));
    base_policy.register_company_part(
        "DE01",
        PartValuationConfig::new(
            "VT-DUAL-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec("100.00"),
            },
            InventoryClass::FinishedGoods,
            Currency::EUR,
        ),
    );
    base_policy.register_company_part(
        "MX01",
        PartValuationConfig::new(
            "VT-DUAL-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec("2000.00"),
            },
            InventoryClass::Raw,
            Currency::MXN,
        ),
    );

    // Seed live stock across US-01, US-02, DE-01, MX-01 (and JP-01 if enabled)
    for (co, pl, sloc, part, qty, unit, uc, dt, ref_id) in [
        ("US01", "US-01", "RAW1", "VT-MOTOR-IEC100", dec("10"), Unit::Ea, dec("1000.00"), d(2026, 2, 10), "PO-SEED-US1"),
        ("US01", "US-02", "RAW1", "VT-MOTOR-IEC100", dec("4"), Unit::Ea, dec("1050.00"), d(2026, 2, 11), "PO-SEED-US2"),
        ("US01", "US-01", "FG01", "VT-MCR-600-ATEX", dec("5"), Unit::Ea, dec("3800.00"), d(2026, 2, 12), "PO-SEED-FG"),
        ("DE01", "DE-01", "RAW1", "VT-MOTOR-IEC100", dec("8"), Unit::Ea, dec("950.00"), d(2026, 3, 4), "PO-SEED-DE1"),
        ("DE01", "DE-01", "FG01", "VT-SLIPRING-8P", dec("10"), Unit::Ea, dec("520.00"), d(2026, 3, 5), "PO-SEED-DE2"),
        ("DE01", "DE-01", "FG01", "VT-DUAL-STD", dec("12"), Unit::Ea, dec("100.00"), d(2026, 3, 6), "PO-SEED-DUAL-DE"),
        ("MX01", "MX-01", "RAW1", "VT-MOTOR-IEC100", dec("2"), Unit::Ea, dec("20000.00"), d(2026, 4, 2), "PO-SEED-MX1"),
        ("MX01", "MX-01", "RAW1", "VT-DUAL-STD", dec("3"), Unit::Ea, dec("2000.00"), d(2026, 4, 3), "PO-SEED-DUAL-MX"),
    ] {
        LedgerService::post_movement(
            &store,
            &admin,
            &base_policy,
            MovementRequest::goods_receipt_po(co, pl, sloc, part, Qty::new(qty, unit), uc, dt, ref_id),
        )
        .unwrap();
    }

    let fin = FinanceEngine::new("rt-seed");

    // Seed manual journals in US01 and DE01 (plus JP01 if enabled)
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-US-SEED-01".into(),
            company: CompanyCode::from("US01"),
            posting_date: d(2026, 3, 15),
            document_date: d(2026, 3, 15),
            period: FiscalPeriod::new(2026, 3).unwrap(),
            reference: "US-REV-1".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("5000.00"), Currency::USD, "US receipt"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("5000.00"), Currency::USD, "US rev"),
            ],
        },
    )
    .unwrap();

    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-DE-SECRET-01".into(),
            company: CompanyCode::from("DE01"),
            posting_date: d(2026, 4, 10),
            document_date: d(2026, 4, 10),
            period: FiscalPeriod::new(2026, 4).unwrap(),
            reference: "DE-REV-1".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("4000.00"), Currency::EUR, "DE receipt"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("4000.00"), Currency::EUR, "DE rev"),
            ],
        },
    )
    .unwrap();

    if include_jp_missing_fx {
        fin.post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-JP-01".into(),
                company: CompanyCode::from("JP01"),
                posting_date: d(2026, 5, 10),
                document_date: d(2026, 5, 10),
                period: FiscalPeriod::new(2026, 5).unwrap(),
                reference: "JP-REV-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("150000"), Currency::JPY, "JP cash"),
                    JournalLine::credit(accounts::PRODUCT_REVENUE, dec("150000"), Currency::JPY, "JP rev"),
                ],
            },
        )
        .unwrap();
    }

    // Open foreign-currency USD AR invoices in BOTH MX01 (MXN) and DE01 (EUR) for FAGL_FCV multi-ccy test!
    // MX01: 10,000 USD booked at 17.70 MXN/USD -> revalued at 18.60 = +9,000.00 MXN (= 483.87 USD)
    let mx_ar = make_ar_invoice("AR-MX-USD-01", "MX01", Currency::USD, dec("17.70"), d(2026, 3, 10), dec("10000.00"));
    fin.post_ar_invoice(&store, &admin, &mx_ar, Currency::MXN, Some(AccountCode::from(accounts::PRODUCT_REVENUE))).unwrap();

    // DE01: 10,000 USD booked on 2026-03-10 at 1 / 1.0950 = 0.913242 EUR/USD
    // Revalued at 2026-12-31 closing rate 1 / 1.1250 = 0.888889 EUR/USD -> unrealized EUR loss!
    let de_ar = make_ar_invoice("AR-DE-USD-01", "DE01", Currency::USD, dec("0.913242"), d(2026, 3, 10), dec("10000.00"));
    fin.post_ar_invoice(&store, &admin, &de_ar, Currency::EUR, Some(AccountCode::from(accounts::PRODUCT_REVENUE))).unwrap();

    // Close periods 2026-01..2026-11 (and 2026-12 if requested)
    let max_m = if close_december_2026 { 12 } else { 11 };
    let co_list: Vec<&str> = if include_jp_missing_fx {
        vec!["US01", "DE01", "MX01", "JP01"]
    } else {
        vec!["US01", "DE01", "MX01"]
    };
    for co_code in co_list {
        let co = CompanyCode::from(co_code);
        for m in 1u8..=max_m {
            fin.close_period(&store, &admin, &co, FiscalPeriod::new(2026, m).unwrap())
                .unwrap();
        }
    }

    // EventStore-backed POs in US01 (Approved, Draft, Cancelled, Meter PO) and DE01 (Approved)
    let mut po_us_open = PurchaseOrder::draft(
        "PO-US-OPEN-01",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "IEC100 Motor".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2027, 1, 20)),
        }],
        &admin,
        &store,
        "rt-seed",
    )
    .unwrap();
    po_us_open.approve(&admin, &store, "rt-seed").unwrap();

    let mut po_us_meters = PurchaseOrder::draft(
        "PO-US-METER-01",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-CABLE-400V"),
            description: "400V Cable".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::M,
            unit_price: dec("20.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2027, 1, 20)),
        }],
        &admin,
        &store,
        "rt-seed",
    )
    .unwrap();
    po_us_meters.approve(&admin, &store, "rt-seed").unwrap();

    let po_us_draft = PurchaseOrder::draft(
        "PO-US-DRAFT-01",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "Draft Motor PO".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &admin,
        &store,
        "rt-seed",
    )
    .unwrap();

    let mut po_us_cancelled = PurchaseOrder::draft(
        "PO-US-CANCEL-01",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "Cancelled Motor PO".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &admin,
        &store,
        "rt-seed",
    )
    .unwrap();
    po_us_cancelled.cancel("obsolete", &admin, &store, "rt-seed").unwrap();

    let mut po_de_secret = PurchaseOrder::draft(
        "PO-DE-SECRET-99",
        CompanyCode::from("DE01"),
        PlantId::from("DE-01"),
        VendorId::from("VEND-1"),
        Currency::EUR,
        Currency::EUR,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "Secret DE Motor PO".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("950.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &admin,
        &store,
        "rt-seed",
    )
    .unwrap();
    po_de_secret.approve(&admin, &store, "rt-seed").unwrap();

    // Snapshot-ONLY POs (NOT drafted in EventStore!) to prove snapshot-backed POs enforce
    // status (Received/Invoiced/Closed) AND cumulative open_qty across repeated receipts!
    let snap_po_open = PurchaseOrder {
        id: "PO-US-SNAP-OPEN".into(),
        company: CompanyCode::from("US01"),
        plant: PlantId::from("US-01"),
        vendor_id: VendorId::from("VEND-1"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Approved,
        rfq_id: None,
        created_by: "seed".into(),
        approved_by: Some("seed".into()),
        created_at: Utc::now(),
        approved_at: Some(Utc::now()),
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "Snapshot Approved PO".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        receipts: vec![],
        cancel_reason: None,
    };
    let mut snap_po_received = snap_po_open.clone();
    snap_po_received.id = "PO-US-SNAP-RECV".into();
    snap_po_received.status = PoStatus::Received;
    snap_po_received.lines[0].received_qty = dec("10");

    let mut snap_po_invoiced = snap_po_open.clone();
    snap_po_invoiced.id = "PO-US-SNAP-INV".into();
    snap_po_invoiced.status = PoStatus::Invoiced;
    snap_po_invoiced.lines[0].received_qty = dec("10");

    let mut snap_po_closed = snap_po_open.clone();
    snap_po_closed.id = "PO-US-SNAP-CLOSED".into();
    snap_po_closed.status = PoStatus::Closed;
    snap_po_closed.lines[0].received_qty = dec("10");

    // Sales orders in US01 (with confidential US description) and DE01 (for OData HEAD test)
    let so_us = SalesOrder::create(
        "SO-US-001",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        CustomerId::from("CUST-US-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 5, 1),
        d(2026, 6, 1),
        vec![SalesOrderLine {
            line_no: 1,
            part_id: PartId::from("VT-US-SECRET-DESC"),
            description: "TOP-SECRET-US-CUSTOMER-SPEC".into(),
            ordered_qty: dec("1"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("5000.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("5000.00"),
            line_total: dec("5000.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(PlantId::from("US-01")),
            fulfillment_path: None,
            promised_date: None,
        }],
        None,
        &admin,
        &store,
        "rt-seed",
    )
    .unwrap();

    let so_de = SalesOrder::create(
        "SO-DE-001",
        CompanyCode::from("DE01"),
        PlantId::from("DE-01"),
        CustomerId::from("CUST-DE-1"),
        None,
        None,
        Currency::EUR,
        Currency::EUR,
        Decimal::ONE,
        d(2026, 5, 1),
        d(2026, 6, 1),
        vec![SalesOrderLine {
            line_no: 1,
            part_id: PartId::from("VT-SLIPRING-8P"),
            description: "DE Slip Ring Order".into(),
            ordered_qty: dec("2"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("800.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("800.00"),
            line_total: dec("1600.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(PlantId::from("DE-01")),
            fulfillment_path: None,
            promised_date: None,
        }],
        None,
        &admin,
        &store,
        "rt-seed",
    )
    .unwrap();

    let mrp_input = MrpInput {
        planning_date: d(2027, 1, 5),
        calendar: BusinessCalendar::standard_mon_fri("VOLTTRACK"),
        parts: vec![
            MrpPart {
                part_id: PartId::from("VT-MCR-600-ATEX"),
                plant: PlantId::from("US-01"),
                lead_days: 5,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("3800.00"),
            },
            MrpPart {
                part_id: PartId::from("VT-MOTOR-IEC100"),
                plant: PlantId::from("US-01"),
                lead_days: 10,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("1000.00"),
            },
            MrpPart {
                part_id: PartId::from("VT-SLIPRING-8P"),
                plant: PlantId::from("DE-01"),
                lead_days: 6,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("520.00"),
            },
            MrpPart {
                part_id: PartId::from("VT-US-SECRET-DESC"),
                plant: PlantId::from("MX-01"),
                lead_days: 3,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("4500.00"),
            },
        ],
        bom_edges: vec![
            BomEdge::new("VT-MCR-600-ATEX", "VT-MOTOR-IEC100", dec("1")),
            BomEdge::new("VT-MCR-600-ATEX", "VT-SLIPRING-8P", dec("1")),
        ],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![ScheduledReceipt {
            id: "SR-US-VALID-01".into(),
            part_id: PartId::from("VT-MOTOR-IEC100"),
            plant: PlantId::from("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(2027, 1, 15),
            qty: dec("5"),
        }],
        independent_demands: vec![],
    };

    let mut valuation_policies = BTreeMap::new();
    let mut serializable_policy = base_policy.clone();
    serializable_policy.fx_table = FxTable::new();
    let pol_val = serde_json::to_value(&serializable_policy).unwrap();
    for co in ["US01", "DE01", "MX01"] {
        valuation_policies.insert(co.to_string(), pol_val.clone());
    }

    let snapshot = ErpStateSnapshot {
        schema_version: 1,
        workspace_name: "RT Regression Workspace".into(),
        fiscal_year: 2026,
        companies,
        plants,
        fx_table: FxRateList::from_rates(fx_rates_vec),
        valuation_policies,
        vendors: vec![Vendor {
            id: VendorId::from("VEND-1"),
            name: "Vendor One".into(),
            country: "US".into(),
            tax_id: None,
            default_currency: Currency::USD,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: None,
            notes: None,
        }],
        purchase_orders: vec![
            po_us_open,
            po_us_meters,
            po_us_draft,
            po_us_cancelled,
            po_de_secret,
            snap_po_open,
            snap_po_received,
            snap_po_invoiced,
            snap_po_closed,
        ],
        mrp_input: Some(mrp_input),
        sales_orders: vec![so_us, so_de],
        ..Default::default()
    };

    fs::write(
        root.join("state/erp_state.json"),
        serde_json::to_string_pretty(&snapshot).unwrap(),
    )
    .unwrap();
}

// ============================================================================
// P0 #1: MIGO 101 Over-Receipt, PO Status, Phantom PO, Unit Cost & Unit Compat
// ============================================================================

#[tokio::test]
async fn rt_p0_01_migo101_over_receipt_status_phantom_po_unit_cost_and_units() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let us_wh = [
        ("X-Bomcad-Actor", "us-wh"),
        ("X-Bomcad-Role", "warehouse"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];

    // 1. Reject Draft (422), Cancelled (422), Received (409), Invoiced (409), Closed (409)
    for (po_id, expected_status) in [
        ("PO-US-DRAFT-01", 422),
        ("PO-US-CANCEL-01", 422),
        ("PO-US-SNAP-RECV", 409),
        ("PO-US-SNAP-INV", 409),
        ("PO-US-SNAP-CLOSED", 409),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/procure/receive",
            &us_wh,
            Some(&json!({
                "po_id": po_id,
                "part_id": "VT-MOTOR-IEC100",
                "qty": "1",
                "sloc": "RAW1",
                "posting_date": "2027-01-05"
            })),
        )
        .await;
        assert_eq!(st, expected_status, "PO {po_id} should return {expected_status}, got {st}: {body}");
    }

    // 2. Reject fabricated phantom PO ID even with explicit unit_cost > 0 -> 404!
    let (st_phantom, body_phantom) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-PHANTOM-999",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "sloc": "RAW1",
            "unit_cost": "1000.00",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_phantom, 404, "fabricated phantom PO must return 404: {body_phantom}");

    // 3. Reject conflicting unit_cost override on matched PO -> 422
    let (st_uc, body_uc) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-US-OPEN-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "sloc": "RAW1",
            "unit_cost": "1.00",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_uc, 422, "conflicting unit_cost override must fail with 422: {body_uc}");

    // 4. Reject unknown unit ("widgets") and incompatible unit ("kg" on "ea" PO) -> 422
    for bad_u in ["widgets", "kg"] {
        let (st_u, body_u) = http_json(
            addr,
            "POST",
            "/api/procure/receive",
            &us_wh,
            Some(&json!({
                "po_id": "PO-US-OPEN-01",
                "part_id": "VT-MOTOR-IEC100",
                "qty": "1",
                "unit": bad_u,
                "sloc": "RAW1",
                "posting_date": "2027-01-05"
            })),
        )
        .await;
        assert_eq!(st_u, 422, "bad/incompatible unit '{bad_u}' must return 422: {body_u}");
    }

    // 5. Compatible unit conversion on meter PO ("cm" -> "m": 250 cm = 2.5 m <= 5 m) succeeds,
    //    and 300 cm (3.0 m > 2.5 m remaining) fails with 422!
    let (st_cm_ok, body_cm_ok) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-US-METER-01",
            "part_id": "VT-CABLE-400V",
            "qty": "250",
            "unit": "cm",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_cm_ok, 200, "compatible cm->m receipt should succeed: {body_cm_ok}");
    assert_eq!(body_cm_ok["data"]["movement"]["qty"], "2.5");
    assert_eq!(body_cm_ok["data"]["movement"]["unit"], "m");

    let (st_cm_over, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-US-METER-01",
            "part_id": "VT-CABLE-400V",
            "qty": "300",
            "unit": "cm",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_cm_over, 422, "over-receipt after unit conversion must fail with 422");

    // 6. Enforce open_qty across repeated receipts on SNAPSHOT-BACKED PO (`PO-US-SNAP-OPEN`, qty=10)!
    let (st_s1, body_s1) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-US-SNAP-OPEN",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "6",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_s1, 200, "first partial receipt on snapshot PO failed: {body_s1}");
    assert_eq!(body_s1["data"]["po_status"], "partially_received");

    let (st_s2_over, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-US-SNAP-OPEN",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "5",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_s2_over, 422, "over-receipt on snapshot-backed PO must fail with 422");

    let (st_s3_fin, body_s3_fin) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-US-SNAP-OPEN",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "4",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_s3_fin, 200, "completing snapshot PO failed: {body_s3_fin}");
    assert_eq!(body_s3_fin["data"]["po_status"], "received");

    let (st_s4_closed, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-US-SNAP-OPEN",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_s4_closed, 409, "further receipt on fully received snapshot PO must return 409");

    // 7. Legitimate authorized scheduled_receipt (`SR-US-VALID-01`, qty=5) succeeds up to 5 and blocks over-receipt!
    let (st_sr_ok, body_sr_ok) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "SR-US-VALID-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "4",
            "sloc": "RAW1",
            "unit_cost": "1000.00",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_sr_ok, 200, "authorized scheduled receipt should succeed: {body_sr_ok}");

    let (st_sr_over, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "SR-US-VALID-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "sloc": "RAW1",
            "unit_cost": "1000.00",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_sr_over, 422, "over-receipt on scheduled receipt must fail with 422");
}

// ============================================================================
// P0 #2: Serialize Phase 3 Mutations — Zero Concurrent TOCTOU Races
// ============================================================================

#[tokio::test]
async fn rt_p0_02_concurrent_phase3_mutations_serialized_zero_toctou() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let store = state.store();
    let addr = spawn_server(state).await;

    const N: usize = 8;

    // 1. Concurrent duplicate JE ID race -> exactly 1 succeeds (200), 7 rejected (422)
    {
        let barrier = Arc::new(Barrier::new(N));
        let mut handles = Vec::new();
        for _ in 0..N {
            let b = barrier.clone();
            handles.push(tokio::spawn(async move {
                b.wait().await;
                let (st, _) = http_json(
                    addr,
                    "POST",
                    "/api/finance/journal",
                    &[("X-Bomcad-Actor", "acct"), ("X-Bomcad-Role", "accountant")],
                    Some(&json!({
                        "id": "JE-CONC-DUP-01",
                        "company": "US01",
                        "posting_date": "2027-01-05",
                        "description": "Concurrent duplicate JE test",
                        "lines": [
                            { "account": "5300", "side": "debit", "amount": "100.00" },
                            { "account": "2100", "side": "credit", "amount": "100.00" }
                        ]
                    })),
                )
                .await;
                st
            }));
        }
        let mut ok_cnt = 0;
        let mut rej_cnt = 0;
        for h in handles {
            match h.await.unwrap() {
                200 => ok_cnt += 1,
                422 | 409 => rej_cnt += 1,
                other => panic!("unexpected status {other}"),
            }
        }
        assert_eq!(ok_cnt, 1, "exactly 1 duplicate JE post may succeed");
        assert_eq!(rej_cnt, N - 1);
    }

    // 2. Concurrent double-reversal race -> exactly 1 succeeds (200), 7 rejected (409)
    {
        let barrier = Arc::new(Barrier::new(N));
        let mut handles = Vec::new();
        for _ in 0..N {
            let b = barrier.clone();
            handles.push(tokio::spawn(async move {
                b.wait().await;
                let (st, _) = http_json(
                    addr,
                    "POST",
                    "/api/finance/journal/JE-CONC-DUP-01/reverse",
                    &[("X-Bomcad-Actor", "acct"), ("X-Bomcad-Role", "accountant")],
                    Some(&json!({ "reversal_date": "2027-01-06", "reason": "Race test" })),
                )
                .await;
                st
            }));
        }
        let mut ok_cnt = 0;
        let mut conflict_cnt = 0;
        for h in handles {
            match h.await.unwrap() {
                200 => ok_cnt += 1,
                409 => conflict_cnt += 1,
                other => panic!("unexpected status {other}"),
            }
        }
        assert_eq!(ok_cnt, 1, "exactly 1 concurrent reversal may succeed");
        assert_eq!(conflict_cnt, N - 1);
    }

    // 3. Concurrent duplicate PO creation race -> exactly 1 succeeds (200), 7 rejected (422)
    {
        let barrier = Arc::new(Barrier::new(N));
        let mut handles = Vec::new();
        for _ in 0..N {
            let b = barrier.clone();
            handles.push(tokio::spawn(async move {
                b.wait().await;
                let (st, _) = http_json(
                    addr,
                    "POST",
                    "/api/procure/orders",
                    &[("X-Bomcad-Actor", "buyer"), ("X-Bomcad-Role", "buyer")],
                    Some(&json!({
                        "po_id": "PO-CONC-DUP-01",
                        "company": "US01",
                        "plant": "US-01",
                        "vendor_id": "VEND-1",
                        "auto_approve": true,
                        "part_id": "VT-MOTOR-IEC100",
                        "qty": "10",
                        "unit_price": "1000.00"
                    })),
                )
                .await;
                st
            }));
        }
        let mut ok_cnt = 0;
        for h in handles {
            if h.await.unwrap() == 200 {
                ok_cnt += 1;
            }
        }
        assert_eq!(ok_cnt, 1, "exactly 1 concurrent PO draft with same ID may succeed");
    }

    // 4. Concurrent MIGO 101 over-receipt race (8 x qty=6 against ordered=10) -> exactly 1 succeeds!
    {
        let barrier = Arc::new(Barrier::new(N));
        let mut handles = Vec::new();
        for _ in 0..N {
            let b = barrier.clone();
            handles.push(tokio::spawn(async move {
                b.wait().await;
                let (st, _) = http_json(
                    addr,
                    "POST",
                    "/api/procure/receive",
                    &[("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")],
                    Some(&json!({
                        "po_id": "PO-CONC-DUP-01",
                        "part_id": "VT-MOTOR-IEC100",
                        "qty": "6",
                        "sloc": "RAW1",
                        "posting_date": "2027-01-05"
                    })),
                )
                .await;
                st
            }));
        }
        let mut ok_cnt = 0;
        let mut rej_cnt = 0;
        for h in handles {
            match h.await.unwrap() {
                200 => ok_cnt += 1,
                422 | 409 => rej_cnt += 1,
                other => panic!("unexpected status {other}"),
            }
        }
        assert_eq!(ok_cnt, 1, "only 1 qty=6 receipt can fit in ordered_qty=10");
        assert_eq!(rej_cnt, N - 1);
    }

    // 5. Concurrent STO rescue negative-stock race (8 x qty=10 against US-01 on_hand=16) -> exactly 1 succeeds!
    {
        let barrier = Arc::new(Barrier::new(N));
        let mut handles = Vec::new();
        for _ in 0..N {
            let b = barrier.clone();
            handles.push(tokio::spawn(async move {
                b.wait().await;
                let (st, _) = http_json(
                    addr,
                    "POST",
                    "/api/sales/sto-rescue",
                    &[("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")],
                    Some(&json!({
                        "from_plant": "US-01",
                        "to_plant": "MX-01",
                        "part_id": "VT-MOTOR-IEC100",
                        "qty": "10",
                        "to_sloc": "RAW1",
                        "posting_date": "2027-01-05"
                    })),
                )
                .await;
                st
            }));
        }
        let mut ok_cnt = 0;
        let mut rej_cnt = 0;
        for h in handles {
            match h.await.unwrap() {
                200 => ok_cnt += 1,
                422 => rej_cnt += 1,
                other => panic!("unexpected status {other}"),
            }
        }
        assert_eq!(ok_cnt, 1, "only 1 qty=10 rescue can fit in available=16");
        assert_eq!(rej_cnt, N - 1);
    }

    // Verify zero InTransit stranding and exact per-account reconciliation across US01 & MX01
    for co in ["US01", "MX01"] {
        let ledger = StockLedger::project(&*store, &CompanyCode::from(co)).unwrap();
        let recon = ledger.reconcile();
        assert!(recon.is_reconciled, "{co} must remain reconciled: {recon:?}");
        assert_eq!(recon.gl_in_transit_1390, Decimal::ZERO);
    }
}

// ============================================================================
// P0 #3 & P0 #4: STO Rescue Atomic Rollback, Zero/Neg Unit Cost & Multi-Co Policy
// ============================================================================

#[tokio::test]
async fn rt_p0_03_and_04_sto_rescue_unit_cost_backdate_atomicity_and_company_parts_policy() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let store = state.store();
    let addr = spawn_server(state).await;

    let wh = [("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")];

    // 1. Reject unit_cost <= 0 BEFORE writing any events (zero stock stranded in 1390!)
    let seq_before = store.latest_seq().unwrap();
    for bad_cost in ["0", "-25.00"] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/sales/sto-rescue",
            &wh,
            Some(&json!({
                "from_plant": "US-01",
                "to_plant": "MX-01",
                "part_id": "VT-MOTOR-IEC100",
                "qty": "2",
                "unit_cost": bad_cost,
                "posting_date": "2027-01-05"
            })),
        )
        .await;
        assert_eq!(st, 422, "unit_cost={bad_cost} must return 422: {body}");
    }
    assert_eq!(
        store.latest_seq().unwrap(),
        seq_before,
        "zero events may be appended on invalid unit_cost"
    );

    // 2. Receiver has a later-dated movement (2027-01-20); backdated STO rescue on 2027-01-05
    //    MUST fail atomically with ZERO stock stranded in 1390 InTransit!
    let (st_future, _) = http_json(
        addr,
        "POST",
        "/api/sales/sto-rescue",
        &wh,
        Some(&json!({
            "from_plant": "US-01",
            "to_plant": "MX-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "to_sloc": "RAW1",
            "posting_date": "2027-01-20"
        })),
    )
    .await;
    assert_eq!(st_future, 200);

    let us_before = StockLedger::project(&*store, &CompanyCode::from("US01")).unwrap();
    let us_on_hand_before = us_before
        .summary_filtered(&PartId::from("VT-MOTOR-IEC100"), Some(&PlantId::from("US-01")), None)
        .unrestricted;
    let (st_backdate, body_bd) = http_json(
        addr,
        "POST",
        "/api/sales/sto-rescue",
        &wh,
        Some(&json!({
            "from_plant": "US-01",
            "to_plant": "MX-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "to_sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_backdate, 422, "backdated STO rescue must be rejected: {body_bd}");

    let us_after = StockLedger::project(&*store, &CompanyCode::from("US01")).unwrap();
    assert_eq!(
        us_after
            .summary_filtered(&PartId::from("VT-MOTOR-IEC100"), Some(&PlantId::from("US-01")), None)
            .unrestricted,
        us_on_hand_before,
        "donor stock must be completely untouched on failed STO rescue"
    );
    assert_eq!(
        us_after.reconcile().gl_in_transit_1390,
        Decimal::ZERO,
        "ZERO stock may strand in 1390 InTransit"
    );
    assert!(us_after.reconcile().is_reconciled);

    // 3. Multi-company STO rescue where DE01 holds VT-DUAL-STD as FinishedGoods StandardCost(100 EUR)
    //    and MX01 holds VT-DUAL-STD as Raw StandardCost(2000 MXN):
    //    Company-keyed LedgerPolicy keeps BOTH classes & standard costs intact AND reconciles all 6 accounts!
    let (st_dual, body_dual) = http_json(
        addr,
        "POST",
        "/api/sales/sto-rescue",
        &wh,
        Some(&json!({
            "from_plant": "DE-01",
            "to_plant": "MX-01",
            "part_id": "VT-DUAL-STD",
            "qty": "4",
            "to_sloc": "RAW1",
            "posting_date": "2027-01-10"
        })),
    )
    .await;
    assert_eq!(st_dual, 200, "multi-company differing class/std-cost STO failed: {body_dual}");
    assert_eq!(body_dual["data"]["all_gl_reconciled"], true);

    let de_ledger = StockLedger::project(&*store, &CompanyCode::from("DE01")).unwrap();
    let mx_ledger = StockLedger::project(&*store, &CompanyCode::from("MX01")).unwrap();
    assert!(de_ledger.reconcile().is_reconciled, "DE01 must reconcile per-account");
    assert!(mx_ledger.reconcile().is_reconciled, "MX01 must reconcile per-account");
    assert_eq!(de_ledger.reconcile().gl_in_transit_1390, Decimal::ZERO);
    // DE01 kept 8 units * 100 EUR in FG (1320), MX01 has:
    //   2*20000 (seed MOTOR) + 1*1000*18.60 (STO MOTOR) + (3+4)*2000 (DUAL std) = 72,600.00 MXN in Raw (1300)!
    assert_eq!(de_ledger.reconcile().gl_fg_1320, dec("6000.00")); // 10*520 SLIPRING + 8*100 DUAL
    assert_eq!(mx_ledger.reconcile().gl_raw_1300, dec("72600.00"));
    let mx_dual_pos = mx_ledger
        .positions()
        .find(|p| p.key.part_id.as_str() == "VT-DUAL-STD" && p.key.bucket == StockBucket::Unrestricted)
        .unwrap();
    assert_eq!(mx_dual_pos.inventory_class, InventoryClass::Raw);
    assert_eq!(mx_dual_pos.on_hand, dec("7"));
    assert_eq!(mx_dual_pos.total_value(), dec("14000.00"));
}

// ============================================================================
// P0 #5: Block Manual FB01/FB50 Postings to Inventory Control Accounts
// ============================================================================

#[tokio::test]
async fn rt_p0_05_block_manual_fb50_postings_to_inventory_control_accounts() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let store = state.store();
    let addr = spawn_server(state).await;

    let acct = [("X-Bomcad-Actor", "us-acct"), ("X-Bomcad-Role", "accountant")];
    let seq_before = store.latest_seq().unwrap();

    for inv_acct in ["1300", "1310", "1320", "1330", "1340", "1390"] {
        // Test debit to inventory control account
        let (st_dr, body_dr) = http_json(
            addr,
            "POST",
            "/api/finance/journal",
            &acct,
            Some(&json!({
                "company": "US01",
                "posting_date": "2027-01-05",
                "description": "Attempt manual inventory debit",
                "lines": [
                    { "account": inv_acct, "side": "debit", "amount": "500.00" },
                    { "account": "1100", "side": "credit", "amount": "500.00" }
                ]
            })),
        )
        .await;
        assert_eq!(st_dr, 422, "manual debit to {inv_acct} must be blocked with 422: {body_dr}");
        assert!(
            body_dr["error"].as_str().unwrap().contains("LedgerService"),
            "error should direct caller to LedgerService: {body_dr}"
        );

        // Test credit to inventory control account
        let (st_cr, body_cr) = http_json(
            addr,
            "POST",
            "/api/finance/journal",
            &acct,
            Some(&json!({
                "company": "US01",
                "posting_date": "2027-01-05",
                "description": "Attempt manual inventory credit",
                "lines": [
                    { "account": "1100", "side": "debit", "amount": "500.00" },
                    { "account": inv_acct, "side": "credit", "amount": "500.00" }
                ]
            })),
        )
        .await;
        assert_eq!(st_cr, 422, "manual credit to {inv_acct} must be blocked with 422: {body_cr}");
    }

    assert_eq!(store.latest_seq().unwrap(), seq_before, "no manual inventory JE may persist");
}

// ============================================================================
// P0 #6 & P1: GET /api/finance/periods (Multi-Currency FAGL_FCV, Active Reval Deltas,
//             ?as_of=, Missing FX Rate, Period 13 Lock, Dynamic next_open_period, Plant Gate)
// ============================================================================

#[tokio::test]
async fn rt_p0_06_and_p1_finance_periods_fagl_fcv_and_ob52_invariants() {
    let tmp = tempfile::tempdir().unwrap();
    // Leave 2026-12 OPEN so we can test closing 2026-13 locking 2026-12! Include JP01 with missing FX!
    build_rt_workspace(tmp.path(), true, false);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let store = state.store();
    let admin = Actor::system_admin("rt-ctrl");
    let fin = FinanceEngine::new("rt-test");

    // Close 2026-13 on US01 while 2026-12 remains Open -> 2026-12's posting_allowed must be false!
    fin.close_period(
        &*store,
        &admin,
        &CompanyCode::from("US01"),
        FiscalPeriod::new(2026, 13).unwrap(),
    )
    .unwrap();

    let addr = spawn_server(state.clone()).await;

    // 1. Multi-currency FAGL_FCV sum converted to USD + by-currency map + JPY missing FX (no 1.0 fallback!)
    let (st, body) = http_json(addr, "GET", "/api/finance/periods?fiscal_year=2026&as_of=2026-12-31", &[], None).await;
    assert_eq!(st, 200);
    let data = &body["data"];

    // US01 has 2026-12 Open but 2026-13 Closed -> 2026-12 posting_allowed MUST be false!
    let us_row = data["companies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["company"] == "US01")
        .unwrap();
    let us_p12 = us_row["periods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["period"] == "2026-12")
        .unwrap();
    assert_eq!(us_p12["status"], "open");
    assert_eq!(us_p12["locked_by_period_13"], true);
    assert_eq!(us_p12["posting_allowed"], false);

    // Since US01 has 2026-12 locked by 2026-13, next_open_period across all entities is 2027-01!
    assert_eq!(data["next_open_period"], "2027-01");

    // Close 2027-01 on US01 -> next_open_period dynamically advances to 2027-02!
    fin.close_period(
        &*store,
        &admin,
        &CompanyCode::from("US01"),
        FiscalPeriod::new(2027, 1).unwrap(),
    )
    .unwrap();
    let (st_adv, body_adv) = http_json(addr, "GET", "/api/finance/periods?fiscal_year=2026&as_of=2026-12-31", &[], None).await;
    assert_eq!(st_adv, 200);
    assert_eq!(body_adv["data"]["next_open_period"], "2027-02");

    // Check FAGL_FCV multi-currency conversion (DE01 EUR + MX01 MXN -> USD reporting currency)
    let fcv = &body["data"]["fx_revaluation_preview"];
    let by_ccy = fcv["total_unrealized_fx_6110_by_currency"].as_object().unwrap();
    assert!(by_ccy.contains_key("MXN"), "must expose MXN subtotal: {by_ccy:?}");
    assert!(by_ccy.contains_key("EUR"), "must expose EUR subtotal: {by_ccy:?}");
    let mxn_delta = dec(by_ccy["MXN"].as_str().unwrap());
    let eur_delta = dec(by_ccy["EUR"].as_str().unwrap());
    assert_eq!(mxn_delta, dec("9000.00"));
    assert!(eur_delta < Decimal::ZERO, "EUR strengthened vs USD so DE01 USD AR has unrealized EUR loss");

    let reported_usd = dec(fcv["total_unrealized_fx_6110"].as_str().unwrap());
    // Must be USD-converted sum (~483.87 + eur_delta * 1.125), NEVER raw 9000 + eur_delta!
    assert!(
        reported_usd.abs() < dec("1000.00"),
        "total_unrealized_fx_6110 must convert MXN & EUR to USD (got {reported_usd})"
    );

    // Check JP01 missing FX rate: NEVER falls back to 1.0, formats JPY with 0 decimals!
    let jp_ent = fcv["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["company"] == "JP01")
        .unwrap();
    assert_eq!(jp_ent["fx_rate_missing"], true);
    assert!(jp_ent["average_fx_rate"].is_null(), "missing FX must not fallback to 1.0");
    assert!(jp_ent["closing_fx_rate"].is_null());
    assert!(jp_ent["book_usd"].is_null());
    assert_eq!(jp_ent["book_balance_local"], "150000", "JPY must format with 0 minor units");
    assert!(fcv["total_cta_delta_usd"].is_null(), "incomplete CTA must be null when FX missing");

    // 2. Check `?as_of=2026-06-30` consolidates over `2026-01-01..=2026-06-30` with June closing FX!
    let (st_jun, body_jun) = http_json(
        addr,
        "GET",
        "/api/finance/periods?company=DE01&as_of=2026-06-30",
        &[],
        None,
    )
    .await;
    assert_eq!(st_jun, 200);
    let de_jun = &body_jun["data"]["fx_revaluation_preview"]["entities"][0];
    assert_eq!(
        dec(de_jun["closing_fx_rate"].as_str().unwrap()),
        dec("1.1080"),
        "as_of=2026-06-30 must use June closing rate 1.1080, not December 1.1250"
    );

    // 3. Revalue MX01 as of 2026-12-31 (non-reversing) -> active_revaluation_deltas parity!
    let fx_table = state.inner.snapshot.fx_table();
    fin.revalue_foreign_balances(
        &*store,
        &admin,
        &CompanyCode::from("MX01"),
        d(2026, 12, 31),
        &fx_table,
        false,
    )
    .unwrap();
    let (st_after_rev, body_after_rev) = http_json(
        addr,
        "GET",
        "/api/finance/periods?company=MX01&as_of=2026-12-31",
        &[],
        None,
    )
    .await;
    assert_eq!(st_after_rev, 200);
    assert!(
        body_after_rev["data"]["fx_revaluation_preview"]["open_foreign_items"]
            .as_array()
            .unwrap()
            .is_empty(),
        "already-revalued MX01 item must have 0 remaining delta via active_revaluation_deltas"
    );

    // 4. Plant-scoped actor (`X-Bomcad-Plants: DE-01`) must NOT see company-wide BS or AP/AR!
    let (st_pl, body_pl) = http_json(
        addr,
        "GET",
        "/api/finance/periods?company=DE01&as_of=2026-12-31",
        &[
            ("X-Bomcad-Actor", "de-plant-user"),
            ("X-Bomcad-Role", "planner"),
            ("X-Bomcad-Plants", "DE-01"),
        ],
        None,
    )
    .await;
    assert_eq!(st_pl, 200);
    let fcv_pl = &body_pl["data"]["fx_revaluation_preview"];
    assert_eq!(fcv_pl["restricted_for_plant_scope"], true);
    assert!(fcv_pl["entities"].as_array().unwrap().is_empty());
    assert!(fcv_pl["open_foreign_items"].as_array().unwrap().is_empty());
}

// ============================================================================
// P0 #7: OData RBAC HEAD Bypass Fix & Fail-Closed Parsing
// ============================================================================

#[tokio::test]
async fn rt_p0_07_odata_rbac_head_enforces_scoping_and_content_length() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let us_hdr = [
        ("X-Bomcad-Actor", "us-reader"),
        ("X-Bomcad-Role", "sales"),
        ("X-Bomcad-Companies", "US01"),
    ];

    // 1. HEAD on foreign single-entity DE01 sales order -> 403 Forbidden (NEVER 200 OK!) with empty body!
    let (st_head_foreign, _hdrs_f, body_head_foreign) = http_raw(
        addr,
        "HEAD",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder('SO-DE-001')",
        &us_hdr,
        None,
    )
    .await;
    assert_eq!(st_head_foreign, 403, "HEAD on foreign OData entity must return 403 Forbidden");
    assert!(body_head_foreign.is_empty(), "HEAD response body must be empty");

    // 2. HEAD on authorized single-entity US01 sales order -> 200 OK, empty body, Content-Length == GET length!
    let (st_get_ok, _hdrs_g, body_get_ok) = http_raw(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder('SO-US-001')",
        &us_hdr,
        None,
    )
    .await;
    assert_eq!(st_get_ok, 200);

    let (st_head_ok, hdrs_head_ok, body_head_ok) = http_raw(
        addr,
        "HEAD",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder('SO-US-001')",
        &us_hdr,
        None,
    )
    .await;
    assert_eq!(st_head_ok, 200);
    assert!(body_head_ok.is_empty());
    assert_eq!(
        hdrs_head_ok.get("content-length").map(String::as_str),
        Some(body_get_ok.len().to_string().as_str()),
        "HEAD Content-Length must match RBAC-filtered GET body length"
    );

    // 3. HEAD on collection returns filtered Content-Length (matching scoped GET, NOT unscoped admin GET!)
    let (st_admin_get, _, body_admin_get) = http_raw(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &[],
        None,
    )
    .await;
    assert_eq!(st_admin_get, 200);

    let (st_us_get, _, body_us_get) = http_raw(
        addr,
        "GET",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &us_hdr,
        None,
    )
    .await;
    assert_eq!(st_us_get, 200);
    assert!(body_us_get.len() < body_admin_get.len(), "US01 collection must exclude DE01 order");

    let (st_us_head, hdrs_us_head, body_us_head) = http_raw(
        addr,
        "HEAD",
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        &us_hdr,
        None,
    )
    .await;
    assert_eq!(st_us_head, 200);
    assert!(body_us_head.is_empty());
    assert_eq!(
        hdrs_us_head.get("content-length").map(String::as_str),
        Some(body_us_get.len().to_string().as_str()),
        "HEAD collection Content-Length must match RBAC-filtered GET length, not full dataset"
    );
}

// ============================================================================
// P0 #8: Symlink Escape on <workspace>/cad & resolve_mesh_url_for_part Hardening
// ============================================================================

#[cfg(unix)]
#[tokio::test]
async fn rt_p0_08_cad_symlink_escape_and_mesh_url_verification() {
    use std::os::unix::fs::symlink;

    let ws_tmp = tempfile::tempdir().unwrap();
    let outside_tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(ws_tmp.path(), false, true);

    // Place a secret mesh outside the workspace and symlink <workspace>/cad -> outside_tmp
    fs::write(outside_tmp.path().join("outside-secret.mesh"), b"SECRET-MESH-BYTES").unwrap();
    fs::remove_dir_all(ws_tmp.path().join("cad")).unwrap();
    symlink(outside_tmp.path(), ws_tmp.path().join("cad")).unwrap();

    // Also place malicious/unverified model paths in parts.json
    let parts_json = json!({
        "schema": 1,
        "parts": [
            {
                "id": "VT-MOTOR-IEC100",
                "name": "Motor",
                "unit": "ea",
                "models": [
                    { "file": "../server.sqlite" },
                    { "file": "cad/outside-secret.mesh" },
                    { "file": "cad/nonexistent.mesh" }
                ]
            },
            {
                "id": "VT-MCR-600-ATEX",
                "name": "Reel",
                "unit": "ea",
                "models": [
                    { "file": "cad/bad\0name.mesh" },
                    { "file": "cad/server.sqlite" }
                ]
            }
        ]
    });
    fs::write(
        ws_tmp.path().join("parts.json"),
        serde_json::to_string_pretty(&parts_json).unwrap(),
    )
    .unwrap();

    let state = AppState::open(ServerConfig::new(ws_tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // 1. Direct GET /cad/outside-secret.mesh MUST reject symlinked <workspace>/cad with 400!
    let (st_cad, _, body_cad) = http_raw(addr, "GET", "/cad/outside-secret.mesh", &[], None).await;
    assert_eq!(
        st_cad,
        400,
        "symlinked <workspace>/cad must be rejected with 400: {}",
        String::from_utf8_lossy(&body_cad)
    );

    // 2. GET /api/parts and /api/parts/{id}/360 MUST emit mesh_url: null (never list symlinked cad/
    //    and never emit unverified parts.json paths when available is empty!)
    let (st_dir, dir) = http_json(addr, "GET", "/api/parts", &[], None).await;
    assert_eq!(st_dir, 200);
    for p in dir["data"]["parts"].as_array().unwrap() {
        assert!(
            p["mesh_url"].is_null(),
            "symlinked/malicious/unverified mesh_url must be null, got {} for {}",
            p["mesh_url"],
            p["part_id"]
        );
    }
    let (st_360, p360) = http_json(addr, "GET", "/api/parts/VT-MOTOR-IEC100/360", &[], None).await;
    assert_eq!(st_360, 200);
    assert!(p360["data"]["part"]["mesh_url"].is_null());
}

// ============================================================================
// P1: Journal Overflow, Scale, FX Rounding Residual, Period-13 Reversal + Reason,
//     and Journal Explorer Plant Scoping + Un-truncated Multi-Currency Totals
// ============================================================================

#[tokio::test]
async fn rt_p1_journal_overflow_scale_fx_residual_p13_reversal_and_explorer() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), true, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let store = state.store();
    let admin = Actor::system_admin("rt-ctrl");
    let fin = FinanceEngine::new("rt-test");

    // Seed a Period-13 December adjustment entry while 2026-12 is CLOSED and 2026-13 is OPEN
    let p13 = FiscalPeriod::new(2026, 13).unwrap();
    fin.post_journal(
        &*store,
        &admin,
        JournalEntry {
            id: "JE-US-P13-01".into(),
            company: CompanyCode::from("US01"),
            posting_date: d(2026, 12, 31),
            document_date: d(2026, 12, 31),
            period: p13,
            reference: "YE-ACCRUAL".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("1200.00"), Currency::USD, "YE bonus"),
                JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("1200.00"), Currency::USD, "YE accrual"),
            ],
        },
    )
    .unwrap();

    let addr = spawn_server(state).await;
    let acct = [("X-Bomcad-Actor", "acct"), ("X-Bomcad-Role", "accountant")];

    // 1. Decimal::MAX overflow returns 422 (no panic!)
    let (st_ovf, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal",
        &acct,
        Some(&json!({
            "company": "US01",
            "posting_date": "2027-01-05",
            "lines": [
                { "account": "5300", "side": "debit", "amount": Decimal::MAX.to_string() },
                { "account": "5300", "side": "debit", "amount": "1.00" },
                { "account": "2100", "side": "credit", "amount": Decimal::MAX.to_string() }
            ]
        })),
    )
    .await;
    assert_eq!(st_ovf, 422, "Decimal overflow must return 422, never panic");

    // 2. Sub-minor-unit scale rejected with 422 (3 dp in USD, 1 dp in JPY)
    let (st_scale_usd, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal",
        &acct,
        Some(&json!({
            "company": "US01",
            "posting_date": "2027-01-05",
            "currency": "USD",
            "lines": [
                { "account": "5300", "side": "debit", "amount": "10.505" },
                { "account": "2100", "side": "credit", "amount": "10.505" }
            ]
        })),
    )
    .await;
    assert_eq!(st_scale_usd, 422, "3-decimal USD amount must fail with 422");

    let (st_scale_jpy, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal",
        &acct,
        Some(&json!({
            "company": "JP01",
            "posting_date": "2027-01-05",
            "currency": "JPY",
            "lines": [
                { "account": "5300", "side": "debit", "amount": "100.5" },
                { "account": "2100", "side": "credit", "amount": "100.5" }
            ]
        })),
    )
    .await;
    assert_eq!(st_scale_jpy, 422, "fractional JPY amount must fail with 422");

    // 3. Balanced 4-line foreign currency entry with 1-cent functional FX rounding residual
    //    (33.34 + 33.33 + 33.33 = 100.00 EUR at 1.0833 -> 36.12 + 36.11 + 36.11 = 108.34 vs 108.33 USD)
    //    MUST succeed cleanly with 200 and absorb the 0.01 residual deterministically!
    let (st_fx_ok, body_fx_ok) = http_json(
        addr,
        "POST",
        "/api/finance/journal",
        &acct,
        Some(&json!({
            "company": "US01",
            "posting_date": "2027-01-05",
            "currency": "EUR",
            "description": "Multi-line EUR split",
            "lines": [
                { "account": "5300", "side": "debit", "amount": "33.34" },
                { "account": "5300", "side": "debit", "amount": "33.33" },
                { "account": "5300", "side": "debit", "amount": "33.33" },
                { "account": "2100", "side": "credit", "amount": "100.00" }
            ]
        })),
    )
    .await;
    assert_eq!(st_fx_ok, 200, "balanced multi-line FX journal must absorb 1-cent residual: {body_fx_ok}");
    assert_eq!(body_fx_ok["data"]["trial_balance"]["is_balanced"], true);

    // 4. Period-13 December reversal succeeds when 2026-12 is closed & persists `reason`!
    let (st_p13_rev, body_p13_rev) = http_json(
        addr,
        "POST",
        "/api/finance/journal/JE-US-P13-01/reverse",
        &acct,
        Some(&json!({
            "company": "US01",
            "reversal_date": "2026-12-31",
            "reason": "Audit P13 reclass"
        })),
    )
    .await;
    assert_eq!(st_p13_rev, 200, "Period-13 December reversal must succeed: {body_p13_rev}");
    assert_eq!(body_p13_rev["data"]["entry"]["period"]["period"], 13);
    assert!(
        body_p13_rev["data"]["entry"]["reference"]
            .as_str()
            .unwrap()
            .contains("Audit P13 reclass"),
        "reversal reference must persist reason"
    );

    // 5. GET /api/finance/journal: plant scoping hides US-02 stock journals from US-01 actor!
    let (st_j_pl, body_j_pl) = http_json(
        addr,
        "GET",
        "/api/finance/journal?company=US01",
        &[
            ("X-Bomcad-Actor", "us01-wh"),
            ("X-Bomcad-Role", "warehouse"),
            ("X-Bomcad-Plants", "US-01"),
        ],
        None,
    )
    .await;
    assert_eq!(st_j_pl, 200);
    assert!(
        !body_j_pl["data"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["reference"] == "PO-SEED-US2"),
        "US-01 plant-scoped actor must not see US-02 stock journal PO-SEED-US2"
    );

    // 6. GET /api/finance/journal: limit=1 still computes full totals across ALL matched entries,
    //    and multi-currency query sets scalar total_debit/total_credit to null!
    let (st_j_lim, body_j_lim) =
        http_json(addr, "GET", "/api/finance/journal?limit=1", &[], None).await;
    assert_eq!(st_j_lim, 200);
    assert_eq!(body_j_lim["data"]["entries"].as_array().unwrap().len(), 1);
    let summary = &body_j_lim["data"]["summary"];
    assert!(summary["entry_count"].as_u64().unwrap() > 1, "entry_count must reflect ALL matched rows");
    assert_eq!(summary["returned_count"], 1);
    assert_eq!(summary["truncated"], true);
    assert!(summary["total_debit"].is_null(), "multi-currency scalar total_debit must be null");
    assert!(summary["total_credit"].is_null(), "multi-currency scalar total_credit must be null");
    let tbc = summary["totals_by_currency"].as_object().unwrap();
    assert!(tbc.contains_key("USD") && tbc.contains_key("EUR") && tbc.contains_key("MXN"));
}

// ============================================================================
// P1: GET /api/parts & /api/parts/{id}/360 Multi-Currency, FX Conversion & Scoping
// ============================================================================

#[tokio::test]
async fn rt_p1_parts_and_360_multicurrency_scoping_and_fx() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // 1. Multi-currency part VT-MOTOR-IEC100 has stock in USD, EUR, and MXN ->
    //    GET /api/parts returns total_value: null + total_value_by_currency.{USD, EUR, MXN}!
    let (st_dir, dir) = http_json(addr, "GET", "/api/parts", &[], None).await;
    assert_eq!(st_dir, 200);
    let motor = dir["data"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["part_id"] == "VT-MOTOR-IEC100")
        .unwrap();
    assert!(motor["total_value"].is_null(), "multi-currency part must not sum raw USD+EUR+MXN");
    let tvbc = motor["total_value_by_currency"].as_object().unwrap();
    assert!(tvbc.contains_key("USD") && tvbc.contains_key("EUR") && tvbc.contains_key("MXN"));

    // 2. GET /api/parts/VT-MCR-600-ATEX/360 converts EUR child VT-SLIPRING-8P (520 EUR) to USD
    //    at 1.125 = 585.00 USD (NOT 520.00!) with explicit currency metadata!
    let (st_360, p360) = http_json(addr, "GET", "/api/parts/VT-MCR-600-ATEX/360", &[], None).await;
    assert_eq!(st_360, 200);
    assert!(p360["data"]["part"]["standard_unit_cost_currency"].is_string());
    assert!(p360["data"]["part"]["moving_avg_unit_cost_currency"].is_string());
    assert!(p360["data"]["total_value_by_currency"]["USD"].is_string());
    let bom = p360["data"]["bom_components"].as_array().unwrap();
    let slip = bom
        .iter()
        .find(|c| c["part_id"] == "VT-SLIPRING-8P")
        .unwrap();
    assert_eq!(slip["currency"], "USD");
    assert_eq!(slip["source_currency"], "EUR");
    assert_eq!(slip["unit_cost"], "585.00", "520 EUR * 1.125 must equal 585.00 USD");

    // 3. MX01 actor viewing VT-US-SECRET-DESC must NOT leak US01 sales_orders description
    //    and must fall back to MXN (MX01's currency), NOT US01's USD!
    let mx_hdr = [
        ("X-Bomcad-Actor", "mx-planner"),
        ("X-Bomcad-Role", "planner"),
        ("X-Bomcad-Companies", "MX01"),
    ];
    let (st_mx, p_mx) = http_json(addr, "GET", "/api/parts/VT-US-SECRET-DESC/360", &mx_hdr, None).await;
    assert_eq!(st_mx, 200);
    assert!(
        !p_mx["data"]["part"]["description"]
            .as_str()
            .unwrap()
            .contains("TOP-SECRET-US"),
        "MX01 actor must not leak US01 sales order description: {}",
        p_mx["data"]["part"]["description"]
    );
    assert_eq!(p_mx["data"]["cost_rollup"]["currency"], "MXN");
}

// ============================================================================
// P1: RBAC 403-Before-422 Ordering, Unknown Unit 422, and Zero 403/404 Oracles
// ============================================================================

#[tokio::test]
async fn rt_p1_rbac_403_before_422_unknown_unit_and_zero_existence_oracles() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, true);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let agent = [("X-Bomcad-Actor", "bot"), ("X-Bomcad-Role", "agent")];
    let us_buyer = [
        ("X-Bomcad-Actor", "us-buyer"),
        ("X-Bomcad-Role", "buyer"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us_wh = [
        ("X-Bomcad-Actor", "us-wh"),
        ("X-Bomcad-Role", "warehouse"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let us_acct = [
        ("X-Bomcad-Actor", "us-acct"),
        ("X-Bomcad-Role", "accountant"),
        ("X-Bomcad-Companies", "US01"),
    ];

    // 1. Agent with empty/mismatched fields gets 403 (NEVER 422!) across ALL 5 Phase 3 mutations
    let (s1, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal",
        &agent,
        Some(&json!({ "company": "", "posting_date": "bad", "lines": [] })),
    )
    .await;
    assert_eq!(s1, 403, "POST /api/finance/journal must return 403 before 422");

    let (s2, _) = http_json(
        addr,
        "POST",
        "/api/procure/orders",
        &agent,
        Some(&json!({ "company": "US01", "plant": "DE-01", "vendor_id": "" })),
    )
    .await;
    assert_eq!(s2, 403, "POST /api/procure/orders must return 403 before 422 plant-mismatch");

    let (s3, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &agent,
        Some(&json!({ "po_id": "", "part_id": "", "qty": "-1", "sloc": "" })),
    )
    .await;
    assert_eq!(s3, 403, "POST /api/procure/receive must return 403 before 422");

    let (s4, _) = http_json(
        addr,
        "POST",
        "/api/sales/sto-rescue",
        &agent,
        Some(&json!({ "from_plant": "US-01", "to_plant": "US-01", "part_id": "", "qty": "-5" })),
    )
    .await;
    assert_eq!(s4, 403, "POST /api/sales/sto-rescue must return 403 before 422");

    // US-01 buyer sending mismatched foreign company/plant gets 403 before 422
    let (s5, _) = http_json(
        addr,
        "POST",
        "/api/procure/orders",
        &us_buyer,
        Some(&json!({
            "company": "US01",
            "plant": "DE-01",
            "vendor_id": "VEND-1",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "unit_price": "100"
        })),
    )
    .await;
    assert_eq!(s5, 403, "scoped buyer targeting foreign plant must get 403 before 422 mismatch");

    // 2. Unknown unit string on POST /api/procure/orders returns 422!
    let (st_unit, _) = http_json(
        addr,
        "POST",
        "/api/procure/orders",
        &us_buyer,
        Some(&json!({
            "company": "US01",
            "plant": "US-01",
            "vendor_id": "VEND-1",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "unit": "furlongs",
            "unit_price": "1000.00"
        })),
    )
    .await;
    assert_eq!(st_unit, 422, "unknown non-empty unit must fail with 422");

    // 3. Zero 403 vs 404 existence oracle on PO receive & journal reverse!
    let (st_real_de_po, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-DE-SECRET-99",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    let (st_fake_po, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &us_wh,
        Some(&json!({
            "po_id": "PO-DE-NONEXISTENT-99",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_real_de_po, 404, "foreign DE01 PO must return 404 to US01 actor");
    assert_eq!(st_fake_po, 404);

    let (st_real_de_je, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal/JE-DE-SECRET-01/reverse",
        &us_acct,
        Some(&json!({ "reversal_date": "2027-01-06" })),
    )
    .await;
    let (st_fake_je, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal/JE-DE-NONEXISTENT-01/reverse",
        &us_acct,
        Some(&json!({ "reversal_date": "2027-01-06" })),
    )
    .await;
    assert_eq!(st_real_de_je, 404, "foreign DE01 JE must return 404 to US01 accountant");
    assert_eq!(st_fake_je, 404);
}

/// Persistent EventStore wrapper that injects an order-write failure on `"po.received"` AND also
/// fails any reversal attempt, proving atomic receiving never relies on a best-effort reversal.
struct FaultInjectingOrderStore {
    inner: Arc<SqliteWalServerStore>,
    fail_po_received: Arc<AtomicBool>,
    fail_reversals: Arc<AtomicBool>,
}

impl EventStore for FaultInjectingOrderStore {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        if self.fail_reversals.load(Ordering::SeqCst)
            && events.iter().any(|e| e.reverses.is_some() || e.event_type.ends_with(".reversed"))
        {
            return Err(ErpError::Storage(
                "injected reversal failure: persistent store unavailable".into(),
            ));
        }
        if self.fail_po_received.load(Ordering::SeqCst)
            && events.iter().any(|e| e.event_type == "po.received")
        {
            return Err(ErpError::Storage(
                "injected order write failure on po.received".into(),
            ));
        }
        self.inner.append(events)
    }

    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        if self.fail_reversals.load(Ordering::SeqCst)
            && events.iter().any(|e| e.reverses.is_some() || e.event_type.ends_with(".reversed"))
        {
            return Err(ErpError::Storage(
                "injected reversal failure: persistent store unavailable".into(),
            ));
        }
        if self.fail_po_received.load(Ordering::SeqCst)
            && events.iter().any(|e| e.event_type == "po.received")
        {
            return Err(ErpError::Storage(
                "injected order write failure on po.received".into(),
            ));
        }
        self.inner.append_expected_all(expected, events)
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        self.inner.query(filter)
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        self.inner.get(id)
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        self.inner.latest_seq()
    }

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        self.inner.save_checkpoint(cp)
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.inner.latest_checkpoint(company)
    }
}

fn deterministic_test_gr_event_id(company: &str, po_id: &str, gr_id: &str, stream: &str) -> EventId {
    bomcad_server::phase3_routes::deterministic_receipt_event_id(
        &CompanyCode::from(company),
        po_id,
        gr_id,
        stream,
    )
}

#[tokio::test]
async fn atomic_migo101_crash_retry_interrupted_recovery_and_order_write_failure_on_persistent_store() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, false);
    let db_path = tmp.path().join("server.sqlite");

    let buyer_hdrs = [("X-Bomcad-Actor", "buyer"), ("X-Bomcad-Role", "buyer")];
    let wh_hdrs = [("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")];

    // -------------------------------------------------------------------------
    // Scenario 1: Post-commit crash + reopen persistent SQLite store + idempotent retry
    // -------------------------------------------------------------------------
    {
        let state1 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
        let addr1 = spawn_server(state1).await;

        let (st_po, _) = http_json(
            addr1,
            "POST",
            "/api/procure/orders",
            &buyer_hdrs,
            Some(&json!({
                "po_id": "PO-CRASH-FULL-01",
                "company": "US01",
                "plant": "US-01",
                "vendor_id": "VEND-1",
                "auto_approve": true,
                "part_id": "VT-MOTOR-IEC100",
                "qty": "5",
                "unit_price": "1000.00"
            })),
        )
        .await;
        assert_eq!(st_po, 200);

        let (st_gr1, body_gr1) = http_json(
            addr1,
            "POST",
            "/api/procure/receive",
            &wh_hdrs,
            Some(&json!({
                "po_id": "PO-CRASH-FULL-01",
                "part_id": "VT-MOTOR-IEC100",
                "qty": "5",
                "sloc": "RAW1",
                "posting_date": "2027-01-05",
                "gr_id": "GR-CRASH-FULL-01"
            })),
        )
        .await;
        assert_eq!(st_gr1, 200, "initial full receipt must succeed: {body_gr1}");
        assert_eq!(body_gr1["data"]["idempotent_replay"], false);
        assert_eq!(body_gr1["data"]["po_status"], "received");
        assert_eq!(body_gr1["data"]["is_reconciled"], true);
    }

    // Reopen a brand-new AppState from the persistent `server.sqlite` on disk (simulating crash
    // before client saw HTTP 200) and retry the EXACT same request.
    {
        let state2 = AppState::open(ServerConfig::new(tmp.path())).unwrap();
        let addr2 = spawn_server(state2).await;

        let (st_retry, body_retry) = http_json(
            addr2,
            "POST",
            "/api/procure/receive",
            &wh_hdrs,
            Some(&json!({
                "po_id": "PO-CRASH-FULL-01",
                "part_id": "VT-MOTOR-IEC100",
                "qty": "5",
                "sloc": "RAW1",
                "posting_date": "2027-01-05",
                "gr_id": "GR-CRASH-FULL-01"
            })),
        )
        .await;
        assert_eq!(st_retry, 200, "crash-retry of full receipt must succeed idempotently: {body_retry}");
        assert_eq!(body_retry["data"]["idempotent_replay"], true);
        assert_eq!(body_retry["data"]["events_emitted"], 0);
        assert_eq!(body_retry["data"]["po_status"], "received");
        assert_eq!(body_retry["data"]["is_reconciled"], true);

        // Conflicting reuse of the same gr_id with altered qty must return 409 Conflict!
        let (st_conflict, _) = http_json(
            addr2,
            "POST",
            "/api/procure/receive",
            &wh_hdrs,
            Some(&json!({
                "po_id": "PO-CRASH-FULL-01",
                "part_id": "VT-MOTOR-IEC100",
                "qty": "3",
                "sloc": "RAW1",
                "posting_date": "2027-01-05",
                "gr_id": "GR-CRASH-FULL-01"
            })),
        )
        .await;
        assert_eq!(st_conflict, 409, "reusing gr_id with different qty must fail 409 Conflict");
    }

    // Verify exact 1x persistence on disk across stock, journal, and PO
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let stock_evs: Vec<_> = disk
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("stock".into()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .filter(|e| e.payload["reference"] == "PO-CRASH-FULL-01")
            .collect();
        let po_rec_evs = disk
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("po".into()),
                aggregate_id: Some("PO-CRASH-FULL-01".into()),
                event_type: Some("po.received".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(stock_evs.len(), 1, "exactly 1 stock.received on disk after crash-retry");
        assert_eq!(po_rec_evs.len(), 1, "exactly 1 po.received on disk after crash-retry");
        let ledger = StockLedger::project(&disk, &CompanyCode::from("US01")).unwrap();
        assert!(ledger.reconcile().is_reconciled);
    }

    // -------------------------------------------------------------------------
    // Scenario 2: Pre-existing interrupted split state on persistent disk
    // (stock.received + journal.posted persisted before crash, po.received missing)
    // -------------------------------------------------------------------------
    {
        let state_split_setup = AppState::open(ServerConfig::new(tmp.path())).unwrap();
        let addr_setup = spawn_server(state_split_setup).await;
        let (st_po, _) = http_json(
            addr_setup,
            "POST",
            "/api/procure/orders",
            &buyer_hdrs,
            Some(&json!({
                "po_id": "PO-SPLIT-CRASH-02",
                "company": "US01",
                "plant": "US-01",
                "vendor_id": "VEND-1",
                "auto_approve": true,
                "part_id": "VT-MOTOR-IEC100",
                "qty": "4",
                "unit_price": "1000.00"
            })),
        )
        .await;
        assert_eq!(st_po, 200);
    }
    // Simulate a legacy mid-flight crash: persist ONLY stock.received + journal.posted without po.received
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let actor = Actor::system_admin("wh");
        let mut policy = LedgerPolicy::new(Currency::USD)
            .with_writer("rt-split")
            .with_company_currency("US01", Currency::USD);
        policy.register_company_part(
            "US01",
            PartValuationConfig::new(
                "VT-MOTOR-IEC100",
                Unit::Ea,
                ValuationMethod::Fifo,
                InventoryClass::Raw,
                Currency::USD,
            ),
        );
        let mov = MovementRequest::goods_receipt_po(
            CompanyCode::from("US01"),
            PlantId::from("US-01"),
            StorageLocation::from("RAW1"),
            PartId::from("VT-MOTOR-IEC100"),
            Qty::new(dec("4"), Unit::Ea),
            dec("1000.00"),
            d(2027, 1, 5),
            "PO-SPLIT-CRASH-02",
        );
        let prepared = LedgerService::prepare_movement_with_ids(
            &disk,
            &actor,
            &policy,
            mov,
            Some(deterministic_test_gr_event_id("US01", "PO-SPLIT-CRASH-02", "GR-SPLIT-02", "stock")),
            Some(deterministic_test_gr_event_id("US01", "PO-SPLIT-CRASH-02", "GR-SPLIT-02", "journal")),
        )
        .unwrap();
        disk.append(&prepared.events).unwrap();
    }
    // Reopen server from persistent SQLite and retry with the same gr_id -> must converge cleanly!
    {
        let state_rec = AppState::open(ServerConfig::new(tmp.path())).unwrap();
        let addr_rec = spawn_server(state_rec).await;
        let (st_rec, body_rec) = http_json(
            addr_rec,
            "POST",
            "/api/procure/receive",
            &wh_hdrs,
            Some(&json!({
                "po_id": "PO-SPLIT-CRASH-02",
                "part_id": "VT-MOTOR-IEC100",
                "qty": "4",
                "sloc": "RAW1",
                "posting_date": "2027-01-05",
                "gr_id": "GR-SPLIT-02"
            })),
        )
        .await;
        assert_eq!(st_rec, 200, "interrupted split-receipt recovery must succeed: {body_rec}");
        assert_eq!(body_rec["data"]["recovered_interrupted_receipt"], true);
        assert_eq!(body_rec["data"]["po_status"], "received");
        assert_eq!(body_rec["data"]["is_reconciled"], true);
        assert_eq!(body_rec["data"]["subledger_gl_variance"], "0.00");
    }
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let stock_evs: Vec<_> = disk
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("stock".into()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .filter(|e| e.payload["reference"] == "PO-SPLIT-CRASH-02")
            .collect();
        let po_rec_evs = disk
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("po".into()),
                aggregate_id: Some("PO-SPLIT-CRASH-02".into()),
                event_type: Some("po.received".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(stock_evs.len(), 1, "recovery must NEVER duplicate stock.received");
        assert_eq!(po_rec_evs.len(), 1, "recovery must persist exactly 1 po.received");
        let ledger = StockLedger::project(&disk, &CompanyCode::from("US01")).unwrap();
        assert!(ledger.reconcile().is_reconciled);
    }

    // -------------------------------------------------------------------------
    // Scenario 3: Order write failure on persistent store (with reversals ALSO failing!)
    // Proves stock, journal, and PO are committed atomically in one batch — zero orphan stock/GL
    // even when a compensation reversal could not succeed, then clean commit once fault clears.
    // -------------------------------------------------------------------------
    let fail_po = Arc::new(AtomicBool::new(false));
    let fail_rev = Arc::new(AtomicBool::new(true));
    let state_fault = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    {
        let mut guard = state_fault.inner.active_store.write().unwrap();
        let real_sqlite = guard.sqlite_store.clone().expect("persistent sqlite store");
        guard.store = Arc::new(FaultInjectingOrderStore {
            inner: real_sqlite,
            fail_po_received: fail_po.clone(),
            fail_reversals: fail_rev.clone(),
        });
    }
    let addr_fault = spawn_server(state_fault).await;

    let (st_po3, _) = http_json(
        addr_fault,
        "POST",
        "/api/procure/orders",
        &buyer_hdrs,
        Some(&json!({
            "po_id": "PO-ORDER-FAIL-03",
            "company": "US01",
            "plant": "US-01",
            "vendor_id": "VEND-1",
            "auto_approve": true,
            "part_id": "VT-MOTOR-IEC100",
            "qty": "3",
            "unit_price": "1000.00"
        })),
    )
    .await;
    assert_eq!(st_po3, 200);

    // Enable BOTH order write failure AND reversal failure
    fail_po.store(true, Ordering::SeqCst);
    let (st_fail, body_fail) = http_json(
        addr_fault,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-ORDER-FAIL-03",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "3",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-FAULT-03"
        })),
    )
    .await;
    assert!(st_fail >= 400, "injected order write failure must fail HTTP request: {st_fail} {body_fail}");

    // Inspect persistent SQLite on disk directly: MUST have ZERO stock, ZERO journal, ZERO po.received!
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let stock_evs: Vec<_> = disk
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("stock".into()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .filter(|e| e.payload["reference"] == "PO-ORDER-FAIL-03")
            .collect();
        let je_evs: Vec<_> = disk
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("journal".into()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .filter(|e| e.payload["reference"].as_str().is_some_and(|r| r.contains("PO-ORDER-FAIL-03")))
            .collect();
        let po_rec_evs = disk
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("po".into()),
                aggregate_id: Some("PO-ORDER-FAIL-03".into()),
                event_type: Some("po.received".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(stock_evs.len(), 0, "order write failure must leave ZERO orphan stock.received");
        assert_eq!(je_evs.len(), 0, "order write failure must leave ZERO orphan journal.posted");
        assert_eq!(po_rec_evs.len(), 0, "order write failure must leave ZERO po.received");
        let po_live = PurchaseOrder::replay_from_store_for_company(
            &disk,
            &CompanyCode::from("US01"),
            "PO-ORDER-FAIL-03",
        )
        .unwrap();
        assert_eq!(po_live.status, PoStatus::Approved);
        assert_eq!(po_live.lines[0].received_qty, Decimal::ZERO);
        let ledger = StockLedger::project(&disk, &CompanyCode::from("US01")).unwrap();
        assert!(ledger.reconcile().is_reconciled);
    }

    // Clear order-write fault and retry same gr_id -> succeeds cleanly 1x!
    fail_po.store(false, Ordering::SeqCst);
    let (st_ok, body_ok) = http_json(
        addr_fault,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-ORDER-FAIL-03",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "3",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-FAULT-03"
        })),
    )
    .await;
    assert_eq!(st_ok, 200, "retry after clearing order write fault must succeed: {body_ok}");
    assert_eq!(body_ok["data"]["po_status"], "received");
    assert_eq!(body_ok["data"]["is_reconciled"], true);
}

#[cfg(unix)]
#[tokio::test]
async fn private_business_workspace_preserves_owner_only_permissions_across_writes() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("private-co");
    fs::create_dir_all(&ws).unwrap();
    build_rt_workspace(&ws, false, false);

    // Restrict workspace and database to owner-only (`0700` dir, `0600` file)
    fs::set_permissions(&ws, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(ws.join("server.sqlite"), fs::Permissions::from_mode(0o600)).unwrap();

    let state = AppState::open(ServerConfig::new(&ws)).unwrap();
    let addr = spawn_server(state).await;

    let (st_po, _) = http_json(
        addr,
        "POST",
        "/api/procure/orders",
        &[("X-Bomcad-Actor", "buyer"), ("X-Bomcad-Role", "buyer")],
        Some(&json!({
            "po_id": "PO-PRIV-01",
            "company": "US01",
            "plant": "US-01",
            "vendor_id": "VEND-1",
            "auto_approve": true,
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "unit_price": "1000.00"
        })),
    )
    .await;
    assert_eq!(st_po, 200);

    let (st_gr, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &[("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")],
        Some(&json!({
            "po_id": "PO-PRIV-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-PRIV-01"
        })),
    )
    .await;
    assert_eq!(st_gr, 200);

    for dir in [&ws, &ws.join(".bomcad"), &ws.join(".bomcad/cpq-cache")] {
        let mode = fs::symlink_metadata(dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode & 0o077,
            0,
            "private directory '{}' must preserve owner-only permissions, got {:o}",
            dir.display(),
            mode
        );
    }
    for file_name in ["server.sqlite", "server.sqlite-wal", "server.sqlite-shm"] {
        let p = ws.join(file_name);
        if p.exists() {
            let mode = fs::symlink_metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode & 0o077,
                0,
                "private database file '{}' must preserve owner-only 0600 permissions, got {:o}",
                p.display(),
                mode
            );
        }
    }
}

#[tokio::test]
async fn journal_all_entity_pagination_separates_currencies_and_page_vs_filtered_scope() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, false);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let acct = [("X-Bomcad-Actor", "cfo"), ("X-Bomcad-Role", "accountant")];
    for (co, date, amt) in [
        ("US01", "2027-01-10", "111.00"),
        ("DE01", "2027-01-11", "222.00"),
        ("MX01", "2027-01-12", "3333.00"),
    ] {
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/finance/journal",
            &acct,
            Some(&json!({
                "company": co,
                "posting_date": date,
                "description": format!("Multi-ccy test {co}"),
                "lines": [
                    { "account": "5300", "debit": amt },
                    { "account": "1100", "credit": amt }
                ]
            })),
        )
        .await;
        assert_eq!(st, 200, "posting {co} journal failed: {body}");
    }

    // All-entity paginated query (`limit=2`) returns newest 2 entries (MX01 2027-01-12 & DE01 2027-01-11)
    let (st, body) = http_json(addr, "GET", "/api/finance/journal?limit=2", &acct, None).await;
    assert_eq!(st, 200, "{body}");
    let sum = &body["data"]["summary"];
    assert_eq!(sum["truncated"], true);
    assert_eq!(sum["returned_count"], 2);
    assert!(sum["total_debit"].is_null(), "mixed-currency scalar total_debit must be null: {sum}");
    assert!(sum["total_credit"].is_null(), "mixed-currency scalar total_credit must be null: {sum}");

    // Filtered scope includes all 3 currencies separately
    let filtered = sum["totals_by_currency"].as_object().unwrap();
    assert!(filtered.contains_key("USD") && filtered.contains_key("EUR") && filtered.contains_key("MXN"));

    // Page scope includes ONLY the currencies on the 2 visible page entries (MXN + EUR, NOT USD)
    let page = sum["page_totals_by_currency"].as_object().unwrap();
    assert_eq!(page["MXN"]["total_debit"], "3333.00");
    assert_eq!(page["EUR"]["total_debit"], "222.00");
    assert!(!page.contains_key("USD"), "page_totals_by_currency must reflect only visible page entries: {page:?}");
}

#[tokio::test]
async fn rt1_p0_01_post_events_manual_journal_enforces_control_accounts_source_id_scale_and_posted_by() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), true, false);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let acct_hdrs = [
        ("X-Bomcad-Actor", "real-controller"),
        ("X-Bomcad-Role", "accountant"),
    ];

    // 1. Reject every inventory control account (1300..1390) with HTTP 422
    for ctrl in [
        accounts::INVENTORY_RAW,
        accounts::INVENTORY_WIP,
        accounts::INVENTORY_FG,
        accounts::INVENTORY_Q_STOCK,
        accounts::INVENTORY_QUARANTINE,
        accounts::INTERCOMPANY_IN_TRANSIT,
    ] {
        let je = JournalEntry {
            id: format!("JE-EV-CTRL-{ctrl}"),
            company: CompanyCode::from("US01"),
            posting_date: d(2027, 1, 5),
            document_date: d(2027, 1, 5),
            period: FiscalPeriod::new(2027, 1).unwrap(),
            reference: "CTRL-BYPASS".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: "real-controller".into(),
            lines: vec![
                JournalLine::debit(ctrl, dec("50.00"), Currency::USD, "Dr ctrl"),
                JournalLine::credit(accounts::CASH, dec("50.00"), Currency::USD, "Cr cash"),
            ],
        };
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/events",
            &acct_hdrs,
            Some(&json!({
                "company": "US01",
                "aggregate_type": "journal",
                "aggregate_id": je.id,
                "event_type": "journal.posted",
                "payload": je,
            })),
        )
        .await;
        assert_eq!(st, 422, "POST /api/events must reject control account {ctrl} with 422: {body}");
    }

    // 2. Reject caller-supplied source_event_id with HTTP 422
    let src_je = JournalEntry {
        id: "JE-EV-SRC-01".into(),
        company: CompanyCode::from("US01"),
        posting_date: d(2027, 1, 5),
        document_date: d(2027, 1, 5),
        period: FiscalPeriod::new(2027, 1).unwrap(),
        reference: "SRC-BYPASS".into(),
        source_event_id: Some(EventId::now()),
        reverses_entry_id: None,
        posted_by: "real-controller".into(),
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("50.00"), Currency::USD, "Dr"),
            JournalLine::credit(accounts::CASH, dec("50.00"), Currency::USD, "Cr"),
        ],
    };
    let (st_src, body_src) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_hdrs,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": src_je.id,
            "event_type": "journal.posted",
            "payload": src_je,
        })),
    )
    .await;
    assert_eq!(st_src, 422, "POST /api/events must reject source_event_id with 422: {body_src}");

    // 3. Reject currency minor-unit scale violations (10.005 USD and 100.5 JPY) with HTTP 422
    let frac_usd = JournalEntry {
        id: "JE-EV-SCALE-USD".into(),
        company: CompanyCode::from("US01"),
        posting_date: d(2027, 1, 5),
        document_date: d(2027, 1, 5),
        period: FiscalPeriod::new(2027, 1).unwrap(),
        reference: "SCALE-USD".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "real-controller".into(),
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("10.005"), Currency::USD, "Dr"),
            JournalLine::credit(accounts::CASH, dec("10.005"), Currency::USD, "Cr"),
        ],
    };
    let (st_usd, body_usd) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_hdrs,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": frac_usd.id,
            "event_type": "journal.posted",
            "payload": frac_usd,
        })),
    )
    .await;
    assert_eq!(st_usd, 422, "POST /api/events must reject >2dp USD with 422: {body_usd}");

    let frac_jpy = JournalEntry {
        id: "JE-EV-SCALE-JPY".into(),
        company: CompanyCode::from("JP01"),
        posting_date: d(2027, 1, 5),
        document_date: d(2027, 1, 5),
        period: FiscalPeriod::new(2027, 1).unwrap(),
        reference: "SCALE-JPY".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "real-controller".into(),
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("100.5"), Currency::JPY, "Dr"),
            JournalLine::credit(accounts::CASH, dec("100.5"), Currency::JPY, "Cr"),
        ],
    };
    let (st_jpy, body_jpy) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_hdrs,
        Some(&json!({
            "company": "JP01",
            "aggregate_type": "journal",
            "aggregate_id": frac_jpy.id,
            "event_type": "journal.posted",
            "payload": frac_jpy,
        })),
    )
    .await;
    assert_eq!(st_jpy, 422, "POST /api/events must reject fractional JPY with 422: {body_jpy}");

    // 4. Valid manual journal overwrites spoofed posted_by with authenticated actor.id
    let valid_je = JournalEntry {
        id: "JE-EV-VALID-01".into(),
        company: CompanyCode::from("US01"),
        posting_date: d(2027, 1, 5),
        document_date: d(2027, 1, 5),
        period: FiscalPeriod::new(2027, 1).unwrap(),
        reference: "VALID-ACCRUAL".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "spoofed-cfo".into(),
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("75.00"), Currency::USD, "Dr"),
            JournalLine::credit(accounts::CASH, dec("75.00"), Currency::USD, "Cr"),
        ],
    };
    let (st_ok, body_ok) = http_json(
        addr,
        "POST",
        "/api/events",
        &acct_hdrs,
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": valid_je.id,
            "event_type": "journal.posted",
            "payload": valid_je,
        })),
    )
    .await;
    assert_eq!(st_ok, 200, "valid manual journal via /api/events failed: {body_ok}");
    assert_eq!(body_ok["data"]["payload"]["posted_by"], "real-controller");
}

#[tokio::test]
async fn rt1_p0_02_scheduled_receipt_uom_conversion_blocks_over_receipt() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, false);

    // Add a millimeter-stocked part + scheduled receipt for 100 mm in US-01.
    let state_path = tmp.path().join("state/erp_state.json");
    let mut snap: ErpStateSnapshot =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    let us_pol_val = snap.valuation_policies.get_mut("US01").unwrap();
    let mut us_pol: LedgerPolicy = serde_json::from_value(us_pol_val.clone()).unwrap();
    us_pol.register_company_part(
        "US01",
        PartValuationConfig::new(
            "VT-WIRE-MM",
            Unit::Mm,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ),
    );
    *us_pol_val = serde_json::to_value(&us_pol).unwrap();
    if let Some(ref mut mrp) = snap.mrp_input {
        mrp.scheduled_receipts.push(ScheduledReceipt {
            id: "SR-UOM-MM-01".into(),
            part_id: PartId::from("VT-WIRE-MM"),
            plant: PlantId::from("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(2027, 1, 20),
            qty: dec("100"),
        });
    }
    fs::write(&state_path, serde_json::to_string_pretty(&snap).unwrap()).unwrap();

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;
    let wh = [("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")];

    // 1 m = 1000 mm > 100 mm remaining -> MUST be rejected with 422!
    let (st_over, body_over) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh,
        Some(&json!({
            "po_id": "SR-UOM-MM-01",
            "part_id": "VT-WIRE-MM",
            "qty": "1",
            "unit": "m",
            "unit_cost": "10.00",
            "sloc": "RAW1",
            "posting_date": "2027-01-05"
        })),
    )
    .await;
    assert_eq!(st_over, 422, "1 m (=1000 mm) must fail over-receipt against 100 mm SR: {body_over}");

    // 0.05 m = 50 mm <= 100 mm remaining -> succeeds!
    let (st_ok, body_ok) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh,
        Some(&json!({
            "po_id": "SR-UOM-MM-01",
            "part_id": "VT-WIRE-MM",
            "qty": "0.05",
            "unit": "m",
            "unit_cost": "100.00",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-SR-UOM-1"
        })),
    )
    .await;
    assert_eq!(st_ok, 200, "0.05 m (=50 mm) receipt failed: {body_ok}");
    assert_eq!(body_ok["data"]["movement"]["qty"], "50");

    // Second receipt of 0.06 m = 60 mm > 50 mm remaining -> MUST be rejected with 422!
    let (st_over2, body_over2) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh,
        Some(&json!({
            "po_id": "SR-UOM-MM-01",
            "part_id": "VT-WIRE-MM",
            "qty": "0.06",
            "unit": "m",
            "unit_cost": "100.00",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-SR-UOM-2"
        })),
    )
    .await;
    assert_eq!(st_over2, 422, "0.06 m (=60 mm) must fail against 50 mm remaining: {body_over2}");
}

#[tokio::test]
async fn rt1_p0_03_and_p1_01_migo101_split_state_recovery_standard_cost_fg_multiline_and_tier1_bucket() {
    use bomcad_erp_core::JsonlSqliteStore;
    use bomcad_server::phase3_routes::deterministic_receipt_event_id;

    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, false);
    let db_path = tmp.path().join("server.sqlite");
    let admin = Actor::system_admin("admin");
    let wh_hdrs = [("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")];

    // -------------------------------------------------------------------------
    // Case A: Split-state recovery when BOTH journal.posted AND po.received are missing
    // on a DE01 FinishedGoods (1320) + StandardCost (100 EUR) part with PO actual = 125 EUR (+25 PPV -> 5100)!
    // -------------------------------------------------------------------------
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let mut po_fg = PurchaseOrder::draft(
            "PO-DE-FG-STD-01",
            CompanyCode::from("DE01"),
            PlantId::from("DE-01"),
            VendorId::from("VEND-DE"),
            Currency::EUR,
            Currency::EUR,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::from("VT-DUAL-STD"),
                description: "DE FG Std Cost Part".into(),
                ordered_qty: dec("4"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("125.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2027, 1, 20)),
            }],
            &admin,
            &disk,
            "rt-seed",
        )
        .unwrap();
        po_fg.approve(&admin, &disk, "rt-seed").unwrap();

        let stock_id =
            deterministic_receipt_event_id(&CompanyCode::from("DE01"), "PO-DE-FG-STD-01", "GR-STD-SPLIT-1", "stock");
        let je_id =
            deterministic_receipt_event_id(&CompanyCode::from("DE01"), "PO-DE-FG-STD-01", "GR-STD-SPLIT-1", "journal");
        let mut pol = LedgerPolicy::new(Currency::EUR).with_company_currency("DE01", Currency::EUR);
        pol.register_company_part(
            "DE01",
            PartValuationConfig::new(
                "VT-DUAL-STD",
                Unit::Ea,
                ValuationMethod::StandardCost {
                    standard_unit_cost: dec("100.00"),
                },
                InventoryClass::FinishedGoods,
                Currency::EUR,
            ),
        );
        let mut mov = MovementRequest::goods_receipt_po(
            "DE01",
            "DE-01",
            "FG1",
            "VT-DUAL-STD",
            Qty::new(dec("4"), Unit::Ea),
            dec("125.00"),
            d(2027, 1, 5),
            "PO-DE-FG-STD-01",
        );
        mov.reason = Some("po_line:1".into());
        let prep = LedgerService::prepare_movement_with_ids(
            &disk,
            &admin,
            &pol,
            mov,
            Some(stock_id),
            Some(je_id),
        )
        .unwrap();
        // Inject ONLY stock.received (omit BOTH journal.posted and po.received!)
        let stock_only = prep
            .events
            .into_iter()
            .find(|e| e.aggregate_type == "stock")
            .unwrap();
        disk.append(&[stock_only]).unwrap();
    }

    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    let (st_rec_a, body_rec_a) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-DE-FG-STD-01",
            "company": "DE01",
            "part_id": "VT-DUAL-STD",
            "qty": "4",
            "sloc": "FG1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-STD-SPLIT-1"
        })),
    )
    .await;
    assert_eq!(st_rec_a, 200, "split-state FG+StdCost recovery must succeed: {body_rec_a}");
    assert_eq!(body_rec_a["data"]["recovered_interrupted_receipt"], true);
    assert_eq!(body_rec_a["data"]["is_reconciled"], true);
    assert!(body_rec_a["data"]["journal_id"].is_string());
    let je_lines = body_rec_a["data"]["journal_entry"]["lines"].as_array().unwrap();
    assert!(
        je_lines.iter().any(|l| l["account"] == "1320" && l["debit"] == "400.00"),
        "recovered journal must debit 1320 FG (400.00), NOT 1300: {je_lines:?}"
    );
    assert!(
        je_lines.iter().any(|l| l["account"] == "5100" && l["debit"] == "100.00"),
        "recovered journal must debit 5100 PPV (100.00): {je_lines:?}"
    );
    assert!(
        je_lines.iter().any(|l| l["account"] == "2110" && l["credit"] == "500.00"),
        "recovered journal must credit 2110 GR/IR (500.00): {je_lines:?}"
    );

    // -------------------------------------------------------------------------
    // Case B: Split-state where stock.received + po.received exist, ONLY journal.posted missing!
    // -------------------------------------------------------------------------
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let mut po_miss_je = PurchaseOrder::draft(
            "PO-US-MISS-JE-01",
            CompanyCode::from("US01"),
            PlantId::from("US-01"),
            VendorId::from("VEND-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::from("VT-MOTOR-IEC100"),
                description: "Motor".into(),
                ordered_qty: dec("2"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("1000.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2027, 1, 20)),
            }],
            &admin,
            &disk,
            "rt-seed",
        )
        .unwrap();
        po_miss_je.approve(&admin, &disk, "rt-seed").unwrap();

        let stock_id =
            deterministic_receipt_event_id(&CompanyCode::from("US01"), "PO-US-MISS-JE-01", "GR-MISS-JE-1", "stock");
        let je_id =
            deterministic_receipt_event_id(&CompanyCode::from("US01"), "PO-US-MISS-JE-01", "GR-MISS-JE-1", "journal");
        let po_ev_id =
            deterministic_receipt_event_id(&CompanyCode::from("US01"), "PO-US-MISS-JE-01", "GR-MISS-JE-1", "po");
        let pol = LedgerPolicy::new(Currency::USD).with_company_currency("US01", Currency::USD);
        let mut mov = MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "VT-MOTOR-IEC100",
            Qty::new(dec("2"), Unit::Ea),
            dec("1000.00"),
            d(2027, 1, 5),
            "PO-US-MISS-JE-01",
        );
        mov.reason = Some("po_line:1".into());
        let prep = LedgerService::prepare_movement_with_ids(
            &disk,
            &admin,
            &pol,
            mov,
            Some(stock_id),
            Some(je_id),
        )
        .unwrap();
        let stock_only = prep
            .events
            .into_iter()
            .find(|e| e.aggregate_type == "stock")
            .unwrap();
        let po_prep = po_miss_je
            .prepare_receive_goods(
                bomcad_procure::GoodsReceiptRequest {
                    gr_id: "GR-MISS-JE-1".into(),
                    receipt_date: d(2027, 1, 5),
                    delivery_note: None,
                    fx_rate_to_functional: Some(Decimal::ONE),
                    lines: vec![bomcad_procure::GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: dec("2"),
                        lot_id: None,
                        storage_location: Some("RAW1".into()),
                    }],
                },
                &admin,
                &disk,
                "rt-seed",
                Some(format!("JE-{stock_id}")),
                Some(po_ev_id),
                Some(stock_id),
                None,
            )
            .unwrap();
        disk.append(&[stock_only, po_prep.event]).unwrap();
    }
    let (st_rec_b, body_rec_b) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-US-MISS-JE-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-MISS-JE-1"
        })),
    )
    .await;
    assert_eq!(st_rec_b, 200, "missing-journal-only recovery must succeed: {body_rec_b}");
    assert_eq!(body_rec_b["data"]["recovered_interrupted_receipt"], true);
    assert_eq!(body_rec_b["data"]["idempotent_replay"], false);
    assert!(body_rec_b["data"]["journal_id"].is_string());
    assert_eq!(body_rec_b["data"]["is_reconciled"], true);

    // -------------------------------------------------------------------------
    // Case C: Orphan journal.posted WITHOUT stock.received must fail closed with 409 Conflict!
    // -------------------------------------------------------------------------
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let je_id =
            deterministic_receipt_event_id(&CompanyCode::from("US01"), "PO-US-OPEN-01", "GR-ORPHAN-JE", "journal");
        let orphan_je = JournalEntry {
            id: "JE-ORPHAN-TEST".into(),
            company: CompanyCode::from("US01"),
            posting_date: d(2027, 1, 5),
            document_date: d(2027, 1, 5),
            period: FiscalPeriod::new(2027, 1).unwrap(),
            reference: "PO-US-OPEN-01".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: "seed".into(),
            lines: vec![
                JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("10.00"), Currency::USD, "Dr"),
                JournalLine::credit(accounts::CASH, dec("10.00"), Currency::USD, "Cr"),
            ],
        };
        let mut orphan_env = EventEnvelope::new(
            "US01",
            Some(PlantId::from("US-01")),
            "seed",
            "seed",
            "journal",
            &orphan_je.id,
            "journal.posted",
            serde_json::to_value(&orphan_je).unwrap(),
        );
        orphan_env.id = je_id;
        disk.append(&[orphan_env]).unwrap();
    }
    let (st_orphan, body_orphan) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-US-OPEN-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-ORPHAN-JE"
        })),
    )
    .await;
    assert_eq!(st_orphan, 409, "orphan journal without stock must fail closed 409: {body_orphan}");

    // -------------------------------------------------------------------------
    // Case D: Multi-line same-part PO idempotency (line 1 vs line 2)
    // -------------------------------------------------------------------------
    {
        let disk = SqliteWalServerStore::open(&db_path).unwrap();
        let mut po_ml = PurchaseOrder::draft(
            "PO-US-MULTILINE-01",
            CompanyCode::from("US01"),
            PlantId::from("US-01"),
            VendorId::from("VEND-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![
                PoLine {
                    line_no: 1,
                    part_id: PartId::from("VT-MOTOR-IEC100"),
                    description: "Motor Line 1".into(),
                    ordered_qty: dec("3"),
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    unit_price: dec("900.00"),
                    weight_kg_per_unit: None,
                    wbs_id: None,
                    expected_delivery: Some(d(2027, 1, 20)),
                },
                PoLine {
                    line_no: 2,
                    part_id: PartId::from("VT-MOTOR-IEC100"),
                    description: "Motor Line 2".into(),
                    ordered_qty: dec("5"),
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    unit_price: dec("1100.00"),
                    weight_kg_per_unit: None,
                    wbs_id: None,
                    expected_delivery: Some(d(2027, 1, 25)),
                },
            ],
            &admin,
            &disk,
            "rt-seed",
        )
        .unwrap();
        po_ml.approve(&admin, &disk, "rt-seed").unwrap();
    }
    // Receive full Line 1 (qty 3 @ 900)
    let (st_ml1, body_ml1) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-US-MULTILINE-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "3",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-ML-LINE1"
        })),
    )
    .await;
    assert_eq!(st_ml1, 200, "multi-line receipt line 1 failed: {body_ml1}");

    // Retry same gr_id WITHOUT po_line_no -> must resolve Line 1 idempotently (NOT Line 2!)
    let (st_ml_replay, body_ml_replay) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-US-MULTILINE-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "3",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-ML-LINE1"
        })),
    )
    .await;
    assert_eq!(st_ml_replay, 200, "retry of line 1 without po_line_no must replay idempotently: {body_ml_replay}");
    assert_eq!(body_ml_replay["data"]["idempotent_replay"], true);

    // Retry same gr_id WITH conflicting explicit po_line_no: 2 -> 409 Conflict!
    let (st_ml_conflict, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-US-MULTILINE-01",
            "part_id": "VT-MOTOR-IEC100",
            "po_line_no": 2,
            "qty": "3",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-ML-LINE1"
        })),
    )
    .await;
    assert_eq!(st_ml_conflict, 409, "reusing GR-ML-LINE1 with po_line_no=2 must return 409 Conflict");

    // -------------------------------------------------------------------------
    // Case E: Tier 1 JsonlSqliteStore MIGO 101 writes stock + journal + po into ONE period_bucket!
    // -------------------------------------------------------------------------
    let t1_tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(t1_tmp.path().join("state")).unwrap();
    let t1_store = JsonlSqliteStore::open(t1_tmp.path()).unwrap();
    let mut t1_po = PurchaseOrder::draft(
        "PO-T1-BUCKET-01",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "Tier 1 Motor".into(),
            ordered_qty: dec("2"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("500.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2027, 1, 20)),
        }],
        &admin,
        &t1_store,
        "t1-seed",
    )
    .unwrap();
    t1_po.approve(&admin, &t1_store, "t1-seed").unwrap();
    drop(t1_store);

    let t1_snap = ErpStateSnapshot {
        schema_version: 1,
        workspace_name: "Tier 1 Test".into(),
        fiscal_year: 2026,
        companies: vec![CompanyProfile {
            code: CompanyCode::from("US01"),
            legal_name: "US".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "1".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        }],
        plants: vec![PlantProfile {
            id: PlantId::from("US-01"),
            company: CompanyCode::from("US01"),
            name: "Omaha".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        }],
        ..ErpStateSnapshot::default()
    };
    fs::write(
        t1_tmp.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&t1_snap).unwrap(),
    )
    .unwrap();

    let t1_state = AppState::open(ServerConfig::new(t1_tmp.path())).unwrap();
    let t1_addr = spawn_server(t1_state.clone()).await;
    let (st_t1, body_t1) = http_json(
        t1_addr,
        "POST",
        "/api/procure/receive",
        &wh_hdrs,
        Some(&json!({
            "po_id": "PO-T1-BUCKET-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "2",
            "sloc": "RAW1",
            "posting_date": "2027-02-15",
            "gr_id": "GR-T1-01"
        })),
    )
    .await;
    assert_eq!(st_t1, 200, "Tier 1 MIGO 101 failed: {body_t1}");
    let t1_evs = t1_state.store().query(&EventFilter::default()).unwrap();
    let stock_t1 = t1_evs.iter().find(|e| e.event_type == "stock.received").unwrap();
    let je_t1 = t1_evs.iter().find(|e| e.event_type == "journal.posted").unwrap();
    let po_t1 = t1_evs.iter().find(|e| e.event_type == "po.received").unwrap();
    assert_eq!(stock_t1.period_bucket(), "2027-02");
    assert_eq!(je_t1.period_bucket(), "2027-02");
    assert_eq!(
        po_t1.period_bucket(),
        "2027-02",
        "Tier 1 MIGO 101 po.received must share the exact same period_bucket() as stock.received and journal.posted"
    );
}

#[tokio::test]
async fn rt1_p1_03_fagl_fcv_missing_fx_one_entity_preserves_healthy_entity_cta() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), true, false);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state.clone()).await;

    let acct = [("X-Bomcad-Actor", "cfo"), ("X-Bomcad-Role", "accountant")];
    let (st, body) = http_json(addr, "GET", "/api/finance/periods", &acct, None).await;
    assert_eq!(st, 200, "{body}");

    let fx = &body["data"]["fx_revaluation_preview"];
    assert!(fx["total_cta_delta_usd"].is_null(), "total_cta_delta_usd must be null when JP01 FX is missing: {fx}");
    let missing = fx["missing_fx_rates"].as_array().unwrap();
    assert!(missing.iter().any(|v| v == "JPY->USD"), "missing_fx_rates must include JPY->USD: {missing:?}");

    // Verify DE01 CTA matches exact FinanceEngine::consolidate_group (NOT blanked out by JP01!)
    let store = state.store();
    let engine = FinanceEngine::new("verify");
    let fx_table = state.inner.snapshot.fx_table();
    let rep = engine
        .consolidate_group(
            &*store,
            &[CompanyCode::from("US01"), CompanyCode::from("DE01"), CompanyCode::from("MX01")],
            Currency::USD,
            &fx_table,
            d(2026, 1, 1),
            d(2026, 12, 31),
        )
        .unwrap();
    let expected_de_cta = rep
        .entities
        .iter()
        .find(|e| e.company == CompanyCode::from("DE01"))
        .unwrap()
        .cta_adjustment;

    let de_row = fx["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["company"] == "DE01")
        .unwrap();
    assert_eq!(de_row["fx_rate_missing"], false);
    assert_eq!(
        dec(de_row["cta_adjustment_3200"].as_str().unwrap()),
        expected_de_cta.round_dp(2),
        "healthy DE01 must retain exact IAS 21 consolidation CTA even when JP01 lacks FX"
    );
}

#[tokio::test]
async fn rt1_p1_07_journal_list_hides_company_wide_entries_from_plant_scoped_actors() {
    let tmp = tempfile::tempdir().unwrap();
    build_rt_workspace(tmp.path(), false, false);
    let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
    let addr = spawn_server(state).await;

    // Post a plant-tagged MIGO 101 journal on US-01 and a company-wide manual journal (plant: None)
    let (st_gr, _) = http_json(
        addr,
        "POST",
        "/api/procure/receive",
        &[("X-Bomcad-Actor", "wh"), ("X-Bomcad-Role", "warehouse")],
        Some(&json!({
            "po_id": "PO-US-OPEN-01",
            "part_id": "VT-MOTOR-IEC100",
            "qty": "1",
            "sloc": "RAW1",
            "posting_date": "2027-01-05",
            "gr_id": "GR-PL-FILTER-1"
        })),
    )
    .await;
    assert_eq!(st_gr, 200);

    let (st_je, _) = http_json(
        addr,
        "POST",
        "/api/finance/journal",
        &[("X-Bomcad-Actor", "cfo"), ("X-Bomcad-Role", "accountant")],
        Some(&json!({
            "id": "JE-CORP-SECRET-01",
            "company": "US01",
            "posting_date": "2027-01-06",
            "description": "Executive Compensation Accrual",
            "lines": [
                { "account": "5300", "debit": "9999.00" },
                { "account": "1100", "credit": "9999.00" }
            ]
        })),
    )
    .await;
    assert_eq!(st_je, 200);

    // Plant-scoped actor (US-01) calling GET /api/finance/journal must NOT see JE-CORP-SECRET-01!
    let (st_list, body_list) = http_json(
        addr,
        "GET",
        "/api/finance/journal?company=US01",
        &[
            ("X-Bomcad-Actor", "plant-auditor"),
            ("X-Bomcad-Role", "auditor"),
            ("X-Bomcad-Plants", "US-01"),
        ],
        None,
    )
    .await;
    assert_eq!(st_list, 200, "{body_list}");
    let entries = body_list["data"]["entries"].as_array().unwrap();
    assert!(
        !entries.iter().any(|e| e["id"] == "JE-CORP-SECRET-01"),
        "plant-scoped actor must never see company-wide (plant: None) journal entries: {entries:?}"
    );
    assert!(
        entries.iter().any(|e| e["reference"] == "PO-US-OPEN-01"),
        "plant-scoped actor should still see plant-tagged US-01 journal entries"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn rt3_p0_01_p0_02_p1_02_p1_03_p1_04_symlinks_permissions_zero_scope_and_mes_cad_confinement() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    // 1. AppState::open rejects symlinked `<workspace>/.bomcad` and `<workspace>/.bomcad/cpq-cache`
    {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws-sym-dot");
        fs::create_dir_all(&ws).unwrap();
        build_rt_workspace(&ws, false, false);
        symlink(outside.path(), ws.join(".bomcad")).unwrap();
        assert!(
            AppState::open(ServerConfig::new(&ws)).is_err(),
            "AppState::open must reject symlinked .bomcad directory"
        );
    }
    {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws-sym-cpq");
        fs::create_dir_all(ws.join(".bomcad")).unwrap();
        build_rt_workspace(&ws, false, false);
        symlink(outside.path(), ws.join(".bomcad/cpq-cache")).unwrap();
        assert!(
            AppState::open(ServerConfig::new(&ws)).is_err(),
            "AppState::open must reject symlinked .bomcad/cpq-cache directory"
        );
    }

    // 2. Runtime symlink swap of `.bomcad/cpq-cache` rejected by `/cad/{file}` (400) and `list_cad_mesh_files`
    //    + private permission hardening preserves 0400/0500 read-only modes and never follows symlinks!
    {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim_file = outside.path().join("secret.mesh");
        fs::write(&victim_file, b"OUTSIDE-SECRET").unwrap();
        fs::set_permissions(&victim_file, fs::Permissions::from_mode(0o644)).unwrap();

        let ws = tmp.path().join("ws-runtime");
        fs::create_dir_all(&ws).unwrap();
        build_rt_workspace(&ws, false, false);
        fs::set_permissions(&ws, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(ws.join("server.sqlite"), fs::Permissions::from_mode(0o600)).unwrap();

        let state = AppState::open(ServerConfig::new(&ws)).unwrap();
        let addr = spawn_server(state.clone()).await;

        // Place an owner-read-only 0400 file inside cpq-cache and verify preserve_private_permissions does NOT widen it to 0600!
        let ro_mesh = ws.join(".bomcad/cpq-cache/readonly.mesh");
        fs::write(&ro_mesh, b"RO-MESH").unwrap();
        fs::set_permissions(&ro_mesh, fs::Permissions::from_mode(0o400)).unwrap();
        let wide_mesh = ws.join(".bomcad/cpq-cache/wide.mesh");
        fs::write(&wide_mesh, b"WIDE-MESH").unwrap();
        fs::set_permissions(&wide_mesh, fs::Permissions::from_mode(0o644)).unwrap();
        state.preserve_private_permissions();
        assert_eq!(
            fs::symlink_metadata(&ro_mesh).unwrap().permissions().mode() & 0o777,
            0o400,
            "preserve_private_permissions must NEVER widen 0400 owner-read-only mode"
        );
        assert_eq!(
            fs::symlink_metadata(&wide_mesh).unwrap().permissions().mode() & 0o777,
            0o600,
            "preserve_private_permissions must tighten 0644 files inside cpq-cache to 0600"
        );

        // Replace `.bomcad/cpq-cache` with a symlink to `outside` at runtime -> `/cad/secret.mesh` returns 400!
        fs::set_permissions(&ro_mesh, fs::Permissions::from_mode(0o600)).unwrap();
        fs::remove_dir_all(ws.join(".bomcad/cpq-cache")).unwrap();
        symlink(outside.path(), ws.join(".bomcad/cpq-cache")).unwrap();
        state.preserve_private_permissions();
        assert_eq!(
            fs::symlink_metadata(&victim_file).unwrap().permissions().mode() & 0o777,
            0o644,
            "preserve_private_permissions must NEVER traverse symlinked cpq-cache into outside files"
        );

        let (st_cad, _, _) = http_raw(
            addr,
            "GET",
            "/cad/secret.mesh",
            &[("X-Bomcad-Role", "admin")],
            None,
        )
        .await;
        assert_eq!(st_cad, 400, "runtime symlinked cpq-cache must return 400 Bad Request");
    }

    // 3. Graduating a PUBLIC workspace to a PRIVATE custom target_sqlite tightens ONLY target_sqlite
    //    and leaves public workspace directories untouched!
    {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws-public");
        fs::create_dir_all(&ws).unwrap();
        build_rt_workspace(&ws, false, false);
        fs::set_permissions(&ws, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(ws.join("server.sqlite"), fs::Permissions::from_mode(0o644)).unwrap();

        let t1_src = ws.join("t1-src");
        {
            let jsonl = bomcad_erp_core::JsonlSqliteStore::open(&t1_src).unwrap();
            jsonl
                .append(&[EventEnvelope::new(
                    "US01",
                    Some(PlantId::from("US-01")),
                    "admin",
                    "test",
                    "master",
                    "part:PUB-GRAD",
                    "master.part_created",
                    json!({ "part_id": "PUB-GRAD" }),
                )])
                .unwrap();
        }
        let priv_dir = ws.join("private-out");
        fs::create_dir_all(&priv_dir).unwrap();
        fs::set_permissions(&priv_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let custom_db = priv_dir.join("grad.sqlite");

        let state = AppState::open(ServerConfig::new(&ws)).unwrap();
        fs::set_permissions(ws.join(".bomcad"), fs::Permissions::from_mode(0o755)).unwrap();
        let addr = spawn_server(state).await;

        let (st_grad, body_grad) = http_json(
            addr,
            "POST",
            "/api/migrate/graduate",
            &[("X-Bomcad-Actor", "admin"), ("X-Bomcad-Role", "admin")],
            Some(&json!({
                "source_dir": t1_src.to_string_lossy(),
                "target_sqlite": custom_db.to_string_lossy()
            })),
        )
        .await;
        assert_eq!(st_grad, 200, "graduation failed: {body_grad}");
        assert_eq!(
            fs::symlink_metadata(&custom_db).unwrap().permissions().mode() & 0o077,
            0,
            "private target_sqlite must be tightened to owner-only"
        );
        assert_eq!(
            fs::symlink_metadata(ws.join(".bomcad")).unwrap().permissions().mode() & 0o777,
            0o755,
            "public workspace .bomcad must NOT be altered when graduating to a private target_sqlite"
        );
    }

    // 4. Zero-scope RBAC returns 403 BEFORE 422/404 on BOTH /api/procure/receive and /api/finance/journal
    {
        let tmp = tempfile::tempdir().unwrap();
        build_rt_workspace(tmp.path(), false, false);
        let state = AppState::open(ServerConfig::new(tmp.path())).unwrap();
        let addr = spawn_server(state).await;

        let (st_gr, _) = http_json(
            addr,
            "POST",
            "/api/procure/receive",
            &[
                ("X-Bomcad-Actor", "zero-wh"),
                ("X-Bomcad-Role", "warehouse"),
                ("X-Bomcad-Companies", "NO_SUCH_CO"),
            ],
            Some(&json!({
                "po_id": "",
                "part_id": "",
                "qty": "0",
                "sloc": ""
            })),
        )
        .await;
        assert_eq!(st_gr, 403, "zero-scope warehouse actor must get 403 before 422 on /api/procure/receive");

        let (st_je, _) = http_json(
            addr,
            "POST",
            "/api/finance/journal",
            &[
                ("X-Bomcad-Actor", "zero-acct"),
                ("X-Bomcad-Role", "accountant"),
                ("X-Bomcad-Companies", "NO_SUCH_CO"),
            ],
            Some(&json!({
                "company": "",
                "posting_date": "2027-01-05",
                "lines": []
            })),
        )
        .await;
        assert_eq!(st_je, 403, "zero-scope accountant actor must get 403 before 422 on /api/finance/journal");

        // 5. GET /api/mes/stations ignores symlinked <workspace>/cad without panicking or escaping workspace
        let outside_cad = tempfile::tempdir().unwrap();
        fs::write(outside_cad.path().join("escaped.mesh"), b"NOT-A-VALID-MESH").unwrap();
        fs::remove_dir_all(tmp.path().join("cad")).unwrap();
        symlink(outside_cad.path(), tmp.path().join("cad")).unwrap();
        let (st_mes, body_mes) = http_json(
            addr,
            "GET",
            "/api/mes/stations",
            &[("X-Bomcad-Actor", "admin"), ("X-Bomcad-Role", "admin")],
            None,
        )
        .await;
        assert_eq!(st_mes, 200, "GET /api/mes/stations must gracefully skip symlinked cad dir: {body_mes}");
    }
}
