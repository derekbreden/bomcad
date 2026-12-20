use std::io::Cursor;
use std::sync::Arc;

use bomcad_books::finance_service::{FinanceCaller, execute_books_op};
use bomcad_books::{
    AccountingBasis, ActionSignOff, BooksWorkspace, CloseMonthRequest, DepreciationMethod,
    FixedAsset, LivestockClass, LoanKind, OpeningBalanceLine, OpeningBalanceRequest,
    PaymentFrequency, RecordLoanPaymentRequest, RegisterFixedAssetRequest, RegisterLoanRequest,
    build_accountant_zip_bytes, build_schedule_f_report, close_month, financial_statements,
    list_accounts, list_customer_invoices, record_loan_payment, record_opening_balances,
    register_fixed_asset, register_loan, verify_workspace,
};
use bomcad_erp_core::{
    AccountCode, Actor, CompanyCode, Currency, FiscalPeriod, JournalEntry, JournalLine, PlantId,
    Qty,
};
use bomcad_finance::{AccountDef, FinanceEngine};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, MovementType};
use bomcad_master::{BusinessProfile, CompanyRecord, ItemRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{from_value, json};
use tempfile::TempDir;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff {
        confirmed: true,
        actor_id: Some("owner".into()),
        display_name: Some("Owner".into()),
        role: Some("admin".into()),
    }
}

#[test]
fn counter_sale_mixed_line_taxability_and_cash_card_split_tender_balance_and_return() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("BIKE");
    let plant = PlantId::new("SHOP");

    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::SmbGeneral)?;
        let comp: CompanyRecord = from_value(json!({
            "company_code": "BIKE",
            "legal_name": "Spoke & Trail Bikes",
            "business_profile": "smb_general",
            "base_currency": "USD"
        }))
        .unwrap();
        MasterStore::create(tx, &comp)?;
        let tube: ItemRecord = from_value(json!({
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
        let labor: ItemRecord = from_value(json!({
            "company": "BIKE",
            "id": "SVC-TUNE",
            "sku": "SVC-TUNE",
            "name": "Flat Repair Labor",
            "kind": "service",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "0.000000",
            "default_sell_price": "48.00",
            "revenue_account": "4300"
        }))
        .unwrap();
        MasterStore::create(tx, &tube)?;
        MasterStore::create(tx, &labor)?;
        Ok(())
    })
    .unwrap();

    let actor = Actor::system_admin("owner");
    let policy = LedgerPolicy::new(Currency::USD);
    let mut open_req = MovementRequest::goods_receipt_po(
        company.clone(),
        plant.clone(),
        "COUNTER",
        "TUBE-700",
        Qty::each(2),
        dec("4.00"),
        d(2026, 1, 1),
        "OPEN-STOCK",
    );
    open_req.movement_type = MovementType::OpeningStock;
    LedgerService::post_movement(db.as_ref(), &actor, &policy, open_req).unwrap();

    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company.clone(),
        dir.path().join("att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();

    // Mixed taxable parts ($12 at 8% = $0.96) plus tax-exempt labor ($48 at 0%) = $60.96,
    // paid $20.00 cash ($25.00 tendered, $5.00 change) and $40.96 card.
    let req = json!({
        "company": "BIKE",
        "receipt_id": "SPLIT-001",
        "date": "2026-01-12",
        "plant": "SHOP",
        "lines": [
            {
                "part_id": "TUBE-700",
                "storage_location": "COUNTER",
                "quantity": "1",
                "unit_price": "12.00",
                "taxable": true
            },
            {
                "part_id": "SVC-TUNE",
                "storage_location": "",
                "quantity": "1",
                "unit_price": "48.00",
                "taxable": false
            }
        ],
        "currency": "USD",
        "tax_rate": "8",
        "amount_paid": "60.96",
        "payment": "split",
        "cash_amount": "20.00",
        "card_amount": "40.96",
        "cash_tendered": "25.00",
        "confirmed": true
    });
    let caller = FinanceCaller {
        actor: &actor,
        display_name: "Owner",
        is_agent: false,
    };
    let res = execute_books_op(&db, dir.path(), caller, "books.counter.sale", req.clone()).unwrap();
    assert_eq!(res.data["tax_amount"], "0.96");
    assert_eq!(res.data["grand_total"], "60.96");
    assert_eq!(res.data["amount_paid"], "60.96");
    assert_eq!(res.data["counter_sale"]["payment"], "split");
    assert_eq!(res.data["counter_sale"]["cash_amount"], "20.00");
    assert_eq!(res.data["counter_sale"]["card_amount"], "40.96");

    // Idempotent retry returns the exact same receipt without duplicating GL or stock.
    let retry = execute_books_op(&db, dir.path(), caller, "books.counter.sale", req).unwrap();
    assert_eq!(retry.data["invoice_id"], "SPLIT-001");

    // Verify GL balances: 1120 Undeposited Cash = $20.00, 1150 Processor Clearing = $40.96, 2200 Sales Tax = $0.96, 1200 AR = $0.00.
    let accts = list_accounts(&ws, d(2026, 1, 31)).unwrap();
    let bal = |code: &str| {
        accts
            .iter()
            .find(|a| a.code.as_str() == code)
            .map(|a| a.balance)
            .unwrap_or(Decimal::ZERO)
    };
    assert_eq!(bal("1120"), dec("20.00"));
    assert_eq!(bal("1150"), dec("40.96"));
    assert_eq!(bal("2200"), dec("0.96"));
    assert_eq!(bal("1200"), Decimal::ZERO);

    let invs = list_customer_invoices(&ws, d(2026, 1, 31)).unwrap();
    assert!(invs.reconciles_to_gl);
    assert!(verify_workspace(&ws).unwrap().passed);

    // Return the tax-exempt labor line ($48.00 subtotal, $0.00 tax) cleanly.
    let ret = execute_books_op(
        &db,
        dir.path(),
        caller,
        "books.invoices.credit",
        json!({
            "credit_id": "CM-SPLIT-LAB",
            "date": "2026-01-13",
            "customer_id": "CUST-JO",
            "customer_name": "Jo Rider",
            "amount": "48.00",
            "tax_amount": "0.00",
            "source_receipt_id": "SPLIT-001",
            "source_receipt_line": 2,
            "description": "Refund labor",
            "sign_off": { "confirmed": true, "actor_id": "owner", "display_name": "Owner", "role": "admin" }
        }),
    )
    .unwrap();
    assert_eq!(ret.data["grand_total"], "-48.00");
    assert!(verify_workspace(&ws).unwrap().passed);
}

fn post_farm_payroll_workspace(split_accrual: bool) -> (TempDir, BooksWorkspace) {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("FARM"),
        dir.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-FARM".into(),
            date: d(2025, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("20000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("20000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    let actor = Actor::system_admin("owner");
    let defs: Vec<AccountDef> = list_accounts(&ws, d(2025, 1, 1))
        .unwrap()
        .into_iter()
        .map(|a| AccountDef::new(a.code, a.name, a.account_type))
        .collect();
    let engine = FinanceEngine::from_master_coa("qb-migrator", defs);
    let post_je = |id: &str, dt: NaiveDate, lines: Vec<JournalLine>| {
        let je = JournalEntry {
            id: id.to_string(),
            company: CompanyCode::new("FARM"),
            posting_date: dt,
            document_date: dt,
            period: FiscalPeriod::from_date(dt),
            reference: id.to_string(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: "owner".into(),
        };
        engine.post_journal(ws.store(), &actor, je).unwrap();
    };

    if split_accrual {
        post_je(
            "QB-IIF-WAGES",
            d(2025, 12, 31),
            vec![
                JournalLine::debit(AccountCode::from("6220"), dec("5000.00"), Currency::USD, "Harvest wages"),
                JournalLine::credit(AccountCode::from("1100"), dec("4200.00"), Currency::USD, "Net pay"),
                JournalLine::credit(AccountCode::from("2220"), dec("800.00"), Currency::USD, "Employee wh"),
            ],
        );
        post_je(
            "QB-IIF-EMPFICA",
            d(2025, 12, 31),
            vec![
                JournalLine::debit(AccountCode::from("6290"), dec("382.50"), Currency::USD, "Employer FICA"),
                JournalLine::credit(AccountCode::from("2230"), dec("382.50"), Currency::USD, "Employer FICA payable"),
            ],
        );
    } else {
        post_je(
            "QB-IIF-PAYROLL",
            d(2025, 12, 31),
            vec![
                JournalLine::debit(AccountCode::from("6220"), dec("5000.00"), Currency::USD, "Harvest wages"),
                JournalLine::debit(AccountCode::from("6290"), dec("382.50"), Currency::USD, "Employer FICA"),
                JournalLine::credit(AccountCode::from("1100"), dec("4200.00"), Currency::USD, "Net pay"),
                JournalLine::credit(AccountCode::from("2220"), dec("800.00"), Currency::USD, "Employee wh"),
                JournalLine::credit(AccountCode::from("2230"), dec("382.50"), Currency::USD, "Employer FICA payable"),
            ],
        );
    }

    // Partial EFTPS remittances in Jan 2026 ($200 + $182.50 employer tax alongside $800 withholding).
    post_je(
        "QB-IIF-REMIT-1",
        d(2026, 1, 5),
        vec![
            JournalLine::debit(AccountCode::from("2220"), dec("800.00"), Currency::USD, "EFTPS wh"),
            JournalLine::debit(AccountCode::from("2230"), dec("200.00"), Currency::USD, "EFTPS emp FICA part 1"),
            JournalLine::credit(AccountCode::from("1100"), dec("1000.00"), Currency::USD, "EFTPS payment 1"),
        ],
    );
    post_je(
        "QB-IIF-REMIT-2",
        d(2026, 1, 15),
        vec![
            JournalLine::debit(AccountCode::from("2230"), dec("182.50"), Currency::USD, "EFTPS emp FICA part 2"),
            JournalLine::credit(AccountCode::from("1100"), dec("182.50"), Currency::USD, "EFTPS payment 2"),
        ],
    );
    (dir, ws)
}

#[test]
fn cash_basis_schedule_f_payroll_tax_timing_matches_for_combined_and_split_entries() {
    let (_d1, ws_combined) = post_farm_payroll_workspace(false);
    let (_d2, ws_split) = post_farm_payroll_workspace(true);

    let line_amt = |sf: &bomcad_books::ScheduleFReport, line: &str| {
        sf.part_ii_expenses
            .iter()
            .find(|l| l.line == line)
            .map(|l| l.amount)
            .unwrap_or(Decimal::ZERO)
    };

    for ws in [&ws_combined, &ws_split] {
        // 2025 Cash Schedule F: $5,000 wages constructively paid, $0.00 unpaid employer payroll tax.
        let sf_2025_cash = build_schedule_f_report(ws, d(2025, 1, 1), d(2025, 12, 31), AccountingBasis::Cash).unwrap();
        assert_eq!(line_amt(&sf_2025_cash, "22"), dec("5000.00"));
        assert_eq!(line_amt(&sf_2025_cash, "29"), Decimal::ZERO);
        assert_eq!(sf_2025_cash.net_farm_profit_line_34, dec("-5000.00"));

        // 2025 Accrual Schedule F: $5,000 wages + $382.50 accrued employer payroll tax.
        let sf_2025_accr = build_schedule_f_report(ws, d(2025, 1, 1), d(2025, 12, 31), AccountingBasis::Accrual).unwrap();
        assert_eq!(line_amt(&sf_2025_accr, "22"), dec("5000.00"));
        assert_eq!(line_amt(&sf_2025_accr, "29"), dec("382.50"));

        // 2026 Cash Schedule F: $382.50 employer payroll tax recognized when remitted in Jan 2026.
        let sf_2026_cash = build_schedule_f_report(ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash).unwrap();
        assert_eq!(line_amt(&sf_2026_cash, "22"), Decimal::ZERO);
        assert_eq!(line_amt(&sf_2026_cash, "29"), dec("382.50"));
        assert_eq!(sf_2026_cash.net_farm_profit_line_34, dec("-382.50"));

        // Cash Balance Sheet stays balanced at both 2025-12-31 and 2026-01-31.
        let bs_2025 = financial_statements(ws, d(2025, 1, 1), d(2025, 12, 31), AccountingBasis::Cash).unwrap();
        assert!(bs_2025.balance_sheet.is_balanced, "2025 cash BS imbalanced");
        let bs_2026 = financial_statements(ws, d(2026, 1, 1), d(2026, 1, 31), AccountingBasis::Cash).unwrap();
        assert!(bs_2026.balance_sheet.is_balanced, "2026 cash BS imbalanced");
    }
}

#[test]
fn closed_period_bank_waiver_surfaces_in_verify_and_cpa_manifest() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("MFG"),
        dir.path().join("att"),
        Some(BusinessProfile::EnterpriseMfg),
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
                    amount: dec("10000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("10000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    let closed = close_month(
        &ws,
        CloseMonthRequest {
            year: 2026,
            month: 1,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: Some("Paper statement delayed by bank".into()),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(closed.bank_reconciliation_waived);
    assert_eq!(
        closed.bank_reconciliation_waiver_reason.as_deref(),
        Some("Paper statement delayed by bank")
    );

    let report = verify_workspace(&ws).unwrap();
    assert!(report.passed);
    assert_eq!(report.waived_bank_reconciliation_periods.len(), 1);
    assert_eq!(
        report.waived_bank_reconciliation_periods[0].reason.as_deref(),
        Some("Paper statement delayed by bank")
    );
    let cp_check = report.checks.iter().find(|c| c.id == "closed_periods").unwrap();
    assert!(cp_check.summary.contains("bank reconciliation waived"), "{}", cp_check.summary);

    let pkg = build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 1, 31), "hardware_mfg").unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(pkg.zip_bytes)).unwrap();
    let manifest: serde_json::Value = serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    let exceptions = manifest["review_exceptions"].as_array().unwrap();
    assert!(
        exceptions.iter().any(|e| e
            .as_str()
            .is_some_and(|s| s.contains("waived bank reconciliation") && s.contains("Paper statement delayed by bank"))),
        "expected bank-waiver exception in manifest: {exceptions:?}"
    );
}

#[test]
fn periodic_loan_payment_carries_forward_unpaid_interest_arrears() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("AG1"),
        dir.path().join("att"),
        Some(BusinessProfile::AgFarm),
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
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-ARR".into(),
            lender_name: "Farm Credit".into(),
            loan_kind: LoanKind::TermLoan,
            origination_date: d(2026, 1, 1),
            maturity_date: d(2027, 1, 1),
            original_principal: dec("12000.00"),
            credit_limit: None,
            apr_percent: dec("12.00"),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(12),
            liability_account: Some("2500".into()),
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Month 1 periodic interest = $12,000 * 12% / 12 = $120.00; short-pay $50.00 leaves $70.00 arrears.
    let p1 = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "PMT-1".into(),
            loan_id: "LOAN-ARR".into(),
            date: d(2026, 2, 1),
            pay_from_account: "1100".into(),
            principal_amount: None,
            interest_amount: None,
            total_payment: Some(dec("50.00")),
            use_actual_365_interest: false,
            memo: "Short payment".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p1.interest_amount, dec("50.00"));
    assert_eq!(p1.principal_amount, Decimal::ZERO);

    // Month 2 periodic interest settles $70.00 arrears plus $120.00 current = $190.00 before reducing principal.
    let p2 = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "PMT-2".into(),
            loan_id: "LOAN-ARR".into(),
            date: d(2026, 3, 1),
            pay_from_account: "1100".into(),
            principal_amount: None,
            interest_amount: None,
            total_payment: Some(dec("300.00")),
            use_actual_365_interest: false,
            memo: "Catch-up payment".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p2.interest_amount, dec("190.00"));
    assert_eq!(p2.principal_amount, dec("110.00"));
}

#[test]
fn bearing_trees_reject_declining_balance_macrs_classes_and_accept_macrs10_sl() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("ORCH"),
        dir.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();

    for bad_method in [
        DepreciationMethod::Macrs5,
        DepreciationMethod::Macrs7,
        DepreciationMethod::Macrs10,
        DepreciationMethod::Macrs15,
    ] {
        let err = register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: format!("TREE-{bad_method:?}"),
                name: "Honeycrisp Apple Trees Block A".into(),
                category: "orchard".into(),
                in_service_date: d(2026, 4, 1),
                cost_basis: dec("40000.00"),
                salvage_value: Decimal::ZERO,
                method: bad_method,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                notes: String::new(),
                sign_off: owner(),
            },
        )
        .expect_err("declining balance MACRS must be rejected on bearing fruit trees");
        assert!(err.to_string().contains("macrs10_sl"), "{err}");
    }

    let ok: FixedAsset = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "TREE-SL".into(),
            name: "Honeycrisp Apple Trees Block A".into(),
            category: "orchard".into(),
            in_service_date: d(2026, 4, 1),
            cost_basis: dec("40000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs10Sl,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(ok.method, DepreciationMethod::Macrs10Sl);
}
