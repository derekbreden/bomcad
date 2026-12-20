use crate::{workspace::testing, *};
use bomcad_erp_core::{ErpResult, EventStore};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::TempDir;

fn shop() -> (TempDir, BooksWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let ws = testing::books(dir.path(), testing::company("US01", "Shop")).unwrap();
    (dir, ws)
}

fn reopen(dir: &TempDir) -> BooksWorkspace {
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    BooksWorkspace::open_on_tenant_db(db, "US01".into(), dir.path().join("attachments"), None)
        .unwrap()
}

fn post(ws: &BooksWorkspace, operation: &str, mut body: Value) -> ErpResult<Value> {
    body["confirmed"] = json!(true);
    dispatch_json(ws, operation, body)
}

fn interrupt(ws: &BooksWorkspace, table: &str, condition: &str) {
    ws.store()
        .with_writer_tx(|tx| {
            tx.execute_batch(&format!(
                "CREATE TEMP TRIGGER interrupt BEFORE INSERT ON {table} WHEN {condition}
             BEGIN SELECT RAISE(ABORT,'interrupted'); END;"
            ))?;
            Ok(())
        })
        .unwrap();
}

fn date(day: &str) -> NaiveDate {
    day.parse().unwrap()
}

fn bank(ws: &BooksWorkspace, through: &str) -> Decimal {
    build_finance_engine(ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date(through))
        .unwrap()
        .account_debit_minus_credit("1100")
}

fn close(ws: &BooksWorkspace) -> ErpResult<Value> {
    post(
        ws,
        "books.period.close",
        json!({"year":2026,"month":3,"require_bank_reconciliation":false}),
    )
}

fn statement(ws: &BooksWorkspace, amount: &str) -> String {
    post(
        ws,
        "books.statements.import",
        json!({"account_code":"1100","format":"json_lines",
        "lines":[{"date":"2026-03-31","description":"Bank","external_id":"B1","amount":amount}]}),
    )
    .unwrap();
    list_statement_lines(ws, "1100").unwrap()[0].line_id.clone()
}

#[test]
fn month_close_and_checkpoint_survive_together() {
    let (dir, ws) = shop();
    let before = ws.store().latest_seq().unwrap();
    interrupt(&ws, "checkpoints", "1");
    let err = close(&ws).unwrap_err();
    assert!(err.to_string().contains("interrupted"), "{err}");
    drop(ws);
    let ws = reopen(&dir);
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    assert!(list_closed_periods(&ws).unwrap().is_empty());
    assert!(
        ws.store()
            .latest_checkpoint(ws.company())
            .unwrap()
            .is_none()
    );
    close(&ws).unwrap();
    assert!(
        ws.store()
            .latest_checkpoint(ws.company())
            .unwrap()
            .is_some()
    );
}

#[test]
fn unmatch_and_reversal_cannot_be_separated() {
    let (dir, ws) = shop();
    let line = statement(&ws, "-5");
    post(
        &ws,
        "books.statements.create_and_match",
        json!({"line_id":line,"category_account":"6210"}),
    )
    .unwrap();
    let before = ws.store().latest_seq().unwrap();
    interrupt(
        &ws,
        "events",
        "NEW.event_type='books.statement_line_unmatched'",
    );
    let undo = |ws: &BooksWorkspace| {
        post(
            ws,
            "books.statements.unmatch",
            json!({"line_id":line,"reverse_created_journal":true}),
        )
    };
    let err = undo(&ws).unwrap_err();
    assert!(err.to_string().contains("interrupted"), "{err}");
    drop(ws);
    let ws = reopen(&dir);
    assert_eq!(bank(&ws, "2026-03-31"), Decimal::from(-5));
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    undo(&ws).unwrap();
    assert_eq!(bank(&ws, "2026-03-31"), Decimal::ZERO);
}

fn bill(ws: &BooksWorkspace) {
    post(
        ws,
        "books.bills.record",
        json!({"bill_id":"A","vendor_id":"M","vendor_name":"Mill",
        "date":"2026-03-01","amount":"100","offset_account":"6400"}),
    )
    .unwrap();
}

fn pay(ws: &BooksWorkspace, id: &str, day: &str, amount: &str) -> ErpResult<Value> {
    post(
        ws,
        "books.bills.pay",
        json!({"bill_id":"A","vendor_id":"M","payment_id":id,
        "pay_from_account":"1100","date":day,"amount":amount}),
    )
}

fn undo(ws: &BooksWorkspace, id: &str, day: &str) -> ErpResult<Value> {
    post(
        ws,
        "books.journal.reverse",
        json!({"entry_id":id,"date":day,"reason":"Correction"}),
    )
}

fn document(ws: &BooksWorkspace, kind: &str, id: &str) -> Decimal {
    ws.store()
        .query_documents(ws.company(), Some(kind), None)
        .unwrap()
        .into_iter()
        .find(|row| row.doc_id == id)
        .unwrap()
        .balance_str
        .parse()
        .unwrap()
}

#[test]
fn april_reversal_leaves_march_intact_and_reopens_the_bill() {
    let (dir, ws) = shop();
    bill(&ws);
    pay(&ws, "first", "2026-03-30", "60").unwrap();
    close(&ws).unwrap();
    assert!(undo(&ws, "AP-PAY-first", "2026-03-31").is_err());
    undo(&ws, "AP-PAY-first", "2026-04-02").unwrap();
    assert!(undo(&ws, "AP-PAY-first", "2026-04-03").is_err());
    assert!(pay(&ws, "early", "2026-04-01", "100").is_err());
    drop(ws);
    let ws = reopen(&dir);
    for (day, amount) in [("2026-03-31", 40), ("2026-04-01", 40), ("2026-04-02", 100)] {
        let report = list_vendor_bills(&ws, date(day)).unwrap();
        assert!(report.reconciles_to_gl);
        assert_eq!(report.total_open_bills, Decimal::from(amount));
    }
    assert_eq!(document(&ws, "vendor_bill", "M::A"), Decimal::from(100));
    ws.store().rebuild_projections().unwrap();
    assert_eq!(document(&ws, "vendor_bill", "M::A"), Decimal::from(100));
}

fn invoice(ws: &BooksWorkspace) {
    post(
        ws,
        "books.invoices.create",
        json!({
            "date":"2026-03-01","invoice_id":"I","customer_id":"N","customer_name":"Nell",
            "lines":[{"description":"Labor","quantity":"1","unit_price":"100","is_service":true}]
        }),
    )
    .unwrap();
}

fn collect(ws: &BooksWorkspace, id: &str, day: &str, amount: &str) -> ErpResult<Value> {
    post(
        ws,
        "books.payments.collect",
        json!({"invoice_id":"I","payment_id":id,
        "deposit_account":"1100","date":day,"amount":amount}),
    )
}

fn memo(ws: &BooksWorkspace, id: &str, amount: &str, refund: bool) {
    let mut body = json!({"date":"2026-03-10","credit_id":id,"customer_id":"N","customer_name":"Nell",
        "description":"Return","amount":amount});
    if refund {
        body["refund_from_account"] = json!("1100");
    }
    post(ws, "books.invoices.credit", body).unwrap();
}

fn apply(ws: &BooksWorkspace) {
    post(
        ws,
        "books.invoices.apply_credit",
        json!({"date":"2026-03-11","credit_id":"CM","invoice_id":"I",
        "available":"30","balance_due":"100","amount":"25"}),
    )
    .unwrap();
}

#[test]
fn customer_credit_refund_and_receipt_update_both_documents() {
    let (_dir, ws) = shop();
    invoice(&ws);
    memo(&ws, "CM", "30", false);
    apply(&ws);
    memo(&ws, "R", "10", true);
    collect(&ws, "cash", "2026-03-31", "50").unwrap();
    undo(&ws, "AR-REC-cash", "2026-04-01").unwrap();
    for day in ["2026-03-31", "2026-04-01"] {
        let report = list_customer_invoices(&ws, date(day)).unwrap();
        assert!(report.reconciles_to_gl);
        assert_eq!(
            report.total_open_invoices,
            Decimal::from(if day.ends_with("31") { 20 } else { 70 })
        );
    }
    assert_eq!(document(&ws, "invoice", "CM"), Decimal::from(-5));
    assert_eq!(document(&ws, "invoice", "R"), Decimal::ZERO);
    assert_eq!(document(&ws, "invoice", "I"), Decimal::from(75));
}

fn check_deposit(ws: &BooksWorkspace) {
    post(
        ws,
        "books.payments.collect",
        json!({"invoice_id":"I","payment_id":"check",
        "deposit_account":"1120","date":"2026-04-04","amount":"75"}),
    )
    .unwrap();
    post(
        ws,
        "books.statements.import",
        json!({"account_code":"1100","format":"json_lines",
        "lines":[{"date":"2026-04-05","description":"Deposit","external_id":"D1","amount":"75"}]}),
    )
    .unwrap();
    let line = list_statement_lines(ws, "1100").unwrap()[0].line_id.clone();
    let deposit = || {
        post(
            ws,
            "books.statements.undeposited_batch",
            json!({
                "line_id": line,"undeposited_funds_account":"1120","receipt_journal_ids":["AR-REC-check"]
            }),
        )
    };
    deposit().unwrap();
    let saved = ws.store().latest_seq().unwrap();
    deposit().unwrap();
    assert_eq!(ws.store().latest_seq().unwrap(), saved);
}

#[test]
#[ignore = "runs Lean on demand"]
fn accounting_agrees_with_lean() {
    let mut payload: Value = serde_json::from_str(&crate::model::run("Accounting")).unwrap();
    let expected: Vec<Value> = serde_json::from_value(payload["reports"].take()).unwrap();
    assert_eq!(expected.len(), 37);
    let (dir, ws) = shop();
    bill(&ws);
    invoice(&ws);
    advance(&ws, "N");
    earn(&ws, "use", "2026-03-05", Some("I")).unwrap();
    undo(&ws, "AR-REC-DEPAPL-use", "2026-03-08").unwrap();
    earn(&ws, "again", "2026-03-09", None).unwrap();
    memo(&ws, "CM", "30", false);
    apply(&ws);
    memo(&ws, "R", "10", true);
    pay(&ws, "first", "2026-03-30", "60").unwrap();
    collect(&ws, "cash", "2026-03-31", "50").unwrap();
    close(&ws).unwrap();
    let before = ws.store().latest_seq().unwrap();
    assert!(pay(&ws, "late", "2026-03-31", "40").is_err());
    assert!(collect(&ws, "late", "2026-03-31", "25").is_err());
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    undo(&ws, "AR-REC-cash", "2026-04-01").unwrap();
    undo(&ws, "AP-PAY-first", "2026-04-02").unwrap();
    pay(&ws, "second", "2026-04-03", "100").unwrap();
    check_deposit(&ws);
    drop(ws);
    let ws = reopen(&dir);
    ws.store().rebuild_projections().unwrap();
    for (i, row) in expected.iter().enumerate() {
        let day = date("2026-02-28") + chrono::Duration::days(i as i64);
        let amount = |key: &str| Decimal::new(row[key].as_i64().unwrap(), 2);
        let bills = list_vendor_bills(&ws, day).unwrap();
        let invoices = list_customer_invoices(&ws, day).unwrap();
        let statements =
            financial_statements(&ws, date("2026-01-01"), day, AccountingBasis::Accrual).unwrap();
        assert!(bills.reconciles_to_gl && invoices.reconciles_to_gl, "{day}");
        assert_eq!(statements.ledger_imbalance, Decimal::ZERO);
        assert_eq!(
            statements.trial_balance.account_debit_minus_credit("1100"),
            amount("bank"),
            "{day}"
        );
        assert_eq!(
            statements.trial_balance.account_debit_minus_credit("1120"),
            amount("pending"),
            "{day}"
        );
        assert_eq!(
            -statements.trial_balance.account_debit_minus_credit("2400"),
            amount("deferred"),
            "{day}"
        );
        assert_eq!(
            statements.income_statement.net_income,
            amount("income"),
            "{day}"
        );
        assert_eq!(bills.total_open_bills, amount("bill"), "{day}");
        assert_eq!(
            invoices.total_open_invoices,
            amount("invoice") - amount("credit"),
            "{day}"
        );
        for (id, key, sign) in [("I", "invoice", 1), ("CM", "credit", -1)] {
            let open = invoices
                .invoices
                .iter()
                .find(|b| b.invoice_id == id)
                .map_or(Decimal::ZERO, |b| b.open_amount);
            assert_eq!(open, amount(key) * Decimal::from(sign), "{day} {id}");
        }
    }
}

#[test]
fn a_refunded_credit_cannot_be_voided_without_its_refund() {
    let (_dir, ws) = shop();
    memo(&ws, "R", "10", true);
    assert!(undo(&ws, "AR-INV-R", "2026-03-11").is_err());
    undo(&ws, "AR-REFUND-REF-R", "2026-03-12").unwrap();
    assert!(undo(&ws, "AR-INV-R", "2026-03-11").is_err());
    assert_eq!(document(&ws, "invoice", "R"), Decimal::from(-10));
    undo(&ws, "AR-INV-R", "2026-03-12").unwrap();
    assert_eq!(document(&ws, "invoice", "R"), Decimal::ZERO);
}

#[test]
fn an_unmatched_deposit_still_owns_its_receipts_until_reversed() {
    let (_dir, ws) = shop();
    invoice(&ws);
    check_deposit(&ws);
    let line = list_statement_lines(&ws, "1100").unwrap()[0]
        .line_id
        .clone();
    let result = post(&ws, "books.statements.unmatch", json!({"line_id":line})).unwrap();
    assert!(list_undeposited_receipts(&ws, None).unwrap().is_empty());
    assert!(undo(&ws, "AR-REC-check", "2026-04-06").is_err());
    undo(
        &ws,
        result["unmatched_journal_id"].as_str().unwrap(),
        "2026-04-06",
    )
    .unwrap();
    assert_eq!(list_undeposited_receipts(&ws, None).unwrap().len(), 1);
    assert!(undo(&ws, "AR-REC-check", "2026-04-05").is_err());
    undo(&ws, "AR-REC-check", "2026-04-06").unwrap();
}

#[test]
fn deposits_cannot_predate_receipts_or_use_them_twice() {
    let (dir, ws) = shop();
    invoice(&ws);
    post(
        &ws,
        "books.payments.collect",
        json!({"invoice_id":"I","payment_id":"cash",
        "deposit_account":"1120","date":"2026-04-01","amount":"75"}),
    )
    .unwrap();
    let early = statement(&ws, "75");
    let deposit = |ws: &BooksWorkspace, line: &str| {
        post(
            ws,
            "books.statements.undeposited_batch",
            json!(
        {"line_id":line,"receipt_journal_ids":["AR-REC-cash"]}),
        )
    };
    assert!(deposit(&ws, &early).is_err());
    let import = post(
        &ws,
        "books.statements.import",
        json!({"account_code":"1100","format":"json_lines","lines":[
        {"date":"2026-04-02","description":"Bank","external_id":"D2","amount":"75"},
        {"date":"2026-04-02","description":"Bank","external_id":"D3","amount":"75"}]}),
    )
    .unwrap();
    let ids = import["line_ids"].as_array().unwrap();
    let second = reopen(&dir);
    let barrier = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            barrier.wait();
            deposit(&ws, ids[0].as_str().unwrap())
        });
        let b = scope.spawn(|| {
            barrier.wait();
            deposit(&second, ids[1].as_str().unwrap())
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    assert_eq!(bank(&ws, "2026-04-02"), Decimal::from(75));
}

#[test]
fn closing_the_month_invalidates_a_pending_reversal() {
    let (dir, ws) = shop();
    bill(&ws);
    let march = date("2026-03-31");
    let entry = &list_vendor_bills(&ws, march).unwrap().bills[0].journal_entry_id;
    let engine = build_finance_engine(&ws).unwrap();
    let (_, reversal) = engine
        .prepare_journal_reversal(
            ws.store(),
            &bomcad_erp_core::Actor::system_admin("bookkeeper"),
            ws.company(),
            entry,
            march,
            Some("Correction"),
        )
        .unwrap();
    close(&reopen(&dir)).unwrap();
    assert!(ws.store().append(&[reversal]).is_err());
    undo(&ws, entry, "2026-04-02").unwrap();
    let march_report = list_vendor_bills(&ws, march).unwrap();
    assert_eq!(march_report.total_open_bills, Decimal::from(100));
    let april_report = list_vendor_bills(&ws, date("2026-04-02")).unwrap();
    assert_eq!(april_report.bills[0].status, "voided");
    assert_eq!(april_report.total_open_bills, Decimal::ZERO);
}

fn advance(ws: &BooksWorkspace, customer: &str) {
    post(
        ws,
        "books.deposits.record",
        json!({"deposit_id":"D","date":"2026-03-04",
        "customer_id":customer,"customer_name":"Nell","amount":"60","deposit_account":"1100"}),
    )
    .unwrap();
}

fn earn(ws: &BooksWorkspace, id: &str, day: &str, invoice: Option<&str>) -> ErpResult<Value> {
    post(
        ws,
        "books.deposits.recognize",
        json!({"deposit_id":"D","recognition_id":id,
        "amount":"60","date":day,"apply_to_invoice_id":invoice}),
    )
}

#[test]
fn applying_an_advance_cannot_lose_its_deposit_record() {
    let (dir, ws) = shop();
    invoice(&ws);
    advance(&ws, "N");
    let before = ws.store().latest_seq().unwrap();
    interrupt(
        &ws,
        "events",
        "NEW.event_type='books.customer_deposit_recognized'",
    );
    let err = earn(&ws, "partial", "2026-03-05", Some("I")).unwrap_err();
    assert!(err.to_string().contains("interrupted"), "{err}");
    drop(ws);
    let ws = reopen(&dir);
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    assert_eq!(
        list_customer_deposits(&ws).unwrap()[0].remaining_amount,
        Decimal::from(60)
    );
    assert_eq!(
        list_customer_invoices(&ws, date("2026-03-05"))
            .unwrap()
            .total_open_invoices,
        Decimal::from(100)
    );
}

#[test]
fn an_advance_belongs_to_its_customer_from_the_day_it_arrives() {
    let (_dir, ws) = shop();
    invoice(&ws);
    advance(&ws, "Other");
    assert!(earn(&ws, "different", "2026-03-05", Some("I")).is_err());
    assert!(earn(&ws, "early", "2026-03-03", None).is_err());
    assert_eq!(
        list_customer_deposits(&ws).unwrap()[0].remaining_amount,
        Decimal::from(60)
    );
}

#[test]
fn an_advance_cannot_pay_an_invoice_and_be_earned_again() {
    let (dir, ws) = shop();
    invoice(&ws);
    advance(&ws, "N");
    let other = reopen(&dir);
    let barrier = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            barrier.wait();
            earn(&ws, "apply", "2026-03-05", Some("I"))
        });
        let b = scope.spawn(|| {
            barrier.wait();
            earn(&other, "revenue", "2026-03-05", None)
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let ws = reopen(&dir);
    let deposit = list_customer_deposits(&ws).unwrap().remove(0);
    assert_eq!(deposit.recognitions.len(), 1);
    assert_eq!(deposit.recognized_amount, Decimal::from(60));
    assert_eq!(deposit.remaining_amount, Decimal::ZERO);
    let tb = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date("2026-03-06"))
        .unwrap();
    assert_eq!(tb.account_debit_minus_credit("2400"), Decimal::ZERO);
    assert_eq!(
        tb.account_debit_minus_credit("1200"),
        Decimal::from(if a.is_ok() { 40 } else { 100 })
    );
}

#[test]
fn an_advance_is_available_again_only_after_the_application_is_reversed() {
    let (dir, ws) = shop();
    invoice(&ws);
    advance(&ws, "N");
    earn(&ws, "use", "2026-03-05", Some("I")).unwrap();
    earn(&ws, "use", "2026-03-05", Some("I")).unwrap();
    assert!(earn(&ws, "use", "2026-03-05", None).is_err());
    assert!(undo(&ws, "DEP-D", "2026-03-06").is_err());
    undo(&ws, "AR-REC-DEPAPL-use", "2026-03-08").unwrap();
    let ws = reopen(&dir);
    assert!(earn(&ws, "early", "2026-03-07", None).is_err());
    assert_eq!(
        list_customer_deposits(&ws).unwrap()[0].remaining_amount,
        Decimal::from(60)
    );
    assert_eq!(document(&ws, "invoice", "I"), Decimal::from(100));
    earn(&ws, "again", "2026-03-08", None).unwrap();
    assert_eq!(
        list_customer_deposits(&ws).unwrap()[0].remaining_amount,
        Decimal::ZERO
    );
}

#[test]
fn payment_and_tip_share_one_outcome() {
    let (dir, ws) = shop();
    invoice(&ws);
    let pay_tip = |ws: &BooksWorkspace, tip| {
        post(
            ws,
            "books.payments.collect",
            json!({"invoice_id":"I","payment_id":"card","date":"2026-03-08",
            "deposit_account":"1100","amount":"100","tip_amount":tip}),
        )
    };
    let before = ws.store().latest_seq().unwrap();
    interrupt(&ws, "events", "NEW.aggregate_id='AR-TIP-card'");
    let err = pay_tip(&ws, "15").unwrap_err();
    assert!(err.to_string().contains("interrupted"), "{err}");
    drop(ws);
    let ws = reopen(&dir);
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    pay_tip(&ws, "15").unwrap();
    pay_tip(&ws, "15").unwrap();
    assert!(pay_tip(&ws, "16").is_err());
    assert_eq!(bank(&ws, "2026-03-09"), Decimal::from(115));
}

#[test]
fn applying_an_advance_at_invoice_creation_spends_the_recorded_money_once() {
    let (dir, ws) = shop();
    advance(&ws, "N");
    let invoice = |ws: &BooksWorkspace, id| {
        post(
            ws,
            "books.invoices.create",
            json!({"date":"2026-03-05","invoice_id":id,"customer_id":"N","customer_name":"Nell",
            "deposit_credit_applied":"60","deferred_revenue_account":"2400",
            "lines":[{"description":"Repair","quantity":"1","unit_price":"200","is_service":true}]}),
        )
    };
    invoice(&ws, "Repair").unwrap();
    let ws = reopen(&dir);
    let open = list_customer_invoices(&ws, date("2026-03-05")).unwrap();
    assert_eq!(open.total_open_invoices, Decimal::from(140));
    assert_eq!(
        list_customer_deposits(&ws).unwrap()[0].remaining_amount,
        Decimal::ZERO
    );
    assert!(invoice(&ws, "Build").is_err());
    assert!(earn(&ws, "again", "2026-03-06", None).is_err());
}

fn repair(id: &str, deposit: &str, amount: &str) -> Value {
    json!({"date":"2026-03-05","invoice_id":id,"customer_id":"N","customer_name":"Nell",
        "deposit_id":deposit, "deposit_credit_applied":amount,
        "lines":[{"description":"Repair","quantity":"1","unit_price":"200","is_service":true}]})
}

#[test]
fn an_invoice_cannot_spend_an_advance_that_changed_before_posting() {
    let (dir, ws) = shop();
    advance(&ws, "N");
    let bookkeeper = bomcad_erp_core::Actor::system_admin("desk");
    let pending = prepare_customer_invoice(
        &ws,
        &bookkeeper,
        serde_json::from_value(repair("Repair", "D", "60")).unwrap(),
        None,
    )
    .unwrap();
    earn(&reopen(&dir), "use", "2026-03-07", None).unwrap();
    let before = ws.store().latest_seq().unwrap();
    assert!(
        ws.store()
            .append_expected_all(&pending.claims(), &pending.events)
            .is_err()
    );
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    assert!(
        list_customer_invoices(&ws, NaiveDate::MAX)
            .unwrap()
            .invoices
            .is_empty()
    );
}

#[test]
fn an_invoice_uses_the_selected_deposit_and_releases_exactly_that_share() {
    let (dir, ws) = shop();
    advance(&ws, "N");
    post(
        &ws,
        "books.deposits.record",
        json!({"deposit_id":"B","date":"2026-03-03",
        "customer_id":"N","amount":"100","reference_order_id":"Build"}),
    )
    .unwrap();
    let bookkeeper = bomcad_erp_core::Actor::system_admin("desk");
    let wrong = serde_json::from_value(repair("Repair", "B", "40")).unwrap();
    assert!(prepare_customer_invoice(&ws, &bookkeeper, wrong, Some("Repair")).is_err());
    let issue = |deposit| {
        post(
            &ws,
            "books.invoices.create",
            repair("Repair", deposit, "40"),
        )
    };
    issue("D").unwrap();
    let before = ws.store().latest_seq().unwrap();
    issue("D").unwrap();
    assert!(issue("B").is_err());
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    let check = |ws: &BooksWorkspace, left| {
        let deposits = list_customer_deposits(ws).unwrap();
        let amount = |id| {
            deposits
                .iter()
                .find(|d| d.deposit_id == id)
                .unwrap()
                .remaining_amount
        };
        assert_eq!(amount("D"), Decimal::from(left));
        assert_eq!(amount("B"), Decimal::from(100));
        let tb = build_finance_engine(ws)
            .unwrap()
            .trial_balance(ws.store(), ws.company(), NaiveDate::MAX)
            .unwrap();
        assert_eq!(
            -tb.account_debit_minus_credit("2400"),
            amount("D") + amount("B")
        );
        assert_eq!(
            tb.account_debit_minus_credit("1200"),
            Decimal::from(140 + left)
        );
    };
    check(&ws, 20);
    undo(&ws, "AR-REC-INVDEP-Repair", "2026-03-06").unwrap();
    drop(ws);
    let ws = reopen(&dir);
    ws.store().rebuild_projections().unwrap();
    check(&ws, 60);
    assert_eq!(document(&ws, "invoice", "Repair"), Decimal::from(200));
    for (day, used) in [("2026-03-05", 40), ("2026-03-06", 0)] {
        let report = list_customer_invoices(&ws, date(day)).unwrap();
        assert_eq!(
            report.invoices[0].deposit_credit_applied,
            Decimal::from(used)
        );
    }
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct LeanBatchStep {
    line: usize,
    statement: i64,
    part_ids: Vec<usize>,
    accepted: bool,
    total_statements: i64,
    total_matched_parts: i64,
}

#[test]
#[ignore = "runs Lean on demand"]
fn batch_matching_agrees_with_lean() {
    let mut payload: Value = serde_json::from_str(&crate::model::run("Accounting")).unwrap();
    let steps: Vec<LeanBatchStep> = serde_json::from_value(payload["batches"].take()).unwrap();
    assert_eq!(steps.len(), 5);

    let (dir, ws) = shop();
    post(
        &ws,
        "books.invoices.create",
        json!({"invoice_id":"BATCH-INV","customer_id":"C","customer_name":"Client","date":"2026-04-01",
               "lines":[{"description":"Work","quantity":"1","unit_price":"150","revenue_account":"4000"}]}),
    )
    .unwrap();
    let receipt_amounts = ["30", "45", "25", "50"];
    for (idx, amt) in receipt_amounts.iter().enumerate() {
        post(
            &ws,
            "books.payments.collect",
            json!({"invoice_id":"BATCH-INV","payment_id":format!("r{idx}"),
                   "deposit_account":"1120","date":"2026-04-02","amount":amt}),
        )
        .unwrap();
    }
    post(
        &ws,
        "books.statements.import",
        json!({"account_code":"1100","format":"json_lines","lines":[
            {"date":"2026-04-03","description":"Line 0","external_id":"L0","amount":"70"},
            {"date":"2026-04-03","description":"Line 1","external_id":"L1","amount":"75"},
            {"date":"2026-04-03","description":"Line 2","external_id":"L2","amount":"55"},
            {"date":"2026-04-03","description":"Line 3","external_id":"L3","amount":"75"}
        ]}),
    )
    .unwrap();
    let lines = list_statement_lines(&ws, "1100").unwrap();
    let line_id_for = |idx: usize| -> String {
        let ext = format!("L{idx}");
        lines
            .iter()
            .find(|l| l.external_id.as_deref() == Some(ext.as_str()))
            .unwrap()
            .line_id
            .clone()
    };

    for (step_idx, step) in steps.iter().enumerate() {
        let before = ws.store().latest_seq().unwrap();
        let receipt_ids: Vec<String> = step.part_ids.iter().map(|i| format!("AR-REC-r{i}")).collect();
        let res = post(
            &ws,
            "books.statements.undeposited_batch",
            json!({
                "line_id": line_id_for(step.line),
                "undeposited_funds_account": "1120",
                "receipt_journal_ids": receipt_ids,
            }),
        );
        let after = ws.store().latest_seq().unwrap();
        if step.accepted {
            let val = res.unwrap_or_else(|e| panic!("step {step_idx} failed: {e}"));
            assert_eq!(val["duplicate_posting_prevented"], json!(false));
            assert!(after > before, "step {step_idx} expected commit");
        } else {
            // An already-matched line may return an idempotent no-op without writing events,
            // or reject with an error; either way no new event may be committed.
            if let Ok(val) = res {
                assert_eq!(
                    val["duplicate_posting_prevented"],
                    json!(true),
                    "step {step_idx} accepted unexpected batch (statement {})",
                    step.statement
                );
            }
            assert_eq!(after, before, "step {step_idx} wrote events on rejection");
        }

        let expected_bank = Decimal::new(step.total_statements, 2);
        let expected_matched = Decimal::new(step.total_matched_parts, 2);
        assert_eq!(expected_bank, expected_matched);
        let tb = build_finance_engine(&ws)
            .unwrap()
            .trial_balance(ws.store(), ws.company(), date("2026-04-30"))
            .unwrap();
        assert_eq!(
            tb.account_debit_minus_credit("1100"),
            expected_bank,
            "step {step_idx} bank balance"
        );
        assert_eq!(
            tb.account_debit_minus_credit("1120"),
            Decimal::from(150) - expected_matched,
            "step {step_idx} undeposited funds"
        );
    }

    drop(ws);
    let ws = reopen(&dir);
    ws.store().rebuild_projections().unwrap();
    let tb = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date("2026-04-30"))
        .unwrap();
    assert_eq!(tb.account_debit_minus_credit("1100"), Decimal::from(150));
    assert_eq!(tb.account_debit_minus_credit("1120"), Decimal::ZERO);
}
