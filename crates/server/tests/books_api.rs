//! Live HTTP integration tests for the portable per-customer Books API (`/api/books/*`).
//!
//! Exercises the complete blank-company June 2026 Pump Shop month over real HTTP requests,
//! verifying RBAC enforcement (`Role::Agent` blocked with `403`, server-bound identity),
//! strict path confinement (no traversal, no leaked host filesystem paths), domestic Invoice PDF
//! rendering, private attachment streaming, double-import idempotency, `$5` missing bank fee
//! reconciliation, `.tar.gz` vault download + clean restore, and isolated `R2` future quote.

use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use bomcad_server::{AppState, ServerConfig, serve_on_listener};
use rust_decimal::Decimal;
use serde_json::{Value, json};

fn assert_dec_eq(actual: &Value, expected: &str) {
    let raw = actual
        .as_str()
        .unwrap_or_else(|| panic!("expected decimal string, got {actual}"));
    let a = Decimal::from_str(raw).unwrap_or_else(|e| panic!("invalid decimal '{raw}': {e}"));
    let b = Decimal::from_str(expected).expect("valid expected decimal");
    assert_eq!(a, b, "decimal mismatch: actual={raw}, expected={expected}");
}
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

async fn spawn_server(state: AppState) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = serve_on_listener(listener, state).await;
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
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
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.expect("write req");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write body");
    }

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).await.expect("status");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16 status");

    let mut content_type = String::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await.expect("hdr");
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-type")
        {
            content_type = v.trim().to_string();
        }
    }

    let mut resp_body = Vec::new();
    reader.read_to_end(&mut resp_body).await.expect("body");
    (status, content_type, resp_body)
}

async fn post_op(addr: SocketAddr, role: &str, op: &str, payload: Value) -> (u16, Value) {
    let body = serde_json::to_string(&payload).expect("json");
    let (status, _, bytes) = http_raw(
        addr,
        "POST",
        &format!("/api/books/op/{op}"),
        &[
            ("Content-Type", "application/json"),
            ("X-Bomcad-Role", role),
            ("X-Bomcad-Actor", "owner-http-test"),
        ],
        Some(&body),
    )
    .await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!("invalid JSON from {op} (status {status}): {e} — raw: {}", String::from_utf8_lossy(&bytes))
    });
    (status, parsed)
}

async fn must_op(addr: SocketAddr, op: &str, payload: Value) -> Value {
    let (status, body) = post_op(addr, "admin", op, payload).await;
    assert_eq!(status, 200, "op {op} failed with {status}: {body}");
    assert_eq!(body["ok"], true, "op {op} ok != true: {body}");
    body["data"].clone()
}

#[tokio::test]
async fn books_http_full_pump_shop_month_rbac_pdf_download_and_restore() {
    let tmp = TempDir::new().expect("tempdir");
    let state = AppState::open(ServerConfig::new(tmp.path()))
        .expect("open empty workspace state");
    let addr = spawn_server(state).await;

    let vault = "pump-shop-http";

    // 1. Security checks: path traversal & Agent role spoof MUST be rejected!
    let (bad_slug_status, _) = post_op(
        addr,
        "admin",
        "books.vault.create",
        json!({
            "vault": "../escape",
            "company_code": "BAD01",
            "legal_name": "Bad",
            "currency": "USD",
            "confirmed": true
        }),
    )
    .await;
    assert_eq!(bad_slug_status, 400, "path traversal slug must be 400");

    let (agent_status, agent_body) = post_op(
        addr,
        "agent",
        "books.vault.create",
        json!({
            "vault": vault,
            "company_code": "PUMP01",
            "legal_name": "Spoof Attempt",
            "currency": "USD",
            "sign_off": { "confirmed": true, "actor_id": "fake", "display_name": "Fake", "role": "admin" }
        }),
    )
    .await;
    assert_eq!(agent_status, 403, "Agent role must be blocked with 403: {agent_body}");

    // 2. Owner creates blank private SQLite vault; verify host path is scrubbed!
    let created = must_op(
        addr,
        "books.vault.create",
        json!({
            "vault": vault,
            "company_code": "PUMP01",
            "legal_name": "Fictional Pump Shop LLC",
            "currency": "USD",
            "fiscal_year_start_month": 1,
            "linked_cad_project": "examples/pump-mount",
            "country_iso2": "US",
            "confirmed": true
        }),
    )
    .await;
    assert_eq!(created["meta"]["company_code"], "PUMP01");
    for path_key in ["vault_path", "sqlite_path", "attachments_dir"] {
        assert!(
            !created[path_key].as_str().unwrap_or("").contains('/'),
            "HTTP response key '{path_key}' must not leak absolute host filesystem paths: {created}"
        );
    }

    // 3. Opening cash $1,000 + Equity $1,000
    must_op(
        addr,
        "books.opening.record",
        json!({
            "vault": vault,
            "entry_id": "OPEN-2026-06",
            "date": "2026-06-01",
            "memo": "Opening checking cash",
            "lines": [
                { "account": "1100", "amount": "1000.00" },
                { "account": "3000", "amount": "1000.00" }
            ],
            "confirmed": true
        }),
    )
    .await;

    // 4. PO1 (12 x $25), REC1 (LOT1), BILL1 ($300), CP1 (Card 2050), CARDPAY1 (Checking -> Card)
    must_op(
        addr,
        "books.po.create",
        json!({
            "vault": vault,
            "po_id": "PO1",
            "date": "2026-06-02",
            "vendor_id": "V-PUMP",
            "vendor_name": "Pump Parts Co.",
            "part_id": "PUMP-A",
            "description": "Pump Housing Assembly",
            "quantity": "12",
            "unit_price": "25.00",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.po.receive",
        json!({
            "vault": vault,
            "receipt_id": "REC1",
            "po_id": "PO1",
            "date": "2026-06-03",
            "lot_id": "LOT1",
            "quantity": "12",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.bills.record",
        json!({
            "vault": vault,
            "bill_id": "BILL1",
            "date": "2026-06-04",
            "due_date": "2026-06-19",
            "vendor_id": "V-PUMP",
            "vendor_name": "Pump Parts Co.",
            "printed_reference": "BILL1",
            "receipt_id": "REC1",
            "description": "Pump parts lot LOT1",
            "amount": "300.00",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.bills.pay",
        json!({
            "vault": vault,
            "payment_id": "CP1",
            "bill_id": "BILL1",
            "vendor_id": "V-PUMP",
            "date": "2026-06-05",
            "amount": "300.00",
            "pay_from_account": "2050",
            "reference": "Card payment",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.transfer.record",
        json!({
            "vault": vault,
            "transfer_id": "CARDPAY1",
            "date": "2026-06-08",
            "from_account": "1100",
            "to_account": "2050",
            "amount": "300.00",
            "memo": "Pay business credit card",
            "confirmed": true
        }),
    )
    .await;

    // 5. Build 8 serialized units (WO1, R1, M01..M08), Ship 8, Invoice $600 + $48 tax = $648
    must_op(
        addr,
        "books.builds.record",
        json!({
            "vault": vault,
            "work_order_id": "WO1",
            "date": "2026-06-10",
            "component_part": "PUMP-A",
            "component_lot": "LOT1",
            "finished_part": "MOUNT-ASSY",
            "revision": "R1",
            "units": "8",
            "component_qty_per_unit": "1",
            "serials": ["M01", "M02", "M03", "M04", "M05", "M06", "M07", "M08"],
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.shipments.record",
        json!({
            "vault": vault,
            "shipment_id": "SHIP1",
            "work_order_id": "WO1",
            "date": "2026-06-12",
            "units": "8",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.invoices.create",
        json!({
            "vault": vault,
            "invoice_id": "INV1",
            "date": "2026-06-12",
            "due_date": "2026-07-12",
            "customer_id": "C-RIVER",
            "customer_name": "Riverworks Lab",
            "shipment_id": "SHIP1",
            "lines": [{
                "part_id": "MOUNT-ASSY",
                "description": "Pump Mount Assembly (Rev R1)",
                "quantity": "8",
                "unit_price": "75.00",
                "is_service": false
            }],
            "tax_amount": "48.00",
            "tax_note": "Illustrative 8% sales tax (not filed automatically)",
            "confirmed": true
        }),
    )
    .await;

    // Verify domestic Invoice PDF endpoint streams real PDF bytes!
    let (pdf_status, pdf_ct, pdf_bytes) = http_raw(
        addr,
        "GET",
        &format!("/api/books/invoice/INV1/pdf?vault={vault}"),
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert_eq!(pdf_status, 200);
    assert!(pdf_ct.contains("application/pdf"), "expected PDF content-type, got {pdf_ct}");
    assert!(pdf_bytes.starts_with(b"%PDF-"), "expected valid PDF header");

    // 6. Collect $648 into processor clearing 1150, then settle payout $630 net / $18 fee
    must_op(
        addr,
        "books.payments.collect",
        json!({
            "vault": vault,
            "payment_id": "PAY1",
            "invoice_id": "INV1",
            "date": "2026-06-15",
            "amount": "648.00",
            "deposit_account": "1150",
            "reference": "Card checkout",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.payments.payout",
        json!({
            "vault": vault,
            "payout_id": "DEP1",
            "date": "2026-06-18",
            "bank_account": "1100",
            "processor_account": "1150",
            "fee_account": "6200",
            "gross_collected": "648.00",
            "fee_amount": "18.00",
            "net_deposit": "630.00",
            "reference": "Processor payout",
            "confirmed": true
        }),
    )
    .await;

    // 7. Import checking & card statements TWICE (proving zero duplicate lines!)
    let checking_csv = "date,id,description,amount\n2026-06-08,B1,Credit card payment,-300.00\n2026-06-18,B2,Card processor deposit,630.00\n2026-06-30,B3,Monthly bank service fee,-5.00\n";
    let card_csv = "date,id,description,amount\n2026-06-05,C1,Pump Parts Co.,300.00\n2026-06-08,C2,Card payment - thank you,-300.00\n";

    let imp1 = must_op(
        addr,
        "books.statements.import",
        json!({
            "vault": vault,
            "account_code": "1100",
            "format": "csv",
            "source_label": "checking-june-2026.csv",
            "statement_id": "STMT-CHK-2026-06",
            "period_start": "2026-06-01",
            "period_end": "2026-06-30",
            "raw_content": checking_csv,
            "opening_balance": "1000.00",
            "closing_balance": "1325.00",
            "confirmed": true
        }),
    )
    .await;
    assert_eq!(imp1["imported_count"], 3);
    let csv_attachment_id = imp1["attachment_id"].as_str().expect("attachment_id").to_string();

    // Verify private attachment download works for owner!
    let (att_status, _, att_bytes) = http_raw(
        addr,
        "GET",
        &format!("/api/books/attachment/{csv_attachment_id}?vault={vault}"),
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert_eq!(att_status, 200);
    assert_eq!(String::from_utf8_lossy(&att_bytes), checking_csv);

    let imp1_repeat = must_op(
        addr,
        "books.statements.import",
        json!({
            "vault": vault,
            "account_code": "1100",
            "format": "csv",
            "source_label": "checking-june-2026.csv",
            "statement_id": "STMT-CHK-2026-06",
            "period_start": "2026-06-01",
            "period_end": "2026-06-30",
            "raw_content": checking_csv,
            "opening_balance": "1000.00",
            "closing_balance": "1325.00",
            "confirmed": true
        }),
    )
    .await;
    assert_eq!(imp1_repeat["imported_count"], 0);
    assert_eq!(imp1_repeat["duplicate_skipped_count"], 3);

    let imp_card = must_op(
        addr,
        "books.statements.import",
        json!({
            "vault": vault,
            "account_code": "2050",
            "format": "csv",
            "source_label": "card-june-2026.csv",
            "statement_id": "STMT-CARD-2026-06",
            "period_start": "2026-06-01",
            "period_end": "2026-06-30",
            "raw_content": card_csv,
            "opening_balance": "0.00",
            "closing_balance": "0.00",
            "confirmed": true
        }),
    )
    .await;
    assert_eq!(imp_card["imported_count"], 2);

    // Match B1, B2 and C1, C2 via candidate suggestions
    let chk_lines = must_op(addr, "books.statements.list", json!({ "vault": vault, "account_code": "1100" })).await;
    let mut b3_line_id = String::new();
    for line in chk_lines.as_array().expect("chk lines") {
        let ext = line["external_id"].as_str().unwrap_or("");
        if ext == "B3" {
            b3_line_id = line["line_id"].as_str().unwrap().to_string();
        } else {
            let je_id = line["suggested_matches"][0]["journal_entry_id"]
                .as_str()
                .expect("suggested match je");
            must_op(
                addr,
                "books.statements.match",
                json!({
                    "vault": vault,
                    "line_id": line["line_id"],
                    "journal_entry_id": je_id,
                    "confirmed": true
                }),
            )
            .await;
        }
    }
    let card_lines = must_op(addr, "books.statements.list", json!({ "vault": vault, "account_code": "2050" })).await;
    for line in card_lines.as_array().expect("card lines") {
        let je_id = line["suggested_matches"][0]["journal_entry_id"]
            .as_str()
            .expect("card suggested match je");
        must_op(
            addr,
            "books.statements.match",
            json!({
                "vault": vault,
                "line_id": line["line_id"],
                "journal_entry_id": je_id,
                "confirmed": true
            }),
        )
        .await;
    }

    // Verify pre-fee reconciliation difference = $5.00
    let pre_fee_stmts = must_op(
        addr,
        "books.reports.statements",
        json!({ "vault": vault, "from": "2026-06-01", "to": "2026-06-30", "basis": "accrual" }),
    )
    .await;
    assert_eq!(pre_fee_stmts["checking_balance"], "1330.00");
    assert_eq!(pre_fee_stmts["income_statement"]["net_income"], "382.00");

    let pre_fee_rec = must_op(
        addr,
        "books.reconcile.status",
        json!({ "vault": vault, "account_code": "1100", "cutoff_date": "2026-06-30" }),
    )
    .await;
    assert_eq!(pre_fee_rec["books_minus_statement"], "5.00");
    assert_eq!(pre_fee_rec["is_reconciled"], false);

    // Record missing $5 bank fee & complete both reconciliations
    must_op(
        addr,
        "books.statements.create_and_match",
        json!({
            "vault": vault,
            "line_id": b3_line_id,
            "category_account": "6210",
            "memo": "Monthly bank service fee",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.reconcile.complete",
        json!({
            "vault": vault,
            "reconciliation_id": "REC-1100-2026-06",
            "account_code": "1100",
            "cutoff_date": "2026-06-30",
            "statement_opening": "1000.00",
            "statement_closing": "1325.00",
            "confirmed": true
        }),
    )
    .await;
    must_op(
        addr,
        "books.reconcile.complete",
        json!({
            "vault": vault,
            "reconciliation_id": "REC-2050-2026-06",
            "account_code": "2050",
            "cutoff_date": "2026-06-30",
            "statement_opening": "0.00",
            "statement_closing": "0.00",
            "confirmed": true
        }),
    )
    .await;

    // 8. Verify exact final expected Pump Shop numbers!
    let final_stmts = must_op(
        addr,
        "books.reports.statements",
        json!({ "vault": vault, "from": "2026-06-01", "to": "2026-06-30", "basis": "accrual" }),
    )
    .await;
    let final_stock = must_op(
        addr,
        "books.stock.list",
        json!({ "vault": vault, "as_of": "2026-06-30" }),
    )
    .await;
    let final_bills = must_op(
        addr,
        "books.bills.list",
        json!({ "vault": vault, "as_of": "2026-06-30" }),
    )
    .await;
    let final_invs = must_op(
        addr,
        "books.invoices.list",
        json!({ "vault": vault, "as_of": "2026-06-30" }),
    )
    .await;
    assert_dec_eq(&final_stmts["checking_balance"], "1325.00");
    assert_dec_eq(&final_stock["total_units"], "4");
    assert_dec_eq(&final_stock["total_stock_value"], "100.00");
    assert_dec_eq(&final_stmts["balance_sheet"]["total_assets"], "1425.00");
    assert_dec_eq(&final_stmts["income_statement"]["total_revenue"], "600.00");
    assert_dec_eq(&final_stmts["income_statement"]["total_cogs"], "200.00");
    assert_dec_eq(&final_stmts["income_statement"]["gross_margin"], "400.00");
    assert_dec_eq(&final_stmts["processor_fees"], "18.00");
    assert_dec_eq(&final_stmts["bank_fees"], "5.00");
    assert_dec_eq(&final_stmts["income_statement"]["net_income"], "377.00");
    assert_dec_eq(&final_stmts["opening_equity_balance"], "1000.00");
    assert_dec_eq(&final_stmts["tax_payable_balance"], "48.00");
    assert_dec_eq(&final_bills["total_open_bills"], "0.00");
    assert_dec_eq(&final_invs["total_open_invoices"], "0.00");
    assert_dec_eq(&final_stmts["card_balance"], "0.00");
    assert_dec_eq(&final_stmts["processor_balance"], "0.00");
    assert_dec_eq(&final_stmts["receipt_clearing_balance"], "0.00");
    assert_dec_eq(&final_stmts["ledger_imbalance"], "0.00");
    // IRS Cash-Basis Net Income: $600 collected rev - $200 COGS - $18 proc fee - $5 bank fee = $377.00
    // (unsold $100 inventory asset & $48 sales tax payable are excluded from cash-basis P&L).
    assert_dec_eq(&final_stmts["cash_basis_summary"]["net_cash_income"], "377.00");

    // Verify self-protecting .gitignore files exist inside private vaults & export roots!
    assert!(tmp.path().join(".bomcad/books-vaults/.gitignore").is_file());
    assert!(tmp.path().join(".bomcad/books-vaults").join(vault).join(".gitignore").is_file());

    // 9. Close June, export portable vault, download gzip, restore into fresh slug, and re-verify!
    let closed = must_op(
        addr,
        "books.period.close",
        json!({ "vault": vault, "year": 2026, "month": 6, "confirmed": true }),
    )
    .await;
    assert_eq!(closed["ledger_balanced"], true);

    let exported = must_op(
        addr,
        "books.vault.export",
        json!({ "vault": vault, "archive_name": "pump-june-2026.tar.gz", "confirmed": true }),
    )
    .await;
    assert_eq!(exported["archive_path"], "pump-june-2026.tar.gz");
    assert!(tmp.path().join(".bomcad/books-exports/.gitignore").is_file());

    let (dl_status, dl_ct, dl_bytes) = http_raw(
        addr,
        "GET",
        &format!("/api/books/vault/download?vault={vault}"),
        &[("X-Bomcad-Role", "admin")],
        None,
    )
    .await;
    assert_eq!(dl_status, 200);
    assert!(dl_ct.contains("application/gzip"));
    assert!(dl_bytes.len() > 20 && dl_bytes[0] == 0x1f && dl_bytes[1] == 0x8b, "valid gzip magic");

    let restored = must_op(
        addr,
        "books.vault.restore",
        json!({
            "archive_name": "pump-june-2026.tar.gz",
            "dest_vault": "pump-shop-restored",
            "confirmed": true
        }),
    )
    .await;
    assert_eq!(restored["manifest"]["company_code"], "PUMP01");
    assert_eq!(restored["trial_balance_balanced"], true);

    let restored_stmts = must_op(
        addr,
        "books.reports.statements",
        json!({ "vault": "pump-shop-restored", "from": "2026-06-01", "to": "2026-06-30", "basis": "accrual" }),
    )
    .await;
    assert_dec_eq(&restored_stmts["checking_balance"], "1325.00");
    assert_dec_eq(&restored_stmts["income_statement"]["net_income"], "377.00");
    assert_dec_eq(&restored_stmts["ledger_imbalance"], "0.00");

    // 10. Isolated future quote (R2, 8 units @ $22 on 2026-07-01) -> $24 savings, zero June change!
    let quote = must_op(
        addr,
        "books.quote.compare",
        json!({
            "vault": vault,
            "proposal_id": "Q-R2-JULY",
            "date": "2026-07-01",
            "baseline_work_order_id": "WO1",
            "proposed_revision": "R2",
            "proposed_part_id": "PUMP-B",
            "planned_units": "8",
            "proposed_unit_price": "22.00",
            "physical_fit_status": "unverified",
            "notes": "Compare candidate R2 pump supplier quote",
            "confirmed": true
        }),
    )
    .await;
    assert_dec_eq(&quote["possible_savings"], "24.00");
    assert_dec_eq(&quote["change_to_historical_profit"], "0.00");
    assert_eq!(quote["posted_to_ledger"], false);
    assert!(!quote["uncertainties"].as_array().unwrap().is_empty());

    let post_quote_stmts = must_op(
        addr,
        "books.reports.statements",
        json!({ "vault": vault, "from": "2026-06-01", "to": "2026-06-30", "basis": "accrual" }),
    )
    .await;
    assert_dec_eq(&post_quote_stmts["income_statement"]["net_income"], "377.00");
}
