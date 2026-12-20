use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::sync::Arc;

use bomcad_books::{
    AccountingBasis, ActionSignOff, BooksWorkspace, ImportStatementRequest, LoanKind,
    PaymentFrequency, PayrollLineV2Input, PayrollRegisterImportV2Request,
    RecognizeCustomerDepositRequest, RecordCustomerDepositRequest, RegisterFixedAssetRequest,
    RegisterLoanRequest, StatementFormat, build_accountant_zip_bytes_extended,
    build_schedule_f_report, compute_asset_year_depreciation, export_quickbooks_iif,
    financial_statements, import_payroll_register, import_statement, list_accounts,
    list_vendor_bills, recognize_customer_deposit, record_customer_deposit, register_fixed_asset,
    register_loan, verify_workspace,
};
use bomcad_erp_core::{CompanyCode, Currency};
use bomcad_integrations::migrate::quickbooks::{
    QuickBooksFormat, QuickBooksImportOptions, QuickBooksImporter,
};
use bomcad_master::{BusinessProfile, ItemRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use zip::ZipArchive;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn unpack_zip(zip_bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).unwrap();
        out.insert(f.name().to_string(), buf);
    }
    out
}

#[test]
fn account_aliases_item_collisions_payees_deposits_macrs_loans_943_and_csv() {
    let dir = tempfile::tempdir().unwrap();
    let sign_off = ActionSignOff {
        confirmed: true,
        actor_id: Some("owner".into()),
        display_name: Some("Owner".into()),
        role: Some("admin".into()),
    };

    // 1. Sub-account 4000 Orchard:Sales ($640) and top-level 4999 Sales ($175) stay distinct in
    //    either declaration order, even when paired with an explicit Trial Balance CSV.
    let iif_order_a = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tFarm Checking\tBANK\t1100\n",
        "ACCNT\tOrchard\tINC\t4001\n",
        "ACCNT\tOrchard:Sales\tINC\t4000\n",
        "ACCNT\tSales\tINC\t4999\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1\tDEPOSIT\t02/01/2026\tFarm Checking\t\t640.00\tD1\tOrchard sales\n",
        "SPL\t2\tDEPOSIT\t02/01/2026\tOrchard:Sales\t\t-640.00\tD1\tOrchard sales\n",
        "ENDTRNS\n",
        "TRNS\t3\tDEPOSIT\t02/02/2026\tFarm Checking\t\t175.00\tD2\tFarmstand sales\n",
        "SPL\t4\tDEPOSIT\t02/02/2026\tSales\t\t-175.00\tD2\tFarmstand sales\n",
        "ENDTRNS\n",
    );
    let iif_order_b = iif_order_a.replace(
        "ACCNT\tOrchard:Sales\tINC\t4000\nACCNT\tSales\tINC\t4999\n",
        "ACCNT\tSales\tINC\t4999\nACCNT\tOrchard:Sales\tINC\t4000\n",
    );
    let tb_csv = "Account Number,Account,Debit,Credit\n\
                  1100,Farm Checking,815.00,\n\
                  4000,Orchard:Sales,,640.00\n\
                  4999,Sales,,175.00\n\
                  ,Total,815.00,815.00\n";

    for (label, iif_body) in [("order_a", iif_order_a), ("order_b", iif_order_b.as_str())] {
        let pair_dir = dir.path().join(label);
        std::fs::create_dir_all(&pair_dir).unwrap();
        std::fs::write(pair_dir.join("ledger.iif"), iif_body).unwrap();
        std::fs::write(pair_dir.join("trial_balance.csv"), tb_csv).unwrap();

        let db = Arc::new(TenantDb::open(dir.path().join(format!("{label}.sqlite"))).unwrap());
        let co = CompanyCode::new("ORCHARD");
        let rep = QuickBooksImporter::import_path(
            &pair_dir,
            &db,
            &QuickBooksImportOptions {
                company: co.clone(),
                currency: Currency::USD,
                format: QuickBooksFormat::Auto,
                commit: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rep.committed && rep.tied_out_to_source, "{label}: {rep:#?}");
        let ws = BooksWorkspace::open_read_only(Arc::clone(&db), co).unwrap();
        let accts = list_accounts(&ws, d(2026, 12, 31)).unwrap();
        let a4000 = accts
            .iter()
            .find(|a| a.code.as_str() == "4000")
            .expect("4000 present");
        let a4999 = accts
            .iter()
            .find(|a| a.code.as_str() == "4999")
            .expect("4999 present");
        assert_eq!(a4000.balance, dec("640.00"), "{label}: 4000 should hold $640");
        assert_eq!(a4999.balance, dec("175.00"), "{label}: 4999 should hold $175");
    }

    // 2. Distinct INVITEM names normalizing to the same slug (TUBE-700-25 vs TUBE 700 25) both survive.
    let items_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tOwner Equity\tEQUITY\t3000\n",
        "!INVITEM\tNAME\tREFNUM\tINVITEMTYPE\tDESC\tPRICE\tCOST\n",
        "INVITEM\tTUBE-700-25\t101\tINVENTORY\tPresta tube\t8.99\t4.00\n",
        "INVITEM\tTUBE 700 25\t102\tINVENTORY\tSchrader tube\t12.99\t5.00\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1\tGENERAL JOURNAL\t01/02/2026\tChecking\t\t100.00\tO1\tOpen\n",
        "SPL\t2\tGENERAL JOURNAL\t01/02/2026\tOwner Equity\t\t-100.00\tO1\tOpen\n",
        "ENDTRNS\n",
    );
    let db_items = Arc::new(TenantDb::open(dir.path().join("items.sqlite")).unwrap());
    let co_bike = CompanyCode::new("BIKE");
    let rep_items = QuickBooksImporter::import_payload(
        items_iif,
        &db_items,
        &QuickBooksImportOptions {
            company: co_bike.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_items.committed);
    assert_eq!(rep_items.items_persisted, 2);
    let saved_items = db_items
        .with_reader(|conn| {
            MasterStore::list::<ItemRecord>(
                conn,
                &ListQuery {
                    company: Some(co_bike.as_str().into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(saved_items.items.len(), 2);
    assert!(
        saved_items
            .items
            .iter()
            .any(|i| i.data.default_sell_price == dec("8.99"))
    );
    assert!(
        saved_items
            .items
            .iter()
            .any(|i| i.data.default_sell_price == dec("12.99"))
    );

    // 3. Payee edit on re-import (Main Street Properties -> West Street Properties) triggers conflict;
    //    4300 Custom Application Income matches on Schedule F Line 7 in both P&L and Schedule F CSVs.
    let payee_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tFarm Checking\tBANK\t1100\n",
        "ACCNT\tOwner Capital\tEQUITY\t3000\n",
        "ACCNT\tCustom Application Income\tINC\t4300\n",
        "ACCNT\tRent Expense\tEXP\t6300\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1\tDEPOSIT\t01/05/2026\tFarm Checking\t\t640.00\tD1\tCustom spray\n",
        "SPL\t2\tDEPOSIT\t01/05/2026\tCustom Application Income\t\t-640.00\tD1\tCustom spray\n",
        "ENDTRNS\n",
        "TRNS\t3\tCHECK\t01/10/2026\tFarm Checking\tMain Street Properties\t-200.00\t1042\tBarn rent\n",
        "SPL\t4\tCHECK\t01/10/2026\tRent Expense\tMain Street Properties\t200.00\t1042\tBarn rent\n",
        "ENDTRNS\n",
    );
    let db_pay = Arc::new(TenantDb::open(dir.path().join("payee.sqlite")).unwrap());
    let co_farm = CompanyCode::new("FARM");
    let rep_pay1 = QuickBooksImporter::import_payload(
        payee_iif,
        &db_pay,
        &QuickBooksImportOptions {
            company: co_farm.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_pay1.committed);

    let payee_changed = payee_iif.replace("Main Street Properties", "West Street Properties");
    let rep_pay2 = QuickBooksImporter::import_payload(
        &payee_changed,
        &db_pay,
        &QuickBooksImportOptions {
            company: co_farm.clone(),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !rep_pay2.committed && rep_pay2.errors.iter().any(|e| e.contains("Re-import conflict")),
        "payee edit on re-import should fail closed: {rep_pay2:#?}"
    );

    let ws_farm = BooksWorkspace::open_read_only(Arc::clone(&db_pay), co_farm).unwrap();
    let zip = build_accountant_zip_bytes_extended(
        &ws_farm,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        false,
    )
    .unwrap();
    let files = unpack_zip(&zip.zip_bytes);
    let pnl_cash = String::from_utf8(files["01_profit_and_loss_cash.csv"].clone()).unwrap();
    let sched_f = String::from_utf8(files["06_schedule_f_form_1040.csv"].clone()).unwrap();
    assert!(pnl_cash.contains("Schedule F Line 7"), "{pnl_cash}");
    assert!(
        sched_f.contains("7,Custom hire (machine work) income,640.00"),
        "4300 Custom Application Income should land on Line 7 in Schedule F too:\n{sched_f}"
    );

    // 4. Blank-ID rapid deposit recognitions with distinct memos both persist ($1000 -> $900 -> $800).
    record_customer_deposit(
        &ws_farm,
        RecordCustomerDepositRequest {
            deposit_id: "DEP-MILESTONE".into(),
            date: d(2026, 1, 15),
            customer_id: "CUST-1".into(),
            customer_name: "Acme Ag".into(),
            deposit_account: "1100".into(),
            deferred_revenue_account: None,
            target_revenue_account: None,
            amount: dec("1000.00"),
            reference_order_id: None,
            description: "Custom build retainer".into(),
            dimensions: None,
            sign_off: sign_off.clone(),
        },
    )
    .unwrap();
    let r1 = recognize_customer_deposit(
        &ws_farm,
        RecognizeCustomerDepositRequest {
            recognition_id: String::new(),
            deposit_id: "DEP-MILESTONE".into(),
            date: d(2026, 1, 20),
            amount: dec("100.00"),
            revenue_account: Some("4300".into()),
            apply_to_invoice_id: None,
            memo: "Machining".into(),
            dimensions: None,
            sign_off: sign_off.clone(),
        },
    )
    .unwrap();
    let r2 = recognize_customer_deposit(
        &ws_farm,
        RecognizeCustomerDepositRequest {
            recognition_id: String::new(),
            deposit_id: "DEP-MILESTONE".into(),
            date: d(2026, 1, 20),
            amount: dec("100.00"),
            revenue_account: Some("4300".into()),
            apply_to_invoice_id: None,
            memo: "Assembly".into(),
            dimensions: None,
            sign_off: sign_off.clone(),
        },
    )
    .unwrap();
    assert_eq!(r1.remaining_amount, dec("900.00"));
    assert_eq!(r2.remaining_amount, dec("800.00"));
    assert_eq!(r2.recognitions.len(), 2);

    // 5. Final-year HY MACRS disposal on 5-year $50,000 asset yields $2,880 (not double-halved $1,440).
    let tractor = register_fixed_asset(
        &ws_farm,
        serde_json::from_value::<RegisterFixedAssetRequest>(serde_json::json!({
            "asset_id": "FA-TRAC-5YR",
            "name": "Utility Tractor",
            "category": "Machinery",
            "in_service_date": "2021-05-01",
            "cost_basis": "50000.00",
            "salvage_value": "0.00",
            "useful_life_months": 60,
            "method": "macrs5",
            "section_179_election": "0.00",
            "bonus_depreciation_rate_override": "0.00",
            "sign_off": sign_off
        }))
        .unwrap(),
    )
    .unwrap();
    let (_, final_yr_depr, rec_yr) = compute_asset_year_depreciation(
        &tractor,
        2026,
        dec("47120.00"),
        Some(2026),
        Currency::USD,
    );
    assert_eq!(rec_yr, 6);
    assert_eq!(final_yr_depr, dec("2880.00"));

    // 6. Repeated loan_id rejects changed payment_frequency; Form 943 string parses without flag;
    //    unquoted thousands separator CSV row is rejected.
    let loan_req = |freq: PaymentFrequency| RegisterLoanRequest {
        loan_id: "LOAN-FREQ-1".into(),
        lender_name: "Prairie Bank".into(),
        loan_kind: LoanKind::TermLoan,
        liability_account: Some("2500".into()),
        origination_date: d(2026, 1, 2),
        original_principal: dec("10000.00"),
        credit_limit: None,
        apr_percent: dec("6.0"),
        maturity_date: d(2029, 1, 2),
        payment_frequency: freq,
        term_periods: Some(36),
        proceeds_account: None,
        enterprise_tag: None,
        is_mortgage: Some(false),
        notes: String::new(),
        sign_off: sign_off.clone(),
    };
    register_loan(&ws_farm, loan_req(PaymentFrequency::Monthly)).unwrap();
    assert!(
        register_loan(&ws_farm, loan_req(PaymentFrequency::Quarterly)).is_err(),
        "reused loan_id with changed payment_frequency should fail closed"
    );

    let ws_pr = BooksWorkspace::open_on_tenant_db(
        Arc::new(TenantDb::open(dir.path().join("pr943.sqlite")).unwrap()),
        CompanyCode::new("FARM943"),
        dir.path().join("pr-att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let pr_943 = import_payroll_register(
        &ws_pr,
        PayrollRegisterImportV2Request {
            batch_id: "PR-943-STR".into(),
            provider_name: "Gusto".into(),
            pay_period_start: d(2026, 3, 1),
            pay_period_end: d(2026, 3, 15),
            posting_date: d(2026, 3, 15),
            bank_account: "1100".into(),
            lines: vec![PayrollLineV2Input {
                cost_center: "Orchard".into(),
                enterprise_tag: Some("orchard".into()),
                gross_wages: dec("1000.00"),
                is_h2a_exempt: false,
                h2a_exempt_wages: Some(dec("0.00")),
                employer_taxes: dec("76.50"),
                employee_withholdings: dec("150.00"),
                net_pay: dec("850.00"),
            }],
            tax_remittance_date: None,
            payroll_form: "Form 943".into(),
            is_agricultural_form_943: false,
            sign_off: sign_off.clone(),
        },
    )
    .unwrap();
    assert_eq!(pr_943.payroll_form, "943");
    assert!(pr_943.is_agricultural_form_943);

    let malformed_csv = "Date,Description,Amount,Reference\n2026-03-01,Deposit,1,234.56,REF-1\n";
    assert!(
        import_statement(
            &ws_farm,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::Csv,
                source_label: "irregular.csv".into(),
                sign_convention: None,
                statement_id: Some("STMT-IRR".into()),
                period_start: None,
                period_end: None,
                opening_balance: None,
                closing_balance: None,
                raw_content: Some(malformed_csv.into()),
                lines: vec![],
                sign_off,
            },
        )
        .is_err(),
        "unquoted thousands-separator row with extra columns should fail closed"
    );
}

#[test]
fn overlapping_iif_multi_invoice_cash_rounding_eur_roundtrip_and_spraying_chemicals() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Overlapping IIF files & duplicated TRNSID inside one file must never double-post,
    //    and conflicting payload on a repeated TRNSID must fail atomically.
    let base_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tOwner Equity\tEQUITY\t3000\n",
        "ACCNT\tRent\tEXP\t6100\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t1001\tDEPOSIT\t01/01/2026\tChecking\tOwner\t25000.00\tOPEN-1\tOpening\n",
        "SPL\t1002\tDEPOSIT\t01/01/2026\tOwner Equity\tOwner\t-25000.00\tOPEN-1\tOpening\n",
        "ENDTRNS\n",
        "TRNS\t1005\tCHECK\t01/05/2026\tChecking\tLandlord\t-1850.00\t1042\tJan Rent\n",
        "SPL\t1006\tCHECK\t01/05/2026\tRent\tLandlord\t1850.00\t1042\tJan Rent\n",
        "ENDTRNS\n",
    );
    let overlap_dir = dir.path().join("overlap");
    std::fs::create_dir_all(&overlap_dir).unwrap();
    std::fs::write(overlap_dir.join("month.iif"), base_iif).unwrap();
    std::fs::write(
        overlap_dir.join("week.iif"),
        concat!(
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
            "ACCNT\tChecking\tBANK\t1100\n",
            "ACCNT\tOwner Equity\tEQUITY\t3000\n",
            "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
            "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
            "!ENDTRNS\n",
            "TRNS\t1001\tDEPOSIT\t01/01/2026\tChecking\tOwner\t25000.00\tOPEN-1\tOpening\n",
            "SPL\t1002\tDEPOSIT\t01/01/2026\tOwner Equity\tOwner\t-25000.00\tOPEN-1\tOpening\n",
            "ENDTRNS\n",
        ),
    )
    .unwrap();
    let opts = |co: &str| QuickBooksImportOptions {
        company: CompanyCode::new(co),
        currency: Currency::USD,
        format: QuickBooksFormat::Auto,
        commit: true,
        ..Default::default()
    };

    let db_ov = Arc::new(TenantDb::open(dir.path().join("ov.sqlite")).unwrap());
    let rep_ov = QuickBooksImporter::import_path(&overlap_dir, &db_ov, &opts("OV1")).unwrap();
    assert!(rep_ov.committed, "{rep_ov:#?}");
    assert_eq!(rep_ov.transactions, 2);
    assert!(!rep_ov.source_trial_balance_verified);
    assert_eq!(rep_ov.source_tie_out_status, "no_source_trial_balance_supplied");
    let ws_ov = BooksWorkspace::open_read_only(Arc::clone(&db_ov), CompanyCode::new("OV1")).unwrap();
    let accts_ov = list_accounts(&ws_ov, d(2026, 1, 31)).unwrap();
    assert_eq!(
        accts_ov.iter().find(|a| a.code.as_str() == "1100").unwrap().balance,
        dec("23150.00")
    );
    assert_eq!(
        accts_ov.iter().find(|a| a.code.as_str() == "6100").unwrap().balance,
        dec("1850.00")
    );

    let conflict_iif = format!(
        "{base_iif}TRNS\t1005\tCHECK\t01/05/2026\tChecking\tLandlord\t-1950.00\t1042\tJan Rent\nSPL\t1006\tCHECK\t01/05/2026\tRent\tLandlord\t1950.00\t1042\tJan Rent\nENDTRNS\n"
    );
    let cf_path = dir.path().join("conflict.iif");
    std::fs::write(&cf_path, conflict_iif).unwrap();
    let db_cf = Arc::new(TenantDb::open(dir.path().join("cf.sqlite")).unwrap());
    let rep_cf = QuickBooksImporter::import_path(&cf_path, &db_cf, &opts("CF1")).unwrap();
    assert!(!rep_cf.committed);
    assert_eq!(rep_cf.journals_persisted, 0);
    assert!(rep_cf.errors.iter().any(|e| e.contains("conflicts")));

    // 2. Multi-invoice $1,000 receipt ($640 + $360) and 3x$1,000 installments on a 3-line $3,000 invoice
    //    must report exact cash income ($1,000 and $3,000) before AND after IIF export/re-import,
    //    and "Spraying Chemicals" must map to Schedule F Line 11 (Chemicals), not Line 13.
    let multi_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tChecking\tBANK\t1100\n",
        "ACCNT\tAccounts Receivable\tAR\t1200\n",
        "ACCNT\tOrchard Sales\tINC\t4100\n",
        "ACCNT\tCustom Spraying Income\tINC\t4300\n",
        "ACCNT\tSpraying Chemicals\tEXP\t5210\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
        "!ENDTRNS\n",
        "TRNS\t2001\tINVOICE\t02/01/2026\tAccounts Receivable\tGrower A\t640.00\tINV-A1\tApples\n",
        "SPL\t2002\tINVOICE\t02/01/2026\tOrchard Sales\tGrower A\t-640.00\tINV-A1\tApples\n",
        "ENDTRNS\n",
        "TRNS\t2003\tINVOICE\t02/02/2026\tAccounts Receivable\tGrower A\t360.00\tINV-A2\tCustom Spray\n",
        "SPL\t2004\tINVOICE\t02/02/2026\tCustom Spraying Income\tGrower A\t-360.00\tINV-A2\tCustom Spray\n",
        "ENDTRNS\n",
        "TRNS\t2005\tPAYMENT\t02/10/2026\tChecking\tGrower A\t1000.00\tPMT-A\tPayment for INV-A1 and INV-A2\n",
        "SPL\t2006\tPAYMENT\t02/10/2026\tAccounts Receivable\tGrower A\t-1000.00\tPMT-A\tPayment for INV-A1 and INV-A2\n",
        "ENDTRNS\n",
        "TRNS\t2010\tINVOICE\t03/01/2026\tAccounts Receivable\tGrower B\t3000.00\tINV-B1\tThree-lot sale\n",
        "SPL\t2011\tINVOICE\t03/01/2026\tOrchard Sales\tGrower B\t-1000.00\tINV-B1\tLot 1\n",
        "SPL\t2012\tINVOICE\t03/01/2026\tOrchard Sales\tGrower B\t-1000.00\tINV-B1\tLot 2\n",
        "SPL\t2013\tINVOICE\t03/01/2026\tOrchard Sales\tGrower B\t-1000.00\tINV-B1\tLot 3\n",
        "ENDTRNS\n",
        "TRNS\t2020\tPAYMENT\t03/10/2026\tChecking\tGrower B\t1000.00\tPMT-B1\tInstallment 1 INV-B1\n",
        "SPL\t2021\tPAYMENT\t03/10/2026\tAccounts Receivable\tGrower B\t-1000.00\tPMT-B1\tInstallment 1 INV-B1\n",
        "ENDTRNS\n",
        "TRNS\t2022\tPAYMENT\t03/20/2026\tChecking\tGrower B\t1000.00\tPMT-B2\tInstallment 2 INV-B1\n",
        "SPL\t2023\tPAYMENT\t03/20/2026\tAccounts Receivable\tGrower B\t-1000.00\tPMT-B2\tInstallment 2 INV-B1\n",
        "ENDTRNS\n",
        "TRNS\t2024\tPAYMENT\t03/30/2026\tChecking\tGrower B\t1000.00\tPMT-B3\tInstallment 3 INV-B1\n",
        "SPL\t2025\tPAYMENT\t03/30/2026\tAccounts Receivable\tGrower B\t-1000.00\tPMT-B3\tInstallment 3 INV-B1\n",
        "ENDTRNS\n",
        "TRNS\t2030\tCHECK\t03/15/2026\tChecking\tAg Chem Co\t-450.00\t501\tSpraying chemicals\n",
        "SPL\t2031\tCHECK\t03/15/2026\tSpraying Chemicals\tAg Chem Co\t450.00\t501\tSpraying chemicals\n",
        "ENDTRNS\n",
    );
    let multi_path = dir.path().join("multi.iif");
    std::fs::write(&multi_path, multi_iif).unwrap();
    let db_m = Arc::new(TenantDb::open(dir.path().join("multi.sqlite")).unwrap());
    let rep_m = QuickBooksImporter::import_path(&multi_path, &db_m, &opts("FM1")).unwrap();
    assert!(rep_m.committed, "{rep_m:#?}");
    let ws_m = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_m),
        CompanyCode::new("FM1"),
        dir.path().join("m-att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    assert!(verify_workspace(&ws_m).unwrap().passed);

    let cash_stmts = financial_statements(&ws_m, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash).unwrap();
    assert_eq!(cash_stmts.income_statement.total_revenue, dec("4000.00"));
    let sched_f = build_schedule_f_report(&ws_m, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash).unwrap();
    assert_eq!(sched_f.gross_farm_income_line_9, dec("4000.00"));
    assert_eq!(
        sched_f.part_ii_expenses.iter().find(|l| l.line == "11").unwrap().amount,
        dec("450.00"),
        "Spraying Chemicals must map to Schedule F Line 11, not Line 13"
    );

    // Export IIF and re-import into a fresh tenant: full $4,000 cash revenue must survive round-trip.
    let iif_out = export_quickbooks_iif(&ws_m, None, None).unwrap();
    let exported_path = dir.path().join("exported.iif");
    std::fs::write(&exported_path, &iif_out.content).unwrap();
    let db_rt = Arc::new(TenantDb::open(dir.path().join("multi_exported.sqlite")).unwrap());
    let rep_rt = QuickBooksImporter::import_path(&exported_path, &db_rt, &opts("FM2")).unwrap();
    assert!(rep_rt.committed, "{rep_rt:#?}");
    let ws_rt = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_rt),
        CompanyCode::new("FM2"),
        dir.path().join("rt-att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let cash_rt = financial_statements(&ws_rt, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash).unwrap();
    assert_eq!(cash_rt.income_statement.total_revenue, dec("4000.00"));

    // 3. EUR bill carries USD functional_amount=1488.60 in Books metadata and preserves EUR @ 1.20 across IIF round-trip.
    let eur_iif = concat!(
        "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
        "ACCNT\tAccounts Payable\tAP\t2100\n",
        "ACCNT\tParts Expense\tEXP\t5100\n",
        "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE\n",
        "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE\n",
        "!ENDTRNS\n",
        "TRNS\t441\tBILL\t01/15/2026\tAccounts Payable\tEuro Seals GmbH\t-1240.50\tBILL-441\tSeals\tEUR\t1.20\n",
        "SPL\t442\tBILL\t01/15/2026\tParts Expense\tEuro Seals GmbH\t1240.50\tBILL-441\tSeals\tEUR\t1.20\n",
        "ENDTRNS\n",
    );
    let eu_path = dir.path().join("eur.iif");
    std::fs::write(&eu_path, eur_iif).unwrap();
    let db_eu = Arc::new(TenantDb::open(dir.path().join("eu.sqlite")).unwrap());
    let rep_eu = QuickBooksImporter::import_path(&eu_path, &db_eu, &opts("EU1")).unwrap();
    assert!(rep_eu.committed, "{rep_eu:#?}");
    let ws_eu = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_eu),
        CompanyCode::new("EU1"),
        dir.path().join("eu-att"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    let bills_eu = list_vendor_bills(&ws_eu, d(2026, 1, 31)).unwrap();
    assert_eq!(bills_eu.bills.len(), 1);
    assert_eq!(bills_eu.bills[0].currency, Some(Currency::EUR));
    assert_eq!(bills_eu.bills[0].amount, dec("1240.50"));
    assert_eq!(bills_eu.bills[0].functional_amount, Some(dec("1488.60")));
    assert_eq!(bills_eu.total_open_bills, dec("1488.60"));
    assert!(bills_eu.reconciles_to_gl);

    let eu_iif_out = export_quickbooks_iif(&ws_eu, None, None).unwrap();
    assert!(eu_iif_out.content.contains("CURRENCY\tEXCHRATE"));
    assert!(eu_iif_out.content.contains("\tEUR\t1.2"));
    let eu_rt_path = dir.path().join("eu-rt.iif");
    std::fs::write(&eu_rt_path, &eu_iif_out.content).unwrap();
    let db_eu2 = Arc::new(TenantDb::open(dir.path().join("eu2.sqlite")).unwrap());
    let rep_eu2 = QuickBooksImporter::import_path(&eu_rt_path, &db_eu2, &opts("EU2")).unwrap();
    assert!(rep_eu2.committed, "{rep_eu2:#?}");
    let ws_eu2 = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_eu2),
        CompanyCode::new("EU2"),
        dir.path().join("eu2-att"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    let bills_eu2 = list_vendor_bills(&ws_eu2, d(2026, 1, 31)).unwrap();
    assert_eq!(bills_eu2.bills[0].currency, Some(Currency::EUR));
    assert_eq!(bills_eu2.bills[0].amount, dec("1240.50"));
    assert_eq!(bills_eu2.bills[0].functional_amount, Some(dec("1488.60")));

    // 4. Explicit-zero Trial Balance CSV without a TOTAL row must reject a $640 AR/Sales mismatch.
    let mismatch_dir = dir.path().join("salestb");
    std::fs::create_dir_all(&mismatch_dir).unwrap();
    std::fs::write(
        mismatch_dir.join("ledger.iif"),
        concat!(
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
            "ACCNT\tChecking\tBANK\t1100\n",
            "ACCNT\tAccounts Receivable\tAR\t1200\n",
            "ACCNT\tOrchard Sales\tINC\t4100\n",
            "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
            "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
            "!ENDTRNS\n",
            "TRNS\t1\tINVOICE\t01/10/2026\tAccounts Receivable\tBuyer\t640.00\tINV-1\tApples\n",
            "SPL\t2\tINVOICE\t01/10/2026\tOrchard Sales\tBuyer\t-640.00\tINV-1\tApples\n",
            "ENDTRNS\n",
            "TRNS\t3\tDEPOSIT\t01/15/2026\tChecking\tBuyer\t640.00\tDEP-1\tMisclassified cash sale\n",
            "SPL\t4\tDEPOSIT\t01/15/2026\tOrchard Sales\tBuyer\t-640.00\tDEP-1\tMisclassified cash sale\n",
            "ENDTRNS\n",
        ),
    )
    .unwrap();
    std::fs::write(
        mismatch_dir.join("trial_balance.csv"),
        "Account Number,Account,Debit,Credit\n\
         1100,Checking,640.00,0.00\n\
         1200,Accounts Receivable,0.00,0.00\n\
         4100,Orchard Sales,0.00,640.00\n",
    )
    .unwrap();
    let db_tb = Arc::new(TenantDb::open(dir.path().join("salestb.sqlite")).unwrap());
    let rep_tb = QuickBooksImporter::import_path(&mismatch_dir, &db_tb, &opts("TB1")).unwrap();
    assert!(!rep_tb.committed, "conflicting explicit-zero TB must block commit: {rep_tb:#?}");
    assert!(!rep_tb.source_trial_balance_verified);
    assert_eq!(rep_tb.journals_persisted, 0);

    // 5. Cash-only 2026 collection of a Dec 2025 invoice must still surface inferred Schedule F
    //    mapping in manifest.json review_exceptions and map "Orchard Spray Services" to Line 7.
    let season_path = dir.path().join("season.iif");
    std::fs::write(
        &season_path,
        concat!(
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
            "ACCNT\tChecking\tBANK\t1100\n",
            "ACCNT\tAccounts Receivable\tAR\t1200\n",
            "ACCNT\tOrchard Spray Services\tINC\t4000\n",
            "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
            "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
            "!ENDTRNS\n",
            "TRNS\t1\tINVOICE\t12/20/2025\tAccounts Receivable\tNeighbor\t640.00\tINV-25\tSpray\n",
            "SPL\t2\tINVOICE\t12/20/2025\tOrchard Spray Services\tNeighbor\t-640.00\tINV-25\tSpray\n",
            "ENDTRNS\n",
            "TRNS\t3\tPAYMENT\t01/15/2026\tChecking\tNeighbor\t640.00\tPMT-26\tPayment for INV-25\n",
            "SPL\t4\tPAYMENT\t01/15/2026\tAccounts Receivable\tNeighbor\t-640.00\tPMT-26\tPayment for INV-25\n",
            "ENDTRNS\n",
        ),
    )
    .unwrap();
    let db_sea = Arc::new(TenantDb::open(dir.path().join("season.sqlite")).unwrap());
    let rep_sea = QuickBooksImporter::import_path(&season_path, &db_sea, &opts("SEA1")).unwrap();
    assert!(rep_sea.committed, "{rep_sea:#?}");
    let ws_sea = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_sea),
        CompanyCode::new("SEA1"),
        dir.path().join("sea-att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let sea_zip = build_accountant_zip_bytes_extended(
        &ws_sea,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        true,
    )
    .unwrap();
    let sea_files = unpack_zip(&sea_zip.zip_bytes);
    let sea_sched_f = String::from_utf8(sea_files["06_schedule_f_form_1040.csv"].clone()).unwrap();
    assert!(
        sea_sched_f.contains("7,Custom hire (machine work) income,640.00"),
        "Orchard Spray Services should map to Line 7:\n{sea_sched_f}"
    );
    let sea_manifest = String::from_utf8(sea_files["manifest.json"].clone()).unwrap();
    assert!(
        sea_manifest.contains("Account 4000"),
        "cash-only 2026 receipt on account 4000 without explicit tax_line_hint must appear in review_exceptions:\n{sea_manifest}"
    );
}

#[test]
fn account_number_collisions_preserve_subtypes_due_dates_and_companion_stock_layers() {
    let dir = tempfile::tempdir().unwrap();
    let opts = |co: &str| QuickBooksImportOptions {
        company: CompanyCode::new(co),
        currency: Currency::USD,
        format: QuickBooksFormat::Auto,
        commit: true,
        actor_id: "tester".into(),
        as_of_date: d(2026, 1, 31),
        expected_tb: None,
        business_profile: None,
    };

    // 1. Account number collision (1500 Prepaid Insurance OCASSET, 6520 Spray Chemicals EXP,
    //    and 1300 Prepaid Insurance OCASSET) must NOT fabricate fixed assets, depreciation, or
    //    inventory variances, and explicit bill DUEDATE / TERMS Net 10 must be preserved.
    let make_iif = |ins_code: &str, chem_code: &str| {
        format!(
            concat!(
                "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
                "ACCNT\tChecking\tBANK\t1100\n",
                "ACCNT\tPrepaid Insurance\tOCASSET\t{ins}\n",
                "ACCNT\tAccounts Payable\tAP\t2100\n",
                "ACCNT\tOpening Balance Equity\tEQUITY\t3000\n",
                "ACCNT\tSpray Chemicals\tEXP\t{chem}\n",
                "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tDUEDATE\tTERMS\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
                "!SPL\tSPLID\tTRNSTYPE\tDATE\tDUEDATE\tTERMS\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
                "!ENDTRNS\n",
                "TRNS\t1\tGENERAL JOURNAL\t01/01/2026\t\t\tPrepaid Insurance\t\t7100.00\tOPEN-1\tPrepaid crop insurance\n",
                "SPL\t2\tGENERAL JOURNAL\t01/01/2026\t\t\tOpening Balance Equity\t\t-7100.00\tOPEN-1\tPrepaid crop insurance\n",
                "ENDTRNS\n",
                "TRNS\t3\tBILL\t01/10/2026\t01/20/2026\tNet 10\tAccounts Payable\tAg Supply\t-1240.50\tBILL-10\tSpraying supplies\n",
                "SPL\t4\tBILL\t01/10/2026\t\t\tSpray Chemicals\tAg Supply\t1240.50\tBILL-10\tSpraying supplies\n",
                "ENDTRNS\n",
            ),
            ins = ins_code,
            chem = chem_code,
        )
    };

    for (tag, ins_code, chem_code) in [
        ("neutral", "1355", "6100"),
        ("collision", "1500", "6520"),
        ("invcode", "1300", "6520"),
    ] {
        let p = dir.path().join(format!("{tag}.iif"));
        std::fs::write(&p, make_iif(ins_code, chem_code)).unwrap();
        let db = Arc::new(TenantDb::open(dir.path().join(format!("{tag}.sqlite"))).unwrap());
        let rep = QuickBooksImporter::import_path(&p, &db, &opts(tag)).unwrap();
        assert!(rep.committed, "{tag}: {rep:#?}");
        assert!(
            !rep.warnings.iter().any(|w| w.contains("FIFO layers")),
            "{tag}: Prepaid Insurance must not trigger FIFO inventory warning: {:?}",
            rep.warnings
        );

        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            CompanyCode::new(tag),
            dir.path().join(format!("{tag}-att")),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        assert!(verify_workspace(&ws).unwrap().passed, "{tag} verify failed");

        let bills = list_vendor_bills(&ws, d(2026, 12, 31)).unwrap();
        assert_eq!(bills.bills[0].due_date, d(2026, 1, 20), "{tag} bill due date");

        let zip = build_accountant_zip_bytes_extended(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            "ag_farm",
            true,
        )
        .unwrap();
        let files = unpack_zip(&zip.zip_bytes);
        let bs_csv = String::from_utf8(files["03_balance_sheet.csv"].clone()).unwrap();
        assert!(
            bs_csv.contains("Prepaid Insurance,Asset,7100.00,current"),
            "{tag} BS must classify Prepaid Insurance as current:\n{bs_csv}"
        );
        assert!(
            !bs_csv.contains("7100.00,long_term"),
            "{tag} BS must NOT classify Prepaid Insurance as long_term:\n{bs_csv}"
        );
        let fa_csv = String::from_utf8(files["08_fixed_assets_depreciation.csv"].clone()).unwrap();
        assert_eq!(
            fa_csv.lines().count(),
            1,
            "{tag} fixed assets CSV must have header only (zero false equipment/depreciation):\n{fa_csv}"
        );
    }

    // 2. IIF + companion stock-layers CSV export and re-import preserves multi-layer FIFO stock
    //    without duplicating opening equity, auto-creates CompanyRecord, and passes verify + CPA ZIP.
    let db_src = Arc::new(TenantDb::open(dir.path().join("stock_src.sqlite")).unwrap());
    let src_co = CompanyCode::new("SHOP");
    db_src
        .with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, src_co.as_str(), BusinessProfile::SmbGeneral)?;
            let co: bomcad_master::CompanyRecord = serde_json::from_value(serde_json::json!({
                "company_code": "SHOP",
                "legal_name": "Maple Spoke",
                "business_profile": "smb_general",
                "base_currency": "USD"
            }))
            .unwrap();
            MasterStore::create(tx, &co)?;
            let item: ItemRecord = serde_json::from_value(serde_json::json!({
                "company": "SHOP",
                "id": "PART-A",
                "sku": "PART-A",
                "name": "Valve Body",
                "kind": "purchased",
                "base_unit": "ea",
                "valuation_method": "fifo",
                "standard_unit_cost_6dp": "4.000000",
                "default_sell_price": "15.00"
            }))
            .unwrap();
            MasterStore::create(tx, &item)?;
            Ok(())
        })
        .unwrap();
    let admin = bomcad_erp_core::Actor::system_admin("owner");
    let policy = bomcad_ledger::LedgerPolicy::new(Currency::USD);
    for (i, (date, qty, cost, ref_id)) in [
        (d(2026, 1, 2), 10, dec("4.00"), "OPEN-LOT1"),
        (d(2026, 1, 5), 5, dec("6.00"), "PO-LOT2"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut req = bomcad_ledger::MovementRequest::goods_receipt_po(
            src_co.clone(),
            bomcad_erp_core::PlantId::new("MAIN"),
            "BIN1",
            "PART-A",
            bomcad_erp_core::Qty::each(qty),
            cost,
            date,
            ref_id,
        );
        if i == 0 {
            req.movement_type = bomcad_ledger::MovementType::OpeningStock;
        }
        bomcad_ledger::LedgerService::post_movement(db_src.as_ref(), &admin, &policy, req).unwrap();
    }

    let ws_src = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_src),
        src_co,
        dir.path().join("src-att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let exported = export_quickbooks_iif(&ws_src, None, None).unwrap();
    assert_eq!(exported.stock_layer_count, 2);
    let out_iif = dir.path().join("exit.iif");
    let out_layers = out_iif.with_extension("stock-layers.csv");
    std::fs::write(&out_iif, &exported.content).unwrap();
    std::fs::write(&out_layers, exported.stock_layers_csv.as_ref().unwrap()).unwrap();

    // Re-import into a brand-new tenant: sibling .stock-layers.csv auto-discovers, ties out $70.00
    // (10*$4 + 5*$6) to GL 1300 without duplicating equity, creates CompanyRecord, and verifies clean.
    let db_dst = Arc::new(TenantDb::open(dir.path().join("stock_dst.sqlite")).unwrap());
    let rep_dst = QuickBooksImporter::import_path(&out_iif, &db_dst, &opts("SHOP2")).unwrap();
    assert!(rep_dst.committed, "{rep_dst:#?}");
    assert_eq!(rep_dst.stock_layers_persisted, 2);
    assert!(rep_dst.errors.is_empty());
    assert!(
        db_dst
            .with_reader(|c| MasterStore::get::<bomcad_master::CompanyRecord>(c, "SHOP2"))
            .unwrap()
            .is_some(),
        "migration commit must register CompanyRecord"
    );

    let ws_dst = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_dst),
        CompanyCode::new("SHOP2"),
        dir.path().join("dst-att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let ver_dst = verify_workspace(&ws_dst).unwrap();
    assert!(ver_dst.passed, "re-imported stock tenant must verify clean: {ver_dst:#?}");
    let dst_zip = build_accountant_zip_bytes_extended(
        &ws_dst,
        d(2026, 1, 1),
        d(2026, 1, 31),
        "smb_general",
        false,
    )
    .unwrap();
    assert!(!dst_zip.zip_bytes.is_empty());

    // Tampering with stock-layers CSV so it disagrees with GL inventory must fail closed.
    let bad_layers = dir.path().join("bad-layers.csv");
    std::fs::write(
        &bad_layers,
        exported.stock_layers_csv.as_ref().unwrap().replace("40.00", "41.00"),
    )
    .unwrap();
    let db_bad = Arc::new(TenantDb::open(dir.path().join("stock_bad.sqlite")).unwrap());
    let rep_bad = QuickBooksImporter::import_path_with_stock_layers(
        &out_iif,
        Some(&bad_layers),
        &db_bad,
        &opts("SHOP3"),
    )
    .unwrap();
    assert!(!rep_bad.committed);
    assert!(rep_bad.errors.iter().any(|e| e.contains("differs from imported GL inventory")));
}

#[test]
fn iif_export_preserves_over_50_items_sold_out_catalog_and_stock_layers_reimport_is_order_invariant_and_fails_on_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let db_src = Arc::new(TenantDb::open(dir.path().join("cat_src.sqlite")).unwrap());
    let src_co = CompanyCode::new("CAT1");
    db_src
        .with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, src_co.as_str(), BusinessProfile::SmbGeneral)?;
            let co: bomcad_master::CompanyRecord = serde_json::from_value(serde_json::json!({
                "company_code": "CAT1",
                "legal_name": "Maple Spoke 65 Items",
                "business_profile": "smb_general",
                "base_currency": "USD"
            }))
            .unwrap();
            MasterStore::create(tx, &co)?;
            for n in 1..=65 {
                let id = format!("SKU-{n:03}");
                let item: ItemRecord = serde_json::from_value(serde_json::json!({
                    "company": "CAT1",
                    "id": id,
                    "sku": format!("BIKE-{n:03}"),
                    "name": format!("Part Name {n:03}"),
                    "kind": "purchased",
                    "base_unit": "ea",
                    "valuation_method": "fifo",
                    "standard_unit_cost_6dp": "10.000000",
                    "default_sell_price": format!("{}.50", 20 + n)
                }))
                .unwrap();
                MasterStore::create(tx, &item)?;
            }
            Ok(())
        })
        .unwrap();

    let admin = bomcad_erp_core::Actor::system_admin("owner");
    let policy = bomcad_ledger::LedgerPolicy::new(Currency::USD);
    // Receive stock for 64 of the 65 items (leaving SKU-065 sold-out / 0 on-hand).
    for n in 1..=64 {
        let mut req = bomcad_ledger::MovementRequest::goods_receipt_po(
            src_co.clone(),
            bomcad_erp_core::PlantId::new("MAIN"),
            "BIN1",
            format!("SKU-{n:03}"),
            bomcad_erp_core::Qty::each(1),
            dec("10.00"),
            d(2026, 1, 5),
            format!("OPEN-{n:03}"),
        );
        req.movement_type = bomcad_ledger::MovementType::OpeningStock;
        bomcad_ledger::LedgerService::post_movement(db_src.as_ref(), &admin, &policy, req).unwrap();
    }

    let ws_src = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_src),
        src_co,
        dir.path().join("cat-att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let exported = export_quickbooks_iif(&ws_src, None, None).unwrap();
    let csv = exported.stock_layers_csv.as_ref().unwrap();
    assert!(csv.starts_with("layer_id,part_id,sku,name,"), "missing layer_id column: {csv}");
    assert!(csv.contains("Part Name 064"), "missing item > 50 in stock-layers export");
    assert!(csv.contains("Part Name 065"), "missing 0-qty sold-out item in stock-layers export");
    assert!(csv.contains("85.50"), "missing default_sell_price for item 65");

    let out_iif = dir.path().join("cat.iif");
    let out_layers = out_iif.with_extension("stock-layers.csv");
    std::fs::write(&out_iif, &exported.content).unwrap();
    std::fs::write(&out_layers, csv).unwrap();

    let db_dst = Arc::new(TenantDb::open(dir.path().join("cat_dst.sqlite")).unwrap());
    let rep = QuickBooksImporter::import_path(
        &out_iif,
        &db_dst,
        &QuickBooksImportOptions {
            company: CompanyCode::new("CAT2"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep.committed, "{rep:#?}");
    assert_eq!(rep.stock_layers_persisted, 64);
    let restored_65 = db_dst
        .with_reader(|c| MasterStore::get::<ItemRecord>(c, "SKU-065"))
        .unwrap()
        .expect("sold-out SKU-065 must survive round-trip");
    assert_eq!(restored_65.data.name, "Part Name 065");
    assert_eq!(restored_65.data.sku, "BIKE-065");
    assert_eq!(restored_65.data.default_sell_price, dec("85.50"));

    // Standalone multi-date stock-layers CSV:
    // 1) Per-date opening GL journals tie out at an intermediate cutoff (2026-01-10) AND have $0 COGS variance.
    // 2) Re-importing with reversed row order persists 0 new layers (never doubles 15 -> 30).
    // 3) Mutating 5 x $14 = $70 -> 7 x $10 = $70 fails closed with conflict error.
    let multi_csv = "\
part_id,sku,name,plant,storage_location,lot_id,serial_no,received_date,unit,remaining_qty,unit_cost,remaining_value,valuation_method,inventory_class,default_sell_price
PART-M,PM-1,Valve Body,P1,RAW,LOT-1,,2026-01-05,ea,10,10.00,100.00,fifo,raw,25.00
PART-M,PM-1,Valve Body,P1,RAW,LOT-2,,2026-01-12,ea,5,14.00,70.00,fifo,raw,25.00
";
    let multi_path = dir.path().join("multi.stock-layers.csv");
    std::fs::write(&multi_path, multi_csv).unwrap();
    let db_m = Arc::new(TenantDb::open(dir.path().join("multi.sqlite")).unwrap());
    let m_opts = QuickBooksImportOptions {
        company: CompanyCode::new("MFG1"),
        commit: true,
        as_of_date: d(2026, 1, 31),
        ..Default::default()
    };
    let r1 = QuickBooksImporter::import_path(&multi_path, &db_m, &m_opts).unwrap();
    assert!(r1.committed, "{r1:#?}");
    assert_eq!(r1.stock_layers_persisted, 2);

    let ws_m = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_m),
        CompanyCode::new("MFG1"),
        dir.path().join("m-att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    // Intermediate cutoff 2026-01-10 sees only LOT-1 ($100) in both stock ledger and GL.
    let zip_mid = build_accountant_zip_bytes_extended(
        &ws_m,
        d(2026, 1, 1),
        d(2026, 1, 10),
        "smb_general",
        false,
    )
    .expect("intermediate cutoff CPA export must pass");
    assert!(!zip_mid.zip_bytes.is_empty());
    let zip_m = build_accountant_zip_bytes_extended(
        &ws_m,
        d(2026, 1, 1),
        d(2026, 1, 31),
        "smb_general",
        false,
    )
    .unwrap();
    let files = unpack_zip(&zip_m.zip_bytes);
    let cogs_csv = String::from_utf8(files["06_cogs_inventory_rollforward.csv"].clone()).unwrap();
    assert!(
        cogs_csv.contains("Rollforward vs GL Variance,Reconciliation Check,0.00,"),
        "expected $0.00 COGS rollforward variance, got:\n{cogs_csv}"
    );
    assert!(
        !cogs_csv.contains("-170.00"),
        "opening stock must not show -$170.00 COGS variance:\n{cogs_csv}"
    );

    // Reversed row order must persist 0 new layers (idempotent).
    let reversed_csv = "\
part_id,sku,name,plant,storage_location,lot_id,serial_no,received_date,unit,remaining_qty,unit_cost,remaining_value,valuation_method,inventory_class,default_sell_price
PART-M,PM-1,Valve Body,P1,RAW,LOT-2,,2026-01-12,ea,5,14.00,70.00,fifo,raw,25.00
PART-M,PM-1,Valve Body,P1,RAW,LOT-1,,2026-01-05,ea,10,10.00,100.00,fifo,raw,25.00
";
    let rev_path = dir.path().join("multi-rev.stock-layers.csv");
    std::fs::write(&rev_path, reversed_csv).unwrap();
    let r2 = QuickBooksImporter::import_path(&rev_path, &db_m, &m_opts).unwrap();
    assert!(r2.committed, "{r2:#?}");
    assert_eq!(r2.stock_layers_persisted, 0, "re-sorted layers must not duplicate");

    // Mutating LOT-2 from 5 x $14 = $70 to 7 x $10 = $70 must fail closed!
    let mutated_csv = "\
part_id,sku,name,plant,storage_location,lot_id,serial_no,received_date,unit,remaining_qty,unit_cost,remaining_value,valuation_method,inventory_class,default_sell_price
PART-M,PM-1,Valve Body,P1,RAW,LOT-1,,2026-01-05,ea,10,10.00,100.00,fifo,raw,25.00
PART-M,PM-1,Valve Body,P1,RAW,LOT-2,,2026-01-12,ea,7,10.00,70.00,fifo,raw,25.00
";
    let mut_path = dir.path().join("multi-mut.stock-layers.csv");
    std::fs::write(&mut_path, mutated_csv).unwrap();
    let r3 = QuickBooksImporter::import_path(&mut_path, &db_m, &m_opts).unwrap();
    assert!(!r3.committed, "mutated stock layer must fail closed: {r3:#?}");
    assert!(
        r3.errors.iter().any(|e| e.contains("opening stock layer")),
        "{r3:#?}"
    );
}

#[test]
fn overlapping_iif_renumbered_trnsid_deduplicates_and_mutated_overlap_fails_source_tb() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("overlap.sqlite")).unwrap());
    let make_iif = |trns_id: &str, doc_num: &str| {
        format!(
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
ACCNT\tAg Checking\tBANK\t1100\n\
ACCNT\tGrain Sales\tINC\t4010\n\
ACCNT\tCrop Inputs\tEXP\t6100\n\
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n\
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n\
!ENDTRNS\n\
TRNS\t{trns_id}\tDEPOSIT\t01/15/2026\tAg Checking\tElevator\t1425.75\t{doc_num}\tCorn delivery\n\
SPL\t{trns_id}1\tDEPOSIT\t01/15/2026\tGrain Sales\tElevator\t-1425.75\t{doc_num}\tCorn delivery\n\
ENDTRNS\n"
        )
    };
    let tb_csv = "Account,Debit,Credit\n1100 Ag Checking,1425.75,\n4010 Grain Sales,,1425.75\nTotal,1425.75,1425.75\n";

    let opts = QuickBooksImportOptions {
        company: CompanyCode::new("FARM1"),
        commit: true,
        as_of_date: d(2026, 1, 31),
        ..Default::default()
    };

    // 1. Initial import succeeds and auto-detects AgFarm profile from Ag Checking / Grain Sales / Crop Inputs.
    let d1 = dir.path().join("batch1");
    std::fs::create_dir_all(&d1).unwrap();
    std::fs::write(d1.join("jan.iif"), make_iif("101", "BATCH-0124")).unwrap();
    std::fs::write(d1.join("tb.csv"), tb_csv).unwrap();
    let r1 = QuickBooksImporter::import_path(&d1, &db, &opts).unwrap();
    assert!(r1.committed, "{r1:#?}");
    assert!(r1.source_trial_balance_verified);
    assert_eq!(r1.journals_persisted, 1);
    let co = db
        .with_reader(|c| MasterStore::get::<bomcad_master::CompanyRecord>(c, "FARM1"))
        .unwrap()
        .unwrap();
    assert_eq!(co.data.business_profile, BusinessProfile::AgFarm);

    // 2. Overlapping re-import with renumbered TRNSID (901 instead of 101) deduplicates cleanly
    //    and never doubles sales to $2,851.50.
    let d2 = dir.path().join("batch2");
    std::fs::create_dir_all(&d2).unwrap();
    std::fs::write(d2.join("jan_overlap.iif"), make_iif("901", "BATCH-0124")).unwrap();
    std::fs::write(d2.join("tb.csv"), tb_csv).unwrap();
    let r2 = QuickBooksImporter::import_path(&d2, &db, &opts).unwrap();
    assert!(r2.committed, "{r2:#?}");
    assert!(r2.source_trial_balance_verified);
    assert_eq!(r2.journals_persisted, 0, "renumbered duplicate must not double-post");
    assert!(r2.warnings.iter().any(|w| w.contains("Skipped overlapping journal")));

    // 3. A different deposit (BATCH-0125) imported against the stale $1,425.75 source TB must fail
    //    closed because the resulting ledger ($2,851.50) disagrees with the source TB ($1,425.75).
    let d3 = dir.path().join("batch3");
    std::fs::create_dir_all(&d3).unwrap();
    std::fs::write(d3.join("dup_new_doc.iif"), make_iif("902", "BATCH-0125")).unwrap();
    std::fs::write(d3.join("tb.csv"), tb_csv).unwrap();
    let r3 = QuickBooksImporter::import_path(&d3, &db, &opts).unwrap();
    assert!(!r3.committed, "resulting ledger mismatch must fail closed: {r3:#?}");
    assert!(!r3.source_trial_balance_verified);
    assert_eq!(r3.source_tie_out_status, "source_trial_balance_mismatch");
}

#[test]
fn desktop_lists_iif_plus_gl_csv_hydrates_ap_ar_and_general_journal_cash_schedule_f_ties_out() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Desktop bundle (lists.iif + general_ledger.csv + trial_balance.csv) — BOTH typed and
    //    untyped GL CSV — must hydrate open AP/AR subledger docs so verify_workspace and CPA
    //    export pass cleanly without silent empty payables.
    let lists_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tFarm Checking\tBANK\t1100
ACCNT\tAccounts Receivable\tAR\t1200
ACCNT\tAccounts Payable\tAP\t2100
ACCNT\tOwner Equity\tEQUITY\t3000
ACCNT\tGrain Sales\tINC\t4000
ACCNT\tSeed & Inputs\tEXP\t6100
!CUST\tNAME
CUST\tPrairie Elevator
!VEND\tNAME
VEND\tValley Seed Co
";
    let typed_gl_csv = "\
Date,Type,Num,Name,Memo,Account,Debit,Credit
01/02/2026,Deposit,OPEN-1,Owner,Opening equity,1100 Farm Checking,10000.00,
01/02/2026,Deposit,OPEN-1,Owner,Opening equity,3000 Owner Equity,,10000.00
01/10/2026,Invoice,INV-201,Prairie Elevator,Corn load,1200 Accounts Receivable,640.00,
01/10/2026,Invoice,INV-201,Prairie Elevator,Corn load,4000 Grain Sales,,640.00
01/18/2026,Payment,PMT-201,Prairie Elevator,Payment for INV-201,1100 Farm Checking,640.00,
01/18/2026,Payment,PMT-201,Prairie Elevator,Payment for INV-201,1200 Accounts Receivable,,640.00
01/20/2026,Bill,BILL-441,Valley Seed Co,Spring seed invoice,6100 Seed & Inputs,1240.50,
01/20/2026,Bill,BILL-441,Valley Seed Co,Spring seed invoice,2100 Accounts Payable,,1240.50
";
    let untyped_gl_csv = "\
Date,Num,Name,Memo,Account,Debit,Credit
01/02/2026,OPEN-1,Owner,Opening equity,1100 Farm Checking,10000.00,
01/02/2026,OPEN-1,Owner,Opening equity,3000 Owner Equity,,10000.00
01/10/2026,INV-201,Prairie Elevator,Corn load,1200 Accounts Receivable,640.00,
01/10/2026,INV-201,Prairie Elevator,Corn load,4000 Grain Sales,,640.00
01/18/2026,PMT-201,Prairie Elevator,Payment for INV-201,1100 Farm Checking,640.00,
01/18/2026,PMT-201,Prairie Elevator,Payment for INV-201,1200 Accounts Receivable,,640.00
01/20/2026,BILL-441,Valley Seed Co,Spring seed invoice,6100 Seed & Inputs,1240.50,
01/20/2026,BILL-441,Valley Seed Co,Spring seed invoice,2100 Accounts Payable,,1240.50
";
    let tb_csv = "\
Account,Debit,Credit
1100 Farm Checking,10640.00,
1200 Accounts Receivable,0.00,
2100 Accounts Payable,,1240.50
3000 Owner Equity,,10000.00
4000 Grain Sales,,640.00
6100 Seed & Inputs,1240.50,
Total,11880.50,11880.50
";

    for (label, gl_csv) in [("typed", typed_gl_csv), ("untyped", untyped_gl_csv)] {
        let bdir = dir.path().join(format!("desktop_{label}"));
        std::fs::create_dir_all(&bdir).unwrap();
        std::fs::write(bdir.join("lists.iif"), lists_iif).unwrap();
        std::fs::write(bdir.join("general_ledger.csv"), gl_csv).unwrap();
        std::fs::write(bdir.join("trial_balance.csv"), tb_csv).unwrap();

        let db = Arc::new(TenantDb::open(dir.path().join(format!("{label}.sqlite"))).unwrap());
        let co = CompanyCode::new(format!("F_{}", label.to_uppercase()));
        let rep = QuickBooksImporter::import_path(
            &bdir,
            &db,
            &QuickBooksImportOptions {
                company: co.clone(),
                commit: true,
                as_of_date: d(2026, 1, 31),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rep.committed, "{label} bundle must commit: {rep:#?}");
        assert!(rep.source_trial_balance_verified, "{label}: {rep:#?}");

        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            co,
            dir.path().join(format!("att_{label}")),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let bills = list_vendor_bills(&ws, d(2026, 1, 31)).unwrap();
        assert_eq!(bills.bills.len(), 1, "{label} open AP bills");
        assert_eq!(bills.bills[0].open_amount, dec("1240.50"));
        let ver = verify_workspace(&ws).unwrap();
        assert!(ver.passed, "{label} verify_workspace failed: {ver:#?}");
        let zip = build_accountant_zip_bytes_extended(
            &ws,
            d(2026, 1, 1),
            d(2026, 1, 31),
            "ag_farm",
            true,
        )
        .expect("CPA export must pass after Desktop bundle import");
        assert!(!zip.zip_bytes.is_empty());
    }

    // 2. Collected $640 sale entered as GENERAL JOURNAL AR + GENERAL JOURNAL receipt must appear
    //    on cash-basis P&L and Schedule F (-$1,210 net, not -$1,850) while cash BS stays balanced.
    let gj_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tFarm Checking\tBANK\t1100
ACCNT\tAccounts Receivable\tAR\t1200
ACCNT\tOwner Equity\tEQUITY\t3000
ACCNT\tGrain Sales\tINC\t4000
ACCNT\tSeed & Inputs\tEXP\t6100
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1\tDEPOSIT\t01/02/2026\tFarm Checking\tOwner\t5000.00\tOPEN-1\tOpening cash
SPL\t10\tDEPOSIT\t01/02/2026\tOwner Equity\tOwner\t-5000.00\tOPEN-1\tOpening cash
ENDTRNS
TRNS\t2\tGENERAL JOURNAL\t01/10/2026\tAccounts Receivable\tPrairie Elevator\t640.00\tGJ-SALE-1\tCorn delivery load 1
SPL\t20\tGENERAL JOURNAL\t01/10/2026\tGrain Sales\tPrairie Elevator\t-640.00\tGJ-SALE-1\tCorn delivery load 1
ENDTRNS
TRNS\t3\tGENERAL JOURNAL\t01/18/2026\tFarm Checking\tPrairie Elevator\t640.00\tGJ-PMT-1\tCash received corn delivery load 1
SPL\t30\tGENERAL JOURNAL\t01/18/2026\tAccounts Receivable\tPrairie Elevator\t-640.00\tGJ-PMT-1\tCash received corn delivery load 1
ENDTRNS
TRNS\t4\tCHECK\t01/22/2026\tFarm Checking\tValley Seed Co\t-1850.00\tCHK-101\tSpring seed
SPL\t40\tCHECK\t01/22/2026\tSeed & Inputs\tValley Seed Co\t1850.00\tCHK-101\tSpring seed
ENDTRNS
";
    let gj_tb = "\
Account,Debit,Credit
1100 Farm Checking,3790.00,
1200 Accounts Receivable,0.00,
3000 Owner Equity,,5000.00
4000 Grain Sales,,640.00
6100 Seed & Inputs,1850.00,
Total,5640.00,5640.00
";
    let gj_dir = dir.path().join("gj_cash");
    std::fs::create_dir_all(&gj_dir).unwrap();
    std::fs::write(gj_dir.join("txns.iif"), gj_iif).unwrap();
    std::fs::write(gj_dir.join("tb.csv"), gj_tb).unwrap();

    let db_gj = Arc::new(TenantDb::open(dir.path().join("gj_cash.sqlite")).unwrap());
    let co_gj = CompanyCode::new("FGJ1");
    let rep_gj = QuickBooksImporter::import_path(
        &gj_dir,
        &db_gj,
        &QuickBooksImportOptions {
            company: co_gj.clone(),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_gj.committed, "GJ IIF bundle must commit: {rep_gj:#?}");
    assert!(rep_gj.source_trial_balance_verified);

    let ws_gj = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_gj),
        co_gj,
        dir.path().join("att_gj"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let ver_gj = verify_workspace(&ws_gj).unwrap();
    assert!(ver_gj.passed, "GJ verify_workspace failed: {ver_gj:#?}");

    let cash_stmt =
        financial_statements(&ws_gj, d(2026, 1, 1), d(2026, 1, 31), AccountingBasis::Cash).unwrap();
    assert_eq!(cash_stmt.income_statement.total_revenue, dec("640.00"));
    assert_eq!(cash_stmt.income_statement.net_income, dec("-1210.00"));
    assert_eq!(
        cash_stmt.balance_sheet.total_assets,
        cash_stmt.balance_sheet.total_liabilities + cash_stmt.balance_sheet.total_equity,
        "cash-basis balance sheet must remain balanced: {:#?}",
        cash_stmt.balance_sheet
    );

    let sched_f = build_schedule_f_report(
        &ws_gj,
        d(2026, 1, 1),
        d(2026, 1, 31),
        AccountingBasis::Cash,
    )
    .unwrap();
    assert_eq!(sched_f.gross_farm_income_line_9, dec("640.00"));
    assert_eq!(sched_f.total_farm_expenses_line_33, dec("1850.00"));
    assert_eq!(sched_f.net_farm_profit_line_34, dec("-1210.00"));
}

#[test]
fn eft_checks_preserve_distinct_payees_while_duplicate_check_numbers_and_comma_decimals_fail_closed() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Two distinct EFT payments on the same bank account must hydrate 2 distinct checks,
    //    preserve BOTH payees in GL detail CSV and IIF export, and pass verify_workspace.
    let eft_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tFarm Checking\tBANK\t1100
ACCNT\tOwner Equity\tEQUITY\t3000
ACCNT\tEquipment Rent\tEXP\t6240
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1\tDEPOSIT\t01/02/2026\tFarm Checking\tOwner\t10000.00\tOPEN-1\tOpening cash
SPL\t10\tDEPOSIT\t01/02/2026\tOwner Equity\tOwner\t-10000.00\tOPEN-1\tOpening cash
ENDTRNS
TRNS\t2\tCHECK\t01/15/2026\tFarm Checking\tValley Seed Co\t-600.00\tEFT\tJan lease
SPL\t20\tCHECK\t01/15/2026\tEquipment Rent\tValley Seed Co\t600.00\tEFT\tJan lease
ENDTRNS
TRNS\t3\tCHECK\t02/15/2026\tFarm Checking\tWest Fields LLC\t-1200.00\tEFT\tFeb land rent
SPL\t30\tCHECK\t02/15/2026\tEquipment Rent\tWest Fields LLC\t1200.00\tEFT\tFeb land rent
ENDTRNS
";
    let eft_tb = "\
Account,Debit,Credit
1100 Farm Checking,8200.00,
3000 Owner Equity,,10000.00
6240 Equipment Rent,1800.00,
Total,10000.00,10000.00
";
    let eft_dir = dir.path().join("eft_bundle");
    std::fs::create_dir_all(&eft_dir).unwrap();
    std::fs::write(eft_dir.join("books.iif"), eft_iif).unwrap();
    std::fs::write(eft_dir.join("tb.csv"), eft_tb).unwrap();

    let db_eft = Arc::new(TenantDb::open(dir.path().join("eft.sqlite")).unwrap());
    let co_eft = CompanyCode::new("FEFT");
    let rep_eft = QuickBooksImporter::import_path(
        &eft_dir,
        &db_eft,
        &QuickBooksImportOptions {
            company: co_eft.clone(),
            commit: true,
            as_of_date: d(2026, 2, 28),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_eft.committed, "EFT bundle must commit: {rep_eft:#?}");
    assert!(rep_eft.source_trial_balance_verified);
    assert_eq!(rep_eft.checks_hydrated, 2);

    let ws_eft = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_eft),
        co_eft,
        dir.path().join("att_eft"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let checks = bomcad_books::list_checks(&ws_eft).unwrap();
    assert_eq!(checks.len(), 2, "expected 2 distinct check events: {checks:#?}");
    assert!(checks.iter().any(|c| c.payee_name == "Valley Seed Co"));
    assert!(checks.iter().any(|c| c.payee_name == "West Fields LLC"));
    assert!(verify_workspace(&ws_eft).unwrap().passed);

    let zip_eft = build_accountant_zip_bytes_extended(
        &ws_eft,
        d(2026, 1, 1),
        d(2026, 2, 28),
        "ag_farm",
        true,
    )
    .unwrap();
    let files_eft = unpack_zip(&zip_eft.zip_bytes);
    let gl_detail = String::from_utf8(files_eft["05_general_ledger_detail.csv"].clone()).unwrap();
    assert!(
        gl_detail.contains("Valley Seed Co") && gl_detail.contains("West Fields LLC"),
        "both EFT payees must appear in 05_general_ledger_detail.csv:\n{gl_detail}"
    );
    let exported_iif = export_quickbooks_iif(&ws_eft, None, None).unwrap();
    assert!(
        exported_iif.content.contains("Valley Seed Co")
            && exported_iif.content.contains("West Fields LLC"),
        "both EFT payees must survive IIF export:\n{}",
        exported_iif.content
    );

    // 2. Duplicate numbered check #1042 on the same bank account must fail closed with 0 writes.
    let dup_chk_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tFarm Checking\tBANK\t1100
ACCNT\tEquipment Rent\tEXP\t6240
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t10\tCHECK\t01/15/2026\tFarm Checking\tWest Fields LLC\t-1850.00\t1042\tJan rent
SPL\t11\tCHECK\t01/15/2026\tEquipment Rent\tWest Fields LLC\t1850.00\t1042\tJan rent
ENDTRNS
TRNS\t99\tCHECK\t01/15/2026\tFarm Checking\tWest Fields LLC\t-1850.00\t1042\tJan rent
SPL\t98\tCHECK\t01/15/2026\tEquipment Rent\tWest Fields LLC\t1850.00\t1042\tJan rent
ENDTRNS
";
    let dup_path = dir.path().join("dup_check.iif");
    std::fs::write(&dup_path, dup_chk_iif).unwrap();
    let db_dup = Arc::new(TenantDb::open(dir.path().join("dup_chk.sqlite")).unwrap());
    let rep_dup = QuickBooksImporter::import_path(
        &dup_path,
        &db_dup,
        &QuickBooksImportOptions {
            company: CompanyCode::new("FDUP"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!rep_dup.committed, "duplicate check #1042 must fail closed: {rep_dup:#?}");
    assert_eq!(rep_dup.journals_persisted, 0);
    assert!(
        rep_dup
            .errors
            .iter()
            .any(|e| e.contains("Duplicate check number '1042'")),
        "{rep_dup:#?}"
    );

    // 3. Malformed European comma-decimal '1850,00' must fail closed instead of posting $185,000.
    let comma_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tFarm Checking\tBANK\t1100
ACCNT\tEquipment Rent\tEXP\t6240
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t10\tCHECK\t01/15/2026\tFarm Checking\tWest Fields LLC\t-1850,00\t1042\tJan rent
SPL\t11\tCHECK\t01/15/2026\tEquipment Rent\tWest Fields LLC\t1850,00\t1042\tJan rent
ENDTRNS
";
    let comma_path = dir.path().join("comma.iif");
    std::fs::write(&comma_path, comma_iif).unwrap();
    let db_comma = Arc::new(TenantDb::open(dir.path().join("comma.sqlite")).unwrap());
    let rep_comma = QuickBooksImporter::import_path(
        &comma_path,
        &db_comma,
        &QuickBooksImportOptions {
            company: CompanyCode::new("FCOM"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!rep_comma.committed, "comma-decimal '1850,00' must fail closed: {rep_comma:#?}");
    assert_eq!(rep_comma.journals_persisted, 0);
    assert!(
        rep_comma
            .errors
            .iter()
            .any(|e| e.contains("invalid AMOUNT") && e.contains("1850,00")),
        "{rep_comma:#?}"
    );
}

#[test]
fn multi_year_tb_rolls_retained_earnings_eur_bill_payment_ties_out_and_item_accounts_roundtrip() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Multi-year IIF (Dec 2025 $640 sale + Jan 2026 collection) must verify against a GAAP
    //    2026-12-31 Trial Balance where 2025 profit rolled into 3100 Retained Earnings, and
    //    match exported 04_trial_balance.csv account-for-account.
    let multi_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tFarm Checking\tBANK\t1100
ACCNT\tAccounts Receivable\tAR\t1200
ACCNT\tOwner Equity\tEQUITY\t3000
ACCNT\tRetained Earnings\tEQUITY\t3100
ACCNT\tCustom Spraying\tINC\t4000
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1\tDEPOSIT\t12/01/2025\tFarm Checking\tOwner\t10000.00\tOPEN-1\tOpening equity
SPL\t10\tDEPOSIT\t12/01/2025\tOwner Equity\tOwner\t-10000.00\tOPEN-1\tOpening equity
ENDTRNS
TRNS\t2\tINVOICE\t12/20/2025\tAccounts Receivable\tOrchard Customer\t640.00\tINV-2025\tWinter spray
SPL\t20\tINVOICE\t12/20/2025\tCustom Spraying\tOrchard Customer\t-640.00\tINV-2025\tWinter spray
ENDTRNS
TRNS\t3\tPAYMENT\t01/10/2026\tFarm Checking\tOrchard Customer\t640.00\tPMT-2026\tPaid INV-2025
SPL\t30\tPAYMENT\t01/10/2026\tAccounts Receivable\tOrchard Customer\t-640.00\tPMT-2026\tPaid INV-2025
ENDTRNS
";
    let rolled_tb = "\
Account,Debit,Credit
1100 Farm Checking,10640.00,
1200 Accounts Receivable,0.00,
3000 Owner Equity,,10000.00
3100 Retained Earnings,,640.00
Total,10640.00,10640.00
";
    let unrolled_tb = "\
Account,Debit,Credit
1100 Farm Checking,10640.00,
1200 Accounts Receivable,0.00,
3000 Owner Equity,,10000.00
4000 Custom Spraying,,640.00
Total,10640.00,10640.00
";
    let m_good = dir.path().join("multi_rolled");
    std::fs::create_dir_all(&m_good).unwrap();
    std::fs::write(m_good.join("books.iif"), multi_iif).unwrap();
    std::fs::write(m_good.join("tb.csv"), rolled_tb).unwrap();
    let db_m = Arc::new(TenantDb::open(dir.path().join("multi_good.sqlite")).unwrap());
    let rep_m = QuickBooksImporter::import_path(
        &m_good,
        &db_m,
        &QuickBooksImportOptions {
            company: CompanyCode::new("FMY1"),
            commit: true,
            as_of_date: d(2026, 12, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_m.committed, "GAAP rolled multi-year TB must commit: {rep_m:#?}");
    assert!(rep_m.source_trial_balance_verified);

    let ws_m = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_m),
        CompanyCode::new("FMY1"),
        dir.path().join("att_m"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let zip_m = build_accountant_zip_bytes_extended(
        &ws_m,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        true,
    )
    .unwrap();
    let files_m = unpack_zip(&zip_m.zip_bytes);
    let tb_out = String::from_utf8(files_m["04_trial_balance.csv"].clone()).unwrap();
    assert!(
        tb_out.contains("3100,Retained Earnings,Equity,0.00,640.00"),
        "exported TB must match rolled Retained Earnings:\n{tb_out}"
    );
    // Unrolled TB (leaving 2025 sales on 4000 as of 2026-12-31) must be rejected.
    let m_bad = dir.path().join("multi_unrolled");
    std::fs::create_dir_all(&m_bad).unwrap();
    std::fs::write(m_bad.join("books.iif"), multi_iif).unwrap();
    std::fs::write(m_bad.join("tb.csv"), unrolled_tb).unwrap();
    let db_mbad = Arc::new(TenantDb::open(dir.path().join("multi_bad.sqlite")).unwrap());
    let rep_mbad = QuickBooksImporter::import_path(
        &m_bad,
        &db_mbad,
        &QuickBooksImportOptions {
            company: CompanyCode::new("FMY2"),
            commit: true,
            as_of_date: d(2026, 12, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!rep_mbad.committed, "unrolled 2025 sales on 2026-12-31 TB must fail: {rep_mbad:#?}");

    // 2. Paid EUR supplier bill (EUR 100 @ 1.15 = $115 bill + EUR 100 @ 1.15 BILLPMT) must tie out
    //    to $0.00 open AP and pass verify_workspace.
    let eur_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tAccounts Payable\tAP\t2100
ACCNT\tOwner Equity\tEQUITY\t3000
ACCNT\tShop Supplies\tEXP\t6100
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE
!ENDTRNS
TRNS\t1\tDEPOSIT\t01/02/2026\tChecking\tOwner\t5000.00\tOPEN-1\tOpening\tUSD\t1
SPL\t10\tDEPOSIT\t01/02/2026\tOwner Equity\tOwner\t-5000.00\tOPEN-1\tOpening\tUSD\t1
ENDTRNS
TRNS\t2\tBILL\t01/10/2026\tAccounts Payable\tEuro Valve GmbH\t-100.00\tEUR-100\tMetric seals\tEUR\t1.15
SPL\t20\tBILL\t01/10/2026\tShop Supplies\tEuro Valve GmbH\t100.00\tEUR-100\tMetric seals\tEUR\t1.15
ENDTRNS
TRNS\t3\tBILLPMT\t01/20/2026\tChecking\tEuro Valve GmbH\t-100.00\tWIRE-EU1\tPay EUR-100\tEUR\t1.15
SPL\t30\tBILLPMT\t01/20/2026\tAccounts Payable\tEuro Valve GmbH\t100.00\tWIRE-EU1\tPay EUR-100\tEUR\t1.15
ENDTRNS
";
    let eur_path = dir.path().join("paid_eur.iif");
    std::fs::write(&eur_path, eur_iif).unwrap();
    let db_eu = Arc::new(TenantDb::open(dir.path().join("paid_eur.sqlite")).unwrap());
    let rep_eu = QuickBooksImporter::import_path(
        &eur_path,
        &db_eu,
        &QuickBooksImportOptions {
            company: CompanyCode::new("EURP"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_eu.committed, "paid EUR bill must commit: {rep_eu:#?}");
    let ws_eu = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_eu),
        CompanyCode::new("EURP"),
        dir.path().join("att_eu"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    let eu_bills = list_vendor_bills(&ws_eu, d(2026, 1, 31)).unwrap();
    assert_eq!(eu_bills.total_open_bills, Decimal::ZERO);
    assert!(verify_workspace(&ws_eu).unwrap().passed);

    // 3. IIF INVITEM + --stock-layers with SKU part_id must crosswalk to 1 ItemRecord (not 2)
    //    and preserve revenue_account, cogs_account, inventory_account + OPEN-1 on round-trip.
    let item_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tInventory Asset\tOCASSET\t1300
ACCNT\tOwner Equity\tEQUITY\t3000
ACCNT\tMerchandise Sales\tINC\t4000
ACCNT\tCost of Goods Sold\tCOGS\t5000
!INVITEM\tNAME\tINVITEMTYPE\tDESC\tACCNT\tASSETACCNT\tCOGSACCNT\tPRICE\tCOST
INVITEM\tSKU000\tINVENTORY\t700x28 Tube\tMerchandise Sales\tInventory Asset\tCost of Goods Sold\t9.99\t4.00
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1\tDEPOSIT\t01/02/2026\tChecking\tOwner\t1000.00\tOPEN-1\tOpening
SPL\t10\tDEPOSIT\t01/02/2026\tOwner Equity\tOwner\t-1000.00\tOPEN-1\tOpening
ENDTRNS
TRNS\t2\tGENERAL JOURNAL\t01/02/2026\tInventory Asset\tOpening\t4.00\tOPEN-INV\tOpening stock
SPL\t20\tGENERAL JOURNAL\t01/02/2026\tOwner Equity\tOpening\t-4.00\tOPEN-INV\tOpening stock
ENDTRNS
";
    let layers_csv = "\
part_id,sku,name,plant,storage_location,received_date,unit,remaining_qty,unit_cost,remaining_value,valuation_method,inventory_class,default_sell_price
SKU000,SKU000,700x28 Tube,SHOP,MAIN,2026-01-02,ea,1,4.00,4.00,fifo,raw,9.99
";
    let item_iif_path = dir.path().join("items.iif");
    let layers_path = dir.path().join("layers.csv");
    std::fs::write(&item_iif_path, item_iif).unwrap();
    std::fs::write(&layers_path, layers_csv).unwrap();
    let db_it = Arc::new(TenantDb::open(dir.path().join("items.sqlite")).unwrap());
    let rep_it = QuickBooksImporter::import_path_with_stock_layers(
        &item_iif_path,
        Some(&layers_path),
        &db_it,
        &QuickBooksImportOptions {
            company: CompanyCode::new("BSHOP"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_it.committed, "{rep_it:#?}");
    let items_list = db_it
        .with_reader(|c| {
            MasterStore::list::<ItemRecord>(
                c,
                &ListQuery {
                    company: Some("BSHOP".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(
        items_list.items.len(),
        1,
        "SKU000 must crosswalk to single ITEM-SKU000 record, not split into 2: {:#?}",
        items_list.items
    );
    assert_eq!(items_list.items[0].data.revenue_account.as_ref().map(|a| a.as_str()), Some("4000"));
    assert_eq!(items_list.items[0].data.cogs_account.as_ref().map(|a| a.as_str()), Some("5000"));
    assert_eq!(items_list.items[0].data.inventory_account.as_ref().map(|a| a.as_str()), Some("1300"));

    // Round-trip export + reimport preserves posting accounts AND OPEN-1 document reference!
    let ws_it = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_it),
        CompanyCode::new("BSHOP"),
        dir.path().join("att_it"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let exp = export_quickbooks_iif(&ws_it, None, None).unwrap();
    assert!(exp.content.contains("\tOPEN-1\t"), "OPEN-1 doc num must survive IIF export:\n{}", exp.content);
    let reimport_iif = dir.path().join("reimport.iif");
    let reimport_layers = reimport_iif.with_extension("stock-layers.csv");
    std::fs::write(&reimport_iif, &exp.content).unwrap();
    std::fs::write(&reimport_layers, exp.stock_layers_csv.as_ref().unwrap()).unwrap();
    let db_reimport = Arc::new(TenantDb::open(dir.path().join("items_reimport.sqlite")).unwrap());
    let rep_reimport = QuickBooksImporter::import_path(
        &reimport_iif,
        &db_reimport,
        &QuickBooksImportOptions {
            company: CompanyCode::new("BSHOP2"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_reimport.committed, "{rep_reimport:#?}");
    let reimport_items = db_reimport
        .with_reader(|c| {
            MasterStore::list::<ItemRecord>(
                c,
                &ListQuery {
                    company: Some("BSHOP2".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(reimport_items.items.len(), 1);
    assert_eq!(reimport_items.items[0].data.revenue_account.as_ref().map(|a| a.as_str()), Some("4000"));
    assert_eq!(reimport_items.items[0].data.cogs_account.as_ref().map(|a| a.as_str()), Some("5000"));
    assert_eq!(reimport_items.items[0].data.inventory_account.as_ref().map(|a| a.as_str()), Some("1300"));

    // 4. Conflicting SPL date in different year from TRNS header must fail closed with 0 writes.
    let bad_spl_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tOwner Equity\tEQUITY\t3000
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1\tDEPOSIT\t01/15/2026\tChecking\tOwner\t100.00\tD1\tSplit mismatch
SPL\t10\tDEPOSIT\t12/20/2025\tOwner Equity\tOwner\t-100.00\tD1\tSplit mismatch
ENDTRNS
";
    let bad_spl_path = dir.path().join("bad_spl.iif");
    std::fs::write(&bad_spl_path, bad_spl_iif).unwrap();
    let db_spl = Arc::new(TenantDb::open(dir.path().join("bad_spl.sqlite")).unwrap());
    let rep_spl = QuickBooksImporter::import_path(
        &bad_spl_path,
        &db_spl,
        &QuickBooksImportOptions {
            company: CompanyCode::new("BSPL"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!rep_spl.committed, "conflicting SPL date must fail closed: {rep_spl:#?}");
    assert_eq!(rep_spl.journals_persisted, 0);
}

#[test]
fn opening_inv_cogs_rollforward_distinct_skus_multi_lot_cost_check_and_pre_invoice_guard() {
    let dir = tempfile::TempDir::new().unwrap();

    // 1. IIF GENERAL JOURNAL #OPEN-INV + stock layers produces $0 variance on 06_cogs_inventory_rollforward.csv.
    let shop_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tInventory Asset\tOCASSET\t1300
ACCNT\tOwner Equity\tEQUITY\t3000
ACCNT\tParts Sales\tINC\t4000
ACCNT\tCost of Goods Sold\tCOGS\t5000
!INVITEM\tNAME\tINVITEMTYPE\tDESC\tACCNT\tASSETACCNT\tCOGSACCNT\tPRICE\tCOST
INVITEM\tSKU000\tINVENTORY\t700x28 Tube\tParts Sales\tInventory Asset\tCost of Goods Sold\t9.99\t4.00
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1011\tGENERAL JOURNAL\t01/02/2026\tInventory Asset\t\t40.00\tOPEN-INV\tOpening stock
SPL\t1012\tGENERAL JOURNAL\t01/02/2026\tOwner Equity\t\t-40.00\tOPEN-INV\tOpening stock
ENDTRNS
";
    let shop_layers = "\
part_id,sku,name,received_date,remaining_qty,unit_cost,remaining_value
SKU000,SKU000,700x28 Tube,2026-01-02,10,4.00,40.00
";
    let shop_iif_path = dir.path().join("shop_open.iif");
    std::fs::write(&shop_iif_path, shop_iif).unwrap();
    std::fs::write(shop_iif_path.with_extension("stock-layers.csv"), shop_layers).unwrap();
    let db_shop = Arc::new(TenantDb::open(dir.path().join("shop_open.sqlite")).unwrap());
    let rep_shop = QuickBooksImporter::import_path(
        &shop_iif_path,
        &db_shop,
        &QuickBooksImportOptions {
            company: CompanyCode::new("SHOP"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_shop.committed, "{rep_shop:#?}");
    let ws_shop = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_shop),
        CompanyCode::new("SHOP"),
        dir.path().join("att_shop"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let zip = bomcad_books::build_accountant_zip_bytes(&ws_shop, d(2026, 1, 1), d(2026, 12, 31), "smb_general").unwrap();
    let mut zarch = zip::ZipArchive::new(std::io::Cursor::new(zip.zip_bytes)).unwrap();
    let mut cogs_csv = String::new();
    std::io::Read::read_to_string(&mut zarch.by_name("06_cogs_inventory_rollforward.csv").unwrap(), &mut cogs_csv).unwrap();
    assert!(cogs_csv.contains("Beginning Inventory,Form 1125-A Line 1 / Schedule C Line 35,40.00"), "{cogs_csv}");
    assert!(cogs_csv.contains("Rollforward vs GL Variance,Reconciliation Check,0.00"), "{cogs_csv}");

    // 2. Distinct SKUs sharing a name stay separate AND two lots on the same date survive round-trip.
    let mfg_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tInventory Asset\tOCASSET\t1300
ACCNT\tOwner Equity\tEQUITY\t3000
";
    let mfg_layers = "\
part_id,sku,name,lot_id,received_date,remaining_qty,unit_cost,remaining_value
PART-M,PM-1,Valve Body,LOT-1,2026-01-05,10,10.00,100.00
PART-M,PM-1,Valve Body,LOT-2,2026-01-05,7,10.00,70.00
PART-SS,SS-2,Valve Body,LOT-3,2026-01-05,5,20.00,100.00
";
    let mfg_path = dir.path().join("mfg_lots.iif");
    std::fs::write(&mfg_path, mfg_iif).unwrap();
    std::fs::write(mfg_path.with_extension("stock-layers.csv"), mfg_layers).unwrap();
    let db_mfg = Arc::new(TenantDb::open(dir.path().join("mfg_lots.sqlite")).unwrap());
    let rep_mfg = QuickBooksImporter::import_path(
        &mfg_path,
        &db_mfg,
        &QuickBooksImportOptions {
            company: CompanyCode::new("MFG"),
            commit: true,
            as_of_date: d(2026, 1, 31),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_mfg.committed && rep_mfg.stock_layers_persisted == 3, "{rep_mfg:#?}");
    let mfg_items = db_mfg
        .with_reader(|c| MasterStore::list::<ItemRecord>(c, &ListQuery { company: Some("MFG".into()), ..Default::default() }))
        .unwrap();
    assert_eq!(mfg_items.items.len(), 2, "distinct SKUs with shared name must not merge");
    let ws_mfg = BooksWorkspace::open_on_tenant_db(Arc::clone(&db_mfg), CompanyCode::new("MFG"), dir.path().join("att_mfg"), Some(BusinessProfile::EnterpriseMfg)).unwrap();
    let exp_mfg = export_quickbooks_iif(&ws_mfg, None, None).unwrap();
    let re_mfg_path = dir.path().join("mfg_re.iif");
    std::fs::write(&re_mfg_path, &exp_mfg.content).unwrap();
    std::fs::write(re_mfg_path.with_extension("stock-layers.csv"), exp_mfg.stock_layers_csv.as_ref().unwrap()).unwrap();
    let db_mfg2 = Arc::new(TenantDb::open(dir.path().join("mfg_re.sqlite")).unwrap());
    let rep_mfg2 = QuickBooksImporter::import_path(
        &re_mfg_path,
        &db_mfg2,
        &QuickBooksImportOptions { company: CompanyCode::new("MFG2"), commit: true, as_of_date: d(2026, 1, 31), ..Default::default() },
    )
    .unwrap();
    assert!(rep_mfg2.committed && rep_mfg2.stock_layers_persisted == 3, "{rep_mfg2:#?}");
    let ws_mfg2 = BooksWorkspace::open_on_tenant_db(Arc::clone(&db_mfg2), CompanyCode::new("MFG2"), dir.path().join("att_mfg2"), Some(BusinessProfile::EnterpriseMfg)).unwrap();
    assert!(verify_workspace(&ws_mfg2).unwrap().passed);

    // 3. Contradictory qty * unit_cost != remaining_value fails closed.
    let bad_cost_path = dir.path().join("bad_cost.iif");
    std::fs::write(&bad_cost_path, mfg_iif).unwrap();
    std::fs::write(
        bad_cost_path.with_extension("stock-layers.csv"),
        "part_id,received_date,remaining_qty,unit_cost,remaining_value\nPART-M,2026-01-05,5,15.00,70.00\n",
    )
    .unwrap();
    let db_bc = Arc::new(TenantDb::open(dir.path().join("bad_cost.sqlite")).unwrap());
    let rep_bc = QuickBooksImporter::import_path(
        &bad_cost_path,
        &db_bc,
        &QuickBooksImportOptions { company: CompanyCode::new("BC"), commit: true, as_of_date: d(2026, 1, 31), ..Default::default() },
    )
    .unwrap();
    assert!(!rep_bc.committed && rep_bc.errors.iter().any(|e| e.contains("contradicts")), "{rep_bc:#?}");

    // 4. Pre-invoice payment (2026-12-31 paying 2027-01-02 invoice) & stale memo ref (INV-999) fail closed.
    for (name, pmt_date, memo, expected_err) in [
        ("pre_inv", "12/31/2026", "Payment for INV-201", "predates referenced document"),
        ("stale_ref", "01/15/2027", "Payment for INV-999", "Unmatched document reference"),
    ] {
        let iif = format!(
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
             ACCNT\tChecking\tBANK\t1100\n\
             ACCNT\tAccounts Receivable\tAR\t1200\n\
             ACCNT\tSales\tINC\t4000\n\
             !TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n\
             !SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n\
             !ENDTRNS\n\
             TRNS\t1\tINVOICE\t01/02/2027\tAccounts Receivable\tAcme\t640.00\tINV-201\tSpraying\n\
             SPL\t2\tINVOICE\t01/02/2027\tSales\tAcme\t-640.00\tINV-201\tSpraying\n\
             ENDTRNS\n\
             TRNS\t3\tPAYMENT\t{pmt_date}\tChecking\tAcme\t640.00\tPMT-201\t{memo}\n\
             SPL\t4\tPAYMENT\t{pmt_date}\tAccounts Receivable\tAcme\t-640.00\tPMT-201\t{memo}\n\
             ENDTRNS\n"
        );
        let p = dir.path().join(format!("{name}.iif"));
        std::fs::write(&p, iif).unwrap();
        let db_p = Arc::new(TenantDb::open(dir.path().join(format!("{name}.sqlite"))).unwrap());
        let rep_p = QuickBooksImporter::import_path(
            &p,
            &db_p,
            &QuickBooksImportOptions { company: CompanyCode::new(name), commit: true, as_of_date: d(2027, 1, 31), ..Default::default() },
        )
        .unwrap();
        assert!(!rep_p.committed && rep_p.errors.iter().any(|e| e.contains(expected_err)), "{name}: {rep_p:#?}");
    }
}
