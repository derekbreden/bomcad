//! Randomized SQLite state-machine differential, fault-injection, and competing-writer tests
//! for Books bank reconciliation and fiscal period close/reopen/reversal boundaries.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Barrier};

use bomcad_books::{
    BooksWorkspace, build_finance_engine, default_books_accounts, dispatch_json,
    list_statement_lines, list_undeposited_receipts, list_vendor_bills, small_biz_accounts,
};
use bomcad_erp_core::{
    CompanyCode, Currency, ErpResult, EventEnvelope, EventStore, FiscalPeriod, JournalEntry,
    JournalLine, accounts,
};
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore, UpsertAccountInput};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tempfile::TempDir;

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

fn post(ws: &BooksWorkspace, operation: &str, mut body: Value) -> ErpResult<Value> {
    body["confirmed"] = json!(true);
    dispatch_json(ws, operation, body)
}

fn date(day: &str) -> NaiveDate {
    day.parse().unwrap()
}

fn install_interrupt_trigger(ws: &BooksWorkspace, condition: &str) {
    ws.store()
        .with_writer_tx(|tx| {
            tx.execute_batch(&format!(
                "DROP TRIGGER IF EXISTS temp.diff_interrupt;
                 CREATE TEMP TRIGGER diff_interrupt BEFORE INSERT ON events WHEN {condition}
                 BEGIN SELECT RAISE(ABORT, 'interrupted'); END;"
            ))?;
            Ok(())
        })
        .unwrap();
}

fn clear_interrupt_trigger(ws: &BooksWorkspace) {
    ws.store()
        .with_writer_tx(|tx| {
            tx.execute_batch("DROP TRIGGER IF EXISTS temp.diff_interrupt;")?;
            Ok(())
        })
        .unwrap();
}

// ============================================================================
// 1. Bank reconciliation stateful differential + fault-injection fuzzer
// ============================================================================

#[derive(Debug, Clone)]
enum BankOp {
    ReimportDuplicate { line_idx: usize },
    BatchMatch { line_idx: usize, receipt_mask: u8 },
    CreateAndMatch { line_idx: usize },
    SplitAndMatch { line_idx: usize, first_pct: u8, skew_penny: bool },
    Unmatch { line_idx: usize, reverse_journal: bool },
    FaultedMatch { line_idx: usize },
}

fn bank_op() -> impl Strategy<Value = BankOp> {
    prop_oneof![
        (0usize..5).prop_map(|line_idx| BankOp::ReimportDuplicate { line_idx }),
        (0usize..5, 1u8..16).prop_map(|(line_idx, receipt_mask)| BankOp::BatchMatch {
            line_idx,
            receipt_mask
        }),
        (0usize..5).prop_map(|line_idx| BankOp::CreateAndMatch { line_idx }),
        (0usize..5, 20u8..=80, any::<bool>()).prop_map(|(line_idx, first_pct, skew_penny)| {
            BankOp::SplitAndMatch {
                line_idx,
                first_pct,
                skew_penny,
            }
        }),
        (0usize..5, any::<bool>()).prop_map(|(line_idx, reverse_journal)| BankOp::Unmatch {
            line_idx,
            reverse_journal,
        }),
        (0usize..5).prop_map(|line_idx| BankOp::FaultedMatch { line_idx }),
    ]
}

#[derive(Debug, Clone)]
enum MatchKind {
    Direct { bank_delta: i64 },
    Batch { receipt_indices: Vec<usize>, amount: i64 },
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(14))]

    #[test]
    fn bank_reconciliation_state_machine_conserves_balances_and_rebuilds(
        receipts in prop::array::uniform4(1000i64..=12000i64),
        direct_in in 500i64..=8000i64,
        direct_out in 500i64..=8000i64,
        ops in prop::collection::vec(bank_op(), 6..=18),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let ws = create_books(dir.path(), "BankPropStudio");

        let total_receipts: i64 = receipts.iter().sum();
        post(
            &ws,
            "books.invoices.create",
            json!({
                "invoice_id": "BANK-INV",
                "customer_id": "CUST",
                "customer_name": "Customer",
                "date": "2026-04-01",
                "lines": [{
                    "description": "Batchable sales",
                    "quantity": "1",
                    "unit_price": Decimal::new(total_receipts, 2).to_string(),
                    "revenue_account": accounts::PRODUCT_REVENUE,
                }],
            }),
        )
        .unwrap();

        for (i, &cents) in receipts.iter().enumerate() {
            post(
                &ws,
                "books.payments.collect",
                json!({
                    "invoice_id": "BANK-INV",
                    "payment_id": format!("r{i}"),
                    "deposit_account": small_biz_accounts::UNDEPOSITED_FUNDS,
                    "date": "2026-04-02",
                    "amount": Decimal::new(cents, 2).to_string(),
                }),
            )
            .unwrap();
        }

        // Five statement lines: two disjoint pairs, one overlapping pair, one direct inflow, one outflow.
        let line_amounts: [i64; 5] = [
            receipts[0] + receipts[1],
            receipts[2] + receipts[3],
            receipts[0] + receipts[2],
            direct_in,
            -direct_out,
        ];
        let import_lines: Vec<Value> = line_amounts
            .iter()
            .enumerate()
            .map(|(idx, &cents)| {
                json!({
                    "date": "2026-04-03",
                    "description": format!("Bank Line {idx}"),
                    "external_id": format!("EXT-{idx}"),
                    "amount": Decimal::new(cents, 2).to_string(),
                })
            })
            .collect();
        post(
            &ws,
            "books.statements.import",
            json!({
                "account_code": accounts::CASH,
                "format": "json_lines",
                "lines": import_lines,
            }),
        )
        .unwrap();

        let imported = list_statement_lines(&ws, accounts::CASH).unwrap();
        prop_assert_eq!(imported.len(), 5);
        let line_ids: Vec<String> = (0..5)
            .map(|idx| {
                let ext = format!("EXT-{idx}");
                imported
                    .iter()
                    .find(|l| l.external_id.as_deref() == Some(ext.as_str()))
                    .unwrap()
                    .line_id
                    .clone()
            })
            .collect();

        let mut matched: [Option<MatchKind>; 5] = Default::default();
        let mut receipt_in_active_deposit = [false; 4];
        let mut expected_bank_cents: i64 = 0;
        let mut expected_uf_cents: i64 = total_receipts;

        for (step, op) in ops.iter().enumerate() {
            let before_seq = ws.store().latest_seq().unwrap();
            match *op {
                BankOp::ReimportDuplicate { line_idx } => {
                    let res = post(
                        &ws,
                        "books.statements.import",
                        json!({
                            "account_code": accounts::CASH,
                            "format": "json_lines",
                            "lines": [{
                                "date": "2026-04-03",
                                "description": format!("Bank Line {line_idx}"),
                                "external_id": format!("EXT-{line_idx}"),
                                "amount": Decimal::new(line_amounts[line_idx], 2).to_string(),
                            }],
                        }),
                    );
                    prop_assert!(res.is_ok(), "step {step} duplicate import failed: {res:?}");
                    prop_assert_eq!(list_statement_lines(&ws, accounts::CASH).unwrap().len(), 5);
                }
                BankOp::BatchMatch {
                    line_idx,
                    receipt_mask,
                } => {
                    let chosen: Vec<usize> = (0..4).filter(|i| (receipt_mask & (1 << i)) != 0).collect();
                    let chosen_ids: Vec<String> =
                        chosen.iter().map(|i| format!("AR-REC-r{i}")).collect();
                    let chosen_sum: i64 = chosen.iter().map(|&i| receipts[i]).sum();
                    let can_accept = matched[line_idx].is_none()
                        && line_amounts[line_idx] > 0
                        && !chosen.is_empty()
                        && chosen.iter().all(|&i| !receipt_in_active_deposit[i])
                        && chosen_sum == line_amounts[line_idx];

                    let res = post(
                        &ws,
                        "books.statements.undeposited_batch",
                        json!({
                            "line_id": line_ids[line_idx],
                            "undeposited_funds_account": small_biz_accounts::UNDEPOSITED_FUNDS,
                            "receipt_journal_ids": chosen_ids,
                        }),
                    );
                    let after_seq = ws.store().latest_seq().unwrap();
                    if can_accept {
                        let val = res.unwrap_or_else(|e| panic!("step {step} batch should pass: {e}"));
                        prop_assert_eq!(val["duplicate_posting_prevented"].as_bool(), Some(false));
                        prop_assert!(after_seq > before_seq);
                        for &i in &chosen {
                            receipt_in_active_deposit[i] = true;
                        }
                        matched[line_idx] = Some(MatchKind::Batch {
                            receipt_indices: chosen,
                            amount: chosen_sum,
                        });
                        expected_bank_cents += chosen_sum;
                        expected_uf_cents -= chosen_sum;
                    } else {
                        if let Ok(val) = res {
                            prop_assert_eq!(val["duplicate_posting_prevented"].as_bool(), Some(true));
                        }
                        prop_assert_eq!(after_seq, before_seq, "step {} wrote on invalid batch", step);
                    }
                }
                BankOp::CreateAndMatch { line_idx } => {
                    let offset = if line_amounts[line_idx] > 0 {
                        small_biz_accounts::SERVICE_REVENUE
                    } else {
                        small_biz_accounts::BANK_FEES
                    };
                    let res = post(
                        &ws,
                        "books.statements.create_and_match",
                        json!({
                            "line_id": line_ids[line_idx],
                            "category_account": offset,
                            "memo": format!("direct-{step}"),
                        }),
                    );
                    let after_seq = ws.store().latest_seq().unwrap();
                    if matched[line_idx].is_none() {
                        let val = res.unwrap_or_else(|e| panic!("step {step} direct match failed: {e}"));
                        prop_assert_eq!(val["duplicate_posting_prevented"].as_bool(), Some(false));
                        prop_assert!(after_seq > before_seq);
                        matched[line_idx] = Some(MatchKind::Direct {
                            bank_delta: line_amounts[line_idx],
                        });
                        expected_bank_cents += line_amounts[line_idx];
                    } else {
                        let val = res.unwrap();
                        prop_assert_eq!(val["duplicate_posting_prevented"].as_bool(), Some(true));
                        prop_assert_eq!(after_seq, before_seq);
                    }
                }
                BankOp::SplitAndMatch {
                    line_idx,
                    first_pct,
                    skew_penny,
                } => {
                    let abs_cents = line_amounts[line_idx].abs();
                    let first = ((abs_cents * i64::from(first_pct)) / 100).max(1).min(abs_cents - 1);
                    let second = abs_cents - first + if skew_penny { 1 } else { 0 };
                    let (a1, a2) = if line_amounts[line_idx] > 0 {
                        (accounts::PRODUCT_REVENUE, small_biz_accounts::SERVICE_REVENUE)
                    } else {
                        (small_biz_accounts::BANK_FEES, small_biz_accounts::OFFICE_SHOP_SUPPLIES)
                    };
                    let res = post(
                        &ws,
                        "books.statements.split_and_match",
                        json!({
                            "line_id": line_ids[line_idx],
                            "memo": format!("split-{step}"),
                            "splits": [
                                { "account_code": a1, "amount": Decimal::new(first, 2).to_string(), "memo": "part A" },
                                { "account_code": a2, "amount": Decimal::new(second, 2).to_string(), "memo": "part B" },
                            ],
                        }),
                    );
                    let after_seq = ws.store().latest_seq().unwrap();
                    if matched[line_idx].is_some() {
                        let val = res.unwrap();
                        prop_assert_eq!(val["duplicate_posting_prevented"].as_bool(), Some(true));
                        prop_assert_eq!(after_seq, before_seq);
                    } else if skew_penny {
                        prop_assert!(res.is_err(), "step {step} skewed split must fail");
                        prop_assert_eq!(after_seq, before_seq);
                    } else {
                        let val = res.unwrap_or_else(|e| panic!("step {step} valid split failed: {e}"));
                        prop_assert_eq!(val["duplicate_posting_prevented"].as_bool(), Some(false));
                        prop_assert!(after_seq > before_seq);
                        matched[line_idx] = Some(MatchKind::Direct {
                            bank_delta: line_amounts[line_idx],
                        });
                        expected_bank_cents += line_amounts[line_idx];
                    }
                }
                BankOp::Unmatch {
                    line_idx,
                    reverse_journal,
                } => {
                    let res = post(
                        &ws,
                        "books.statements.unmatch",
                        json!({
                            "line_id": line_ids[line_idx],
                            "reverse_created_journal": reverse_journal,
                            "reason": format!("unmatch-{step}"),
                        }),
                    );
                    let after_seq = ws.store().latest_seq().unwrap();
                    if let Some(prev) = matched[line_idx].take() {
                        prop_assert!(res.is_ok(), "step {step} unmatch failed: {res:?}");
                        prop_assert!(after_seq > before_seq);
                        if reverse_journal {
                            match prev {
                                MatchKind::Direct { bank_delta } => {
                                    expected_bank_cents -= bank_delta;
                                }
                                MatchKind::Batch {
                                    receipt_indices,
                                    amount,
                                } => {
                                    for i in receipt_indices {
                                        receipt_in_active_deposit[i] = false;
                                    }
                                    expected_bank_cents -= amount;
                                    expected_uf_cents += amount;
                                }
                            }
                        }
                    } else {
                        prop_assert!(res.is_err(), "step {step} unmatching unmatched line must fail");
                        prop_assert_eq!(after_seq, before_seq);
                    }
                }
                BankOp::FaultedMatch { line_idx } => {
                    if matched[line_idx].is_none() {
                        install_interrupt_trigger(&ws, "NEW.event_type='books.statement_line_matched'");
                        let offset = if line_amounts[line_idx] > 0 {
                            small_biz_accounts::SERVICE_REVENUE
                        } else {
                            small_biz_accounts::BANK_FEES
                        };
                        let err = post(
                            &ws,
                            "books.statements.create_and_match",
                            json!({
                                "line_id": line_ids[line_idx],
                                "category_account": offset,
                                "memo": format!("fault-{step}"),
                            }),
                        )
                        .unwrap_err();
                        prop_assert!(err.to_string().contains("interrupted"), "{err}");
                        clear_interrupt_trigger(&ws);
                        prop_assert_eq!(ws.store().latest_seq().unwrap(), before_seq);
                    }
                }
            }

            let tb = build_finance_engine(&ws)
                .unwrap()
                .trial_balance(ws.store(), ws.company(), date("2026-04-30"))
                .unwrap();
            prop_assert_eq!(tb.total_debits, tb.total_credits);
            prop_assert_eq!(
                tb.account_debit_minus_credit(accounts::CASH),
                Decimal::new(expected_bank_cents, 2)
            );
            prop_assert_eq!(
                tb.account_debit_minus_credit(small_biz_accounts::UNDEPOSITED_FUNDS),
                Decimal::new(expected_uf_cents, 2)
            );
            let live_uf = list_undeposited_receipts(&ws, None).unwrap();
            let expected_uf_count = receipt_in_active_deposit.iter().filter(|&&used| !used).count();
            prop_assert_eq!(live_uf.len(), expected_uf_count);
        }

        // Reopen from disk and rebuild all materialized projections; verify exact parity.
        drop(ws);
        let ws = reopen(&dir);
        ws.store().rebuild_projections().unwrap();
        let tb = build_finance_engine(&ws)
            .unwrap()
            .trial_balance(ws.store(), ws.company(), date("2026-04-30"))
            .unwrap();
        prop_assert_eq!(tb.total_debits, tb.total_credits);
        prop_assert_eq!(
            tb.account_debit_minus_credit(accounts::CASH),
            Decimal::new(expected_bank_cents, 2)
        );
        prop_assert_eq!(
            tb.account_debit_minus_credit(small_biz_accounts::UNDEPOSITED_FUNDS),
            Decimal::new(expected_uf_cents, 2)
        );
        let live_lines = list_statement_lines(&ws, accounts::CASH).unwrap();
        prop_assert_eq!(live_lines.len(), 5);
        for (idx, line_id) in line_ids.iter().enumerate() {
            let live = live_lines.iter().find(|l| &l.line_id == line_id).unwrap();
            prop_assert_eq!(live.matched_journal_id.is_some(), matched[idx].is_some());
        }
    }
}

// ============================================================================
// 2. Period-close, backdated posting, reversal, and SQLite fault state machine
// ============================================================================

#[derive(Debug, Clone)]
enum PeriodOp {
    PostBill { month: u8, cents: i64 },
    ReverseBill { slot: usize, rev_month: u8 },
    CloseMonth { month: u8 },
    ReopenMonth { month: u8 },
    FaultedAction { month: u8, kind: u8 },
    RawLateJournal { month: u8 },
}

fn period_op() -> impl Strategy<Value = PeriodOp> {
    prop_oneof![
        (prop_oneof![Just(3u8), Just(4u8)], 500i64..=25000i64)
            .prop_map(|(month, cents)| PeriodOp::PostBill { month, cents }),
        (0usize..6, prop_oneof![Just(3u8), Just(4u8)])
            .prop_map(|(slot, rev_month)| PeriodOp::ReverseBill { slot, rev_month }),
        prop_oneof![Just(3u8), Just(4u8)].prop_map(|month| PeriodOp::CloseMonth { month }),
        prop_oneof![Just(3u8), Just(4u8)].prop_map(|month| PeriodOp::ReopenMonth { month }),
        (prop_oneof![Just(3u8), Just(4u8)], 0u8..3)
            .prop_map(|(month, kind)| PeriodOp::FaultedAction { month, kind }),
        prop_oneof![Just(3u8), Just(4u8)].prop_map(|month| PeriodOp::RawLateJournal { month }),
    ]
}

#[derive(Debug, Clone)]
struct TrackedBill {
    journal_id: String,
    month: u8,
    cents: i64,
    reversed_month: Option<u8>,
}

fn month_date(month: u8, day: u8) -> String {
    format!("2026-{month:02}-{day:02}")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(14))]

    #[test]
    fn period_close_reversals_and_sqlite_faults_preserve_snapshots_and_gl(
        ops in prop::collection::vec(period_op(), 6..=16),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = create_books(dir.path(), "PeriodPropStudio");

        let mut closed: [bool; 5] = [false; 5]; // index 3 = March, 4 = April
        let mut march_snapshot: Option<BTreeMap<String, Decimal>> = None;
        let mut bills: Vec<TrackedBill> = Vec::new();

        for (step, op) in ops.iter().enumerate() {
            let before_seq = ws.store().latest_seq().unwrap();
            match *op {
                PeriodOp::PostBill { month, cents } => {
                    let bill_id = format!("B-{step}");
                    let res = post(
                        &ws,
                        "books.bills.record",
                        json!({
                            "bill_id": bill_id,
                            "vendor_id": "V1",
                            "vendor_name": "Supplier",
                            "date": month_date(month, 10),
                            "lines": [{
                                "memo": "Parts",
                                "amount": Decimal::new(cents, 2).to_string(),
                                "account_code": small_biz_accounts::OFFICE_SHOP_SUPPLIES,
                            }],
                        }),
                    );
                    let after_seq = ws.store().latest_seq().unwrap();
                    if closed[month as usize] {
                        prop_assert!(res.is_err(), "step {step} bill posted into closed month {month}");
                        prop_assert_eq!(after_seq, before_seq);
                    } else {
                        let val = res.unwrap_or_else(|e| panic!("step {step} bill failed in open month {month}: {e}"));
                        prop_assert!(after_seq > before_seq);
                        let je_id = val["journal_entry_id"].as_str().unwrap().to_string();
                        bills.push(TrackedBill {
                            journal_id: je_id,
                            month,
                            cents,
                            reversed_month: None,
                        });
                    }
                }
                PeriodOp::ReverseBill { slot, rev_month } => {
                    if let Some(bill) = bills.get_mut(slot) {
                        let res = post(
                            &ws,
                            "books.journal.reverse",
                            json!({
                                "journal_entry_id": bill.journal_id,
                                "reversal_date": month_date(rev_month, 20),
                                "reason": format!("rev-{step}"),
                            }),
                        );
                        let after_seq = ws.store().latest_seq().unwrap();
                        let should_pass = bill.reversed_month.is_none()
                            && rev_month >= bill.month
                            && !closed[rev_month as usize];
                        if should_pass {
                            prop_assert!(res.is_ok(), "step {step} reversal failed: {res:?}");
                            prop_assert!(after_seq > before_seq);
                            bill.reversed_month = Some(rev_month);
                        } else {
                            prop_assert!(res.is_err(), "step {step} invalid reversal succeeded");
                            prop_assert_eq!(after_seq, before_seq);
                        }
                    }
                }
                PeriodOp::CloseMonth { month } => {
                    let res = post(
                        &ws,
                        "books.period.close",
                        json!({
                            "year": 2026,
                            "month": month,
                            "require_bank_reconciliation": false,
                        }),
                    );
                    let after_seq = ws.store().latest_seq().unwrap();
                    if closed[month as usize] {
                        prop_assert!(res.is_err(), "step {step} double-closed month {month}");
                        prop_assert_eq!(after_seq, before_seq);
                    } else {
                        prop_assert!(res.is_ok(), "step {step} close month {month} failed: {res:?}");
                        prop_assert!(after_seq > before_seq);
                        closed[month as usize] = true;
                        if month == 3 {
                            let tb = build_finance_engine(&ws)
                                .unwrap()
                                .trial_balance(ws.store(), ws.company(), date("2026-03-31"))
                                .unwrap();
                            let snap = tb
                                .lines
                                .into_iter()
                                .map(|l| (l.account.as_str().to_string(), l.total_debit - l.total_credit))
                                .collect();
                            march_snapshot = Some(snap);
                        }
                    }
                }
                PeriodOp::ReopenMonth { month } => {
                    let res = post(
                        &ws,
                        "books.period.reopen",
                        json!({
                            "year": 2026,
                            "month": month,
                            "reason": format!("CPA adjustment {step}"),
                        }),
                    );
                    let after_seq = ws.store().latest_seq().unwrap();
                    if closed[month as usize] {
                        prop_assert!(res.is_ok(), "step {step} reopen month {month} failed: {res:?}");
                        prop_assert!(after_seq > before_seq);
                        closed[month as usize] = false;
                        if month == 3 {
                            march_snapshot = None;
                        }
                    } else {
                        prop_assert!(res.is_err(), "step {step} reopened already-open month {month}");
                        prop_assert_eq!(after_seq, before_seq);
                    }
                }
                PeriodOp::FaultedAction { month, kind } => {
                    match kind {
                        0 if !closed[month as usize] => {
                            install_interrupt_trigger(&ws, "NEW.event_type='journal.posted'");
                            let err = post(
                                &ws,
                                "books.bills.record",
                                json!({
                                    "bill_id": format!("FAULT-B-{step}"),
                                    "vendor_id": "V1",
                                    "vendor_name": "Supplier",
                                    "date": month_date(month, 15),
                                    "lines": [{
                                        "memo": "Interrupted",
                                        "amount": "42.00",
                                        "account_code": small_biz_accounts::OFFICE_SHOP_SUPPLIES,
                                    }],
                                }),
                            )
                            .unwrap_err();
                            prop_assert!(err.to_string().contains("interrupted"), "{err}");
                            drop(ws);
                            ws = reopen(&dir);
                            prop_assert_eq!(ws.store().latest_seq().unwrap(), before_seq);
                        }
                        1 if !closed[month as usize] => {
                            install_interrupt_trigger(&ws, "NEW.event_type='period.closed'");
                            let err = post(
                                &ws,
                                "books.period.close",
                                json!({
                                    "year": 2026,
                                    "month": month,
                                    "require_bank_reconciliation": false,
                                }),
                            )
                            .unwrap_err();
                            prop_assert!(err.to_string().contains("interrupted"), "{err}");
                            drop(ws);
                            ws = reopen(&dir);
                            prop_assert_eq!(ws.store().latest_seq().unwrap(), before_seq);
                        }
                        2 if closed[month as usize] => {
                            install_interrupt_trigger(&ws, "NEW.event_type='period.reopened'");
                            let err = post(
                                &ws,
                                "books.period.reopen",
                                json!({
                                    "year": 2026,
                                    "month": month,
                                    "reason": "Interrupted reopen",
                                }),
                            )
                            .unwrap_err();
                            prop_assert!(err.to_string().contains("interrupted"), "{err}");
                            drop(ws);
                            ws = reopen(&dir);
                            prop_assert_eq!(ws.store().latest_seq().unwrap(), before_seq);
                        }
                        _ => {}
                    }
                }
                PeriodOp::RawLateJournal { month } => {
                    if closed[month as usize] {
                        let d = date(&month_date(month, 12));
                        let entry = JournalEntry {
                            id: format!("RAW-LATE-{step}"),
                            company: CompanyCode::from("US01"),
                            posting_date: d,
                            document_date: d,
                            period: FiscalPeriod::new(2026, month).unwrap(),
                            reference: "raw-late".into(),
                            source_event_id: None,
                            reverses_entry_id: None,
                            lines: vec![
                                JournalLine::debit(
                                    small_biz_accounts::OFFICE_SHOP_SUPPLIES,
                                    Decimal::from(10),
                                    Currency::USD,
                                    "dr",
                                ),
                                JournalLine::credit(
                                    accounts::ACCOUNTS_PAYABLE,
                                    Decimal::from(10),
                                    Currency::USD,
                                    "cr",
                                ),
                            ],
                            posted_by: "rogue".into(),
                        };
                        let ev = EventEnvelope::new(
                            "US01",
                            None,
                            "rogue",
                            "raw",
                            "journal",
                            entry.id.clone(),
                            "journal.posted",
                            serde_json::to_value(&entry).unwrap(),
                        );
                        prop_assert!(ws.store().append(&[ev]).is_err());
                        prop_assert_eq!(ws.store().latest_seq().unwrap(), before_seq);
                    }
                }
            }

            let engine = build_finance_engine(&ws).unwrap();
            let tb_mar = engine.trial_balance(ws.store(), ws.company(), date("2026-03-31")).unwrap();
            let tb_apr = engine.trial_balance(ws.store(), ws.company(), date("2026-04-30")).unwrap();
            prop_assert_eq!(tb_mar.total_debits, tb_mar.total_credits);
            prop_assert_eq!(tb_apr.total_debits, tb_apr.total_credits);

            // While March stays closed, its trial balance snapshot is immutable.
            if let Some(ref snap) = march_snapshot {
                let live: BTreeMap<String, Decimal> = tb_mar
                    .lines
                    .iter()
                    .map(|l| (l.account.as_str().to_string(), l.total_debit - l.total_credit))
                    .collect();
                prop_assert_eq!(&live, snap, "closed March trial balance mutated at step {}", step);
            }

            let expected_mar_ap: i64 = bills
                .iter()
                .map(|b| {
                    let posted = if b.month <= 3 { b.cents } else { 0 };
                    let reversed = if b.reversed_month == Some(3) { b.cents } else { 0 };
                    posted - reversed
                })
                .sum();
            let expected_apr_ap: i64 = bills
                .iter()
                .map(|b| {
                    let reversed = if b.reversed_month.is_some() { b.cents } else { 0 };
                    b.cents - reversed
                })
                .sum();
            prop_assert_eq!(
                -tb_mar.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE),
                Decimal::new(expected_mar_ap, 2)
            );
            prop_assert_eq!(
                -tb_apr.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE),
                Decimal::new(expected_apr_ap, 2)
            );
        }

        drop(ws);
        let ws = reopen(&dir);
        ws.store().rebuild_projections().unwrap();
        let expected_open_ap: i64 = bills
            .iter()
            .filter(|b| b.reversed_month.is_none())
            .map(|b| b.cents)
            .sum();
        let report = list_vendor_bills(&ws, date("2026-04-30")).unwrap();
        prop_assert_eq!(report.total_open_bills, Decimal::new(expected_open_ap, 2));
    }
}

// ============================================================================
// 3. Seeded multi-connection competing-writer races on month close vs posting
// ============================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn competing_writers_cannot_sneak_march_bills_past_period_close_checkpoint(
        bill_a_cents in 500i64..=20000i64,
        bill_b_cents in 500i64..=20000i64,
        pre_bill_cents in 500i64..=20000i64,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let ws_seed = create_books(dir.path(), "RaceStudio");
        post(
            &ws_seed,
            "books.bills.record",
            json!({
                "bill_id": "PRE-1",
                "vendor_id": "V1",
                "vendor_name": "Supplier",
                "date": "2026-03-05",
                "lines": [{
                    "memo": "Seed",
                    "amount": Decimal::new(pre_bill_cents, 2).to_string(),
                    "account_code": small_biz_accounts::OFFICE_SHOP_SUPPLIES,
                }],
            }),
        )
        .unwrap();
        drop(ws_seed);

        let ws_close = reopen(&dir);
        let ws_a = reopen(&dir);
        let ws_b = reopen(&dir);
        let barrier = Barrier::new(3);

        let (close_res, res_a, res_b) = std::thread::scope(|scope| {
            let t_close = scope.spawn(|| {
                barrier.wait();
                post(
                    &ws_close,
                    "books.period.close",
                    json!({
                        "year": 2026,
                        "month": 3,
                        "require_bank_reconciliation": false,
                    }),
                )
            });
            let t_a = scope.spawn(|| {
                barrier.wait();
                post(
                    &ws_a,
                    "books.bills.record",
                    json!({
                        "bill_id": "RACE-A",
                        "vendor_id": "V1",
                        "vendor_name": "Supplier",
                        "date": "2026-03-20",
                        "lines": [{
                            "memo": "Race A",
                            "amount": Decimal::new(bill_a_cents, 2).to_string(),
                            "account_code": small_biz_accounts::OFFICE_SHOP_SUPPLIES,
                        }],
                    }),
                )
            });
            let t_b = scope.spawn(|| {
                barrier.wait();
                post(
                    &ws_b,
                    "books.bills.record",
                    json!({
                        "bill_id": "RACE-B",
                        "vendor_id": "V1",
                        "vendor_name": "Supplier",
                        "date": "2026-03-25",
                        "lines": [{
                            "memo": "Race B",
                            "amount": Decimal::new(bill_b_cents, 2).to_string(),
                            "account_code": small_biz_accounts::OFFICE_SHOP_SUPPLIES,
                        }],
                    }),
                )
            });
            (
                t_close.join().unwrap(),
                t_a.join().unwrap(),
                t_b.join().unwrap(),
            )
        });

        drop(ws_close);
        drop(ws_a);
        drop(ws_b);

        // Close may encounter transient lock contention if another thread races; if it didn't
        // win yet, run it cleanly now so we always verify the closed invariant.
        let ws = reopen(&dir);
        let close_report = match close_res {
            Ok(val) => val,
            Err(_) => post(
                &ws,
                "books.period.close",
                json!({
                    "year": 2026,
                    "month": 3,
                    "require_bank_reconciliation": false,
                }),
            )
            .unwrap(),
        };

        ws.store().rebuild_projections().unwrap();

        let mut expected_ap_cents = pre_bill_cents;
        let mut expected_ids: BTreeSet<&str> = BTreeSet::from(["PRE-1"]);
        if res_a.is_ok() {
            expected_ap_cents += bill_a_cents;
            expected_ids.insert("RACE-A");
        }
        if res_b.is_ok() {
            expected_ap_cents += bill_b_cents;
            expected_ids.insert("RACE-B");
        }

        let tb = build_finance_engine(&ws)
            .unwrap()
            .trial_balance(ws.store(), ws.company(), date("2026-03-31"))
            .unwrap();
        prop_assert_eq!(tb.total_debits, tb.total_credits);
        let expected_ap = Decimal::new(expected_ap_cents, 2);
        prop_assert_eq!(
            -tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE),
            expected_ap
        );

        let bills_report = list_vendor_bills(&ws, date("2026-03-31")).unwrap();
        prop_assert_eq!(bills_report.total_open_bills, expected_ap);
        let actual_ids: BTreeSet<&str> = bills_report
            .bills
            .iter()
            .map(|b| b.bill_id.as_str())
            .collect();
        prop_assert_eq!(actual_ids, expected_ids);

        // The committed period-close checkpoint equals the final March AP balance:
        // no racing bill can commit into March after the close snapshot was computed.
        let cp_ap_str = close_report["checkpoint"]["state_json"]["account_balances"]
            [accounts::ACCOUNTS_PAYABLE]
            .as_str()
            .unwrap();
        let cp_ap: Decimal = cp_ap_str.parse().unwrap();
        prop_assert_eq!(-cp_ap, expected_ap);

        // Post-close March bill is unconditionally rejected.
        let late = post(
            &ws,
            "books.bills.record",
            json!({
                "bill_id": "POST-CLOSE",
                "vendor_id": "V1",
                "vendor_name": "Supplier",
                "date": "2026-03-28",
                "lines": [{
                    "memo": "Late",
                    "amount": "10.00",
                    "account_code": small_biz_accounts::OFFICE_SHOP_SUPPLIES,
                }],
            }),
        );
        prop_assert!(late.is_err());
    }
}
