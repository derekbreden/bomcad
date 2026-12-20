use super::*;
use crate::purchasing::{PayBillV2Request, pay_vendor_bill};
use crate::reports::{ReverseJournalRequest, reverse_journal};
use bomcad_platform_db::TenantDb;
use std::sync::{Arc, Barrier};

fn request(check: &CheckRecord, day: u32) -> VoidCheckRequest {
    VoidCheckRequest {
        check_id: check.check_id.clone(),
        void_date: d(2026, 5, day),
        reason: "Lost in mail".into(),
        sign_off: owner(),
    }
}

fn interrupt(ws: &BooksWorkspace, event: &str, occurrence: u32) {
    ws.store()
        .with_writer_tx(|tx| {
            tx.execute_batch(&format!(
                "CREATE TEMP TRIGGER interrupt BEFORE INSERT ON events
             WHEN NEW.event_type = '{event}' AND
                (SELECT COUNT(*) FROM events WHERE event_type = '{event}') = {occurrence}
             BEGIN SELECT RAISE(ABORT, 'interrupted posting'); END;"
            ))?;
            Ok(())
        })
        .unwrap();
}

fn reopen(dir: &TempDir) -> BooksWorkspace {
    let root = dir.path().join("ap-check-v2");
    let db = Arc::new(TenantDb::open(root.join("workspace.sqlite")).unwrap());
    BooksWorkspace::open_on_tenant_db(db, "PRAIRIE".into(), root.join("attachments"), None).unwrap()
}

fn balances(ws: &BooksWorkspace, bank: &str, payable: &str) {
    let day = d(2026, 5, 31);
    let bills = list_vendor_bills(ws, day).unwrap();
    assert!(bills.reconciles_to_gl);
    assert_eq!(bills.total_open_bills, dec(payable));
    let trial = build_finance_engine(ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), day)
        .unwrap();
    assert_eq!(trial.account_debit_minus_credit("1100"), dec(bank));
}

fn history(ws: &BooksWorkspace) -> Vec<EventEnvelope> {
    ws.store().query(&EventFilter::default()).unwrap()
}

#[test]
fn interrupted_void_keeps_both_bills_paid_until_the_whole_void_commits() {
    for from_journal in [false, true] {
        for (event, index) in [
            ("journal.reversed", 0),
            ("ap.payment_reversed", 0),
            ("ap.payment_reversed", 1),
            ("books.check_voided", 0),
        ] {
            let (dir, ws, payment) = two_bills();
            let check = write_check(&ws, payment.clone()).unwrap();
            let before = history(&ws).len();
            let reverse = |ws: &BooksWorkspace, day| {
                let req = request(&check, day);
                if from_journal {
                    reverse_journal(
                        ws,
                        ReverseJournalRequest {
                            entry_id: check.journal_entry_id.clone(),
                            date: req.void_date,
                            reason: req.reason,
                            sign_off: req.sign_off,
                        },
                    )
                    .map(|j| j.entry.id)
                } else {
                    void_check(ws, req).map(|c| c.void_journal_entry_id.unwrap())
                }
            };
            interrupt(&ws, event, index);
            let err = reverse(&ws, 3).unwrap_err();
            assert!(err.to_string().contains("interrupted posting"), "{err}");
            drop(ws);
            let ws = reopen(&dir);
            balances(&ws, "48000", "0");
            assert_eq!(list_checks(&ws).unwrap()[0].status, CheckStatus::Issued);
            assert_eq!(history(&ws).len(), before);
            let replacement = WriteCheckV2Request {
                check_id: Some("replacement".into()),
                date: d(2026, 5, 5),
                ..payment
            };
            assert!(write_check(&ws, replacement.clone()).is_err());
            let posted = reverse(&ws, 4).unwrap();
            assert_eq!(reverse(&ws, 4).unwrap(), posted);
            assert!(reverse(&ws, 5).is_err());
            let checks = list_checks(&ws).unwrap();
            assert_eq!(checks[0].status, CheckStatus::Voided);
            assert_eq!(checks[0].void_date, Some(d(2026, 5, 4)));
            balances(&ws, "50000", "2000");
            let events = history(&ws);
            assert_eq!(events.len(), before + 4);
            for e in &events[before..] {
                assert_eq!(e.occurred_at.date_naive(), d(2026, 5, 4));
            }
            assert_eq!(
                list_vendor_bills(&ws, d(2026, 5, 3))
                    .unwrap()
                    .total_open_bills,
                Decimal::ZERO
            );
            write_check(&ws, replacement).unwrap();
            balances(&ws, "48000", "0");
            assert_eq!(
                list_checks(&ws)
                    .unwrap()
                    .iter()
                    .filter(|c| c.status == CheckStatus::Issued)
                    .count(),
                1
            );
        }
    }
}

fn bill_payment() -> PayBillV2Request {
    PayBillV2Request {
        payment_id: "partial".into(),
        bill_id: "COOP-101".into(),
        vendor_id: Some("V-COOP".into()),
        date: d(2026, 5, 2),
        amount: dec("300"),
        currency: None,
        fx_rate_to_functional: None,
        pay_from_account: "1100".into(),
        reference: "May".into(),
        payment_method: Some("check".into()),
        issue_check: true,
        check_number: Some("1234".into()),
        sign_off: owner(),
    }
}

#[test]
fn paying_by_check_creates_a_payment_and_register_entry_together() {
    let (dir, ws, _) = two_bills();
    let before = history(&ws).len();
    interrupt(&ws, "books.check_written", 0);
    let err = pay_vendor_bill(&ws, bill_payment()).unwrap_err();
    assert!(err.to_string().contains("interrupted posting"), "{err}");
    drop(ws);
    let ws = reopen(&dir);
    balances(&ws, "50000", "2000");
    assert_eq!(history(&ws).len(), before);
    let posted = pay_vendor_bill(&ws, bill_payment()).unwrap();
    let same = pay_vendor_bill(&ws, bill_payment()).unwrap();
    assert_eq!(posted.subledger_event_id, same.subledger_event_id);
    balances(&ws, "49700", "1700");
    let checks = list_checks(&ws).unwrap();
    assert_eq!(checks.len(), 1);
    let mut other = bill_payment();
    other.payment_id = "another".into();
    assert!(pay_vendor_bill(&ws, other).is_err());
    void_check(&ws, request(&checks[0], 3)).unwrap();
    balances(&ws, "50000", "2000");
}

#[test]
fn two_desks_voiding_partial_payments_restore_only_this_checks_share_once() {
    let (dir, ws, mut payment) = two_bills();
    payment.apply_to_bills[0].amount = Some(dec("200.01"));
    payment.apply_to_bills[1].amount = Some(dec("499.99"));
    let check = write_check(&ws, payment).unwrap();
    pay_vendor_bill(&ws, bill_payment()).unwrap();
    balances(&ws, "49000", "1000");
    let start = Arc::new(Barrier::new(2));
    let desks: Vec<_> = [reopen(&dir), reopen(&dir)]
        .into_iter()
        .map(|desk| {
            let req = request(&check, 4);
            let start = start.clone();
            std::thread::spawn(move || {
                start.wait();
                void_check(&desk, req)
                    .unwrap()
                    .void_journal_entry_id
                    .unwrap()
            })
        })
        .collect();
    let mut results = desks.into_iter().map(|desk| desk.join().unwrap());
    assert_eq!(results.next(), results.next());
    let ws = reopen(&dir);
    balances(&ws, "49700", "1700");
    let events = history(&ws);
    let count = |kind| events.iter().filter(|e| e.event_type == kind).count();
    assert_eq!(
        (
            count("journal.reversed"),
            count("ap.payment_reversed"),
            count("books.check_voided")
        ),
        (1, 2, 1)
    );
    let bills = list_vendor_bills(&ws, d(2026, 5, 31)).unwrap();
    for (bill_id, due) in [("COOP-101", "900"), ("COOP-102", "800")] {
        assert_eq!(
            bills
                .bills
                .iter()
                .find(|b| b.bill_id == bill_id)
                .unwrap()
                .open_amount,
            dec(due)
        );
    }
}

#[test]
fn a_replacement_cannot_spend_the_same_payment_twice_in_a_prior_period() {
    let (_dir, ws, payment) = two_bills();
    let check = write_check(&ws, payment.clone()).unwrap();
    void_check(&ws, request(&check, 10)).unwrap();
    let mut replacement = WriteCheckV2Request {
        check_id: Some("replacement".into()),
        date: d(2026, 5, 4),
        ..payment
    };
    assert!(write_check(&ws, replacement.clone()).is_err());
    replacement.date = d(2026, 5, 10);
    write_check(&ws, replacement).unwrap();
    balances(&ws, "48000", "0");
}

#[test]
fn two_checks_cannot_spend_the_same_bills() {
    let (dir, ws, payment) = two_bills();
    let start = Arc::new(Barrier::new(2));
    let desks: Vec<_> = ["left", "right"]
        .map(|id| {
            let desk = reopen(&dir);
            let start = start.clone();
            let request = WriteCheckV2Request {
                check_id: Some(id.into()),
                ..payment.clone()
            };
            std::thread::spawn(move || {
                start.wait();
                write_check(&desk, request).is_ok()
            })
        })
        .into_iter()
        .collect();
    let success = desks
        .into_iter()
        .map(|desk| desk.join().unwrap())
        .filter(|ok| *ok)
        .count();
    assert_eq!(success, 1);
    assert_eq!(list_checks(&ws).unwrap().len(), 1);
    balances(&ws, "48000", "0");
}

#[test]
fn clearing_and_voiding_compete_for_the_same_check() {
    use crate::banking::{PaperReconcileCompleteRequest, paper_reconcile_complete};
    let (dir, ws, payment) = two_bills();
    let check = write_check(&ws, payment).unwrap();
    let statement = PaperReconcileCompleteRequest {
        utc_offset_minutes: None,
        reconciliation_id: None,
        account_code: "1100".into(),
        statement_date: d(2026, 5, 2),
        ending_balance: dec("48000"),
        opening_balance: None,
        cleared_entry_ids: Some(vec![check.journal_entry_id.clone()]),
        sign_off: owner(),
    };
    let desk = reopen(&dir);
    let start = Arc::new(Barrier::new(2));
    let other = start.clone();
    let cancel = std::thread::spawn(move || {
        other.wait();
        void_check(&desk, request(&check, 3)).is_ok()
    });
    start.wait();
    let cleared = paper_reconcile_complete(&ws, statement.clone()).is_ok();
    let voided = cancel.join().unwrap();
    assert_ne!(cleared, voided);
    let check = &list_checks(&ws).unwrap()[0];
    if cleared {
        assert_eq!(check.status, CheckStatus::Cleared);
        assert!(void_check(&ws, request(check, 3)).is_err());
        balances(&ws, "48000", "0");
    } else {
        assert_eq!(check.status, CheckStatus::Voided);
        assert!(paper_reconcile_complete(&ws, statement).is_err());
        balances(&ws, "50000", "2000");
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum LeanCheckAction {
    Issue { day: u32, bill0: i64, bill1: i64 },
    Clear,
    Unmatch,
    Cancel { day: u32, reason: String },
}

#[derive(Debug, serde::Deserialize)]
struct LeanCheckObservation {
    slot: usize,
    action: LeanCheckAction,
    outcome: String,
    statuses: Vec<String>,
    bank: i64,
    bills: Vec<i64>,
}

fn verify_check_observation(ws: &BooksWorkspace, obs: &LeanCheckObservation) {
    let day = d(2026, 5, 31);
    let checks = list_checks(ws).unwrap();
    let actual_statuses: Vec<&str> = (0..obs.statuses.len())
        .map(|k| {
            let id = format!("lean-slot-{k}");
            match checks.iter().find(|c| c.check_id == id).map(|c| c.status) {
                None => "unused",
                Some(CheckStatus::Issued) => "issued",
                Some(CheckStatus::Cleared) => "cleared",
                Some(CheckStatus::Voided) => "voided",
            }
        })
        .collect();
    assert_eq!(actual_statuses, obs.statuses, "statuses after {obs:?}");

    let trial = build_finance_engine(ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), day)
        .unwrap();
    assert_eq!(
        trial.account_debit_minus_credit("1100"),
        Decimal::new(obs.bank, 2),
        "bank after {obs:?}"
    );

    let report = list_vendor_bills(ws, day).unwrap();
    assert!(report.reconciles_to_gl, "GL reconciliation after {obs:?}");
    let expected_b0 = Decimal::new(obs.bills[0], 2);
    let expected_b1 = Decimal::new(obs.bills[1], 2);
    assert_eq!(
        report.total_open_bills,
        expected_b0 + expected_b1,
        "total AP after {obs:?}"
    );
    for (bill_id, expected) in [("COOP-101", expected_b0), ("COOP-102", expected_b1)] {
        let actual = report
            .bills
            .iter()
            .find(|b| b.bill_id == bill_id)
            .map_or(Decimal::ZERO, |b| b.open_amount);
        assert_eq!(actual, expected, "{bill_id} after {obs:?}");
    }
    let expected_docs: std::collections::BTreeMap<_, _> = [
        ("V-COOP::COOP-101", expected_b0),
        ("V-COOP::COOP-102", expected_b1),
    ]
    .into_iter()
    .filter(|(_, amt)| !amt.is_zero())
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let projected_docs: std::collections::BTreeMap<_, _> = ws
        .store()
        .query_documents(ws.company(), Some("vendor_bill"), None)
        .unwrap()
        .into_iter()
        .map(|row| (row.doc_id, row.balance_str.parse::<Decimal>().unwrap()))
        .filter(|(_, amt)| !amt.is_zero())
        .collect();
    assert_eq!(projected_docs, expected_docs, "documents after {obs:?}");
}

#[test]
#[ignore = "runs the Lean checks model on demand"]
fn checks_agrees_with_lean() {
    use crate::banking::{
        ImportStatementRequest, MatchLineRequest, UnmatchLineRequest, import_statement,
        list_statement_lines, match_statement_line, unmatch_statement_line,
    };

    let mut total_steps = 0usize;
    for (scenario_idx, line) in crate::model::run("Checks").lines().enumerate() {
        let history: Vec<LeanCheckObservation> = serde_json::from_str(line).unwrap();
        let (dir, ws, template) = two_bills();
        let mut matched_line: std::collections::BTreeMap<usize, String> =
            std::collections::BTreeMap::new();

        for (step_idx, obs) in history.iter().enumerate() {
            let slot_id = format!("lean-slot-{}", obs.slot);
            let (before, result): (u64, ErpResult<()>) = match &obs.action {
                LeanCheckAction::Issue { day, bill0, bill1 } => {
                    let mut req = template.clone();
                    req.check_id = Some(slot_id.clone());
                    req.date = d(2026, 5, *day);
                    req.apply_to_bills = [
                        ("COOP-101", *bill0),
                        ("COOP-102", *bill1),
                    ]
                    .into_iter()
                    .filter(|(_, cents)| *cents > 0)
                    .map(|(bill_id, cents)| CheckBillApplication {
                        bill_id: bill_id.into(),
                        vendor_id: Some("V-COOP".into()),
                        amount: Some(Decimal::new(cents, 2)),
                    })
                    .collect();
                    let before = ws.store().latest_seq().unwrap();
                    (before, write_check(&ws, req).map(|_| ()))
                }
                LeanCheckAction::Clear => {
                    let check = list_checks(&ws)
                        .unwrap()
                        .into_iter()
                        .find(|c| c.check_id == slot_id)
                        .unwrap_or_else(|| panic!("clear on missing check {obs:?}"));
                    let ext = format!("CLR-{scenario_idx}-{step_idx}");
                    let import_req: ImportStatementRequest = serde_json::from_value(serde_json::json!({
                        "account_code": "1100",
                        "format": "json_lines",
                        "source_label": "lean-checks.json",
                        "lines": [{
                            "date": "2026-05-25",
                            "description": format!("Check {}", check.check_number),
                            "external_id": ext,
                            "amount": (-check.total_amount).to_string()
                        }],
                        "sign_off": owner(),
                    }))
                    .unwrap();
                    import_statement(&ws, import_req).unwrap();
                    let line_id = list_statement_lines(&ws, "1100")
                        .unwrap()
                        .into_iter()
                        .find(|l| l.external_id.as_deref() == Some(ext.as_str()))
                        .unwrap()
                        .line_id;
                    let before = ws.store().latest_seq().unwrap();
                    let res = match_statement_line(
                        &ws,
                        MatchLineRequest {
                            line_id: line_id.clone(),
                            journal_entry_id: check.journal_entry_id,
                            sign_off: owner(),
                        },
                    )
                    .map(|_| {
                        matched_line.insert(obs.slot, line_id);
                    });
                    (before, res)
                }
                LeanCheckAction::Unmatch => {
                    let line_id = matched_line
                        .get(&obs.slot)
                        .cloned()
                        .unwrap_or_else(|| "missing-line".into());
                    let before = ws.store().latest_seq().unwrap();
                    let res = unmatch_statement_line(
                        &ws,
                        UnmatchLineRequest {
                            line_id,
                            reason: "Reopen for void".into(),
                            reverse_created_journal: false,
                            reversal_date: None,
                            sign_off: owner(),
                        },
                    )
                    .map(|_| {
                        matched_line.remove(&obs.slot);
                    });
                    (before, res)
                }
                LeanCheckAction::Cancel { day, reason } => {
                    let before = ws.store().latest_seq().unwrap();
                    let res = void_check(
                        &ws,
                        VoidCheckRequest {
                            check_id: slot_id.clone(),
                            void_date: d(2026, 5, *day),
                            reason: reason.clone(),
                            sign_off: owner(),
                        },
                    )
                    .map(|_| ());
                    (before, res)
                }
            };

            let after = ws.store().latest_seq().unwrap();
            match obs.outcome.as_str() {
                "accepted" => {
                    result.unwrap_or_else(|err| panic!("scenario {scenario_idx} step {step_idx} {obs:?} failed: {err}"));
                    assert!(after > before, "expected events for {obs:?}");
                }
                "repeat" => {
                    result.unwrap_or_else(|err| panic!("scenario {scenario_idx} step {step_idx} repeat {obs:?} failed: {err}"));
                    assert_eq!(after, before, "repeat must not write events for {obs:?}");
                }
                "rejected" => {
                    assert!(result.is_err(), "expected rejection for scenario {scenario_idx} step {step_idx} {obs:?}");
                    assert_eq!(after, before, "rejected action must not write events for {obs:?}");
                }
                other => panic!("unknown outcome '{other}'"),
            }
            verify_check_observation(&ws, obs);
            total_steps += 1;
        }

        drop(ws);
        let ws = reopen(&dir);
        ws.store().rebuild_projections().unwrap();
        verify_check_observation(&ws, history.last().unwrap());
    }
    assert!(total_steps > 0);
    println!("Compared {total_steps} check lifecycle steps with Lean");
}
