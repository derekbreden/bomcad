use std::str::FromStr;
use std::sync::Arc;

use bomcad_books::{
    AccountRole, AccountingBasis, ActionSignOff, BooksWorkspace, CloseMonthRequest,
    CreateAccountRequest, CreateFromLineRequest, ImportStatementOptionsRequest, LoanKind,
    OpeningBalanceLine, OpeningBalanceRequest, PaymentFrequency, PayrollLineInput,
    PayrollRegisterImportRequest, PostDepreciationRunRequest, PostManualJournalRequest,
    ProcessorPayoutRequest, RecordCustomerDepositRequest, RecordLoanPaymentRequest,
    RegisterFixedAssetRequest, RegisterLoanRequest, StatementFormat,
    amortization_schedule, build_accountant_zip_bytes, close_month, create_account,
    create_and_match_from_statement, export_quickbooks_iif, financial_statements,
    import_payroll_register, import_statement_with_options, list_accounts, list_statement_lines,
    post_depreciation_run, post_manual_journal, preview_depreciation, record_customer_deposit,
    record_loan_payment, record_opening_balances, record_processor_payout, register_fixed_asset,
    register_loan, verify_all_companies_in_db, verify_tenant_db, verify_workspace,
};
use bomcad_books::finance_service::{FinanceCaller, execute_books_op};
use bomcad_erp_core::{AccountType, Actor, CompanyCode, PlantId, Qty, Role, accounts};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, MovementType};
use bomcad_master::{BusinessProfile, CompanyRecord, ItemRecord, MasterStore};
use bomcad_platform_db::{TenantDb, TenantRegistry, stage_verified_backup_bundle};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{from_value, json};
use tempfile::TempDir;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff {
        confirmed: true,
        actor_id: Some("owner".into()),
        display_name: Some("Owner".into()),
        role: Some("admin".into()),
    }
}

fn open_ws(tmp: &TempDir, profile: BusinessProfile) -> (Arc<TenantDb>, BooksWorkspace) {
    let db = Arc::new(TenantDb::open(&tmp.path().join("workspace.sqlite")).unwrap());
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "US01",
            "legal_name": "Hardening Co",
            "business_profile": profile,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        Ok(())
    })
    .unwrap();
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::from("US01"),
        tmp.path().join("attachments"),
        Some(profile),
    )
    .unwrap();
    (db, ws)
}

#[test]
fn cashier_can_sell_and_reserve_but_cannot_write_off_or_reverse_stock() {
    let tmp = TempDir::new().unwrap();
    let (db, _ws) = open_ws(&tmp, BusinessProfile::SmbGeneral);
    let co = CompanyCode::from("US01");
    let plant = PlantId::new("P1");
    let admin = Actor::system_admin("owner");
    let cashier = Actor {
        id: "clerk-1".into(),
        display_name: "Clerk One".into(),
        roles: vec![Role::Cashier],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![],
    };
    let policy = LedgerPolicy::default();

    let opening = LedgerService::post_movement(
        db.as_ref(),
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            co.clone(),
            plant.clone(),
            "SHOP",
            "TUBE-700",
            Qty::each(10),
            dec("4.00"),
            d(2026, 1, 1),
            "OPEN-1",
        ),
    )
    .unwrap();

    // Cashier can reserve stock for a phone hold and sell at the counter.
    LedgerService::post_movement(
        db.as_ref(),
        &cashier,
        &policy,
        MovementRequest::reserve(
            co.clone(),
            plant.clone(),
            "SHOP",
            "TUBE-700",
            Qty::each(1),
            d(2026, 1, 2),
            "HOLD-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        db.as_ref(),
        &cashier,
        &policy,
        MovementRequest::sales_delivery(
            co.clone(),
            plant.clone(),
            "SHOP",
            "TUBE-700",
            Qty::each(1),
            d(2026, 1, 2),
            "SALE-1",
        ),
    )
    .unwrap();

    // Cashier cannot post shrinkage write-offs (702), scrap (551), internal use (201), opening (561), or reversals (102).
    let mut opening_req = MovementRequest::cycle_count(
        co.clone(),
        plant.clone(),
        "SHOP",
        "TUBE-700",
        Qty::each(1),
        d(2026, 1, 3),
        "DENY-OPEN",
    );
    opening_req.movement_type = MovementType::OpeningStock;
    let mut internal_req = MovementRequest::scrap(
        co.clone(),
        plant.clone(),
        "SHOP",
        "TUBE-700",
        Qty::each(1),
        d(2026, 1, 3),
        "DENY-201",
    );
    internal_req.movement_type = MovementType::InternalUse;

    for req in [
        MovementRequest::cycle_count(
            co.clone(),
            plant.clone(),
            "SHOP",
            "TUBE-700",
            Qty::each(-1),
            d(2026, 1, 3),
            "DENY-702",
        ),
        MovementRequest::scrap(
            co.clone(),
            plant.clone(),
            "SHOP",
            "TUBE-700",
            Qty::each(1),
            d(2026, 1, 3),
            "DENY-551",
        ),
        internal_req,
        opening_req,
    ] {
        let mvt = req.movement_type;
        let err = LedgerService::post_movement(db.as_ref(), &cashier, &policy, req).unwrap_err();
        assert!(
            err.to_string().contains("adjust_stock"),
            "expected adjust_stock denial for {mvt:?}, got {err}"
        );
    }

    let rev_err = LedgerService::reverse_movement(
        db.as_ref(),
        &cashier,
        opening.stock_event_id,
        "cashier reversal attempt",
        d(2026, 1, 3),
    )
    .unwrap_err();
    assert!(
        rev_err.to_string().contains("adjust_stock"),
        "expected adjust_stock denial on reversal, got {rev_err}"
    );

    // Owner/admin can still post a cycle-count shrinkage adjustment cleanly.
    LedgerService::post_movement(
        db.as_ref(),
        &admin,
        &policy,
        MovementRequest::cycle_count(
            co,
            plant,
            "SHOP",
            "TUBE-700",
            Qty::each(-1),
            d(2026, 1, 3),
            "OWNER-COUNT",
        ),
    )
    .unwrap();
}

#[test]
fn generic_credit_card_csv_requires_sign_confirmation_and_remembers_mapping() {
    let tmp = TempDir::new().unwrap();
    let (_db, ws) = open_ws(&tmp, BusinessProfile::SmbGeneral);
    let csv1 = "Date,Description,Amount\n2026-01-10,BIKE PARTS SUPPLY,-49.99\n2026-01-20,AUTOPAY THANK YOU,30.00\n";

    // Unrecognized generic CSV on liability account 2050 fails closed until charge direction is confirmed.
    let err = import_statement_with_options(
        &ws,
        ImportStatementOptionsRequest {
            account_code: "2050".into(),
            format: StatementFormat::Csv,
            source_label: "card-jan.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(csv1.into()),
            lines: vec![],
            invert_signs: None,
            csv_column_map: None,
            sign_off: owner(),
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("Ambiguous credit-card CSV sign convention"), "{err}");

    // Confirming invert_signs=true normalizes purchases to +49.99 and payments to -30.00 and persists the mapping.
    let imp1 = import_statement_with_options(
        &ws,
        ImportStatementOptionsRequest {
            account_code: "2050".into(),
            format: StatementFormat::Csv,
            source_label: "card-jan.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(csv1.into()),
            lines: vec![],
            invert_signs: Some(true),
            csv_column_map: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(imp1.signs_inverted);
    let lines = list_statement_lines(&ws, "2050").unwrap();
    let purchase = lines.iter().find(|l| l.description.contains("BIKE PARTS")).unwrap();
    assert_eq!(purchase.amount, dec("49.99"));
    create_and_match_from_statement(
        &ws,
        CreateFromLineRequest {
            line_id: purchase.line_id.clone(),
            category_account: accounts::COGS.into(),
            memo: "Parts".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let accts = list_accounts(&ws, d(2026, 1, 31)).unwrap();
    assert_eq!(accts.iter().find(|a| a.code.as_str() == "2050").unwrap().balance, dec("49.99"));

    // Subsequent CSV on account 2050 without explicit invert_signs reuses the remembered mapping.
    let csv2 = "Date,Description,Amount\n2026-02-05,TUBE WHOLESALE,-15.00\n";
    let imp2 = import_statement_with_options(
        &ws,
        ImportStatementOptionsRequest {
            account_code: "2050".into(),
            format: StatementFormat::Csv,
            source_label: "card-feb.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(csv2.into()),
            lines: vec![],
            invert_signs: None,
            csv_column_map: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(imp2.signs_inverted);
    let lines2 = list_statement_lines(&ws, "2050").unwrap();
    assert_eq!(
        lines2.iter().find(|l| l.description.contains("TUBE WHOLESALE")).unwrap().amount,
        dec("15.00")
    );
}

#[test]
fn month_close_and_verify_agree_on_deposits_across_accounts_and_reject_unsupported_gl() {
    let tmp1 = TempDir::new().unwrap();
    let (_db1, ws1) = open_ws(&tmp1, BusinessProfile::EnterpriseMfg);
    record_opening_balances(
        &ws1,
        OpeningBalanceRequest {
            entry_id: "OPEN-UNSUPPORTED-DEP".into(),
            date: d(2026, 1, 1),
            memo: "Opening with unsupported 2400".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("25000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "2400".into(), amount: dec("25000.00"), side: Some("credit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(!verify_workspace(&ws1).unwrap().passed);
    let close_err = close_month(
        &ws1,
        CloseMonthRequest {
            year: 2026,
            month: 1,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner(),
        },
    )
    .unwrap_err();
    assert!(
        close_err.to_string().contains("customer deposit verification failed"),
        "expected close refusal on unsupported 2400 balance, got {close_err}"
    );

    // Custom deferred revenue account 2410 passes verify, close, and CPA export.
    let tmp2 = TempDir::new().unwrap();
    let (_db2, ws2) = open_ws(&tmp2, BusinessProfile::EnterpriseMfg);
    create_account(
        &ws2,
        CreateAccountRequest {
            code: "2410".into(),
            name: "Custom Pump Deposits".into(),
            account_type: AccountType::Liability,
            role: AccountRole::DeferredRevenue,
            parent_code: None,
            tax_line_hint: Some("Unearned customer advances".into()),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_customer_deposit(
        &ws2,
        RecordCustomerDepositRequest {
            deposit_id: "DEP-2410-1".into(),
            date: d(2026, 1, 12),
            customer_id: "CUST-1".into(),
            customer_name: "Cedar Customer".into(),
            amount: dec("1500.00"),
            deposit_account: "1100".into(),
            deferred_revenue_account: Some("2410".into()),
            target_revenue_account: Some("4000".into()),
            reference_order_id: None,
            description: "Custom valve deposit".into(),
            dimensions: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let v = verify_workspace(&ws2).unwrap();
    assert!(v.passed, "verify failed on custom 2410 deposit: {v:#?}");
    close_month(
        &ws2,
        CloseMonthRequest {
            year: 2026,
            month: 1,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let zip = build_accountant_zip_bytes(
        &ws2,
        d(2026, 1, 1),
        d(2026, 1, 31),
        "enterprise_mfg",
    )
    .unwrap();
    assert!(!zip.zip_bytes.is_empty());
}

#[test]
fn bank_overlap_is_order_independent_flags_revised_desc_and_verify_checks_attachments() {
    let tmp_a = TempDir::new().unwrap();
    let (_dba, wsa) = open_ws(&tmp_a, BusinessProfile::AgFarm);
    let tmp_b = TempDir::new().unwrap();
    let (_dbb, wsb) = open_ws(&tmp_b, BusinessProfile::AgFarm);

    let one_row = "Date,Description,Amount,Reference\n2026-01-24,POS BATCH JAN 24,1425.75,BATCH-0124\n";
    let two_rows = "Date,Description,Amount,Reference\n2026-01-24,POS BATCH JAN 24,1425.75,BATCH-0124\n2026-01-24,POS BATCH JAN 24,1425.75,BATCH-0124\n";
    let revised_desc = "Date,Description,Amount,Reference\n2026-01-24,POS BATCH JAN 24 FINAL,1425.75,BATCH-0124\n";

    let mk = |csv: &str, label: &str| ImportStatementOptionsRequest {
        account_code: "1100".into(),
        format: StatementFormat::Csv,
        source_label: label.into(),
        sign_convention: None,
        statement_id: None,
        period_start: None,
        period_end: None,
        opening_balance: None,
        closing_balance: None,
        raw_content: Some(csv.into()),
        lines: vec![],
        invert_signs: None,
        csv_column_map: None,
        sign_off: owner(),
    };

    // Order A: import [row1, row2] together.
    let res_a = import_statement_with_options(&wsa, mk(two_rows, "two.csv")).unwrap();
    assert_eq!(res_a.imported_count, 2);

    // Order B: import [row1], then [row1, row2].
    let res_b1 = import_statement_with_options(&wsb, mk(one_row, "one.csv")).unwrap();
    assert_eq!(res_b1.imported_count, 1);
    let res_b2 = import_statement_with_options(&wsb, mk(two_rows, "two.csv")).unwrap();
    assert_eq!(res_b2.imported_count, 1);
    assert_eq!(res_b2.duplicate_skipped_count, 1);

    let lines_a = list_statement_lines(&wsa, "1100").unwrap();
    let lines_b = list_statement_lines(&wsb, "1100").unwrap();
    assert_eq!(lines_a.len(), 2);
    assert_eq!(lines_b.len(), 2);
    assert_eq!(
        lines_a.iter().map(|l| &l.line_id).collect::<Vec<_>>(),
        lines_b.iter().map(|l| &l.line_id).collect::<Vec<_>>()
    );

    // Revised description on same (reference, date, amount) skips duplicate and emits warning.
    let res_rev = import_statement_with_options(&wsa, mk(revised_desc, "rev.csv")).unwrap();
    assert_eq!(res_rev.imported_count, 0);
    assert_eq!(res_rev.duplicate_skipped_count, 1);
    assert!(
        res_rev.warnings.iter().any(|w| w.contains("JAN 24 FINAL")),
        "expected revised description warning, got {:?}",
        res_rev.warnings
    );

    // Attachment evidence verification passes while .bin exists, fails when removed or tampered.
    let ok_v = verify_workspace(&wsa).unwrap();
    assert!(ok_v.passed, "{ok_v:#?}");
    assert_eq!(ok_v.checks.len(), 8);

    let att_id = res_a.attachment_id.clone();
    let (meta, orig_bytes) = wsa.read_attachment(&att_id).unwrap();
    let bin_path = wsa.attachments_dir().join(format!("{}.bin", meta.sha256));
    std::fs::remove_file(&bin_path).unwrap();
    let missing_v = verify_workspace(&wsa).unwrap();
    assert!(!missing_v.passed);
    assert!(
        missing_v
            .checks
            .iter()
            .find(|c| c.id == "attachments")
            .is_some_and(|c| !c.passed)
    );

    let mut tampered = orig_bytes.clone();
    tampered[0] ^= 0xFF;
    std::fs::write(&bin_path, &tampered).unwrap();
    assert!(wsa.read_attachment(&att_id).is_err());
    assert!(!verify_workspace(&wsa).unwrap().passed);
}

#[test]
fn annual_depreciation_rejects_stale_replay_when_assets_change() {
    let tmp = TempDir::new().unwrap();
    let (_db, ws) = open_ws(&tmp, BusinessProfile::AgFarm);

    register_fixed_asset(
        &ws,
        serde_json::from_value::<RegisterFixedAssetRequest>(serde_json::json!({
            "asset_id": "TRAC-1",
            "name": "Orchard Tractor",
            "category": "Machinery",
            "in_service_date": "2026-03-01",
            "cost_basis": "50000.00",
            "salvage_value": "0.00",
            "useful_life_months": 60,
            "method": "macrs5",
            "section_179_election": "0.00",
            "bonus_depreciation_rate_override": "0.00",
            "asset_account": "1500",
            "funding_account": "1100",
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap();

    let req = PostDepreciationRunRequest {
        run_id: "DEPR-2026-ANNUAL".into(),
        tax_year: 2026,
        posting_date: d(2026, 12, 31),
        asset_ids: vec![],
        business_income_limit: None,
        tax_regime: None,
        sign_off: owner(),
    };
    let first = post_depreciation_run(&ws, req.clone()).unwrap();
    assert!(!first.idempotent_replay);

    let replay = post_depreciation_run(&ws, req.clone()).unwrap();
    assert!(replay.idempotent_replay);
    assert_eq!(replay.total_depreciation, first.total_depreciation);

    // Adding a late sprayer changes the annual depreciation total; reusing DEPR-2026-ANNUAL must fail closed.
    register_fixed_asset(
        &ws,
        serde_json::from_value::<RegisterFixedAssetRequest>(serde_json::json!({
            "asset_id": "SPRAY-2",
            "name": "Air-Blast Sprayer",
            "category": "Machinery",
            "in_service_date": "2026-10-15",
            "cost_basis": "20000.00",
            "salvage_value": "0.00",
            "useful_life_months": 60,
            "method": "macrs5",
            "section_179_election": "0.00",
            "bonus_depreciation_rate_override": "0.00",
            "asset_account": "1500",
            "funding_account": "1100",
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap();

    let conflict = post_depreciation_run(&ws, req).unwrap_err();
    assert!(
        conflict.to_string().contains("already posted"),
        "expected stale depreciation run conflict, got {conflict}"
    );
}

#[test]
fn backup_archive_with_attachments_verifies_and_restores_over_missing_live_attachments() {
    let tmp = TempDir::new().unwrap();
    let reg = TenantRegistry::open(tmp.path()).unwrap();
    let db = reg.create_tenant("maple", Some("Maple Spoke Bikes")).unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "US01",
            "legal_name": "Maple Spoke Bikes",
            "business_profile": BusinessProfile::SmbGeneral,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        Ok(())
    })
    .unwrap();
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::from("US01"),
        reg.tenant_dir("maple").unwrap().join("attachments"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();

    let csv = "Date,Description,Amount,Reference\n2026-01-10,Deposit,25000.00,DEP-1\n";
    let imp = import_statement_with_options(
        &ws,
        ImportStatementOptionsRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "bank.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(csv.into()),
            lines: vec![],
            invert_signs: None,
            csv_column_map: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(imp.imported_count, 1);

    let archive_path = tmp.path().join("maple.tar.gz");
    reg.backup_tenant("maple", &archive_path).unwrap();
    let archive_bytes = std::fs::read(&archive_path).unwrap();

    // 1. CLI-equivalent bundle verification stages SQLite + attachments together and passes all 8 checks.
    let stage_tmp = TempDir::new().unwrap();
    let staged_db_path = stage_verified_backup_bundle(&archive_bytes, stage_tmp.path()).unwrap();
    let staged_db = Arc::new(TenantDb::open_read_only(&staged_db_path).unwrap());
    let archive_report = verify_tenant_db(&staged_db, None).unwrap();
    assert!(archive_report.passed, "{archive_report:#?}");
    assert_eq!(archive_report.checks.len(), 8);

    // 2. Delete the live attachments directory to simulate evidence loss, then restore in place
    //    with the server's verification callback: restore must succeed and repair the attachment.
    let live_att_dir = reg.tenant_dir("maple").unwrap().join("attachments");
    std::fs::remove_dir_all(&live_att_dir).unwrap();
    assert!(!verify_workspace(&ws).unwrap().passed);

    reg.restore_tenant_in_place_verified("maple", &archive_bytes, |staged_sqlite| {
        let sdb = Arc::new(TenantDb::open_read_only(staged_sqlite)?);
        let reports = verify_all_companies_in_db(&sdb)?;
        assert!(reports.iter().all(|r| r.passed), "{reports:#?}");
        Ok(())
    })
    .unwrap();

    let restored_db = reg.open_tenant("maple").unwrap();
    let post_restore = verify_tenant_db(&restored_db, None).unwrap();
    assert!(post_restore.passed, "{post_restore:#?}");
}

#[test]
fn february_reversal_cannot_hide_january_unsupported_inventory_or_deposits_and_mapped_roles_checked() {
    let tmp = TempDir::new().unwrap();
    let (_db, ws) = open_ws(&tmp, BusinessProfile::EnterpriseMfg);
    create_account(
        &ws,
        CreateAccountRequest {
            code: "1350".into(),
            name: "Custom Inventory".into(),
            account_type: AccountType::Asset,
            role: AccountRole::Inventory,
            parent_code: None,
            tax_line_hint: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "JAN-INV".into(),
            date: d(2026, 1, 15),
            memo: "Unsupported Jan inventory on 1350".into(),
            lines: vec![
                OpeningBalanceLine { account: "1350".into(), amount: dec("8400.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "3000".into(), amount: dec("8400.00"), side: Some("credit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    // Unreversed 1350 Inventory must fail verify_workspace.
    assert!(!verify_workspace(&ws).unwrap().passed);

    // Reversing in February zeroes current balance so latest verify passes, yet January CPA export must refuse!
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "FEB-REV".into(),
            date: d(2026, 2, 2),
            memo: "Feb reversal".into(),
            lines: vec![
                OpeningBalanceLine { account: "3000".into(), amount: dec("8400.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "1350".into(), amount: dec("8400.00"), side: Some("credit".into()) },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(verify_workspace(&ws).unwrap().passed);
    let jan_err = build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 1, 31), "enterprise_mfg")
        .unwrap_err();
    assert!(
        jan_err.to_string().contains("2026-01-31"),
        "expected January cutoff refusal after Feb reversal, got {jan_err}"
    );
}

#[test]
fn partial_section_179_election_honored_and_changed_asset_retry_rejected() {
    let tmp = TempDir::new().unwrap();
    let (_db, ws) = open_ws(&tmp, BusinessProfile::AgFarm);
    register_fixed_asset(
        &ws,
        serde_json::from_value::<RegisterFixedAssetRequest>(serde_json::json!({
            "asset_id": "SPRAY-179",
            "name": "Orchard Sprayer",
            "category": "Machinery",
            "in_service_date": "2026-04-01",
            "cost_basis": "52000.00",
            "salvage_value": "0.00",
            "useful_life_months": 60,
            "method": "section179",
            "section_179_election": "10000.00",
            "bonus_depreciation_rate_override": "0.00",
            "asset_account": "1500",
            "funding_account": "1100",
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap();

    // Re-registering the same asset_id with a changed Section 179 election must fail closed.
    let retry_err = register_fixed_asset(
        &ws,
        serde_json::from_value::<RegisterFixedAssetRequest>(serde_json::json!({
            "asset_id": "SPRAY-179",
            "name": "Orchard Sprayer",
            "category": "Machinery",
            "in_service_date": "2026-04-01",
            "cost_basis": "52000.00",
            "salvage_value": "0.00",
            "useful_life_months": 60,
            "method": "section179",
            "section_179_election": "20000.00",
            "bonus_depreciation_rate_override": "0.00",
            "asset_account": "1500",
            "funding_account": "1100",
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap_err();
    assert!(retry_err.to_string().contains("already exists"), "{retry_err}");

    let preview = preview_depreciation(
        &ws,
        &PostDepreciationRunRequest {
            run_id: "DEPR-PARTIAL-179".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec![],
            business_income_limit: Some(dec("100000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(preview.total_depreciation, dec("10000.00"));
}

#[test]
fn cashier_cannot_sell_below_catalog_price_or_cost_without_manager_approval() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let co = CompanyCode::new("BIKE");
    let plant = PlantId::new("SHOP");
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::seed_coa_for_profile(tx, co.as_str(), BusinessProfile::SmbGeneral)?;
        let company: CompanyRecord = from_value(json!({
            "company_code": "BIKE",
            "legal_name": "Maple Spoke Bikes",
            "business_profile": "smb_general",
            "base_currency": "USD"
        }))
        .unwrap();
        MasterStore::create(tx, &company)?;
        let item: ItemRecord = from_value(json!({
            "company": "BIKE",
            "id": "TUBE-700",
            "sku": "TUBE-700",
            "name": "700c Inner Tube",
            "kind": "purchased",
            "base_unit": "ea",
            "valuation_method": "fifo",
            "standard_unit_cost_6dp": "4.000000",
            "default_sell_price": "12.00"
        }))
        .unwrap();
        MasterStore::create(tx, &item)?;
        Ok(())
    })
    .unwrap();

    let admin = Actor::system_admin("owner");
    let policy = LedgerPolicy::new(bomcad_erp_core::Currency::USD);
    let mut open_req = MovementRequest::goods_receipt_po(
        co.clone(),
        plant.clone(),
        "COUNTER",
        "TUBE-700",
        Qty::each(5),
        dec("4.00"),
        d(2026, 1, 2),
        "OPEN-TUBE",
    );
    open_req.movement_type = MovementType::OpeningStock;
    LedgerService::post_movement(db.as_ref(), &admin, &policy, open_req).unwrap();

    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        co.clone(),
        dir.path().join("att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();

    let cashier = Actor {
        id: "clerk-1".into(),
        display_name: "Till Clerk".into(),
        roles: vec![Role::Cashier],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![plant.clone()],
    };

    let cashier_caller = FinanceCaller {
        actor: &cashier,
        display_name: "Till Clerk",
        is_agent: false,
    };
    let admin_caller = FinanceCaller {
        actor: &admin,
        display_name: "Owner",
        is_agent: false,
    };

    // A cashier attempting to sell a $12 part ($4 cost) for $0.01 must be rejected.
    let discounted_sale = json!({
        "company": "BIKE",
        "receipt_id": "DISC-01",
        "date": "2026-01-10",
        "plant": "SHOP",
        "part_id": "TUBE-700",
        "storage_location": "COUNTER",
        "quantity": "1",
        "unit_price": "0.01",
        "currency": "USD",
        "tax_rate": "0",
        "amount_paid": "0.01",
        "payment": "cash",
        "confirmed": true
    });
    let err = execute_books_op(
        &db,
        dir.path(),
        cashier_caller,
        "books.counter.sale",
        discounted_sale.clone(),
    )
    .expect_err("cashier below-catalog price override must be rejected");
    assert!(err.to_string().contains("override_price"), "{err}");

    // Cashier selling at the $12 catalog price succeeds.
    let normal_sale = json!({
        "company": "BIKE",
        "receipt_id": "FULL-01",
        "date": "2026-01-10",
        "plant": "SHOP",
        "part_id": "TUBE-700",
        "storage_location": "COUNTER",
        "quantity": "1",
        "unit_price": "12.00",
        "currency": "USD",
        "tax_rate": "0",
        "amount_paid": "12.00",
        "payment": "cash",
        "confirmed": true
    });
    execute_books_op(
        &db,
        dir.path(),
        cashier_caller,
        "books.counter.sale",
        normal_sale,
    )
    .unwrap();

    // A manager/admin with OverridePrice permission can authorize the markdown.
    execute_books_op(
        &db,
        dir.path(),
        admin_caller,
        "books.counter.sale",
        discounted_sale,
    )
    .unwrap();
    assert!(verify_workspace(&ws).unwrap().passed);
}

#[test]
fn deleting_close_checkpoint_fails_verify_and_blocks_cpa_export() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("LOCK"),
        dir.path().join("att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-1".into(),
            date: d(2026, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("1000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("1000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    close_month(
        &ws,
        CloseMonthRequest {
            year: 2026,
            month: 1,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(verify_workspace(&ws).unwrap().passed);

    db.with_writer_tx(|tx| {
        tx.execute("DELETE FROM checkpoints", [])?;
        Ok(())
    })
    .unwrap();

    let after = verify_workspace(&ws).unwrap();
    assert!(!after.passed, "deleting close checkpoint must fail verification");
    assert!(
        after
            .checks
            .iter()
            .any(|c| c.id == "closed_periods" && !c.passed && c.issues.iter().any(|i| i.contains("missing its required close checkpoint"))),
        "{after:#?}"
    );
    let zip_err = build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 1, 31), "smb_general")
        .expect_err("CPA export must fail when close checkpoint is missing");
    assert!(zip_err.to_string().contains("verification failed"), "{zip_err}");
}

#[test]
fn migrated_asset_blocks_missing_history_and_takes_5760_in_year_six_with_opening_depreciation() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("FARM"),
        dir.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();

    // Without opening_accumulated_depreciation, computing recovery year 6 for a 2021 asset fails closed.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SPRAYER-NO-HIST".into(),
            name: "Orchard Sprayer (Missing History)".into(),
            category: "machinery".into(),
            in_service_date: d(2021, 4, 15),
            acquisition_date: None,
            cost_basis: dec("100000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let missing_err = preview_depreciation(
        &ws,
        &PostDepreciationRunRequest {
            run_id: "DEP-2026-MISSING".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["SPRAYER-NO-HIST".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .expect_err("incomplete prior depreciation history must block year-6 preview");
    assert!(
        missing_err
            .to_string()
            .contains("missing prior depreciation history"),
        "{missing_err}"
    );

    // Registering with $94,240 prior accumulated depreciation (without reposting historical GL)
    // yields exact $5,760.00 in recovery year 6 and $0.00 ending adjusted basis.
    let asset = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SPRAYER-2021".into(),
            name: "Orchard Airblast Sprayer".into(),
            category: "machinery".into(),
            in_service_date: d(2021, 4, 15),
            acquisition_date: None,
            cost_basis: dec("100000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: Some(dec("94240.00")),
            opening_depreciated_through_year: Some(2025),
            opening_section_179_carryforward: None,
            notes: "Migrated from QBD with 5 years prior MACRS".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(asset.accumulated_depreciation, dec("94240.00"));
    assert_eq!(asset.net_book_value, dec("5760.00"));

    let preview = preview_depreciation(
        &ws,
        &PostDepreciationRunRequest {
            run_id: "DEP-2026-YR6".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["SPRAYER-2021".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(preview.total_depreciation, dec("5760.00"));
    assert_eq!(preview.lines[0].ending_accumulated_depreciation, dec("100000.00"));
    assert_eq!(preview.lines[0].ending_adjusted_basis, dec("0.00"));
}

#[test]
fn payroll_refuses_sales_tax_account_on_2230_and_loan_retry_rejects_changed_bank() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("PAYL"),
        dir.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();

    // Put "Sales Tax Payable" on account 2230; payroll import must refuse to post employer taxes into it.
    create_account(
        &ws,
        CreateAccountRequest {
            code: "2230".into(),
            name: "Sales Tax Payable".into(),
            account_type: AccountType::Liability,
            role: AccountRole::TaxPayable,
            parent_code: None,
            tax_line_hint: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    create_account(
        &ws,
        CreateAccountRequest {
            code: "1110".into(),
            name: "Savings Checking".into(),
            account_type: AccountType::Asset,
            role: AccountRole::Bank,
            parent_code: None,
            tax_line_hint: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-PAYL".into(),
            date: d(2026, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("50000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "1110".into(),
                    amount: dec("25000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("75000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    let payroll_err = import_payroll_register(
        &ws,
        PayrollRegisterImportRequest {
            batch_id: "PR-2026-01".into(),
            provider_name: "Gusto".into(),
            pay_period_start: d(2026, 1, 1),
            pay_period_end: d(2026, 1, 15),
            posting_date: d(2026, 1, 15),
            bank_account: "1100".into(),
            lines: vec![PayrollLineInput {
                cost_center: "ORCHARD".into(),
                gross_wages: dec("5000.00"),
                employer_taxes: dec("382.50"),
                employee_withholdings: dec("900.00"),
                net_pay: dec("4100.00"),
                is_h2a_exempt: false,
                h2a_exempt_wages: None,
                enterprise_tag: None,
            }],
            tax_remittance_date: None,
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            sign_off: owner(),
        },
    )
    .expect_err("payroll must refuse posting employer taxes into Sales Tax Payable on 2230");
    assert!(
        payroll_err.to_string().contains("Sales Tax Payable"),
        "{payroll_err}"
    );

    // Loan payment retry with a changed bank account or interest convention must fail closed.
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LN-TRACTOR".into(),
            lender_name: "Farm Credit".into(),
            loan_kind: LoanKind::TermLoan,
            origination_date: d(2026, 1, 1),
            maturity_date: d(2031, 1, 1),
            original_principal: dec("10000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(60),
            liability_account: None,
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let base_pay = RecordLoanPaymentRequest {
        payment_id: "LPMT-1".into(),
        loan_id: "LN-TRACTOR".into(),
        date: d(2026, 2, 1),
        total_payment: Some(dec("1050.00")),
        principal_amount: Some(dec("1000.00")),
        interest_amount: Some(dec("50.00")),
        use_actual_365_interest: false,
        pay_from_account: "1100".into(),
        memo: "Feb payment".into(),
        sign_off: owner(),
    };
    record_loan_payment(&ws, base_pay.clone()).unwrap();
    // Exact replay succeeds.
    record_loan_payment(&ws, base_pay.clone()).unwrap();
    // Changed bank account must fail.
    let mut changed_bank = base_pay.clone();
    changed_bank.pay_from_account = "1110".into();
    assert!(record_loan_payment(&ws, changed_bank).is_err());
    // Changed interest convention must fail.
    let mut changed_conv = base_pay;
    changed_conv.use_actual_365_interest = true;
    assert!(record_loan_payment(&ws, changed_conv).is_err());
}

#[test]
fn repurposed_6200_shop_rent_and_2400_tractor_loan_never_misclassify_fees_or_block_exports() {
    let dir = TempDir::new().unwrap();
    let (db, ws) = open_ws(&dir, BusinessProfile::SmbGeneral);

    // Repurpose 6200 as "Shop Rent" and 2400 as "Tractor Loan" (just like Maple Spoke / farm IIFs).
    db.with_writer_tx(|tx| {
        MasterStore::upsert_account(
            tx,
            &bomcad_master::UpsertAccountInput {
                code: bomcad_erp_core::AccountCode::new("6200"),
                company: CompanyCode::new("US01"),
                name: "Shop Rent".into(),
                account_type: AccountType::Expense,
                parent_code: None,
                role: Some("expense".into()),
                tax_line_hint: None,
                is_control: false,
                is_active: true,
            },
        )?;
        MasterStore::upsert_account(
            tx,
            &bomcad_master::UpsertAccountInput {
                code: bomcad_erp_core::AccountCode::new("2400"),
                company: CompanyCode::new("US01"),
                name: "Tractor Loan".into(),
                account_type: AccountType::Liability,
                parent_code: None,
                role: Some("term_loan".into()),
                tax_line_hint: None,
                is_control: false,
                is_active: true,
            },
        )?;
        Ok(())
    })
    .unwrap();

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-BIKE-FARM".into(),
            date: d(2026, 1, 5),
            memo: "Opening cash, card clearing, and tractor loan".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("30000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "1150".into(),
                    amount: dec("10.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "2400".into(),
                    amount: dec("25000.00"),
                    side: Some("credit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("5010.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    post_manual_journal(
        &ws,
        from_value::<PostManualJournalRequest>(json!({
            "entry_id": "RENT-JAN",
            "date": "2026-01-06",
            "reference": "January Shop Rent",
            "lines": [
                { "account": "6200", "debit": "1850.00", "credit": "0.00", "memo": "Shop Rent" },
                { "account": "1100", "debit": "0.00", "credit": "1850.00", "memo": "Checking" }
            ],
            "sign_off": owner()
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. 6200 Shop Rent is excluded from processor_fees.
    let stmts = financial_statements(&ws, d(2026, 1, 1), d(2026, 1, 31), AccountingBasis::Accrual)
        .unwrap();
    assert_eq!(stmts.processor_fees, Decimal::ZERO);

    // 2. Settling a card payout without a merchant-fee account fails closed rather than
    //    posting fees into 6200 Shop Rent.
    let payout_err = record_processor_payout(
        &ws,
        ProcessorPayoutRequest {
            payout_id: "PAYOUT-RENT-GUARD".into(),
            date: d(2026, 1, 10),
            bank_account: "1100".into(),
            processor_account: "1150".into(),
            fee_account: "6200".into(),
            gross_collected: Some(dec("10.00")),
            items: vec![],
            direct_revenue_account: None,
            fee_amount: dec("0.30"),
            net_deposit: dec("9.70"),
            reference: "Card payout".into(),
            sign_off: owner(),
        },
    )
    .expect_err("must refuse posting card fees to 6200 Shop Rent");
    assert!(payout_err.to_string().contains("Shop Rent"), "{payout_err}");

    // 3. Adding a dedicated Card Processing Fees account lets default routing succeed cleanly.
    create_account(
        &ws,
        CreateAccountRequest {
            code: "6220".into(),
            name: "Card Processing Fees".into(),
            account_type: AccountType::Expense,
            role: AccountRole::Other,
            parent_code: None,
            tax_line_hint: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    record_processor_payout(
        &ws,
        ProcessorPayoutRequest {
            payout_id: "PAYOUT-OK".into(),
            date: d(2026, 1, 10),
            bank_account: "1100".into(),
            processor_account: "1150".into(),
            fee_account: "6200".into(),
            gross_collected: Some(dec("10.00")),
            items: vec![],
            direct_revenue_account: None,
            fee_amount: dec("0.30"),
            net_deposit: dec("9.70"),
            reference: "Card payout".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let stmts_after =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 1, 31), AccountingBasis::Accrual)
            .unwrap();
    assert_eq!(stmts_after.processor_fees, dec("0.30"));

    // 4. 2400 Tractor Loan (LoanPayable) passes deposit verification and CPA/IIF exports.
    let ver = verify_workspace(&ws).unwrap();
    assert!(ver.passed, "2400 Tractor Loan should not trigger deposit error: {ver:#?}");
    let zip = build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 1, 31), "smb_general").unwrap();
    assert!(!zip.zip_bytes.is_empty());
    let iif = export_quickbooks_iif(&ws, None, None).unwrap();
    assert!(!iif.content.is_empty());
}

#[test]
fn fully_expensed_sec179_asset_allows_later_runs_and_short_stub_loan_clamps_to_maturity() {
    let dir = TempDir::new().unwrap();
    let (_db, ws) = open_ws(&dir, BusinessProfile::AgFarm);
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-CASH".into(),
            date: d(2026, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("100000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("100000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Register a 2026 asset fully expensed via Section 179.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SEC179-FULL".into(),
            name: "Grain Auger".into(),
            category: "machinery".into(),
            in_service_date: d(2026, 5, 1),
            acquisition_date: None,
            cost_basis: dec("25000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Section179,
            useful_life_months: Some(60),
            section_179_election: Some(dec("25000.00")),
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let run_2026 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEPR-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec![],
            business_income_limit: Some(dec("100000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(run_2026.total_depreciation, dec("25000.00"));

    // Register a 2027 5-year MACRS asset and post 2027 (SEC179-FULL has $0 so no 2027 line).
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "MOWER-2027".into(),
            name: "Disc Mower".into(),
            category: "machinery".into(),
            in_service_date: d(2027, 4, 1),
            acquisition_date: None,
            cost_basis: dec("10000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let run_2027 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEPR-2027".into(),
            tax_year: 2027,
            posting_date: d(2027, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(run_2027.total_depreciation, dec("2000.00"));

    // 2028 run MUST succeed without blocking on SEC179-FULL's omitted $0 2027 line.
    let preview_2028 = preview_depreciation(
        &ws,
        &PostDepreciationRunRequest {
            run_id: "DEPR-2028".into(),
            tax_year: 2028,
            posting_date: d(2028, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(preview_2028.total_depreciation, dec("3200.00"));

    // Quarterly loan from Jan 15 to Nov 15 (10 months) must clamp its 4th payment to Nov 15
    // with prorated stub interest rather than projecting to Jan 15 of the following year.
    let stub_loan = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LN-STUB".into(),
            lender_name: "Ag Operating Bank".into(),
            loan_kind: LoanKind::TermLoan,
            origination_date: d(2026, 1, 15),
            maturity_date: d(2026, 11, 15),
            original_principal: dec("10000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            payment_frequency: PaymentFrequency::Quarterly,
            term_periods: None,
            liability_account: None,
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let sched = amortization_schedule(&stub_loan).unwrap();
    assert_eq!(sched.len(), 4);
    let last = sched.last().unwrap();
    assert_eq!(last.due_date, d(2026, 11, 15));
    assert_eq!(last.ending_balance, Decimal::ZERO);
    // Full quarterly rate is 1.5%; 31/92 days stub must yield strictly less interest than full quarter.
    let full_qtr_interest = (last.beginning_balance * dec("0.015")).round_dp(2);
    assert!(
        last.interest_amount < full_qtr_interest,
        "expected prorated stub interest < {full_qtr_interest}, got {}",
        last.interest_amount
    );
}

#[test]
fn foreign_bill_blocks_usd_check_depr_cutoff_skips_covered_year_double_neg_and_periodic_loan() {
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(tmp.path().join("r15_guards.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("G15"),
        tmp.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();

    // 1. Double-negated bank amount '(-318.50)' fails closed, never flipping to +318.50.
    assert!(bomcad_books::banking::parse_flexible_money("(-318.50)").is_err());

    // 2. Migrated asset with opening_depreciated_through_year = 2026 skips 2026 preview ($0.00).
    register_fixed_asset(
        &ws,
        bomcad_books::RegisterFixedAssetRequest {
            asset_id: "FA-COVERED-2026".into(),
            name: "Migrated Sprayer".into(),
            category: "Farm Machinery".into(),
            in_service_date: d(2025, 3, 1),
            acquisition_date: Some(d(2025, 3, 1)),
            cost_basis: dec("40000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: Some(dec("20800.00")),
            opening_depreciated_through_year: Some(2026),
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let cov_2026 = bomcad_books::preview_depreciation(
        &ws,
        &bomcad_books::PostDepreciationRunRequest {
            run_id: "DEPR-COV-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["FA-COVERED-2026".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(cov_2026.total_depreciation, Decimal::ZERO);

    // 3. Periodic monthly loan payment over 31 days leaves $0.00 accrued residual (no Actual/365 mix).
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LN-PER-1".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "Farm Credit".into(),
            origination_date: d(2026, 1, 1),
            maturity_date: d(2031, 1, 1),
            original_principal: dec("50000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: None,
            liability_account: None,
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    bomcad_books::record_loan_payment(
        &ws,
        bomcad_books::RecordLoanPaymentRequest {
            payment_id: "LNPMT-1".into(),
            loan_id: "LN-PER-1".into(),
            date: d(2026, 2, 1),
            total_payment: Some(dec("1000.00")),
            principal_amount: None,
            interest_amount: None,
            use_actual_365_interest: false,
            pay_from_account: "1100".into(),
            memo: "Jan monthly".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let loan_sum = bomcad_books::loan_summaries(&ws).unwrap();
    let ln = loan_sum.iter().find(|l| l.loan.loan_id == "LN-PER-1").unwrap();
    assert_eq!(ln.loan.accrued_unpaid_interest, Decimal::ZERO);

    // 4. Domestic USD check must reject applying to a EUR vendor bill.
    bomcad_books::dispatch_json(
        &ws,
        "books.bills.record",
        serde_json::json!({
            "bill_id": "BILL-EUR-CHK",
            "vendor_id": "V-EU",
            "vendor_name": "Euro Pump GmbH",
            "date": "2026-01-10",
            "due_date": "2026-03-11",
            "currency": "EUR",
            "fx_rate_to_functional": "1.10",
            "lines": [{
                "account_code": "6250",
                "amount": "1240.50",
                "memo": "Valve body"
            }],
            "printed_reference": "EU-441",
            "sign_off": owner(),
        }),
    )
    .unwrap();
    let chk_err = bomcad_books::dispatch_json(
        &ws,
        "books.checks.write",
        serde_json::json!({
            "check_id": "CHK-EUR-BLOCK",
            "check_number": "1043",
            "bank_account_code": "1100",
            "date": "2026-01-20",
            "payee_vendor_id": "V-EU",
            "payee_name": "Euro Pump GmbH",
            "memo": "Try USD check on EUR bill",
            "apply_to_bill_ids": ["BILL-EUR-CHK"],
            "issue_method": "handwritten",
            "sign_off": owner(),
        }),
    )
    .expect_err("USD check must refuse foreign-currency EUR bill");
    assert!(chk_err.to_string().contains("EUR"), "{chk_err}");
}

#[test]
fn schedule_f_non_farm_hints_short_loan_sec179_and_cpa_control_guards() {
    let dir = TempDir::new().unwrap();
    let (_db, ws) = open_ws(&dir, BusinessProfile::AgFarm);

    // 1. Explicit non-Schedule-F tax hints (Schedule C) stay off Schedule F, and spraying
    // prefixes never override explicit expense cost types or tractor machinery rent (24a).
    for (code, name, acct_type, role, hint) in [
        ("4801", "Custom Spraying Receipts", AccountType::Revenue, AccountRole::Revenue, Some("Schedule C Line 1")),
        ("6440", "Custom Spraying Wages", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 26")),
        ("6441", "Custom Spraying Fuel", AccountType::Expense, AccountRole::Expense, None),
        ("6442", "Custom Spraying Wages Farm", AccountType::Expense, AccountRole::Expense, None),
        ("6443", "Custom Spraying Payroll Taxes", AccountType::Expense, AccountRole::Expense, None),
        ("6444", "Custom Spraying Depreciation", AccountType::Expense, AccountRole::Expense, None),
        ("6445", "Custom Spraying Equipment Interest", AccountType::Expense, AccountRole::Expense, None),
        ("6446", "Tractor Rental", AccountType::Expense, AccountRole::Expense, None),
    ] {
        create_account(
            &ws,
            CreateAccountRequest {
                code: code.into(),
                name: name.into(),
                account_type: acct_type,
                role,
                tax_line_hint: hint.map(str::to_string),
                parent_code: None,
                sign_off: owner(),
            },
        )
        .unwrap();
    }
    let jl = |acct: &str, dr: Option<&str>, cr: Option<&str>, memo: &str| {
        bomcad_books::ManualJournalLineInput {
            account: acct.into(),
            debit: dr.map(dec),
            credit: cr.map(dec),
            memo: memo.into(),
            ..Default::default()
        }
    };
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-FARM-TAX".into(),
            date: d(2026, 6, 15),
            reference: "TAX-CHECK".into(),
            lines: vec![
                jl("1100", Some("12000.00"), None, "Spray cash"),
                jl("4801", None, Some("12000.00"), "Sched C spray"),
                jl("6440", Some("4200.00"), None, "Sched C wages"),
                jl("6441", Some("500.00"), None, "Fuel"),
                jl("6442", Some("1100.00"), None, "Wages"),
                jl("6443", Some("180.00"), None, "FICA"),
                jl("6444", Some("900.00"), None, "Depr"),
                jl("6445", Some("300.00"), None, "Interest"),
                jl("6446", Some("450.00"), None, "Tractor rent"),
                jl("1100", None, Some("7630.00"), "Disbursements"),
            ],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let sf = bomcad_books::build_schedule_f_report(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Accrual,
    )
    .unwrap();
    let amt_for = |lines: &[bomcad_books::ScheduleFLineItem], num: &str| -> Decimal {
        lines.iter().find(|l| l.line == num).map(|l| l.amount).unwrap_or(Decimal::ZERO)
    };
    assert_eq!(amt_for(&sf.part_i_income, "2"), Decimal::ZERO, "Schedule C revenue stayed off Schedule F");
    assert_eq!(amt_for(&sf.part_ii_expenses, "13"), Decimal::ZERO, "Spraying prefix did not hijack Line 13");
    assert_eq!(amt_for(&sf.part_ii_expenses, "19"), dec("500.00"), "Fuel -> Line 19");
    assert_eq!(amt_for(&sf.part_ii_expenses, "22"), dec("1100.00"), "Farm wages -> Line 22 (Sched C excluded)");
    assert_eq!(amt_for(&sf.part_ii_expenses, "29"), dec("180.00"), "Payroll taxes -> Line 29");
    assert_eq!(amt_for(&sf.part_ii_expenses, "14"), dec("900.00"), "Depreciation -> Line 14");
    assert_eq!(amt_for(&sf.part_ii_expenses, "21b"), dec("300.00"), "Equipment interest -> Line 21b");
    assert_eq!(amt_for(&sf.part_ii_expenses, "24a"), dec("450.00"), "Tractor Rental -> Line 24a");

    // 2. Short final loan period: scheduled payoff and automatic periodic split match to the cent.
    let short_loan = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LN-SHORT-1".into(),
            lender_name: "Prairie Bank".into(),
            loan_kind: LoanKind::TermLoan,
            origination_date: d(2026, 1, 1),
            maturity_date: d(2026, 1, 16),
            original_principal: dec("60000.00"),
            credit_limit: None,
            apr_percent: dec("12.00"),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(1),
            liability_account: None,
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let sched = amortization_schedule(&short_loan).unwrap();
    assert_eq!(sched.len(), 1);
    assert_eq!(sched[0].interest_amount, dec("290.32"));
    assert_eq!(sched[0].scheduled_payment, dec("60290.32"));
    let pmt = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LNPMT-SHORT-1".into(),
            loan_id: "LN-SHORT-1".into(),
            date: d(2026, 1, 16),
            total_payment: Some(sched[0].scheduled_payment),
            principal_amount: None,
            interest_amount: None,
            use_actual_365_interest: false,
            pay_from_account: "1100".into(),
            memo: "Maturity payoff".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(pmt.interest_amount, dec("290.32"));
    assert_eq!(pmt.principal_amount, dec("60000.00"));

    // 3. Book StraightLine rejects Section 179 election.
    let asset_err = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "FA-SL-179".into(),
            name: "Book Straight-Line Sprayer".into(),
            category: "Machinery".into(),
            in_service_date: d(2026, 3, 1),
            cost_basis: dec("40000.00"),
            salvage_value: dec("4000.00"),
            method: bomcad_books::DepreciationMethod::StraightLine,
            useful_life_months: Some(84),
            section_179_election: Some(dec("10000.00")),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .expect_err("StraightLine book asset must reject Section 179 election");
    assert!(asset_err.to_string().contains("Section 179"), "{asset_err}");

    // 4. CPA adjustments CSV rejects direct posting to perpetual Inventory control (1300).
    let csv = "EntryRef,Date,AccountCode,Debit,Credit,Memo,Period13,Enterprise\n\
AJE-INV,2026-12-31,1300,25.00,0.00,Unsupported inventory plug,false,\n\
AJE-INV,2026-12-31,6200,0.00,25.00,Offset,false,\n";
    let cpa_err = bomcad_books::import_cpa_adjusting_entries_csv(&ws, csv, owner())
        .expect_err("CPA import must reject direct inventory control postings");
    assert!(cpa_err.to_string().contains("1300"), "{cpa_err}");
}
