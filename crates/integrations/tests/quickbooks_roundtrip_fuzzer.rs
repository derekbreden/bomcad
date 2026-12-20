//! Messy QuickBooks migration, CPA exit round-trip, multi-currency FX, payroll atomicity,
//! month-end close, and backup-restore verification tests plus randomized proptest fuzzer.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use bomcad_books::assets_loans::{
    DepreciationMethod, DepreciationTaxRegime, LoanKind, LoanRecord, PaymentFrequency,
    PostDepreciationRunV2Request, RegisterFixedAssetV2Request, amortization_schedule,
    preview_depreciation, register_fixed_asset,
};
use bomcad_books::builds_sales::list_customer_invoices;
use bomcad_books::export_zip::build_accountant_zip_bytes_extended;
use bomcad_books::purchasing::{
    PayBillV2Request, RecordBillV2Request, list_vendor_bills, pay_vendor_bill, record_vendor_bill,
};
use bomcad_books::reports::{CloseMonthRequest, close_month, financial_statements};
use bomcad_books::tax_payroll::{
    PayrollLineV2Input, PayrollRegisterImportV2Request, import_payroll_register,
};
use bomcad_books::types::{AccountingBasis, ActionSignOff};
use bomcad_books::verify::verify_tenant_db;
use bomcad_books::workspace::BooksWorkspace;
use bomcad_erp_core::{CompanyCode, Currency, EventFilter, EventStore, Role};
use bomcad_integrations::migrate::{
    QuickBooksFormat, QuickBooksImportOptions, QuickBooksImporter,
};
use bomcad_master::{BusinessProfile, MasterStore};
use bomcad_platform_db::{TenantDb, TenantRegistry};
use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};

fn dec(s: &str) -> Decimal {
    s.parse().expect("valid decimal")
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn owner() -> ActionSignOff {
    ActionSignOff {
        confirmed: true,
        actor_id: Some("owner-1".to_string()),
        display_name: Some("Shop Owner".to_string()),
        role: Some("admin".to_string()),
    }
}

fn sample_iif() -> &'static str {
    concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tAccounts Receivable\tAR\t1200\n",
        "ACCNT\tInventory Asset\tOCASSET\t1300\n",
        "ACCNT\tAccounts Payable\tAP\t2100\n",
        "ACCNT\tOwner Equity\tEQUITY\t3000\n",
        "ACCNT\tShop Sales\tINC\t4000\n",
        "ACCNT\tParts Expense\tEXP\t6100\n",
        "ACCNT\tShop Rent\tEXP\t6200\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1001\tGENERAL JOURNAL\t01/02/2026\tChecking\t\t25000.00\tOPEN-1\tOpening cash balance\n",
        "SPL\t1002\tGENERAL JOURNAL\t01/02/2026\tOwner Equity\t\t-25000.00\tOPEN-1\tOpening owner equity\n",
        "ENDTRNS\n",
        "TRNS\t1003\tBILL\t01/10/2026\tAccounts Payable\tQBP Distributors\t-1240.50\tBILL-441\tTubes and chains restock\n",
        "SPL\t1004\tBILL\t01/10/2026\tParts Expense\tQBP Distributors\t1240.50\tBILL-441\tTubes and chains restock\n",
        "ENDTRNS\n",
        "TRNS\t1005\tCHECK\t01/15/2026\tChecking\tMain Street Properties\t-1850.00\t1042\tJanuary shop rent\n",
        "SPL\t1006\tCHECK\t01/15/2026\tShop Rent\tMain Street Properties\t1850.00\t1042\tJanuary shop rent\n",
        "ENDTRNS\n",
        "TRNS\t1007\tINVOICE\t01/18/2026\tAccounts Receivable\tRiverside Courier Co\t640.00\tINV-201\tFleet tune-up and brake pads\n",
        "SPL\t1008\tINVOICE\t01/18/2026\tShop Sales\tRiverside Courier Co\t-640.00\tINV-201\tFleet tune-up and brake pads\n",
        "ENDTRNS\n",
        "TRNS\t1009\tPAYMENT\t01/22/2026\tChecking\tRiverside Courier Co\t640.00\tPMT-201\tPayment on INV-201\n",
        "SPL\t1010\tPAYMENT\t01/22/2026\tAccounts Receivable\tRiverside Courier Co\t-640.00\tPMT-201\tPayment on INV-201\n",
        "ENDTRNS\n",
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn unzip_all(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("valid zip");
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).expect("zip entry");
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).expect("read entry");
        out.insert(f.name().to_string(), buf);
    }
    out
}

fn assert_cpa_zip_manifest_valid(zip_bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let files = unzip_all(zip_bytes);
    let manifest_bytes = files
        .get("manifest.json")
        .expect("CPA ZIP must contain manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_slice(manifest_bytes).expect("valid manifest.json");
    let entries = manifest["files_sha256"]
        .as_object()
        .expect("manifest files_sha256 object");
    assert!(!entries.is_empty());
    for (name, expected_val) in entries {
        let expected_sha = expected_val.as_str().expect("sha256");
        let content = files
            .get(name)
            .unwrap_or_else(|| panic!("missing manifest file {name}"));
        assert_eq!(
            sha256_hex(content),
            expected_sha,
            "manifest hash mismatch for {name}"
        );
    }
    files
}

#[test]
fn quickbooks_sample_iif_roundtrip_verifies_cash_pnl_tax_hints_conflict_guard_and_atomicity() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).expect("open db"));
    let company = CompanyCode::new("US01");
    let opts = QuickBooksImportOptions {
        company: company.clone(),
        currency: Currency::USD,
        as_of_date: d(2026, 1, 31),
        actor_id: "owner-1".to_string(),
        format: QuickBooksFormat::Iif,
        commit: true,
        expected_tb: None,
        business_profile: None,
    };

    // 1. Commit sample IIF: balanced, tied out, INV-201 settled by PMT-201.
    let report =
        QuickBooksImporter::import_payload(sample_iif(), &db, &opts).expect("import iif");
    assert!(report.committed, "{report:?}");
    assert!(report.balanced, "{report:?}");
    assert!(report.tied_out_to_source, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.trial_balance_debits, dec("29370.50"));
    assert_eq!(report.trial_balance_credits, dec("29370.50"));

    // 2. Live verifier passes 7/7 checks AND reports matching $29,370.50 trial balance.
    let v1 = verify_tenant_db(&db, Some(&company)).expect("verify");
    assert!(v1.passed, "verify failed: {v1:?}");
    assert_eq!(v1.checks.len(), 8);
    let tb_check = v1.checks.iter().find(|c| c.id == "trial_balance").unwrap();
    assert!(
        tb_check.summary.contains("29,370.50"),
        "verify trial balance summary should match migrate: {}",
        tb_check.summary
    );

    // 3. INV-201 is paid ($0 open), BILL-441 is open ($1,240.50), Cash P&L includes $640 revenue.
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company.clone(),
        dir.path().join("attachments"),
        Some(BusinessProfile::SmbGeneral),
    )
    .expect("ws");
    let ar = list_customer_invoices(&ws, d(2026, 1, 31)).expect("ar");
    assert!(ar.reconciles_to_gl);
    assert_eq!(ar.total_open_invoices, Decimal::ZERO);
    let inv201 = ar
        .invoices
        .iter()
        .find(|i| i.invoice_id == "INV-201")
        .unwrap();
    assert_eq!(inv201.status, "paid");
    assert_eq!(inv201.amount_paid, dec("640.00"));
    assert_eq!(inv201.open_amount, Decimal::ZERO);

    let ap = list_vendor_bills(&ws, d(2026, 1, 31)).expect("ap");
    assert!(ap.reconciles_to_gl);
    assert_eq!(ap.total_open_bills, dec("1240.50"));

    let cash_stmts =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 1, 31), AccountingBasis::Cash)
            .expect("cash stmts");
    assert_eq!(cash_stmts.income_statement.total_revenue, dec("640.00"));
    assert_eq!(cash_stmts.income_statement.net_income, dec("-1210.00"));

    let accrual_stmts =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 1, 31), AccountingBasis::Accrual)
            .expect("accrual stmts");
    assert_eq!(accrual_stmts.income_statement.net_income, dec("-2450.50"));

    // 4. CPA ZIP manifest valid AND 6200 Shop Rent mapped to Schedule C Line 20b (Rent), never Line 10.
    let cpa = build_accountant_zip_bytes_extended(
        &ws,
        d(2026, 1, 1),
        d(2026, 1, 31),
        "smb_general",
        true,
    )
    .expect("cpa zip");
    let files = assert_cpa_zip_manifest_valid(&cpa.zip_bytes);
    let pnl_cash = String::from_utf8(files["01_profit_and_loss_cash.csv"].clone()).unwrap();
    assert!(
        pnl_cash.contains("Schedule C Line 20b (Rent — Business Property)"),
        "Shop Rent (6200) must map to Rent, not Commissions:\n{pnl_cash}"
    );
    assert!(!pnl_cash.contains("Commissions & Fees"));
    assert!(pnl_cash.contains("640.00"));

    // 5. Idempotent replay keeps audit digest identical, while modified Check 1042 fails closed.
    let replay =
        QuickBooksImporter::import_payload(sample_iif(), &db, &opts).expect("replay");
    assert!(replay.committed);
    assert_eq!(replay.journals_persisted, 0);
    let v2 = verify_tenant_db(&db, Some(&company)).expect("verify replay");
    assert_eq!(v1.audit_digest_sha256, v2.audit_digest_sha256);

    let modified_iif = sample_iif().replace("1850.00", "1950.00");
    let conflict =
        QuickBooksImporter::import_payload(&modified_iif, &db, &opts).expect("conflict");
    assert!(!conflict.committed, "modified re-import must fail closed");
    assert!(!conflict.tied_out_to_source);
    assert!(
        conflict
            .errors
            .iter()
            .any(|e| e.contains("Re-import conflict")),
        "expected conflict error: {:?}",
        conflict.errors
    );

    // 6. Actor-id edit changes audit digest AND fails event hash chain.
    db.with_writer_tx(|tx| {
        tx.execute("UPDATE events SET actor_id = 'mallory' WHERE seq = 1", [])?;
        Ok(())
    })
    .unwrap();
    let v_tampered = verify_tenant_db(&db, Some(&company)).expect("verify tampered");
    assert!(!v_tampered.passed, "actor_id tamper must fail verify");
    assert_ne!(v1.audit_digest_sha256, v_tampered.audit_digest_sha256);

    // 7. Simulated mid-import fault rolls back ALL accounts and journals atomically.
    let fault_dir = tempfile::tempdir().expect("fault dir");
    let fault_db =
        Arc::new(TenantDb::open(fault_dir.path().join("workspace.sqlite")).expect("open fault"));
    fault_db
        .with_writer_tx(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER fail_ar_inv BEFORE INSERT ON events
                 WHEN NEW.event_type = 'ar.invoice_posted'
                 BEGIN SELECT RAISE(ABORT, 'simulated write fault'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    let fault_err = QuickBooksImporter::import_payload(sample_iif(), &fault_db, &opts)
        .expect_err("simulated fault must abort commit");
    assert!(fault_err.to_string().contains("simulated write fault"));
    let remaining_events = fault_db.query(&EventFilter::default()).unwrap();
    assert_eq!(
        remaining_events.len(),
        0,
        "atomic rollback must leave zero partial events"
    );
    let remaining_accounts = fault_db
        .with_reader(|conn| {
            let exists: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='master_accounts')",
                [],
                |r| r.get(0),
            )?;
            if exists == 0 {
                return Ok(0i64);
            }
            MasterStore::list_accounts(conn, "US01", true).map(|a| a.len() as i64)
        })
        .unwrap();
    assert_eq!(
        remaining_accounts, 0,
        "atomic rollback must leave zero partial accounts"
    );
}

#[test]
fn multi_file_gl_plus_trial_balance_csv_ties_out_without_double_counting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).expect("open"));
    let co = CompanyCode::new("US01");
    let opts = QuickBooksImportOptions {
        company: co,
        currency: Currency::USD,
        as_of_date: d(2026, 1, 31),
        actor_id: "owner-1".to_string(),
        format: QuickBooksFormat::Auto,
        commit: true,
        expected_tb: None,
        business_profile: None,
    };

    let coa_csv =
        "Account,Type,AccNum\nChecking,Bank,1100\nOwner Equity,Equity,3000\nShop Rent,Expense,6200\n";
    let gl_csv = "Date,Transaction Type,Num,Name,Memo/Description,Account,Debit,Credit\n\
01/02/2026,Journal Entry,OPEN-1,,Opening cash,Checking,25000.00,\n\
01/02/2026,Journal Entry,OPEN-1,,Opening equity,Owner Equity,,25000.00\n\
01/15/2026,Check,1042,Landlord,Jan rent,Shop Rent,1850.00,\n\
01/15/2026,Check,1042,Landlord,Jan rent,Checking,,1850.00\n";
    let tb_csv = "Account,Debit,Credit\n\
Checking,23150.00,\n\
Shop Rent,1850.00,\n\
Owner Equity,,25000.00\n\
TOTAL,25000.00,25000.00\n";

    let mut files = BTreeMap::new();
    files.insert("coa.csv".to_string(), coa_csv.to_string());
    files.insert("gl.csv".to_string(), gl_csv.to_string());
    files.insert("trial_balance.csv".to_string(), tb_csv.to_string());

    let report = QuickBooksImporter::import_files_map(&files, &db, &opts).expect("bundle");
    assert!(report.committed, "{report:?}");
    assert!(report.tied_out_to_source, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    let checking = report
        .trial_balance_lines
        .iter()
        .find(|l| l.account_code == "1100")
        .unwrap();
    assert_eq!(
        checking.net_debit_minus_credit,
        dec("23150.00"),
        "trial_balance.csv must not double-count GL checking"
    );
}

#[test]
fn eur_vendor_bill_revalues_settles_with_exact_fx_loss_and_passes_verify() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).expect("open"));
    let company = CompanyCode::new("US01");
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company.clone(),
        dir.path().join("attachments"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .expect("ws");

    // Reject EUR bill missing fx_rate_to_functional.
    let missing_fx = record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "EUR-NO-FX".into(),
            date: d(2026, 1, 10),
            due_date: Some(d(2026, 2, 10)),
            vendor_id: "V-EURO".into(),
            vendor_name: "Munich Valve GmbH".into(),
            printed_reference: "MV-001".into(),
            receipt_id: None,
            offset_account: None,
            description: "Precision brass valves".into(),
            amount: Some(dec("100.00")),
            currency: Some(Currency::EUR),
            fx_rate_to_functional: None,
            lines: Vec::new(),
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: owner(),
        },
    );
    assert!(
        missing_fx.is_err(),
        "foreign currency without FX rate must fail closed"
    );

    // Record €100 bill at 1.10 -> $110.00 functional AP.
    let bill = record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "EUR-100".into(),
            date: d(2026, 1, 10),
            due_date: Some(d(2026, 2, 10)),
            vendor_id: "V-EURO".into(),
            vendor_name: "Munich Valve GmbH".into(),
            printed_reference: "MV-100".into(),
            receipt_id: None,
            offset_account: None,
            description: "Precision brass valves".into(),
            amount: Some(dec("100.00")),
            currency: Some(Currency::EUR),
            fx_rate_to_functional: Some(dec("1.10")),
            lines: Vec::new(),
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .expect("record EUR bill");
    assert_eq!(bill.currency, Some(Currency::EUR));
    assert_eq!(bill.functional_amount, Some(dec("110.00")));

    let ap_open = list_vendor_bills(&ws, d(2026, 1, 31)).expect("ap open");
    assert!(ap_open.reconciles_to_gl, "AP subledger must tie to GL $110.00");
    assert_eq!(ap_open.total_open_bills, dec("110.00"));
    assert_eq!(ap_open.gl_ap_balance, dec("110.00"));

    // Month-end revaluation at 1.12 -> $2.00 unrealized loss, AP carrying balance $112.00.
    let engine = bomcad_books::accounts::build_finance_engine(&ws).expect("engine");
    let admin = bomcad_erp_core::Actor {
        id: "owner-1".into(),
        display_name: "Owner".into(),
        roles: vec![Role::Admin],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let mut fx_table = bomcad_erp_core::FxTable::new();
    fx_table
        .add_rate(Currency::EUR, Currency::USD, dec("1.12"), d(2026, 1, 31), "ECB")
        .unwrap();
    let reval = engine
        .revalue_foreign_balances(&*db, &admin, &company, d(2026, 1, 31), &fx_table, false)
        .expect("reval");
    assert_eq!(reval.net_unrealized_gain_loss, dec("-2.00"));

    let ap_reval = list_vendor_bills(&ws, d(2026, 1, 31)).expect("ap reval");
    assert!(
        ap_reval.reconciles_to_gl,
        "revalued AP ({}) must still tie to GL ({})",
        ap_reval.total_open_bills,
        ap_reval.gl_ap_balance
    );
    assert_eq!(ap_reval.gl_ap_balance, dec("112.00"));

    // Settle €100 at 1.12 -> clears AP to $0.00 and leaves exact cumulative $2.00 FX loss.
    let paid = pay_vendor_bill(
        &ws,
        PayBillV2Request {
            payment_id: "PAY-EUR-100".into(),
            bill_id: "EUR-100".into(),
            vendor_id: Some("V-EURO".into()),
            date: d(2026, 2, 5),
            amount: dec("100.00"),
            currency: Some(Currency::EUR),
            fx_rate_to_functional: Some(dec("1.12")),
            pay_from_account: "1100".into(),
            reference: "WIRE-EUR-100".into(),
            payment_method: Some("wire".into()),
            issue_check: false,
            check_number: None,
            sign_off: owner(),
        },
    )
    .expect("pay EUR bill");
    assert_eq!(paid.remaining_open_amount, Decimal::ZERO);
    assert_eq!(paid.remaining_open_functional_amount, Decimal::ZERO);
    assert_eq!(paid.realized_fx_gain_loss, dec("-2.00"));

    let v = verify_tenant_db(&db, Some(&company)).expect("verify");
    assert!(v.passed, "verify failed after EUR cycle: {v:?}");
}

#[test]
fn payroll_closed_remittance_is_atomic_loan_month_end_keeps_5_payments_and_restore_checks_attachments()
{
    // 1. Atomic payroll import + modified batch rejection.
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).expect("open"));
    let co = CompanyCode::new("US01");
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        co,
        dir.path().join("attachments"),
        Some(BusinessProfile::AgFarm),
    )
    .expect("ws");

    // Close February 2026 first.
    close_month(
        &ws,
        CloseMonthRequest {
            year: 2026,
            month: 2,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner(),
        },
    )
    .expect("close Feb");

    let closed_err = import_payroll_register(
        &ws,
        PayrollRegisterImportV2Request {
            batch_id: "PR-2026-01".into(),
            provider_name: "Gusto".into(),
            pay_period_start: d(2026, 1, 1),
            pay_period_end: d(2026, 1, 31),
            posting_date: d(2026, 1, 31),
            bank_account: "1100".into(),
            tax_remittance_date: Some(d(2026, 2, 2)),
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            lines: vec![PayrollLineV2Input {
                cost_center: "ORCHARD".into(),
                gross_wages: dec("1000.00"),
                employer_taxes: dec("76.50"),
                employee_withholdings: dec("150.00"),
                net_pay: dec("850.00"),
                is_h2a_exempt: false,
                h2a_exempt_wages: None,
                enterprise_tag: Some("Orchard".into()),
            }],
            sign_off: owner(),
        },
    )
    .expect_err("closed remittance date must fail whole batch");
    assert!(
        closed_err.to_string().to_ascii_lowercase().contains("closed"),
        "expected closed period error: {closed_err}"
    );
    let payroll_journals = db
        .query(&EventFilter {
            event_type: Some("journal.posted".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        payroll_journals.is_empty(),
        "failed payroll import must leave zero wage journals"
    );

    // Valid January payroll with Jan 31 remittance succeeds, then modified batch fails closed.
    let ok_pr = import_payroll_register(
        &ws,
        PayrollRegisterImportV2Request {
            batch_id: "PR-2026-01-OK".into(),
            provider_name: "Gusto".into(),
            pay_period_start: d(2026, 1, 1),
            pay_period_end: d(2026, 1, 31),
            posting_date: d(2026, 1, 31),
            bank_account: "1100".into(),
            tax_remittance_date: Some(d(2026, 1, 31)),
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            lines: vec![PayrollLineV2Input {
                cost_center: "ORCHARD".into(),
                gross_wages: dec("1000.00"),
                employer_taxes: dec("76.50"),
                employee_withholdings: dec("150.00"),
                net_pay: dec("850.00"),
                is_h2a_exempt: false,
                h2a_exempt_wages: None,
                enterprise_tag: Some("Orchard".into()),
            }],
            sign_off: owner(),
        },
    )
    .expect("valid payroll");
    assert_eq!(ok_pr.total_gross_wages, dec("1000.00"));

    let modified_pr = import_payroll_register(
        &ws,
        PayrollRegisterImportV2Request {
            batch_id: "PR-2026-01-OK".into(),
            provider_name: "Gusto".into(),
            pay_period_start: d(2026, 1, 1),
            pay_period_end: d(2026, 1, 31),
            posting_date: d(2026, 1, 31),
            bank_account: "1100".into(),
            tax_remittance_date: Some(d(2026, 1, 31)),
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            lines: vec![PayrollLineV2Input {
                cost_center: "ORCHARD".into(),
                gross_wages: dec("1100.00"),
                employer_taxes: dec("84.15"),
                employee_withholdings: dec("165.00"),
                net_pay: dec("935.00"),
                is_h2a_exempt: false,
                h2a_exempt_wages: None,
                enterprise_tag: Some("Orchard".into()),
            }],
            sign_off: owner(),
        },
    );
    assert!(
        modified_pr.is_err(),
        "modified payroll batch_id must fail closed"
    );

    // 2. Month-end loan maturity Jan 31 -> Jun 30 produces 5 monthly payments, not 4.
    let loan = LoanRecord {
        loan_id: "LOAN-SPRAYER".into(),
        loan_kind: LoanKind::TermLoan,
        lender_name: "AgCredit".into(),
        liability_account: bomcad_erp_core::AccountCode::new("2500"),
        original_principal: dec("40000.00"),
        credit_limit: None,
        apr_percent: dec("7.25"),
        origination_date: d(2026, 1, 31),
        maturity_date: d(2026, 6, 30),
        payment_frequency: PaymentFrequency::Monthly,
        term_periods: None,
        current_principal_balance: dec("40000.00"),
        total_drawn: Decimal::ZERO,
        total_principal_paid: Decimal::ZERO,
        total_interest_paid: Decimal::ZERO,
        accrued_unpaid_interest: Decimal::ZERO,
        last_activity_date: None,
        origination_journal_id: None,
        enterprise_tag: None,
        is_mortgage: Some(false),
        notes: String::new(),
        status: "active".into(),
    };
    let rows = amortization_schedule(&loan).expect("amort");
    assert_eq!(
        rows.len(),
        5,
        "Jan 31 -> Jun 30 monthly loan must have 5 payments"
    );
    assert_eq!(rows.last().unwrap().due_date, d(2026, 6, 30));
    assert_eq!(rows.last().unwrap().ending_balance, Decimal::ZERO);

    // 3. Bonus depreciation uses acquisition_date when distinct from in_service_date.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetV2Request {
            asset_id: "FA-SPRAYER-PRE".into(),
            name: "Orchard Sprayer (Acquired 2024)".into(),
            category: "equipment".into(),
            in_service_date: d(2026, 2, 1),
            acquisition_date: Some(d(2024, 12, 15)),
            cost_basis: dec("40000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs5,
            useful_life_months: None,
            section_179_election: None,
            bonus_depreciation_elected: true,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: bomcad_books::assets_loans::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: Some(DepreciationTaxRegime::Obbba2025),
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .expect("register asset");
    let sched = preview_depreciation(
        &ws,
        &PostDepreciationRunV2Request {
            run_id: "DEP-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["FA-SPRAYER-PRE".into()],
            business_income_limit: None,
            tax_regime: Some(DepreciationTaxRegime::Obbba2025),
            sign_off: owner(),
        },
    )
    .expect("preview");
    // Acquired in Dec 2024 (before Jan 19, 2025 OBBBA cutoff) and placed in service in 2026 ->
    // falls back to 2026 placed-in-service TCJA phase-down rate (20% = $8,000), neither 2024's 60% nor 100% OBBBA.
    assert_eq!(sched.lines[0].bonus_depreciation_amount, dec("8000.00"));

    // 4. Read-only attachments directory causes in-place restore to fail closed without touching DB.
    let reg_dir = tempfile::tempdir().expect("reg dir");
    let reg = TenantRegistry::open(reg_dir.path()).expect("registry");
    let _tdb = reg.create_tenant("orchard", Some("ag_farm")).expect("create");
    let att_dir = reg.tenant_dir("orchard").unwrap().join("attachments");
    std::fs::create_dir_all(&att_dir).unwrap();
    std::fs::write(
        att_dir.join("statement.csv"),
        b"Date,Amount\n2026-01-01,100.00\n",
    )
    .unwrap();
    let backup_path = reg_dir.path().join("orchard.tar.gz");
    reg.backup_tenant("orchard", &backup_path).expect("backup");
    let archive_bytes = std::fs::read(&backup_path).unwrap();

    std::fs::set_permissions(&att_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let restore_res = reg.restore_tenant_in_place("orchard", &archive_bytes);
    std::fs::set_permissions(&att_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        restore_res.is_err(),
        "in-place restore must fail closed when attachments cannot be written"
    );
}

#[derive(Debug, Clone)]
struct FuzzDoc {
    is_invoice: bool,
    cents: u32,
    pay_pct: u8,
}

fn fuzz_doc_strategy() -> impl Strategy<Value = FuzzDoc> {
    (
        any::<bool>(),
        500u32..=250_000u32,
        prop_oneof![Just(0u8), Just(50u8), Just(100u8)],
    )
        .prop_map(|(is_invoice, cents, pay_pct)| FuzzDoc {
            is_invoice,
            cents,
            pay_pct,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn random_quickbooks_iif_books_roundtrip_and_cpa_exit_always_tie_out(
        docs in prop::collection::vec(fuzz_doc_strategy(), 1..=8),
        corrupt_penny in any::<bool>(),
    ) {
        let mut iif = String::from(
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
             ACCNT\tChecking\tBANK\t1100\n\
             ACCNT\tAccounts Receivable\tAR\t1200\n\
             ACCNT\tAccounts Payable\tAP\t2100\n\
             ACCNT\tOwner Equity\tEQUITY\t3000\n\
             ACCNT\tShop Sales\tINC\t4000\n\
             ACCNT\tParts Expense\tEXP\t6100\n\
             !TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n\
             !SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n\
             !ENDTRNS\n\
             TRNS\t1\tGENERAL JOURNAL\t01/02/2026\tChecking\t\t50000.00\tOPEN-1\tOpening\n\
             SPL\t2\tGENERAL JOURNAL\t01/02/2026\tOwner Equity\t\t-50000.00\tOPEN-1\tOpening\n\
             ENDTRNS\n"
        );

        let mut next_id = 10u32;
        let mut expected_open_ar = Decimal::ZERO;
        let mut expected_open_ap = Decimal::ZERO;

        for (idx, doc) in docs.iter().enumerate() {
            let amt = Decimal::new(i64::from(doc.cents), 2);
            let pay_cents = match doc.pay_pct {
                0 => 0,
                50 => doc.cents / 2,
                _ => doc.cents,
            };
            let pay_amt = Decimal::new(i64::from(pay_cents), 2);
            let day = 3 + (idx as u32 % 20);

            if doc.is_invoice {
                let doc_num = format!("INV-{}", 100 + idx);
                let party = format!("Customer {}", idx + 1);
                let split_amt = if corrupt_penny && idx == 0 {
                    amt + dec("0.01")
                } else {
                    amt
                };
                iif.push_str(&format!(
                    "TRNS\t{}\tINVOICE\t01/{:02}/2026\tAccounts Receivable\t{party}\t{amt}\t{doc_num}\tSale {doc_num}\n\
                     SPL\t{}\tINVOICE\t01/{:02}/2026\tShop Sales\t{party}\t-{split_amt}\t{doc_num}\tSale {doc_num}\n\
                     ENDTRNS\n",
                    next_id, day, next_id + 1, day
                ));
                next_id += 2;
                expected_open_ar += amt;

                if pay_cents > 0 {
                    let pmt_num = format!("PMT-{}", 100 + idx);
                    iif.push_str(&format!(
                        "TRNS\t{}\tPAYMENT\t01/{:02}/2026\tChecking\t{party}\t{pay_amt}\t{pmt_num}\tPayment for {doc_num}\n\
                         SPL\t{}\tPAYMENT\t01/{:02}/2026\tAccounts Receivable\t{party}\t-{pay_amt}\t{pmt_num}\tPayment for {doc_num}\n\
                         ENDTRNS\n",
                        next_id, day + 1, next_id + 1, day + 1
                    ));
                    next_id += 2;
                    expected_open_ar -= pay_amt;
                }
            } else {
                let doc_num = format!("BILL-{}", 100 + idx);
                let party = format!("Vendor {}", idx + 1);
                let split_amt = if corrupt_penny && idx == 0 {
                    amt + dec("0.01")
                } else {
                    amt
                };
                iif.push_str(&format!(
                    "TRNS\t{}\tBILL\t01/{:02}/2026\tAccounts Payable\t{party}\t-{amt}\t{doc_num}\tBill {doc_num}\n\
                     SPL\t{}\tBILL\t01/{:02}/2026\tParts Expense\t{party}\t{split_amt}\t{doc_num}\tBill {doc_num}\n\
                     ENDTRNS\n",
                    next_id, day, next_id + 1, day
                ));
                next_id += 2;
                expected_open_ap += amt;

                if pay_cents > 0 {
                    let pmt_num = format!("BCHK-{}", 100 + idx);
                    iif.push_str(&format!(
                        "TRNS\t{}\tBILLPMT\t01/{:02}/2026\tChecking\t{party}\t-{pay_amt}\t{pmt_num}\tPay {doc_num}\n\
                         SPL\t{}\tBILLPMT\t01/{:02}/2026\tAccounts Payable\t{party}\t{pay_amt}\t{pmt_num}\tPay {doc_num}\n\
                         ENDTRNS\n",
                        next_id, day + 1, next_id + 1, day + 1
                    ));
                    next_id += 2;
                    expected_open_ap -= pay_amt;
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("US01");
        let opts = QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            as_of_date: d(2026, 1, 31),
            actor_id: "fuzzer".to_string(),
            format: QuickBooksFormat::Iif,
            commit: true,
            expected_tb: None,
            business_profile: None,
        };

        let report = QuickBooksImporter::import_payload(&iif, &db, &opts).unwrap();
        if corrupt_penny {
            prop_assert!(!report.committed);
            prop_assert!(!report.balanced);
            prop_assert_eq!(db.query(&EventFilter::default()).unwrap().len(), 0);
        } else {
            prop_assert!(report.committed, "report={:?}", report);
            prop_assert!(report.balanced);
            prop_assert!(report.tied_out_to_source);
            let verified = verify_tenant_db(&db, Some(&company)).unwrap();
            prop_assert!(verified.passed, "verify={:?}", verified);

            let ws = BooksWorkspace::open_on_tenant_db(
                Arc::clone(&db),
                company,
                dir.path().join("attachments"),
                Some(BusinessProfile::SmbGeneral),
            )
            .unwrap();
            let ar = list_customer_invoices(&ws, d(2026, 1, 31)).unwrap();
            prop_assert!(ar.reconciles_to_gl);
            prop_assert_eq!(ar.total_open_invoices, expected_open_ar);
            let ap = list_vendor_bills(&ws, d(2026, 1, 31)).unwrap();
            prop_assert!(ap.reconciles_to_gl);
            prop_assert_eq!(ap.total_open_bills, expected_open_ap);

            let cpa = build_accountant_zip_bytes_extended(
                &ws,
                d(2026, 1, 1),
                d(2026, 1, 31),
                "smb_general",
                false,
            )
            .unwrap();
            let _ = assert_cpa_zip_manifest_valid(&cpa.zip_bytes);
        }
    }
}

#[test]
fn advisor_hardening_cpa_gate_dates_qbo_eur_readonly_idem_banking_and_tax() {
    use bomcad_books::banking::{ImportStatementRequest, StatementFormat, import_statement};
    use bomcad_books::export_zip::export_quickbooks_iif;
    use bomcad_books::tax_payroll::{BoundedUsTaxV2Request, calculate_bounded_us_tax};
    use bomcad_platform_db::{HttpIdempotencyClaim, HttpIdempotencyScope};

    let dir = tempfile::tempdir().unwrap();
    let company = CompanyCode::new("US01");

    // 1. Two-digit year `1/15/26` parses to 2026-01-15 (never 0026-01-15) and preserves 2026 rent.
    let short_date_iif = sample_iif().replace("01/15/2026", "1/15/26");
    let db_dates = Arc::new(TenantDb::open(dir.path().join("dates.sqlite")).unwrap());
    let rep_dates = QuickBooksImporter::import_payload(
        &short_date_iif,
        &db_dates,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_dates.committed && rep_dates.balanced);
    let ws_dates = BooksWorkspace::open_read_only(Arc::clone(&db_dates), company.clone()).unwrap();
    let stmts = financial_statements(&ws_dates, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
        .unwrap();
    assert_eq!(stmts.income_statement.net_income, dec("-1210.00"));

    // 2. Read-only open preserves an active HTTP idempotency claim; tampered DB blocks CPA & IIF export.
    let scope = HttpIdempotencyScope {
        actor_id: "owner-1".into(),
        method: "POST".into(),
        path_query: "/api/tenants/dates/books".into(),
        key: "idem-live-1".into(),
    };
    assert_eq!(
        db_dates.begin_http_idempotency(&scope, "req-hash-1").unwrap(),
        HttpIdempotencyClaim::Acquired
    );
    let db_ro = Arc::new(TenantDb::open_read_only(dir.path().join("dates.sqlite")).unwrap());
    assert!(verify_tenant_db(&db_ro, Some(&company)).unwrap().passed);
    assert_eq!(
        db_dates.begin_http_idempotency(&scope, "req-hash-1").unwrap(),
        HttpIdempotencyClaim::InFlight
    );

    db_dates
        .with_writer_tx(|tx| {
            tx.execute(
                "UPDATE events SET payload_json = REPLACE(payload_json, '1850.00', '1950.00') WHERE seq = 3",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(!verify_tenant_db(&db_dates, Some(&company)).unwrap().passed);
    assert!(
        build_accountant_zip_bytes_extended(
            &ws_dates,
            d(2026, 1, 1),
            d(2026, 12, 31),
            "smb_general",
            false,
        )
        .is_err()
    );
    assert!(export_quickbooks_iif(&ws_dates, None, None).is_err());

    // 3. QBO JSON mixed-currency EUR 1,000 @ 1.10 + USD 500 books $1,600 AP and preserves EUR exposure.
    let mixed_qbo = r#"{
      "Account": [
        {"Id":"1","Name":"Accounts Payable","AccountType":"Accounts Payable","AcctNum":"2100"},
        {"Id":"2","Name":"Parts Expense","AccountType":"Expense","AcctNum":"6100"}
      ],
      "Vendor": [
        {"Id":"V1","DisplayName":"Bosch GmbH"},
        {"Id":"V2","DisplayName":"Midwest Seals"}
      ],
      "Bill": [
        {
          "Id":"B1","DocNumber":"DE-1","TxnDate":"2026-01-10","TotalAmt":1000.00,
          "CurrencyRef":{"value":"EUR"},"ExchangeRate":1.10,
          "VendorRef":{"value":"V1","name":"Bosch GmbH"},
          "APAccountRef":{"value":"1","name":"Accounts Payable"},
          "Line":[{"Amount":1000.00,"AccountBasedExpenseLineDetail":{"AccountRef":{"value":"2","name":"Parts Expense"}}}]
        },
        {
          "Id":"B2","DocNumber":"US-2","TxnDate":"2026-01-12","TotalAmt":500.00,
          "CurrencyRef":{"value":"USD"},
          "VendorRef":{"value":"V2","name":"Midwest Seals"},
          "APAccountRef":{"value":"1","name":"Accounts Payable"},
          "Line":[{"Amount":500.00,"AccountBasedExpenseLineDetail":{"AccountRef":{"value":"2","name":"Parts Expense"}}}]
        }
      ]
    }"#;
    let db_fx = Arc::new(TenantDb::open(dir.path().join("fx.sqlite")).unwrap());
    let rep_fx = QuickBooksImporter::import_payload(
        mixed_qbo,
        &db_fx,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::QboJson,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_fx.committed && rep_fx.balanced, "rep_fx={rep_fx:#?}");
    assert_eq!(rep_fx.trial_balance_credits, dec("1600.00"));
    assert!(verify_tenant_db(&db_fx, Some(&company)).unwrap().passed);
    let ws_fx = BooksWorkspace::open_read_only(Arc::clone(&db_fx), company.clone()).unwrap();
    let ap_fx = list_vendor_bills(&ws_fx, d(2026, 1, 31)).unwrap();
    assert!(ap_fx.reconciles_to_gl);
    assert_eq!(ap_fx.total_open_bills, dec("1600.00"));
    assert_eq!(
        ap_fx.bills.iter().find(|b| b.bill_id == "DE-1").unwrap().currency,
        Some(Currency::EUR)
    );

    // 4. Recurring bank reference `UTIL-01` across two months keeps both payments; blank date fails closed.
    let db_bank = Arc::new(TenantDb::open(dir.path().join("bank.sqlite")).unwrap());
    let ws_bank = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_bank),
        company.clone(),
        dir.path().join("bank-att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let csv_refs = concat!(
        "Date,Description,Amount,Reference\n",
        "2026-01-25,City Utilities,-218.40,UTIL-01\n",
        "2026-02-28,City Utilities,-319.70,UTIL-01\n",
    );
    let imp = import_statement(
        &ws_bank,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "refs.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(csv_refs.into()),
            lines: Vec::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(imp.imported_count, 2);
    assert_eq!(imp.duplicate_skipped_count, 0);

    let csv_blank_date = "Date,Description,Amount\n,Missing Date Utility,-218.40\n";
    assert!(
        import_statement(
            &ws_bank,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::Csv,
                source_label: "bad.csv".into(),
                sign_convention: None,
                statement_id: None,
                period_start: None,
                period_end: None,
                opening_balance: None,
                closing_balance: None,
                raw_content: Some(csv_blank_date.into()),
                lines: Vec::new(),
                sign_off: owner(),
            },
        )
        .is_err()
    );

    // 5. Unknown sales-tax exemption certificate fails closed instead of synthesizing an exemption.
    let unk_cert = calculate_bounded_us_tax(
        &ws_bank,
        BoundedUsTaxV2Request {
            date: d(2026, 6, 1),
            ship_to_state: "NE".into(),
            ship_to_city: "Omaha".into(),
            ship_to_postal_code: "68102".into(),
            ship_to_country: "US".into(),
            subtotal: dec("100.00"),
            exemption_certificate_id: Some("BOGUS-CERT-999".into()),
            nexus_states: vec!["NE".into()],
            ..Default::default()
        },
    );
    assert!(unk_cert.is_err());

    // 6. Export-IIF preserves CLASS and original DOCNUM (`INV-10A`, `INV-10B`) cleanly across round trip,
    //    and "March Orchard Sales" maps to Schedule F Line 2 rather than Line 4b ARC payments.
    let class_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tAccounts Receivable\tAR\t1200\n",
        "ACCNT\tAccounts Payable\tAP\t2100\n",
        "ACCNT\tOwner Equity\tEQUITY\t3000\n",
        "ACCNT\tMarch Orchard Sales\tINC\t4000\n",
        "ACCNT\tParts Expense\tEXP\t6100\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1\tINVOICE\t03/10/2026\tAccounts Receivable\tWalk-in\tOrchard\t10.00\tINV-10A\tTube A\n",
        "SPL\t2\tINVOICE\t03/10/2026\tMarch Orchard Sales\tWalk-in\tOrchard\t-10.00\tINV-10A\tTube A\n",
        "ENDTRNS\n",
        "TRNS\t3\tPAYMENT\t03/10/2026\tChecking\tWalk-in\tOrchard\t10.00\tPMT-10A\tPaid INV-10A\n",
        "SPL\t4\tPAYMENT\t03/10/2026\tAccounts Receivable\tWalk-in\tOrchard\t-10.00\tPMT-10A\tPaid INV-10A\n",
        "ENDTRNS\n",
        "TRNS\t5\tINVOICE\t03/10/2026\tAccounts Receivable\tWalk-in\tOrchard\t10.00\tINV-10B\tTube B\n",
        "SPL\t6\tINVOICE\t03/10/2026\tMarch Orchard Sales\tWalk-in\tOrchard\t-10.00\tINV-10B\tTube B\n",
        "ENDTRNS\n",
        "TRNS\t7\tPAYMENT\t03/10/2026\tChecking\tWalk-in\tOrchard\t10.00\tPMT-10B\tPaid INV-10B\n",
        "SPL\t8\tPAYMENT\t03/10/2026\tAccounts Receivable\tWalk-in\tOrchard\t-10.00\tPMT-10B\tPaid INV-10B\n",
        "ENDTRNS\n",
    );
    let db_rt1 = Arc::new(TenantDb::open(dir.path().join("rt1.sqlite")).unwrap());
    let rep_rt1 = QuickBooksImporter::import_payload(
        class_iif,
        &db_rt1,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_rt1.committed, "rep_rt1={rep_rt1:#?}");
    let ws_rt1 = BooksWorkspace::open_read_only(Arc::clone(&db_rt1), company.clone()).unwrap();
    let farm_cpa = build_accountant_zip_bytes_extended(
        &ws_rt1,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        false,
    )
    .unwrap();
    let farm_files = assert_cpa_zip_manifest_valid(&farm_cpa.zip_bytes);
    let sf_csv = String::from_utf8(farm_files["06_schedule_f_form_1040.csv"].clone()).unwrap();
    assert!(
        sf_csv.contains("Line 2") && !sf_csv.contains("Line 4b,20.00"),
        "March Orchard Sales misclassified on Schedule F:\n{sf_csv}"
    );
    let exported = export_quickbooks_iif(&ws_rt1, None, None).unwrap();
    assert!(exported.content.contains("\tOrchard\t"), "CLASS missing in exported IIF");
    assert!(exported.content.contains("\tINV-10A\t"), "DOCNUM INV-10A missing");
    assert!(exported.content.contains("\tINV-10B\t"), "DOCNUM INV-10B missing");

    let db_rt2 = Arc::new(TenantDb::open(dir.path().join("rt2.sqlite")).unwrap());
    let rep_rt2 = QuickBooksImporter::import_payload(
        &exported.content,
        &db_rt2,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_rt2.committed, "round-trip identical $10 Walk-in IIF failed: {rep_rt2:#?}");
    assert!(verify_tenant_db(&db_rt2, Some(&company)).unwrap().passed);

    // 7. Conflicting stale memo referencing another customer's invoice is rejected.
    let stale_memo_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tAccounts Receivable\tAR\t1200\n",
        "ACCNT\tOrchard Fruit Sales\tINC\t4000\n",
        "ACCNT\tCustom Spraying\tINC\t4100\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1\tINVOICE\t02/01/2026\tAccounts Receivable\tRiverside Market\t640.00\tINV-201\tFruit\n",
        "SPL\t2\tINVOICE\t02/01/2026\tOrchard Fruit Sales\tRiverside Market\t-640.00\tINV-201\tFruit\n",
        "ENDTRNS\n",
        "TRNS\t3\tINVOICE\t02/02/2026\tAccounts Receivable\tNeighbor Orchard\t640.00\tINV-202\tSpraying\n",
        "SPL\t4\tINVOICE\t02/02/2026\tCustom Spraying\tNeighbor Orchard\t-640.00\tINV-202\tSpraying\n",
        "ENDTRNS\n",
        "TRNS\t5\tPAYMENT\t02/10/2026\tChecking\tNeighbor Orchard\t640.00\tPMT-202\tPaid INV-201\n",
        "SPL\t6\tPAYMENT\t02/10/2026\tAccounts Receivable\tNeighbor Orchard\t-640.00\tPMT-202\tPaid INV-201\n",
        "ENDTRNS\n",
    );
    let db_stale = Arc::new(TenantDb::open(dir.path().join("stale_memo.sqlite")).unwrap());
    let rep_stale = QuickBooksImporter::import_payload(
        stale_memo_iif,
        &db_stale,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !rep_stale.committed
            && rep_stale
                .errors
                .iter()
                .any(|e| e.contains("Conflicting payer/document identity")),
        "stale memo citing another customer's invoice must be rejected: {rep_stale:#?}"
    );

    // 8. Re-importing an IIF that reclassifies an existing account's type after posting fails closed.
    let reclass_iif = class_iif.replace("March Orchard Sales\tINC\t4000", "March Orchard Sales\tOCASSET\t4000");
    let reclass_res = QuickBooksImporter::import_payload(
        &reclass_iif,
        &db_rt1,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    );
    assert!(
        reclass_res.is_err(),
        "reclassifying an existing posted account type via import must fail closed: {reclass_res:?}"
    );

    // 9. CPA adjustment revision under the same EntryRef must error instead of silently skipping.
    let ws_adj = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_rt1),
        company.clone(),
        dir.path().join("adj-att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let adj1 = "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period\n2026-03-15,CPA1,1100,10.50,0.00,,Adj 1,3\n2026-03-15,CPA1,4000,0.00,10.50,,Adj 1,3\n";
    let adj1_res =
        bomcad_books::import_cpa_adjusting_entries_csv(&ws_adj, adj1, owner()).unwrap();
    assert_eq!(adj1_res.posted_count, 1);
    let adj1_retry =
        bomcad_books::import_cpa_adjusting_entries_csv(&ws_adj, adj1, owner()).unwrap();
    assert_eq!(adj1_retry.posted_count, 0);
    assert_eq!(adj1_retry.skipped_existing_count, 1);
    let adj1_modified = "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period\n2026-03-15,CPA1,1100,11.50,0.00,,Adj 1 revised,3\n2026-03-15,CPA1,4000,0.00,11.50,,Adj 1 revised,3\n";
    assert!(
        bomcad_books::import_cpa_adjusting_entries_csv(&ws_adj, adj1_modified, owner()).is_err(),
        "modified CPA adjustment with reused EntryRef must fail closed"
    );

    // 10. Two same-day $68 charges with shared generic Reference=POS to different merchants both import.
    let pos_csv = "Date,Description,Amount,Reference\n2026-02-05,Valley Farm Supply,-68.00,POS\n2026-02-05,Orchard Packing Shed,-68.00,POS\n2026-03-05,Valley Farm Supply,-68.00,POS\n";
    let pos1 = import_statement(
        &ws_adj,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "pos.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(pos_csv.into()),
            lines: Vec::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(pos1.imported_count, 3, "all three POS charges must import");
    let pos2 = import_statement(
        &ws_adj,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "pos.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(pos_csv.into()),
            lines: Vec::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(pos2.imported_count, 0);
    assert_eq!(pos2.duplicate_skipped_count, 3);

    // 11. GL-only migrated wages/loan/fixed assets surface CPA review exceptions & blank unknown dates.
    let gl_only_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tTractor Equipment\tFIXASSET\t1500\n",
        "ACCNT\tAccumulated Depreciation\tFIXASSET\t1590\n",
        "ACCNT\tEquipment Loan Payable\tLTLIAB\t2500\n",
        "ACCNT\tOwner Equity\tEQUITY\t3000\n",
        "ACCNT\tOrchard Wages\tEXP\t6100\n",
        "ACCNT\tDepreciation Expense\tEXP\t6520\n",
        "ACCNT\tLoan Interest Expense\tEXP\t6550\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1\tGENERAL JOURNAL\t03/01/2026\tTractor Equipment\t59000.00\tGJ-1\tTractor purchase\n",
        "SPL\t2\tGENERAL JOURNAL\t03/01/2026\tEquipment Loan Payable\t-59000.00\tGJ-1\tTractor note\n",
        "ENDTRNS\n",
        "TRNS\t3\tGENERAL JOURNAL\t03/15/2026\tOrchard Wages\t2000.00\tGJ-2\tPayroll\n",
        "SPL\t4\tGENERAL JOURNAL\t03/15/2026\tLoan Interest Expense\t300.00\tGJ-2\tInterest\n",
        "SPL\t5\tGENERAL JOURNAL\t03/15/2026\tChecking\t-2300.00\tGJ-2\tCash out\n",
        "ENDTRNS\n",
        "TRNS\t6\tGENERAL JOURNAL\t12/31/2026\tDepreciation Expense\t12000.00\tGJ-3\tDepr\n",
        "SPL\t7\tGENERAL JOURNAL\t12/31/2026\tAccumulated Depreciation\t-12000.00\tGJ-3\tAccum\n",
        "ENDTRNS\n",
    );
    let db_gl = Arc::new(TenantDb::open(dir.path().join("gl_only.sqlite")).unwrap());
    let rep_gl = QuickBooksImporter::import_payload(
        gl_only_iif,
        &db_gl,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_gl.committed, "{rep_gl:#?}");
    let ws_gl = BooksWorkspace::open_read_only(Arc::clone(&db_gl), company.clone()).unwrap();
    let gl_zip = build_accountant_zip_bytes_extended(
        &ws_gl,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        true,
    )
    .unwrap();
    let gl_files = assert_cpa_zip_manifest_valid(&gl_zip.zip_bytes);
    let fa_csv = String::from_utf8(gl_files["08_fixed_assets_depreciation.csv"].clone()).unwrap();
    assert!(
        !fa_csv.contains("2026-01-01"),
        "GL-only asset summary must not fabricate period start as in_service_date:\n{fa_csv}"
    );
    let pr_csv = String::from_utf8(gl_files["13_form_943_payroll_summary.csv"].clone()).unwrap();
    assert!(
        pr_csv.contains("unreconciled_gl_balance") && pr_csv.contains("2000.00"),
        "payroll schedule must flag unreconciled GL wages:\n{pr_csv}"
    );
    let ln_csv = String::from_utf8(gl_files["14_loan_loc_interest_schedule.csv"].clone()).unwrap();
    assert!(
        ln_csv.contains("unreconciled_gl_balance") && ln_csv.contains("59000.00"),
        "loan schedule must flag unreconciled GL debt:\n{ln_csv}"
    );
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&gl_files["manifest.json"]).unwrap();
    let excs = manifest_json["review_exceptions"].as_array().unwrap();
    assert!(
        excs.len() >= 3,
        "manifest review_exceptions must call out missing registers: {excs:?}"
    );
}

#[test]
fn fx_account_isolation_iif_docnum_conflict_schedule_f_and_partial_registers() {
    use bomcad_books::{
        BooksWorkspace, ImportStatementRequest, LoanKind, PayBillV2Request, PaymentFrequency,
        RecordBillV2Request, RecordVendorCreditRequest, RegisterLoanRequest, StatementFormat,
        build_accountant_zip_bytes_extended, import_cpa_adjusting_entries_csv, import_statement,
        list_accounts, list_checks, list_vendor_bills, pay_vendor_bill, record_vendor_bill,
        record_vendor_credit, register_loan, verify_workspace,
    };
    use bomcad_erp_core::{EventEnvelope, EventStore};
    use bomcad_integrations::migrate::quickbooks::{
        QuickBooksFormat, QuickBooksImportOptions, QuickBooksImporter,
    };

    let dir = tempfile::tempdir().unwrap();
    let company = CompanyCode::new("CEDAR");
    let sign_off = ActionSignOff {
        confirmed: true,
        actor_id: Some("owner".into()),
        display_name: Some("Owner".into()),
        role: Some("admin".into()),
    };

    // 1. Cedar-style chart reusing 6100 for "Parts Expense": paying a EUR bill leaves 6100 intact
    //    and posts realized FX loss to 6910 Foreign Exchange Realized Gain / (Loss).
    let cedar_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tAccounts Payable\tAP\t2100\n",
        "ACCNT\tOwner Equity\tEQUITY\t3000\n",
        "ACCNT\tParts Expense\tEXP\t6100\n",
        "!VEND\tNAME\n",
        "VEND\tEuro Spindles GmbH\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1\tGENERAL JOURNAL\t01/01/2026\tChecking\t\t5000.00\tOPEN-1\tOpening cash\n",
        "SPL\t2\tGENERAL JOURNAL\t01/01/2026\tOwner Equity\t\t-5000.00\tOPEN-1\tOpening equity\n",
        "ENDTRNS\n",
    );
    let db_cedar = Arc::new(TenantDb::open(dir.path().join("cedar.sqlite")).unwrap());
    let rep_cedar = QuickBooksImporter::import_payload(
        cedar_iif,
        &db_cedar,
        &QuickBooksImportOptions {
            company: company.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_cedar.committed, "{rep_cedar:#?}");
    let ws_cedar = BooksWorkspace::open_read_only(Arc::clone(&db_cedar), company.clone()).unwrap();

    let eur_bill_req = |fx: &str| RecordBillV2Request {
        bill_id: "EUR-901".into(),
        vendor_id: "EURO".into(),
        vendor_name: "Euro Spindles GmbH".into(),
        printed_reference: "EUR-901".into(),
        date: d(2026, 2, 1),
        due_date: Some(d(2026, 3, 3)),
        receipt_id: None,
        offset_account: Some("6100".into()),
        description: "Precision spindles".into(),
        amount: Some(dec("1000.00")),
        currency: Some(Currency::EUR),
        fx_rate_to_functional: Some(dec(fx)),
        lines: vec![],
        dimensions: None,
        final_receipt_match: false,
        attachment_id: None,
        sign_off: sign_off.clone(),
    };
    let eur_bill = record_vendor_bill(&ws_cedar, eur_bill_req("1.10")).unwrap();
    assert_eq!(eur_bill.days_past_due, 0);

    // Identical replay returns sensible days_past_due (not NaiveDate::MAX ~95M days);
    // changed FX rate on the same bill_id fails closed.
    let replayed = record_vendor_bill(&ws_cedar, eur_bill_req("1.10")).unwrap();
    assert_eq!(replayed.days_past_due, 0);
    assert!(
        record_vendor_bill(&ws_cedar, eur_bill_req("1.20")).is_err(),
        "reusing bill_id with changed FX rate must fail closed"
    );

    // Apply EUR 100 vendor credit against EUR 1,000 bill (inherits EUR @ 1.10 cleanly).
    let credit = record_vendor_credit(
        &ws_cedar,
        RecordVendorCreditRequest {
            credit_id: "VCR-EUR-1".into(),
            vendor_id: "EURO".into(),
            vendor_name: "Euro Spindles GmbH".into(),
            date: d(2026, 2, 5),
            offset_account: "6100".into(),
            amount: dec("100.00"),
            currency: Some(Currency::EUR),
            fx_rate_to_functional: Some(dec("1.10")),
            description: "Damaged spindle credit".into(),
            apply_to_bill_id: Some("EUR-901".into()),
            sign_off: sign_off.clone(),
        },
    )
    .unwrap();
    assert_eq!(credit.currency, Some(Currency::EUR));
    assert_eq!(credit.functional_amount, Some(dec("-110.00")));

    // Pay remaining EUR 900 at 1.15 ($1,035 vs $990 booked -> $45.00 realized FX loss on 6910, not 6100).
    let pay_eur_req = |fx: &str| PayBillV2Request {
        payment_id: "PAY-EUR-901".into(),
        bill_id: "EUR-901".into(),
        vendor_id: Some("EURO".into()),
        date: d(2026, 2, 20),
        amount: dec("900.00"),
        currency: Some(Currency::EUR),
        fx_rate_to_functional: Some(dec(fx)),
        pay_from_account: "1100".into(),
        reference: "WIRE-901".into(),
        payment_method: None,
        issue_check: false,
        check_number: None,
        sign_off: sign_off.clone(),
    };
    pay_vendor_bill(&ws_cedar, pay_eur_req("1.15")).unwrap();
    // Reusing payment_id with changed FX rate must fail closed.
    assert!(
        pay_vendor_bill(&ws_cedar, pay_eur_req("1.18")).is_err(),
        "reusing payment_id with changed FX rate must fail closed"
    );

    let accts_cedar = list_accounts(&ws_cedar, d(2026, 12, 31)).unwrap();
    let parts_6100 = accts_cedar.iter().find(|a| a.code.as_str() == "6100").unwrap();
    let fx_6910 = accts_cedar.iter().find(|a| a.code.as_str() == "6910").unwrap();
    assert_eq!(
        parts_6100.balance,
        dec("990.00"),
        "6100 Parts Expense must remain pure parts expense ($1100 - $110 credit = $990)"
    );
    assert_eq!(
        fx_6910.balance,
        dec("45.00"),
        "realized FX loss must post to 6910 Foreign Exchange Realized Gain / (Loss)"
    );
    assert!(verify_workspace(&ws_cedar).unwrap().passed);

    // 2. Farm IIF migration: doc-number re-import conflicts (BILL-441 -> BILL-442, check 1042 -> 1043),
    //    Schedule F 6200 Contract Spraying -> Line 13 + review_exceptions, Purchased Fruit Resale -> Line 1a,
    //    6110 Payroll Taxes kept out of gross_wages, partial loan register tie-out, blank CSV amount, CPA Period change.
    let farm_co = CompanyCode::new("PRAIRIE");
    let farm_iif_v1 = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tFarm Checking\tBANK\t1100\n",
        "ACCNT\tAccounts Payable\tAP\t2100\n",
        "ACCNT\tTractor Note Payable\tLTLIAB\t2500\n",
        "ACCNT\tOwner Capital\tEQUITY\t3000\n",
        "ACCNT\tPurchased Fruit Resale\tINC\t4100\n",
        "ACCNT\tOrchard Wages\tEXP\t6100\n",
        "ACCNT\tPayroll Taxes\tEXP\t6110\n",
        "ACCNT\tContract Spraying\tEXP\t6200\n",
        "!VEND\tNAME\n",
        "VEND\tMidwest Ag Supply\n",
        "VEND\tCounty Spraying LLC\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1001\tGENERAL JOURNAL\t01/02/2026\tFarm Checking\t\t50000.00\tOPEN-1\tOpening cash\n",
        "SPL\t1002\tGENERAL JOURNAL\t01/02/2026\tTractor Note Payable\t\t-20000.00\tOPEN-1\tTwo tractor notes\n",
        "SPL\t1003\tGENERAL JOURNAL\t01/02/2026\tOwner Capital\t\t-30000.00\tOPEN-1\tEquity\n",
        "ENDTRNS\n",
        "TRNS\t1003\tBILL\t03/10/2026\tAccounts Payable\tMidwest Ag Supply\t-1240.50\tBILL-441\tOrchard spray\n",
        "SPL\t1004\tBILL\t03/10/2026\tContract Spraying\tMidwest Ag Supply\t1240.50\tBILL-441\tContract spraying\n",
        "ENDTRNS\n",
        "TRNS\t1005\tCHECK\t03/15/2026\tFarm Checking\tCounty Spraying LLC\t-500.00\t1042\tSpray deposit\n",
        "SPL\t1006\tCHECK\t03/15/2026\tContract Spraying\tCounty Spraying LLC\t500.00\t1042\tContract spraying\n",
        "ENDTRNS\n",
        "TRNS\t1007\tDEPOSIT\t03/18/2026\tFarm Checking\t\t3200.00\tDEP-1\tResale fruit\n",
        "SPL\t1008\tDEPOSIT\t03/18/2026\tPurchased Fruit Resale\t\t-3200.00\tDEP-1\tResale fruit\n",
        "ENDTRNS\n",
        "TRNS\t1009\tGENERAL JOURNAL\t03/20/2026\tOrchard Wages\t\t4000.00\tPR-1\tMarch wages\n",
        "SPL\t1010\tGENERAL JOURNAL\t03/20/2026\tPayroll Taxes\t\t620.00\tPR-1\tEmployer FICA\n",
        "SPL\t1011\tGENERAL JOURNAL\t03/20/2026\tFarm Checking\t\t-4620.00\tPR-1\tPayroll cash\n",
        "ENDTRNS\n",
    );
    let db_farm = Arc::new(TenantDb::open(dir.path().join("prairie.sqlite")).unwrap());
    let rep_farm = QuickBooksImporter::import_payload(
        farm_iif_v1,
        &db_farm,
        &QuickBooksImportOptions {
            company: farm_co.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_farm.committed, "{rep_farm:#?}");

    // Re-importing with modified DOCNUM (BILL-441 -> BILL-442) fails closed as a conflict.
    let farm_iif_bill_changed = farm_iif_v1.replace("BILL-441", "BILL-442");
    let rep_bill_conflict = QuickBooksImporter::import_payload(
        &farm_iif_bill_changed,
        &db_farm,
        &QuickBooksImportOptions {
            company: farm_co.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!rep_bill_conflict.committed);
    assert!(
        rep_bill_conflict.errors.iter().any(|e| e.contains("Re-import conflict")),
        "expected re-import conflict on BILL-441 -> BILL-442: {:?}",
        rep_bill_conflict.errors
    );

    // Re-importing with modified check number (1042 -> 1043) also fails closed.
    let farm_iif_check_changed = farm_iif_v1.replace("\t1042\t", "\t1043\t");
    let rep_check_conflict = QuickBooksImporter::import_payload(
        &farm_iif_check_changed,
        &db_farm,
        &QuickBooksImportOptions {
            company: farm_co.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!rep_check_conflict.committed);
    assert!(
        rep_check_conflict.errors.iter().any(|e| e.contains("Re-import conflict")),
        "expected re-import conflict on check 1042 -> 1043: {:?}",
        rep_check_conflict.errors
    );

    let ws_farm = BooksWorkspace::open_read_only(Arc::clone(&db_farm), farm_co.clone()).unwrap();
    assert_eq!(list_vendor_bills(&ws_farm, d(2026, 12, 31)).unwrap().bills.len(), 1);
    assert_eq!(list_checks(&ws_farm).unwrap().len(), 1);

    // Register 1 of 2 loans ($8,000 of $20,000 GL debt) to test partial register detection.
    register_loan(
        &ws_farm,
        RegisterLoanRequest {
            loan_id: "LOAN-PARTIAL-1".into(),
            lender_name: "Prairie Bank".into(),
            loan_kind: LoanKind::TermLoan,
            liability_account: Some("2500".into()),
            origination_date: d(2026, 1, 2),
            original_principal: dec("8000.00"),
            credit_limit: None,
            apr_percent: dec("6.0"),
            maturity_date: d(2029, 1, 2),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(36),
            proceeds_account: None,
            enterprise_tag: None,
            is_mortgage: Some(false),
            notes: String::new(),
            sign_off: sign_off.clone(),
        },
    )
    .unwrap();

    // Blank amount in bank CSV must fail closed rather than silently skipping the row.
    let bad_bank_csv = "Date,Description,Amount\n2026-03-01,Missing amount row,\n";
    assert!(
        import_statement(
            &ws_farm,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::Csv,
                source_label: "blank-amt.csv".into(),
                sign_convention: None,
                statement_id: Some("STMT-BLANK-AMT".into()),
                period_start: None,
                period_end: None,
                opening_balance: None,
                closing_balance: None,
                raw_content: Some(bad_bank_csv.into()),
                lines: Vec::new(),
                sign_off: sign_off.clone(),
            },
        )
        .is_err(),
        "dated bank CSV row with blank amount must fail closed"
    );

    // CPA adjustment with Period 13 -> 12 under same EntryRef must fail closed.
    let aje_p13_cash = "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period\n\
                        2026-12-31,AJE-99,6100,100.00,,,Year-end accrual,13\n\
                        2026-12-31,AJE-99,1100,,100.00,,Year-end accrual,13\n";
    let aje_p12_cash = aje_p13_cash.replace(",13", ",12");
    import_cpa_adjusting_entries_csv(&ws_farm, aje_p13_cash, sign_off.clone()).unwrap();
    assert!(
        import_cpa_adjusting_entries_csv(&ws_farm, &aje_p12_cash, sign_off.clone()).is_err(),
        "re-importing CPA adjustment with changed Period (13 -> 12) must fail closed"
    );

    // Export extended ag_farm CPA ZIP and verify Schedule F placement, payroll split, partial loan warning, and review_exceptions.
    let farm_zip = build_accountant_zip_bytes_extended(
        &ws_farm,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        true,
    )
    .unwrap();
    let farm_files = assert_cpa_zip_manifest_valid(&farm_zip.zip_bytes);
    let sched_f = String::from_utf8(farm_files["06_schedule_f_form_1040.csv"].clone()).unwrap();
    assert!(
        sched_f.contains("1a,") && sched_f.contains("3200.00"),
        "Purchased Fruit Resale must land on Schedule F Line 1a:\n{sched_f}"
    );
    assert!(
        sched_f.contains("13,") && sched_f.contains("1740.50"),
        "6200 Contract Spraying must land on Schedule F Line 13 (not Line 20 Insurance):\n{sched_f}"
    );
    assert!(
        !sched_f.contains("20,Insurance (other than health),1740.50"),
        "6200 Contract Spraying must NOT land on Line 20 Insurance:\n{sched_f}"
    );

    let pr_csv = String::from_utf8(farm_files["13_form_943_payroll_summary.csv"].clone()).unwrap();
    assert!(
        pr_csv.contains("4100.00") && pr_csv.contains("620.00") && !pr_csv.contains("4720.00"),
        "6110 Payroll Taxes ($620) must be separated from gross_wages ($4100):\n{pr_csv}"
    );

    let loan_csv = String::from_utf8(farm_files["14_loan_loc_interest_schedule.csv"].clone()).unwrap();
    assert!(
        loan_csv.contains("unreconciled_partial_register") && loan_csv.contains("12000.00"),
        "partial loan register must emit variance row for $12,000 unregistered debt:\n{loan_csv}"
    );

    let farm_manifest: serde_json::Value =
        serde_json::from_slice(&farm_files["manifest.json"]).unwrap();
    let farm_excs: Vec<&str> = farm_manifest["review_exceptions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        farm_excs.iter().any(|s| s.contains("6200") && s.contains("Contract Spraying")),
        "6200 Contract Spraying must be flagged in review_exceptions (not suppressed by template code 6200): {farm_excs:?}"
    );
    assert!(
        farm_excs.iter().any(|s| s.contains("registered loan principal")),
        "partial loan register mismatch must be flagged in review_exceptions: {farm_excs:?}"
    );

    // 3. Injecting a duplicate active check sharing the same journal_entry_id fails verify_workspace.
    let existing_chk = list_checks(&ws_farm).unwrap().remove(0);
    db_farm
        .append(&[EventEnvelope::new(
            farm_co.clone(),
            None,
            "owner",
            "test",
            "books_check",
            "CHK-DUP-1043",
            "books.check_written",
            serde_json::json!({
                "check_id": "CHK-DUP-1043",
                "check_number": "1043",
                "bank_account_code": existing_chk.bank_account_code,
                "date": existing_chk.date,
                "payee_vendor_id": existing_chk.payee_vendor_id,
                "payee_name": existing_chk.payee_name,
                "memo": existing_chk.memo,
                "lines": existing_chk.lines,
                "total_amount": existing_chk.total_amount.to_string(),
                "journal_entry_id": existing_chk.journal_entry_id,
                "applied_bill_ids": [],
                "payee_address_lines": [],
                "bank_name": null,
                "micr": null,
            }),
        )])
        .unwrap();
    let v_after_dup = verify_workspace(&ws_farm).unwrap();
    assert!(
        !v_after_dup.passed,
        "duplicate active check on same journal_entry_id must fail verify_workspace"
    );
}

#[test]
fn distinct_payee_same_day_checks_iif_duedate_and_schedule_f_4900_6590_resist_collision() {
    let dir = tempfile::TempDir::new().unwrap();

    // 1. Two separate IIF files with same-day $300 blank-DOCNUM checks to DIFFERENT payees
    //    must persist BOTH ($600), and reimporting exported IIF back into same tenant must add 0.
    let iif_a = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tLabor\tEXP\t6220
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1001\tCHECK\t07/25/2026\tChecking\tWorker A\t-300.00\t\tHarvest labor
SPL\t1002\tCHECK\t07/25/2026\tLabor\tWorker A\t300.00\t\tHarvest labor
ENDTRNS
";
    let iif_b = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tLabor\tEXP\t6220
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1003\tCHECK\t07/25/2026\tChecking\tWorker B\t-300.00\t\tHarvest labor
SPL\t1004\tCHECK\t07/25/2026\tLabor\tWorker B\t300.00\t\tHarvest labor
ENDTRNS
";
    let pa = dir.path().join("a.iif");
    let pb = dir.path().join("b.iif");
    std::fs::write(&pa, iif_a).unwrap();
    std::fs::write(&pb, iif_b).unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("checks.sqlite")).unwrap());
    let opts = QuickBooksImportOptions {
        company: CompanyCode::new("HARV"),
        commit: true,
        business_profile: Some(BusinessProfile::AgFarm),
        as_of_date: d(2026, 7, 31),
        ..Default::default()
    };
    let ra = QuickBooksImporter::import_path(&pa, &db, &opts).unwrap();
    let rb = QuickBooksImporter::import_path(&pb, &db, &opts).unwrap();
    assert!(ra.committed && ra.journals_persisted == 1, "{ra:#?}");
    assert!(rb.committed && rb.journals_persisted == 1, "distinct payee check must not be skipped: {rb:#?}");

    // Export IIF and reimport back into the SAME tenant -> 0 duplicates.
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("HARV"),
        dir.path().join("att_h"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let exp = bomcad_books::export_quickbooks_iif(&ws, None, None).unwrap();
    let p_back = dir.path().join("back.iif");
    std::fs::write(&p_back, &exp.content).unwrap();
    let r_back = QuickBooksImporter::import_path(&p_back, &db, &opts).unwrap();
    assert!(r_back.committed && r_back.journals_persisted == 0, "reimporting own export must not double entries: {r_back:#?}");

    // 2. Net-60 DUEDATE on a EUR bill survives export-iif + fresh import verbatim (2026-03-11).
    let net60_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tAccounts Payable\tAP\t2100
ACCNT\tParts Expense\tEXP\t6250
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE\tCURRENCY\tEXCHRATE
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE\tCURRENCY\tEXCHRATE
!ENDTRNS
TRNS\t501\tBILL\t01/10/2026\tAccounts Payable\tEuro Vendor\t-1240.50\tBILL-441\tValves\t03/11/2026\tEUR\t1.10
SPL\t502\tBILL\t01/10/2026\tParts Expense\tEuro Vendor\t1240.50\tBILL-441\tValves\t03/11/2026\tEUR\t1.10
ENDTRNS
";
    let p60 = dir.path().join("net60.iif");
    std::fs::write(&p60, net60_iif).unwrap();
    let db60 = Arc::new(TenantDb::open(dir.path().join("net60.sqlite")).unwrap());
    let o60 = QuickBooksImportOptions {
        company: CompanyCode::new("N60"),
        commit: true,
        as_of_date: d(2026, 1, 31),
        ..Default::default()
    };
    assert!(QuickBooksImporter::import_path(&p60, &db60, &o60).unwrap().committed);
    let ws60 = BooksWorkspace::open_on_tenant_db(Arc::clone(&db60), CompanyCode::new("N60"), dir.path().join("att60"), Some(BusinessProfile::EnterpriseMfg)).unwrap();
    let exp60 = bomcad_books::export_quickbooks_iif(&ws60, None, None).unwrap();
    let p60_out = dir.path().join("net60_out.iif");
    std::fs::write(&p60_out, &exp60.content).unwrap();
    let db60_2 = Arc::new(TenantDb::open(dir.path().join("net60_2.sqlite")).unwrap());
    let o60_2 = QuickBooksImportOptions { company: CompanyCode::new("N60B"), ..o60 };
    assert!(QuickBooksImporter::import_path(&p60_out, &db60_2, &o60_2).unwrap().committed);
    let ws60_2 = BooksWorkspace::open_on_tenant_db(Arc::clone(&db60_2), CompanyCode::new("N60B"), dir.path().join("att60b"), Some(BusinessProfile::EnterpriseMfg)).unwrap();
    let bills2 = bomcad_books::list_vendor_bills(&ws60_2, d(2026, 1, 31)).unwrap();
    assert_eq!(bills2.bills[0].due_date, d(2026, 3, 11), "Net-60 DUEDATE must survive IIF round-trip");

    // 3. Migrated farm accounts on 4900 ('Custom Spraying'), 4130 ('Application Fees'), and
    //    6590 ('Diesel Truck Repairs') must stay on Schedule F (0 Form 4797, Line 25 repairs).
    let col_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tCustom Spraying\tINC\t4900
ACCNT\tApplication Fees\tINC\t4130
ACCNT\tDiesel Truck Repairs\tEXP\t6590
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t701\tDEPOSIT\t06/10/2026\tChecking\tNeighbor Farm\t4000.00\tDEP-1\tCustom spraying
SPL\t702\tDEPOSIT\t06/10/2026\tCustom Spraying\tNeighbor Farm\t-4000.00\tDEP-1\tCustom spraying
ENDTRNS
TRNS\t703\tDEPOSIT\t06/12/2026\tChecking\tOrchard Client\t1500.00\tDEP-2\tSpraying app fee
SPL\t704\tDEPOSIT\t06/12/2026\tApplication Fees\tOrchard Client\t-1500.00\tDEP-2\tSpraying app fee
ENDTRNS
TRNS\t705\tCHECK\t06/15/2026\tChecking\tShop Repair\t-500.00\t1050\tTruck repair
SPL\t706\tCHECK\t06/15/2026\tDiesel Truck Repairs\tShop Repair\t500.00\t1050\tTruck repair
ENDTRNS
";
    let pcol = dir.path().join("col.iif");
    std::fs::write(&pcol, col_iif).unwrap();
    let db_col = Arc::new(TenantDb::open(dir.path().join("col.sqlite")).unwrap());
    let o_col = QuickBooksImportOptions {
        company: CompanyCode::new("ORCHCOL"),
        commit: true,
        business_profile: Some(BusinessProfile::AgFarm),
        as_of_date: d(2026, 12, 31),
        ..Default::default()
    };
    assert!(QuickBooksImporter::import_path(&pcol, &db_col, &o_col).unwrap().committed);
    let ws_col = BooksWorkspace::open_on_tenant_db(Arc::clone(&db_col), CompanyCode::new("ORCHCOL"), dir.path().join("attcol"), Some(BusinessProfile::AgFarm)).unwrap();
    let sf = bomcad_books::build_schedule_f_report(&ws_col, d(2026, 1, 1), d(2026, 12, 31), bomcad_books::AccountingBasis::Cash).unwrap();
    assert!(sf.form_4797_part_i_iii.is_empty(), "operating accounts on 4900/6590 must not move to Form 4797: {sf:#?}");
    assert_eq!(sf.net_farm_profit_line_34, dec("5000.00"));
    let line25 = sf.part_ii_expenses.iter().find(|l| l.line == "25").unwrap();
    assert_eq!(line25.amount, dec("500.00"), "Diesel Truck Repairs must map to Line 25, not Line 19 Fuel");
    assert!(sf.part_i_income.iter().find(|l| l.line == "3b").is_none_or(|l| l.amount.is_zero()), "Application Fees on 4130 must not map to Line 3b Co-op Distributions");
}
