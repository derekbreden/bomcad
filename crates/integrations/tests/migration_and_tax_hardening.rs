use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, BooksWorkspace, ImportStatementRequest, LoanKind, PaymentFrequency,
    PayrollLineV2Input, PayrollRegisterImportV2Request, RecognizeCustomerDepositRequest,
    RecordCustomerDepositRequest, RegisterFixedAssetRequest, RegisterLoanRequest, StatementFormat,
    build_accountant_zip_bytes_extended, compute_asset_year_depreciation, import_payroll_register,
    import_statement, list_accounts, recognize_customer_deposit, record_customer_deposit,
    register_fixed_asset, register_loan,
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
