//! Randomized SQLite state-machine differential tests for Books payables and customer deposits.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, BooksWorkspace, CustomerDepositRecognitionRecord, PayBillRequest,
    RecognizeCustomerDepositRequest, RecordBillRequest, RecordCustomerDepositRequest,
    RecordVendorCreditRequest, build_finance_engine, default_books_accounts,
    list_customer_deposits, list_vendor_bills, pay_vendor_bill, recognize_customer_deposit,
    record_customer_deposit, record_vendor_bill, record_vendor_credit, scoped_internal_bill_id,
};
use bomcad_erp_core::{AccountCode, CompanyCode, Currency, EventEnvelope, EventStore};
use bomcad_erp_kernel::settlement::{DepositDecision, allocate_deposit, apply_credit};
use bomcad_finance::SubledgerKind;
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore, UpsertAccountInput};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;
use tempfile::TempDir;

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff::owner_confirmed("auditor")
}

fn create_books(dir: &Path, legal_name: &str) -> BooksWorkspace {
    std::fs::create_dir_all(dir).unwrap();
    let db = Arc::new(TenantDb::open(dir.join("workspace.sqlite")).unwrap());
    let record = CompanyRecord {
        company_code: CompanyCode::new("US01"),
        legal_name: legal_name.into(),
        business_profile: BusinessProfile::SmbGeneral,
        base_currency: Currency::USD,
        fiscal_year_start_month: 1,
        tax_id: String::new(),
        street: String::new(),
        city: String::new(),
        state: String::new(),
        postal_code: String::new(),
        country_iso2: "US".into(),
        phone: None,
        email: None,
        website: None,
        remit_to_note: None,
        logo_base64: None,
        show_barcode: false,
        multi_entity_group_id: None,
    };
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(tx, &record)?;
        for account in default_books_accounts().into_values() {
            MasterStore::upsert_account(
                tx,
                &UpsertAccountInput {
                    code: account.code,
                    company: record.company_code.clone(),
                    name: account.name,
                    account_type: account.account_type,
                    parent_code: account.parent_code,
                    role: Some(account.role.to_master_role_str().to_string()),
                    tax_line_hint: account.tax_line_hint,
                    is_control: account.is_system,
                    is_active: account.active,
                },
            )?;
        }
        Ok(())
    })
    .unwrap();
    BooksWorkspace::open_on_tenant_db(db, "US01".into(), dir.join("attachments"), None).unwrap()
}

fn reopen(dir: &TempDir) -> BooksWorkspace {
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    BooksWorkspace::open_on_tenant_db(db, "US01".into(), dir.path().join("attachments"), None)
        .unwrap()
}

#[derive(Debug, Clone)]
enum PayablesOp {
    IssueBill { slot: usize, cents: u64 },
    IssueCredit { slot: usize, cents: u64 },
    Pay { id: usize, bill: usize, cents: u64 },
    Apply { credit: usize, bill: usize, cents: u64 },
}

fn payables_op() -> impl Strategy<Value = PayablesOp> {
    prop_oneof![
        (0usize..2, 500u64..=20_000).prop_map(|(slot, cents)| PayablesOp::IssueBill { slot, cents }),
        (0usize..2, 500u64..=15_000).prop_map(|(slot, cents)| PayablesOp::IssueCredit { slot, cents }),
        (0usize..6, 0usize..2, 100u64..=25_000).prop_map(|(id, bill, cents)| PayablesOp::Pay { id, bill, cents }),
        (0usize..2, 0usize..2, 100u64..=15_000).prop_map(|(credit, bill, cents)| PayablesOp::Apply { credit, bill, cents }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn payables_sqlite_state_machine_matches_reference_and_rebuilds(
        ops in prop::collection::vec(payables_op(), 4..=18),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let ws = create_books(dir.path(), "PropStudio");

        let mut bill_face = [0u128; 2];
        let mut bill_due = [0u128; 2];
        let mut credit_face = [0u128; 2];
        let mut credit_avail = [0u128; 2];
        let mut paid_ids: BTreeSet<usize> = BTreeSet::new();
        let mut cash_paid: u128 = 0;

        for (step, op) in ops.iter().enumerate() {
            let before = ws.store().latest_seq().unwrap();
            let accepted = match *op {
                PayablesOp::IssueBill { slot, cents } => {
                    let id = format!("B{slot}");
                    let res = record_vendor_bill(
                        &ws,
                        RecordBillRequest {
                            bill_id: id.clone(),
                            vendor_id: "V1".into(),
                            vendor_name: "Mill".into(),
                            date: day(),
                            due_date: None,
                            printed_reference: id,
                            amount: Some(Decimal::new(cents as i64, 2)),
                            offset_account: Some("6400".into()),
                            description: "Supply".into(),
                            receipt_id: None,
                            attachment_id: None,
                            sign_off: owner(),
                            ..Default::default()
                        },
                    );
                    if bill_face[slot] == 0 {
                        prop_assert!(res.is_ok(), "step {} bill failed: {:?}", step, res);
                        bill_face[slot] = cents as u128;
                        bill_due[slot] = cents as u128;
                        true
                    } else {
                        prop_assert!(res.is_err(), "step {} duplicate bill accepted", step);
                        false
                    }
                }
                PayablesOp::IssueCredit { slot, cents } => {
                    let id = format!("C{slot}");
                    let res = record_vendor_credit(
                        &ws,
                        RecordVendorCreditRequest {
                            credit_id: id,
                            vendor_id: "V1".into(),
                            vendor_name: "Mill".into(),
                            date: day(),
                            amount: Decimal::new(cents as i64, 2),
                            currency: None,
                            fx_rate_to_functional: None,
                            offset_account: "6400".into(),
                            description: "Return".into(),
                            apply_to_bill_id: None,
                            sign_off: owner(),
                        },
                    );
                    if credit_face[slot] == 0 {
                        prop_assert!(res.is_ok(), "step {} credit failed: {:?}", step, res);
                        credit_face[slot] = cents as u128;
                        credit_avail[slot] = cents as u128;
                        true
                    } else {
                        prop_assert!(res.is_err(), "step {} duplicate credit accepted", step);
                        false
                    }
                }
                PayablesOp::Pay { id, bill, cents } => {
                    let pay_id = format!("P{id}");
                    let res = pay_vendor_bill(
                        &ws,
                        PayBillRequest {
                            payment_id: pay_id.clone(),
                            bill_id: format!("B{bill}"),
                            vendor_id: Some("V1".into()),
                            date: day(),
                            amount: Decimal::new(cents as i64, 2),
                            pay_from_account: "1100".into(),
                            reference: pay_id,
                            sign_off: owner(),
                            ..Default::default()
                        },
                    );
                    let amt = cents as u128;
                    if !paid_ids.contains(&id) && bill_face[bill] > 0 && amt <= bill_due[bill] {
                        prop_assert!(res.is_ok(), "step {} pay failed: {:?}", step, res);
                        paid_ids.insert(id);
                        bill_due[bill] -= amt;
                        cash_paid += amt;
                        true
                    } else {
                        prop_assert!(res.is_err(), "step {} invalid pay accepted", step);
                        false
                    }
                }
                PayablesOp::Apply { credit, bill, cents } => {
                    let actor = owner()
                        .require_confirmed(ws.company(), "books.bills.credit")
                        .unwrap();
                    let res = build_finance_engine(&ws).unwrap().apply_credit_note(
                        ws.store(),
                        &actor,
                        SubledgerKind::Ap,
                        ws.company(),
                        &scoped_internal_bill_id("V1", &format!("C{credit}")),
                        &scoped_internal_bill_id("V1", &format!("B{bill}")),
                        Decimal::new(cents as i64, 2),
                        day(),
                    );
                    let amt = cents as u128;
                    if credit_face[credit] > 0 && bill_face[bill] > 0 {
                        match apply_credit(credit_avail[credit], bill_due[bill], amt) {
                            Ok(settled) => {
                                prop_assert!(res.is_ok(), "step {} apply failed: {:?}", step, res);
                                credit_avail[credit] = settled.credit_remaining();
                                bill_due[bill] = settled.target_remaining();
                                true
                            }
                            Err(_) => {
                                prop_assert!(res.is_err(), "step {} invalid apply accepted", step);
                                false
                            }
                        }
                    } else {
                        prop_assert!(res.is_err(), "step {} missing doc apply accepted", step);
                        false
                    }
                }
            };

            if !accepted {
                prop_assert_eq!(ws.store().latest_seq().unwrap(), before);
            }

            let bills = list_vendor_bills(&ws, day()).unwrap();
            prop_assert!(bills.reconciles_to_gl);
            let net_expected =
                (bill_due[0] + bill_due[1]) as i128 - (credit_avail[0] + credit_avail[1]) as i128;
            prop_assert_eq!(bills.total_open_bills, Decimal::new(net_expected as i64, 2));
            let tb = build_finance_engine(&ws)
                .unwrap()
                .trial_balance(ws.store(), ws.company(), day())
                .unwrap();
            prop_assert_eq!(
                tb.account_debit_minus_credit("1100"),
                Decimal::new(-(cash_paid as i64), 2)
            );
        }

        // Reopen SQLite from disk and rebuild all projections from raw events.
        drop(ws);
        let ws = reopen(&dir);
        ws.store().rebuild_projections().unwrap();
        let bills = list_vendor_bills(&ws, day()).unwrap();
        prop_assert!(bills.reconciles_to_gl);
        let net_expected =
            (bill_due[0] + bill_due[1]) as i128 - (credit_avail[0] + credit_avail[1]) as i128;
        prop_assert_eq!(bills.total_open_bills, Decimal::new(net_expected as i64, 2));
    }

    #[test]
    fn deposits_sqlite_state_machine_matches_kernel(
        original_cents in 1_000u64..=50_000,
        rec_amounts in prop::collection::vec(100u64..=30_000, 1..=10),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let ws = create_books(dir.path(), "DepStudio");
        record_customer_deposit(
            &ws,
            RecordCustomerDepositRequest {
                deposit_id: "DEP-1".into(),
                date: day(),
                customer_id: "CUST-1".into(),
                customer_name: "Alice".into(),
                amount: Decimal::new(original_cents as i64, 2),
                deposit_account: "1100".into(),
                deferred_revenue_account: None,
                target_revenue_account: Some("4000".into()),
                reference_order_id: None,
                description: "Retainer".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let original = original_cents as u128;
        let mut recognized = 0u128;
        for (i, &cents) in rec_amounts.iter().enumerate() {
            let before = ws.store().latest_seq().unwrap();
            let res = recognize_customer_deposit(
                &ws,
                RecognizeCustomerDepositRequest {
                    recognition_id: format!("REC-{i}"),
                    deposit_id: "DEP-1".into(),
                    date: day(),
                    amount: Decimal::new(cents as i64, 2),
                    revenue_account: Some("4000".into()),
                    apply_to_invoice_id: None,
                    memo: format!("Draw {i}"),
                    dimensions: None,
                    sign_off: owner(),
                },
            );
            let avail = original - recognized;
            match allocate_deposit(original, recognized, avail, None, cents as u128, false, false) {
                DepositDecision::Apply(alloc) => {
                    prop_assert!(res.is_ok(), "step {} failed: {:?}", i, res);
                    recognized = alloc.recognized_total();
                    prop_assert_eq!(recognized + alloc.deposit_remaining(), original);
                }
                _ => {
                    prop_assert!(res.is_err(), "step {} overspend accepted", i);
                    prop_assert_eq!(ws.store().latest_seq().unwrap(), before);
                }
            }
            let deps = list_customer_deposits(&ws).unwrap();
            prop_assert_eq!(deps.len(), 1);
            prop_assert_eq!(deps[0].recognized_amount, Decimal::new(recognized as i64, 2));
            prop_assert_eq!(
                deps[0].remaining_amount,
                Decimal::new((original - recognized) as i64, 2)
            );
        }
    }
}

#[test]
fn corrupted_overspent_deposit_fails_closed_instead_of_clamping() {
    let dir = tempfile::tempdir().unwrap();
    let ws = create_books(dir.path(), "FailClosed");
    record_customer_deposit(
        &ws,
        RecordCustomerDepositRequest {
            deposit_id: "DEP-X".into(),
            date: day(),
            customer_id: "CUST-1".into(),
            customer_name: "Alice".into(),
            amount: Decimal::from(50),
            deposit_account: "1100".into(),
            deferred_revenue_account: None,
            target_revenue_account: Some("4000".into()),
            reference_order_id: None,
            description: "Retainer".into(),
            dimensions: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    // Inject a tampered recognition exceeding the $50 deposit directly into the event log.
    let bad_rec = CustomerDepositRecognitionRecord {
        recognition_id: "CORRUPT-1".into(),
        deposit_id: "DEP-X".into(),
        date: day(),
        amount: Decimal::from(75),
        offset_account: AccountCode::from("4000"),
        applied_invoice_id: None,
        memo: "Tampered".into(),
        journal_entry_id: "DEPREC-CORRUPT-1".into(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        "tamper",
        "test",
        "books_customer_deposit",
        "DEP-X",
        "books.customer_deposit_recognized",
        serde_json::to_value(&bad_rec).unwrap(),
    );
    ws.store().append(&[ev]).unwrap();

    let err = list_customer_deposits(&ws).unwrap_err();
    assert!(
        err.to_string().contains("exceed original deposit amount"),
        "expected fail-closed overspend error, got: {err}"
    );
}
