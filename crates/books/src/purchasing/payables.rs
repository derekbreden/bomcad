use super::*;
use crate::workspace::testing;
use std::sync::{Arc, Barrier};
use tempfile::TempDir;

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 10).unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff::owner_confirmed("austin")
}

fn reopen(dir: &TempDir) -> BooksWorkspace {
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    BooksWorkspace::open_on_tenant_db(db, "US01".into(), dir.path().join("attachments"), None)
        .unwrap()
}

fn bill(id: &str, cents: i64) -> RecordBillRequest {
    RecordBillRequest {
        bill_id: id.into(),
        vendor_id: "MILL".into(),
        vendor_name: "Mill Creek".into(),
        date: day(),
        due_date: None,
        printed_reference: id.into(),
        amount: Decimal::new(cents, 2),
        offset_account: Some("6400".into()),
        description: "Printing".into(),
        receipt_id: None,
        attachment_id: None,
        sign_off: owner(),
    }
}

fn credit(id: &str, cents: i64, target: Option<&str>) -> RecordVendorCreditRequest {
    RecordVendorCreditRequest {
        credit_id: id.into(),
        vendor_id: "MILL".into(),
        vendor_name: "Mill Creek".into(),
        date: day(),
        amount: Decimal::new(cents, 2),
        offset_account: "6400".into(),
        description: "Misprints".into(),
        apply_to_bill_id: target.map(String::from),
        sign_off: owner(),
    }
}

fn payment(id: &str, cents: i64) -> PayBillRequest {
    PayBillRequest {
        payment_id: id.into(),
        bill_id: "A".into(),
        vendor_id: Some("MILL".into()),
        date: day(),
        amount: Decimal::new(cents, 2),
        pay_from_account: "1100".into(),
        reference: id.into(),
        sign_off: owner(),
    }
}

fn partially_paid() -> (TempDir, BooksWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let ws = testing::books(dir.path(), testing::company("US01", "Studio")).unwrap();
    record_vendor_bill(&ws, bill("A", 10000)).unwrap();
    pay_vendor_bill(&ws, payment("deposit", 6000)).unwrap();
    (dir, ws)
}

fn balances(ws: &BooksWorkspace, due: i64, paid: i64) {
    let report = list_vendor_bills(ws, day()).unwrap();
    assert!(report.reconciles_to_gl);
    assert_eq!(report.total_open_bills, Decimal::new(due, 2));
    assert_eq!(report.bills.len(), 1);
    assert_eq!(report.bills[0].open_amount, Decimal::new(due, 2));
    let tb = build_finance_engine(ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), day())
        .unwrap();
    assert_eq!(
        tb.account_debit_minus_credit("1100"),
        Decimal::new(-paid, 2)
    );
}

#[test]
fn rejected_credit_leaves_the_bill_and_journal_untouched() {
    let (dir, ws) = partially_paid();
    let before = ws.store().latest_seq().unwrap();
    let mut wrong_vendor = credit("C", 1000, Some("MILL::A"));
    wrong_vendor.vendor_id = "SHOP".into();
    assert!(record_vendor_credit(&ws, wrong_vendor).is_err());
    let mut early = credit("C", 1000, Some("A"));
    early.date = day().pred_opt().unwrap();
    assert!(record_vendor_credit(&ws, early).is_err());
    let error = record_vendor_credit(&ws, credit("C", 5000, Some("A"))).unwrap_err();
    assert!(
        error.to_string().contains("exceeds open balance"),
        "{error}"
    );
    drop(ws);
    let ws = reopen(&dir);
    balances(&ws, 4000, 6000);
    assert_eq!(ws.store().latest_seq().unwrap(), before);
    record_vendor_credit(&ws, credit("C", 2500, Some("A"))).unwrap();
    balances(&ws, 1500, 6000);
}

#[test]
fn interruption_cannot_separate_a_credit_from_its_application() {
    for event in [
        "ap.invoice_posted",
        "ap.credit_note_applied",
        "ap.credit_note_used",
    ] {
        let (dir, ws) = partially_paid();
        let before = ws.store().latest_seq().unwrap();
        ws.store()
            .with_writer_tx(|tx| {
                tx.execute_batch(&format!(
                    "CREATE TEMP TRIGGER interrupt BEFORE INSERT ON events
                 WHEN NEW.event_type = '{event}'
                 BEGIN SELECT RAISE(ABORT, 'interrupted posting'); END;"
                ))?;
                Ok(())
            })
            .unwrap();
        let req = credit("C", 4000, Some("A"));
        let error = record_vendor_credit(&ws, req.clone()).unwrap_err();
        assert!(error.to_string().contains("interrupted posting"), "{error}");
        drop(ws);
        let ws = reopen(&dir);
        balances(&ws, 4000, 6000);
        assert_eq!(ws.store().latest_seq().unwrap(), before);
        record_vendor_credit(&ws, req).unwrap();
        balances(&ws, 0, 6000);
    }
}

#[test]
fn two_desks_cannot_both_settle_the_last_forty_dollars() {
    let (dir, ws) = partially_paid();
    let second = reopen(&dir);
    let start = Barrier::new(2);
    let (paid, credited) = std::thread::scope(|scope| {
        let pay = scope.spawn(|| {
            start.wait();
            pay_vendor_bill(&ws, payment("final", 4000))
        });
        let apply = scope.spawn(|| {
            start.wait();
            record_vendor_credit(&second, credit("C", 4000, Some("A")))
        });
        (pay.join().unwrap(), apply.join().unwrap())
    });
    assert_ne!(paid.is_ok(), credited.is_ok(), "{paid:?}, {credited:?}");
    drop((ws, second));
    balances(&reopen(&dir), 0, if paid.is_ok() { 10000 } else { 6000 });
}

fn apply(ws: &BooksWorkspace, id: &str, target: &str, cents: i64) -> ErpResult<()> {
    let actor = owner().require_confirmed(ws.company(), "books.bills.credit")?;
    build_finance_engine(ws)?.apply_credit_note(
        ws.store(),
        &actor,
        SubledgerKind::Ap,
        ws.company(),
        &scoped_internal_bill_id("MILL", id),
        &scoped_internal_bill_id("MILL", target),
        Decimal::new(cents, 2),
        day(),
    )?;
    Ok(())
}

#[test]
fn two_desks_cannot_spend_one_credit_on_different_bills_or_two_credits_on_one_bill() {
    for (memo, target) in [("C", "B"), ("D", "A")] {
        let (dir, ws) = partially_paid();
        record_vendor_bill(&ws, bill("B", 4000)).unwrap();
        for id in ["C", "D"] {
            record_vendor_credit(&ws, credit(id, 4000, None)).unwrap();
        }
        let second = reopen(&dir);
        let start = Barrier::new(2);
        let (one, two) = std::thread::scope(|scope| {
            let left = scope.spawn(|| {
                start.wait();
                apply(&ws, "C", "A", 4000)
            });
            let right = scope.spawn(|| {
                start.wait();
                apply(&second, memo, target, 4000)
            });
            (left.join().unwrap(), right.join().unwrap())
        });
        assert_ne!(
            one.is_ok(),
            two.is_ok(),
            "C/A vs {memo}/{target}: {one:?}, {two:?}"
        );
        drop((ws, second));
        let ws = reopen(&dir);
        let report = list_vendor_bills(&ws, day()).unwrap();
        assert!(report.reconciles_to_gl);
        assert_eq!(report.total_open_bills, Decimal::ZERO);
        let (used, settled) = if one.is_ok() {
            ("C", "A")
        } else {
            (memo, target)
        };
        let open = report
            .bills
            .into_iter()
            .map(|b| (b.internal_bill_id, b.open_amount))
            .collect::<BTreeMap<_, _>>();
        let available = if used == "C" { "MILL::D" } else { "MILL::C" };
        assert_eq!(open.len(), 3);
        assert_eq!(open[available], Decimal::from(-40));
        for bill in BILLS {
            let due = if bill == settled { 0 } else { 40 };
            assert_eq!(
                open[&scoped_internal_bill_id("MILL", bill)],
                Decimal::from(due)
            );
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Document {
    Bill { id: usize },
    Credit { id: usize },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    Record { d: Document, n: i64 },
    Payment { id: usize, b: usize, n: i64 },
    Application { c: usize, b: usize, n: i64 },
    CreditBill { c: usize, b: usize, n: i64 },
}

const BILLS: [&str; 2] = ["A", "B"];
const CREDITS: [&str; 2] = ["C", "D"];

impl Action {
    fn post(&self, ws: &BooksWorkspace) -> ErpResult<()> {
        match *self {
            Self::Record {
                d: Document::Bill { id },
                n,
            } => {
                record_vendor_bill(ws, bill(BILLS[id], n))?;
            }
            Self::Record {
                d: Document::Credit { id },
                n,
            } => {
                record_vendor_credit(ws, credit(CREDITS[id], n, None))?;
            }
            Self::Payment { id, b, n } => {
                let mut request = payment(&id.to_string(), n);
                request.bill_id = BILLS[b].into();
                pay_vendor_bill(ws, request)?;
            }
            Self::Application { c, b, n } => apply(ws, CREDITS[c], BILLS[b], n)?,
            Self::CreditBill { c, b, n } => {
                record_vendor_credit(ws, credit(CREDITS[c], n, Some(BILLS[b])))?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct Observation {
    action: Action,
    bills: [i64; 2],
    credits: [i64; 2],
    cash: i64,
    payable: i64,
}

impl Observation {
    fn check(&self, ws: &BooksWorkspace) {
        let report = list_vendor_bills(ws, day()).unwrap();
        let expected = BILLS
            .into_iter()
            .zip(self.bills)
            .chain(CREDITS.into_iter().zip(self.credits.map(|n| -n)))
            .map(|(id, n)| (scoped_internal_bill_id("MILL", id), Decimal::new(n, 2)))
            .filter(|(_, amount)| !amount.is_zero())
            .collect::<BTreeMap<_, _>>();
        let actual = report
            .bills
            .into_iter()
            .filter(|b| !b.open_amount.is_zero())
            .map(|b| (b.internal_bill_id, b.open_amount))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(actual, expected, "{self:?}");
        assert!(report.reconciles_to_gl, "{self:?}");
        assert_eq!(
            report.gl_ap_balance,
            Decimal::new(self.payable, 2),
            "{self:?}"
        );
        let tb = build_finance_engine(ws)
            .unwrap()
            .trial_balance(ws.store(), ws.company(), day())
            .unwrap();
        assert_eq!(
            tb.account_debit_minus_credit("1100"),
            Decimal::new(-self.cash, 2),
            "{self:?}"
        );
        let projected = ws
            .store()
            .query_documents(ws.company(), Some("vendor_bill"), None)
            .unwrap()
            .into_iter()
            .map(|row| (row.doc_id, row.balance_str.parse::<Decimal>().unwrap()))
            .filter(|(_, amount)| !amount.is_zero())
            .collect::<BTreeMap<_, _>>();
        assert_eq!(projected, expected, "document balances after {self:?}");
    }
}

#[test]
#[ignore = "runs the Lean payables model on demand"]
fn agrees_with_lean() {
    let run = std::process::Command::new("lean")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["-DwarningAsError=true", "--run", "proofs/Payables.lean"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let mut steps = 0;
    for line in std::str::from_utf8(&run.stdout).unwrap().lines() {
        let history: Vec<Observation> = serde_json::from_str(line).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = testing::books(dir.path(), testing::company("US01", "Studio")).unwrap();
        let mut previous = ([0; 2], [0; 2], 0);
        for row in &history {
            let before = ws.store().latest_seq().unwrap();
            let result = row.action.post(&ws);
            let current = (row.bills, row.credits, row.cash);
            if current == previous {
                assert_eq!(ws.store().latest_seq().unwrap(), before, "{row:?}");
            } else {
                result.unwrap_or_else(|err| panic!("{row:?} failed with {err}"));
            }
            row.check(&ws);
            previous = current;
            steps += 1;
        }
        drop(ws);
        let ws = reopen(&dir);
        ws.store().rebuild_projections().unwrap();
        history.last().unwrap().check(&ws);
    }
    assert!(steps > 0);
    println!("Compared {steps} steps with Lean");
}
