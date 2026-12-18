use bomcad_books::{CompanyDetails, dispatch_json};
use bomcad_erp_core::EventStore;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{path::Path, str::FromStr};

mod support;

fn request(dir: &Path, op: &str, mut params: Value) -> Result<Value, String> {
    let ws = support::reopen(dir.join("shop"), "SHOP").map_err(|e| e.to_string())?;
    params["confirmed"] = json!(true);
    dispatch_json(&ws, &format!("books.{op}"), params).map_err(|e| e.to_string())
}

/// How many events the shop's workspace holds.
fn events(dir: &Path) -> u64 {
    support::reopen(dir.join("shop"), "SHOP").unwrap().store().latest_seq().unwrap()
}

fn open_shop(dir: &Path) {
    support::books(
        dir.join("shop"),
        CompanyDetails {
            company_code: "SHOP".into(),
            legal_name: "Test workshop".into(),
            currency: bomcad_erp_core::Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();
    request(
        dir,
        "opening.record",
        json!({
            "entry_id":"CAPITAL", "date":"2026-06-01", "memo":"Contribution",
            "lines":[{"account":"1100","amount":"1000"},{"account":"3000","amount":"1000"}]
        }),
    )
    .unwrap();
}

fn amount(value: &Value) -> Decimal {
    Decimal::from_str(value.as_str().unwrap()).unwrap()
}

#[test]
fn a_verified_close_needs_evidence_for_a_funded_bank_account() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    let status = request(
        dir,
        "reconcile.status",
        json!({
           "account_code":"1100", "cutoff_date":"2026-06-30"
        }),
    )
    .unwrap();
    assert_eq!(status["status"], "missing_statement");
    assert_eq!(status["is_reconciled"], false);
    let err = request(
        dir,
        "period.close",
        json!({
            "year":2026, "month":6, "require_bank_reconciliation":true
        }),
    )
    .unwrap_err();
    assert!(err.contains("statement") && err.contains("1100"), "{err}");
    assert!(
        request(
            dir,
            "reconcile.complete",
            json!({
                "account_code":"1100", "reconciliation_id":"FICTITIOUS", "cutoff_date":"2026-06-30",
                "statement_opening":"0", "statement_closing":"0"
            })
        )
        .is_err()
    );
}

#[test]
fn a_blank_statement_is_not_a_zero_balance() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    let mut params = json!({"account_code":"1100", "statement_date":"2026-06-30"});
    let missing = request(dir, "reconcile.paper_status", params.clone()).unwrap();
    assert_eq!(missing["is_balanced"], false);
    assert_eq!(missing["ending_balance"], Value::Null);
    assert_eq!(missing["difference"], Value::Null);
    params["ending_balance"] = json!("0.00");
    let entered = request(dir, "reconcile.paper_status", params).unwrap();
    assert_eq!(amount(&entered["ending_balance"]), Decimal::ZERO);
    assert_eq!(amount(&entered["difference"]), Decimal::from(1000));
}

fn statement_copy(dir: &Path, date: &str) -> bomcad_docs_pdf::BankReconPdfDoc {
    let ws = support::reopen(dir.join("shop"), "SHOP").unwrap();
    bomcad_books::bank_statement_document(
        &ws,
        serde_json::from_value(json!({"account_code":"1100", "statement_date":date})).unwrap(),
    )
    .unwrap()
}

#[test]
fn signing_and_reopening_paper_statements_carries_only_the_outstanding_check() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    let write = |number: &str, total: &str| {
        request(
            dir,
            "checks.write",
            json!({
                "check_number":number, "date":"2026-06-05", "payee_name":"Printing House",
                "lines":[{"account_code":"6210", "amount":total}]
            }),
        )
        .unwrap()["journal_entry_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = write("1419", "5.00");
    let second = write("1420", "10.00");
    let finish = |day: &str, balance: &str, item: &str| {
        request(
            dir,
            "reconcile.paper_complete",
            json!({
                "actor_id":"employee-123", "display_name":"Ruth Garcia",
                "account_code":"1100", "statement_date":day, "ending_balance":balance,
                "cleared_entry_ids":[item], "reconciliation_id":day
            }),
        )
        .unwrap()
    };
    let cleared = |account: &str, item: &str| {
        request(dir, "journal.list", json!({"account":account})).unwrap()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == item)
            .unwrap()["cleared_on"]
            .clone()
    };
    let result = finish("2026-06-15", "995.00", &first);
    assert_eq!(result["uncleared_entries"][0]["journal_entry_id"], second);
    assert_eq!(cleared("1100", &first), "2026-06-15");
    assert!(cleared("1100", &second).is_null());
    assert!(cleared("6210", &first).is_null());

    let feed = request(
        dir,
        "reconcile.status",
        json!({
            "account_code":"1100", "cutoff_date":"2026-06-15"
        }),
    )
    .unwrap();
    assert_eq!(feed["status"], "paper_reconciled_locked");
    assert_eq!(feed["outstanding_book_items"].as_array().unwrap().len(), 1);
    assert_eq!(amount(&feed["reconciliation_difference"]), Decimal::ZERO);
    let signed = statement_copy(dir, "2026-06-15");
    assert_eq!(signed.prepared_by.as_deref(), Some("Ruth Garcia"));
    let history = request(
        dir,
        "reconcile.paper_history",
        json!({"account_code":"1100"}),
    )
    .unwrap();
    let when = history[0]["completed_at"].as_str().unwrap();
    assert_eq!(signed.reconciled_date.unwrap().to_string(), &when[..10]);
    assert!(signed.statement_period_start.is_none());

    let next = statement_copy(dir, "2026-06-30");
    assert!(!next.statement_on_file);
    assert!(next.cleared_payments.is_empty());
    assert_eq!(next.uncleared_items.len(), 1);
    assert_eq!(
        next.uncleared_items[0].check_number.as_deref(),
        Some("1420")
    );
    assert_eq!(next.statement_beginning_balance, Decimal::from(995));
    assert_eq!(
        next.statement_period_start.unwrap().to_string(),
        "2026-06-16"
    );
    finish("2026-06-30", "985.00", &second);
    assert_eq!(cleared("1100", &second), "2026-06-30");
    let last = statement_copy(dir, "2026-06-30");
    assert_eq!(last.cleared_payments.len(), 1);
    assert!(last.uncleared_items.is_empty());
    assert_eq!(last.reconciliation_difference(), Decimal::ZERO);
    request(
        dir,
        "reconcile.paper_reopen",
        json!({
            "reconciliation_id":"2026-06-30", "reason":"Correct the last check"
        }),
    )
    .unwrap();
    assert!(cleared("1100", &second).is_null());
    assert_eq!(cleared("1100", &first), "2026-06-15");
    assert!(statement_copy(dir, "2026-06-30").prepared_by.is_none());
}

#[test]
fn bank_matches_appear_once_with_the_same_difference_on_screen_and_on_paper() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    request(dir, "statements.import", json!({
        "account_code":"1100", "format":"csv", "source_label":"fees.csv", "statement_id":"June",
        "period_start":"2026-06-10", "period_end":"2026-06-30",
        "opening_balance":"1000", "closing_balance":"1010",
        "raw_content":"date,id,description,amount\n2026-06-15,FEE,Service fee,-5.00\n2026-06-16,SALE,Deposit,15.00\n"
    })).unwrap();
    let lines = request(dir, "statements.list", json!({"account_code":"1100"})).unwrap();
    let fee = lines
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["external_id"] == "FEE")
        .unwrap();
    request(
        dir,
        "statements.create_and_match",
        json!({
            "line_id":fee["line_id"], "category_account":"6210", "memo":"Statement fee 813"
        }),
    )
    .unwrap();
    let mut params = json!({"account_code":"1100", "cutoff_date":"2026-06-30"});
    let feed = request(dir, "reconcile.status", params.clone()).unwrap();
    let paper = request(dir, "reconcile.paper_status", params.clone()).unwrap();
    assert_eq!(paper["all_entries"][0]["bank_match"], true);
    assert_eq!(paper["cleared_entry_ids"].as_array().unwrap().len(), 1);
    assert_eq!(amount(&paper["cleared_balance"]), Decimal::from(995));
    assert_eq!(
        amount(&paper["difference"]),
        amount(&feed["reconciliation_difference"])
    );
    let doc = statement_copy(dir, "2026-06-30");
    assert_eq!(
        doc.statement_period_start.unwrap().to_string(),
        "2026-06-10"
    );
    assert!(doc.prepared_by.is_none() && doc.reconciled_date.is_none());
    assert_eq!(doc.reconciliation_difference(), Decimal::from(-15));
    assert_eq!(doc.cleared_payments.len(), 1);
    assert!(doc.cleared_payments[0].payee_or_description.contains("813"));
    assert!(doc.uncleared_items.is_empty());
    params["journal_entry_id"] = paper["cleared_entry_ids"][0].clone();
    params["cleared"] = json!(false);
    assert!(request(dir, "reconcile.paper_toggle", params.clone()).is_err());
    params["cleared_entry_ids"] = json!([]);
    params["ending_balance"] = json!("1000.00");
    assert!(request(dir, "reconcile.paper_complete", params).is_err());
}

#[test]
fn offsetting_unmatched_items_still_need_attention() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    request(dir, "statements.import", json!({
        "account_code":"1100", "format":"csv", "source_label":"bank.csv", "statement_id":"June",
        "period_start":"2026-06-01", "period_end":"2026-06-30",
        "opening_balance":"1000", "closing_balance":"1000",
        "raw_content":"date,id,description,amount\n2026-06-15,CHARGE,Service fee,-5.00\n2026-06-16,CREDIT,Fee refund,5.00\n"
    })).unwrap();
    let report = request(dir, "reconcile.status", json!({
        "account_code":"1100", "cutoff_date":"2026-06-30"
    })).unwrap();
    assert_eq!(amount(&report["reconciliation_difference"]), Decimal::ZERO);
    assert_eq!(report["is_reconciled"], false);
    let reason = request(dir, "reconcile.complete", json!({
        "account_code":"1100", "cutoff_date":"2026-06-30", "reconciliation_id":"June",
        "statement_opening":"1000", "statement_closing":"1000"
    })).unwrap_err();
    assert!(reason.contains("Match the remaining 2 bank transactions"), "{reason}");
}

#[test]
fn a_second_statement_uses_its_own_opening_and_keeps_the_first_close_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    for (month, end, opening, closing) in [
        ("2026-06", "2026-06-30", 1000, 995),
        ("2026-07", "2026-07-31", 995, 990),
    ] {
        let import = json!({
           "account_code":"1100", "format":"csv", "source_label":"bank.csv", "statement_id":month,
           "period_start":format!("{month}-01"), "period_end":end,
           "opening_balance":opening.to_string(), "closing_balance":closing.to_string(),
           "raw_content":format!("date,id,description,amount\n{month}-15,FEE-{month},Service fee,-5.00\n")
        });
        request(dir, "statements.import", import.clone()).unwrap();
        let count = || events(dir);
        let before = count();
        request(dir, "statements.import", import.clone()).unwrap();
        assert_eq!(count(), before);
        let mut changed = import;
        changed["closing_balance"] = json!("22");
        assert!(request(dir, "statements.import", changed).is_err());
        let lines = request(dir, "statements.list", json!({"account_code":"1100"})).unwrap();
        let line = lines
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["external_id"] == format!("FEE-{month}"))
            .unwrap();
        request(
            dir,
            "statements.create_and_match",
            json!({
               "line_id":line["line_id"],"category_account":"6210","memo":"Service fee"
            }),
        )
        .unwrap();
        let complete = json!({
           "account_code":"1100", "reconciliation_id":format!("LOCK-{month}"),"cutoff_date":end,
           "statement_opening":opening.to_string(), "statement_closing":closing.to_string()
        });
        let locked = request(dir, "reconcile.complete", complete.clone()).unwrap();
        assert_eq!(amount(&locked["cleared_balance"]), Decimal::from(closing));
        assert_eq!(amount(&locked["reconciliation_difference"]), Decimal::ZERO);
        assert_eq!(locked["status"], "reconciled_locked");
        let before_retry = count();
        request(dir, "reconcile.complete", complete).unwrap();
        assert_eq!(count(), before_retry);
    }
    let june = request(
        dir,
        "reconcile.status",
        json!({"account_code":"1100","cutoff_date":"2026-06-30"}),
    )
    .unwrap();
    assert_eq!(amount(&june["statement_opening"]), Decimal::from(1000));
    assert_eq!(amount(&june["statement_closing"]), Decimal::from(995));
    assert_eq!(amount(&june["books_balance"]), Decimal::from(995));
    assert_eq!(june["status"], "reconciled_locked");

    request(dir, "reconcile.paper_complete", json!({
        "account_code":"1100", "statement_date":"2026-08-31", "ending_balance":"990",
        "reconciliation_id":"August"
    })).unwrap();
    let history = || request(dir, "reconcile.paper_history", json!({"account_code":"1100"})).unwrap();
    let rows = history();
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert_eq!(rows[0]["source"], "paper");
    assert_eq!(rows[0]["cleared_count"], 0);
    for (row, date) in [(&rows[1], "2026-07-31"), (&rows[2], "2026-06-30")] {
        assert_eq!(row["source"], "bank_feed");
        assert_eq!(row["statement_date"], date);
        assert_eq!(row["cleared_count"], 1);
        let copy = statement_copy(dir, date);
        assert_eq!(copy.cleared_payments.len(), 1);
        assert!(copy.reconciled_date.is_some());
    }
    assert_ne!(rows[1]["cleared_entry_ids"], rows[2]["cleared_entry_ids"]);
    let reopen = json!({"reconciliation_id":"LOCK-2026-07", "reason":"Check service fee"});
    assert!(request(dir, "reconcile.paper_reopen", reopen.clone()).is_err());
    request(dir, "reconcile.reopen", reopen).unwrap();
    let rows = history();
    assert_eq!(rows[0]["status"], "completed");
    assert_eq!(rows[1]["status"], "reopened");
    assert_eq!(rows[1]["reopen_reason"], "Check service fee");
    assert_eq!(rows[2]["status"], "completed");
    assert!(statement_copy(dir, "2026-07-31").reconciled_date.is_none());
}

#[test]
fn receipt_approval_clears_the_selected_charge_exactly_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    request(dir, "statements.import", json!({
        "account_code":"1100", "format":"csv", "source_label":"bank.csv", "statement_id":"JUN",
        "period_start":"2026-06-01", "period_end":"2026-06-30",
        "opening_balance":"1000", "closing_balance":"1000",
        "raw_content":"date,id,description,amount\n2026-06-12,1,Parts,-54.00\n2026-06-12,2,Deposit,54.00\n"
    })).unwrap();
    let receipt = request(dir, "receipts.ingest", json!({
        "filename":"shop.txt", "mime_type":"text/plain", "search_statement_account":"1100",
        "raw_text":"CEDAR SUPPLY\n2026-06-12\nPUMP COMPONENTS\nSubtotal $50.00\nTax $4.00\nTotal $54.00"
    })).unwrap();
    assert_eq!(amount(&receipt["extracted"]["total"]), Decimal::from(54));
    let lines = receipt["extracted"]["candidate_statement_line_ids"]
        .as_array()
        .unwrap();
    assert_eq!(lines.len(), 1);
    let mut review = json!({
        "receipt_id":receipt["receipt_id"],"paid_from_account":"1100","date":"2026-06-12",
        "link_statement_line_id": lines[0], "splits":[{"category_account":"6320","amount":"50.00","memo":"Parts"}]
    });
    let count = || events(dir);
    let before = count();
    assert!(request(dir, "receipts.approve", review.clone()).is_err());
    review["attach_only_to_journal_id"] = json!("MISSING");
    assert!(request(dir, "receipts.approve", review.clone()).is_err());
    assert_eq!(count(), before);
    review["attach_only_to_journal_id"] = Value::Null;
    review["splits"][0]["amount"] = json!("54.00");
    let approved = request(dir, "receipts.approve", review.clone()).unwrap();
    let after = count();
    let retry = request(dir, "receipts.approve", review).unwrap();
    assert_eq!(retry["duplicate_expense_prevented"], true);
    assert_eq!(count(), after);
    let rows = request(dir, "statements.list", json!({"account_code":"1100"})).unwrap();
    let charge = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["line_id"] == lines[0])
        .unwrap();
    assert_eq!(charge["matched_journal_id"], approved["journal_entry_id"]);
    assert_eq!(charge["status"], "matched");
    let stmts = request(
        dir,
        "reports.statements",
        json!({"from":"2026-06-01","to":"2026-06-30"}),
    )
    .unwrap();
    assert_eq!(amount(&stmts["checking_balance"]), Decimal::from(946));

    let other = request(
        dir,
        "receipts.ingest",
        json!({
            "filename":"scan.png", "mime_type":"image/png","content_base64":"VG90YWwgJDU0LjAw"
        }),
    )
    .unwrap();
    assert!(other["extracted"]["total"].is_null());
    assert_eq!(other["extracted"]["extractor_mode"], "manual_review");
    let attach = |id: Value| {
        request(
            dir,
            "receipts.approve",
            json!({
                "receipt_id":other["receipt_id"], "date":"2026-06-12","link_statement_line_id":lines[0],
                "attach_only_to_journal_id":id
            }),
        )
    };
    assert!(attach(json!("OPEN-CAPITAL")).is_err());
    let linked = attach(approved["journal_entry_id"].clone()).unwrap();
    assert_eq!(linked["duplicate_expense_prevented"], true);
    assert_eq!(
        request(
            dir,
            "reports.statements",
            json!({"from":"2026-06-01","to":"2026-06-30"})
        )
        .unwrap(),
        stmts
    );
}

#[test]
fn sandbox_collection_links_follow_only_the_unpaid_balance() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    open_shop(dir);
    request(
        dir,
        "invoices.create",
        json!({
            "invoice_id":"S1", "date":"2026-06-02", "customer_id":"C1", "customer_name":"Workshop",
            "lines":[{"description":"Setup", "quantity":"1", "unit_price":"81.75", "is_service":true}]
        }),
    )
    .unwrap();

    let issue_unconfigured = || request(dir, "payments.link", json!({"invoice_id":"S1"}));
    assert!(
        issue_unconfigured()
            .unwrap_err()
            .contains("INTEGRATION_NOT_CONFIGURED")
    );
    let issue = |url: &str| {
        request(
            dir,
            "payments.link",
            json!({"invoice_id":"S1", "provider":"stripe", "provider_checkout_url": url}),
        )
    };
    let invoice = || {
        request(dir, "invoices.list", json!({"as_of":"2026-06-30"})).unwrap()["invoices"][0].clone()
    };
    let pay = |id: &str, amount: &str| {
        request(
            dir,
            "payments.collect",
            json!({
                "invoice_id":"S1", "payment_id":id, "date":"2026-06-03",
                "amount":amount, "deposit_account":"1100"
            }),
        )
        .unwrap()
    };
    let count = || events(dir);
    let original = issue("https://checkout.stripe.com/c/pay/cs_live_s1_full").unwrap();
    assert_eq!(amount(&original["amount"]), Decimal::new(8175, 2));
    assert_eq!(invoice()["payment_link_url"], original["checkout_url"]);
    pay("FIRST", "30");
    assert!(invoice()["payment_link_url"].is_null());
    let remainder = issue("https://checkout.stripe.com/c/pay/cs_live_s1_rem").unwrap();
    assert_eq!(amount(&remainder["amount"]), Decimal::new(5175, 2));
    assert_eq!(invoice()["payment_link_url"], remainder["checkout_url"]);
    pay("FINAL", "51.75");
    let before = count();
    assert_eq!(invoice()["status"], "paid");
    assert!(invoice()["payment_link_url"].is_null());
    assert!(
        issue("https://checkout.stripe.com/c/pay/cs_live_s1_after")
            .unwrap_err()
            .contains("no outstanding balance")
    );
    assert_eq!(before, count());
}
