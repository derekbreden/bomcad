use bomcad_books::{BooksWorkspace, dispatch_json_with_workspace, list_customer_invoices};
use bomcad_erp_core::{CompanyCode, EventStore};
use bomcad_master::BusinessProfile;
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::sync::{Arc, Barrier};

const APPLY: &str = "books.invoices.apply_credit";
const DAY: &str = "2026-12-15";

fn shop() -> (tempfile::TempDir, BooksWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("shop.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        db,
        CompanyCode::new("US01"),
        dir.path().join("attachments"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    dispatch_json_with_workspace(
        &ws,
        "books.invoices.credit",
        json!({
            "date":DAY, "credit_id":"CM-LIGHT", "customer_id":"NELL", "customer_name":"Nell West",
            "amount":"24.00", "description":"Rear light", "confirmed":true
        }),
    )
    .unwrap();
    for (id, customer, amount) in [
        ("TUBE", "NELL", "10.00"),
        ("BELL", "NELL", "24.00"),
        ("BIKE", "NELL", "60.00"),
        ("OTHER", "NWEST", "10.00"),
    ] {
        dispatch_json_with_workspace(&ws, "books.invoices.create", json!({
            "date":DAY, "invoice_id":id, "customer_id":customer, "customer_name":"Nell West", "confirmed":true,
            "lines":[{"description":id, "quantity":"1", "unit_price":amount, "is_service":true}]
        })).unwrap();
    }
    (dir, ws)
}

fn spend(invoice: &str, due: &str, available: &str, amount: &str) -> Value {
    json!({"date": DAY, "credit_id":"CM-LIGHT", "invoice_id":invoice, "available":available,
           "balance_due":due, "amount":amount, "confirmed":true})
}

#[test]
fn store_credit_settles_the_bill_without_new_income_or_payment() {
    let (_dir, ws) = shop();
    let day: NaiveDate = DAY.parse().unwrap();
    let before = list_customer_invoices(&ws, day).unwrap();
    let first = spend("TUBE", "10", "24", "10");
    let result = dispatch_json_with_workspace(&ws, APPLY, first.clone()).unwrap();
    assert_eq!(
        result["credit_remaining"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::from(14)
    );
    let after = list_customer_invoices(&ws, day).unwrap();
    assert_eq!(before.gl_ar_balance, after.gl_ar_balance);
    assert!(after.reconciles_to_gl);
    assert_eq!(before.invoices.len(), after.invoices.len());
    let memo = after
        .invoices
        .iter()
        .find(|i| i.invoice_id == "CM-LIGHT")
        .unwrap();
    assert_eq!(memo.open_amount, Decimal::from(-14));
    assert_eq!(memo.activity[0].reference, "TUBE");
    let bill = after
        .invoices
        .iter()
        .find(|i| i.invoice_id == "TUBE")
        .unwrap();
    assert_eq!(bill.status, "credited");
    assert_eq!(bill.activity[0].reference, "CM-LIGHT");
    assert_eq!(bill.amount_paid, Decimal::ZERO);
    assert_eq!(bill.amount_credited, Decimal::from(10));
    assert!(dispatch_json_with_workspace(&ws, APPLY, first).is_err());
    dispatch_json_with_workspace(&ws, APPLY, spend("BELL", "24", "14", "14")).unwrap();
    let applied = list_customer_invoices(&ws, day).unwrap();
    let memo = applied
        .invoices
        .iter()
        .find(|i| i.invoice_id == "CM-LIGHT")
        .unwrap();
    assert_eq!(memo.open_amount, Decimal::ZERO);
    assert_eq!(memo.status, "applied");
    assert_eq!(memo.activity.len(), 2);
    assert_eq!(
        applied
            .invoices
            .iter()
            .find(|i| i.invoice_id == "BELL")
            .unwrap()
            .open_amount,
        Decimal::from(10)
    );
}

#[test]
fn no_spending_a_different_customers_credit_or_a_changed_balance() {
    let (_dir, ws) = shop();
    let start = ws.store().latest_seq().unwrap();
    let mut unconfirmed = spend("TUBE", "10", "24", "1");
    unconfirmed["confirmed"] = json!(false);
    let mut early = spend("TUBE", "10", "24", "1");
    early["date"] = json!("2026-12-14");
    for request in [
        early,
        unconfirmed,
        spend("OTHER", "10", "24", "1"),
        spend("TUBE", "10", "24", "11"),
        spend("BIKE", "60", "24", "25"),
        spend("BIKE", "60", "24", "0"),
        spend("TUBE", "10", "24", "0.001"),
        spend("TUBE", "9", "24", "5"),
        spend("TUBE", "10", "20", "5"),
    ] {
        assert!(
            dispatch_json_with_workspace(&ws, APPLY, request.clone()).is_err(),
            "{request}"
        );
    }
    assert_eq!(ws.store().latest_seq().unwrap(), start);
}

#[test]
fn simultaneous_tills_cannot_spend_the_same_memo_on_different_invoices() {
    let (_dir, ws) = shop();
    let start = Barrier::new(2);
    let successes = std::thread::scope(|scope| {
        [("BELL", "24"), ("BIKE", "60")]
            .map(|(invoice, due)| {
                let start = &start;
                let ws = &ws;
                scope.spawn(move || {
                    start.wait();
                    dispatch_json_with_workspace(ws, APPLY, spend(invoice, due, "24", "24")).is_ok()
                })
            })
            .map(|h| h.join().unwrap())
    });
    assert_ne!(successes[0], successes[1]);
    let report = list_customer_invoices(&ws, DAY.parse().unwrap()).unwrap();
    let memo = report
        .invoices
        .iter()
        .find(|i| i.invoice_id == "CM-LIGHT")
        .unwrap();
    assert_eq!(memo.open_amount, Decimal::ZERO);
    assert_eq!(memo.activity.len(), 1);
    assert!(report.reconciles_to_gl);
}
