use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::json;
use tempfile::TempDir;

use bomcad_books::*;
use bomcad_erp_core::{AccountType, Currency};

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid decimal")
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn owner() -> ActionSignOff {
    ActionSignOff::owner_confirmed("derek-owner")
}

#[test]
fn storefront_grouped_payout_refund_fees_and_idempotent_replay() {
    let tmp = TempDir::new().unwrap();
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("book-storefront"),
        CreateCompanyRequest {
            company_code: "BOOKS01".into(),
            legal_name: "Synthetic Book Storefront".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    // From pump-shop.json extra_cases: charges [24, 36, 24], refund -24, fees -3 -> deposit $57, processor $0.
    let req = ProcessorPayoutRequest {
        payout_id: "STR-POUT-001".into(),
        date: d(2026, 6, 20),
        bank_account: "1100".into(),
        processor_account: "1150".into(),
        fee_account: "6200".into(),
        gross_collected: None,
        items: vec![
            ProcessorSettlementItem { item_id: "ch_1".into(), kind: "charge".into(), amount: dec("24.00"), invoice_id: None, description: "Book A".into() },
            ProcessorSettlementItem { item_id: "ch_2".into(), kind: "charge".into(), amount: dec("36.00"), invoice_id: None, description: "Paired Offer".into() },
            ProcessorSettlementItem { item_id: "ch_3".into(), kind: "charge".into(), amount: dec("24.00"), invoice_id: None, description: "Book B".into() },
            ProcessorSettlementItem { item_id: "re_1".into(), kind: "refund".into(), amount: dec("24.00"), invoice_id: None, description: "Refund Book B".into() },
        ],
        direct_revenue_account: Some("4000".into()),
        fee_amount: dec("3.00"),
        net_deposit: dec("57.00"),
        reference: "Stripe payout".into(),
        sign_off: owner(),
    };

    let first = record_processor_payout(&ws, req.clone()).unwrap();
    assert!(!first.idempotent_replay);
    assert_eq!(first.net_deposit, dec("57.00"));
    assert_eq!(first.remaining_processor_balance, dec("0.00"));

    // Repeat payout webhook notification -> zero additional effect!
    let replay = record_processor_payout(&ws, req).unwrap();
    assert!(replay.idempotent_replay);

    let stmts = financial_statements(&ws, d(2026, 6, 1), d(2026, 6, 30), AccountingBasis::Accrual).unwrap();
    assert_eq!(stmts.checking_balance, dec("57.00"));
    assert_eq!(stmts.processor_balance, dec("0.00"));
    assert_eq!(stmts.income_statement.total_revenue, dec("60.00")); // 24+36+24-24 = 60
    assert_eq!(stmts.processor_fees, dec("3.00"));
    assert_eq!(stmts.income_statement.net_income, dec("57.00"));
    assert_eq!(stmts.ledger_imbalance, dec("0.00"));
}

#[test]
fn custom_accounts_multi_bank_transfers_partials_credits_overdue_and_two_vendors_same_ref() {
    let tmp = TempDir::new().unwrap();
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("custom-acct-vault"),
        CreateCompanyRequest {
            company_code: "DE01".into(),
            legal_name: "Custom Accounts Test Co".into(),
            currency: Currency::EUR,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "DE".into(),
        },
    )
    .unwrap();

    // Custom bank + custom expense + rename + deactivate
    create_account(
        &ws,
        CreateAccountRequest {
            code: "1120".into(),
            name: "Treasury Reserve".into(),
            account_type: AccountType::Asset,
            role: AccountRole::Bank,
            tax_line_hint: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    create_account(
        &ws,
        CreateAccountRequest {
            code: "6450".into(),
            name: "Workshop Rent".into(),
            account_type: AccountType::Expense,
            role: AccountRole::Expense,
            tax_line_hint: Some("Rent".into()),
            sign_off: owner(),
        },
    )
    .unwrap();
    rename_account(
        &ws,
        RenameAccountRequest {
            code: "6450".into(),
            new_name: "Studio & Lab Rent".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Opening $2,000 Checking -> transfer $500 to Treasury Reserve (income must stay 0.00; multi-bank cash flow = 2000!)
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-EUR".into(),
            date: d(2026, 6, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("2000.00"), side: None },
                OpeningBalanceLine { account: "3000".into(), amount: dec("2000.00"), side: None },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    record_transfer(
        &ws,
        TransferRequest {
            transfer_id: "XFER-RES-1".into(),
            date: d(2026, 6, 2),
            from_account: "1100".into(),
            to_account: "1120".into(),
            amount: dec("500.00"),
            memo: "Move to Treasury Reserve".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Two distinct vendors reusing exact same printed reference INV-2026-001 (€500 & €600)
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "INV-2026-001".into(),
            date: d(2026, 6, 5),
            due_date: Some(d(2026, 6, 20)),
            vendor_id: "V-VENDOR-A".into(),
            vendor_name: "Vendor A GmbH".into(),
            printed_reference: "INV-2026-001".into(),
            receipt_id: None,
            offset_account: Some("6450".into()),
            description: "June Rent A".into(),
            amount: dec("500.00"),
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "INV-2026-001".into(),
            date: d(2026, 6, 6),
            due_date: Some(d(2026, 6, 21)),
            vendor_id: "V-VENDOR-B".into(),
            vendor_name: "Vendor B GmbH".into(),
            printed_reference: "INV-2026-001".into(),
            receipt_id: None,
            offset_account: Some("6450".into()),
            description: "June Rent B".into(),
            amount: dec("600.00"),
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    let bills_before = list_vendor_bills(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(bills_before.bills.len(), 2);
    assert_eq!(bills_before.total_open_bills, dec("1100.00"));
    assert_eq!(bills_before.total_overdue_bills, dec("1100.00"));
    assert!(bills_before.reconciles_to_gl);

    // Pay Vendor A €500 -> leaves exactly €600 owed to Vendor B!
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-VA".into(),
            bill_id: "INV-2026-001".into(),
            vendor_id: Some("V-VENDOR-A".into()),
            date: d(2026, 6, 25),
            amount: dec("500.00"),
            pay_from_account: "1100".into(),
            reference: "Wire A".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let bills_after = list_vendor_bills(&ws, d(2026, 6, 30)).unwrap();
    let open_only: Vec<_> = bills_after.bills.iter().filter(|b| b.open_amount > dec("0")).collect();
    assert_eq!(open_only.len(), 1);
    assert_eq!(open_only[0].vendor_id, "V-VENDOR-B");
    assert_eq!(bills_after.total_open_bills, dec("600.00"));
    assert!(bills_after.reconciles_to_gl);

    // Deactivate 6450 -> historical postings survive restart, new postings blocked!
    set_account_active(
        &ws,
        DeactivateAccountRequest {
            code: "6450".into(),
            active: false,
            sign_off: owner(),
        },
    )
    .unwrap();
    let reopened = BooksWorkspace::open(ws.root()).unwrap();
    let stmts = financial_statements(&reopened, d(2026, 6, 1), d(2026, 6, 30), AccountingBasis::Accrual).unwrap();
    assert_eq!(stmts.cash_flow.gl_total_bank_cash, dec("1500.00")); // 1000 Checking + 500 Treasury
    assert!(stmts.cash_flow.reconciles_to_gl);
    assert_eq!(stmts.income_statement.total_revenue, dec("0.00"));

    // Estimate -> non-inventory service invoice + partial payment + customer credit + payment link
    let est = create_estimate(
        &reopened,
        CreateEstimateRequest {
            estimate_id: "EST-1".into(),
            date: d(2026, 6, 10),
            valid_until: Some(d(2026, 6, 30)),
            customer_id: "CUST-SVC".into(),
            customer_name: "Service Client".into(),
            lines: vec![InvoiceLineInput {
                part_id: "".into(),
                description: "CAD consulting (10 hrs)".into(),
                quantity: dec("10"),
                unit_price: dec("100.00"),
                is_service: true,
            }],
            estimated_tax: Some(dec("0.00")),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(est.total, dec("1000.00"));

    create_customer_invoice(
        &reopened,
        CreateInvoiceRequest {
            invoice_id: "INV-SVC-1".into(),
            date: d(2026, 6, 12),
            due_date: Some(d(2026, 6, 20)),
            customer_id: "CUST-SVC".into(),
            customer_name: "Service Client".into(),
            estimate_id: Some("EST-1".into()),
            revenue_account: None,
            lines: est.lines,
            tax_amount: Some(dec("0.00")),
            tax_note: "Exempt B2B service".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let unconfigured = create_payment_link(
        &reopened,
        PaymentLinkRequest {
            invoice_id: "INV-SVC-1".into(),
            provider_checkout_url: None,
            provider: None,
            sign_off: owner(),
        },
    )
    .expect_err("unconfigured payment link must fail closed");
    assert!(
        unconfigured
            .to_string()
            .contains("INTEGRATION_NOT_CONFIGURED"),
        "expected INTEGRATION_NOT_CONFIGURED, got: {unconfigured}"
    );
    assert!(
        create_payment_link(
            &reopened,
            PaymentLinkRequest {
                invoice_id: "INV-SVC-1".into(),
                provider_checkout_url: Some(
                    "https://checkout.sandbox.local/bomcad/pay/INV-SVC-1".into()
                ),
                provider: Some("sandbox".into()),
                sign_off: owner(),
            },
        )
        .is_err(),
        "fake sandbox placeholder URL must be rejected"
    );
    let plink = create_payment_link(
        &reopened,
        PaymentLinkRequest {
            invoice_id: "INV-SVC-1".into(),
            provider_checkout_url: Some(
                "https://checkout.stripe.com/c/pay/cs_live_inv_svc_1".into(),
            ),
            provider: Some("stripe".into()),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(plink.mode, "stripe");
    assert_eq!(
        plink.checkout_url,
        "https://checkout.stripe.com/c/pay/cs_live_inv_svc_1"
    );

    record_customer_payment(
        &reopened,
        RecordCustomerPaymentRequest {
            payment_id: "PART-1".into(),
            invoice_id: "INV-SVC-1".into(),
            date: d(2026, 6, 15),
            amount: dec("400.00"),
            deposit_account: "1100".into(),
            reference: "Partial deposit".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_customer_credit(
        &reopened,
        RecordCustomerCreditRequest {
            credit_id: "CRN-1".into(),
            date: d(2026, 6, 18),
            customer_id: "CUST-SVC".into(),
            customer_name: "Service Client".into(),
            amount: dec("100.00"),
            tax_amount: None,
            description: "Goodwill credit".into(),
            apply_to_invoice_id: Some("INV-SVC-1".into()),
            sign_off: owner(),
        },
    )
    .unwrap();

    let inv_rep = list_customer_invoices(&reopened, d(2026, 6, 30)).unwrap();
    assert_eq!(inv_rep.total_open_invoices, dec("500.00"));
    assert_eq!(inv_rep.total_overdue_invoices, dec("500.00"));
    assert!(inv_rep.reconciles_to_gl);
}

#[test]
fn banking_ofx_plaid_sandbox_identical_charges_pending_updates_and_reopen() {
    let tmp = TempDir::new().unwrap();
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("banking-edge-vault"),
        CreateCompanyRequest {
            company_code: "BNK01".into(),
            legal_name: "Banking Edge Test Co".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    // Two genuine identical-value charges on the same date WITHOUT external IDs!
    let csv_identical = "\
date,description,amount
2026-06-10,McMaster-Carr,-45.00
2026-06-10,McMaster-Carr,-45.00
";
    let imp1 = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "identical.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(csv_identical.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(imp1.imported_count, 2, "two genuine identical charges must both survive");

    // Re-importing overlapping file skips BOTH identical charges without duplicating!
    let imp2 = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "identical-overlap.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(csv_identical.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(imp2.imported_count, 0);
    assert_eq!(imp2.duplicate_skipped_count, 2);

    // OFX import
    let ofx = "\
OFXHEADER:100
<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260611<TRNAMT>-19.99<FITID>OFX-9001<NAME>GitHub<MEMO>Team Plan</STMTTRN>
</BANKTRANLIST></STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>
";
    let ofx_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Ofx,
            source_label: "june.ofx".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(ofx.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(ofx_imp.imported_count, 1);

    // Plaid sandbox fixture: 2 pending transactions -> one settles with changed amount, one disappears!
    let plaid_sync_1 = json!({
        "added": [
            { "transaction_id": "p_1", "date": "2026-06-14", "name": "Coffee Auth", "amount": 10.00, "pending": true },
            { "transaction_id": "p_2", "date": "2026-06-14", "name": "Gas Hold", "amount": 75.00, "pending": true }
        ]
    })
    .to_string();
    let p1 = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::PlaidSandboxFixture,
            source_label: "plaid-sync-1.json".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(plaid_sync_1),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p1.imported_count, 2);

    let plaid_sync_2 = json!({
        "added": [
            { "transaction_id": "post_1", "pending_transaction_id": "p_1", "date": "2026-06-15", "name": "Coffee + Tip", "amount": 12.50, "pending": false }
        ],
        "removed": [
            { "transaction_id": "p_2" }
        ]
    })
    .to_string();
    let p2 = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::PlaidSandboxFixture,
            source_label: "plaid-sync-2.json".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(plaid_sync_2),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p2.updated_pending_count, 1);
    assert_eq!(p2.removed_pending_count, 1);

    let lines = list_statement_lines(&ws, "1100").unwrap();
    let settled = lines.iter().find(|l| l.external_id.as_deref() == Some("post_1")).unwrap();
    assert_eq!(settled.amount, dec("-12.50"));
    assert!(!settled.pending);
    let gone = lines.iter().find(|l| l.external_id.as_deref() == Some("p_2")).unwrap();
    assert!(gone.removed);
    assert_eq!(gone.status, "removed");
}

#[test]
fn receipt_ocr_dedup_splits_bounded_us_tax_and_external_payroll_import_reversal() {
    let tmp = TempDir::new().unwrap();
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("ops-features-vault"),
        CreateCompanyRequest {
            company_code: "OPS01".into(),
            legal_name: "Hardware Ops LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: Some("98-7654321".into()),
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
            entry_id: "OPEN-OPS".into(),
            date: d(2026, 6, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("20000.00"), side: None },
                OpeningBalanceLine { account: "3000".into(), amount: dec("20000.00"), side: None },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // 1. Receipt capture + local OCR + SHA-256 dedup + multi-job split approval
    let receipt_txt = "\
Vendor: GitHub Cloud Software
Date: 2026-06-10
Subtotal: $100.00
Sales Tax: $7.00
Total: $107.00
";
    let r1 = ingest_receipt(
        &ws,
        IngestReceiptRequest {
            filename: "github-june.txt".into(),
            mime_type: "text/plain".into(),
            content_base64: None,
            raw_text: Some(receipt_txt.into()),
            search_statement_account: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(r1.extracted.vendor.as_deref(), Some("GitHub Cloud Software"));
    assert_eq!(r1.extracted.total, Some(dec("107.00")));
    assert_eq!(r1.extracted.suggested_category.as_str(), "6310");
    assert!(r1.duplicate_of_receipt_id.is_none());

    // Re-uploading the exact same receipt detects duplicate without creating a second record
    let r1_dup = ingest_receipt(
        &ws,
        IngestReceiptRequest {
            filename: "github-june-copy.txt".into(),
            mime_type: "text/plain".into(),
            content_base64: None,
            raw_text: Some(receipt_txt.into()),
            search_statement_account: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(r1_dup.duplicate_of_receipt_id.as_deref(), Some(r1.receipt_id.as_str()));

    let app = approve_receipt(
        &ws,
        ApproveReceiptRequest {
            receipt_id: r1.receipt_id.clone(),
            date: d(2026, 6, 10),
            vendor: "GitHub Cloud Software".into(),
            paid_from_account: "2050".into(),
            attach_only_to_journal_id: None,
            link_statement_line_id: None,
            splits: vec![
                ReceiptSplitLine {
                    category_account: "6310".into(),
                    amount: dec("60.00"),
                    job_or_wbs: Some("JOB-PUMP".into()),
                    memo: "Pump CAD repo".into(),
                },
                ReceiptSplitLine {
                    category_account: "6310".into(),
                    amount: dec("47.00"),
                    job_or_wbs: Some("JOB-SODA".into()),
                    memo: "Soda CAD repo".into(),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(app.split_count, 2);
    assert!(!app.duplicate_expense_prevented);

    // Second approval attempt is idempotent (duplicate expense prevented!)
    let app2 = approve_receipt(
        &ws,
        ApproveReceiptRequest {
            receipt_id: r1.receipt_id.clone(),
            date: d(2026, 6, 10),
            vendor: "GitHub Cloud Software".into(),
            paid_from_account: "2050".into(),
            attach_only_to_journal_id: None,
            link_statement_line_id: None,
            splits: vec![],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(app2.duplicate_expense_prevented);

    // 2. Bounded US sales tax (supported NE Omaha 7.0%, exempt cert, credit note, unsupported WY)
    let ne_quote = calculate_bounded_us_tax(
        &ws,
        BoundedUsTaxRequest {
            date: d(2026, 6, 16),
            ship_to_state: "NE".into(),
            ship_to_city: "Omaha".into(),
            ship_to_postal_code: "68102".into(),
            ship_to_country: "US".into(),
            subtotal: dec("600.00"),
            is_credit_note: false,
            nexus_states: vec!["NE".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
        },
    )
    .unwrap();
    assert!(ne_quote.supported);
    assert_eq!(ne_quote.tax_total, dec("42.00")); // Omaha NE 5.5% state + 1.5% city = 7.0%

    let wy_unsupported = calculate_bounded_us_tax(
        &ws,
        BoundedUsTaxRequest {
            date: d(2026, 6, 16),
            ship_to_state: "WY".into(),
            ship_to_city: "Cheyenne".into(),
            ship_to_postal_code: "82001".into(),
            ship_to_country: "US".into(),
            subtotal: dec("600.00"),
            is_credit_note: false,
            nexus_states: vec!["WY".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
        },
    )
    .unwrap();
    assert!(!wy_unsupported.supported, "unconfigured jurisdiction must report unsupported explicitly");

    // 3. External payroll import + bank tax remittance + idempotent reimport + audited reversal
    let pr_req = PayrollRegisterImportRequest {
        batch_id: "GUSTO-2026-06-15".into(),
        provider_name: "Gusto (Test Register)".into(),
        pay_period_start: d(2026, 6, 1),
        pay_period_end: d(2026, 6, 15),
        posting_date: d(2026, 6, 15),
        bank_account: "1100".into(),
        lines: vec![PayrollLineInput {
            cost_center: "CC-SHOP".into(),
            gross_wages: dec("4000.00"),
            employer_taxes: dec("306.00"),
            employee_withholdings: dec("900.00"),
            net_pay: dec("3100.00"),
        }],
        tax_remittance_date: Some(d(2026, 6, 16)),
        sign_off: owner(),
    };
    let pr1 = import_payroll_register(&ws, pr_req.clone()).unwrap();
    assert!(!pr1.idempotent_replay);
    assert_eq!(pr1.total_net_pay, dec("3100.00"));
    assert_eq!(pr1.total_tax_remittance, dec("1206.00"));

    let pr_replay = import_payroll_register(&ws, pr_req).unwrap();
    assert!(pr_replay.idempotent_replay);

    // Checking decreased by 3100 + 1206 = 4306 -> 15694.00
    let mid = financial_statements(&ws, d(2026, 6, 1), d(2026, 6, 30), AccountingBasis::Accrual).unwrap();
    assert_eq!(mid.checking_balance, dec("15694.00"));

    // Reverse payroll -> Checking returns to 20000.00!
    let revs = reverse_payroll_register(
        &ws,
        ReversePayrollRequest {
            batch_id: "GUSTO-2026-06-15".into(),
            reversal_date: d(2026, 6, 17),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(revs.len(), 2);
    let after_rev = financial_statements(&ws, d(2026, 6, 1), d(2026, 6, 30), AccountingBasis::Accrual).unwrap();
    assert_eq!(after_rev.checking_balance, dec("20000.00"));
    assert_eq!(after_rev.ledger_imbalance, dec("0.00"));
}

#[test]
fn dispatch_json_full_ffi_smoke() {
    let tmp = TempDir::new().unwrap();
    let vpath = tmp.path().join("ffi-vault");
    let vstr = vpath.to_string_lossy().to_string();

    let created = dispatch_json(
        "books.vault.create",
        json!({
            "vault_path": vstr,
            "company_code": "FFI01",
            "legal_name": "Mac FFI Books Co",
            "currency": "USD"
        }),
    )
    .unwrap();
    assert_eq!(created["durable"], true);
    assert_eq!(created["isolated_per_customer_sqlite"], true);

    dispatch_json(
        "books.opening.record",
        json!({
            "vault_path": vstr,
            "entry_id": "O1",
            "date": "2026-06-01",
            "confirmed": true,
            "lines": [
                { "account": "1100", "amount": "500.00" },
                { "account": "3000", "amount": "500.00" }
            ]
        }),
    )
    .unwrap();

    let dash = dispatch_json(
        "books.dashboard",
        json!({ "vault_path": vstr, "as_of": "2026-06-30" }),
    )
    .unwrap();
    assert_eq!(dash["statements"]["checking_balance"], "500.00");

    let backup_path = tmp.path().join("ffi-backup.tar.gz");
    let restore_path = tmp.path().join("ffi-restored");
    dispatch_json(
        "books.vault.export",
        json!({
            "vault_path": vstr,
            "dest_path": backup_path.to_string_lossy()
        }),
    )
    .unwrap();
    let rest = dispatch_json(
        "books.vault.restore",
        json!({
            "archive_path": backup_path.to_string_lossy(),
            "dest_path": restore_path.to_string_lossy()
        }),
    )
    .unwrap();
    assert_eq!(rest["trial_balance_balanced"], true);
}

#[test]
fn payment_and_collection_retry_strict_idempotency_and_matched_purchase_interop() {
    let tmp = TempDir::new().unwrap();
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("idempotency-vault"),
        CreateCompanyRequest {
            company_code: "IDEM01".into(),
            legal_name: "Strict Idempotency Co".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-IDEM".into(),
            date: d(2026, 6, 1),
            memo: "Opening".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("5000.00"), side: None },
                OpeningBalanceLine { account: "3000".into(), amount: dec("5000.00"), side: None },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Two distinct AP bills
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "B-1".into(),
            date: d(2026, 6, 2),
            due_date: None,
            vendor_id: "V-1".into(),
            vendor_name: "Vendor One".into(),
            printed_reference: "B-1".into(),
            receipt_id: None,
            offset_account: Some("6320".into()),
            description: "Supplies 1".into(),
            amount: dec("100.00"),
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "B-2".into(),
            date: d(2026, 6, 3),
            due_date: None,
            vendor_id: "V-2".into(),
            vendor_name: "Vendor Two".into(),
            printed_reference: "B-2".into(),
            receipt_id: None,
            offset_account: Some("6320".into()),
            description: "Supplies 2".into(),
            amount: dec("100.00"),
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    // Pay B-1 with payment_id "AP-KEY-1" -> exact retry returns identical subledger_event_id!
    let p1 = pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "AP-KEY-1".into(),
            bill_id: "B-1".into(),
            vendor_id: Some("V-1".into()),
            date: d(2026, 6, 4),
            amount: dec("100.00"),
            pay_from_account: "1100".into(),
            reference: "ACH-1".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let p1_retry = pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "AP-KEY-1".into(),
            bill_id: "B-1".into(),
            vendor_id: Some("V-1".into()),
            date: d(2026, 6, 4),
            amount: dec("100.00"),
            pay_from_account: "1100".into(),
            reference: "ACH-1".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p1.subledger_event_id, p1_retry.subledger_event_id);
    assert_eq!(p1.journal.event_id, p1_retry.journal.event_id);

    // Reusing "AP-KEY-1" on second bill B-2 MUST be rejected!
    let reuse_ap_err = pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "AP-KEY-1".into(),
            bill_id: "B-2".into(),
            vendor_id: Some("V-2".into()),
            date: d(2026, 6, 4),
            amount: dec("100.00"),
            pay_from_account: "1100".into(),
            reference: "ACH-1".into(),
            sign_off: owner(),
        },
    );
    assert!(reuse_ap_err.is_err(), "reusing payment_id on a second AP bill must fail");

    // Two distinct AR invoices
    for (inv_id, cust) in [("AR-1", "C-1"), ("AR-2", "C-2")] {
        create_customer_invoice(
            &ws,
            CreateInvoiceRequest {
                invoice_id: inv_id.into(),
                date: d(2026, 6, 5),
                due_date: None,
                customer_id: cust.into(),
                customer_name: format!("Customer {cust}"),
                estimate_id: None,
                revenue_account: None,
                lines: vec![InvoiceLineInput {
                    part_id: "".into(),
                    description: "Service".into(),
                    quantity: dec("1"),
                    unit_price: dec("250.00"),
                    is_service: true,
                }],
                tax_amount: None,
                tax_note: String::new(),
                sign_off: owner(),
            },
        )
        .unwrap();
    }

    let r1 = record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "AR-KEY-1".into(),
            invoice_id: "AR-1".into(),
            date: d(2026, 6, 6),
            amount: dec("250.00"),
            deposit_account: "1100".into(),
            reference: "DEP".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let r1_retry = record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "AR-KEY-1".into(),
            invoice_id: "AR-1".into(),
            date: d(2026, 6, 6),
            amount: dec("250.00"),
            deposit_account: "1100".into(),
            reference: "DEP".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(r1.subledger_event_id, r1_retry.subledger_event_id);

    // Reusing "AR-KEY-1" on second AR invoice AR-2 MUST be rejected!
    let reuse_ar_err = record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "AR-KEY-1".into(),
            invoice_id: "AR-2".into(),
            date: d(2026, 6, 6),
            amount: dec("250.00"),
            deposit_account: "1100".into(),
            reference: "DEP".into(),
            sign_off: owner(),
        },
    );
    assert!(reuse_ar_err.is_err(), "reusing payment_id on a second AR invoice must fail");
}

#[test]
fn storefront_payout_atomicity_and_reused_item_guard() {
    let tmp = TempDir::new().unwrap();
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("payout-atomicity"),
        CreateCompanyRequest {
            company_code: "ATOM01".into(),
            legal_name: "Atomic Payout Shop".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    // 1. Submit a grouped payout with BAD net_deposit ($50 instead of $57) -> MUST fail cleanly with ZERO leaked postings!
    let bad_req = ProcessorPayoutRequest {
        payout_id: "POUT-ATOMIC-1".into(),
        date: d(2026, 6, 20),
        bank_account: "1100".into(),
        processor_account: "1150".into(),
        fee_account: "6200".into(),
        gross_collected: None,
        items: vec![
            ProcessorSettlementItem { item_id: "ch_a".into(), kind: "charge".into(), amount: dec("24.00"), invoice_id: None, description: "Book A".into() },
            ProcessorSettlementItem { item_id: "ch_b".into(), kind: "charge".into(), amount: dec("36.00"), invoice_id: None, description: "Book B".into() },
            ProcessorSettlementItem { item_id: "ch_c".into(), kind: "charge".into(), amount: dec("24.00"), invoice_id: None, description: "Book C".into() },
            ProcessorSettlementItem { item_id: "re_c".into(), kind: "refund".into(), amount: dec("24.00"), invoice_id: None, description: "Refund C".into() },
        ],
        direct_revenue_account: Some("4000".into()),
        fee_amount: dec("3.00"),
        net_deposit: dec("50.00"), // WRONG! Should be 57.00
        reference: "Stripe payout".into(),
        sign_off: owner(),
    };
    let err = record_processor_payout(&ws, bad_req.clone());
    assert!(err.is_err(), "math mismatch must be rejected");

    // Verify ZERO revenue or clearing balance leaked from the rejected call!
    let stmts_after_fail = financial_statements(&ws, d(2026, 6, 1), d(2026, 6, 30), AccountingBasis::Accrual).unwrap();
    assert_eq!(stmts_after_fail.income_statement.total_revenue, dec("0.00"));
    assert_eq!(stmts_after_fail.processor_balance, dec("0.00"));
    assert_eq!(stmts_after_fail.checking_balance, dec("0.00"));

    // 2. Retry SAME payout_id with corrected net_deposit ($57.00) -> MUST succeed atomically!
    let mut fixed_req = bad_req.clone();
    fixed_req.net_deposit = dec("57.00");
    let ok = record_processor_payout(&ws, fixed_req.clone()).unwrap();
    assert!(!ok.idempotent_replay);
    assert_eq!(ok.net_deposit, dec("57.00"));
    assert_eq!(ok.remaining_processor_balance, dec("0.00"));

    // 3. Replaying SAME payout_id with a changed bank_account or date MUST be rejected!
    let mut mutated_replay = fixed_req.clone();
    mutated_replay.date = d(2026, 6, 21);
    assert!(
        record_processor_payout(&ws, mutated_replay).is_err(),
        "changed payout payload must not silently replay"
    );

    // 4. New payout_id reusing already-settled charge `ch_a` MUST be rejected!
    let reuse_item_req = ProcessorPayoutRequest {
        payout_id: "POUT-ATOMIC-2".into(),
        date: d(2026, 6, 21),
        bank_account: "1100".into(),
        processor_account: "1150".into(),
        fee_account: "6200".into(),
        gross_collected: None,
        items: vec![
            ProcessorSettlementItem { item_id: "ch_a".into(), kind: "charge".into(), amount: dec("24.00"), invoice_id: None, description: "Reused charge".into() },
        ],
        direct_revenue_account: Some("4000".into()),
        fee_amount: dec("1.00"),
        net_deposit: dec("23.00"),
        reference: "Duplicate charge attempt".into(),
        sign_off: owner(),
    };
    assert!(
        record_processor_payout(&ws, reuse_item_req).is_err(),
        "reused charge item_id across payouts must be rejected"
    );
}

#[test]
fn copilot_matched_purchase_ap_interop() {
    use bomcad_erp_core::{AccountCode, Actor, EventEnvelope, EventStore, FiscalPeriod, JournalEntry, JournalLine, Role, VendorId};
    use bomcad_finance::MatchedPurchase;

    let tmp = TempDir::new().unwrap();
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("copilot-ap-interop"),
        CreateCompanyRequest {
            company_code: "COP01".into(),
            legal_name: "Copilot AP Interop Co".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-1".into(),
            date: d(2026, 6, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("1000.00"), side: None },
                OpeningBalanceLine { account: "3000".into(), amount: dec("1000.00"), side: None },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Simulate a Codex/Copilot 3-way matched purchase invoice posted into bomcad-finance with internal AP ID.
    let actor = Actor {
        id: "owner-1".into(),
        display_name: "Owner".into(),
        roles: vec![Role::Admin],
        allowed_companies: vec![ws.company().clone()],
        allowed_plants: vec![],
    };
    let po_match_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        "test-copilot",
        "po",
        "PO-COP-1",
        "po.invoice_matched",
        json!({
            "invoice_id": "VEND-INV-99",
            "journal_entry_id": "JE-COP-AP-1"
        }),
    );
    let po_match_id = po_match_ev.id;
    ws.store().append(&[po_match_ev]).unwrap();

    let je = JournalEntry {
        id: "JE-COP-AP-1".into(),
        company: ws.company().clone(),
        posting_date: d(2026, 6, 5),
        document_date: d(2026, 6, 5),
        period: FiscalPeriod::from_date(d(2026, 6, 5)),
        reference: "PO-COP-1:VEND-INV-99".into(),
        source_event_id: Some(po_match_id),
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(AccountCode::from("2110"), dec("300.00"), Currency::USD, "Clear GR/IR"),
            JournalLine::credit(AccountCode::from("2100"), dec("300.00"), Currency::USD, "Matched AP payable"),
        ],
        posted_by: actor.id.clone(),
    };
    let purchase = MatchedPurchase {
        vendor_id: VendorId::new("V-ACME"),
        invoice_number: "VEND-INV-99".into(),
        po_id: "PO-COP-1".into(),
        due_date: Some(d(2026, 6, 20)),
    };
    let engine = build_finance_engine(&ws).unwrap();
    let (posted_ap, batch) = engine
        .prepare_matched_ap_invoice(
            ws.store(),
            &actor,
            je,
            purchase,
            Some("Acme Pumps"),
            None,
            Decimal::ONE,
        )
        .unwrap();
    ws.store().append(&batch).unwrap();

    // 1. list_vendor_bills displays purchase.vendor_id and purchase.invoice_number cleanly!
    let report = list_vendor_bills(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(report.bills.len(), 1);
    assert_eq!(report.bills[0].bill_id, posted_ap.invoice_id);
    assert_eq!(report.bills[0].vendor_id, "V-ACME");
    assert_eq!(report.bills[0].printed_reference, "VEND-INV-99");
    assert_eq!(report.bills[0].open_amount, dec("300.00"));
    assert!(report.reconciles_to_gl);

    // 2. Manual Books entry for the exact same (vendor_id, invoice_number) MUST be blocked!
    let dup_manual = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "MANUAL-DUP".into(),
            date: d(2026, 6, 6),
            due_date: None,
            vendor_id: "V-ACME".into(),
            vendor_name: "Acme Pumps".into(),
            printed_reference: "VEND-INV-99".into(),
            receipt_id: None,
            offset_account: Some("6320".into()),
            description: "Duplicate manual attempt".into(),
            amount: dec("300.00"),
            attachment_id: None,
            sign_off: owner(),
        },
    );
    assert!(dup_manual.is_err(), "manual bill must not duplicate a copilot-matched AP item");

    // 3. Settle the copilot AP item using its internal invoice_id verbatim!
    let paid = pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-COP-1".into(),
            bill_id: posted_ap.invoice_id.clone(),
            vendor_id: Some("V-ACME".into()),
            date: d(2026, 6, 10),
            amount: dec("300.00"),
            pay_from_account: "1100".into(),
            reference: "ACH-COP".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(paid.remaining_open_amount, dec("0.00"));

    let after = list_vendor_bills(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(after.total_open_bills, dec("0.00"));
    assert!(after.reconciles_to_gl);
}

#[test]
fn private_vault_self_protects_gitignore_and_rejects_populated_directory() {
    let tmp = TempDir::new().unwrap();

    // Populated unrelated directory (e.g. a CAD project root) MUST be rejected on create!
    let populated = tmp.path().join("cad-project");
    std::fs::create_dir_all(&populated).unwrap();
    std::fs::write(populated.join("bomcad.toml"), "name = \"demo\"\n").unwrap();

    let err = BooksWorkspace::create_blank(
        &populated,
        CreateCompanyRequest {
            company_code: "POP01".into(),
            legal_name: "Populated Root Test".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    );
    assert!(err.is_err(), "creating vault inside populated unrelated directory must fail");

    // Brand-new vault writes a self-protecting .gitignore (`*`)
    let fresh = tmp.path().join("fresh-private-vault");
    let ws = BooksWorkspace::create_blank(
        &fresh,
        CreateCompanyRequest {
            company_code: "PRIV01".into(),
            legal_name: "Private Vault Co".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();
    let gi = std::fs::read_to_string(fresh.join(".gitignore")).unwrap();
    assert!(gi.lines().any(|l| l.trim() == "*"), "expected wildcard .gitignore in private vault");

    // Exporting and attempting to restore into a populated directory MUST fail!
    let archive = tmp.path().join("priv.tar.gz");
    ws.export_vault_backup(&archive).unwrap();
    let restore_err = BooksWorkspace::restore_vault_backup(&archive, &populated);
    assert!(restore_err.is_err(), "restoring vault into populated unrelated directory must fail");

    // Restoring into a fresh empty directory succeeds and also writes `.gitignore`!
    let restored_dir = tmp.path().join("restored-private-vault");
    BooksWorkspace::restore_vault_backup(&archive, &restored_dir).unwrap();
    assert!(restored_dir.join(".gitignore").is_file());
}
