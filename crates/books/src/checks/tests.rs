use super::*;
use std::str::FromStr;

use bomcad_erp_core::Currency;
use tempfile::TempDir;

use crate::accounts::{
    OpeningBalanceLine, OpeningBalanceRequest, list_accounts, record_opening_balances,
};
use crate::banking::{
    ImportStatementRequest, MatchLineRequest, ReconcileStatusRequest, StatementFormat,
    import_statement, list_statement_lines, match_statement_line, reconciliation_status,
};
use crate::workspace::{CompanyDetails, testing};

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff::owner_confirmed("derek")
}

fn books(tmp: &TempDir) -> BooksWorkspace {
    let ws = testing::books(
        tmp.path().join("checks"),
        CompanyDetails {
            company_code: "CHK01".into(),
            legal_name: "Prairie Lawn & Farm LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: None,
            street: None,
            city: Some("Omaha".into()),
            state: Some("NE".into()),
            postal_code: Some("68102".into()),
            country_iso2: "US".into(),
        },
    )
    .unwrap();
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-CHK".into(),
            date: d(2026, 6, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("5000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "3000".into(), amount: dec("5000.00"), side: Some("credit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    ws
}

#[test]
fn print_confirmation_is_separate_from_a_pdf_clearance_and_voiding() {
    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp);
    let issue = |method: &str| {
        write_check(&ws, serde_json::from_value::<crate::checks::WriteCheckRequest>(serde_json::json!({
            "issue_method": method,
            "bank_account_code": "1100",
            "date": "2026-06-10",
            "payee_name": "Fair Oaks Greenhouse",
            "lines": [{"account_code": "6320", "amount": "75.00"}],
            "sign_off": owner(),
        })).unwrap()).unwrap()
    };
    let hand = issue("handwritten");
    let first = issue("queued");
    let next = issue("queued");
    assert!(build_voucher_check_doc(&ws, &hand.check_id).unwrap().is_copy);
    let queue = || checks_batch(&ws, ChecksBatchRequest {
        check_ids: vec![],
        bank_account_code: Some("1100".into()),
        include_pdf: true,
    }).unwrap();
    let batch = queue();
    assert_eq!(batch.count, 2);
    assert!(batch.checks.iter().all(|c| !c.voucher_doc.is_copy));
    let docs = build_voucher_check_docs(&ws, &[first.check_id.clone(), first.check_number.clone()]).unwrap();
    assert_eq!(docs.len(), 1);

    let confirm = |check_ids| confirm_check_print(&ws, ConfirmCheckPrint {
        check_ids,
        sign_off: owner(),
    });
    assert!(confirm(vec![first.check_id.clone(), hand.check_id.clone()]).is_err());
    assert!(confirm(vec![first.check_number.clone()]).is_err());
    assert!(list_checks(&ws).unwrap().iter().all(|c| c.printed_at.is_none()));
    confirm(vec![first.check_id.clone()]).unwrap();
    confirm(vec![first.check_id.clone()]).unwrap();
    let printed = &list_checks(&ws).unwrap()[1];
    assert!(printed.printed_at.is_some());
    assert_eq!(printed.status, CheckStatus::Issued);
    assert!(build_voucher_check_doc(&ws, &first.check_id).unwrap().is_copy);
    let balance = || list_accounts(&ws, d(2026, 6, 30)).unwrap().into_iter()
        .find(|a| a.code.as_str() == "1100").unwrap().balance;
    assert_eq!(balance(), dec("4775.00"));
    let remaining = queue();
    assert_eq!(remaining.count, 1);
    assert_eq!(remaining.checks[0].check.check_id, next.check_id);

    void_check(&ws, VoidCheckRequest {
        check_id: first.check_id.clone(),
        void_date: d(2026, 6, 11),
        reason: "Wrong payee".into(),
        sign_off: owner(),
    }).unwrap();
    let voided = &list_checks(&ws).unwrap()[1];
    assert_eq!(voided.printed_at, printed.printed_at);
    assert_eq!(voided.status, CheckStatus::Voided);
    assert!(build_voucher_check_doc(&ws, &first.check_id).unwrap().is_void);
    assert_eq!(balance(), dec("4850.00"));
}

#[test]
fn write_auto_sequenced_split_checks_clear_via_qbo_checknum_and_void_reverses_cleanly() {
    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp);

    // 1. Write Check #1001 (auto-sequenced!) with multi-line split + dimensions
    let chk1 = write_check(
        &ws,
        WriteCheckRequest {
            check_id: None,
            check_number: None,
            bank_account_code: "1100".into(),
            date: d(2026, 6, 10),
            payee_vendor_id: Some("V-COOP".into()),
            payee_name: "Midwest Ag Coop".into(),
            memo: "Supplies & shop rent".into(),
            lines: vec![
                CheckSplitLine {
                    account_code: "6320".into(),
                    amount: dec("320.00"),
                    memo: "Mulch & trimmer line".into(),
                    dimensions: Some(
                        DimensionTags::new()
                            .with_job_id("JOB-OMAHA-1")
                            .with_crew_id("CREW-A"),
                    ),
                },
                CheckSplitLine {
                    account_code: "6300".into(),
                    amount: dec("180.00"),
                    memo: "Storage bay fee".into(),
                    dimensions: None,
                },
            ],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(chk1.check_number, "1001");
    assert_eq!(chk1.total_amount, dec("500.00"));
    assert_eq!(chk1.status, CheckStatus::Issued);

    // 2. Write Check #1002 (auto-sequenced next = "1002") that will later be VOIDED!
    assert_eq!(next_check_number(&ws, "1100").unwrap(), "1002");
    let chk2 = write_check(
        &ws,
        WriteCheckRequest {
            check_id: None,
            check_number: None,
            bank_account_code: "1100".into(),
            date: d(2026, 6, 12),
            payee_vendor_id: Some("V-WRONG".into()),
            payee_name: "Printer Jam Payee".into(),
            memo: "Misprinted check".into(),
            lines: vec![CheckSplitLine {
                account_code: "6320".into(),
                amount: dec("250.00"),
                memo: "Misprinted".into(),
                dimensions: None,
            }],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(chk2.check_number, "1002");
    assert_eq!(chk2.status, CheckStatus::Issued);

    // Checking balance after both checks: 5000 - 500 - 250 = 4250.
    let bal_mid = list_accounts(&ws, d(2026, 6, 30))
        .unwrap()
        .into_iter()
        .find(|a| a.code.as_str() == "1100")
        .unwrap()
        .balance;
    assert_eq!(bal_mid, dec("4250.00"));

    // 3. Void Check #1002 -> posts balanced append-only reversal, restores checking to $4,500!
    let voided = void_check(
        &ws,
        VoidCheckRequest {
            check_id: chk2.check_id.clone(),
            void_date: d(2026, 6, 12),
            reason: "Printer jammed on check stock".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(voided.status, CheckStatus::Voided);
    assert!(voided.void_journal_entry_id.is_some());

    let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "1100").unwrap().balance, dec("4500.00"));
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "6320").unwrap().balance, dec("320.00"));
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "6300").unwrap().balance, dec("180.00"));

    // 4. Import QBO bank statement where Check #1001 cleared (with <CHECKNUM>1001 & <LEDGERBAL>4500.00).
    let qbo = "<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>\
        <DTSTART>20260601<DTEND>20260630\
        <STMTTRN><TRNTYPE>CHECK<DTPOSTED>20260615<TRNAMT>-500.00<FITID>BANK-CHK-1001<CHECKNUM>1001<NAME>CHECK 1001</STMTTRN>\
        </BANKTRANLIST><LEDGERBAL><BALAMT>4500.00<DTASOF>20260630</LEDGERBAL>\
        </STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";
    import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Ofx,
            source_label: "june.qbo".into(),
            sign_convention: None,
            statement_id: Some("CHK-2026-06".into()),
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(qbo.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();

    let lines = list_statement_lines(&ws, "1100").unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].check_number.as_deref(), Some("1001"));
    assert!(
        lines[0]
            .suggested_matches
            .iter()
            .any(|m| m.journal_entry_id == chk1.journal_entry_id && m.confidence == "exact"),
        "QBO <CHECKNUM>1001 should suggest exact match to Check #1001"
    );

    match_statement_line(
        &ws,
        MatchLineRequest {
            line_id: lines[0].line_id.clone(),
            journal_entry_id: chk1.journal_entry_id.clone(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // 5. Check Register now shows #1001 Cleared and #1002 Voided!
    let reg = list_checks(&ws).unwrap();
    assert_eq!(reg.len(), 2);
    assert_eq!(reg[0].check_number, "1001");
    assert_eq!(reg[0].issue_method, None);
    assert!(reg[0].printed_at.is_none());
    assert!(build_voucher_check_doc(&ws, &reg[0].check_id).unwrap().is_copy);
    assert_eq!(reg[0].status, CheckStatus::Cleared);
    assert_eq!(reg[0].cleared_statement_line_id.as_deref(), Some(lines[0].line_id.as_str()));
    assert_eq!(reg[1].check_number, "1002");
    assert_eq!(reg[1].status, CheckStatus::Voided);

    // Guard: cleared check cannot be voided while matched!
    assert!(
        void_check(
            &ws,
            VoidCheckRequest {
                check_id: chk1.check_id.clone(),
                void_date: d(2026, 6, 20),
                reason: "Attempt void cleared".into(),
                sign_off: owner(),
            },
        )
        .is_err()
    );

    // Reconciliation MUST reconcile cleanly to 0.00 (voided check #1002 + its reversal net to 0)!
    let rec = reconciliation_status(
        &ws,
        ReconcileStatusRequest {
            account_code: "1100".into(),
            cutoff_date: d(2026, 6, 30),
            statement_opening: None,
            statement_closing: None,
        },
    )
    .unwrap();
    assert!(rec.is_reconciled, "reconciliation with cleared + voided check should be 0.00: {:?}", rec);
    assert_eq!(rec.reconciliation_difference, dec("0.00"));
}

mod void;

fn two_bills() -> (TempDir, BooksWorkspace, WriteCheckRequest) {
    let dir = tempfile::tempdir().unwrap();
    let ws = testing::books(
        dir.path().join("ap-check-v2"),
        CompanyDetails {
            legal_name: "Prairie Ag Supply".into(),
            company_code: "PRAIRIE".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: None,
            street: Some("100 Main St".into()),
            city: Some("York".into()),
            state: Some("NE".into()),
            postal_code: Some("68467".into()),
            country_iso2: "US".into(),
        },
    )
    .unwrap();
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-1".into(),
            date: d(2026, 1, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("50000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("50000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Record two open AP vendor bills to the same co-op vendor.
    crate::purchasing::record_vendor_bill(
        &ws,
        crate::purchasing::RecordBillRequest {
            bill_id: "COOP-101".into(),
            date: d(2026, 4, 5),
            due_date: Some(d(2026, 5, 5)),
            vendor_id: "V-COOP".into(),
            vendor_name: "Central Valley Co-op".into(),
            printed_reference: String::new(),
            amount: Some(dec("1200.00")),
            offset_account: Some("6400".into()),
            description: "Off-road diesel fuel".into(),
            receipt_id: None,
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    crate::purchasing::record_vendor_bill(
        &ws,
        crate::purchasing::RecordBillRequest {
            bill_id: "COOP-102".into(),
            date: d(2026, 4, 10),
            due_date: Some(d(2026, 5, 10)),
            vendor_id: "V-COOP".into(),
            vendor_name: "Central Valley Co-op".into(),
            printed_reference: String::new(),
            amount: Some(dec("800.00")),
            offset_account: Some("6320".into()),
            description: "Shop & planter parts".into(),
            receipt_id: None,
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    let payment = WriteCheckRequest {
        issue_method: None,
        check_id: Some("CHK-COOP-BOTH".into()),
        check_number: None,
        bank_account_code: "1100".into(),
        date: d(2026, 5, 1),
        payee_vendor_id: Some("V-COOP".into()),
        payee_name: "Central Valley Co-op".into(),
        payee_address_lines: vec!["York, NE 68467".into()],
        bank_name: Some("Cornerstone Bank".into()),
        micr: None,
        memo: "April co-op bills".into(),
        lines: vec![],
        apply_to_bills: vec![
            CheckBillApplication {
                bill_id: "COOP-101".into(),
                vendor_id: Some("V-COOP".into()),
                amount: Some(dec("1200.00")),
            },
            CheckBillApplication {
                bill_id: "COOP-102".into(),
                vendor_id: Some("V-COOP".into()),
                amount: Some(dec("800.00")),
            },
        ],
        apply_to_bill_ids: vec![],
        sign_off: owner(),
    };
    (dir, ws, payment)
}

#[test]
fn write_check_settles_multiple_ap_bills_renders_pdf_and_traces_cash_basis_pnl() {
    let (_dir, ws, payment) = two_bills();
    let wrong_vendor = WriteCheckRequest {
        payee_vendor_id: Some("V-FUEL".into()),
        ..payment.clone()
    };
    let error = write_check(&ws, wrong_vendor).unwrap_err();
    assert!(error.to_string().contains("separate check"));
    let chk = write_check(&ws, payment).unwrap();
    assert_eq!(chk.total_amount, dec("2000.00"));
    assert_eq!(
        chk.applied_bill_ids,
        vec!["V-COOP::COOP-101", "V-COOP::COOP-102"]
    );
    let doc = build_voucher_check_doc(&ws, &chk.check_id).unwrap();
    assert_eq!(doc.stub_lines[0].reference, "COOP-101");
    assert_eq!(doc.stub_lines[1].reference, "COOP-102");

    // Both AP bills MUST now be paid (open_amount == 0) and GL AP == 0!
    let bills = crate::purchasing::list_vendor_bills(&ws, d(2026, 12, 31)).unwrap();
    assert_eq!(bills.total_open_bills, Decimal::ZERO);
    assert!(bills.reconciles_to_gl);

    // Voucher check PDF renders valid %PDF- bytes!
    let pdf_bytes = render_check_pdf(&ws, &chk.check_id).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-"));

    // Cash-Basis P&L MUST trace BOTH bills ($1,200 fuel + $800 parts = $2,000 total expenses -> net_income = -2000)!
    let cash_pl = crate::reports::compute_cash_basis_income_statement(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
    )
    .unwrap();
    assert_eq!(
        cash_pl.account_balances.get(&AccountCode::from("6400")).copied(),
        Some(dec("1200.00"))
    );
    assert_eq!(
        cash_pl.account_balances.get(&AccountCode::from("6320")).copied(),
        Some(dec("800.00"))
    );
    assert_eq!(cash_pl.net_income, dec("-2000.00"));

    // Also test pay_vendor_bill with payment_method: "check" emits linked check register entry!
    crate::purchasing::record_vendor_bill(
        &ws,
        crate::purchasing::RecordBillRequest {
            bill_id: "COOP-103".into(),
            date: d(2026, 5, 2),
            due_date: Some(d(2026, 6, 1)),
            vendor_id: "V-COOP".into(),
            vendor_name: "Central Valley Co-op".into(),
            printed_reference: String::new(),
            amount: Some(dec("350.00")),
            offset_account: Some("6320".into()),
            description: "Hydraulic hoses".into(),
            receipt_id: None,
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    crate::purchasing::pay_vendor_bill(
        &ws,
        crate::purchasing::PayBillRequest {
            payment_id: "AP-CHK-103".into(),
            bill_id: "COOP-103".into(),
            vendor_id: Some("V-COOP".into()),
            date: d(2026, 5, 10),
            amount: dec("350.00"),
            currency: None,
            fx_rate_to_functional: None,
            pay_from_account: "1100".into(),
            reference: "CHK 1002".into(),
            payment_method: Some("check".into()),
            issue_check: true,
            check_number: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let all_checks = list_checks(&ws).unwrap();
    assert_eq!(all_checks.len(), 2);
    assert_eq!(all_checks[1].check_number, "1002");
    assert_eq!(all_checks[1].total_amount, dec("350.00"));
}

#[test]
fn check_amount_in_words_has_zero_duplicate_dollars_and_supports_batch_print() {
    let words = format_check_amount_words(dec("1250.50")).unwrap();
    assert_eq!(words, "One Thousand Two Hundred Fifty and 50/100 Dollars");
    assert_eq!(
        words.to_ascii_lowercase().matches("dollars").count(),
        1,
        "must never repeat Dollars twice: {words}"
    );

    let no_suffix = check_words_without_dollars_suffix(dec("1250.50")).unwrap();
    assert_eq!(no_suffix, "One Thousand Two Hundred Fifty and 50/100");
    assert!(!no_suffix.to_ascii_lowercase().contains("dollars"));

    let deduped = normalize_check_amount_words(
        "One Thousand Two Hundred Fifty and 50/100 Dollars **** DOLLARS",
    );
    assert_eq!(deduped, "One Thousand Two Hundred Fifty and 50/100 Dollars");
    assert_eq!(deduped.to_ascii_lowercase().matches("dollars").count(), 1);

    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp);
    let c1 = write_check(
        &ws,
        WriteCheckRequest {
            check_id: None,
            check_number: None,
            bank_account_code: "1100".into(),
            date: d(2026, 6, 15),
            payee_vendor_id: None,
            payee_name: "Prairie Vet Clinic".into(),
            memo: "Spring herd work".into(),
            lines: vec![CheckSplitLine {
                account_code: "6320".into(),
                amount: dec("1250.50"),
                memo: "Vaccinations".into(),
                dimensions: None,
            }],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        c1.amount_in_words.as_deref(),
        Some("One Thousand Two Hundred Fifty and 50/100 Dollars")
    );

    let c2 = write_check(
        &ws,
        WriteCheckRequest {
            check_id: None,
            check_number: None,
            bank_account_code: "1100".into(),
            date: d(2026, 6, 16),
            payee_vendor_id: None,
            payee_name: "Central Valley Co-op".into(),
            memo: "Supplies".into(),
            lines: vec![CheckSplitLine {
                account_code: "6300".into(),
                amount: dec("400.00"),
                memo: "Storage".into(),
                dimensions: None,
            }],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    let batch = checks_batch(
        &ws,
        ChecksBatchRequest {
            check_ids: vec![c1.check_id.clone(), c2.check_number.clone()],
            bank_account_code: None,
            include_pdf: true,
        },
    )
    .unwrap();
    assert_eq!(batch.count, 2);
    assert_eq!(batch.total_amount, dec("1650.50"));
    assert_eq!(batch.filename, "checks-1001-to-1002.pdf");
    assert_eq!(
        batch.checks[0].amount_in_words,
        "One Thousand Two Hundred Fifty and 50/100 Dollars"
    );
    let pdf_bytes = base64::engine::general_purpose::STANDARD
        .decode(batch.pdf_base64.as_deref().expect("batch pdf"))
        .unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.7"));
}

#[test]
fn void_ap_check_reopens_applied_bills_and_hydrates_vendor_address_on_direct_checks() {
    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp);
    crate::assets_loans::upsert_vendor_tax_profile(
        &ws,
        crate::assets_loans::UpsertVendorTaxProfileRequest {
            vendor_id: "V-COOP".into(), legal_name: "Heartland Farmers Co-op".into(),
            tin_or_ein: "42-1234567".into(),
            entity_type: crate::assets_loans::VendorEntityType::Partnership,
            track_1099: false, form_1099_type: crate::assets_loans::Form1099Type::Nec,
            is_attorney_or_medical: false, address: Some("800 Co-op Way, Boone, IA 50036".into()),
            w9_on_file: true, sign_off: owner(),
        },
    )
    .unwrap();

    let direct = write_check(
        &ws,
        WriteCheckRequest {
            check_id: None, check_number: None, bank_account_code: "1100".into(),
            date: d(2026, 6, 5), payee_vendor_id: Some("V-COOP".into()),
            payee_name: "Heartland Farmers Co-op".into(), memo: "Shop supplies".into(),
            lines: vec![CheckSplitLine { account_code: "6320".into(), amount: dec("150.00"), memo: "Filter kit".into(), dimensions: None }],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let vdoc = build_voucher_check_doc(&ws, &direct.check_id).unwrap();
    assert_eq!(vdoc.payee_address_lines, vec!["800 Co-op Way", "Boone, IA 50036"]);
    assert_eq!(vdoc.stub_lines[0].reference, "CHK-1001");

    crate::purchasing::record_vendor_bill(
        &ws,
        crate::purchasing::RecordBillRequest {
            bill_id: "COOP-501".into(), date: d(2026, 6, 10), due_date: Some(d(2026, 7, 10)),
            vendor_id: "V-COOP".into(), vendor_name: "Heartland Farmers Co-op".into(),
            printed_reference: "INV-501".into(), amount: Some(dec("900.00")),
            offset_account: Some("6320".into()), description: "Seed treatment".into(),
            receipt_id: None, attachment_id: None, sign_off: owner(), ..Default::default()
        },
    )
    .unwrap();
    let ap_chk = write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
            check_id: None, check_number: None, bank_account_code: "1100".into(),
            date: d(2026, 6, 12), payee_vendor_id: Some("V-COOP".into()),
            payee_name: "Heartland Farmers Co-op".into(), memo: "Pay INV-501".into(),
            lines: vec![], apply_to_bills: vec![], apply_to_bill_ids: vec!["COOP-501".into()],
            payee_address_lines: vec![], bank_name: None, micr: None, sign_off: owner(),
        },
    )
    .unwrap();
    let voucher = build_voucher_check_doc(&ws, &ap_chk.check_id).unwrap();
    assert_eq!(voucher.stub_lines[0].reference, "INV-501");
    assert_eq!(list_vendor_bills(&ws, d(2026, 6, 30)).unwrap().total_open_bills, Decimal::ZERO);

    let voided = void_check(
        &ws,
        VoidCheckRequest {
            check_id: ap_chk.check_id.clone(), void_date: d(2026, 6, 14),
            reason: "Lost in mail".into(), sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(voided.status, CheckStatus::Voided);

    let after_void = list_vendor_bills(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(after_void.total_open_bills, dec("900.00"));
    assert!(after_void.reconciles_to_gl);
    let ap_stream = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()), aggregate_type: Some("ap".to_string()),
        aggregate_id: Some("V-COOP::COOP-501".to_string()),
        event_type: Some("ap.payment_reversed".to_string()), ..Default::default()
    }).unwrap();
    assert_eq!(ap_stream.len(), 1);
}
