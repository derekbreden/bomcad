use bomcad_books::*;
use bomcad_erp_core::{CompanyCode, EventStore};
use bomcad_master::{BusinessProfile, LoanRecord as MasterLoan, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{from_value, json};
use std::io::{Cursor, Read};
use std::sync::Arc;
use zip::ZipArchive;

const LENDER: &str = "Nelson Creek Community Bank";

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff::owner_confirmed("farm-owner")
}

fn farm() -> (tempfile::TempDir, BooksWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("company.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        db,
        CompanyCode::new("FARM"),
        dir.path().join("attachments"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    record_opening_balances(
        &ws,
        from_value(json!({
            "entry_id":"OPEN", "date":"2026-01-01", "sign_off":owner(),
            "lines":[{"account":"1100","amount":"8000"},{"account":"2520","amount":"8000"}]
        }))
        .unwrap(),
    )
    .unwrap();
    (dir, ws)
}

fn register(ws: &BooksWorkspace, id: &str) {
    register_loan(
        ws,
        from_value(json!({
            "loan_id":id,"loan_kind":"term_loan","lender_name":LENDER,"liability_account":"2520",
            "original_principal":"8000","apr_percent":"4","payment_frequency":"annual",
            "origination_date":"2025-12-04","maturity_date":"2033-12-04","sign_off":owner()
        }))
        .unwrap(),
    )
    .unwrap();
}

fn check(ws: &BooksWorkspace, no: &str, date: &str, payee: &str, principal: i64) -> CheckRecord {
    let req: WriteCheckRequest = from_value(json!({
        "check_number":no,"date":date,"payee_name":payee,"memo":"Combine payment",
        "lines":[{"account_code":"2520","amount":principal},{"account_code":"6215","amount":"320"}],
        "sign_off":owner()
    }))
    .unwrap();
    write_check(ws, req).unwrap()
}

fn request(id: &str, checks: &[&CheckRecord]) -> LinkLoanPaymentsRequest {
    LinkLoanPaymentsRequest {
        loan_id: id.into(),
        journal_entry_ids: checks.iter().map(|c| c.journal_entry_id.clone()).collect(),
        sign_off: owner(),
    }
}

fn package(ws: &BooksWorkspace, through: &str) -> Vec<String> {
    let zip =
        build_accountant_zip_bytes_extended(ws, day("2026-01-01"), day(through), "ag_farm", true)
            .unwrap();
    let mut archive = ZipArchive::new(Cursor::new(zip.zip_bytes)).unwrap();
    [
        "03_balance_sheet.csv",
        "05_general_ledger_detail.csv",
        "06_schedule_f_form_1040.csv",
        "14_loan_loc_interest_schedule.csv",
    ]
    .iter()
    .map(|name| {
        let mut text = String::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text
    })
    .collect()
}

fn master_balance(ws: &BooksWorkspace, id: &str) -> Decimal {
    ws.tenant_db()
        .unwrap()
        .with_reader(|conn| {
            Ok(MasterStore::get::<MasterLoan>(conn, id)?
                .unwrap()
                .data
                .current_balance)
        })
        .unwrap()
}

#[test]
fn a_cleared_split_check_updates_the_note_and_its_schedule_without_changing_the_books() {
    let (_dir, ws) = farm();
    let paid = check(&ws, "341", "2026-12-04", LENDER, 1000);
    let closing = paper_reconcile_complete(
        &ws,
        from_value(json!({
            "account_code":"1100", "statement_date":"2026-12-11", "ending_balance":"6680",
            "opening_balance":"8000","cleared_entry_ids":[paid.journal_entry_id],"sign_off":owner()
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(closing.is_completed);
    register(&ws, "COMBINE");
    let before = package(&ws, "2026-12-31");
    assert!(before[3].contains(",8000.00,review_payment,2026-12-04 Check 341 (principal 1000.00 + interest 320.00)"));
    assert!(!package(&ws, "2026-12-03")[3].contains("Check 341"));
    let checks = list_checks(&ws).unwrap();
    assert_eq!(checks[0].status, CheckStatus::Cleared);
    let summary = loan_summaries(&ws).unwrap().remove(0);
    assert_eq!(summary.loan.current_principal_balance, Decimal::from(8000));
    assert_eq!(summary.scheduled_payment, Decimal::new(118822, 2));
    assert_eq!(
        summary.scheduled_payment,
        amortization_schedule(&summary.loan).unwrap()[0].scheduled_payment
    );
    assert_eq!(summary.available_payments.len(), 1);
    let candidate = &summary.available_payments[0];
    let source = candidate.checkbook.as_ref().unwrap();
    assert_eq!(source.reference, "Check 341");
    assert_eq!(source.cleared_on, Some(day("2026-12-11")));
    assert_eq!(candidate.principal_amount, Decimal::from(1000));
    assert_eq!(candidate.interest_amount, Decimal::from(320));
    let mut unsigned = request("COMBINE", &[&paid]);
    unsigned.sign_off = ActionSignOff::default();
    assert!(link_loan_payments(&ws, unsigned).is_err());
    let linked = link_loan_payments(&ws, request("COMBINE", &[&paid])).unwrap();
    assert_eq!(linked[0].journal_entry_id, paid.journal_entry_id);
    let version = ws.store().latest_seq().unwrap();
    assert_eq!(
        link_loan_payments(&ws, request("COMBINE", &[&paid])).unwrap(),
        linked
    );
    assert_eq!(ws.store().latest_seq().unwrap(), version);
    assert_eq!(list_checks(&ws).unwrap(), checks);
    assert!(
        loan_summaries(&ws).unwrap()[0]
            .available_payments
            .is_empty()
    );
    assert_eq!(list_loan_payments(&ws, None, Some(2026)).unwrap(), linked);
    assert_eq!(master_balance(&ws, "COMBINE"), Decimal::from(7000));
    let after = package(&ws, "2026-12-31");
    assert!(!after[3].contains("Check 341"));
    assert_eq!(before[0..3], after[0..3]);
    assert!(after[0].contains(",7000.00,"));
    assert!(after[2].contains(",320.00,320.00,6215"));
    assert!(
        after[3].contains(",1000.00,320.00,7000.00,active"),
        "{}",
        after[3]
    );
    assert!(package(&ws, "2026-12-03")[3].contains(",0.00,0.00,8000.00,active"));
}

#[test]
fn payments_belong_to_only_one_note_and_follow_posting_dates_and_reversals() {
    let (_dir, ws) = farm();
    register(&ws, "A");
    register(&ws, "B");
    let jan = check(&ws, "101", "2026-01-04", LENDER, 700);
    let feb = check(&ws, "102", "2026-02-04", LENDER, 600);
    let mar = check(&ws, "103", "2026-03-04", LENDER, 500);
    let other = check(&ws, "104", "2026-04-04", "Another bank", 500);
    let early = check(&ws, "105", "2025-11-04", LENDER, 500);
    let huge = check(&ws, "106", "2026-05-04", LENDER, 7700);
    for selection in [
        vec![&jan, &other],
        vec![&jan, &jan],
        vec![&early],
        vec![&jan, &huge],
    ] {
        assert!(link_loan_payments(&ws, request("A", &selection)).is_err());
        assert!(list_loan_payments(&ws, None, None).unwrap().is_empty());
    }
    link_loan_payments(&ws, request("A", &[&mar])).unwrap();
    link_loan_payments(&ws, request("A", &[&feb, &jan])).unwrap();
    assert!(link_loan_payments(&ws, request("B", &[&feb])).is_err());
    let payments = list_loan_payments(&ws, Some("A"), None).unwrap();
    assert_eq!(
        payments
            .iter()
            .map(|p| p.remaining_principal_balance)
            .collect::<Vec<_>>(),
        [7300, 6700, 6200].map(Decimal::from)
    );
    assert_eq!(
        list_loans(&ws).unwrap()[1].current_principal_balance,
        Decimal::from(8000)
    );
    void_check(
        &ws,
        VoidCheckRequest {
            check_id: feb.check_id.clone(),
            void_date: day("2026-06-01"),
            reason: "Returned check".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let remaining = list_loan_payments(&ws, None, None).unwrap();
    assert_eq!(remaining.len(), 2);
    assert_eq!(
        remaining[1].remaining_principal_balance,
        Decimal::from(6800)
    );
    assert!(link_loan_payments(&ws, request("B", &[&feb])).is_err());
    assert_eq!(master_balance(&ws, "A"), Decimal::from(6800));
}
