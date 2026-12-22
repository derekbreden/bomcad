use super::*;
use std::str::FromStr;

use bomcad_erp_core::Currency;
use tempfile::TempDir;

use crate::accounts::{
    CreateAccountRequest, OpeningBalanceLine, OpeningBalanceRequest, create_account,
    list_accounts, record_opening_balances, record_transfer, TransferRequest,
};
use crate::builds_sales::{
    CreateInvoiceRequest, InvoiceLineInput, RecordCustomerPaymentRequest,
    create_customer_invoice, record_customer_payment,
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

fn books(tmp: &TempDir, name: &str) -> BooksWorkspace {
    let ws = testing::books(
        tmp.path().join(name),
        CompanyDetails {
            company_code: "FARM01".into(),
            legal_name: "Heartland Farm & Service LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: Some("47-1234567".into()),
            street: None,
            city: Some("Omaha".into()),
            state: Some("NE".into()),
            postal_code: Some("68102".into()),
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    // Ensure farm/service COA accounts exist in these books regardless of default_books_accounts.
    let extras = [
        (accounts::UNDEPOSITED_FUNDS, "Undeposited Funds", AccountType::Asset, AccountRole::Other),
        (accounts::FIXED_ASSETS, "Fixed Assets & Equipment", AccountType::Asset, AccountRole::Other),
        (accounts::OPERATING_LOC, "Operating Line of Credit", AccountType::Liability, AccountRole::Other),
        (accounts::LOANS_PAYABLE, "Equipment Loans Payable", AccountType::Liability, AccountRole::Other),
        (accounts::FUEL_OIL_EXPENSE, "Fuel & Oil", AccountType::Expense, AccountRole::Expense),
        (accounts::INTEREST_EXPENSE, "Interest Expense", AccountType::Expense, AccountRole::Expense),
    ];
    let existing = load_accounts_catalog(&ws).unwrap();
    for (code, acct_name, acct_type, role) in extras {
        if !existing.contains_key(&AccountCode::from(code)) {
            create_account(
                &ws,
                CreateAccountRequest {
                    code: code.into(),
                    name: acct_name.into(),
                    account_type: acct_type,
                    role,
                    parent_code: None,
                    tax_line_hint: None,
                    sign_off: owner(),
                },
            )
            .unwrap();
        }
    }
    ws
}

#[test]
fn chase_ink_credit_card_ofx_sign_inversion_posts_positive_fuel_and_increases_liability() {
    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp, "cc-ofx");

    // Opening balance: $5,000 checking, $333.25 Chase Ink card balance owed.
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-CC".into(),
            date: d(2026, 6, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("5000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "2050".into(), amount: dec("333.25"), side: Some("credit".into()) },
                OpeningBalanceLine { account: "3000".into(), amount: dec("4666.75"), side: Some("credit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Record the $333.25 Chase Ink payment from Checking.
    let pmt_je = record_transfer(
        &ws,
        TransferRequest {
            transfer_id: "CC-PMT-JUN".into(),
            date: d(2026, 6, 20),
            from_account: "1100".into(),
            to_account: "2050".into(),
            amount: dec("333.25"),
            memo: "Chase Ink autopay".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Real Chase Ink Business Unlimited OFX: purchase is -74.20, payment is +333.25,
    // ledger balance owed ($74.20) is -74.20!
    let chase_ink_ofx = r#"OFXHEADER:100
DATA:OFXSGML
<OFX>
  <CREDITCARDMSGSRSV1>
<CCSTMTTRNRS>
  <CCSTMTRS>
    <CURDEF>USD
    <CCACCTFROM>
      <ACCTID>4242
    </CCACCTFROM>
    <BANKTRANLIST>
      <DTSTART>20260601000000
      <DTEND>20260630235959
      <STMTTRN>
        <TRNTYPE>DEBIT
        <DTPOSTED>20260612120000
        <TRNAMT>-74.20
        <FITID>CHASE-20260612-SHELL
        <NAME>SHELL OIL 5742
        <MEMO>DIESEL FUEL
      </STMTTRN>
      <STMTTRN>
        <TRNTYPE>CREDIT
        <DTPOSTED>20260620120000
        <TRNAMT>+333.25
        <FITID>CHASE-20260620-PMT
        <NAME>PAYMENT THANK YOU
      </STMTTRN>
    </BANKTRANLIST>
    <LEDGERBAL>
      <BALAMT>-74.20
      <DTASOF>20260630120000
    </LEDGERBAL>
  </CCSTMTRS>
</CCSTMTTRNRS>
  </CREDITCARDMSGSRSV1>
</OFX>"#;

    let imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2050".into(),
            format: StatementFormat::Ofx,
            source_label: "chase-ink-2026-06.qbo".into(),
            sign_convention: None,
            statement_id: Some("CHASE-INK-2026-06".into()),
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(chase_ink_ofx.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();

    assert_eq!(imp.imported_count, 2);
    assert!(imp.detected_credit_card_ofx);
    assert!(imp.signs_inverted);
    assert_eq!(imp.statement_balance, Some(dec("74.20")));
    assert_eq!(imp.balance_as_of, Some(d(2026, 6, 30)));
    assert_eq!(imp.period_start, Some(d(2026, 6, 1)));
    assert_eq!(imp.period_end, Some(d(2026, 6, 30)));

    let lines = list_statement_lines(&ws, "2050").unwrap();
    let fuel_line = lines
        .iter()
        .find(|l| l.external_id.as_deref() == Some("CHASE-20260612-SHELL"))
        .unwrap();
    let pmt_line = lines
        .iter()
        .find(|l| l.external_id.as_deref() == Some("CHASE-20260620-PMT"))
        .unwrap();
    assert_eq!(fuel_line.amount, dec("74.20"));
    assert_eq!(pmt_line.amount, dec("-333.25"));

    // Categorize Shell diesel -> MUST post Dr 6400 Fuel & Oil +74.20 / Cr 2050 Credit Card +74.20!
    let fuel_match = create_and_match_from_statement(
        &ws,
        CreateFromLineRequest {
            line_id: fuel_line.line_id.clone(),
            category_account: accounts::FUEL_OIL_EXPENSE.into(),
            memo: "Diesel for F-250".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let fuel_je = find_existing_journal(&ws, &fuel_match.journal_entry_id)
        .unwrap()
        .unwrap();
    let fuel_dr = fuel_je
        .entry
        .lines
        .iter()
        .find(|l| l.account.as_str() == accounts::FUEL_OIL_EXPENSE)
        .unwrap();
    let card_cr = fuel_je
        .entry
        .lines
        .iter()
        .find(|l| l.account.as_str() == "2050")
        .unwrap();
    assert_eq!(fuel_dr.debit, dec("74.20"), "fuel expense must be positive debit");
    assert_eq!(fuel_dr.credit, dec("0.00"));
    assert_eq!(card_cr.credit, dec("74.20"), "credit card liability must increase (credit)");
    assert_eq!(card_cr.debit, dec("0.00"));

    // Match payment line to the Checking->Card transfer!
    match_statement_line(
        &ws,
        MatchLineRequest {
            line_id: pmt_line.line_id.clone(),
            journal_entry_id: pmt_je.entry.id,
            sign_off: owner(),
        },
    )
    .unwrap();

    // Verify natural account balances: 6400 Fuel = +74.20, 2050 Card = +74.20!
    let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
    let fuel_bal = accts.iter().find(|a| a.code.as_str() == "6400").unwrap().balance;
    let card_bal = accts.iter().find(|a| a.code.as_str() == "2050").unwrap().balance;
    assert_eq!(fuel_bal, dec("74.20"));
    assert_eq!(card_bal, dec("74.20"));

    let statement = reconcile_statement(
        &ws,
        ReconcileStatusRequest {
            account_code: "2050".into(),
            cutoff_date: d(2026, 6, 30),
            statement_opening: None,
            statement_closing: None,
        },
    )
    .unwrap();
    assert_eq!(statement.period_start, Some(d(2026, 6, 1)));
    let mut matched: Vec<_> = statement.cleared.iter().map(|line| line.amount).collect();
    matched.sort();
    assert_eq!(matched, [dec("-333.25"), dec("74.20")]);
    let rec = statement.report;
    assert!(rec.review_notes().is_empty());
    assert_eq!(rec.status, "ready_to_lock");
    assert_eq!(rec.statement_opening, dec("333.25"));
    assert_eq!(rec.statement_closing, dec("74.20"));
    assert_eq!(rec.reconciliation_difference, dec("0.00"));
    assert!(rec.is_reconciled);
}

#[test]
fn real_us_bank_csvs_and_qbo_checknum_ledgerbal_parse_cleanly() {
    // 1. Chase Checking CSV (MM/DD/YYYY + M/D/YYYY + Check or Slip # + Details vs Description)
    let chase_chk = "\u{feff}Details,Posting Date,Description,Amount,Type,Balance,Check or Slip #\n\
        DEBIT,06/12/2026,\"SHELL OIL 5742\",-74.20,DEBIT_CARD,14250.75,\n\
        CHECK,6/15/2026,\"CHECK 1042\",-450.00,CHECK_PAID,13800.75,1042\n\
        CREDIT,06/19/2026,\"MOBILE DEPOSIT\",195.00,ACH_CREDIT,13995.75,\n";
    let rows = parse_csv_statement(chase_chk).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].date, d(2026, 6, 12));
    assert_eq!(rows[0].description, "SHELL OIL 5742");
    assert_eq!(rows[0].amount, dec("-74.20"));
    assert_eq!(rows[1].date, d(2026, 6, 15));
    assert_eq!(rows[1].check_number.as_deref(), Some("1042"));
    assert_eq!(rows[2].amount, dec("195.00"));

    // 2. Amex CSV (M/D/YY, MM/DD/YY, $, parenthesized negative)
    let amex_csv = "Date,Description,Amount\n\
        6/5/26,\"HOME DEPOT #3201\",\"$128.45\"\n\
        06/20/26,\"AUTOPAY PAYMENT\",\"($333.25)\"\n";
    let rows = parse_csv_statement(amex_csv).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].date, d(2026, 6, 5));
    assert_eq!(rows[0].amount, dec("128.45"));
    assert_eq!(rows[1].date, d(2026, 6, 20));
    assert_eq!(rows[1].amount, dec("-333.25"));

    // 3. Mercury CSV (Date (UTC), MM-DD-YYYY, ($1,250.50), Pending status, Check Number)
    let mercury_csv = "Date (UTC),Description,Amount,Status,Reference,Check Number\n\
        06-12-2026,Gusto Payroll,-3200.00,Sent,MERC-001,\n\
        06-15-2026,Acme Supply,\"($1,250.50)\",Pending,MERC-002,\n\
        06-18-2026,Landlord Rent,-2000.00,Sent,MERC-003,1043\n";
    let rows = parse_csv_statement(mercury_csv).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].date, d(2026, 6, 12));
    assert_eq!(rows[0].external_id.as_deref(), Some("MERC-001"));
    assert_eq!(rows[1].amount, dec("-1250.50"));
    assert!(rows[1].pending);
    assert_eq!(rows[2].check_number.as_deref(), Some("1043"));

    // 4. Capital One two-column Debit / Credit CSV
    let capone_csv = "Transaction Date,Posted Date,Card No.,Description,Category,Debit,Credit\n\
        2026-06-12,2026-06-13,4242,SHELL OIL 5742,Gas,74.20,\n\
        2026-06-20,2026-06-20,4242,AUTOPAY PYMT,Payment,,333.25\n";
    let rows = parse_csv_statement(capone_csv).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].date, d(2026, 6, 13));
    assert_eq!(rows[0].amount, dec("-74.20"));
    assert_eq!(rows[1].amount, dec("333.25"));

    // 5. Pinnacle Bank / QuickBooks two-column Debit/Credit CSV (Trans. Date + Details + $)
    let pinnacle_csv = "Trans. Date,Check #,Details,Debit,Credit\n\
        6/10/2026,1044,\"OPPD Electric\",\"$425.00\",\n\
        6/14/2026,,\"Mobile Check Deposit\",,\"$1,950.00\"\n";
    let rows = parse_csv_statement(pinnacle_csv).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].date, d(2026, 6, 10));
    assert_eq!(rows[0].check_number.as_deref(), Some("1044"));
    assert_eq!(rows[0].description, "OPPD Electric");
    assert_eq!(rows[0].amount, dec("-425.00"));
    assert_eq!(rows[1].amount, dec("1950.00"));

    // 6. Explicit csv_column_map override for non-standard bank headers
    let custom_csv = "When,PayeeName,MoneyOut,MoneyIn,Chq\n\
        15-06-2026,Coop Feed,500.00,,2001\n\
        16-06-2026,Grain Elevator,,12000.00,\n";
    let map = CsvColumnMap {
        date_column: Some("When".into()),
        description_column: Some("PayeeName".into()),
        debit_column: Some("MoneyOut".into()),
        credit_column: Some("MoneyIn".into()),
        check_number_column: Some("Chq".into()),
        date_format: Some("%d-%m-%Y".into()),
        ..Default::default()
    };
    let rows = parse_csv_statement_with_map(custom_csv, Some(&map)).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].date, d(2026, 6, 15));
    assert_eq!(rows[0].amount, dec("-500.00"));
    assert_eq!(rows[0].check_number.as_deref(), Some("2001"));
    assert_eq!(rows[1].amount, dec("12000.00"));

    // 7. QBO checking file with <CHECKNUM>, <LEDGERBAL><BALAMT>, <DTSTART>, <DTEND>, <DTASOF>
    let qbo = "<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKACCTFROM><ACCTID>9988</BANKACCTFROM>\
        <BANKTRANLIST><DTSTART>20260601<DTEND>20260630\
        <STMTTRN><TRNTYPE>CHECK<DTPOSTED>20260615<TRNAMT>-450.00<FITID>CHK1042<CHECKNUM>1042<NAME>SEED &amp; FERTILIZER CO\
        <STMTTRN><TRNTYPE>DEP<DTPOSTED>20260619<TRNAMT>195.00<FITID>DEP195<NAME>MOBILE DEPOSIT\
        </BANKTRANLIST><LEDGERBAL><BALAMT>14250.75<DTASOF>20260630</LEDGERBAL>\
        </STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";
    let parsed = parse_ofx_statement_full(qbo).unwrap();
    assert!(!parsed.is_credit_card);
    assert_eq!(parsed.lines.len(), 2);
    assert_eq!(parsed.lines[0].check_number.as_deref(), Some("1042"));
    assert_eq!(parsed.lines[0].description, "SEED & FERTILIZER CO");
    assert_eq!(parsed.ledger_balance, Some(dec("14250.75")));
    assert_eq!(parsed.balance_as_of, Some(d(2026, 6, 30)));
    assert_eq!(parsed.period_start, Some(d(2026, 6, 1)));
    assert_eq!(parsed.period_end, Some(d(2026, 6, 30)));
}

#[test]
fn undeposited_funds_many_to_one_batch_deposit_and_unmatch_works() {
    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp, "uf-batch");

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-UF".into(),
            date: d(2026, 6, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("1000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "3000".into(), amount: dec("1000.00"), side: Some("credit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // 3 homeowner mowing invoices ($65 each) paid by check into 1120 Undeposited Funds.
    let mut payment_jes = Vec::new();
    for i in 1..=3 {
        let inv_id = format!("MOW-00{i}");
        create_customer_invoice(
            &ws,
            CreateInvoiceRequest {
                invoice_id: inv_id.clone(),
                date: d(2026, 6, 12),
                due_date: Some(d(2026, 6, 27)),
                customer_id: format!("HOME-{i}"),
                customer_name: format!("Homeowner {i}"),
                estimate_id: None,
                revenue_account: Some("4300".into()),
                lines: vec![InvoiceLineInput {
                    part_id: "MOW".into(),
                    description: "Weekly lawn mow".into(),
                    quantity: dec("1"),
                    unit_price: dec("65.00"),
                    is_service: true,
                    ..Default::default()
                }],
                tax_amount: None,
                tax_note: String::new(),
                sign_off: owner(),
                ..Default::default()
            },
        )
        .unwrap();
        let pay = record_customer_payment(
            &ws,
            RecordCustomerPaymentRequest {
                payment_id: format!("CHK-PAY-{i}"),
                invoice_id: inv_id,
                date: d(2026, 6, 13),
                amount: dec("65.00"),
                deposit_account: accounts::UNDEPOSITED_FUNDS.into(),
                reference: format!("Homeowner check #{i}"),
                sign_off: owner(),
                ..Default::default()
            },
        )
        .unwrap();
        payment_jes.push(pay.journal.entry.id);
    }

    let open_uf = list_undeposited_receipts(&ws, None).unwrap();
    assert_eq!(open_uf.len(), 3);

    // Import bank statement with ONE $195.00 mobile check deposit.
    let imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "checking.csv".into(),
            sign_convention: None,
            statement_id: Some("CHK-UF-2026-06".into()),
            period_start: Some(d(2026, 6, 1)),
            period_end: Some(d(2026, 6, 30)),
            opening_balance: Some(dec("1000.00")),
            closing_balance: Some(dec("1195.00")),
            raw_content: Some(
                "Date,Description,Amount\n06/15/2026,MOBILE CHECK DEPOSIT 3 ITEMS,195.00\n"
                    .into(),
            ),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();

    let dep_line_id = imp.line_ids[0].clone();
    let batch = match_undeposited_batch(
        &ws,
        MatchUndepositedBatchRequest {
            line_id: dep_line_id.clone(),
            receipt_journal_ids: payment_jes.clone(),
            undeposited_funds_account: accounts::UNDEPOSITED_FUNDS.into(),
            memo: "Friday mobile deposit (3 mowing checks)".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    assert_eq!(batch.total_amount, dec("195.00"));
    assert_eq!(batch.matched_receipt_journal_ids.len(), 3);
    assert!(list_undeposited_receipts(&ws, None).unwrap().is_empty());

    let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "1100").unwrap().balance, dec("1195.00"));
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "1120").unwrap().balance, dec("0.00"));

    // Verify unmatch + reversal restores the 3 undeposited receipts cleanly!
    let unm = unmatch_statement_line(
        &ws,
        UnmatchLineRequest {
            line_id: dep_line_id.clone(),
            reason: "Wrong deposit batch".into(),
            reverse_created_journal: true,
            reversal_date: Some(d(2026, 6, 15)),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(unm.reversed_journal_id.is_some());
    assert_eq!(list_undeposited_receipts(&ws, None).unwrap().len(), 3);

    // Re-match cleanly to prove unmatch is reversible without version conflicts!
    let rematch = match_undeposited_batch(
        &ws,
        MatchUndepositedBatchRequest {
            line_id: dep_line_id,
            receipt_journal_ids: payment_jes,
            undeposited_funds_account: accounts::UNDEPOSITED_FUNDS.into(),
            memo: "Confirmed mobile deposit".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(rematch.total_amount, dec("195.00"));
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
    assert!(rec.is_reconciled, "reconciles cleanly even after unmatch+reversal+rematch: {:?}", rec);
}

#[test]
fn multi_line_bank_splits_80_20_utility_and_loan_pi_plus_payee_rules_and_loc_reconciliation() {
    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp, "splits-rules-loc");

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-FARM".into(),
            date: d(2026, 6, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("20000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "2310".into(), amount: dec("50000.00"), side: Some("credit".into()) },
                OpeningBalanceLine { account: "2500".into(), amount: dec("120000.00"), side: Some("credit".into()) },
                OpeningBalanceLine { account: "1500".into(), amount: dec("150000.00"), side: Some("debit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Upsert deterministic payee rules (contains + regex) with DimensionTags!
    upsert_payee_rule(
        &ws,
        UpsertPayeeRuleRequest {
            rule_id: "RULE-OPPD".into(),
            pattern: "OPPD".into(),
            match_kind: PayeeMatchKind::Contains,
            target_account: "6350".into(),
            account_code_filter: Some("1100".into()),
            memo_template: Some("OPPD Farm Electricity".into()),
            dimensions: Some(
                DimensionTags::new()
                    .with_enterprise("Row Crops")
                    .with_tax_line_hint("Schedule F Line 30"),
            ),
            priority: 10,
            active: true,
            sign_off: owner(),
        },
    )
    .unwrap();
    upsert_payee_rule(
        &ws,
        UpsertPayeeRuleRequest {
            rule_id: "RULE-DEERE-LOAN".into(),
            pattern: r"JOHN\s+DEERE\s+FIN".into(),
            match_kind: PayeeMatchKind::Regex,
            target_account: "2500".into(),
            account_code_filter: None,
            memo_template: Some("Combine Loan P+I".into()),
            dimensions: Some(DimensionTags::new().with_enterprise("Corn")),
            priority: 20,
            active: true,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(list_payee_rules(&ws).unwrap().len(), 2);

    // Import Checking statement with OPPD $500 utility + John Deere Combine Loan $3,200 P+I + $4,000 LOC paydown.
    let chk_csv = "Posting Date,Description,Amount\n\
        06/10/2026,OPPD ELECTRIC UTILITY,-500.00\n\
        06/15/2026,JOHN DEERE FINANCIAL COMBINE,-3200.00\n\
        06/20/2026,FIRST NATIONAL LOC PAYDOWN,-4000.00\n";
    let imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "farm-chk.csv".into(),
            sign_convention: None,
            statement_id: Some("CHK-FARM-2026-06".into()),
            period_start: Some(d(2026, 6, 1)),
            period_end: Some(d(2026, 6, 30)),
            opening_balance: Some(dec("20000.00")),
            closing_balance: Some(dec("12300.00")),
            raw_content: Some(chk_csv.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();

    let suggestions = suggest_statement_categorizations(&ws, "1100").unwrap();
    assert_eq!(suggestions.len(), 2);
    assert!(suggestions.iter().any(|s| s.rule_id == "RULE-OPPD"
        && s.suggested_account.as_str() == "6350"
        && s.suggested_dimensions.as_ref().and_then(|d| d.enterprise.as_deref()) == Some("Row Crops")));
    assert!(suggestions.iter().any(|s| s.rule_id == "RULE-DEERE-LOAN"
        && s.suggested_account.as_str() == "2500"));

    // 80/20 Farm/Personal OPPD Utility split ($400 Expense 6350 + $100 Equity Owner's Draw 3300).
    let oppd_match = create_split_and_match_from_statement(
        &ws,
        CreateSplitFromLineRequest {
            line_id: imp.line_ids[0].clone(),
            splits: vec![
                BankSplitLineInput {
                    account_code: "6350".into(),
                    amount: dec("400.00"),
                    memo: "80% farm utility".into(),
                    dimensions: Some(
                        DimensionTags::new()
                            .with_enterprise("Row Crops")
                            .with_field_tract("North-80"),
                    ),
                },
                BankSplitLineInput {
                    account_code: "3300".into(),
                    amount: dec("100.00"),
                    memo: "20% personal farmhouse draw".into(),
                    dimensions: None,
                },
            ],
            memo: "OPPD June 80/20 split".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let oppd_je = find_existing_journal(&ws, &oppd_match.journal_entry_id)
        .unwrap()
        .unwrap();
    assert_eq!(oppd_je.entry.lines.len(), 3);
    assert_eq!(
        oppd_je.entry.lines[1]
            .dimensions
            .as_ref()
            .and_then(|d| d.field_tract.as_deref()),
        Some("North-80")
    );

    // Combine Loan P+I split ($2,450 Liability 2500 Principal + $750 Expense 6550 Interest).
    let loan_match = create_split_and_match_from_statement(
        &ws,
        CreateSplitFromLineRequest {
            line_id: imp.line_ids[1].clone(),
            splits: vec![
                BankSplitLineInput {
                    account_code: "2500".into(),
                    amount: dec("2450.00"),
                    memo: "Combine loan principal".into(),
                    dimensions: None,
                },
                BankSplitLineInput {
                    account_code: "6550".into(),
                    amount: dec("750.00"),
                    memo: "Combine loan interest".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn")),
                },
            ],
            memo: "John Deere Combine P+I".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // LOC paydown ($4,000 Liability 2310).
    let loc_match = create_split_and_match_from_statement(
        &ws,
        CreateSplitFromLineRequest {
            line_id: imp.line_ids[2].clone(),
            splits: vec![BankSplitLineInput {
                account_code: "2310".into(),
                amount: dec("4000.00"),
                memo: "Operating LOC paydown".into(),
                dimensions: None,
            }],
            memo: "LOC paydown".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "6350").unwrap().balance, dec("400.00"));
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "3300").unwrap().balance, dec("-100.00"));
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "2500").unwrap().balance, dec("117550.00"));
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "6550").unwrap().balance, dec("750.00"));
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "2310").unwrap().balance, dec("46000.00"));

    // Reconcile Operating LOC (2310) AND Combine Loan (2500) directly!
    let loc_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2310".into(),
            format: StatementFormat::Csv,
            source_label: "loc-2026-06.csv".into(),
            sign_convention: None,
            statement_id: Some("LOC-2026-06".into()),
            period_start: Some(d(2026, 6, 1)),
            period_end: Some(d(2026, 6, 30)),
            opening_balance: Some(dec("50000.00")),
            closing_balance: Some(dec("46000.00")),
            raw_content: Some("Date,Description,Amount\n06/20/2026,Principal Paydown,-4000.00\n".into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    match_statement_line(
        &ws,
        MatchLineRequest {
            line_id: loc_imp.line_ids[0].clone(),
            journal_entry_id: loc_match.journal_entry_id,
            sign_off: owner(),
        },
    )
    .unwrap();
    let loc_rec = complete_reconciliation(
        &ws,
        CompleteReconciliationRequest {
            utc_offset_minutes: None,
            reconciliation_id: "REC-LOC-2026-06".into(),
            account_code: "2310".into(),
            cutoff_date: d(2026, 6, 30),
            statement_opening: dec("50000.00"),
            statement_closing: dec("46000.00"),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(loc_rec.is_reconciled);
    assert_eq!(loc_rec.status, "reconciled_locked");

    let loan_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2500".into(),
            format: StatementFormat::Csv,
            source_label: "loan-2026-06.csv".into(),
            sign_convention: None,
            statement_id: Some("LOAN-2026-06".into()),
            period_start: Some(d(2026, 6, 1)),
            period_end: Some(d(2026, 6, 30)),
            opening_balance: Some(dec("120000.00")),
            closing_balance: Some(dec("117550.00")),
            raw_content: Some("Date,Description,Amount\n06/15/2026,Principal Payment,-2450.00\n".into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    match_statement_line(
        &ws,
        MatchLineRequest {
            line_id: loan_imp.line_ids[0].clone(),
            journal_entry_id: loan_match.journal_entry_id,
            sign_off: owner(),
        },
    )
    .unwrap();
    let loan_rec = complete_reconciliation(
        &ws,
        CompleteReconciliationRequest {
            utc_offset_minutes: None,
            reconciliation_id: "REC-LOAN-2026-06".into(),
            account_code: "2500".into(),
            cutoff_date: d(2026, 6, 30),
            statement_opening: dec("120000.00"),
            statement_closing: dec("117550.00"),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(loan_rec.is_reconciled);
    assert_eq!(loan_rec.status, "reconciled_locked");
}

#[test]
fn explicit_invert_signs_override_chase_cc_csv_and_qbo_ledgerbal_unblocks_month_close() {
    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp, "override-and-qbo-close");

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-QBO".into(),
            date: d(2026, 6, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("2000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "3000".into(), amount: dec("2000.00"), side: Some("credit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // 1. Checking QBO with <LEDGERBAL>1925.80 and NO manual opening/closing balances supplied.
    let qbo_chk = "<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>\
        <DTSTART>20260601<DTEND>20260630\
        <STMTTRN><TRNTYPE>CHECK<DTPOSTED>20260612<TRNAMT>-74.20<FITID>QBO-1<CHECKNUM>1042<NAME>SHELL DIESEL</STMTTRN>\
        </BANKTRANLIST><LEDGERBAL><BALAMT>1925.80<DTASOF>20260630</LEDGERBAL>\
        </STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";
    let qbo_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Ofx,
            source_label: "checking-june.qbo".into(),
            sign_convention: None,
            statement_id: Some("QBO-CHK-2026-06".into()),
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(qbo_chk.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(qbo_imp.statement_balance, Some(dec("1925.80")));
    create_and_match_from_statement(
        &ws,
        CreateFromLineRequest {
            line_id: qbo_imp.line_ids[0].clone(),
            category_account: accounts::FUEL_OIL_EXPENSE.into(),
            memo: "Diesel".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Month close MUST succeed using the automatically imported <LEDGERBAL> (no `missing_statement`!)
    let closed = crate::reports::close_month(
        &ws,
        crate::reports::CloseMonthRequest {
            year: 2026,
            month: 6,
            require_bank_reconciliation: true,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(closed.ledger_balanced);
    assert_eq!(closed.bank_reconciliations_verified.len(), 1);
    assert_eq!(
        closed.bank_reconciliations_verified[0].statement_closing,
        dec("1925.80")
    );

    // 2. Explicit `invert_signs: Some(true)` override on custom CSV into 2050 Credit Card (July).
    let custom_card_csv = "Transaction Date,Description,Amount\n07/05/2026,SHELL OIL,-85.00\n";
    let inv_imp = import_statement_with_options(
        &ws,
        ImportStatementOptionsRequest {
            account_code: "2050".into(),
            format: StatementFormat::Csv,
            source_label: "card-july.csv".into(),
            sign_convention: None,
            statement_id: Some("CARD-2026-07".into()),
            period_start: Some(d(2026, 7, 1)),
            period_end: Some(d(2026, 7, 31)),
            opening_balance: Some(dec("0.00")),
            closing_balance: Some(dec("85.00")),
            raw_content: Some(custom_card_csv.into()),
            lines: vec![],
            invert_signs: Some(true),
            csv_column_map: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(inv_imp.signs_inverted);
    let card_lines = list_statement_lines(&ws, "2050").unwrap();
    assert_eq!(card_lines[0].amount, dec("85.00"));
    create_and_match_from_statement(
        &ws,
        CreateFromLineRequest {
            line_id: card_lines[0].line_id.clone(),
            category_account: accounts::FUEL_OIL_EXPENSE.into(),
            memo: "July diesel".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let accts_jul = list_accounts(&ws, d(2026, 7, 31)).unwrap();
    assert_eq!(
        accts_jul.iter().find(|a| a.code.as_str() == "2050").unwrap().balance,
        dec("85.00")
    );
    assert_eq!(
        accts_jul.iter().find(|a| a.code.as_str() == "6400").unwrap().balance,
        dec("159.20")
    );

    // C9: Verify `filename` serde alias maps to `source_label` cleanly!
    let parsed: ImportStatementOptionsRequest = serde_json::from_value(serde_json::json!({
        "account_code": "1100",
        "format": "csv",
        "filename": "chase-2026-07.csv",
        "raw_content": "Date,Description,Amount\n07/01/2026,Test,-10.00\n"
    }))
    .unwrap();
    assert_eq!(parsed.source_label, "chase-2026-07.csv");
}

#[test]
fn paper_reconciled_check_turns_cleared_and_blocks_void_until_reopened() {
    use crate::checks::{
        CheckSplitLine, CheckStatus, VoidCheckRequest, WriteCheckRequest, list_checks,
        void_check, write_check,
    };

    let tmp = TempDir::new().unwrap();
    let ws = books(&tmp, "paper-check-lock");

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-PAPER-CHK".into(),
            date: d(2026, 6, 1),
            memo: "Opening checking balance".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("5000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("5000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    let chk = write_check(
        &ws,
        WriteCheckRequest {
            check_id: Some("CHK-PAPER-1".into()),
            check_number: Some("1051".into()),
            bank_account_code: "1100".into(),
            date: d(2026, 6, 12),
            payee_vendor_id: None,
            payee_name: "Heartland Seed Co.".into(),
            memo: "Seed corn delivery".into(),
            lines: vec![CheckSplitLine {
                account_code: accounts::OFFICE_SHOP_SUPPLIES.into(),
                amount: dec("1250.00"),
                memo: "Seed corn".into(),
                dimensions: None,
            }],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(chk.status, CheckStatus::Issued);

    paper_reconcile_toggle(
        &ws,
        PaperReconcileToggleRequest {
            account_code: "1100".into(),
            statement_date: d(2026, 6, 30),
            journal_entry_id: chk.journal_entry_id.clone(),
            cleared: Some(true),
            ending_balance: Some(dec("3750.00")),
            sign_off: owner(),
        },
    )
    .unwrap();
    let completed = paper_reconcile_complete(
        &ws,
        PaperReconcileCompleteRequest {
            utc_offset_minutes: None,
            reconciliation_id: Some("PAPER-JUN-2026".into()),
            account_code: "1100".into(),
            statement_date: d(2026, 6, 30),
            ending_balance: dec("3750.00"),
            opening_balance: None,
            cleared_entry_ids: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(completed.is_completed);
    let revisited = paper_reconcile_status(
        &ws,
        PaperReconcileStatusRequest {
            account_code: "1100".into(),
            statement_date: d(2026, 6, 30),
            ending_balance: None,
            opening_balance: Some(Decimal::ZERO),
        },
    )
    .unwrap();
    assert_eq!(revisited, completed);

    let cleared_list = list_checks(&ws).unwrap();
    assert_eq!(cleared_list.len(), 1);
    assert_eq!(cleared_list[0].status, CheckStatus::Cleared);
    assert_eq!(
        cleared_list[0].cleared_statement_line_id.as_deref(),
        Some("paper_reconciliation:PAPER-JUN-2026")
    );

    let void_err = void_check(
        &ws,
        VoidCheckRequest {
            check_id: chk.check_id.clone(),
            void_date: d(2026, 6, 30),
            reason: "Attempt void while paper reconciled".into(),
            sign_off: owner(),
        },
    )
    .unwrap_err();
    assert!(
        void_err.to_string().contains("paper reconciliation"),
        "unexpected void error: {void_err}"
    );

    paper_reconcile_reopen(
        &ws,
        PaperReconcileReopenRequest {
            reconciliation_id: "PAPER-JUN-2026".into(),
            reason: "Correcting June check".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let reopened_list = list_checks(&ws).unwrap();
    assert_eq!(reopened_list[0].status, CheckStatus::Issued);
    let voided = void_check(
        &ws,
        VoidCheckRequest {
            check_id: chk.check_id,
            void_date: d(2026, 6, 30),
            reason: "Void after reopening paper reconciliation".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(voided.status, CheckStatus::Voided);
}
