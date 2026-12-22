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
                ..Default::default()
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
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ok.method, DepreciationMethod::Macrs10Sl);
}

#[test]
fn direct_invoice_enforces_sku_resolution_plant_wo_reserve_cap_and_fifo_arrival_order() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("MFG");
    let plant = PlantId::new("P100");
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::EnterpriseMfg)?;
        let comp: CompanyRecord = from_value(json!({
            "company_code": "MFG",
            "legal_name": "Cedar Valve & Pump",
            "business_profile": "enterprise_mfg",
            "base_currency": "USD"
        }))
        .unwrap();
        MasterStore::create(tx, &comp)?;
        let plant_rec: bomcad_master::PlantRecord = from_value(json!({
            "plant_id": "P100",
            "company": "MFG",
            "name": "Main Plant",
            "country_iso2": "US",
            "timezone": "UTC",
            "calendar_code": "STD"
        }))
        .unwrap();
        MasterStore::create(tx, &plant_rec)?;
        for (id, sku, name, kind, price) in [
            ("ITEM-SKU349", "SKU349", "Sold-Out Spare 349", "purchased", "12.50"),
            ("ITEM-SKU348", "SKU348", "Valve Seal 348", "purchased", "50.00"),
            ("PUMP-ASM", "PUMP-ASM", "Custom Pump Assembly", "manufactured", "500.00"),
        ] {
            let item: ItemRecord = from_value(json!({
                "company": "MFG",
                "id": id,
                "sku": sku,
                "name": name,
                "kind": kind,
                "base_unit": "ea",
                "valuation_method": "fifo",
                "standard_unit_cost_6dp": "10.000000",
                "default_sell_price": price
            }))
            .unwrap();
            MasterStore::create(tx, &item)?;
        }
        let bom: bomcad_master::BomRecord = from_value(json!({
            "id": "BOM-PUMP-P100",
            "company": "MFG",
            "plant_id": "P100",
            "parent_item_id": "PUMP-ASM",
            "revision": "A",
            "alt_bom": "01",
            "valid_from": "2026-01-01",
            "base_qty": "1",
            "lines": [{
                "component_item_id": "ITEM-SKU348",
                "qty_per": "6",
                "unit": "ea",
                "is_phantom": false,
                "is_optional": false,
                "fixed_qty": false,
                "component_scrap_pct": "0",
                "is_co_product": false,
                "is_by_product": false
            }]
        }))
        .unwrap();
        MasterStore::create(tx, &bom)?;
        Ok(())
    })
    .unwrap();

    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company.clone(),
        dir.path().join("att"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    let actor = Actor::system_admin("owner");
    let policy = LedgerPolicy::new(Currency::USD);

    // Receive older LOT-Z at $10 first, then newer LOT-A at $12 (lexicographically earlier).
    let mut rec_z = MovementRequest::goods_receipt_po(
        company.clone(),
        plant.clone(),
        "MAIN",
        "ITEM-SKU348",
        Qty::each(10),
        dec("10.00"),
        d(2026, 12, 1),
        "OPEN-Z",
    );
    rec_z.movement_type = MovementType::OpeningStock;
    rec_z.lot_id = Some(bomcad_erp_core::LotId::new("LOT-Z"));
    LedgerService::post_movement(db.as_ref(), &actor, &policy, rec_z).unwrap();

    let mut rec_a = MovementRequest::goods_receipt_po(
        company.clone(),
        plant.clone(),
        "MAIN",
        "ITEM-SKU348",
        Qty::each(10),
        dec("12.00"),
        d(2026, 12, 2),
        "OPEN-A",
    );
    rec_a.movement_type = MovementType::OpeningStock;
    rec_a.lot_id = Some(bomcad_erp_core::LotId::new("LOT-A"));
    LedgerService::post_movement(db.as_ref(), &actor, &policy, rec_a).unwrap();

    // Release a work order for 2 pumps requiring 12 units of ITEM-SKU348, leaving 8 available.
    let ops_actor = Actor::system_admin("planner");
    let wo_body: bomcad_ops::service::work_orders::CreateWorkOrderBody = from_value(json!({
        "id": "WO-2043",
        "company": "MFG",
        "plant_id": "P100",
        "item_id": "PUMP-ASM",
        "qty_ordered": "2",
        "start_date": "2026-12-03",
        "due_date": "2026-12-20",
        "auto_release": true
    }))
    .unwrap();
    bomcad_ops::service::work_orders::create_work_order(
        db.as_ref(),
        bomcad_ops::service::OpsCaller {
            actor: &ops_actor,
            is_agent: false,
        },
        wo_body,
    )
    .unwrap();

    let make_inv = |id: &str, part_id: &str, desc: &str, qty: &str, is_service: bool| {
        bomcad_books::create_customer_invoice(
            &ws,
            bomcad_books::CreateInvoiceRequest {
                invoice_id: id.into(),
                date: d(2026, 12, 5),
                due_date: Some(d(2027, 1, 4)),
                customer_id: "C-1".into(),
                customer_name: "River Works".into(),
                estimate_id: None,
                revenue_account: None,
                lines: vec![bomcad_books::InvoiceLineInput {
                    part_id: part_id.into(),
                    description: desc.into(),
                    quantity: dec(qty),
                    unit_price: dec("50.00"),
                    is_service,
                    ..Default::default()
                }],
                tax_amount: Some(Decimal::ZERO),
                tax_note: String::new(),
                sign_off: owner(),
                ..Default::default()
            },
        )
    };

    // 1. SKU349 (0 stock) rejected by SKU, blank part_id, unknown part_id, and is_service=true on stocked SKU.
    let err_sku_zero = make_inv("INV-01", "SKU349", "Spare 349", "1", false)
        .expect_err("sold-out SKU must fail");
    assert!(err_sku_zero.to_string().contains("0 ea available"), "{err_sku_zero}");

    let err_blank = make_inv("INV-02", "", "SKU349 Spare 349", "1", false)
        .expect_err("blank part_id on non-service line must fail when stocked catalog exists");
    assert!(err_blank.to_string().contains("SKU349"), "{err_blank}");

    let err_unknown = make_inv("INV-03", "NO-SUCH-SKU", "Unknown part", "1", false)
        .expect_err("unknown part_id must fail when stocked catalog exists");
    assert!(err_unknown.to_string().contains("Unknown catalog item"), "{err_unknown}");

    let err_service_override = make_inv("INV-04", "SKU348", "Valve Seal", "1", true)
        .expect_err("stocked catalog item cannot be billed with is_service=true");
    assert!(err_service_override.to_string().contains("stocked catalog item"), "{err_service_override}");

    // 2. Requesting 9 units across two 10-unit lots with 12-unit WO demand must fail at plant cap 8.
    let err_wo_cap = make_inv("INV-05", "SKU348", "Valve Seal", "9", false)
        .expect_err("invoice must respect plant-wide availability after released WO demand");
    assert!(err_wo_cap.to_string().contains("8 ea available"), "{err_wo_cap}");

    // 3. Selling 1 unit via SKU348 draws from older LOT-Z ($10) rather than newer LOT-A ($12),
    //    leaving $210.00 inventory value (from $220.00) and passing full verification.
    let ok = make_inv("INV-06", "SKU348", "Valve Seal", "1", false).unwrap();
    assert_eq!(ok.invoice_id, "INV-06");
    let ledger = bomcad_ledger::StockLedger::project(db.as_ref(), &company).unwrap();
    assert_eq!(ledger.total_stock_value(), dec("210.00"));
    assert!(verify_workspace(&ws).unwrap().passed);
}

#[test]
fn farm_schedule_f_same_day_loan_bank_csv_obbba_sec179_and_baseline_manifest_guards() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("FARM"),
        dir.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();

    // 1. Schedule F inference routes Sprayer services to Line 7 and Plant maintenance to Line 25.
    let att_dir = dir.path().join("att");
    let admin = Actor::system_admin("owner");
    let make_caller = || FinanceCaller {
        actor: &admin,
        display_name: "Owner",
        is_agent: false,
    };
    execute_books_op(
        &db,
        &att_dir,
        make_caller(),
        "books.accounts.create",
        json!({
            "company": "FARM",
            "code": "4810",
            "name": "Sprayer services",
            "account_type": "revenue",
            "role": "revenue",
            "sign_off": owner()
        }),
    )
    .unwrap();
    execute_books_op(
        &db,
        &att_dir,
        make_caller(),
        "books.accounts.create",
        json!({
            "company": "FARM",
            "code": "6810",
            "name": "Plant maintenance",
            "account_type": "expense",
            "role": "expense",
            "sign_off": owner()
        }),
    )
    .unwrap();
    for (id, dt, ref_s, acct_dr, acct_cr, amt, memo) in [
        ("JE-FARM-1", "2026-03-10", "SPRAY-1", "1100", "4810", "640.00", "Sprayer services"),
        ("JE-FARM-2", "2026-03-12", "MAINT-1", "6810", "1100", "210.00", "Plant maintenance"),
        ("JE-FARM-PR", "2026-03-15", "PR-UNREG", "6220", "1100", "400.00", "Unregistered wages"),
    ] {
        execute_books_op(
            &db,
            &att_dir,
            make_caller(),
            "books.journal.post",
            json!({
                "company": "FARM",
                "entry_id": id,
                "date": dt,
                "reference": ref_s,
                "description": memo,
                "lines": [
                    {"account": acct_dr, "debit": amt, "credit": "0.00", "memo": memo},
                    {"account": acct_cr, "debit": "0.00", "credit": amt, "memo": memo}
                ],
                "sign_off": owner()
            }),
        )
        .unwrap();
    }

    let sf = build_schedule_f_report(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
        .unwrap();
    assert_eq!(
        sf.part_i_income.iter().find(|l| l.line == "7").unwrap().amount,
        dec("640.00")
    );
    assert_eq!(
        sf.part_ii_expenses.iter().find(|l| l.line == "25").unwrap().amount,
        dec("210.00")
    );
    assert_eq!(
        sf.part_ii_expenses.iter().find(|l| l.line == "26").unwrap().amount,
        Decimal::ZERO
    );

    // 2. Baseline CPA ZIP surfaces review_exceptions directly and notes --extended for omitted schedules.
    let zip = build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 12, 31), "ag_farm").unwrap();
    assert!(
        zip.review_exceptions
            .iter()
            .any(|e| e.contains("--extended") && e.contains("13_form_943_payroll_summary.csv")),
        "expected --extended note in baseline exceptions, got {:?}",
        zip.review_exceptions
    );
    assert!(
        zip.review_exceptions
            .iter()
            .any(|e| e.contains("4810") && e.contains("Schedule F Line 7")),
        "expected inferred Schedule F line in review_exceptions, got {:?}",
        zip.review_exceptions
    );

    // 3. Bank CSV with both non-zero Debit and Credit fails closed instead of silently netting.
    let dual_csv = "Date,Description,Debit,Credit\n2026-03-15,Ambiguous Row,1000.00,800.00\n";
    let csv_err = bomcad_books::import_statement(
        &ws,
        bomcad_books::ImportStatementRequest {
            account_code: "1100".into(),
            format: bomcad_books::StatementFormat::Csv,
            source_label: "two.csv".into(),
            sign_convention: None,
            statement_id: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(dual_csv.into()),
            lines: vec![],
            sign_off: owner(),
        },
    )
    .expect_err("bank row with both non-zero debit and credit must fail closed");
    assert!(csv_err.to_string().contains("both non-zero debit"), "{csv_err}");

    // 4. Same-day second total-only periodic loan payment fails closed; explicit principal curtailment succeeds.
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-TRACTOR".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "AgCredit".into(),
            origination_date: d(2026, 1, 1),
            maturity_date: d(2031, 1, 1),
            original_principal: dec("50000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(60),
            liability_account: Some("2520".into()),
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let p1 = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LP-1".into(),
            loan_id: "LOAN-TRACTOR".into(),
            date: d(2026, 2, 1),
            pay_from_account: "1100".into(),
            principal_amount: None,
            interest_amount: None,
            total_payment: Some(dec("1250.00")),
            use_actual_365_interest: false,
            memo: "Regular monthly payment".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p1.interest_amount, dec("250.00"));
    assert_eq!(p1.principal_amount, dec("1000.00"));

    let same_day_err = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LP-2-AUTO".into(),
            loan_id: "LOAN-TRACTOR".into(),
            date: d(2026, 2, 1),
            pay_from_account: "1100".into(),
            principal_amount: None,
            interest_amount: None,
            total_payment: Some(dec("1000.00")),
            use_actual_365_interest: false,
            memo: "Extra curtailment".into(),
            sign_off: owner(),
        },
    )
    .expect_err("second same-day total-only periodic payment must fail closed");
    assert!(same_day_err.to_string().contains("already exists on 2026-02-01"), "{same_day_err}");

    let curtail = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LP-2-EXPLICIT".into(),
            loan_id: "LOAN-TRACTOR".into(),
            date: d(2026, 2, 1),
            pay_from_account: "1100".into(),
            principal_amount: Some(dec("1000.00")),
            interest_amount: Some(Decimal::ZERO),
            total_payment: Some(dec("1000.00")),
            use_actual_365_interest: false,
            memo: "Extra principal curtailment".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(curtail.remaining_principal_balance, dec("48000.00"));

    // 5. OBBBA 100% bonus requires explicit acquisition_date and Sec 179 requires business_income_limit.
    let obbba_err = register_fixed_asset(
        &ws,
        bomcad_books::RegisterFixedAssetRequest {
            asset_id: "OBBBA-NO-ACQ".into(),
            name: "Orchard Sprayer".into(),
            category: "machinery".into(),
            in_service_date: d(2026, 3, 1),
            acquisition_date: None,
            cost_basis: dec("50000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: None,
            bonus_depreciation_elected: true,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: Some(bomcad_books::DepreciationTaxRegime::Obbba2025),
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner(),
        },
    )
    .expect_err("OBBBA bonus after 2025-01-19 without acquisition_date must fail closed");
    assert!(obbba_err.to_string().contains("acquisition_date"), "{obbba_err}");

    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SEC179-REQ-LIMIT".into(),
            name: "Compact Loader".into(),
            category: "machinery".into(),
            in_service_date: d(2026, 3, 1),
            cost_basis: dec("20000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: Some(dec("15000.00")),
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            notes: String::new(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let sec179_err = bomcad_books::preview_depreciation(
        &ws,
        &bomcad_books::PostDepreciationRunRequest {
            run_id: "DEPR-NO-LIMIT".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["SEC179-REQ-LIMIT".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .expect_err("Section 179 without business_income_limit must fail closed");
    assert!(sec179_err.to_string().contains("business_income_limit"), "{sec179_err}");
}
