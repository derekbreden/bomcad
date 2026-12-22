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
        amount: Some(Decimal::new(cents, 2)),
        offset_account: Some("6400".into()),
        description: "Printing".into(),
        receipt_id: None,
        attachment_id: None,
        sign_off: owner(),
        ..Default::default()
    }
}

fn credit(id: &str, cents: i64, target: Option<&str>) -> RecordVendorCreditRequest {
    RecordVendorCreditRequest {
        credit_id: id.into(),
        vendor_id: "MILL".into(),
        vendor_name: "Mill Creek".into(),
        date: day(),
        amount: Decimal::new(cents, 2),
        currency: None,
        fx_rate_to_functional: None,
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
        ..Default::default()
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
    let mut steps = 0;
    for line in crate::model::run("Payables").lines() {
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

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().unwrap()
}

fn scanned_bill_payload(bill_id: &str, bytes: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "bill_id": bill_id,
        "vendor_id": "MILL-CREEK",
        "vendor_name": "Mill Creek Print & Mail",
        "printed_reference": "MCP-2131",
        "date": "2026-12-10",
        "due_date": "2026-12-31",
        "lines": [{ "account_code": "6340", "amount": "114.49" }],
        "original_invoice": {
            "filename": "mill-creek.pdf",
            "content_base64": STANDARD.encode(bytes)
        },
        "sign_off": owner()
    })
}

#[test]
fn scanned_bill_rolls_back_on_file_error_and_retries_with_the_same_original() {
    use bomcad_erp_core::CompanyCode;
    use bomcad_master::BusinessProfile;

    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        db,
        CompanyCode::new("US01"),
        dir.path().join("attachments"),
        Some(BusinessProfile::LocalService),
    )
    .unwrap();
    let record = |payload| crate::dispatch::dispatch_json(&ws, "books.bills.record", payload);
    let original = b"%PDF-1.7\nFictional supplier invoice\n%%EOF";
    let blocked = ws
        .attachments_dir()
        .join(format!("{}.bin", sha256_hex(original)));
    std::fs::create_dir(&blocked).unwrap();
    let payload = scanned_bill_payload("BILL-2131", original);
    assert!(record(payload.clone()).is_err());
    assert!(list_vendor_bills(&ws, d(2026, 12, 16)).unwrap().bills.is_empty());
    assert!(ws.store().query(&EventFilter {
        event_type: Some("journal.posted".into()),
        ..Default::default()
    }).unwrap().is_empty());
    std::fs::remove_dir(blocked).unwrap();

    let invalid = scanned_bill_payload("BILL-2131", b"<svg>not a scan</svg>");
    assert!(record(invalid).is_err());
    assert_eq!(std::fs::read_dir(ws.attachments_dir()).unwrap().count(), 0);

    let saved = record(payload.clone()).unwrap();
    let attachment_id = saved["attachment_id"].as_str().unwrap();
    assert_eq!(saved["printed_reference"], "MCP-2131");
    assert_eq!(saved["due_date"], "2026-12-31");
    assert_eq!(saved["open_amount"], "114.49");
    let (meta, saved_bytes) = ws.read_attachment(attachment_id).unwrap();
    assert_eq!(meta.filename, "mill-creek.pdf");
    assert_eq!(meta.mime_type, "application/pdf");
    assert_eq!(saved_bytes, original);
    assert_eq!(record(payload).unwrap()["attachment_id"], attachment_id);
    let conflicting = scanned_bill_payload("BILL-2131", b"%PDF-1.7\nDifferent original\n%%EOF");
    assert!(record(conflicting).is_err());
    assert!(record(scanned_bill_payload("BILL-duplicate", original)).is_err());
    assert_eq!(std::fs::read_dir(ws.attachments_dir()).unwrap().count(), 2);
    assert_eq!(list_vendor_bills(&ws, d(2026, 12, 16)).unwrap().bills.len(), 1);
    let events = ws.store().query(&EventFilter {
        aggregate_id: Some(saved["journal_entry_id"].as_str().unwrap().into()),
        event_type: Some("journal.posted".into()),
        ..Default::default()
    }).unwrap();
    assert_eq!(events.len(), 1);
}

#[test]
fn concurrent_scans_cannot_record_the_same_vendor_invoice_twice() {
    use bomcad_erp_core::CompanyCode;
    use bomcad_master::BusinessProfile;

    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        db,
        CompanyCode::new("US01"),
        dir.path().join("attachments"),
        Some(BusinessProfile::LocalService),
    )
    .unwrap();
    let start = Barrier::new(2);
    let replies = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            start.wait();
            crate::dispatch::dispatch_json(
                &ws,
                "books.bills.record",
                scanned_bill_payload("BILL-1", b"%PDF-1.7\nFirst scan\n%%EOF"),
            )
        });
        let second = scope.spawn(|| {
            start.wait();
            crate::dispatch::dispatch_json(
                &ws,
                "books.bills.record",
                scanned_bill_payload("BILL-2", b"%PDF-1.7\nSecond scan\n%%EOF"),
            )
        });
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(replies.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(list_vendor_bills(&ws, d(2026, 12, 16)).unwrap().bills.len(), 1);
    assert_eq!(std::fs::read_dir(ws.attachments_dir()).unwrap().count(), 2);
}

#[test]
fn a_bill_settles_the_procurement_receipt_its_buyer_can_see() {
    use bomcad_erp_core::{CompanyCode, PlantId};
    use bomcad_master::BusinessProfile;
    use bomcad_procure::service::ProcureCaller;
    use bomcad_procure::service::orders::create_po;
    use bomcad_procure::service::receipts::receive_po;

    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("MFG1"),
        dir.path().join("attachments"),
        Some(BusinessProfile::HardwareD2c),
    )
    .unwrap();
    let owner_actor = Actor::system_admin("austin");
    let caller = ProcureCaller {
        actor: &owner_actor,
        display_name: "Austin",
        is_agent: false,
    };
    for (po, plant) in [("PO-1", "P1"), ("PO-2", "P2")] {
        create_po(
            &db,
            caller,
            serde_json::from_value(serde_json::json!({
                "id": po, "company": "MFG1", "plant_id": plant, "vendor_id": "V-BOARDS",
                "order_date": "2026-06-01",
                "lines": [{"line_no": 1, "item_id": "BOARD", "unit_cost": "14.80", "qty_ordered": "100"}]
            }))
            .unwrap(),
        )
        .unwrap();
        receive_po(
            &db,
            caller,
            po,
            serde_json::from_value(serde_json::json!({
                "company": "MFG1", "receipt_id": format!("GR-{po}"), "posting_date": "2026-06-02",
                "lines": [{"po_line_no": 1, "quantity_received": "100"}]
            }))
            .unwrap(),
        )
        .unwrap();
    }

    let mut buyer = Actor::system_admin("buyer");
    buyer.allowed_plants = vec![PlantId::new("P1")];
    let seen = list_goods_received(&ws, &buyer).unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].receipt.gr_id, "GR-PO-1");
    assert_eq!(seen[0].clearing, dec("1480.00"));

    let bill = record_vendor_bill(
        &ws,
        serde_json::from_value::<RecordBillRequest>(serde_json::json!({
            "bill_id": "INV-7731", "date": "2026-06-05", "vendor_id": "V-BOARDS", "vendor_name": "",
            "receipt_id": "GR-PO-1",
            "lines": [{"account_code": "2110", "amount": "1485.00"}],
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(bill.vendor_name, "V-BOARDS");
    assert_eq!(bill.amount, dec("1485.00"));
    let balance = |code: &str| {
        crate::accounts::list_accounts(&ws, d(2026, 6, 30))
            .unwrap()
            .into_iter()
            .find(|account| account.code.as_str() == code)
            .map(|account| account.balance)
            .unwrap_or_default()
    };
    assert_eq!(balance("2110"), dec("1480.00"), "the second receipt still waits for its bill");
    assert_eq!(balance("5100"), dec("5.00"));

    let unseen = record_vendor_bill(
        &ws,
        serde_json::from_value::<RecordBillRequest>(serde_json::json!({
            "bill_id": "INV-7732", "date": "2026-06-05", "vendor_id": "V-BOARDS",
            "receipt_id": "GR-PO-9", "amount": "10.00", "sign_off": owner()
        }))
        .unwrap(),
    );
    assert!(unseen.is_err());
}

#[test]
fn ag_farm_default_bill_expense_resolves_to_farm_supplies_never_6320_checkoff() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(
        TenantDb::open(dir.path().join("workspace.sqlite")).unwrap(),
    );
    let ws = BooksWorkspace::open_on_tenant_db(
        db,
        bomcad_erp_core::CompanyCode::new("FARM01"),
        dir.path().join("attachments"),
        Some(bomcad_master::BusinessProfile::AgFarm),
    )
    .unwrap();

    let bill = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-SUPPLIES-01".into(),
            date: d(2026, 4, 10),
            due_date: Some(d(2026, 5, 10)),
            vendor_id: "V-TRACTOR-SUPPLY".into(),
            vendor_name: "Tractor Supply Co.".into(),
            printed_reference: "TSC-9901".into(),
            receipt_id: None,
            offset_account: None,
            description: "Baling twine & fencing staples".into(),
            amount: Some(dec("415.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(bill.offset_account.as_str(), "6280");
    assert_ne!(bill.offset_account.as_str(), "6320");
}

#[test]
fn eur_final_receipt_match_creates_zero_fictitious_profit_and_isolates_fx_variance() {
    use bomcad_erp_core::CompanyCode;
    use bomcad_master::BusinessProfile;
    use bomcad_procure::service::ProcureCaller;
    use bomcad_procure::service::orders::create_po;
    use bomcad_procure::service::receipts::receive_po;

    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("CEDAR");
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company.clone(),
        dir.path().join("attachments"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    let owner_actor = Actor::system_admin("owner");
    let caller = ProcureCaller {
        actor: &owner_actor,
        display_name: "Owner",
        is_agent: false,
    };

    // Case 1: 10 valves @ EUR 10 (EUR 100 @ 1.20 = $120) with final_receipt_match = true at the
    // same 1.20 rate produces $0.00 GR/IR, $0.00 PPV, and $0.00 net income.
    create_po(
        &db,
        caller,
        serde_json::from_value(serde_json::json!({
            "id": "PO-EUR-1", "company": "CEDAR", "plant_id": "P1", "vendor_id": "V-VALVE",
            "order_date": "2026-01-05", "currency": "EUR", "fx_rate_to_functional": "1.20",
            "lines": [{"line_no": 1, "item_id": "VALVE", "unit_cost": "10.00", "qty_ordered": "10"}]
        }))
        .unwrap(),
    )
    .unwrap();
    receive_po(
        &db,
        caller,
        "PO-EUR-1",
        serde_json::from_value(serde_json::json!({
            "company": "CEDAR", "receipt_id": "GR-EUR-1", "posting_date": "2026-01-10",
            "fx_rate_to_functional": "1.20",
            "lines": [{"po_line_no": 1, "quantity_received": "10"}]
        }))
        .unwrap(),
    )
    .unwrap();

    record_vendor_bill(
        &ws,
        serde_json::from_value::<RecordBillRequest>(serde_json::json!({
            "bill_id": "BILL-EUR-1", "date": "2026-01-15", "vendor_id": "V-VALVE",
            "vendor_name": "Euro Valve GmbH", "receipt_id": "GR-EUR-1",
            "currency": "EUR", "fx_rate_to_functional": "1.20",
            "final_receipt_match": true,
            "lines": [{"account_code": "2110", "amount": "100.00"}],
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap();

    let balance = |code: &str| {
        crate::accounts::list_accounts(&ws, d(2026, 1, 31))
            .unwrap()
            .into_iter()
            .find(|a| a.code.as_str() == code)
            .map(|a| a.balance)
            .unwrap_or_default()
    };
    assert_eq!(balance("2110"), dec("0.00"), "GR/IR clearing should be exactly 0.00");
    assert_eq!(balance("5100"), dec("0.00"), "PPV should be 0.00 at unchanged price and rate");
    let stmts = crate::reports::financial_statements(
        &ws,
        d(2026, 1, 1),
        d(2026, 1, 31),
        crate::types::AccountingBasis::Accrual,
    )
    .unwrap();
    assert_eq!(stmts.income_statement.net_income, dec("0.00"), "no fictitious profit on unchanged EUR purchase");
    assert!(crate::verify::verify_workspace(&ws).unwrap().passed);

    // Case 2: Second EUR 100 receipt @ 1.20 billed at 1.25 clears GR/IR to 0.00 and posts exact $5 FX loss.
    create_po(
        &db,
        caller,
        serde_json::from_value(serde_json::json!({
            "id": "PO-EUR-2", "company": "CEDAR", "plant_id": "P1", "vendor_id": "V-VALVE",
            "order_date": "2026-01-12", "currency": "EUR", "fx_rate_to_functional": "1.20",
            "lines": [{"line_no": 1, "item_id": "VALVE", "unit_cost": "10.00", "qty_ordered": "10"}]
        }))
        .unwrap(),
    )
    .unwrap();
    receive_po(
        &db,
        caller,
        "PO-EUR-2",
        serde_json::from_value(serde_json::json!({
            "company": "CEDAR", "receipt_id": "GR-EUR-2", "posting_date": "2026-01-16",
            "fx_rate_to_functional": "1.20",
            "lines": [{"po_line_no": 1, "quantity_received": "10"}]
        }))
        .unwrap(),
    )
    .unwrap();
    record_vendor_bill(
        &ws,
        serde_json::from_value::<RecordBillRequest>(serde_json::json!({
            "bill_id": "BILL-EUR-2", "date": "2026-01-20", "vendor_id": "V-VALVE",
            "vendor_name": "Euro Valve GmbH", "receipt_id": "GR-EUR-2",
            "currency": "EUR", "fx_rate_to_functional": "1.25",
            "final_receipt_match": false,
            "lines": [{"account_code": "2110", "amount": "100.00"}],
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap();

    assert_eq!(balance("2110"), dec("0.00"), "GR/IR clearing should clear to 0.00 across FX shift");
    assert_eq!(balance("5100"), dec("0.00"), "unchanged EUR price leaves PPV at 0.00");
    let fx_acct = crate::accounts::build_finance_engine(&ws)
        .unwrap()
        .coa()
        .resolve_fx_realized_account();
    assert_eq!(balance(fx_acct.as_str()), dec("5.00"), "realized FX loss should equal $5.00");
    assert!(crate::verify::verify_workspace(&ws).unwrap().passed);
}
