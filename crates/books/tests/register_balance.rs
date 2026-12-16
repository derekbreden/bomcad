use bomcad_books::*;
use bomcad_erp_core::{AccountType, CompanyCode};
use bomcad_master::BusinessProfile;
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::json;
use std::sync::Arc;

fn day(date: &str) -> NaiveDate {
    date.parse().unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff::owner_confirmed("shop-owner")
}

fn shop() -> (tempfile::TempDir, BooksWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("shop.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        db,
        CompanyCode::new("WIRE"),
        dir.path().join("attachments"),
        Some(BusinessProfile::LocalService),
    )
    .unwrap();
    (dir, ws)
}

fn post(ws: &BooksWorkspace, id: &str, date: &str, debit: &str, credit: &str, amount: &str) {
    dispatch_json_with_workspace(
        ws,
        "books.journal.post",
        json!({
            "entry_id":id, "date":date, "memo":"Switch", "reference":id, "sign_off": owner(),
            "lines":[{"account":debit,"debit":amount},{"account":credit,"credit":amount}]
        }),
    )
    .unwrap();
}

#[test]
fn cash_plan_counts_a_postdated_payment_once_and_leaves_the_accounts_alone() {
    let (_dir, ws) = shop();
    post(&ws, "CASH", "2026-12-15", "1100", "3100", "850.20");
    dispatch_json_with_workspace(
        &ws,
        "books.bills.record",
        json!({
            "bill_id":"P-28","vendor_id":"PARTS","vendor_name":"Parts Co.",
            "date":"2026-12-14","due_date":"2026-12-20","offset_account":"5010",
            "amount":"551.25","confirmed":true
        }),
    )
    .unwrap();
    dispatch_json_with_workspace(
        &ws,
        "books.bills.pay",
        json!({
            "payment_id":"PAY-28","bill_id":"P-28","vendor_id":"PARTS",
            "date":"2026-12-23","pay_from_account":"1100","amount":"150.30","confirmed":true
        }),
    )
    .unwrap();
    dispatch_json_with_workspace(&ws, "books.invoices.create", json!({
        "invoice_id":"A-2","date":"2026-12-01","due_date":"2026-12-11",
        "customer_id":"A","customer_name":"Alice",
        "lines":[{"description":"Installation","is_service":true,"quantity":"1","unit_price":"250.00"}],
        "confirmed":true
    })).unwrap();
    post(&ws, "FAR", "2027-03-16", "5010", "1100", "10");
    let plan = |account: &str| {
        dispatch_json_with_workspace(
            &ws,
            "books.cash.plan",
            json!({
                "account":account,"as_of":"2026-12-15"
            }),
        )
    };
    assert!(is_read_only_books_op("books.cash.plan"));
    assert!(plan("5010").is_err());
    let before = list_accounts(&ws, day("2027-03-16")).unwrap();
    let report = plan("1100").unwrap();
    assert_eq!(report["through"], "2027-03-15");
    assert_eq!(report["opening"], "850.20");
    let rows = report["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0]["kind"], "invoice");
    assert_eq!(rows[0]["date"], "2026-12-11");
    assert_eq!(rows[1]["kind"], "bill");
    assert_eq!(rows[1]["amount"], "-400.95");
    assert_eq!(rows[2]["kind"], "posted");
    assert_eq!(rows[2]["date"], "2026-12-23");
    assert_eq!(rows[2]["amount"], "-150.30");
    assert_eq!(plan("1100").unwrap(), report);
    assert_eq!(list_accounts(&ws, day("2027-03-16")).unwrap(), before);
}

fn assert_register(ws: &BooksWorkspace, code: &str, through: &str, cents: i64) {
    let through = day(through);
    let chart = list_accounts(ws, through).unwrap();
    let row = chart.iter().find(|a| a.code.as_str() == code).unwrap();
    let register = list_journal_entries(
        ws,
        JournalListRequest {
            account: Some(code.to_string()),
            from: Some(day("2026-01-01")),
            to: Some(through),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(row.balance, Decimal::new(cents, 2), "{code} on {through}");
    assert_eq!(
        Some(row.balance),
        register.closing_balance,
        "{code} on {through}"
    );
}

#[test]
fn the_chart_shows_postings_even_when_the_fiscal_trial_balance_rolls_forward() {
    let (_dir, ws) = shop();
    post(&ws, "CARD", "2026-12-15", "5010", "2050", "9.50");
    let chart: Vec<BooksAccount> = serde_json::from_value(
        dispatch_json_with_workspace(&ws, "books.accounts.list", json!({})).unwrap(),
    )
    .unwrap();
    let balance = |code| {
        chart
            .iter()
            .find(|a| a.code.as_str() == code)
            .unwrap()
            .balance
    };
    assert_eq!(balance("5010"), Decimal::new(950, 2));
    assert_eq!(balance("2050"), Decimal::new(950, 2));
    assert_eq!(balance("3100"), Decimal::ZERO);
    let tb = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), day("2027-01-01"))
        .unwrap();
    assert_eq!(tb.account_debit_minus_credit("5010"), Decimal::ZERO);
    assert_eq!(tb.account_debit_minus_credit("3100"), Decimal::new(950, 2));
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: "CARD".into(),
            date: day("2027-01-02"),
            reason: "Returned switch".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    for code in ["5010", "2050"] {
        assert_register(&ws, code, "2026-12-14", 0);
        assert_register(&ws, code, "2026-12-15", 950);
        assert_register(&ws, code, "2027-01-01", 950);
        assert_register(&ws, code, "2027-01-02", 0);
    }
}

#[test]
fn account_codes_are_exact_and_carry_opening_postings_into_the_register() {
    let (_dir, ws) = shop();
    create_account(
        &ws,
        CreateAccountRequest {
            code: "50101".into(),
            name: "Fixture parts".into(),
            account_type: AccountType::Expense,
            role: AccountRole::Cogs,
            tax_line_hint: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    post(&ws, "PRIOR", "2025-12-15", "5010", "2050", "3.20");
    post(&ws, "CARD", "2026-12-15", "5010", "2050", "9.50");
    post(&ws, "PARTS", "2026-12-15", "50101", "2050", "61.00");
    post(&ws, "SERVICE", "2026-12-15", "1100", "4000", "150.00");
    post(&ws, "FUTURE", "2027-01-01", "1100", "4000", "80.00");
    for (code, cents) in [
        ("5010", 1270),
        ("50101", 6100),
        ("2050", 7370),
        ("1100", 15000),
        ("4000", 15000),
    ] {
        assert_register(&ws, code, "2026-12-15", cents);
    }
    let register = list_journal_entries(
        &ws,
        JournalListRequest {
            account: Some("5010".to_string()),
            from: Some(day("2026-01-01")),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(register.opening_balance, Some(Decimal::new(320, 2)));
    assert_eq!(register.total, 1);
    assert_eq!(register.entries[0].id, "CARD");
}
