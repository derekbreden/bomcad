//! End-to-end FFI integration tests for `books.*` operations through `bc_call`.
//!
//! Proves the native Mac C ABI bridge drives the real `bomcad-books` / `bomcad-finance` /
//! `bomcad-ledger` / `bomcad-docs-pdf` private SQLite vault with zero parallel ledger and
//! zero hardcoded figures:
//! 1. Strict error boundaries (missing vault, missing sign-off, agent role rejection).
//! 2. Complete fictional June Pump Shop cycle: blank vault -> equity -> custom accounts ->
//!    PO & receipt -> vendor bill & card pay -> checking transfer -> serialized build ->
//!    shipment -> customer invoice + PDF -> collection -> processor payout -> CSV statement
//!    import & repeat-import idempotency -> missing `$5` bank fee pre/post -> reconcile &
//!    reopen -> month close -> accountant export -> `.tar.gz` backup & verified restore ->
//!    isolated `$22` R2 future quote leaving June profit untouched.
//! 3. Alternate-input parametric rerun proving zero hardcoded expectations.

use std::ffi::{CStr, CString};

use base64::Engine as _;
use bomcad_ffi::{BCEngine, bc_call, bc_engine_free, bc_engine_new, bc_free};
use serde_json::{Value, json};
use tempfile::TempDir;

struct TestEngine {
    ptr: *mut BCEngine,
    _cache: TempDir,
}

impl TestEngine {
    fn new() -> Self {
        let cache = TempDir::new().expect("temp cache dir");
        let opts = CString::new(json!({ "cache_dir": cache.path() }).to_string()).unwrap();
        let ptr = unsafe { bc_engine_new(opts.as_ptr()) };
        assert!(!ptr.is_null(), "bc_engine_new returned null");
        Self { ptr, _cache: cache }
    }

    fn call(&self, request: Value) -> Value {
        let raw = CString::new(request.to_string()).expect("valid json cstring");
        let reply_ptr = unsafe { bc_call(self.ptr, raw.as_ptr()) };
        assert!(!reply_ptr.is_null(), "bc_call returned null");
        let text = unsafe { CStr::from_ptr(reply_ptr) }
            .to_str()
            .expect("utf8 reply")
            .to_owned();
        unsafe { bc_free(reply_ptr) };
        serde_json::from_str(&text).expect("valid json reply")
    }

    fn call_ok(&self, request: Value) -> Value {
        let reply = self.call(request.clone());
        assert_eq!(
            reply["ok"],
            Value::Bool(true),
            "op {} failed: {}",
            request["op"],
            reply
        );
        reply["result"].clone()
    }
}

impl Drop for TestEngine {
    fn drop(&mut self) {
        unsafe { bc_engine_free(self.ptr) };
    }
}

fn owner_sign_off() -> Value {
    json!({
        "confirmed": true,
        "actor_id": "owner-demo",
        "display_name": "Shop Owner",
        "role": "admin"
    })
}

fn as_cents(v: &Value) -> i64 {
    let s = v.as_str().expect("decimal string");
    let d: rust_decimal::Decimal = s.parse().expect("valid decimal");
    let scaled = d * rust_decimal::Decimal::from(100);
    scaled.round().to_string().parse().expect("integer cents")
}

#[test]
fn books_ffi_enforces_strict_vault_and_sign_off_boundaries() {
    let engine = TestEngine::new();
    let tmp = TempDir::new().unwrap();
    let missing_vault = tmp.path().join("does-not-exist");

    // Strict open: never falls back to a fake demo store.
    let err = engine.call(json!({
        "op": "books.vault.summary",
        "vault_path": missing_vault,
    }));
    assert_eq!(err["ok"], Value::Bool(false));

    // Create blank vault.
    let vault = tmp.path().join("blank-vault");
    let summary = engine.call_ok(json!({
        "op": "books.vault.create",
        "vault_path": vault,
        "company_code": "STRICT1",
        "legal_name": "Strict Boundary Shop LLC",
        "currency": "USD",
    }));
    assert_eq!(summary["meta"]["company_code"], "STRICT1");
    assert_eq!(summary["durable"], Value::Bool(true));
    assert_eq!(summary["provider_boundaries"]["live_money_connected"], Value::Bool(false));

    // Missing confirmation must be rejected.
    let unconfirmed = engine.call(json!({
        "op": "books.opening.record",
        "vault_path": vault,
        "entry_id": "OPEN-FAIL",
        "date": "2026-06-01",
        "lines": [
            { "account": "1100", "amount": "100.00", "side": "debit" },
            { "account": "3000", "amount": "100.00", "side": "credit" }
        ]
    }));
    assert_eq!(unconfirmed["ok"], Value::Bool(false));
    assert_eq!(unconfirmed["error"]["code"], "bad_request");

    // Agent role cannot self-sign financial postings.
    let agent_attempt = engine.call(json!({
        "op": "books.opening.record",
        "vault_path": vault,
        "entry_id": "OPEN-AGENT",
        "date": "2026-06-01",
        "lines": [
            { "account": "1100", "amount": "100.00", "side": "debit" },
            { "account": "3000", "amount": "100.00", "side": "credit" }
        ],
        "sign_off": { "confirmed": true, "actor_id": "bot-1", "role": "agent" }
    }));
    assert_eq!(agent_attempt["ok"], Value::Bool(false));
    assert_eq!(agent_attempt["error"]["code"], "unauthorized");
}

#[test]
fn books_ffi_full_june_pump_shop_cycle_restore_and_isolated_quote() {
    let engine = TestEngine::new();
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("june-pump-shop");

    // 1. Blank private vault
    engine.call_ok(json!({
        "op": "books.vault.create",
        "vault_path": vault,
        "company_code": "PUMP1",
        "legal_name": "June Pump Shop LLC (Fictional)",
        "currency": "USD",
    }));

    // 2. Opening balance equity ($1,000 checking)
    engine.call_ok(json!({
        "op": "books.opening.record",
        "vault_path": vault,
        "entry_id": "OPEN1",
        "date": "2026-06-01",
        "memo": "Opening checking cash",
        "lines": [
            { "account": "1100", "amount": "1000.00", "side": "debit" },
            { "account": "3000", "amount": "1000.00", "side": "credit" }
        ],
        "sign_off": owner_sign_off()
    }));

    // 3. Custom account create / rename / deactivate
    engine.call_ok(json!({
        "op": "books.accounts.create",
        "vault_path": vault,
        "code": "6380",
        "name": "Prototype Tooling",
        "account_type": "expense",
        "role": "expense",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.accounts.rename",
        "vault_path": vault,
        "code": "6380",
        "new_name": "Shop Fixtures & Jigs",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.accounts.deactivate",
        "vault_path": vault,
        "code": "6380",
        "active": false,
        "sign_off": owner_sign_off()
    }));

    // 4. PO, receipt into LOT1, vendor bill, card payment, checking->card transfer
    engine.call_ok(json!({
        "op": "books.po.create",
        "vault_path": vault,
        "po_id": "PO1",
        "date": "2026-06-02",
        "vendor_id": "V-PUMP",
        "vendor_name": "Fictional Pump Supply Co",
        "part_id": "PUMP-A",
        "description": "Pump assembly unit",
        "quantity": "12",
        "unit_price": "25.00",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.po.receive",
        "vault_path": vault,
        "receipt_id": "REC1",
        "po_id": "PO1",
        "date": "2026-06-04",
        "lot_id": "LOT1",
        "quantity": "12",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.bills.record",
        "vault_path": vault,
        "bill_id": "BILL1",
        "date": "2026-06-05",
        "vendor_id": "V-PUMP",
        "vendor_name": "Fictional Pump Supply Co",
        "receipt_id": "REC1",
        "amount": "300.00",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.bills.pay",
        "vault_path": vault,
        "payment_id": "CP1",
        "bill_id": "BILL1",
        "date": "2026-06-06",
        "amount": "300.00",
        "pay_from_account": "2050",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.transfer.record",
        "vault_path": vault,
        "transfer_id": "CARDPAY1",
        "date": "2026-06-15",
        "from_account": "1100",
        "to_account": "2050",
        "amount": "300.00",
        "memo": "Pay business credit card",
        "sign_off": owner_sign_off()
    }));

    // 5. Serialized build (WO1, R1, M01..M08) + shipment (SHIP1, 8 units) + invoice (INV1) + PDF
    engine.call_ok(json!({
        "op": "books.builds.record",
        "vault_path": vault,
        "work_order_id": "WO1",
        "date": "2026-06-08",
        "component_part": "PUMP-A",
        "component_lot": "LOT1",
        "finished_part": "PUMP-A-FG",
        "revision": "R1",
        "units": "8",
        "serials": ["M01", "M02", "M03", "M04", "M05", "M06", "M07", "M08"],
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.shipments.record",
        "vault_path": vault,
        "shipment_id": "SHIP1",
        "work_order_id": "WO1",
        "date": "2026-06-10",
        "units": "8",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.invoices.create",
        "vault_path": vault,
        "invoice_id": "INV1",
        "date": "2026-06-10",
        "customer_id": "CUST-01",
        "customer_name": "Fictional Café Buyer",
        "shipment_id": "SHIP1",
        "lines": [{
            "part_id": "PUMP-A-FG",
            "description": "Serialized Pump Assembly Rev R1",
            "quantity": "8",
            "unit_price": "75.00",
            "is_service": false
        }],
        "tax_amount": "48.00",
        "tax_note": "Illustrative example tax amount",
        "sign_off": owner_sign_off()
    }));
    let pdf_res = engine.call_ok(json!({
        "op": "books.invoices.pdf",
        "vault_path": vault,
        "invoice_id": "INV1"
    }));
    let pdf_bytes = base64::engine::general_purpose::STANDARD
        .decode(pdf_res["pdf_base64"].as_str().unwrap())
        .expect("valid pdf base64");
    assert!(pdf_bytes.starts_with(b"%PDF-"), "rendered invoice must be a real PDF");

    // 6. Customer collection ($648 -> 1150) & processor payout ($18 fee, $630 net -> 1100)
    engine.call_ok(json!({
        "op": "books.payments.collect",
        "vault_path": vault,
        "payment_id": "PAY1",
        "invoice_id": "INV1",
        "date": "2026-06-12",
        "amount": "648.00",
        "deposit_account": "1150",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.payments.payout",
        "vault_path": vault,
        "payout_id": "DEP1",
        "date": "2026-06-14",
        "gross_collected": "648.00",
        "fee_amount": "18.00",
        "net_deposit": "630.00",
        "sign_off": owner_sign_off()
    }));

    // 7. Import checking CSV statement TWICE (proving idempotent duplicate skipping)
    let bank_csv = "date,id,description,amount\n2026-06-14,B1,Processor payout DEP1,630.00\n2026-06-15,B2,Card payment CARDPAY1,-300.00\n2026-06-30,B3,Monthly bank fee,-5.00\n";
    let imp1 = engine.call_ok(json!({
        "op": "books.statements.import",
        "vault_path": vault,
        "account_code": "1100",
        "format": "csv",
        "source_label": "checking-2026-06.csv",
        "opening_balance": "1000.00",
        "closing_balance": "1325.00",
        "period_end": "2026-06-30",
        "raw_content": bank_csv,
        "sign_off": owner_sign_off()
    }));
    assert_eq!(imp1["imported_count"], 3);
    assert_eq!(imp1["duplicate_skipped_count"], 0);

    let imp2 = engine.call_ok(json!({
        "op": "books.statements.import",
        "vault_path": vault,
        "account_code": "1100",
        "format": "csv",
        "source_label": "checking-2026-06.csv",
        "opening_balance": "1000.00",
        "closing_balance": "1325.00",
        "period_end": "2026-06-30",
        "raw_content": bank_csv,
        "sign_off": owner_sign_off()
    }));
    assert_eq!(imp2["imported_count"], 0);
    assert_eq!(imp2["duplicate_skipped_count"], 3);

    // Match the two existing entries (DEP1 & CARDPAY1), leaving B3 (-$5 fee) unmatched.
    let lines = engine
        .call_ok(json!({
            "op": "books.statements.list",
            "vault_path": vault,
            "account_code": "1100"
        }))
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(lines.len(), 3);
    let mut fee_line_id = String::new();
    let mut stmt_attachment_id = String::new();
    for line in &lines {
        if stmt_attachment_id.is_empty() {
            stmt_attachment_id = line["source_attachment_id"].as_str().unwrap_or("").to_string();
        }
        if line["external_id"].as_str() == Some("B3") {
            fee_line_id = line["line_id"].as_str().unwrap().to_string();
            continue;
        }
        let je_id = line["suggested_matches"][0]["journal_entry_id"]
            .as_str()
            .expect("suggested match journal id");
        engine.call_ok(json!({
            "op": "books.statements.match",
            "vault_path": vault,
            "line_id": line["line_id"],
            "journal_entry_id": je_id,
            "sign_off": owner_sign_off()
        }));
    }
    assert!(!fee_line_id.is_empty());

    // Verify PRE-FEE state: $1,330 checking, $382 net income, +$5.00 bank difference!
    let pre_stmts = engine.call_ok(json!({
        "op": "books.reports.statements",
        "vault_path": vault,
        "from": "2026-06-01",
        "to": "2026-06-30",
        "basis": "accrual"
    }));
    assert_eq!(as_cents(&pre_stmts["checking_balance"]), 133_000);
    assert_eq!(as_cents(&pre_stmts["income_statement"]["net_income"]), 38_200);
    let pre_rec = engine.call_ok(json!({
        "op": "books.reconcile.status",
        "vault_path": vault,
        "account_code": "1100",
        "cutoff_date": "2026-06-30"
    }));
    assert_eq!(as_cents(&pre_rec["books_minus_statement"]), 500);
    assert_eq!(pre_rec["is_reconciled"], Value::Bool(false));

    // 8. Record & match missing $5 bank fee -> verify EXACT June targets!
    engine.call_ok(json!({
        "op": "books.statements.create_and_match",
        "vault_path": vault,
        "line_id": fee_line_id,
        "category_account": "6210",
        "memo": "Monthly bank fee",
        "sign_off": owner_sign_off()
    }));

    let dash = engine.call_ok(json!({
        "op": "books.dashboard",
        "vault_path": vault,
        "as_of": "2026-06-30"
    }));
    assert_eq!(as_cents(&dash["statements"]["checking_balance"]), 132_500);
    assert_eq!(as_cents(&dash["stock"]["total_stock_value"]), 10_000);
    assert_eq!(as_cents(&dash["statements"]["tax_payable_balance"]), 4_800);
    assert_eq!(as_cents(&dash["statements"]["income_statement"]["gross_margin"]), 40_000);
    assert_eq!(as_cents(&dash["statements"]["income_statement"]["net_income"]), 37_700);
    assert_eq!(as_cents(&dash["statements"]["card_balance"]), 0);
    assert_eq!(as_cents(&dash["vendor_bills"]["total_open_bills"]), 0);
    assert_eq!(as_cents(&dash["customer_invoices"]["total_open_invoices"]), 0);
    assert_eq!(as_cents(&dash["statements"]["processor_balance"]), 0);
    assert_eq!(as_cents(&dash["statements"]["receipt_clearing_balance"]), 0);
    assert_eq!(as_cents(&dash["statements"]["ledger_imbalance"]), 0);
    // Margin trace proves part, lot, revision, serials, customer sale, and realized margin!
    let trace = &dash["margin_traces"][0];
    assert_eq!(trace["component_part"], "PUMP-A");
    assert_eq!(trace["component_lot"], "LOT1");
    assert_eq!(trace["revision"], "R1");
    assert_eq!(as_cents(&trace["gross_profit"]), 40_000);

    // 9. Complete, reopen, and re-complete reconciliation, then close June month
    engine.call_ok(json!({
        "op": "books.reconcile.complete",
        "vault_path": vault,
        "reconciliation_id": "REC-1100-2026-06",
        "account_code": "1100",
        "cutoff_date": "2026-06-30",
        "statement_opening": "1000.00",
        "statement_closing": "1325.00",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.reconcile.reopen",
        "vault_path": vault,
        "reconciliation_id": "REC-1100-2026-06",
        "reason": "Audit review check",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.reconcile.complete",
        "vault_path": vault,
        "reconciliation_id": "REC-1100-2026-06-FINAL",
        "account_code": "1100",
        "cutoff_date": "2026-06-30",
        "statement_opening": "1000.00",
        "statement_closing": "1325.00",
        "sign_off": owner_sign_off()
    }));
    // Import & reconcile 2050 Business Credit Card statement before closing June
    let card_csv = "date,id,description,amount\n2026-06-06,C1,Supplier bill CP1,300.00\n2026-06-15,C2,Card payment CARDPAY1,-300.00\n";
    let card_imp = engine.call_ok(json!({
        "op": "books.statements.import",
        "vault_path": vault,
        "account_code": "2050",
        "format": "csv",
        "source_label": "card-2026-06.csv",
        "opening_balance": "0.00",
        "closing_balance": "0.00",
        "period_end": "2026-06-30",
        "raw_content": card_csv,
        "sign_off": owner_sign_off()
    }));
    assert_eq!(card_imp["imported_count"], 2);
    let card_lines = engine
        .call_ok(json!({
            "op": "books.statements.list",
            "vault_path": vault,
            "account_code": "2050"
        }))
        .as_array()
        .unwrap()
        .clone();
    for line in &card_lines {
        let je_id = line["suggested_matches"][0]["journal_entry_id"]
            .as_str()
            .expect("suggested card match journal id");
        engine.call_ok(json!({
            "op": "books.statements.match",
            "vault_path": vault,
            "line_id": line["line_id"],
            "journal_entry_id": je_id,
            "sign_off": owner_sign_off()
        }));
    }
    engine.call_ok(json!({
        "op": "books.reconcile.complete",
        "vault_path": vault,
        "reconciliation_id": "REC-2050-2026-06",
        "account_code": "2050",
        "cutoff_date": "2026-06-30",
        "statement_opening": "0.00",
        "statement_closing": "0.00",
        "sign_off": owner_sign_off()
    }));

    let close = engine.call_ok(json!({
        "op": "books.period.close",
        "vault_path": vault,
        "year": 2026,
        "month": 6,
        "require_bank_reconciliation": true,
        "sign_off": owner_sign_off()
    }));
    assert_eq!(close["status"], "closed");
    assert_eq!(close["ledger_balanced"], Value::Bool(true));

    // 10. Accountant export, portable `.tar.gz` backup, restore into clean folder & read attachment
    let cpa_dir = tmp.path().join("cpa-export");
    let cpa = engine.call_ok(json!({
        "op": "books.export.accountant",
        "vault_path": vault,
        "dest_dir": cpa_dir,
        "from": "2026-06-01",
        "to": "2026-06-30"
    }));
    assert_eq!(cpa["trial_balance_balanced"], Value::Bool(true));

    let backup_archive = tmp.path().join("june-backup.tar.gz");
    engine.call_ok(json!({
        "op": "books.vault.export",
        "vault_path": vault,
        "dest_path": backup_archive
    }));
    let restored_dir = tmp.path().join("restored-clean-vault");
    let restore = engine.call_ok(json!({
        "op": "books.vault.restore",
        "archive_path": backup_archive,
        "dest_path": restored_dir
    }));
    assert_eq!(restore["trial_balance_balanced"], Value::Bool(true));
    assert!(restore["verified_file_count"].as_u64().unwrap() >= 3);

    // Owner-chosen evidence read works on restored clean vault
    let att = engine.call_ok(json!({
        "op": "books.attachments.read",
        "vault_path": restored_dir,
        "attachment_id": stmt_attachment_id
    }));
    let att_bytes = base64::engine::general_purpose::STANDARD
        .decode(att["content_base64"].as_str().unwrap())
        .unwrap();
    assert!(String::from_utf8_lossy(&att_bytes).contains("Monthly bank fee"));

    // 11. Isolated $22 R2 quote for next 8 units -> $24 savings, $0.00 change to June profit!
    let quote = engine.call_ok(json!({
        "op": "books.quote.compare",
        "vault_path": restored_dir,
        "proposal_id": "PROP-R2",
        "date": "2026-07-01",
        "baseline_work_order_id": "WO1",
        "proposed_revision": "R2",
        "proposed_part_id": "PUMP-B",
        "planned_units": "8",
        "proposed_unit_price": "22.00",
        "physical_fit_status": "unverified",
        "notes": "Candidate replacement pump quote",
        "sign_off": owner_sign_off()
    }));
    assert_eq!(as_cents(&quote["possible_savings"]), 2_400);
    assert_eq!(as_cents(&quote["change_to_historical_profit"]), 0);
    assert_eq!(as_cents(&quote["historical_closed_net_income"]), 37_700);
    assert_eq!(quote["posted_to_ledger"], Value::Bool(false));
    assert!(!quote["uncertainties"].as_array().unwrap().is_empty());

    // Confirm restored June net income is still untouched at $377.00
    let after_quote = engine.call_ok(json!({
        "op": "books.reports.statements",
        "vault_path": restored_dir,
        "from": "2026-06-01",
        "to": "2026-06-30",
        "basis": "accrual"
    }));
    assert_eq!(as_cents(&after_quote["income_statement"]["net_income"]), 37_700);
}

#[test]
fn books_ffi_alternate_inputs_prove_zero_hardcoding() {
    let engine = TestEngine::new();
    let tmp = TempDir::new().unwrap();
    let vault = tmp.path().join("alt-shop");

    engine.call_ok(json!({
        "op": "books.vault.create",
        "vault_path": vault,
        "company_code": "VALVE2",
        "legal_name": "Alternate Valve Workshop (Fictional)",
        "currency": "USD",
    }));
    engine.call_ok(json!({
        "op": "books.opening.record",
        "vault_path": vault,
        "entry_id": "OPEN-ALT",
        "date": "2026-08-01",
        "lines": [
            { "account": "1100", "amount": "2500.00", "side": "debit" },
            { "account": "3000", "amount": "2500.00", "side": "credit" }
        ],
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.po.create",
        "vault_path": vault,
        "po_id": "PO-ALT",
        "date": "2026-08-02",
        "part_id": "VALVE-X",
        "quantity": "10",
        "unit_price": "40.00",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.po.receive",
        "vault_path": vault,
        "receipt_id": "REC-ALT",
        "po_id": "PO-ALT",
        "date": "2026-08-03",
        "lot_id": "LOT-ALT",
        "quantity": "10",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.bills.record",
        "vault_path": vault,
        "bill_id": "BILL-ALT",
        "date": "2026-08-04",
        "receipt_id": "REC-ALT",
        "amount": "400.00",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.bills.pay",
        "vault_path": vault,
        "payment_id": "PAY-BILL-ALT",
        "bill_id": "BILL-ALT",
        "date": "2026-08-05",
        "amount": "400.00",
        "pay_from_account": "1100",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.builds.record",
        "vault_path": vault,
        "work_order_id": "WO-ALT",
        "date": "2026-08-06",
        "component_part": "VALVE-X",
        "component_lot": "LOT-ALT",
        "finished_part": "VALVE-X-FG",
        "revision": "V1",
        "units": "6",
        "serials": ["V1", "V2", "V3", "V4", "V5", "V6"],
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.shipments.record",
        "vault_path": vault,
        "shipment_id": "SHIP-ALT",
        "work_order_id": "WO-ALT",
        "date": "2026-08-07",
        "units": "6",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.invoices.create",
        "vault_path": vault,
        "invoice_id": "INV-ALT",
        "date": "2026-08-07",
        "shipment_id": "SHIP-ALT",
        "lines": [{
            "part_id": "VALVE-X-FG",
            "description": "Valve V1",
            "quantity": "6",
            "unit_price": "110.00",
            "is_service": false
        }],
        "tax_amount": "33.00",
        "tax_note": "Illustrative 5% tax",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.payments.collect",
        "vault_path": vault,
        "payment_id": "COL-ALT",
        "invoice_id": "INV-ALT",
        "date": "2026-08-09",
        "amount": "693.00",
        "deposit_account": "1150",
        "sign_off": owner_sign_off()
    }));
    engine.call_ok(json!({
        "op": "books.payments.payout",
        "vault_path": vault,
        "payout_id": "DEP-ALT",
        "date": "2026-08-10",
        "gross_collected": "693.00",
        "fee_amount": "20.00",
        "net_deposit": "673.00",
        "sign_off": owner_sign_off()
    }));

    // Expected: cash = 2500 - 400 + 673 = $2,773.00; remaining stock = 4 * $40 = $160.00;
    // sales = $660.00, COGS = 6 * $40 = $240.00, gross profit = $420.00, net income = $420 - $20 = $400.00;
    // tax payable = $33.00.
    let dash = engine.call_ok(json!({
        "op": "books.dashboard",
        "vault_path": vault,
        "as_of": "2026-08-31"
    }));
    assert_eq!(as_cents(&dash["statements"]["checking_balance"]), 277_300);
    assert_eq!(as_cents(&dash["stock"]["total_stock_value"]), 16_000);
    assert_eq!(as_cents(&dash["statements"]["tax_payable_balance"]), 3_300);
    assert_eq!(as_cents(&dash["statements"]["income_statement"]["gross_margin"]), 42_000);
    assert_eq!(as_cents(&dash["statements"]["income_statement"]["net_income"]), 40_000);
}
