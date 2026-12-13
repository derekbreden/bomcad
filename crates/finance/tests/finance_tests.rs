use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros_helper::dec;
use tempfile::TempDir;

use bomcad_erp_core::{
    accounts, AccountCode, AccountType, Actor, CompanyCode, CostCenter, Currency, ErpError,
    EventStore, FiscalPeriod, FxTable, InMemoryEventStore, InvoiceKind, JournalEntry, JournalLine,
    JsonlSqliteStore, PartId, PartyTaxInfo, PeriodStatus, Role, TaxInvoice, TaxInvoiceLine, Unit,
    WbsId,
};
use bomcad_finance::{
    rollup_standard_cost, rollup_standard_cost_with_fx, AccountDef, AgingBucket, ApPaymentRequest,
    ArReceiptRequest, BomComponent, ChartOfAccounts, CostingCatalog, FinanceEngine,
    IntercompanyCategory, NormalBalance, PartCostInput, PayrollBatch, PayrollCostCenterLine,
    RoutingStep, StandardCostRevaluationRequest, SubledgerKind,
};

mod rust_decimal_macros_helper {
    use rust_decimal::Decimal;
    use std::str::FromStr;

    pub fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).expect("valid decimal literal")
    }
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn party(name: &str, tax_id: &str, country: &str) -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: name.to_string(),
        tax_id: tax_id.to_string(),
        country_iso2: country.to_string(),
        postal_code: "00000".to_string(),
        state: "ST".to_string(),
        city: "City".to_string(),
        street: "100 Main St".to_string(),
        tax_regime: None,
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_invoice(
    invoice_id: &str,
    company: &str,
    kind: InvoiceKind,
    issue_date: NaiveDate,
    due_date: NaiveDate,
    currency: Currency,
    fx_rate_to_functional: Decimal,
    seller: PartyTaxInfo,
    buyer: PartyTaxInfo,
    subtotal: Decimal,
    tax_total: Decimal,
    withholding_total: Decimal,
    wbs_id: Option<WbsId>,
    partner_company: Option<CompanyCode>,
) -> TaxInvoice {
    let grand_total = subtotal + tax_total - withholding_total;
    TaxInvoice {
        invoice_id: invoice_id.to_string(),
        company: CompanyCode::new(company),
        series: "INV".to_string(),
        folio: invoice_id.to_string(),
        kind,
        issue_datetime: issue_date.and_hms_opt(10, 0, 0).unwrap().and_utc(),
        due_date,
        currency,
        fx_rate_to_functional,
        seller,
        buyer,
        payment_terms: "NET30".to_string(),
        payment_method: "PPD".to_string(),
        payment_form: "03".to_string(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("ASM-001"),
            description: "Industrial Assembly".to_string(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: subtotal,
            line_total: subtotal,
            commodity_code: None,
            tax_category: "S".to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: tax_total,
            withholding_rate: Decimal::ZERO,
            withholding_amount: withholding_total,
        }],
        subtotal,
        tax_total,
        withholding_total,
        grand_total,
        reference_po: None,
        reference_so: None,
        wbs_id,
        partner_company,
    }
}

fn accountant(id: &str, companies: Vec<&str>) -> Actor {
    Actor {
        id: id.to_string(),
        display_name: id.to_string(),
        roles: vec![Role::Accountant],
        allowed_companies: companies.into_iter().map(CompanyCode::new).collect(),
        allowed_plants: vec![],
    }
}

#[test]
fn coa_covers_all_canonical_erp_core_accounts() {
    let coa = ChartOfAccounts::standard();
    let expected = [
        (accounts::CASH, AccountType::Asset, NormalBalance::Debit),
        (accounts::UNDEPOSITED_FUNDS, AccountType::Asset, NormalBalance::Debit),
        (accounts::PROCESSOR_CLEARING, AccountType::Asset, NormalBalance::Debit),
        (accounts::ACCOUNTS_RECEIVABLE, AccountType::Asset, NormalBalance::Debit),
        (accounts::INTERCOMPANY_RECEIVABLE, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_RAW, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_WIP, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_AT_SUBCONTRACTOR, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_FG, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_Q_STOCK, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_QUARANTINE, AccountType::Asset, NormalBalance::Debit),
        (accounts::INTERCOMPANY_IN_TRANSIT, AccountType::Asset, NormalBalance::Debit),
        (
            accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
            AccountType::ContraAsset,
            NormalBalance::Credit,
        ),
        (accounts::PREPAID_EXPENSES, AccountType::Asset, NormalBalance::Debit),
        (accounts::INPUT_VAT_RECEIVABLE, AccountType::Asset, NormalBalance::Debit),
        (accounts::FIXED_ASSETS, AccountType::Asset, NormalBalance::Debit),
        (accounts::ACCUMULATED_DEPRECIATION, AccountType::ContraAsset, NormalBalance::Credit),
        (accounts::COOP_RETAINED_EQUITY, AccountType::Asset, NormalBalance::Debit),
        (accounts::CREDIT_CARD, AccountType::Liability, NormalBalance::Credit),
        (accounts::ACCOUNTS_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::GR_IR_CLEARING, AccountType::Clearing, NormalBalance::Credit),
        (accounts::TAX_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::WITHHOLDING_TAX_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::EMPLOYER_PAYROLL_TAX_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::CREW_TIPS_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::INTERCOMPANY_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::OPERATING_LOC, AccountType::Liability, NormalBalance::Credit),
        (accounts::DEFERRED_REVENUE, AccountType::Liability, NormalBalance::Credit),
        (accounts::LOANS_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::COMMON_STOCK, AccountType::Equity, NormalBalance::Credit),
        (accounts::RETAINED_EARNINGS, AccountType::Equity, NormalBalance::Credit),
        (accounts::CTA_FX_TRANSLATION, AccountType::Equity, NormalBalance::Credit),
        (accounts::OWNERS_DRAW, AccountType::Equity, NormalBalance::Credit),
        (accounts::PRODUCT_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::INTERCOMPANY_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::ETO_PROJECT_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::SPARE_PARTS_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::SERVICE_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::TIPS_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::COOP_PATRONAGE_DIVIDENDS, AccountType::Revenue, NormalBalance::Credit),
        (accounts::CCC_COMMODITY_LOANS, AccountType::Revenue, NormalBalance::Credit),
        (accounts::FORM_4797_SEC_1231_GAIN_LOSS, AccountType::Revenue, NormalBalance::Credit),
        (accounts::FORM_4797_SEC_1245_RECAPTURE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::COGS, AccountType::Expense, NormalBalance::Debit),
        (accounts::SUBCONTRACT_COGS, AccountType::Expense, NormalBalance::Debit),
        (accounts::INTERCOMPANY_COGS, AccountType::Expense, NormalBalance::Debit),
        (accounts::INTERCOMPANY_SELLER_COGS, AccountType::Expense, NormalBalance::Debit),
        (accounts::PURCHASE_PRICE_VARIANCE, AccountType::Expense, NormalBalance::Debit),
        (accounts::MFG_USAGE_VARIANCE, AccountType::Expense, NormalBalance::Debit),
        (accounts::SCRAP_CYCLE_VARIANCE, AccountType::Expense, NormalBalance::Debit),
        (accounts::DIRECT_LABOR_APPLIED, AccountType::Expense, NormalBalance::Debit),
        (accounts::MACHINE_OVERHEAD_APPLIED, AccountType::Expense, NormalBalance::Debit),
        (accounts::WARRANTY_RMA_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::PAYROLL_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::FX_REALIZED_GAIN_LOSS, AccountType::Expense, NormalBalance::Debit),
        (accounts::FX_UNREALIZED_GAIN_LOSS, AccountType::Expense, NormalBalance::Debit),
        (accounts::PAYMENT_PROCESSING_FEES, AccountType::Expense, NormalBalance::Debit),
        (accounts::BANK_FEES, AccountType::Expense, NormalBalance::Debit),
        (accounts::RENT_LEASE_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::SOFTWARE_SAAS_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::OFFICE_SHOP_SUPPLIES, AccountType::Expense, NormalBalance::Debit),
        (accounts::SHIPPING_FREIGHT_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::INSURANCE_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::UTILITIES_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::OUTSIDE_SERVICES_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::REPAIRS_MAINTENANCE_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::FUEL_OIL_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::DEPRECIATION_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::INTEREST_EXPENSE, AccountType::Expense, NormalBalance::Debit),
    ];

    assert_eq!(coa.len(), expected.len());
    for (code, acct_type, normal) in expected {
        let def = coa
            .get(&AccountCode::from(code))
            .unwrap_or_else(|| panic!("missing account {code}"));
        assert_eq!(def.account_type, acct_type);
        assert_eq!(def.normal_balance, normal);
    }
}

#[test]
fn gl_rbac_period_lifecycle_checkpoint_and_reversal() {
    let dir = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let engine = FinanceEngine::new("test-gl");

    let admin = Actor::system_admin("admin");
    let us_acct = accountant("us-acct", vec!["US01"]);
    let engineer = Actor {
        id: "eng-1".into(),
        display_name: "Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };

    let us01 = CompanyCode::new("US01");
    let p_jan = FiscalPeriod::new(2026, 1).unwrap();
    assert_eq!(engine.period_status(&store, &us01, p_jan).unwrap(), PeriodStatus::Open);

    let je_cap = JournalEntry {
        id: "JE-001".into(),
        company: us01.clone(),
        posting_date: d(2026, 1, 5),
        document_date: d(2026, 1, 5),
        period: p_jan,
        reference: "CAP-001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("100000.00"), Currency::USD, "Capital cash"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("100000.00"), Currency::USD, "Common stock"),
        ],
        posted_by: "us-acct".into(),
    };

    // Unauthorized actor rejected.
    let err = engine.post_journal(&store, &engineer, je_cap.clone()).unwrap_err();
    assert!(matches!(err, ErpError::Unauthorized { .. }));

    // Unbalanced entry rejected.
    let mut bad = je_cap.clone();
    bad.id = "JE-BAD".into();
    bad.lines[1].credit = dec("99999.99");
    bad.lines[1].functional_credit = dec("99999.99");
    let err = engine.post_journal(&store, &us_acct, bad).unwrap_err();
    assert!(matches!(err, ErpError::UnbalancedJournal { .. }));

    // Valid posting succeeds.
    engine.post_journal(&store, &us_acct, je_cap.clone()).unwrap();

    // Duplicate entry ID rejected.
    assert!(engine.post_journal(&store, &us_acct, je_cap).is_err());

    // Post + reverse a mistaken expense entry.
    let je_err = JournalEntry {
        id: "JE-002".into(),
        company: us01.clone(),
        posting_date: d(2026, 1, 10),
        document_date: d(2026, 1, 10),
        period: p_jan,
        reference: "ERR-002".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::SCRAP_CYCLE_VARIANCE, dec("1250.00"), Currency::USD, "Mistaken scrap"),
            JournalLine::credit(accounts::INVENTORY_RAW, dec("1250.00"), Currency::USD, "Raw inv"),
        ],
        posted_by: "us-acct".into(),
    };
    engine.post_journal(&store, &us_acct, je_err).unwrap();

    let rev = engine
        .reverse_journal(&store, &us_acct, "JE-002", d(2026, 1, 12))
        .unwrap();
    assert_eq!(rev.entry.reverses_entry_id.as_deref(), Some("JE-002"));

    // Double reversal is rejected.
    assert!(engine.reverse_journal(&store, &us_acct, "JE-002", d(2026, 1, 13)).is_err());

    let tb = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
    assert!(tb.is_balanced);
    assert_eq!(tb.total_debits, tb.total_credits);
    assert_eq!(tb.account_debit_minus_credit(accounts::SCRAP_CYCLE_VARIANCE), dec("0"));
    assert_eq!(tb.account_debit_minus_credit(accounts::CASH), dec("100000.00"));

    // Soft close -> reopen -> soft close -> hard close with checkpoint.
    assert_eq!(
        engine.soft_close_period(&store, &us_acct, &us01, p_jan).unwrap(),
        PeriodStatus::SoftClosed
    );
    assert_eq!(
        engine.period_status(&store, &us01, p_jan).unwrap(),
        PeriodStatus::SoftClosed
    );
    assert_eq!(
        engine.open_period(&store, &us_acct, &us01, p_jan).unwrap(),
        PeriodStatus::Open
    );

    let cp = engine.close_period(&store, &us_acct, &us01, p_jan).unwrap();
    assert_eq!(cp.company, us01);
    assert_eq!(cp.period, p_jan);
    assert!(!cp.state_hash.is_empty());

    let loaded_cp = store.latest_checkpoint(&us01).unwrap().unwrap();
    assert_eq!(loaded_cp.state_hash, cp.state_hash);
    assert_eq!(loaded_cp.period, p_jan);

    // Posting to a closed period MUST fail even for Admin!
    let locked_je = JournalEntry {
        id: "JE-LOCKED".into(),
        company: us01.clone(),
        posting_date: d(2026, 1, 28),
        document_date: d(2026, 1, 28),
        period: p_jan,
        reference: "LATE".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("10.00"), Currency::USD, "Late"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec("10.00"), Currency::USD, "Late"),
        ],
        posted_by: "admin".into(),
    };
    let err = engine.post_journal(&store, &admin, locked_je).unwrap_err();
    assert!(matches!(err, ErpError::ClosedPeriod { .. }));

    // Hard-closed period cannot be reopened.
    let err = engine.open_period(&store, &admin, &us01, p_jan).unwrap_err();
    assert!(matches!(err, ErpError::ClosedPeriod { .. }));
}

#[test]
fn ap_ar_subledger_realized_fx_and_aging_buckets() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-sub");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Seed initial cash so Cash stays positive.
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "SEED-US01".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 1),
                document_date: d(2026, 1, 1),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "SEED".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("50000.00"), Currency::USD, "Seed cash"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("50000.00"), Currency::USD, "Capital"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    // 1. Foreign-currency Vendor Invoice: 10,000 EUR booked at 1.10 USD/EUR => $11,000.00 USD
    //    Includes 1,900 EUR input VAT and 500 EUR withholding => subtotal 8,600 + tax 1,900 - wht 500 = 10,000 EUR.
    let ap_inv = make_invoice(
        "VINV-100",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 9),
        Currency::EUR,
        dec("1.10"),
        party("Nordkapp Precision GmbH", "DE123456789", "DE"),
        party("BOMCAD US Inc", "12-3456789", "US"),
        dec("8600.00"),
        dec("1900.00"),
        dec("500.00"),
        None,
        None,
    );
    let posted_ap = engine
        .post_ap_invoice(&store, &admin, &ap_inv, Currency::USD, None)
        .unwrap();
    assert_eq!(posted_ap.functional_grand_total, dec("11000.00"));
    assert_eq!(posted_ap.control_account, AccountCode::from(accounts::ACCOUNTS_PAYABLE));

    // Partial payment #1: 4,000 EUR at 1.15 USD/EUR => booked $4,400, cash $4,600 => Realized FX Loss -$200.
    let pay1 = engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-1".into(),
                company: us01.clone(),
                invoice_id: "VINV-100".into(),
                payment_date: d(2026, 1, 20),
                amount: dec("4000.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.15"),
                cash_account: None,
                reference: "WIRE-1".into(),
            },
        )
        .unwrap();
    assert_eq!(pay1.booked_functional_amount, dec("4400.00"));
    assert_eq!(pay1.cash_functional_amount, dec("4600.00"));
    assert_eq!(pay1.realized_fx_gain_loss, dec("-200.00"));
    assert_eq!(pay1.remaining_open_amount, dec("6000.00"));
    assert_eq!(pay1.remaining_open_functional_amount, dec("6600.00"));

    // Overpayment rejected.
    assert!(engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-OVER".into(),
                company: us01.clone(),
                invoice_id: "VINV-100".into(),
                payment_date: d(2026, 1, 25),
                amount: dec("6000.01"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.05"),
                cash_account: None,
                reference: "OVER".into(),
            },
        )
        .is_err());

    // Final payment #2: 6,000 EUR at 1.05 USD/EUR => booked $6,600, cash $6,300 => Realized FX Gain +$300.
    let pay2 = engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-2".into(),
                company: us01.clone(),
                invoice_id: "VINV-100".into(),
                payment_date: d(2026, 1, 28),
                amount: dec("6000.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.05"),
                cash_account: None,
                reference: "WIRE-2".into(),
            },
        )
        .unwrap();
    assert_eq!(pay2.realized_fx_gain_loss, dec("300.00"));
    assert_eq!(pay2.remaining_open_amount, dec("0.00"));
    assert_eq!(pay2.remaining_open_functional_amount, dec("0.00"));
    assert!(engine.open_ap_items(&store, &us01, d(2026, 1, 31)).unwrap().is_empty());

    // 2. Foreign-currency Customer Invoice: 10,000 EUR booked at 1.10 ($11,000), collected at 1.16 ($11,600) => +$600 Gain.
    let ar_inv = make_invoice(
        "CINV-200",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::EUR,
        dec("1.10"),
        party("BOMCAD US Inc", "12-3456789", "US"),
        party("Munich Robotics GmbH", "DE987654321", "DE"),
        dec("10000.00"),
        dec("0.00"),
        dec("0.00"),
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &ar_inv, Currency::USD, None)
        .unwrap();
    let rec = engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-200".into(),
                company: us01.clone(),
                invoice_id: "CINV-200".into(),
                receipt_date: d(2026, 1, 29),
                amount: dec("10000.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.16"),
                cash_account: None,
                reference: "ACH-200".into(),
            },
        )
        .unwrap();
    assert_eq!(rec.realized_fx_gain_loss, dec("600.00"));

    // Total Realized FX Gain/Loss in Jan = -200 + 300 + 600 = +700.00 USD Gain.
    let is = engine
        .income_statement(&store, &us01, d(2026, 1, 1), d(2026, 1, 31))
        .unwrap();
    assert_eq!(is.fx_realized_gain_loss, dec("700.00"));

    // 3. Test all 5 Aging Buckets on AR as of 2026-06-30.
    let aging_cases = [
        ("AGE-CUR", d(2026, 6, 15), d(2026, 7, 15), dec("100.00"), AgingBucket::Current),
        ("AGE-15", d(2026, 5, 16), d(2026, 6, 15), dec("200.00"), AgingBucket::Days1To30),
        ("AGE-45", d(2026, 4, 16), d(2026, 5, 16), dec("300.00"), AgingBucket::Days31To60),
        ("AGE-75", d(2026, 3, 17), d(2026, 4, 16), dec("400.00"), AgingBucket::Days61To90),
        ("AGE-120", d(2026, 2, 1), d(2026, 3, 2), dec("500.00"), AgingBucket::Days90Plus),
    ];
    for (id, issue, due, amt, _) in &aging_cases {
        let inv = make_invoice(
            id,
            "US01",
            InvoiceKind::Standard,
            *issue,
            *due,
            Currency::USD,
            Decimal::ONE,
            party("BOMCAD US Inc", "12-3456789", "US"),
            party("Acme Robotics", "99-9999999", "US"),
            *amt,
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine
            .post_ar_invoice(&store, &admin, &inv, Currency::USD, None)
            .unwrap();
    }

    let aging = engine.ar_aging_report(&store, &us01, d(2026, 6, 30)).unwrap();
    assert_eq!(aging.current, dec("100.00"));
    assert_eq!(aging.days_1_30, dec("200.00"));
    assert_eq!(aging.days_31_60, dec("300.00"));
    assert_eq!(aging.days_61_90, dec("400.00"));
    assert_eq!(aging.days_90_plus, dec("500.00"));
    assert_eq!(aging.total, dec("1500.00"));
    for (id, _, _, _, expected_bucket) in &aging_cases {
        let found = aging.items.iter().find(|i| i.invoice_id == *id).unwrap();
        assert_eq!(found.bucket, *expected_bucket);
    }

    let bs = engine.balance_sheet(&store, &us01, d(2026, 6, 30)).unwrap();
    assert!(bs.is_balanced);
    assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);
}

#[test]
fn fx_revaluation_and_next_period_auto_reversal() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-fx");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Open foreign AR: 10,000 EUR @ 1.10 = $11,000.
    let ar_inv = make_invoice(
        "FX-AR-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 15),
        d(2026, 2, 14),
        Currency::EUR,
        dec("1.10"),
        party("BOMCAD US", "12-3456789", "US"),
        party("Euro Client", "DE111", "DE"),
        dec("10000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &ar_inv, Currency::USD, None)
        .unwrap();

    // Open foreign AP: 5,000 EUR @ 1.10 = $5,500.
    let ap_inv = make_invoice(
        "FX-AP-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 18),
        d(2026, 2, 17),
        Currency::EUR,
        dec("1.10"),
        party("Euro Supplier", "DE222", "DE"),
        party("BOMCAD US", "12-3456789", "US"),
        dec("5000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ap_invoice(&store, &admin, &ap_inv, Currency::USD, None)
        .unwrap();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.14"), d(2026, 1, 31), "ECB")
        .unwrap();

    let res = engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, true)
        .unwrap();
    assert_eq!(res.items.len(), 2);
    // AR: +400 gain; AP: -200 loss => Net +200 unrealized FX gain.
    assert_eq!(res.net_unrealized_gain_loss, dec("200.00"));
    assert!(res.revaluation_journal.is_some());
    assert_eq!(
        res.reversal_journal.as_ref().unwrap().entry.posting_date,
        d(2026, 2, 1)
    );

    // As of Jan 31: AR is $11,400, AP is $5,700, Unrealized FX Gain = +$200.
    let jan_bs = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    assert!(jan_bs.is_balanced);
    assert_eq!(jan_bs.asset(accounts::ACCOUNTS_RECEIVABLE), dec("11400.00"));
    assert_eq!(jan_bs.liability(accounts::ACCOUNTS_PAYABLE), dec("5700.00"));
    let jan_is = engine
        .income_statement(&store, &us01, d(2026, 1, 1), d(2026, 1, 31))
        .unwrap();
    assert_eq!(jan_is.fx_unrealized_gain_loss, dec("200.00"));

    // As of Feb 1 (after next-period auto-reversal): AR reverts to $11,000, AP reverts to $5,500, cumulative 6110 = 0.
    let feb_bs = engine.balance_sheet(&store, &us01, d(2026, 2, 1)).unwrap();
    assert!(feb_bs.is_balanced);
    assert_eq!(feb_bs.asset(accounts::ACCOUNTS_RECEIVABLE), dec("11000.00"));
    assert_eq!(feb_bs.liability(accounts::ACCOUNTS_PAYABLE), dec("5500.00"));
    let ytd_is = engine
        .income_statement(&store, &us01, d(2026, 1, 1), d(2026, 2, 1))
        .unwrap();
    assert_eq!(ytd_is.fx_unrealized_gain_loss, dec("0.00"));
}

#[test]
fn standard_cost_rollup_multilevel_and_revaluation() {
    let mut catalog = CostingCatalog::new();

    // Level 2 raw parts
    catalog.insert(PartCostInput::purchased(
        "GEAR-RAW",
        Currency::USD,
        dec("12.50"),
        dec("0.50"), // freight/duty
    ));
    catalog.insert(PartCostInput::purchased(
        "BEARING-RAW",
        Currency::USD,
        dec("8.00"),
        dec("0.25"),
    ));
    catalog.insert(PartCostInput::purchased(
        "HOUSING-RAW",
        Currency::USD,
        dec("40.00"),
        dec("2.00"),
    ));

    // Level 1 subassembly: GEARBOX-SUB (lot size 10)
    // 4 gears + 2 bearings + CNC machining (setup 2h / 10 = 0.2h, run 0.5h @ $50 labor, machine 0.5h @ $80 OH)
    catalog.insert(PartCostInput::manufactured(
        "GEARBOX-SUB",
        Currency::USD,
        dec("10"),
        vec![
            BomComponent::new("GEAR-RAW", dec("4")),
            BomComponent::new("BEARING-RAW", dec("2")),
        ],
        vec![RoutingStep {
            operation_no: 10,
            work_center: "WC-CNC-01".into(),
            cost_center: Some(CostCenter::new("CC-MFG")),
            setup_hours: dec("2.0"),
            run_hours_per_unit: dec("0.5"),
            labor_rate_per_hour: dec("50.00"),
            machine_hours_per_unit: dec("0.5"),
            machine_overhead_rate_per_hour: dec("80.00"),
            subcontract_cost_per_unit: dec("15.00"), // heat-treat outside processing
        }],
    ));

    // Level 0 finished good: ACTUATOR-ASM (lot size 5)
    // 1 GEARBOX-SUB + 1 HOUSING-RAW (with 5% scrap => 1.05) + final assembly labor (setup 1h / 5 = 0.2h, run 1.0h @ $40)
    catalog.insert(PartCostInput::manufactured(
        "ACTUATOR-ASM",
        Currency::USD,
        dec("5"),
        vec![
            BomComponent::new("GEARBOX-SUB", dec("1")),
            BomComponent::new("HOUSING-RAW", dec("1")).with_scrap(dec("0.05")),
        ],
        vec![RoutingStep {
            operation_no: 20,
            work_center: "WC-ASM-01".into(),
            cost_center: Some(CostCenter::new("CC-ASM")),
            setup_hours: dec("1.0"),
            run_hours_per_unit: dec("1.0"),
            labor_rate_per_hour: dec("40.00"),
            machine_hours_per_unit: dec("0"),
            machine_overhead_rate_per_hour: dec("0"),
            subcontract_cost_per_unit: dec("0"),
        }],
    ));

    let rollup = rollup_standard_cost(&catalog, &PartId::new("ACTUATOR-ASM"), d(2026, 1, 1)).unwrap();

    // Expected math:
    // GEARBOX-SUB:
    //   material = 4*12.50 + 2*8.00 = 50 + 16 = 66.00
    //   landed_sub = 4*0.50 + 2*0.25 + 15.00 = 2.00 + 0.50 + 15.00 = 17.50
    //   labor = (2/10 + 0.5) * 50 = 0.7 * 50 = 35.00
    //   machine_oh = (2/10 + 0.5) * 80 = 0.7 * 80 = 56.00
    //   total = 174.50
    // HOUSING-RAW (1.05 eff qty):
    //   material = 40 * 1.05 = 42.00
    //   landed_sub = 2 * 1.05 = 2.10
    // ACTUATOR-ASM own:
    //   labor = (1/5 + 1.0) * 40 = 1.2 * 40 = 48.00
    // ACTUATOR-ASM rolled_up:
    //   material = 66.00 + 42.00 = 108.00
    //   direct_labor = 35.00 + 48.00 = 83.00
    //   machine_overhead = 56.00
    //   landed_subcontract = 17.50 + 2.10 = 19.60
    //   total = 266.60
    assert_eq!(rollup.rolled_up.material, dec("108.0000"));
    assert_eq!(rollup.rolled_up.direct_labor, dec("83.0000"));
    assert_eq!(rollup.rolled_up.machine_overhead, dec("56.0000"));
    assert_eq!(rollup.rolled_up.landed_subcontract, dec("19.6000"));
    assert_eq!(rollup.total_unit_cost, dec("266.6000"));
    assert_eq!(
        rollup.rolled_up.total,
        rollup.rolled_up.material
            + rollup.rolled_up.direct_labor
            + rollup.rolled_up.machine_overhead
            + rollup.rolled_up.landed_subcontract
    );

    // Circular BOM detection.
    let mut bad_cat = CostingCatalog::new();
    bad_cat.insert(PartCostInput::manufactured(
        "A",
        Currency::USD,
        Decimal::ONE,
        vec![BomComponent::new("B", Decimal::ONE)],
        vec![],
    ));
    bad_cat.insert(PartCostInput::manufactured(
        "B",
        Currency::USD,
        Decimal::ONE,
        vec![BomComponent::new("A", Decimal::ONE)],
        vec![],
    ));
    assert!(rollup_standard_cost(&bad_cat, &PartId::new("A"), d(2026, 1, 1)).is_err());

    // Cross-currency rollup with FxTable.
    let mut fx_cat = CostingCatalog::new();
    fx_cat.insert(PartCostInput::purchased(
        "DE-MOTOR",
        Currency::EUR,
        dec("100.00"),
        dec("0.00"),
    ));
    fx_cat.insert(PartCostInput::manufactured(
        "US-DRIVE",
        Currency::USD,
        Decimal::ONE,
        vec![BomComponent::new("DE-MOTOR", dec("2"))],
        vec![],
    ));
    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 1), "ECB")
        .unwrap();
    let fx_rollup =
        rollup_standard_cost_with_fx(&fx_cat, &PartId::new("US-DRIVE"), d(2026, 1, 1), Some(&fx))
            .unwrap();
    assert_eq!(fx_rollup.total_unit_cost, dec("220.0000"));

    // Standard-cost revaluation variance posting (CK40N / MR21): 25 units on hand, old std $250 -> new std $266.60 => +$415.00 write-up.
    // Posting directly to LedgerService-owned inventory control accounts (1300/1310/1320/1330/1340/1390)
    // is rejected to protect MATDOC-to-ACDOCA reconciliation; dedicated non-MATDOC reserve accounts work.
    let store = InMemoryEventStore::new();
    let mut engine = FinanceEngine::new("test-cost");
    engine.coa_mut().register(AccountDef::new(
        "1350",
        "Standard Cost Revaluation Reserve",
        AccountType::Asset,
    ));
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    assert!(engine
        .post_standard_cost_revaluation(
            &store,
            &admin,
            &StandardCostRevaluationRequest {
                revaluation_id: "CK40N-BLOCKED-1320".into(),
                company: us01.clone(),
                part_id: PartId::new("ACTUATOR-ASM"),
                posting_date: d(2026, 1, 15),
                currency: Currency::USD,
                on_hand_qty: dec("25"),
                old_standard_cost: dec("250.00"),
                new_standard_cost: rollup.total_unit_cost,
                inventory_account: AccountCode::from(accounts::INVENTORY_FG),
                variance_account: Some(AccountCode::from(accounts::MFG_USAGE_VARIANCE)),
                wbs: None,
                cost_center: Some(CostCenter::new("CC-MFG")),
            },
        )
        .is_err());

    let reval = engine
        .post_standard_cost_revaluation(
            &store,
            &admin,
            &StandardCostRevaluationRequest {
                revaluation_id: "CK40N-2026-01".into(),
                company: us01.clone(),
                part_id: PartId::new("ACTUATOR-ASM"),
                posting_date: d(2026, 1, 15),
                currency: Currency::USD,
                on_hand_qty: dec("25"),
                old_standard_cost: dec("250.00"),
                new_standard_cost: rollup.total_unit_cost,
                inventory_account: AccountCode::from("1350"),
                variance_account: Some(AccountCode::from(accounts::MFG_USAGE_VARIANCE)),
                wbs: None,
                cost_center: Some(CostCenter::new("CC-MFG")),
            },
        )
        .unwrap();
    assert_eq!(reval.total_revaluation_amount, dec("415.00"));
    assert!(reval.journal.is_some());

    let bs = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    assert!(bs.is_balanced);
    assert_eq!(bs.asset("1350"), dec("415.00"));
}

#[test]
fn payroll_batch_import_and_validation() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-payroll");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Unbalanced payroll batch must be rejected.
    let bad_batch = PayrollBatch {
        batch_id: "PR-BAD".into(),
        company: us01.clone(),
        pay_period_start: d(2026, 1, 1),
        pay_period_end: d(2026, 1, 15),
        posting_date: d(2026, 1, 15),
        currency: Currency::USD,
        net_clearing_account: None,
        lines: vec![PayrollCostCenterLine {
            cost_center: CostCenter::new("CC-ENG"),
            wbs: None,
            gross_wages: dec("10000.00"),
            employer_taxes: dec("765.00"),
            employee_withholdings: dec("2500.00"),
            net_pay: dec("7400.00"), // off by $100!
        }],
    };
    assert!(engine.import_payroll_batch(&store, &admin, &bad_batch).is_err());

    // Valid multi-cost-center payroll batch.
    let batch = PayrollBatch {
        batch_id: "PR-2026-01".into(),
        company: us01.clone(),
        pay_period_start: d(2026, 1, 1),
        pay_period_end: d(2026, 1, 31),
        posting_date: d(2026, 1, 31),
        currency: Currency::USD,
        net_clearing_account: None,
        lines: vec![
            PayrollCostCenterLine {
                cost_center: CostCenter::new("CC-ENG"),
                wbs: Some(WbsId::new("WBS-ETO-01")),
                gross_wages: dec("20000.00"),
                employer_taxes: dec("1530.00"),
                employee_withholdings: dec("5000.00"),
                net_pay: dec("15000.00"),
            },
            PayrollCostCenterLine {
                cost_center: CostCenter::new("CC-MFG"),
                wbs: None,
                gross_wages: dec("15000.00"),
                employer_taxes: dec("1147.50"),
                employee_withholdings: dec("3300.00"),
                net_pay: dec("11700.00"),
            },
        ],
    };

    let res = engine.import_payroll_batch(&store, &admin, &batch).unwrap();
    assert_eq!(res.totals.total_gross_wages, dec("35000.00"));
    assert_eq!(res.totals.total_employer_taxes, dec("2677.50"));
    assert_eq!(res.totals.total_payroll_expense, dec("37677.50"));
    assert_eq!(res.totals.total_employee_withholdings, dec("8300.00"));
    assert_eq!(res.totals.total_net_pay, dec("26700.00"));

    // Duplicate payroll batch rejected.
    assert!(engine.import_payroll_batch(&store, &admin, &batch).is_err());

    let is = engine
        .income_statement(&store, &us01, d(2026, 1, 1), d(2026, 1, 31))
        .unwrap();
    assert_eq!(is.payroll_expense, dec("37677.50"));

    let bs = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    assert!(bs.is_balanced);
    assert_eq!(bs.liability(accounts::WITHHOLDING_TAX_PAYABLE), dec("8300.00"));
    assert_eq!(bs.liability(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE), dec("2677.50"));
    assert_eq!(bs.liability(accounts::TAX_PAYABLE), dec("0.00"));

    let cf = engine
        .cash_flow_statement(&store, &us01, d(2026, 1, 1), d(2026, 1, 31))
        .unwrap();
    assert!(cf.reconciles_to_gl);
    assert_eq!(cf.ending_cash, dec("-26700.00"));
    assert_eq!(cf.ending_cash, cf.gl_ending_cash);
}

#[test]
fn multi_entity_us01_de01_mx01_full_consolidation_and_unmatched_ic() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-cons");
    let admin = Actor::system_admin("admin");

    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let mx01 = CompanyCode::new("MX01");
    let p_jan = FiscalPeriod::new(2026, 1).unwrap();
    let wbs_eto = WbsId::new("WBS-ROBO-2026");

    // Dated FX table: EUR->USD and MXN->USD move across January so avg != closing != historical!
    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.08"), d(2026, 1, 1), "ECB")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 15), "ECB")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.14"), d(2026, 1, 31), "ECB")
        .unwrap();

    fx.add_rate(Currency::MXN, Currency::USD, dec("0.048"), d(2026, 1, 1), "BANXICO")
        .unwrap();
    fx.add_rate(Currency::MXN, Currency::USD, dec("0.050"), d(2026, 1, 15), "BANXICO")
        .unwrap();
    fx.add_rate(Currency::MXN, Currency::USD, dec("0.054"), d(2026, 1, 31), "BANXICO")
        .unwrap();

    // 1. Capitalize all 3 entities on Jan 1 (historical rate on equity!).
    for (co, ccy, amt) in [
        (&us01, Currency::USD, dec("250000.00")),
        (&de01, Currency::EUR, dec("100000.00")),
        (&mx01, Currency::MXN, dec("2000000.00")),
    ] {
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: format!("CAP-{co}"),
                    company: co.clone(),
                    posting_date: d(2026, 1, 1),
                    document_date: d(2026, 1, 1),
                    period: p_jan,
                    reference: format!("INIT-{co}"),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::CASH, amt, ccy, "Paid-in capital cash"),
                        JournalLine::credit(accounts::COMMON_STOCK, amt, ccy, "Common stock"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    }

    // 2. Intercompany Sale #1: DE01 (EUR) sells 10,000 EUR servo assembly to US01 (USD) on Jan 15 (spot 1.10).
    let de_to_us_ar = make_invoice(
        "IC-DE-US-01",
        "DE01",
        InvoiceKind::Intercompany,
        d(2026, 1, 15),
        d(2026, 2, 14),
        Currency::EUR,
        Decimal::ONE,
        party("BOMCAD DE GmbH", "DE123456789", "DE"),
        party("BOMCAD US Inc", "12-3456789", "US"),
        dec("10000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(us01.clone()),
    );
    engine
        .post_ar_invoice(&store, &admin, &de_to_us_ar, Currency::EUR, None)
        .unwrap();

    let us_from_de_ap = make_invoice(
        "IC-US-DE-01",
        "US01",
        InvoiceKind::Intercompany,
        d(2026, 1, 15),
        d(2026, 2, 14),
        Currency::EUR,
        dec("1.10"),
        party("BOMCAD DE GmbH", "DE123456789", "DE"),
        party("BOMCAD US Inc", "12-3456789", "US"),
        dec("10000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(de01.clone()),
    );
    engine
        .post_ap_invoice(&store, &admin, &us_from_de_ap, Currency::USD, None)
        .unwrap();

    // 3. Intercompany Sale #2: MX01 (MXN) sells 200,000 MXN machined brackets to US01 (USD) on Jan 15 (spot 0.050).
    let mx_to_us_ar = make_invoice(
        "IC-MX-US-01",
        "MX01",
        InvoiceKind::Intercompany,
        d(2026, 1, 15),
        d(2026, 2, 14),
        Currency::MXN,
        Decimal::ONE,
        party("BOMCAD MX SA de CV", "BMX200101AB1", "MX"),
        party("BOMCAD US Inc", "12-3456789", "US"),
        dec("200000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(us01.clone()),
    );
    engine
        .post_ar_invoice(&store, &admin, &mx_to_us_ar, Currency::MXN, None)
        .unwrap();

    let us_from_mx_ap = make_invoice(
        "IC-US-MX-01",
        "US01",
        InvoiceKind::Intercompany,
        d(2026, 1, 15),
        d(2026, 2, 14),
        Currency::MXN,
        dec("0.050"),
        party("BOMCAD MX SA de CV", "BMX200101AB1", "MX"),
        party("BOMCAD US Inc", "12-3456789", "US"),
        dec("200000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(mx01.clone()),
    );
    engine
        .post_ap_invoice(&store, &admin, &us_from_mx_ap, Currency::USD, None)
        .unwrap();

    // 4. ETO WBS Project workflow in US01 (Q-stock -> WIP -> COGS -> Milestone Revenue).
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "ETO-QSTOCK".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 8),
                document_date: d(2026, 1, 8),
                period: p_jan,
                reference: "PO-ETO-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INVENTORY_Q_STOCK, dec("30000.00"), Currency::USD, "Q-stock receipt")
                        .with_wbs(Some(wbs_eto.clone())),
                    JournalLine::credit(accounts::CASH, dec("30000.00"), Currency::USD, "Cash for Q-stock"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "ETO-WIP-COGS".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 18),
                document_date: d(2026, 1, 18),
                period: p_jan,
                reference: "WO-ETO-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INVENTORY_WIP, dec("5000.00"), Currency::USD, "Open WIP")
                        .with_wbs(Some(wbs_eto.clone())),
                    JournalLine::debit(accounts::COGS, dec("20000.00"), Currency::USD, "Shipped ETO COGS")
                        .with_wbs(Some(wbs_eto.clone())),
                    JournalLine::credit(accounts::INVENTORY_Q_STOCK, dec("25000.00"), Currency::USD, "Issued Q-stock")
                        .with_wbs(Some(wbs_eto.clone())),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();
    let eto_ar = make_invoice(
        "ETO-BILL-01",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 22),
        d(2026, 2, 21),
        Currency::USD,
        Decimal::ONE,
        party("BOMCAD US Inc", "12-3456789", "US"),
        party("Aerospace Dynamics LLC", "55-1234567", "US"),
        dec("40000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        Some(wbs_eto.clone()),
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &eto_ar, Currency::USD, None)
        .unwrap();

    // 5. External customer sales in DE01 (EUR) and MX01 (MXN).
    let de_ext_ar = make_invoice(
        "DE-EXT-01",
        "DE01",
        InvoiceKind::Standard,
        d(2026, 1, 20),
        d(2026, 2, 19),
        Currency::EUR,
        Decimal::ONE,
        party("BOMCAD DE GmbH", "DE123456789", "DE"),
        party("Stuttgart Automation AG", "DE555444333", "DE"),
        dec("25000.00"),
        dec("4750.00"),
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &de_ext_ar, Currency::EUR, None)
        .unwrap();

    let mx_ext_ar = make_invoice(
        "MX-EXT-01",
        "MX01",
        InvoiceKind::Standard,
        d(2026, 1, 21),
        d(2026, 2, 20),
        Currency::MXN,
        Decimal::ONE,
        party("BOMCAD MX SA de CV", "BMX200101AB1", "MX"),
        party("Monterrey Industrial SA", "MIN990101XY9", "MX"),
        dec("300000.00"),
        dec("48000.00"),
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &mx_ext_ar, Currency::MXN, None)
        .unwrap();

    // 6. Payroll imports in US01 (USD) and DE01 (EUR).
    engine
        .import_payroll_batch(
            &store,
            &admin,
            &PayrollBatch {
                batch_id: "US-PR-2026-01".into(),
                company: us01.clone(),
                pay_period_start: d(2026, 1, 1),
                pay_period_end: d(2026, 1, 31),
                posting_date: d(2026, 1, 31),
                currency: Currency::USD,
                net_clearing_account: None,
                lines: vec![PayrollCostCenterLine {
                    cost_center: CostCenter::new("CC-US-ENG"),
                    wbs: Some(wbs_eto.clone()),
                    gross_wages: dec("4000.00"),
                    employer_taxes: dec("400.00"),
                    employee_withholdings: dec("1000.00"),
                    net_pay: dec("3000.00"),
                }],
            },
        )
        .unwrap();

    engine
        .import_payroll_batch(
            &store,
            &admin,
            &PayrollBatch {
                batch_id: "DE-PR-2026-01".into(),
                company: de01.clone(),
                pay_period_start: d(2026, 1, 1),
                pay_period_end: d(2026, 1, 31),
                posting_date: d(2026, 1, 31),
                currency: Currency::EUR,
                net_clearing_account: None,
                lines: vec![PayrollCostCenterLine {
                    cost_center: CostCenter::new("CC-DE-MFG"),
                    wbs: None,
                    gross_wages: dec("8000.00"),
                    employer_taxes: dec("1600.00"),
                    employee_withholdings: dec("2400.00"),
                    net_pay: dec("5600.00"),
                }],
            },
        )
        .unwrap();

    // 7. Period-end FX Revaluation on US01 (revalues open EUR & MXN IC Payables to Jan 31 closing rates + auto-reverses Feb 1!).
    let reval = engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, true)
        .unwrap();
    // EUR AP: 10,000 * (1.14 - 1.10) = +400 liability => -400 loss
    // MXN AP: 200,000 * (0.054 - 0.050) = +800 liability => -800 loss
    // Total Unrealized FX Loss = -1,200.00 USD
    assert_eq!(reval.net_unrealized_gain_loss, dec("-1200.00"));

    // Verify WBS Project Margin in US01:
    // Revenue = $40,000, COGS = $20,000, Direct payroll = $4,400, Total cost = $24,400
    // Gross Margin = $15,600 (39.00%), Q-Stock remaining = $5,000, WIP = $5,000.
    let wbs_margin = engine.wbs_project_margin(&store, &us01, &wbs_eto).unwrap();
    assert_eq!(wbs_margin.actual_revenue, dec("40000.00"));
    assert_eq!(wbs_margin.cogs, dec("20000.00"));
    assert_eq!(wbs_margin.direct_project_expenses, dec("4400.00"));
    assert_eq!(wbs_margin.q_stock_balance, dec("5000.00"));
    assert_eq!(wbs_margin.wip_balance, dec("5000.00"));
    assert_eq!(wbs_margin.gross_margin, dec("15600.00"));
    assert_eq!(wbs_margin.gross_margin_pct, Some(dec("39.00")));

    // 8. Close 2026-01 across all 3 entities and verify period lock + checkpoints.
    for co in [&us01, &de01, &mx01] {
        let cp = engine.close_period(&store, &admin, co, p_jan).unwrap();
        assert_eq!(cp.period, p_jan);
        assert_eq!(engine.period_status(&store, co, p_jan).unwrap(), PeriodStatus::Closed);

        let cf = engine
            .cash_flow_statement(&store, co, d(2026, 1, 1), d(2026, 1, 31))
            .unwrap();
        assert!(cf.reconciles_to_gl);
        assert_eq!(cf.ending_cash, cf.gl_ending_cash);
    }

    // 9. Full Multi-Entity Consolidation into USD for 2026-01!
    let report = engine
        .consolidate_group(
            &store,
            &[us01.clone(), de01.clone(), mx01.clone()],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 1, 31),
        )
        .unwrap();

    // Consolidated Balance Sheet MUST balance to exact 0.00!
    assert!(report.balance_sheet.is_balanced);
    assert_eq!(report.balance_sheet.balance_difference, Decimal::ZERO);
    assert_eq!(
        report.balance_sheet.total_assets,
        report.balance_sheet.total_liabilities + report.balance_sheet.total_equity
    );

    // US01 has CTA == 0; DE01 and MX01 have non-zero CTA (3200) because closing != historical/average rates!
    let us_sum = report.entities.iter().find(|e| e.company == us01).unwrap();
    let de_sum = report.entities.iter().find(|e| e.company == de01).unwrap();
    let mx_sum = report.entities.iter().find(|e| e.company == mx01).unwrap();
    assert_eq!(us_sum.cta_adjustment, Decimal::ZERO);
    assert_ne!(de_sum.cta_adjustment, Decimal::ZERO);
    assert_ne!(mx_sum.cta_adjustment, Decimal::ZERO);
    assert_eq!(
        report.balance_sheet.cta_total,
        us_sum.cta_adjustment + de_sum.cta_adjustment + mx_sum.cta_adjustment
    );

    // Both (DE01 -> US01) $11,400 and (MX01 -> US01) $10,800 IC AR/AP MUST eliminate to EXACT 0.00!
    assert_eq!(report.balance_sheet.intercompany_arap_eliminated, dec("22200.00"));
    assert!(!report
        .balance_sheet
        .assets
        .contains_key(&AccountCode::from(accounts::INTERCOMPANY_RECEIVABLE)));
    assert!(!report
        .balance_sheet
        .liabilities
        .contains_key(&AccountCode::from(accounts::INTERCOMPANY_PAYABLE)));
    assert!(report
        .unmatched_intercompany
        .iter()
        .all(|u| u.category != IntercompanyCategory::ArAp));

    // Matched IC Revenue/COGS eliminated cleanly (and FX spot-vs-average timing diff flagged with exact entity pairs).
    assert!(report.income_statement.intercompany_revenue_eliminated > Decimal::ZERO);
    assert_eq!(
        report.income_statement.intercompany_revenue_eliminated,
        report.income_statement.intercompany_cogs_eliminated
    );

    // 10. Now post an UNMATCHED intercompany sale in Feb (DE01 bills MX01 5,000 EUR; MX01 hasn't booked AP yet)
    //     and confirm consolidation flags the exact entity pair (DE01, MX01) while STILL balancing to 0.00!
    let unmatched_inv = make_invoice(
        "IC-DE-MX-INTRANSIT",
        "DE01",
        InvoiceKind::Intercompany,
        d(2026, 2, 10),
        d(2026, 3, 12),
        Currency::EUR,
        Decimal::ONE,
        party("BOMCAD DE GmbH", "DE123456789", "DE"),
        party("BOMCAD MX SA de CV", "BMX200101AB1", "MX"),
        dec("5000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(mx01.clone()),
    );
    engine
        .post_ar_invoice(&store, &admin, &unmatched_inv, Currency::EUR, None)
        .unwrap();

    let feb_report = engine
        .consolidate_group(
            &store,
            &[us01.clone(), de01.clone(), mx01.clone()],
            Currency::USD,
            &fx,
            d(2026, 2, 1),
            d(2026, 2, 28),
        )
        .unwrap();
    assert!(feb_report.balance_sheet.is_balanced);
    assert_eq!(feb_report.balance_sheet.balance_difference, Decimal::ZERO);

    let flagged_arap = feb_report.unmatched_intercompany.iter().find(|u| {
        u.category == IntercompanyCategory::ArAp
            && u.creditor_or_seller == de01
            && u.debtor_or_buyer.as_ref() == Some(&mx01)
    });
    assert!(flagged_arap.is_some());
    assert_eq!(flagged_arap.unwrap().residual, dec("5700.00")); // 5,000 EUR * 1.14

    let flagged_rev = feb_report.unmatched_intercompany.iter().find(|u| {
        u.category == IntercompanyCategory::RevenueCogs
            && u.creditor_or_seller == de01
            && u.debtor_or_buyer.as_ref() == Some(&mx01)
    });
    assert!(flagged_rev.is_some());
    assert_eq!(flagged_rev.unwrap().residual, dec("5700.00"));
}

#[test]
fn soft_close_blocks_sales_rep_and_allows_controller() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-soft");
    let controller = accountant("controller", vec!["US01"]);
    let sales_rep = Actor {
        id: "sales-1".into(),
        display_name: "Sales Rep".into(),
        roles: vec![Role::SalesRep],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![],
    };
    let us01 = CompanyCode::new("US01");
    let p_jan = FiscalPeriod::new(2026, 1).unwrap();

    // Open period: SalesRep can post AR invoice.
    let inv1 = make_invoice(
        "SO-OPEN-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 9),
        Currency::USD,
        Decimal::ONE,
        party("BOMCAD US", "12-3456789", "US"),
        party("Client A", "88-111", "US"),
        dec("500.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &sales_rep, &inv1, Currency::USD, None)
        .unwrap();

    // Soft-close Jan: SalesRep is now blocked, while Controller (Permission::ClosePeriod) can still post adjustments!
    engine
        .soft_close_period(&store, &controller, &us01, p_jan)
        .unwrap();

    let inv2 = make_invoice(
        "SO-SOFT-2",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 25),
        d(2026, 2, 24),
        Currency::USD,
        Decimal::ONE,
        party("BOMCAD US", "12-3456789", "US"),
        party("Client B", "88-222", "US"),
        dec("250.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    let err = engine
        .post_ar_invoice(&store, &sales_rep, &inv2, Currency::USD, None)
        .unwrap_err();
    assert!(matches!(err, ErpError::ClosedPeriod { .. }));

    // Controller posts closing accrual in soft-closed period.
    engine
        .post_journal(
            &store,
            &controller,
            JournalEntry {
                id: "ADJ-SOFT".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 31),
                document_date: d(2026, 1, 31),
                period: p_jan,
                reference: "CLOSE-ADJ".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("100.00"), Currency::USD, "Accrual"),
                    JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("100.00"), Currency::USD, "Accrual AP"),
                ],
                posted_by: "controller".into(),
            },
        )
        .unwrap();
}

#[test]
fn fx_revaluation_consecutive_periods_without_auto_reversal_and_closed_rejection() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-fx-inc");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    let ar_inv = make_invoice(
        "FX-INC-AR",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 15),
        d(2026, 4, 15),
        Currency::EUR,
        dec("1.10"),
        party("BOMCAD US", "12-3456789", "US"),
        party("Euro Client", "DE111", "DE"),
        dec("10000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &ar_inv, Currency::USD, None)
        .unwrap();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.14"), d(2026, 1, 31), "ECB")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.12"), d(2026, 2, 28), "ECB")
        .unwrap();

    // Month 1 (no auto-reversal): +400 gain (carrying 11,000 -> 11,400)
    let r1 = engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        .unwrap();
    assert_eq!(r1.net_unrealized_gain_loss, dec("400.00"));
    assert!(r1.reversal_journal.is_none());

    // Month 2 (no auto-reversal): incremental delta only! (carrying 11,400 -> 11,200 => -200 loss)
    let r2 = engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx, false)
        .unwrap();
    assert_eq!(r2.net_unrealized_gain_loss, dec("-200.00"));

    let bs_feb = engine.balance_sheet(&store, &us01, d(2026, 2, 28)).unwrap();
    assert!(bs_feb.is_balanced);
    assert_eq!(bs_feb.asset(accounts::ACCOUNTS_RECEIVABLE), dec("11200.00"));

    // Close Feb and confirm revaluation on closed period is rejected.
    engine
        .close_period(&store, &admin, &us01, FiscalPeriod::new(2026, 2).unwrap())
        .unwrap();
    let err = engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx, false)
        .unwrap_err();
    assert!(matches!(err, ErpError::ClosedPeriod { .. }));
}

#[test]
fn subledger_credit_note_rounding_drift_and_payment_reversal_reopens_item() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-edge");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Multi-line FX rounding drift edge case: 1.04 * 1.004 = 1.04416 (1.04), 1.04 + 1.04 = 2.08,
    // while 2.08 * 1.004 = 2.08832 (2.09). Must STILL balance to exact 0.00 in functional currency!
    let drift_inv = make_invoice(
        "AP-DRIFT-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::EUR,
        dec("1.004"),
        party("Vendor", "DE1", "DE"),
        party("BOMCAD US", "US1", "US"),
        dec("1.04"),
        dec("1.04"),
        Decimal::ZERO,
        None,
        None,
    );
    let posted = engine
        .post_ap_invoice(&store, &admin, &drift_inv, Currency::USD, None)
        .unwrap();
    assert_eq!(posted.functional_grand_total, dec("2.09"));

    // Pay AP-DRIFT-1 in full, then reverse the payment -> invoice must reopen!
    let pay = engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-DRIFT-1".into(),
                company: us01.clone(),
                invoice_id: "AP-DRIFT-1".into(),
                payment_date: d(2026, 1, 15),
                amount: dec("2.08"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.004"),
                cash_account: None,
                reference: "W1".into(),
            },
        )
        .unwrap();
    assert!(engine.open_ap_items(&store, &us01, d(2026, 1, 16)).unwrap().is_empty());

    engine
        .reverse_journal(&store, &admin, &pay.journal.entry.id, d(2026, 1, 17))
        .unwrap();
    let reopened = engine.open_ap_items(&store, &us01, d(2026, 1, 18)).unwrap();
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].open_amount, dec("2.08"));
    assert_eq!(reopened[0].open_functional_amount, dec("2.09"));

    // Post AR invoice + AR Credit Note reducing Revenue & AR.
    let ar = make_invoice(
        "AR-STD-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 20),
        d(2026, 2, 20),
        Currency::USD,
        Decimal::ONE,
        party("BOMCAD US", "US1", "US"),
        party("Customer", "US2", "US"),
        dec("1000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &ar, Currency::USD, None)
        .unwrap();

    let cn = make_invoice(
        "AR-CN-1",
        "US01",
        InvoiceKind::CreditNote,
        d(2026, 1, 22),
        d(2026, 2, 20),
        Currency::USD,
        Decimal::ONE,
        party("BOMCAD US", "US1", "US"),
        party("Customer", "US2", "US"),
        dec("250.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine
        .post_ar_invoice(&store, &admin, &cn, Currency::USD, None)
        .unwrap();

    let is = engine
        .income_statement(&store, &us01, d(2026, 1, 1), d(2026, 1, 31))
        .unwrap();
    assert_eq!(is.product_revenue, dec("750.00"));
    let bs = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    assert!(bs.is_balanced);
    assert_eq!(bs.asset(accounts::ACCOUNTS_RECEIVABLE), dec("750.00"));
}

// ============================================================================
// Property-Based Accounting Identity Verification (proptest)
// ============================================================================

const ALL_STANDARD_ACCOUNTS: [&str; 35] = [
    accounts::CASH,
    accounts::ACCOUNTS_RECEIVABLE,
    accounts::INTERCOMPANY_RECEIVABLE,
    accounts::INVENTORY_RAW,
    accounts::INVENTORY_WIP,
    accounts::INVENTORY_FG,
    accounts::INVENTORY_Q_STOCK,
    accounts::INVENTORY_QUARANTINE,
    accounts::INTERCOMPANY_IN_TRANSIT,
    accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
    accounts::INPUT_VAT_RECEIVABLE,
    accounts::ACCOUNTS_PAYABLE,
    accounts::GR_IR_CLEARING,
    accounts::TAX_PAYABLE,
    accounts::WITHHOLDING_TAX_PAYABLE,
    accounts::INTERCOMPANY_PAYABLE,
    accounts::DEFERRED_REVENUE,
    accounts::COMMON_STOCK,
    accounts::RETAINED_EARNINGS,
    accounts::CTA_FX_TRANSLATION,
    accounts::PRODUCT_REVENUE,
    accounts::INTERCOMPANY_REVENUE,
    accounts::ETO_PROJECT_REVENUE,
    accounts::SPARE_PARTS_REVENUE,
    accounts::COGS,
    accounts::INTERCOMPANY_COGS,
    accounts::INTERCOMPANY_SELLER_COGS,
    accounts::PURCHASE_PRICE_VARIANCE,
    accounts::MFG_USAGE_VARIANCE,
    accounts::SCRAP_CYCLE_VARIANCE,
    accounts::DIRECT_LABOR_APPLIED,
    accounts::MACHINE_OVERHEAD_APPLIED,
    accounts::PAYROLL_EXPENSE,
    accounts::FX_REALIZED_GAIN_LOSS,
    accounts::FX_UNREALIZED_GAIN_LOSS,
];

#[derive(Debug, Clone)]
struct RandPosting {
    day_offset: u8, // 0..=58 days from 2026-01-01
    debit_acct_idx: usize,
    credit_acct_idx: usize,
    amount_cents: i64,
    reverse_after_days: Option<u8>,
}

fn arb_posting() -> impl Strategy<Value = RandPosting> {
    (
        0u8..=45u8,
        0usize..ALL_STANDARD_ACCOUNTS.len(),
        0usize..ALL_STANDARD_ACCOUNTS.len(),
        1i64..=5_000_000i64,
        prop::option::of(0u8..=10u8),
    )
        .prop_map(
            |(day_offset, debit_acct_idx, credit_acct_idx, amount_cents, reverse_after_days)| {
                RandPosting {
                    day_offset,
                    debit_acct_idx,
                    credit_acct_idx,
                    amount_cents,
                    reverse_after_days,
                }
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn proptest_trial_balance_balance_sheet_and_cash_flow_identities(
        postings in prop::collection::vec(arb_posting(), 1..30)
    ) {
        let store = InMemoryEventStore::new();
        let engine = FinanceEngine::new("prop-test");
        let admin = Actor::system_admin("admin");
        let co = CompanyCode::new("US01");
        let start = d(2026, 1, 1);

        for (idx, p) in postings.iter().enumerate() {
            let post_date = start + chrono::Duration::days(i64::from(p.day_offset));
            let amount = Decimal::new(p.amount_cents, 2);
            let je_id = format!("PROP-{idx}");
            let entry = JournalEntry {
                id: je_id.clone(),
                company: co.clone(),
                posting_date: post_date,
                document_date: post_date,
                period: FiscalPeriod::from_date(post_date),
                reference: format!("REF-{idx}"),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(
                        ALL_STANDARD_ACCOUNTS[p.debit_acct_idx],
                        amount,
                        Currency::USD,
                        "prop dr",
                    ),
                    JournalLine::credit(
                        ALL_STANDARD_ACCOUNTS[p.credit_acct_idx],
                        amount,
                        Currency::USD,
                        "prop cr",
                    ),
                ],
                posted_by: "admin".into(),
            };
            engine.post_journal(&store, &admin, entry).unwrap();

            if let Some(delta_days) = p.reverse_after_days {
                let rev_date = post_date + chrono::Duration::days(i64::from(delta_days));
                engine.reverse_journal(&store, &admin, &je_id, rev_date).unwrap();
            }
        }

        for cutoff in [d(2026, 1, 15), d(2026, 1, 31), d(2026, 3, 15)] {
            let tb = engine.trial_balance(&store, &co, cutoff).unwrap();
            prop_assert!(tb.is_balanced);
            prop_assert_eq!(tb.total_debits, tb.total_credits);
            prop_assert_eq!(tb.total_net_debits, tb.total_net_credits);

            let bs = engine.balance_sheet(&store, &co, cutoff).unwrap();
            prop_assert!(bs.is_balanced);
            prop_assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);
        }

        // Verify Cash Flow Statement reconciles to GL Cash 1100 across sub-ranges and full range.
        for (from, to) in [
            (d(2026, 1, 1), d(2026, 1, 31)),
            (d(2026, 2, 1), d(2026, 3, 15)),
            (d(2026, 1, 1), d(2026, 3, 15)),
        ] {
            let cf = engine.cash_flow_statement(&store, &co, from, to).unwrap();
            prop_assert!(cf.reconciles_to_gl);
            prop_assert_eq!(cf.ending_cash, cf.gl_ending_cash);
        }
    }

    #[test]
    fn proptest_multi_entity_consolidation_always_balances_to_exact_zero(
        us_rev_cents in 100i64..=10_000_000i64,
        de_rev_cents in 100i64..=10_000_000i64,
        mx_rev_cents in 100i64..=10_000_000i64,
        ic_eur_cents in 100i64..=1_000_000i64,
        eur_open_bps in 9000i64..=13000i64,
        eur_close_bps in 9000i64..=13000i64,
        mxn_open_bps in 350i64..=700i64,
        mxn_close_bps in 350i64..=700i64,
    ) {
        let store = InMemoryEventStore::new();
        let engine = FinanceEngine::new("prop-cons");
        let admin = Actor::system_admin("admin");
        let us01 = CompanyCode::new("US01");
        let de01 = CompanyCode::new("DE01");
        let mx01 = CompanyCode::new("MX01");

        let mut fx = FxTable::new();
        let eur_open = Decimal::new(eur_open_bps, 4);
        let eur_close = Decimal::new(eur_close_bps, 4);
        let mxn_open = Decimal::new(mxn_open_bps, 4);
        let mxn_close = Decimal::new(mxn_close_bps, 4);
        fx.add_rate(Currency::EUR, Currency::USD, eur_open, d(2026, 1, 1), "T").unwrap();
        fx.add_rate(Currency::EUR, Currency::USD, eur_close, d(2026, 1, 31), "T").unwrap();
        fx.add_rate(Currency::MXN, Currency::USD, mxn_open, d(2026, 1, 1), "T").unwrap();
        fx.add_rate(Currency::MXN, Currency::USD, mxn_close, d(2026, 1, 31), "T").unwrap();

        let p_jan = FiscalPeriod::new(2026, 1).unwrap();
        let post_simple = |id: &str, co: &CompanyCode, date: NaiveDate, dr: &str, cr: &str, amt: Decimal, ccy: Currency, partner: Option<CompanyCode>| {
            engine.post_journal(&store, &admin, JournalEntry {
                id: id.to_string(),
                company: co.clone(),
                posting_date: date,
                document_date: date,
                period: p_jan,
                reference: id.to_string(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(dr, amt, ccy, id).with_partner(partner.clone()),
                    JournalLine::credit(cr, amt, ccy, id).with_partner(partner),
                ],
                posted_by: "admin".into(),
            }).unwrap();
        };

        // Capital + external revenue in all 3 entities + intercompany DE01 -> US01.
        post_simple("C-US", &us01, d(2026, 1, 1), accounts::CASH, accounts::COMMON_STOCK, dec("50000.00"), Currency::USD, None);
        post_simple("C-DE", &de01, d(2026, 1, 1), accounts::CASH, accounts::COMMON_STOCK, dec("40000.00"), Currency::EUR, None);
        post_simple("C-MX", &mx01, d(2026, 1, 1), accounts::CASH, accounts::COMMON_STOCK, dec("800000.00"), Currency::MXN, None);

        post_simple("R-US", &us01, d(2026, 1, 12), accounts::ACCOUNTS_RECEIVABLE, accounts::PRODUCT_REVENUE, Decimal::new(us_rev_cents, 2), Currency::USD, None);
        post_simple("R-DE", &de01, d(2026, 1, 14), accounts::ACCOUNTS_RECEIVABLE, accounts::PRODUCT_REVENUE, Decimal::new(de_rev_cents, 2), Currency::EUR, None);
        post_simple("R-MX", &mx01, d(2026, 1, 16), accounts::ACCOUNTS_RECEIVABLE, accounts::PRODUCT_REVENUE, Decimal::new(mx_rev_cents, 2), Currency::MXN, None);

        let ic_eur = Decimal::new(ic_eur_cents, 2);
        post_simple("IC-DE", &de01, d(2026, 1, 20), accounts::INTERCOMPANY_RECEIVABLE, accounts::INTERCOMPANY_REVENUE, ic_eur, Currency::EUR, Some(us01.clone()));
        let ic_usd = (ic_eur * eur_close).round_dp(2);
        post_simple("IC-US", &us01, d(2026, 1, 20), accounts::INTERCOMPANY_COGS, accounts::INTERCOMPANY_PAYABLE, ic_usd, Currency::USD, Some(de01.clone()));

        let report = engine
            .consolidate_group(
                &store,
                &[us01, de01, mx01],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();

        prop_assert!(report.balance_sheet.is_balanced);
        prop_assert_eq!(report.balance_sheet.balance_difference, Decimal::ZERO);
        prop_assert_eq!(
            report.balance_sheet.total_assets,
            report.balance_sheet.total_liabilities + report.balance_sheet.total_equity
        );
    }
}

// ============================================================================
// Wave 8 Pass 1 Permanent Regression Tests (RT1-P0-02..07, RT1-P1-01/04/05/10)
// ============================================================================

#[test]
fn rt1_p0_02_rejects_mismatched_period_vs_posting_date_closed_bypass() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p0-02");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Seed Jan 2026 with $100 and hard-close 2026-01.
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-JAN-OPEN".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 10),
                document_date: d(2026, 1, 10),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "SEED".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("100.00"), Currency::USD, "Seed"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "Seed"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();
    engine
        .close_period(&store, &admin, &us01, FiscalPeriod::new(2026, 1).unwrap())
        .unwrap();

    // Attempt bypass: posting_date in closed 2026-01, period spoofed as open 2026-02.
    let err = engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-BYPASS".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 15),
                document_date: d(2026, 1, 15),
                period: FiscalPeriod::new(2026, 2).unwrap(),
                reference: "BYPASS".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("9999.00"), Currency::USD, "Bypass"),
                    JournalLine::credit(accounts::PRODUCT_REVENUE, dec("9999.00"), Currency::USD, "Bypass"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // Closed Jan TB must remain untouched at $100.00.
    let tb = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
    assert_eq!(tb.total_debits, dec("100.00"));

    // Period 13 is allowed ONLY in December of matching year when December is open.
    let p13_non_dec = engine.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-P13-BAD".into(),
            company: us01.clone(),
            posting_date: d(2026, 11, 30),
            document_date: d(2026, 11, 30),
            period: FiscalPeriod::new(2026, 13).unwrap(),
            reference: "BAD-P13".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("10.00"), Currency::USD, "Bad P13"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("10.00"), Currency::USD, "Bad P13"),
            ],
            posted_by: "admin".into(),
        },
    );
    assert!(p13_non_dec.is_err());

    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-P13-OK".into(),
                company: us01.clone(),
                posting_date: d(2026, 12, 31),
                document_date: d(2026, 12, 31),
                period: FiscalPeriod::new(2026, 13).unwrap(),
                reference: "YE-ADJ".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("10.00"), Currency::USD, "YE Adj"),
                    JournalLine::credit(accounts::PRODUCT_REVENUE, dec("10.00"), Currency::USD, "YE Adj"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();
}

#[test]
fn rt1_p0_03_rejects_finance_reversal_of_stock_originated_journal() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p0-03");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    let stock_ev_id = bomcad_erp_core::EventId::now();
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-STOCK-01".into(),
                company: us01.clone(),
                posting_date: d(2026, 2, 1),
                document_date: d(2026, 2, 1),
                period: FiscalPeriod::new(2026, 2).unwrap(),
                reference: "GR-101".into(),
                source_event_id: Some(stock_ev_id),
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INVENTORY_RAW, dec("1000.00"), Currency::USD, "GR"),
                    JournalLine::credit(accounts::GR_IR_CLEARING, dec("1000.00"), Currency::USD, "GR/IR"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    let err = engine
        .reverse_journal(&store, &admin, "JE-STOCK-01", d(2026, 2, 2))
        .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));
}

#[test]
fn rt1_p0_04_ic_5055_sto_elimination_and_bidirectional_no_cross_elimination() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p0-04");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.00"), d(2026, 1, 1), "PAR")
        .unwrap();

    let part = PartId::from("DRIVE-UNIT");

    // Seed US01 inventory $6,000 funded by equity so US01 has inventory to ship.
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "US-SEED".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 1),
                document_date: d(2026, 1, 1),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "SEED".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INTERCOMPANY_IN_TRANSIT, dec("6000.00"), Currency::USD, "Seed")
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("6000.00"), Currency::USD, "Capital"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    // 1) Physical STO US01 -> DE01: cost $6,000, transfer $10,000 (using 5055 seller IC COGS).
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "US-STO-SEND".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 10),
                document_date: d(2026, 1, 10),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "STO-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("6000.00"), Currency::USD, "STO seller COGS")
                        .with_partner(Some(de01.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INTERCOMPANY_IN_TRANSIT, dec("6000.00"), Currency::USD, "Clear 1390")
                        .with_partner(Some(de01.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("10000.00"), Currency::USD, "STO AR")
                        .with_partner(Some(de01.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("10000.00"), Currency::USD, "STO Rev")
                        .with_partner(Some(de01.clone()))
                        .with_part(Some(part.clone()), None),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-STO-RECV".into(),
                company: de01.clone(),
                posting_date: d(2026, 1, 10),
                document_date: d(2026, 1, 10),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "STO-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INVENTORY_FG, dec("10000.00"), Currency::EUR, "STO Inv")
                        .with_partner(Some(us01.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("10000.00"), Currency::EUR, "STO AP")
                        .with_partner(Some(us01.clone()))
                        .with_part(Some(part.clone()), None),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    // 2) Opposite-direction UNMATCHED $8,000 invoice from DE01 -> US01 (not booked by US01).
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-UNMATCHED-INV".into(),
                company: de01.clone(),
                posting_date: d(2026, 1, 15),
                document_date: d(2026, 1, 15),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "UNMATCHED-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("8000.00"), Currency::EUR, "IC AR")
                        .with_partner(Some(us01.clone())),
                    JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("8000.00"), Currency::EUR, "IC Rev")
                        .with_partner(Some(us01.clone())),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    let rep = engine
        .consolidate_group(
            &store,
            &[us01.clone(), de01.clone()],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 1, 31),
        )
        .unwrap();

    assert!(rep.balance_sheet.is_balanced);
    assert_eq!(rep.balance_sheet.balance_difference, Decimal::ZERO);
    // US01's $10,000 STO revenue and $6,000 seller COGS are eliminated; DE01's $8,000 unmatched invoice is NOT!
    assert_eq!(rep.income_statement.intercompany_revenue_eliminated, dec("10000.00"));
    assert_eq!(rep.income_statement.intercompany_cogs_eliminated, dec("6000.00"));
    assert_eq!(rep.income_statement.statement.intercompany_revenue, dec("8000.00"));
    assert_eq!(rep.income_statement.statement.intercompany_cogs, Decimal::ZERO);

    // Unrealized profit ($4,000) eliminated via contra-inventory 1395 -> net inventory = $6,000!
    assert_eq!(
        rep.balance_sheet.assets.get(&AccountCode::from(accounts::INVENTORY_FG)).copied(),
        Some(dec("10000.00"))
    );
    assert_eq!(
        rep.balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied(),
        Some(dec("-4000.00"))
    );

    // Unmatched residuals contain ONLY DE01 -> US01 (+$8,000 ArAp and +$8,000 RevenueCogs), ZERO phantom pairs!
    assert_eq!(rep.unmatched_intercompany.len(), 2);
    for u in &rep.unmatched_intercompany {
        assert_eq!(u.creditor_or_seller, de01);
        assert_eq!(u.debtor_or_buyer, Some(us01.clone()));
        assert_eq!(u.residual, dec("8000.00"));
    }

    // Now DE01 resells the STO inventory externally for 15,000 EUR (booking 10,000 EUR COGS)!
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-EXT-SALE".into(),
                company: de01.clone(),
                posting_date: d(2026, 1, 20),
                document_date: d(2026, 1, 20),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "SO-EXT-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("15000.00"), Currency::EUR, "Ext cash"),
                    JournalLine::credit(accounts::PRODUCT_REVENUE, dec("15000.00"), Currency::EUR, "Ext rev"),
                    JournalLine::debit(accounts::COGS, dec("10000.00"), Currency::EUR, "Ext COGS")
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INVENTORY_FG, dec("10000.00"), Currency::EUR, "Ship FG")
                        .with_part(Some(part), None),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    let rep2 = engine
        .consolidate_group(
            &store,
            &[us01, de01],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 1, 31),
        )
        .unwrap();
    assert!(rep2.balance_sheet.is_balanced);
    assert_eq!(rep2.balance_sheet.balance_difference, Decimal::ZERO);
    // Consolidated COGS is reduced from $10,000 to true group historical cost $6,000, and 1395 is 0!
    assert_eq!(rep2.income_statement.statement.cogs, dec("6000.00"));
    assert!(!rep2
        .balance_sheet
        .assets
        .contains_key(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM)));
}

#[test]
fn rt1_p0_05_backdated_ap_and_ar_settlement_cannot_double_settle() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p0-05");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // AP invoice $1,000 on 2026-01-01 -> paid in full on 2026-01-20 -> backdated 2026-01-10 MUST fail.
    let ap = make_invoice(
        "AP-BD-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 1),
        d(2026, 1, 31),
        Currency::USD,
        Decimal::ONE,
        party("Vendor", "V1", "US"),
        party("US Co", "U1", "US"),
        dec("1000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();

    // Payment before invoice date must fail.
    assert!(engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-EARLY".into(),
                company: us01.clone(),
                invoice_id: "AP-BD-1".into(),
                payment_date: d(2025, 12, 31),
                amount: dec("100.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "EARLY".into(),
            },
        )
        .is_err());

    engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-FULL".into(),
                company: us01.clone(),
                invoice_id: "AP-BD-1".into(),
                payment_date: d(2026, 1, 20),
                amount: dec("1000.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "FULL".into(),
            },
        )
        .unwrap();

    assert!(engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-BACKDATED".into(),
                company: us01.clone(),
                invoice_id: "AP-BD-1".into(),
                payment_date: d(2026, 1, 10),
                amount: dec("1000.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "BACKDATED".into(),
            },
        )
        .is_err());

    // Identical check for AR receipt.
    let ar = make_invoice(
        "AR-BD-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 1),
        d(2026, 1, 31),
        Currency::USD,
        Decimal::ONE,
        party("US Co", "U1", "US"),
        party("Customer", "C1", "US"),
        dec("1000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &ar, Currency::USD, None).unwrap();
    engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-FULL".into(),
                company: us01.clone(),
                invoice_id: "AR-BD-1".into(),
                receipt_date: d(2026, 1, 20),
                amount: dec("1000.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "FULL".into(),
            },
        )
        .unwrap();
    assert!(engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-BACKDATED".into(),
                company: us01.clone(),
                invoice_id: "AR-BD-1".into(),
                receipt_date: d(2026, 1, 10),
                amount: dec("1000.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "BACKDATED".into(),
            },
        )
        .is_err());

    let bs = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    assert_eq!(bs.liability(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
    assert_eq!(bs.asset(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
}

#[test]
fn rt1_p0_06_rejects_mismatched_functional_currency_per_company() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p0-06");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-USD-1".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 5),
                document_date: d(2026, 1, 5),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "SEED".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("5000.00"), Currency::USD, "Seed"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("5000.00"), Currency::USD, "Seed"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    // Payroll in EUR for USD company must be rejected.
    let pay_err = engine
        .import_payroll_batch(
            &store,
            &admin,
            &PayrollBatch {
                batch_id: "PAY-EUR-BAD".into(),
                company: us01.clone(),
                pay_period_start: d(2026, 1, 1),
                pay_period_end: d(2026, 1, 15),
                posting_date: d(2026, 1, 15),
                currency: Currency::EUR,
                net_clearing_account: None,
                lines: vec![PayrollCostCenterLine {
                    cost_center: CostCenter::from("CC-1"),
                    wbs: None,
                    gross_wages: dec("1000.00"),
                    employer_taxes: dec("100.00"),
                    employee_withholdings: dec("200.00"),
                    net_pay: dec("800.00"),
                }],
            },
        )
        .unwrap_err();
    assert!(matches!(pay_err, ErpError::CurrencyMismatch { expected: Currency::USD, actual: Currency::EUR }));

    // Standard cost revaluation in EUR for USD company must also be rejected.
    let reval_err = engine
        .post_standard_cost_revaluation(
            &store,
            &admin,
            &StandardCostRevaluationRequest {
                revaluation_id: "REV-EUR-BAD".into(),
                company: us01.clone(),
                part_id: PartId::from("P-1"),
                posting_date: d(2026, 1, 20),
                currency: Currency::EUR,
                on_hand_qty: dec("10"),
                old_standard_cost: dec("10.00"),
                new_standard_cost: dec("12.00"),
                inventory_account: AccountCode::from(accounts::INVENTORY_RAW),
                variance_account: None,
                cost_center: None,
                wbs: None,
            },
        )
        .unwrap_err();
    assert!(matches!(reval_err, ErpError::CurrencyMismatch { .. }));

    // Statements and period close must remain healthy and un-bricked!
    let tb = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
    assert!(tb.is_balanced);
    engine
        .close_period(&store, &admin, &us01, FiscalPeriod::new(2026, 1).unwrap())
        .unwrap();
}

#[test]
fn rt1_p0_07_period_end_date_and_period_average_fx_boundary_no_panic() {
    let bad = bomcad_finance::period_end_date(FiscalPeriod {
        year: 300_000,
        period: 12,
    });
    assert!(bad.is_err());

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 1), "ECB")
        .unwrap();
    let avg = bomcad_finance::period_average_fx_rate(
        &fx,
        Currency::EUR,
        Currency::USD,
        NaiveDate::MAX,
        NaiveDate::MAX,
    )
    .unwrap();
    assert_eq!(avg, dec("1.10"));
}

#[test]
fn rt1_p1_01_settlement_after_non_auto_reversed_fx_reval_clears_control_and_no_double_count() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p1-01");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    let ar = make_invoice(
        "AR-FX-NR",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 15),
        d(2026, 2, 15),
        Currency::EUR,
        dec("1.10"),
        party("US Co", "U1", "US"),
        party("EU Cust", "DE1", "DE"),
        dec("10000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &ar, Currency::USD, None).unwrap();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.14"), d(2026, 1, 31), "ECB")
        .unwrap();
    engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        .unwrap();

    // Settle full 10,000 EUR @ 1.15 ($11,500 cash).
    engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-FX-NR".into(),
                company: us01.clone(),
                invoice_id: "AR-FX-NR".into(),
                receipt_date: d(2026, 2, 10),
                amount: dec("10000.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.15"),
                cash_account: None,
                reference: "WIRE".into(),
            },
        )
        .unwrap();

    assert!(engine.open_ar_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
    let bs = engine.balance_sheet(&store, &us01, d(2026, 2, 28)).unwrap();
    assert!(bs.is_balanced);
    assert_eq!(bs.asset(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);

    let is = engine
        .income_statement(&store, &us01, d(2026, 1, 1), d(2026, 2, 28))
        .unwrap();
    assert_eq!(is.fx_unrealized_gain_loss, Decimal::ZERO);
    assert_eq!(is.fx_realized_gain_loss, dec("500.00"));
    assert_eq!(is.total_fx_gain_loss, dec("500.00"));
}

#[test]
fn rt1_p1_04_credit_note_reconciles_aging_and_supports_application() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p1-04");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    let inv = make_invoice(
        "AR-CN-BASE",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::USD,
        Decimal::ONE,
        party("US Co", "U1", "US"),
        party("Cust", "C1", "US"),
        dec("1000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    let cn = make_invoice(
        "AR-CN-MEMO",
        "US01",
        InvoiceKind::CreditNote,
        d(2026, 1, 12),
        d(2026, 2, 10),
        Currency::USD,
        Decimal::ONE,
        party("US Co", "U1", "US"),
        party("Cust", "C1", "US"),
        dec("250.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
    engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();

    let bs = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    let aging = engine.ar_aging_report(&store, &us01, d(2026, 1, 31)).unwrap();
    assert_eq!(bs.asset(accounts::ACCOUNTS_RECEIVABLE), dec("750.00"));
    assert_eq!(aging.total, dec("750.00"));

    // Apply credit note to target invoice; collecting full $1,000 must now be rejected.
    engine
        .apply_credit_note(
            &store,
            &admin,
            bomcad_finance::SubledgerKind::Ar,
            &us01,
            "AR-CN-MEMO",
            "AR-CN-BASE",
            dec("250.00"),
            d(2026, 1, 15),
        )
        .unwrap();
    assert!(engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-OVER".into(),
                company: us01.clone(),
                invoice_id: "AR-CN-BASE".into(),
                receipt_date: d(2026, 1, 20),
                amount: dec("1000.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "OVER".into(),
            },
        )
        .is_err());

    engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-NET".into(),
                company: us01.clone(),
                invoice_id: "AR-CN-BASE".into(),
                receipt_date: d(2026, 1, 20),
                amount: dec("750.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "NET".into(),
            },
        )
        .unwrap();
    assert!(engine.open_ar_items(&store, &us01, d(2026, 1, 31)).unwrap().is_empty());
    let bs_end = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    assert_eq!(bs_end.asset(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
}

#[test]
fn rt1_p1_05_reverse_journal_company_scoping_prevents_hijack() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p1-05");
    let admin = Actor::system_admin("admin");
    let de_acct = accountant("de-acct", vec!["DE01"]);
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");

    for (co, ccy) in [(&us01, Currency::USD), (&de01, Currency::EUR)] {
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-SHARED-01".into(),
                    company: co.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "SHARED".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::CASH, dec("100.00"), ccy, "Shared"),
                        JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), ccy, "Shared"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    }

    // Admin calling unscoped reverse_journal must fail on ambiguity (never silently hijack US01).
    assert!(engine
        .reverse_journal(&store, &admin, "JE-SHARED-01", d(2026, 1, 12))
        .is_err());

    // DE01 accountant reversing JE-SHARED-01 reverses DE01 cleanly and leaves US01 untouched!
    let rev = engine
        .reverse_journal(&store, &de_acct, "JE-SHARED-01", d(2026, 1, 12))
        .unwrap();
    assert_eq!(rev.entry.company, de01);

    let us_bs = engine.balance_sheet(&store, &us01, d(2026, 1, 31)).unwrap();
    let de_bs = engine.balance_sheet(&store, &de01, d(2026, 1, 31)).unwrap();
    assert_eq!(us_bs.asset(accounts::CASH), dec("100.00"));
    assert_eq!(de_bs.asset(accounts::CASH), Decimal::ZERO);

    // Explicit company-scoped reversal works for admin on US01.
    let us_rev = engine
        .reverse_journal_for_company(&store, &admin, &us01, "JE-SHARED-01", d(2026, 1, 13))
        .unwrap();
    assert_eq!(us_rev.entry.company, us01);
}

#[test]
fn rt1_p1_10_consolidate_group_rejects_duplicate_company_codes() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p1-10");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let fx = FxTable::new();

    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-DUP-CO".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 5),
                document_date: d(2026, 1, 5),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "SEED".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("1000.00"), Currency::USD, "Seed"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("1000.00"), Currency::USD, "Seed"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    let err = engine
        .consolidate_group(
            &store,
            &[us01.clone(), us01],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 1, 31),
        )
        .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));
}

// ============================================================================
// Wave 8 Pass 2 Permanent Regression Tests
// ============================================================================

#[test]
fn rt1_p2_p0_02_blocks_settled_or_revalued_invoice_reversal_and_reverses_entry_id_spoofing() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p2-p0-02");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // A1: Settled AR invoice cannot be reversed while settlement is unreversed.
    let ar = make_invoice(
        "INV-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 5),
        d(2026, 2, 4),
        Currency::USD,
        Decimal::ONE,
        party("US Co", "U1", "US"),
        party("Cust", "C1", "US"),
        dec("1000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &ar, Currency::USD, None).unwrap();
    let rec = engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-1".into(),
                company: us01.clone(),
                invoice_id: "INV-1".into(),
                receipt_date: d(2026, 1, 10),
                amount: dec("1000.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: "ACH".into(),
            },
        )
        .unwrap();
    assert!(engine
        .reverse_journal(&store, &admin, "AR-INV-INV-1", d(2026, 1, 20))
        .is_err());

    // Once the receipt itself is reversed, reversing the invoice succeeds cleanly and GL 1200 == 0.
    engine
        .reverse_journal(&store, &admin, &rec.journal.entry.id, d(2026, 1, 15))
        .unwrap();
    engine
        .reverse_journal(&store, &admin, "AR-INV-INV-1", d(2026, 1, 20))
        .unwrap();
    let tb = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
    assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
    assert_eq!(engine.ar_aging_report(&store, &us01, d(2026, 1, 31)).unwrap().total, Decimal::ZERO);

    // A2: Revalued AP invoice cannot be reversed while non-auto-reversed FX revaluation is active.
    let ap = make_invoice(
        "AP-REV-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::EUR,
        dec("1.10"),
        party("DE Vend", "DE1", "DE"),
        party("US Co", "U1", "US"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();
    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
        .unwrap();
    let fx_res = engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        .unwrap();
    assert!(engine
        .reverse_journal(&store, &admin, "AP-INV-AP-REV-1", d(2026, 2, 5))
        .is_err());
    // Reversing the FX revaluation first unblocks reversing the AP invoice.
    engine
        .reverse_journal(
            &store,
            &admin,
            &fx_res.revaluation_journal.unwrap().entry.id,
            d(2026, 2, 2),
        )
        .unwrap();
    engine
        .reverse_journal(&store, &admin, "AP-INV-AP-REV-1", d(2026, 2, 5))
        .unwrap();

    // B: Manual journal spoofing reverses_entry_id must be rejected.
    let big = make_invoice(
        "INV-BIG",
        "US01",
        InvoiceKind::Standard,
        d(2026, 2, 1),
        d(2026, 3, 1),
        Currency::USD,
        Decimal::ONE,
        party("US Co", "U1", "US"),
        party("Big Cust", "C2", "US"),
        dec("50000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &big, Currency::USD, None).unwrap();
    let spoof = JournalEntry {
        id: "JE-SPOOF".into(),
        company: us01.clone(),
        posting_date: d(2026, 2, 2),
        document_date: d(2026, 2, 2),
        period: FiscalPeriod::new(2026, 2).unwrap(),
        reference: "SPOOF".into(),
        source_event_id: None,
        reverses_entry_id: Some("AR-INV-INV-BIG".into()),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("0.01"), Currency::USD, "spoof"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("0.01"), Currency::USD, "spoof"),
        ],
        posted_by: "admin".into(),
    };
    assert!(engine.post_journal(&store, &admin, spoof).is_err());
    assert_eq!(
        engine.ar_aging_report(&store, &us01, d(2026, 2, 28)).unwrap().total,
        dec("50000.00")
    );
}

#[test]
fn rt1_p2_p0_03_multicurrency_credit_note_application_reconciles_gl_and_revalued_ap_payable() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p2-p0-03");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Case A1: AR Invoice 100 EUR @ 1.10 ($110) + AR Credit Note 100 EUR @ 1.20 ($120).
    let inv1 = make_invoice(
        "INV-EUR-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 5),
        d(2026, 2, 5),
        Currency::EUR,
        dec("1.10"),
        party("US Co", "U1", "US"),
        party("EU Cust", "DE1", "DE"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    let cn1 = make_invoice(
        "CN-EUR-1",
        "US01",
        InvoiceKind::CreditNote,
        d(2026, 1, 10),
        d(2026, 1, 10),
        Currency::EUR,
        dec("1.20"),
        party("US Co", "U1", "US"),
        party("EU Cust", "DE1", "DE"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &inv1, Currency::USD, None).unwrap();
    engine.post_ar_invoice(&store, &admin, &cn1, Currency::USD, None).unwrap();
    engine
        .apply_credit_note(
            &store,
            &admin,
            SubledgerKind::Ar,
            &us01,
            "CN-EUR-1",
            "INV-EUR-1",
            dec("100.00"),
            d(2026, 1, 12),
        )
        .unwrap();

    let aging = engine.ar_aging_report(&store, &us01, d(2026, 1, 31)).unwrap();
    assert_eq!(aging.total, Decimal::ZERO);
    assert!(aging.items.is_empty());
    let tb = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
    assert!(tb.is_balanced);
    assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
    // Realized FX gain of $10.00 (credit 6100 => debit-minus-credit = -10.00) offsets -$10 rev diff.
    assert_eq!(
        tb.account_debit_minus_credit(accounts::FX_REALIZED_GAIN_LOSS),
        dec("-10.00")
    );

    // Case A2: Reverse direction (INV @ 1.20, CN @ 1.10) -> $10 FX loss, GL 1200 stays exact 0.00.
    let inv2 = make_invoice(
        "INV-EUR-2",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 15),
        d(2026, 2, 15),
        Currency::EUR,
        dec("1.20"),
        party("US Co", "U1", "US"),
        party("EU Cust", "DE1", "DE"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    let cn2 = make_invoice(
        "CN-EUR-2",
        "US01",
        InvoiceKind::CreditNote,
        d(2026, 1, 16),
        d(2026, 1, 16),
        Currency::EUR,
        dec("1.10"),
        party("US Co", "U1", "US"),
        party("EU Cust", "DE1", "DE"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &inv2, Currency::USD, None).unwrap();
    engine.post_ar_invoice(&store, &admin, &cn2, Currency::USD, None).unwrap();
    engine
        .apply_credit_note(
            &store,
            &admin,
            SubledgerKind::Ar,
            &us01,
            "CN-EUR-2",
            "INV-EUR-2",
            dec("100.00"),
            d(2026, 1, 17),
        )
        .unwrap();
    let tb2 = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
    assert_eq!(tb2.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
    assert_eq!(tb2.account_debit_minus_credit(accounts::FX_REALIZED_GAIN_LOSS), Decimal::ZERO);

    // Case B: AP invoice 100 EUR @ 1.10 ($110), revalued Jan 31 @ 0.50 (auto_reverse=false, delta=-$60),
    // partial 50 EUR CN applied Feb 2, then remaining 50 EUR paid Feb 5 -> must succeed with GL 2100==0 & 6110==0!
    let ap = make_invoice(
        "AP-EUR-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::EUR,
        dec("1.10"),
        party("DE Vend", "DE1", "DE"),
        party("US Co", "U1", "US"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();
    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("0.50"), d(2026, 1, 31), "ECB")
        .unwrap();
    engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        .unwrap();

    let ap_cn = make_invoice(
        "AP-CN-50",
        "US01",
        InvoiceKind::CreditNote,
        d(2026, 2, 1),
        d(2026, 2, 1),
        Currency::EUR,
        dec("1.10"),
        party("DE Vend", "DE1", "DE"),
        party("US Co", "U1", "US"),
        dec("50.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ap_invoice(&store, &admin, &ap_cn, Currency::USD, None).unwrap();
    engine
        .apply_credit_note(
            &store,
            &admin,
            SubledgerKind::Ap,
            &us01,
            "AP-CN-50",
            "AP-EUR-1",
            dec("50.00"),
            d(2026, 2, 2),
        )
        .unwrap();

    let pay = engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-UNLOCKED".into(),
                company: us01.clone(),
                invoice_id: "AP-EUR-1".into(),
                payment_date: d(2026, 2, 5),
                amount: dec("50.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("0.50"),
                cash_account: None,
                reference: "WIRE".into(),
            },
        )
        .unwrap();
    assert_eq!(pay.remaining_open_amount, Decimal::ZERO);
    let tb_end = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
    assert!(tb_end.is_balanced);
    assert_eq!(tb_end.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
    assert_eq!(tb_end.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    assert_eq!(engine.ap_aging_report(&store, &us01, d(2026, 2, 28)).unwrap().total, Decimal::ZERO);
}

#[test]
fn rt1_p2_p1_04_period_13_lifecycle_and_december_lock() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p2-p1-04");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let p12 = FiscalPeriod::new(2026, 12).unwrap();
    let p13 = FiscalPeriod::new(2026, 13).unwrap();

    // A: Close 2026-12 -> Period 13 adjustment on 2026-12-31 MUST succeed!
    engine.close_period(&store, &admin, &us01, p12).unwrap();
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-P13-ADJ".into(),
                company: us01.clone(),
                posting_date: d(2026, 12, 31),
                document_date: d(2026, 12, 31),
                period: p13,
                reference: "AUDIT-ADJ".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("250.00"), Currency::USD, "P13 adj"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("250.00"), Currency::USD, "P13 adj"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    // B: Close 2026-13 on a second company -> Period 12 December posting MUST be rejected!
    let de01 = CompanyCode::new("DE01");
    engine.close_period(&store, &admin, &de01, p13).unwrap();
    let err = engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-P12-RETRO".into(),
                company: de01.clone(),
                posting_date: d(2026, 12, 31),
                document_date: d(2026, 12, 31),
                period: p12,
                reference: "RETRO".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("5000.00"), Currency::EUR, "retro"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("5000.00"), Currency::EUR, "retro"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(err, ErpError::ClosedPeriod { .. }));
    assert_eq!(
        engine.trial_balance(&store, &de01, d(2026, 12, 31)).unwrap().total_debits,
        Decimal::ZERO
    );
}

#[test]
fn rt1_p2_p1_05_backdated_settlement_cannot_pull_future_fx_revaluation() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p2-p1-05");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    let ap = make_invoice(
        "AP-BACK",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::EUR,
        dec("1.10"),
        party("DE Vend", "DE1", "DE"),
        party("US Co", "U1", "US"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
        .unwrap();
    engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        .unwrap();

    // Backdating payment to Jan 20 (before Jan 31 unreversed FX reval) MUST be rejected.
    let err = engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-BACK".into(),
                company: us01.clone(),
                invoice_id: "AP-BACK".into(),
                payment_date: d(2026, 1, 20),
                amount: dec("100.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.10"),
                cash_account: None,
                reference: "BACK".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // Same for AR receipts.
    let ar = make_invoice(
        "AR-BACK",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::EUR,
        dec("1.10"),
        party("US Co", "U1", "US"),
        party("DE Cust", "DE2", "DE"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &ar, Currency::USD, None).unwrap();
    let mut fx2 = FxTable::new();
    fx2.add_rate(Currency::EUR, Currency::USD, dec("1.25"), d(2026, 2, 28), "ECB")
        .unwrap();
    engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx2, false)
        .unwrap();
    let ar_err = engine
        .post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-BACK".into(),
                company: us01.clone(),
                invoice_id: "AR-BACK".into(),
                receipt_date: d(2026, 2, 15),
                amount: dec("100.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.10"),
                cash_account: None,
                reference: "BACK".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(ar_err, ErpError::Validation(_)));
}

#[test]
fn rt1_p2_p1_06_journal_reversal_rejects_backdating_before_original() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p2-p1-06-gl");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JE-ORIG-JAN20".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 20),
                document_date: d(2026, 1, 20),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "ORIG".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("500.00"), Currency::USD, "in"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("500.00"), Currency::USD, "in"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    let err = engine
        .reverse_journal(&store, &admin, "JE-ORIG-JAN20", d(2026, 1, 5))
        .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));
}

#[test]
fn rt1_p2_p1_02_multientity_sto_double_count_chain_cross_period_and_separate_601() {
    let engine = FinanceEngine::new("rt1-p2-p1-02");
    let admin = Actor::system_admin("admin");
    let fx = FxTable::new();
    let part = PartId::new("PART-X");

    let post_je = |store: &InMemoryEventStore,
                   id: &str,
                   co: &CompanyCode,
                   dt: NaiveDate,
                   lines: Vec<JournalLine>| {
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    // 1) 3-entity double-count: US01 & US02 each STO-sell 1 PART-X ($100->$120) to US03;
    //    US03 sells 1 externally ($200, COGS $120) and holds 1 ($120).
    {
        let store = InMemoryEventStore::new();
        let (us01, us02, us03) = (
            CompanyCode::new("US01"),
            CompanyCode::new("US02"),
            CompanyCode::new("US03"),
        );
        for (i, seller) in [&us01, &us02].iter().enumerate() {
            post_je(
                &store,
                &format!("SEED-{i}"),
                seller,
                d(2026, 1, 2),
                vec![
                    JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "seed")
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "seed"),
                ],
            );
            post_je(
                &store,
                &format!("STO-S-{i}"),
                seller,
                d(2026, 1, 5),
                vec![
                    JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("120.00"), Currency::USD, "ar")
                        .with_partner(Some(us03.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("120.00"), Currency::USD, "rev")
                        .with_partner(Some(us03.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                        .with_partner(Some(us03.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "inv")
                        .with_part(Some(part.clone()), None),
                ],
            );
            post_je(
                &store,
                &format!("STO-B-{i}"),
                &us03,
                d(2026, 1, 5),
                vec![
                    JournalLine::debit(accounts::INVENTORY_FG, dec("120.00"), Currency::USD, "recv")
                        .with_partner(Some((*seller).clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("120.00"), Currency::USD, "ap")
                        .with_partner(Some((*seller).clone())),
                ],
            );
        }
        post_je(
            &store,
            "US03-EXT",
            &us03,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::CASH, dec("200.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("200.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, dec("120.00"), Currency::USD, "cogs")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("120.00"), Currency::USD, "ship")
                    .with_part(Some(part.clone()), None),
            ],
        );

        let rep = engine
            .consolidate_group(
                &store,
                &[us01, us02, us03],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert_eq!(rep.income_statement.statement.cogs, dec("100.00"));
        assert_eq!(rep.income_statement.statement.net_income, dec("100.00"));
        assert_eq!(
            rep.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            Some(dec("-20.00"))
        );
        let net_inv = rep
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INVENTORY_FG))
            .copied()
            .unwrap_or(Decimal::ZERO)
            + rep
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO);
        assert_eq!(net_inv, dec("100.00"));
    }

    // 2) 3-entity chain: US01($100) -> US02($120) -> US03($150) -> External($200), 0 units remain.
    {
        let store = InMemoryEventStore::new();
        let (us01, us02, us03) = (
            CompanyCode::new("US01"),
            CompanyCode::new("US02"),
            CompanyCode::new("US03"),
        );
        post_je(
            &store,
            "C-SEED",
            &us01,
            d(2026, 1, 2),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "seed"),
            ],
        );
        post_je(
            &store,
            "C-12-S",
            &us01,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("120.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone())),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("120.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "C-12-B",
            &us02,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("120.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("120.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone())),
            ],
        );
        post_je(
            &store,
            "C-23-S",
            &us02,
            d(2026, 1, 8),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::USD, "ar")
                    .with_partner(Some(us03.clone())),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::USD, "rev")
                    .with_partner(Some(us03.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("120.00"), Currency::USD, "5055")
                    .with_partner(Some(us03.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("120.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "C-23-B",
            &us03,
            d(2026, 1, 8),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "recv")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("150.00"), Currency::USD, "ap")
                    .with_partner(Some(us02.clone())),
            ],
        );
        post_je(
            &store,
            "C-EXT",
            &us03,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::CASH, dec("200.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("200.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, dec("150.00"), Currency::USD, "cogs")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "ship")
                    .with_part(Some(part.clone()), None),
            ],
        );

        let rep = engine
            .consolidate_group(
                &store,
                &[us01, us02, us03],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert_eq!(rep.income_statement.statement.cogs, dec("100.00"));
        assert_eq!(rep.income_statement.statement.net_income, dec("100.00"));
        assert_eq!(
            rep.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INVENTORY_FG))
                .copied()
                .unwrap_or(Decimal::ZERO),
            Decimal::ZERO
        );
        assert_eq!(
            rep.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO),
            Decimal::ZERO
        );
    }

    // 3) Cross-period: Jan STO ($100->$150) unsold in Jan and Feb, then sold externally in Mar.
    {
        let store = InMemoryEventStore::new();
        let (us01, us02) = (CompanyCode::new("US01"), CompanyCode::new("US02"));
        post_je(
            &store,
            "XP-SEED",
            &us01,
            d(2026, 1, 2),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "seed"),
            ],
        );
        post_je(
            &store,
            "XP-S",
            &us01,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone())),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "XP-B",
            &us02,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("150.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone())),
            ],
        );

        let feb = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 2, 1),
                d(2026, 2, 28),
            )
            .unwrap();
        assert!(feb.balance_sheet.is_balanced);
        assert_eq!(
            feb.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO),
            dec("-50.00")
        );
        assert_eq!(
            feb.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INVENTORY_FG))
                .copied()
                .unwrap_or(Decimal::ZERO)
                + feb
                    .balance_sheet
                    .assets
                    .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                    .copied()
                    .unwrap_or(Decimal::ZERO),
            dec("100.00")
        );
        assert_eq!(feb.balance_sheet.prior_unclosed_net_income, Decimal::ZERO);

        // Now sell externally in March for $200 (COGS $150) -> Mar Cons COGS = $100, NI = $100, 1395 = 0.
        post_je(
            &store,
            "XP-MAR-EXT",
            &us02,
            d(2026, 3, 5),
            vec![
                JournalLine::debit(accounts::CASH, dec("200.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("200.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, dec("150.00"), Currency::USD, "cogs")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "ship")
                    .with_part(Some(part.clone()), None),
            ],
        );
        let mar = engine
            .consolidate_group(
                &store,
                &[us01, us02],
                Currency::USD,
                &fx,
                d(2026, 3, 1),
                d(2026, 3, 31),
            )
            .unwrap();
        assert!(mar.balance_sheet.is_balanced);
        assert_eq!(mar.income_statement.statement.cogs, dec("100.00"));
        assert_eq!(mar.income_statement.statement.net_income, dec("100.00"));
        assert_eq!(
            mar.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO),
            Decimal::ZERO
        );
    }

    // 4) Separate SalesDelivery 601 (5055=$100) + separate IC AR/AP (4050/5050=$120):
    //    must pair cleanly with zero unmatched residuals and Cons COGS = $100.
    {
        let store = InMemoryEventStore::new();
        let (us01, us02) = (CompanyCode::new("US01"), CompanyCode::new("US02"));
        post_je(
            &store,
            "S601-SEED",
            &us01,
            d(2026, 1, 2),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "seed"),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "seed"),
            ],
        );
        post_je(
            &store,
            "S601-DELIV",
            &us01,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "601")
                    .with_partner(Some(us02.clone())),
                JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "ship"),
            ],
        );
        post_je(
            &store,
            "S601-AR",
            &us01,
            d(2026, 1, 6),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("120.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone())),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("120.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone())),
            ],
        );
        post_je(
            &store,
            "S601-AP",
            &us02,
            d(2026, 1, 6),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_COGS, dec("120.00"), Currency::USD, "5050")
                    .with_partner(Some(us01.clone())),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("120.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone())),
            ],
        );

        let rep = engine
            .consolidate_group(
                &store,
                &[us01, us02],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert!(rep.unmatched_intercompany.is_empty(), "got {:?}", rep.unmatched_intercompany);
        assert_eq!(rep.income_statement.statement.intercompany_revenue, Decimal::ZERO);
        assert_eq!(rep.income_statement.statement.intercompany_cogs, Decimal::ZERO);
        assert_eq!(rep.income_statement.statement.cogs, dec("100.00"));
    }
}

#[test]
fn rt1_p2_p1_03_same_day_fx_ic_pairs_eliminate_cleanly_and_matched_credit_notes_eliminate() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p2-p1-03");
    let admin = Actor::system_admin("admin");
    let (us01, de01, mx01) = (
        CompanyCode::new("US01"),
        CompanyCode::new("DE01"),
        CompanyCode::new("MX01"),
    );

    // Fluctuating FX rates across the year: Jan EUR=1.08, MXN=0.050; Jul EUR=1.18, MXN=0.060; Dec EUR=1.12, MXN=0.055.
    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.08"), d(2026, 1, 1), "ECB").unwrap();
    fx.add_rate(Currency::MXN, Currency::USD, dec("0.050"), d(2026, 1, 1), "BANX").unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.18"), d(2026, 7, 1), "ECB").unwrap();
    fx.add_rate(Currency::MXN, Currency::USD, dec("0.060"), d(2026, 7, 1), "BANX").unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.12"), d(2026, 12, 1), "ECB").unwrap();
    fx.add_rate(Currency::MXN, Currency::USD, dec("0.055"), d(2026, 12, 1), "BANX").unwrap();

    // DE01 bills US01 10,000 EUR on Feb 15 at exact spot 1.08 ($10,800).
    let de_ar = make_invoice(
        "IC-FX-DE-US",
        "DE01",
        InvoiceKind::Intercompany,
        d(2026, 2, 15),
        d(2026, 3, 15),
        Currency::EUR,
        Decimal::ONE,
        party("DE", "DE1", "DE"),
        party("US", "US1", "US"),
        dec("10000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(us01.clone()),
    );
    let us_ap = make_invoice(
        "IC-FX-US-DE",
        "US01",
        InvoiceKind::Intercompany,
        d(2026, 2, 15),
        d(2026, 3, 15),
        Currency::EUR,
        dec("1.08"),
        party("DE", "DE1", "DE"),
        party("US", "US1", "US"),
        dec("10000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(de01.clone()),
    );
    engine.post_ar_invoice(&store, &admin, &de_ar, Currency::EUR, None).unwrap();
    engine.post_ap_invoice(&store, &admin, &us_ap, Currency::USD, None).unwrap();
    // Revalue US01 open EUR AP at Dec 31 closing rate so 1250 and 2300 also match at closing rate.
    engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 12, 31), &fx, false)
        .unwrap();

    // Matched IC credit notes between US01 and MX01 booked on Jul 15 at exact spot ($100 / 1666.67 MXN? Use exact divisible $120 = 2000 MXN @ 0.060).
    let us_cn = make_invoice(
        "IC-CN-US-MX",
        "US01",
        InvoiceKind::CreditNote,
        d(2026, 7, 15),
        d(2026, 7, 15),
        Currency::USD,
        Decimal::ONE,
        party("US", "US1", "US"),
        party("MX", "MX1", "MX"),
        dec("120.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(mx01.clone()),
    );
    let mx_cn = make_invoice(
        "IC-CN-MX-US",
        "MX01",
        InvoiceKind::CreditNote,
        d(2026, 7, 15),
        d(2026, 7, 15),
        Currency::MXN,
        Decimal::ONE,
        party("US", "US1", "US"),
        party("MX", "MX1", "MX"),
        dec("2000.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(us01.clone()),
    );
    engine.post_ar_invoice(&store, &admin, &us_cn, Currency::USD, None).unwrap();
    engine.post_ap_invoice(&store, &admin, &mx_cn, Currency::MXN, None).unwrap();

    let rep = engine
        .consolidate_group(
            &store,
            &[us01.clone(), de01.clone(), mx01.clone()],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 12, 31),
        )
        .unwrap();
    assert!(rep.balance_sheet.is_balanced);
    assert_eq!(rep.balance_sheet.balance_difference, Decimal::ZERO);
    // Zero phantom Intercompany COGS and zero unmatched RevenueCogs!
    assert_eq!(rep.income_statement.statement.intercompany_revenue, Decimal::ZERO);
    assert_eq!(rep.income_statement.statement.intercompany_cogs, Decimal::ZERO);
    assert!(
        rep.unmatched_intercompany
            .iter()
            .all(|u| u.category != IntercompanyCategory::RevenueCogs),
        "unexpected unmatched RevenueCogs: {:?}",
        rep.unmatched_intercompany
    );

    // Same-currency matched IC credit notes (US01 <-> US02) eliminate both ArAp and RevenueCogs with 0 unmatched.
    let store_cn = InMemoryEventStore::new();
    let us02 = CompanyCode::new("US02");
    let ar_cn = make_invoice(
        "CN-AR-100",
        "US01",
        InvoiceKind::CreditNote,
        d(2026, 3, 10),
        d(2026, 3, 10),
        Currency::USD,
        Decimal::ONE,
        party("US1", "U1", "US"),
        party("US2", "U2", "US"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(us02.clone()),
    );
    let ap_cn = make_invoice(
        "CN-AP-100",
        "US02",
        InvoiceKind::CreditNote,
        d(2026, 3, 10),
        d(2026, 3, 10),
        Currency::USD,
        Decimal::ONE,
        party("US1", "U1", "US"),
        party("US2", "U2", "US"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        Some(us01.clone()),
    );
    engine.post_ar_invoice(&store_cn, &admin, &ar_cn, Currency::USD, None).unwrap();
    engine.post_ap_invoice(&store_cn, &admin, &ap_cn, Currency::USD, None).unwrap();
    let cn_rep = engine
        .consolidate_group(
            &store_cn,
            &[us01, us02],
            Currency::USD,
            &FxTable::new(),
            d(2026, 3, 1),
            d(2026, 3, 31),
        )
        .unwrap();
    assert!(cn_rep.balance_sheet.is_balanced);
    assert_eq!(cn_rep.eliminations.len(), 2);
    assert!(
        cn_rep.unmatched_intercompany.is_empty(),
        "matched IC credit notes must have 0 unmatched, got {:?}",
        cn_rep.unmatched_intercompany
    );
}

// ============================================================================
// Wave 8 Pass 3 Permanent Regression Tests (RT1-P3-P0-01/02/04, RT1-P3-P1-02/03/04)
// ============================================================================

#[test]
fn rt1_p3_p0_01_auto_reversed_and_out_of_order_fx_reval_clearing_never_corrupts_gl() {
    let engine = FinanceEngine::new("rt1-p3-p0-01");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Case A: Auto-reversed FX reval on Jan 31 (auto-reversed Feb 1) MUST reject settling,
    // applying a CN, or reversing the invoice on Jan 31 (or earlier), while allowing Feb 1+.
    {
        let store = InMemoryEventStore::new();
        let ap = make_invoice(
            "AP-AUTO-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.00"),
            party("EU Vend", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();

        let ar = make_invoice(
            "AR-AUTO-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.00"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE2", "DE"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &ar, Currency::USD, None).unwrap();

        let cn = make_invoice(
            "AP-CN-AUTO",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 15),
            d(2026, 1, 15),
            Currency::EUR,
            dec("1.00"),
            party("EU Vend", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("20.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 31), "ECB")
            .unwrap();
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, true)
            .unwrap();

        // Settling AP on Jan 31 (before Feb 1 auto-reversal) MUST be rejected.
        assert!(engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-JAN31".into(),
                    company: us01.clone(),
                    invoice_id: "AP-AUTO-1".into(),
                    payment_date: d(2026, 1, 31),
                    amount: dec("100.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.10"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .is_err());

        // Settling AR on Jan 31 MUST be rejected.
        assert!(engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-JAN31".into(),
                    company: us01.clone(),
                    invoice_id: "AR-AUTO-1".into(),
                    receipt_date: d(2026, 1, 31),
                    amount: dec("100.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.10"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .is_err());

        // Applying CN on Jan 31 MUST be rejected.
        assert!(engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ap,
                &us01,
                "AP-CN-AUTO",
                "AP-AUTO-1",
                dec("20.00"),
                d(2026, 1, 31),
            )
            .is_err());

        // Reversing AP invoice on Jan 31 (before Feb 1 auto-reversal) MUST be rejected.
        assert!(engine
            .reverse_journal_for_company(&store, &admin, &us01, "AP-INV-AP-AUTO-1", d(2026, 1, 31))
            .is_err());

        // Settling on Feb 1 (once auto-reversal has taken effect) succeeds with exact 0.00 GL.
        engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ap,
                &us01,
                "AP-CN-AUTO",
                "AP-AUTO-1",
                dec("20.00"),
                d(2026, 2, 1),
            )
            .unwrap();
        engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-FEB01".into(),
                    company: us01.clone(),
                    invoice_id: "AP-AUTO-1".into(),
                    payment_date: d(2026, 2, 1),
                    amount: dec("80.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.10"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .unwrap();
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-FEB01".into(),
                    company: us01.clone(),
                    invoice_id: "AR-AUTO-1".into(),
                    receipt_date: d(2026, 2, 1),
                    amount: dec("100.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.10"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .unwrap();

        let tb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert!(tb.is_balanced);
        assert!(engine.open_ap_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
        assert!(engine.open_ar_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }

    // Case B: Out-of-order partial settlement (Feb 15 then backdated Feb 10) after non-reversed
    // FX reval MUST be rejected, and chronological settlement clears GL 2100/1200 and 6110 to 0.00.
    {
        let store = InMemoryEventStore::new();
        let ap = make_invoice(
            "AP-OOO-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.00"),
            party("EU Vend", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap();

        // First partial payment on Feb 15 for 50 EUR clears +10.00 USD reval.
        engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-FEB15".into(),
                    company: us01.clone(),
                    invoice_id: "AP-OOO-1".into(),
                    payment_date: d(2026, 2, 15),
                    amount: dec("50.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE-1".into(),
                },
            )
            .unwrap();

        // Backdated second partial payment on Feb 10 (< Feb 15) MUST be rejected.
        assert!(engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-FEB10-BACK".into(),
                    company: us01.clone(),
                    invoice_id: "AP-OOO-1".into(),
                    payment_date: d(2026, 2, 10),
                    amount: dec("50.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE-BACK".into(),
                },
            )
            .is_err());

        // Chronological second partial payment on Feb 20 clears the remaining +10.00 USD cleanly.
        engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-FEB20".into(),
                    company: us01.clone(),
                    invoice_id: "AP-OOO-1".into(),
                    payment_date: d(2026, 2, 20),
                    amount: dec("50.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE-2".into(),
                },
            )
            .unwrap();

        let tb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert!(tb.is_balanced);
        assert!(engine.open_ap_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }
}

#[test]
fn rt1_p3_p0_02_reversing_fx_revaluation_after_settlement_or_later_reval_is_blocked() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p3-p0-02");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    let ap = make_invoice(
        "AP-FXREV-1",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::EUR,
        dec("1.00"),
        party("EU Vend", "DE1", "DE"),
        party("US Co", "U1", "US"),
        dec("100.00"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 31), "ECB")
        .unwrap();
    let reval_res = engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        .unwrap();
    let reval_je_id = reval_res.revaluation_journal.unwrap().entry.id;

    let pay = engine
        .post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-FXREV-1".into(),
                company: us01.clone(),
                invoice_id: "AP-FXREV-1".into(),
                payment_date: d(2026, 2, 15),
                amount: dec("100.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.15"),
                cash_account: None,
                reference: "WIRE".into(),
            },
        )
        .unwrap();

    // Attempting to reverse FX-REVAL after payment already cleared its delta MUST fail.
    let err = engine
        .reverse_journal_for_company(&store, &admin, &us01, &reval_je_id, d(2026, 2, 20))
        .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // GL 2100 and 6110 remain exact 0.00.
    let tb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
    assert!(tb.is_balanced);
    assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
    assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);

    // Reversing the payment first cleanly unblocks reversing the FX revaluation.
    engine
        .reverse_journal_for_company(&store, &admin, &us01, &pay.journal.entry.id, d(2026, 2, 20))
        .unwrap();
    engine
        .reverse_journal_for_company(&store, &admin, &us01, &reval_je_id, d(2026, 2, 21))
        .unwrap();
    let tb2 = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
    assert!(tb2.is_balanced);
    assert_eq!(tb2.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    assert_eq!(tb2.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), dec("-100.00"));
}

#[test]
fn rt1_p3_p1_02_small_unit_jpy_partial_settlements_clear_gl_2100_1200_and_6110_to_exact_zero() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p3-p1-02");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // AP: 3 JPY @ 0.0067 = 0.02 USD; reval Jan 31 @ 0.0020 = 0.01 USD (delta = -0.01 USD).
    let ap = make_invoice(
        "AP-JPY-3",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::JPY,
        dec("0.0067"),
        party("JP Vend", "JP1", "JP"),
        party("US Co", "U1", "US"),
        dec("3"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ap_invoice(&store, &admin, &ap, Currency::USD, None).unwrap();

    // AR: 3 JPY @ 0.0067 = 0.02 USD; reval Jan 31 @ 0.0020 = 0.01 USD (delta = -0.01 USD).
    let ar = make_invoice(
        "AR-JPY-3",
        "US01",
        InvoiceKind::Standard,
        d(2026, 1, 10),
        d(2026, 2, 10),
        Currency::JPY,
        dec("0.0067"),
        party("US Co", "U1", "US"),
        party("JP Cust", "JP2", "JP"),
        dec("3"),
        Decimal::ZERO,
        Decimal::ZERO,
        None,
        None,
    );
    engine.post_ar_invoice(&store, &admin, &ar, Currency::USD, None).unwrap();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::JPY, Currency::USD, dec("0.0020"), d(2026, 1, 31), "BOJ")
        .unwrap();
    engine
        .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        .unwrap();

    for day in [1u32, 2, 3] {
        engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: format!("PAY-JPY-{day}"),
                    company: us01.clone(),
                    invoice_id: "AP-JPY-3".into(),
                    payment_date: d(2026, 2, day),
                    amount: dec("1"),
                    currency: Currency::JPY,
                    fx_rate_to_functional: dec("0.0020"),
                    cash_account: None,
                    reference: format!("JPY-P-{day}"),
                },
            )
            .unwrap();
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: format!("REC-JPY-{day}"),
                    company: us01.clone(),
                    invoice_id: "AR-JPY-3".into(),
                    receipt_date: d(2026, 2, day),
                    amount: dec("1"),
                    currency: Currency::JPY,
                    fx_rate_to_functional: dec("0.0020"),
                    cash_account: None,
                    reference: format!("JPY-R-{day}"),
                },
            )
            .unwrap();
    }

    assert!(engine.open_ap_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
    assert!(engine.open_ar_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
    let tb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
    assert!(tb.is_balanced);
    assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
    assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
    assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
}

#[test]
fn rt1_p3_p0_04_mixed_physical_sto_and_standalone_601_on_same_entity_pair() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p3-p0-04");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let fx = FxTable::new();
    let sto_part = PartId::new("STO-PART");
    let s601_part = PartId::new("S601-PART");

    let post_je = |id: &str, co: &CompanyCode, dt: NaiveDate, lines: Vec<JournalLine>| {
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    // Seed US01 inventory ($600 total: $100 STO-PART + $500 S601-PART).
    post_je(
        "US-SEED",
        &us01,
        d(2026, 1, 1),
        vec![
            JournalLine::debit(accounts::INVENTORY_RAW, dec("600.00"), Currency::USD, "seed"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("600.00"), Currency::USD, "cap"),
        ],
    );

    // (1) Same-JE physical STO: 4050=$120, 5055=$100 on US01; 1300=$120, 2300=$120 on DE01 (unsold).
    post_je(
        "US-STO-1",
        &us01,
        d(2026, 1, 10),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("120.00"), Currency::USD, "ar")
                .with_partner(Some(de01.clone()))
                .with_part(Some(sto_part.clone()), None),
            JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("120.00"), Currency::USD, "rev")
                .with_partner(Some(de01.clone()))
                .with_part(Some(sto_part.clone()), None),
            JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                .with_partner(Some(de01.clone()))
                .with_part(Some(sto_part.clone()), None),
            JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "inv")
                .with_part(Some(sto_part.clone()), None),
        ],
    );
    post_je(
        "DE-STO-1",
        &de01,
        d(2026, 1, 10),
        vec![
            JournalLine::debit(accounts::INVENTORY_RAW, dec("120.00"), Currency::USD, "recv")
                .with_partner(Some(us01.clone()))
                .with_part(Some(sto_part), None),
            JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("120.00"), Currency::USD, "ap")
                .with_partner(Some(us01.clone())),
        ],
    );

    // (2) Standalone SalesDelivery 601 (5055=$500) + separate IC AR (4050=$600) + buyer expensed IC AP (5050=$600).
    post_je(
        "US-601",
        &us01,
        d(2026, 1, 15),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("500.00"), Currency::USD, "601")
                .with_partner(Some(de01.clone()))
                .with_part(Some(s601_part.clone()), None),
            JournalLine::credit(accounts::INVENTORY_RAW, dec("500.00"), Currency::USD, "ship")
                .with_part(Some(s601_part), None),
        ],
    );
    post_je(
        "US-IC-AR",
        &us01,
        d(2026, 1, 16),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("600.00"), Currency::USD, "ar")
                .with_partner(Some(de01.clone())),
            JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("600.00"), Currency::USD, "rev")
                .with_partner(Some(de01.clone())),
        ],
    );
    post_je(
        "DE-IC-AP",
        &de01,
        d(2026, 1, 16),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_COGS, dec("600.00"), Currency::USD, "5050")
                .with_partner(Some(us01.clone())),
            JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("600.00"), Currency::USD, "ap")
                .with_partner(Some(us01.clone())),
        ],
    );

    let rep = engine
        .consolidate_group(
            &store,
            &[us01, de01],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 1, 31),
        )
        .unwrap();
    assert!(rep.balance_sheet.is_balanced);
    assert_eq!(rep.balance_sheet.balance_difference, Decimal::ZERO);
    assert!(rep.unmatched_intercompany.is_empty(), "unexpected unmatched: {:?}", rep.unmatched_intercompany);
    assert_eq!(rep.income_statement.statement.cogs, dec("500.00"));
    assert_eq!(rep.income_statement.statement.intercompany_revenue, Decimal::ZERO);
    assert_eq!(rep.income_statement.statement.intercompany_cogs, Decimal::ZERO);
    assert_eq!(
        rep.balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied(),
        Some(dec("-20.00"))
    );
}

#[test]
fn rt1_p3_p1_03_in_transit_1390_sto_does_not_falsely_realize_ic_profit() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p3-p1-03");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let fx = FxTable::new();
    let ext_part = PartId::new("EXT-PART");
    let ic_part = PartId::new("PART-IC");

    let post_je = |id: &str, co: &CompanyCode, dt: NaiveDate, lines: Vec<JournalLine>| {
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    // DE01 buys and sells unrelated EXT-PART ($500 COGS, ending warehouse 1300 = 0).
    post_je(
        "DE-BUY-EXT",
        &de01,
        d(2026, 1, 5),
        vec![
            JournalLine::debit(accounts::INVENTORY_RAW, dec("500.00"), Currency::USD, "buy ext")
                .with_part(Some(ext_part.clone()), None),
            JournalLine::credit(accounts::COMMON_STOCK, dec("500.00"), Currency::USD, "cap"),
        ],
    );
    post_je(
        "DE-SELL-EXT",
        &de01,
        d(2026, 1, 10),
        vec![
            JournalLine::debit(accounts::CASH, dec("800.00"), Currency::USD, "cash"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec("800.00"), Currency::USD, "rev"),
            JournalLine::debit(accounts::COGS, dec("500.00"), Currency::USD, "cogs")
                .with_part(Some(ext_part.clone()), None),
            JournalLine::credit(accounts::INVENTORY_RAW, dec("500.00"), Currency::USD, "ship")
                .with_part(Some(ext_part), None),
        ],
    );

    // US01 ships STO PART-IC on Jan 30 (5055=$1000, 4050=$1200, profit=$200); DE01 books 1390 In-Transit.
    post_je(
        "US-SEED-IC",
        &us01,
        d(2026, 1, 1),
        vec![
            JournalLine::debit(accounts::INVENTORY_RAW, dec("1000.00"), Currency::USD, "seed")
                .with_part(Some(ic_part.clone()), None),
            JournalLine::credit(accounts::COMMON_STOCK, dec("1000.00"), Currency::USD, "cap"),
        ],
    );
    post_je(
        "US-STO-IC",
        &us01,
        d(2026, 1, 30),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("1200.00"), Currency::USD, "ar")
                .with_partner(Some(de01.clone()))
                .with_part(Some(ic_part.clone()), None),
            JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("1200.00"), Currency::USD, "rev")
                .with_partner(Some(de01.clone()))
                .with_part(Some(ic_part.clone()), None),
            JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("1000.00"), Currency::USD, "5055")
                .with_partner(Some(de01.clone()))
                .with_part(Some(ic_part.clone()), None),
            JournalLine::credit(accounts::INVENTORY_RAW, dec("1000.00"), Currency::USD, "inv")
                .with_part(Some(ic_part.clone()), None),
        ],
    );
    post_je(
        "DE-IN-TRANSIT",
        &de01,
        d(2026, 1, 30),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_IN_TRANSIT, dec("1200.00"), Currency::USD, "1390")
                .with_partner(Some(us01.clone()))
                .with_part(Some(ic_part), None),
            JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("1200.00"), Currency::USD, "ap")
                .with_partner(Some(us01.clone())),
        ],
    );

    let rep = engine
        .consolidate_group(
            &store,
            &[us01, de01],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 1, 31),
        )
        .unwrap();
    assert!(rep.balance_sheet.is_balanced);
    assert_eq!(rep.balance_sheet.balance_difference, Decimal::ZERO);
    assert_eq!(rep.income_statement.statement.cogs, dec("500.00"));
    assert_eq!(
        rep.balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied(),
        Some(dec("-200.00"))
    );
}

#[test]
fn rt1_p3_p1_04_per_part_sto_profit_elimination_prevents_cross_part_markup_bleeding() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("rt1-p3-p1-04");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let fx = FxTable::new();
    let part_a = PartId::new("PART-A");
    let part_b = PartId::new("PART-B");

    let post_je = |id: &str, co: &CompanyCode, dt: NaiveDate, lines: Vec<JournalLine>| {
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    post_je(
        "US-SEED-AB",
        &us01,
        d(2026, 1, 1),
        vec![
            JournalLine::debit(accounts::INVENTORY_FG, dec("200.00"), Currency::USD, "seed"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("200.00"), Currency::USD, "cap"),
        ],
    );

    // STO PART-A: cost $100, transfer $100 ($0 markup).
    post_je(
        "US-STO-A",
        &us01,
        d(2026, 1, 5),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("100.00"), Currency::USD, "ar")
                .with_partner(Some(de01.clone()))
                .with_part(Some(part_a.clone()), None),
            JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("100.00"), Currency::USD, "rev")
                .with_partner(Some(de01.clone()))
                .with_part(Some(part_a.clone()), None),
            JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                .with_partner(Some(de01.clone()))
                .with_part(Some(part_a.clone()), None),
            JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "inv")
                .with_part(Some(part_a.clone()), None),
        ],
    );
    post_je(
        "DE-RECV-A",
        &de01,
        d(2026, 1, 5),
        vec![
            JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "recv")
                .with_partner(Some(us01.clone()))
                .with_part(Some(part_a.clone()), None),
            JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("100.00"), Currency::USD, "ap")
                .with_partner(Some(us01.clone())),
        ],
    );

    // STO PART-B: cost $100, transfer $200 ($100 markup) — stays 100% unsold in DE01!
    post_je(
        "US-STO-B",
        &us01,
        d(2026, 1, 6),
        vec![
            JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("200.00"), Currency::USD, "ar")
                .with_partner(Some(de01.clone()))
                .with_part(Some(part_b.clone()), None),
            JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("200.00"), Currency::USD, "rev")
                .with_partner(Some(de01.clone()))
                .with_part(Some(part_b.clone()), None),
            JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                .with_partner(Some(de01.clone()))
                .with_part(Some(part_b.clone()), None),
            JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "inv")
                .with_part(Some(part_b.clone()), None),
        ],
    );
    post_je(
        "DE-RECV-B",
        &de01,
        d(2026, 1, 6),
        vec![
            JournalLine::debit(accounts::INVENTORY_FG, dec("200.00"), Currency::USD, "recv")
                .with_partner(Some(us01.clone()))
                .with_part(Some(part_b), None),
            JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("200.00"), Currency::USD, "ap")
                .with_partner(Some(us01.clone())),
        ],
    );

    // DE01 sells ONLY PART-A externally (COGS 5000 = $100).
    post_je(
        "DE-SELL-A",
        &de01,
        d(2026, 1, 15),
        vec![
            JournalLine::debit(accounts::CASH, dec("150.00"), Currency::USD, "cash"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec("150.00"), Currency::USD, "rev"),
            JournalLine::debit(accounts::COGS, dec("100.00"), Currency::USD, "cogs")
                .with_part(Some(part_a.clone()), None),
            JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "ship")
                .with_part(Some(part_a), None),
        ],
    );

    let rep = engine
        .consolidate_group(
            &store,
            &[us01, de01],
            Currency::USD,
            &fx,
            d(2026, 1, 1),
            d(2026, 1, 31),
        )
        .unwrap();
    assert!(rep.balance_sheet.is_balanced);
    assert_eq!(rep.balance_sheet.balance_difference, Decimal::ZERO);
    // Exact group COGS = $100.00 (for PART-A), and 100% of PART-B's $100 markup stays eliminated in 1395!
    assert_eq!(rep.income_statement.statement.cogs, dec("100.00"));
    assert_eq!(
        rep.balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied(),
        Some(dec("-100.00"))
    );
}

// ============================================================================
// Wave 8 Pass 4 Permanent Regression Tests
// ============================================================================

#[test]
fn rt1_p4_p0_01_atomic_fx_revaluation_with_next_period_settlement() {
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let engine = FinanceEngine::new("rt1-p4-p0-01");

    // Case A: Full settlement on 2026-02-05 before running Jan 31 close with auto_reverse=true
    // MUST succeed atomically (FX-REVAL Jan 31 + REV-FX-REVAL Feb 1 <= Feb 5) with exact GL reconciliation.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "RCPT-1".into(),
                    company: us01.clone(),
                    invoice_id: "AR-1".into(),
                    receipt_date: d(2026, 2, 5),
                    amount: dec("1000.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE-1".into(),
                },
            )
            .unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, true)
            .unwrap();
        assert!(reval.revaluation_journal.is_some());
        assert!(reval.reversal_journal.is_some());
        assert_eq!(reval.net_unrealized_gain_loss, dec("100.00"));

        let tb_jan = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
        assert_eq!(tb_jan.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), dec("1200.00"));
        assert_eq!(tb_jan.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), dec("-100.00"));

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert!(tb_feb.is_balanced);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_REALIZED_GAIN_LOSS), dec("-100.00"));
        assert!(engine.open_ar_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
    }

    // Case B: auto_reverse=false on an already-settled item MUST return Err and leave ZERO FX-REVAL committed.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "RCPT-1".into(),
                    company: us01.clone(),
                    invoice_id: "AR-1".into(),
                    receipt_date: d(2026, 2, 5),
                    amount: dec("1000.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE-1".into(),
                },
            )
            .unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let err = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }

    // Case C: If next period (2026-02) is Closed, auto_reverse=true MUST fail atomically with no FX-REVAL persisted.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-LOCK",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine
            .close_period(&store, &admin, &us01, FiscalPeriod::new(2026, 2).unwrap())
            .unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        assert!(engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, true)
            .is_err());
        let tb_jan = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
        assert_eq!(tb_jan.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }
}

#[test]
fn rt1_p4_p0_04_payroll_batch_validate_overflow_returns_err() {
    use bomcad_finance::{PayrollBatch, PayrollCostCenterLine};

    let b1 = PayrollBatch {
        batch_id: "PAY-OF-1".into(),
        company: CompanyCode::new("US01"),
        pay_period_start: d(2026, 1, 1),
        pay_period_end: d(2026, 1, 15),
        posting_date: d(2026, 1, 15),
        currency: Currency::USD,
        net_clearing_account: None,
        lines: vec![PayrollCostCenterLine {
            cost_center: bomcad_erp_core::CostCenter::from("CC-100"),
            wbs: None,
            gross_wages: Decimal::MAX,
            employer_taxes: Decimal::ZERO,
            employee_withholdings: Decimal::MAX,
            net_pay: Decimal::ONE,
        }],
    };
    let r1 = std::panic::catch_unwind(|| b1.validate());
    assert!(r1.is_ok(), "PayrollBatch::validate must not panic on line sum overflow");
    assert!(matches!(r1.unwrap(), Err(ErpError::Validation(_))));

    let b2 = PayrollBatch {
        batch_id: "PAY-OF-2".into(),
        company: CompanyCode::new("US01"),
        pay_period_start: d(2026, 1, 1),
        pay_period_end: d(2026, 1, 15),
        posting_date: d(2026, 1, 15),
        currency: Currency::USD,
        net_clearing_account: None,
        lines: vec![
            PayrollCostCenterLine {
                cost_center: bomcad_erp_core::CostCenter::from("CC-100"),
                wbs: None,
                gross_wages: Decimal::MAX,
                employer_taxes: Decimal::ZERO,
                employee_withholdings: Decimal::ZERO,
                net_pay: Decimal::MAX,
            },
            PayrollCostCenterLine {
                cost_center: bomcad_erp_core::CostCenter::from("CC-200"),
                wbs: None,
                gross_wages: Decimal::ONE,
                employer_taxes: Decimal::ZERO,
                employee_withholdings: Decimal::ZERO,
                net_pay: Decimal::ONE,
            },
        ],
    };
    let r2 = std::panic::catch_unwind(|| b2.validate());
    assert!(r2.is_ok(), "PayrollBatch::validate must not panic on multi-line total overflow");
    assert!(matches!(r2.unwrap(), Err(ErpError::Validation(_))));
}

#[test]
fn rt1_p4_p1_01_reversed_cross_currency_ic_invoice_and_sto_translate_at_original_fx() {
    let admin = Actor::system_admin("admin");
    let engine = FinanceEngine::new("rt1-p4-p1-01");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 10), "ECB")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 20), "ECB")
        .unwrap();

    // (A) Cross-currency IC invoice on Jan 10 (1.10) reversed on Jan 20 (1.20) -> 0.00 revenue, 0 unmatched!
    {
        let store = InMemoryEventStore::new();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "DE-IC-INV".into(),
                    company: de01.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "IC-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("1000.00"), Currency::EUR, "ar")
                            .with_partner(Some(us01.clone())),
                        JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("1000.00"), Currency::EUR, "rev")
                            .with_partner(Some(us01.clone())),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "US-IC-INV".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "IC-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INTERCOMPANY_COGS, dec("1100.00"), Currency::USD, "cogs")
                            .with_partner(Some(de01.clone())),
                        JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("1100.00"), Currency::USD, "ap")
                            .with_partner(Some(de01.clone())),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        engine
            .reverse_journal_for_company(&store, &admin, &de01, "DE-IC-INV", d(2026, 1, 20))
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, "US-IC-INV", d(2026, 1, 20))
            .unwrap();

        let rep = engine
            .consolidate_group(
                &store,
                &[us01.clone(), de01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert_eq!(rep.income_statement.statement.intercompany_revenue, Decimal::ZERO);
        assert_eq!(rep.income_statement.statement.intercompany_cogs, Decimal::ZERO);
        assert!(
            rep.unmatched_intercompany.is_empty(),
            "reversed cross-currency IC invoice must have 0 unmatched, got {:?}",
            rep.unmatched_intercompany
        );
    }

    // (B) Cross-currency IC STO on Jan 10 (1.10) reversed on Jan 20 (1.20) -> 1395=None, 0 phantom eliminations!
    {
        let store = InMemoryEventStore::new();
        let part = PartId::new("STO-REV-P");
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "DE-SEED".into(),
                    company: de01.clone(),
                    posting_date: d(2026, 1, 1),
                    document_date: d(2026, 1, 1),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "SEED".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INVENTORY_RAW, dec("800.00"), Currency::EUR, "inv")
                            .with_part(Some(part.clone()), None),
                        JournalLine::credit(accounts::COMMON_STOCK, dec("800.00"), Currency::EUR, "cap"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "DE-STO".into(),
                    company: de01.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "STO-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("1000.00"), Currency::EUR, "ar")
                            .with_partner(Some(us01.clone()))
                            .with_part(Some(part.clone()), None),
                        JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("1000.00"), Currency::EUR, "rev")
                            .with_partner(Some(us01.clone()))
                            .with_part(Some(part.clone()), None),
                        JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("800.00"), Currency::EUR, "5055")
                            .with_partner(Some(us01.clone()))
                            .with_part(Some(part.clone()), None),
                        JournalLine::credit(accounts::INVENTORY_RAW, dec("800.00"), Currency::EUR, "inv")
                            .with_part(Some(part.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "US-STO".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "STO-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INVENTORY_RAW, dec("1100.00"), Currency::USD, "recv")
                            .with_partner(Some(de01.clone()))
                            .with_part(Some(part), None),
                        JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("1100.00"), Currency::USD, "ap")
                            .with_partner(Some(de01.clone())),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        engine
            .reverse_journal_for_company(&store, &admin, &de01, "DE-STO", d(2026, 1, 20))
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, "US-STO", d(2026, 1, 20))
            .unwrap();

        let rep = engine
            .consolidate_group(
                &store,
                &[us01, de01],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert_eq!(
            rep.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None,
            "reversed IC STO must leave no phantom 1395 asset"
        );
        assert!(rep.eliminations.is_empty());
        assert!(rep.unmatched_intercompany.is_empty());
    }
}

#[test]
fn rt1_p4_p1_02_standard_cost_ic_sto_eliminates_buyer_ic_5100_ppv() {
    let admin = Actor::system_admin("admin");
    let engine = FinanceEngine::new("rt1-p4-p1-02");
    let us01 = CompanyCode::new("US01");
    let us02 = CompanyCode::new("US02");
    let fx = FxTable::new();
    let part = PartId::new("STD-STO-P");

    for (case_name, buyer_std_cost) in [("favorable_ppv", dec("130.00")), ("unfavorable_ppv", dec("30.00"))] {
        let store = InMemoryEventStore::new();
        let transfer_price = dec("100.00");
        let seller_cost = dec("60.00");
        let ppv = transfer_price - buyer_std_cost; // -30 (favorable) or +70 (unfavorable)

        let post_je = |id: &str, co: &CompanyCode, dt: NaiveDate, lines: Vec<JournalLine>| {
            engine
                .post_journal(
                    &store,
                    &admin,
                    JournalEntry {
                        id: id.into(),
                        company: co.clone(),
                        posting_date: dt,
                        document_date: dt,
                        period: FiscalPeriod::from_date(dt),
                        reference: id.into(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines,
                        posted_by: "admin".into(),
                    },
                )
                .unwrap();
        };

        post_je(
            "US01-SEED",
            &us01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, seller_cost, Currency::USD, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, seller_cost, Currency::USD, "cap"),
            ],
        );
        post_je(
            "US01-STO",
            &us01,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, transfer_price, Currency::USD, "ar")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, transfer_price, Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, seller_cost, Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, seller_cost, Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        let mut buyer_lines = vec![
            JournalLine::debit(accounts::INVENTORY_RAW, buyer_std_cost, Currency::USD, "recv")
                .with_partner(Some(us01.clone()))
                .with_part(Some(part.clone()), None),
            JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, transfer_price, Currency::USD, "ap")
                .with_partner(Some(us01.clone()))
                .with_part(Some(part.clone()), None),
        ];
        if ppv > Decimal::ZERO {
            buyer_lines.push(
                JournalLine::debit(accounts::PURCHASE_PRICE_VARIANCE, ppv, Currency::USD, "ppv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
            );
        } else {
            buyer_lines.push(
                JournalLine::credit(accounts::PURCHASE_PRICE_VARIANCE, -ppv, Currency::USD, "ppv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
            );
        }
        post_je("US02-STO", &us02, d(2026, 1, 10), buyer_lines);

        // Unsold: consolidated inventory MUST be seller's true group cost ($60.00) and NI = $0.00!
        let rep = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced, "{case_name}: BS not balanced");
        let cons_inv = rep
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INVENTORY_RAW))
            .copied()
            .unwrap_or(Decimal::ZERO)
            + rep
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO);
        assert_eq!(cons_inv, dec("60.00"), "{case_name}: expected true group cost $60");
        assert_eq!(rep.income_statement.statement.purchase_price_variance, Decimal::ZERO, "{case_name}");
        assert_eq!(rep.income_statement.statement.net_income, Decimal::ZERO, "{case_name}");

        // Now sell externally for $150 -> Cons COGS = $60.00, 1395 = None, Cons NI = $90.00!
        post_je(
            "US02-EXT-SALE",
            &us02,
            d(2026, 1, 20),
            vec![
                JournalLine::debit(accounts::CASH, dec("150.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("150.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, buyer_std_cost, Currency::USD, "cogs")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, buyer_std_cost, Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        let rep_sold = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep_sold.balance_sheet.is_balanced, "{case_name} sold: BS not balanced");
        assert_eq!(rep_sold.income_statement.statement.cogs, dec("60.00"), "{case_name} sold");
        assert_eq!(rep_sold.income_statement.statement.net_income, dec("90.00"), "{case_name} sold");
        assert_eq!(
            rep_sold
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None,
            "{case_name} sold: 1395 must be cleared"
        );
    }
}

#[test]
fn rt1_p4_p1_03_ic_sto_scrap_releases_1395_and_prior_external_sale_does_not_realize_later_ic_sto() {
    let admin = Actor::system_admin("admin");
    let engine = FinanceEngine::new("rt1-p4-p1-03");
    let us01 = CompanyCode::new("US01");
    let us02 = CompanyCode::new("US02");
    let fx = FxTable::new();
    let part = PartId::new("PART-P");

    let post_je = |store: &InMemoryEventStore,
                   id: &str,
                   co: &CompanyCode,
                   dt: NaiveDate,
                   lines: Vec<JournalLine>| {
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    // Scenario (C): US01 sells 1 unit ($80 cost -> $100 transfer) to US02; US02 scraps it (DR 5120 / CR 1300).
    // Expected: 1300=None, 1395=None, scrap_cycle_variance=$80.00, balanced BS!
    {
        let store = InMemoryEventStore::new();
        post_je(
            &store,
            "S-SEED",
            &us01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("80.00"), Currency::USD, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("80.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            &store,
            "S-STO",
            &us01,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("100.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("100.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("80.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("80.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "B-STO",
            &us02,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("100.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone())),
            ],
        );
        post_je(
            &store,
            "B-SCRAP",
            &us02,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::SCRAP_CYCLE_VARIANCE, dec("100.00"), Currency::USD, "scrap")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );

        let rep = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert_eq!(rep.balance_sheet.assets.get(&AccountCode::from(accounts::INVENTORY_RAW)).copied(), None);
        assert_eq!(
            rep.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None,
            "scrapped IC inventory must release 1395"
        );
        assert_eq!(rep.income_statement.statement.scrap_cycle_variance, dec("80.00"));
        assert_eq!(rep.income_statement.statement.net_income, dec("-80.00"));
    }

    // Scenario (D): US02 buys Part P externally on Jan 2 ($1000) & sells externally on Jan 5 ($1000 COGS);
    // then on Jan 30 US01 transfers Part P via IC STO ($600 cost -> $1000 transfer, 100% unsold on Jan 31).
    // Expected: 1395 = Some(-400.00), COGS = 1000.00, Cons Inv = 600.00!
    {
        let store = InMemoryEventStore::new();
        post_je(
            &store,
            "US02-BUY-EXT",
            &us02,
            d(2026, 1, 2),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("1000.00"), Currency::USD, "ext buy")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("1000.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            &store,
            "US02-SELL-EXT",
            &us02,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::CASH, dec("1500.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("1500.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, dec("1000.00"), Currency::USD, "cogs")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("1000.00"), Currency::USD, "ship")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "US01-SEED",
            &us01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("600.00"), Currency::USD, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("600.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            &store,
            "US01-STO-JAN30",
            &us01,
            d(2026, 1, 30),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("1000.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("1000.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("600.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("600.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "US02-STO-JAN30",
            &us02,
            d(2026, 1, 30),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("1000.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("1000.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone())),
            ],
        );

        let rep = engine
            .consolidate_group(
                &store,
                &[us01, us02],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert_eq!(
            rep.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            Some(dec("-400.00")),
            "prior external sale must NOT realize profit on Jan 30 unsold IC STO"
        );
        assert_eq!(rep.income_statement.statement.cogs, dec("1000.00"));
        assert_eq!(rep.income_statement.statement.net_income, dec("500.00"));
    }
}

#[test]
fn rt1_p4_p1_04_credit_note_partner_counterparty_isolation_and_symmetric_fx_revaluation() {
    let admin = Actor::system_admin("admin");
    let engine = FinanceEngine::new("rt1-p4-p1-04");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let mx01 = CompanyCode::new("MX01");

    // (A) Cross-partner IC credit note application AND cross-customer application must be rejected.
    {
        let store = InMemoryEventStore::new();
        let inv_de = make_invoice(
            "IC-INV-DE",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::USD,
            Decimal::ONE,
            party("US Co", "U1", "US"),
            party("DE Sub", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            Some(de01),
        );
        let cn_mx = make_invoice(
            "IC-CN-MX",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 12),
            d(2026, 1, 12),
            Currency::USD,
            Decimal::ONE,
            party("US Co", "U1", "US"),
            party("MX Sub", "MX1", "MX"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            Some(mx01),
        );
        engine.post_ar_invoice(&store, &admin, &inv_de, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn_mx, Currency::USD, None).unwrap();

        let err = engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ar,
                &us01,
                "IC-CN-MX",
                "IC-INV-DE",
                dec("1000.00"),
                d(2026, 1, 15),
            )
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        // Different external customers must also be rejected.
        let inv_c1 = make_invoice(
            "AR-C1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::USD,
            Decimal::ONE,
            party("US Co", "U1", "US"),
            party("Cust Alpha", "C-A", "US"),
            dec("500.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let cn_c2 = make_invoice(
            "CN-C2",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 12),
            d(2026, 1, 12),
            Currency::USD,
            Decimal::ONE,
            party("US Co", "U1", "US"),
            party("Cust Beta", "C-B", "US"),
            dec("500.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv_c1, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn_c2, Currency::USD, None).unwrap();
        assert!(engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ar,
                &us01,
                "CN-C2",
                "AR-C1",
                dec("500.00"),
                d(2026, 1, 15),
            )
            .is_err());
    }

    // (B) +1000 EUR AR invoice & -1000 EUR unapplied AR credit note at 1.10 (net 0 EUR exposure):
    // revaluing at 1.20 MUST yield net_unrealized_gain_loss == 0.00 and GL 1200/6110 == 0.00.
    // Then test applying a revalued CN (booked at 1.15, revalued to 1.20) against a revalued
    // invoice (booked at 1.10, revalued to 1.20) clears BOTH revaluation deltas cleanly!
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-NET0",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let cn = make_invoice(
            "CN-NET0",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 12),
            d(2026, 1, 12),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap();
        assert_eq!(reval.net_unrealized_gain_loss, Decimal::ZERO);
        let tb = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }

    // (C) Revalued CN (1.15 -> 1.20, delta -50) applied to revalued AR invoice (1.10 -> 1.20, delta +100):
    // applying on Feb 5 clears GL 1200 and GL 6110 to exact 0.00!
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-REVAL-CN",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let cn = make_invoice(
            "CN-REVAL-CN",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 15),
            d(2026, 1, 15),
            Currency::EUR,
            dec("1.15"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap();
        assert_eq!(reval.net_unrealized_gain_loss, dec("50.00"));

        engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ar,
                &us01,
                "CN-REVAL-CN",
                "AR-REVAL-CN",
                dec("1000.00"),
                d(2026, 2, 5),
            )
            .unwrap();

        let tb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert!(tb.is_balanced);
        assert!(engine.open_ar_items(&store, &us01, d(2026, 2, 28)).unwrap().is_empty());
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::FX_REALIZED_GAIN_LOSS), dec("-50.00"));
    }
}

// ============================================================================
// Wave 8 Pass 5 Permanent Regression Tests (RT1-P5-P0-01, RT1-P5-P1-01, RT1-P5-P1-03)
// ============================================================================

#[test]
fn rt1_p5_p0_01_cross_period_reversals_of_ic_sto_and_external_cogs_preserve_consolidation() {
    let admin = Actor::system_admin("admin");
    let engine = FinanceEngine::new("rt1-p5-p0-01");
    let us01 = CompanyCode::new("US01");
    let us02 = CompanyCode::new("US02");
    let de01 = CompanyCode::new("DE01");
    let part = PartId::new("PART-X");

    let post_je = |store: &InMemoryEventStore,
                   id: &str,
                   co: &CompanyCode,
                   dt: NaiveDate,
                   lines: Vec<JournalLine>| {
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    // (1) Same-currency USD: Period 1 US01->US02 IC STO ($100->$150, markup $50);
    // Period 2 reverse 101-STO, then US02 buys PART-X externally ($150) and sells externally ($150 COGS).
    // Expected Period 2: 1395=None (0.00), COGS=150.00, NI=-150.00, prior_unclosed_ni=0.00, balanced BS!
    {
        let store = InMemoryEventStore::new();
        let fx = FxTable::new();
        post_je(
            &store,
            "US01-SEED",
            &us01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            &store,
            "US01-STO-1",
            &us01,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "US02-STO-1",
            &us02,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("150.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
            ],
        );

        let p1 = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(p1.balance_sheet.is_balanced);
        assert_eq!(
            p1.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            Some(dec("-50.00"))
        );

        // Period 2: reverse 101-STO on Feb 5, then US02 buys externally ($150) and sells externally ($150).
        engine
            .reverse_journal_for_company(&store, &admin, &us01, "US01-STO-1", d(2026, 2, 5))
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us02, "US02-STO-1", d(2026, 2, 5))
            .unwrap();

        post_je(
            &store,
            "US02-EXT-BUY",
            &us02,
            d(2026, 2, 10),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "ext buy")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::GR_IR_CLEARING, dec("150.00"), Currency::USD, "gr/ir"),
            ],
        );
        post_je(
            &store,
            "US02-EXT-SALE",
            &us02,
            d(2026, 2, 15),
            vec![
                JournalLine::debit(accounts::COGS, dec("150.00"), Currency::USD, "ext cogs")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "ship")
                    .with_part(Some(part.clone()), None),
            ],
        );

        let p2 = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 2, 1),
                d(2026, 2, 28),
            )
            .unwrap();
        assert!(p2.balance_sheet.is_balanced);
        assert_eq!(p2.balance_sheet.balance_difference, Decimal::ZERO);
        assert_eq!(
            p2.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None,
            "reversed Period-1 IC STO must not leave +50 phantom 1395 asset"
        );
        assert_eq!(p2.income_statement.statement.cogs, dec("150.00"));
        assert_eq!(p2.income_statement.statement.net_income, dec("-150.00"));
        assert_eq!(p2.balance_sheet.prior_unclosed_net_income, Decimal::ZERO);
        assert_eq!(p2.income_statement.statement.intercompany_revenue, Decimal::ZERO);
        assert_eq!(p2.income_statement.statement.intercompany_cogs, Decimal::ZERO);
    }

    // (2) Cross-currency EUR->USD: Period 1 (Jan 15, EUR/USD 1.10) DE01->US01 IC STO (100 EUR -> 150 EUR);
    // Period 2 (Feb 5, Jan 31 opening rate 1.20, Feb 28 closing rate 1.25) reverse 101-STO with zero sales.
    // Expected Period 2 & Period 3: 1395=None (0.00), NI=0.00, prior_ni=0.00, CTA=+15.00, balanced BS!
    {
        let store = InMemoryEventStore::new();
        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 1), "ECB")
            .unwrap();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.25"), d(2026, 2, 28), "ECB")
            .unwrap();

        post_je(
            &store,
            "DE01-SEED",
            &de01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::EUR, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::EUR, "cap"),
            ],
        );
        post_je(
            &store,
            "DE01-STO-1",
            &de01,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::EUR, "ar")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::EUR, "rev")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::EUR, "5055")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::EUR, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "US01-STO-RECV",
            &us01,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("165.00"), Currency::USD, "recv")
                    .with_partner(Some(de01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("165.00"), Currency::USD, "ap")
                    .with_partner(Some(de01.clone()))
                    .with_part(Some(part.clone()), None),
            ],
        );

        engine
            .reverse_journal_for_company(&store, &admin, &de01, "DE01-STO-1", d(2026, 2, 5))
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, "US01-STO-RECV", d(2026, 2, 5))
            .unwrap();

        let p2 = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 2, 1),
                d(2026, 2, 28),
            )
            .unwrap();
        assert!(p2.balance_sheet.is_balanced);
        assert_eq!(p2.balance_sheet.balance_difference, Decimal::ZERO);
        assert_eq!(
            p2.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None,
            "cross-currency Period-1->Period-2 STO reversal must clear 1395 to exact 0.00"
        );
        assert_eq!(p2.income_statement.statement.net_income, Decimal::ZERO);
        assert_eq!(p2.balance_sheet.prior_unclosed_net_income, Decimal::ZERO);
        assert_eq!(p2.balance_sheet.total_assets, dec("125.00"));
        assert_eq!(p2.balance_sheet.cta_total, dec("15.00"));
        assert!(p2.unmatched_intercompany.is_empty());

        // Multi-period rollforward into Period 3 stays exact and balanced.
        let p3 = engine
            .consolidate_group(
                &store,
                &[de01, us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 3, 1),
                d(2026, 3, 31),
            )
            .unwrap();
        assert!(p3.balance_sheet.is_balanced);
        assert_eq!(p3.balance_sheet.balance_difference, Decimal::ZERO);
        assert_eq!(
            p3.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None
        );
        assert_eq!(p3.balance_sheet.total_assets, dec("125.00"));
        assert_eq!(p3.balance_sheet.cta_total, dec("15.00"));
        assert_eq!(p3.balance_sheet.prior_unclosed_net_income, Decimal::ZERO);
    }

    // (3) Cross-period RMA return: Period 1 US01->US02 IC STO ($100->$150) sold externally in Period 1 (601),
    // then customer returns goods (601 reversed) in Period 2 (2026-02-05).
    // Expected Period 2: 1320=150.00, 1395=-50.00, COGS=-100.00, NI=+100.00, balanced BS!
    {
        let store = InMemoryEventStore::new();
        let fx = FxTable::new();
        post_je(
            &store,
            "RMA-SEED",
            &us01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            &store,
            "RMA-STO-S",
            &us01,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "RMA-STO-B",
            &us02,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("150.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
            ],
        );
        post_je(
            &store,
            "RMA-SALE-601",
            &us02,
            d(2026, 1, 20),
            vec![
                JournalLine::debit(accounts::COGS, dec("150.00"), Currency::USD, "601 cogs")
                    .with_part(Some(part.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "601 ship")
                    .with_part(Some(part), None),
            ],
        );

        let p1 = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(p1.balance_sheet.is_balanced);
        assert_eq!(p1.income_statement.statement.cogs, dec("100.00"));
        assert_eq!(
            p1.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None
        );

        // Period 2: Customer returns the goods (601 reversed on Feb 5).
        engine
            .reverse_journal_for_company(&store, &admin, &us02, "RMA-SALE-601", d(2026, 2, 5))
            .unwrap();

        let p2 = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 2, 1),
                d(2026, 2, 28),
            )
            .unwrap();
        assert!(p2.balance_sheet.is_balanced);
        assert_eq!(p2.balance_sheet.balance_difference, Decimal::ZERO);
        assert_eq!(
            p2.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INVENTORY_FG))
                .copied(),
            Some(dec("150.00"))
        );
        assert_eq!(
            p2.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            Some(dec("-50.00")),
            "cross-period RMA return must re-defer unrealized IC markup back into 1395"
        );
        assert_eq!(p2.income_statement.statement.cogs, dec("-100.00"));
        assert_eq!(p2.income_statement.statement.net_income, dec("100.00"));
        assert_eq!(p2.balance_sheet.prior_unclosed_net_income, dec("-100.00"));

        // Period 3 rollforward while returned goods remain on hand keeps 1395=-50.00 and balanced BS.
        let p3 = engine
            .consolidate_group(
                &store,
                &[us01, us02],
                Currency::USD,
                &fx,
                d(2026, 3, 1),
                d(2026, 3, 31),
            )
            .unwrap();
        assert!(p3.balance_sheet.is_balanced);
        assert_eq!(
            p3.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            Some(dec("-50.00"))
        );
        assert_eq!(p3.balance_sheet.prior_unclosed_net_income, Decimal::ZERO);
    }
}

#[test]
fn rt1_p5_p1_01_ic_sto_component_consumed_in_manufacturing_wo_releases_1395() {
    let admin = Actor::system_admin("admin");
    let engine = FinanceEngine::new("rt1-p5-p1-01");
    let us01 = CompanyCode::new("US01");
    let us02 = CompanyCode::new("US02");
    let fx = FxTable::new();
    let part_raw = PartId::new("PART-RAW");
    let part_fg = PartId::new("PART-FG");

    let post_je = |store: &InMemoryEventStore,
                   id: &str,
                   reference: &str,
                   co: &CompanyCode,
                   dt: NaiveDate,
                   lines: Vec<JournalLine>| {
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: reference.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    // (A) Direct WO transformation: US01->US02 IC STO PART-RAW ($100->$150) -> 261 (WO-1) -> 101-WO (PART-FG) -> 601.
    {
        let store = InMemoryEventStore::new();
        post_je(
            &store,
            "US01-RAW-SEED",
            "SEED",
            &us01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            &store,
            "US01-STO-RAW",
            "STO-1",
            &us01,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        post_je(
            &store,
            "US02-STO-RAW",
            "STO-1",
            &us02,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("150.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("150.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        // 261: Issue PART-RAW into WO-1 WIP (1310).
        post_je(
            &store,
            "US02-WO1-261",
            "WO-1",
            &us02,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INVENTORY_WIP, dec("150.00"), Currency::USD, "WO issue 261 WO-1")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("150.00"), Currency::USD, "Inventory issue 261 WO-1")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );

        // While sitting in 1310 WIP, IC markup ($50) must still be deferred in 1395!
        let in_wip = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 12),
            )
            .unwrap();
        assert!(in_wip.balance_sheet.is_balanced);
        assert_eq!(
            in_wip
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            Some(dec("-50.00"))
        );

        // 101-WO: Complete PART-FG from WO-1 WIP into 1320 FG ($150).
        post_je(
            &store,
            "US02-WO1-101",
            "WO-1",
            &us02,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "WO receipt 101-WO WO-1")
                    .with_part(Some(part_fg.clone()), None),
                JournalLine::credit(accounts::INVENTORY_WIP, dec("150.00"), Currency::USD, "WIP absorption WO-1")
                    .with_part(Some(part_fg.clone()), None),
            ],
        );

        // While PART-FG is still unsold in 1320, IC markup ($50) must stay deferred in 1395!
        let in_fg = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 18),
            )
            .unwrap();
        assert!(in_fg.balance_sheet.is_balanced);
        assert_eq!(
            in_fg
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            Some(dec("-50.00"))
        );

        // 601: Sell PART-FG externally ($150 local COGS -> expected $100 consolidated COGS, 1395=0.00!).
        post_je(
            &store,
            "US02-FG-601",
            "SO-1",
            &us02,
            d(2026, 1, 20),
            vec![
                JournalLine::debit(accounts::COGS, dec("150.00"), Currency::USD, "601 cogs")
                    .with_part(Some(part_fg.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "601 ship")
                    .with_part(Some(part_fg.clone()), None),
            ],
        );

        let sold = engine
            .consolidate_group(
                &store,
                &[us01.clone(), us02.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(sold.balance_sheet.is_balanced);
        assert_eq!(sold.balance_sheet.balance_difference, Decimal::ZERO);
        for inv_acct in [
            accounts::INVENTORY_RAW,
            accounts::INVENTORY_WIP,
            accounts::INVENTORY_FG,
            accounts::INTERCOMPANY_IN_TRANSIT,
            accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
        ] {
            assert_eq!(
                sold.balance_sheet.assets.get(&AccountCode::from(inv_acct)).copied(),
                None,
                "account {inv_acct} must be 0.00 after FG external sale"
            );
        }
        assert_eq!(sold.income_statement.statement.cogs, dec("100.00"));
        assert_eq!(sold.income_statement.statement.net_income, dec("-100.00"));
    }

    // (B) Blended WIP pool ($150 IC raw + $150 labor) with 50% WIP scrap (5120) and 50% FG completion + sale:
    // releases 50% ($25) of IC markup into 5120 scrap and 50% ($25) into 5000 COGS, clearing 1395 to 0.00!
    {
        let store = InMemoryEventStore::new();
        post_je(
            &store,
            "S-SEED-B",
            "SEED",
            &us01,
            d(2026, 1, 1),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            &store,
            "S-STO-B",
            "STO-2",
            &us01,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::USD, "ar")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::USD, "rev")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us02.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        post_je(
            &store,
            "B-STO-B",
            "STO-2",
            &us02,
            d(2026, 1, 5),
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("150.00"), Currency::USD, "recv")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("150.00"), Currency::USD, "ap")
                    .with_partner(Some(us01.clone())),
            ],
        );
        post_je(
            &store,
            "B-WO2-261",
            "WO-2",
            &us02,
            d(2026, 1, 10),
            vec![
                JournalLine::debit(accounts::INVENTORY_WIP, dec("150.00"), Currency::USD, "WO issue 261 WO-2")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("150.00"), Currency::USD, "Inventory issue 261 WO-2")
                    .with_part(Some(part_raw), None),
            ],
        );
        post_je(
            &store,
            "B-WO2-LAB",
            "WO-2",
            &us02,
            d(2026, 1, 11),
            vec![
                JournalLine::debit(accounts::INVENTORY_WIP, dec("150.00"), Currency::USD, "Direct labor applied op 10 on WO-2"),
                JournalLine::credit(accounts::DIRECT_LABOR_APPLIED, dec("150.00"), Currency::USD, "labor"),
            ],
        );
        post_je(
            &store,
            "B-WO2-SCRAP",
            "WO-2",
            &us02,
            d(2026, 1, 12),
            vec![
                JournalLine::debit(accounts::SCRAP_CYCLE_VARIANCE, dec("150.00"), Currency::USD, "WIP scrap"),
                JournalLine::credit(accounts::INVENTORY_WIP, dec("150.00"), Currency::USD, "Scrap relieved from WIP op 10 on WO-2"),
            ],
        );
        post_je(
            &store,
            "B-WO2-101",
            "WO-2",
            &us02,
            d(2026, 1, 15),
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "WO receipt 101-WO WO-2")
                    .with_part(Some(part_fg.clone()), None),
                JournalLine::credit(accounts::INVENTORY_WIP, dec("150.00"), Currency::USD, "WIP absorption WO-2")
                    .with_part(Some(part_fg.clone()), None),
            ],
        );
        post_je(
            &store,
            "B-WO2-601",
            "SO-2",
            &us02,
            d(2026, 1, 20),
            vec![
                JournalLine::debit(accounts::COGS, dec("150.00"), Currency::USD, "601 cogs")
                    .with_part(Some(part_fg.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("150.00"), Currency::USD, "601 ship")
                    .with_part(Some(part_fg), None),
            ],
        );

        let rep = engine
            .consolidate_group(
                &store,
                &[us01, us02],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(rep.balance_sheet.is_balanced);
        assert_eq!(rep.balance_sheet.balance_difference, Decimal::ZERO);
        assert_eq!(
            rep.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied(),
            None
        );
        assert_eq!(rep.income_statement.statement.cogs, dec("125.00"));
        assert_eq!(rep.income_statement.statement.scrap_cycle_variance, dec("125.00"));
    }
}

#[test]
fn rt1_p5_p1_03_checked_decimal_arithmetic_no_panic_on_overflow() {
    let admin = Actor::system_admin("admin");
    let engine = FinanceEngine::new("rt1-p5-p1-03");
    let us01 = CompanyCode::new("US01");

    // 1. period_average_fx_rate with huge rate over NaiveDate::MIN..=NaiveDate::MAX must return Err, never panic.
    {
        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, Decimal::MAX, NaiveDate::MIN, "EXTREME")
            .unwrap();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            bomcad_finance::period_average_fx_rate(
                &fx,
                Currency::EUR,
                Currency::USD,
                NaiveDate::MIN,
                NaiveDate::MAX,
            )
        }));
        assert!(res.is_ok(), "period_average_fx_rate must not panic on Decimal::MAX overflow");
        assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));
    }

    // 2. revalue_foreign_balances with overflowing closing_rate * open_amount must return Err, never panic.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-BIG-FX",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.00"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000000000000000000000"), // 1e21
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1000000000000"), d(2026, 1, 31), "BIG")
            .unwrap();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
        }));
        assert!(res.is_ok(), "revalue_foreign_balances must not panic on overflow");
        assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));
    }

    // 3. subledger validate_invoice, functional_invoice_amounts, post_ap_payment, post_ar_receipt overflow -> Err.
    {
        let store = InMemoryEventStore::new();
        let mut inv_sum_of = make_invoice(
            "AP-OF-SUM",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::USD,
            Decimal::ONE,
            party("Vend", "V1", "US"),
            party("US Co", "U1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        inv_sum_of.subtotal = Decimal::MAX;
        inv_sum_of.tax_total = Decimal::ONE;
        inv_sum_of.grand_total = Decimal::MAX;
        let r_sum = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.post_ap_invoice(&store, &admin, &inv_sum_of, Currency::USD, None)
        }));
        assert!(r_sum.is_ok());
        assert!(matches!(r_sum.unwrap(), Err(ErpError::Validation(_))));

        let mut inv_fx_of = make_invoice(
            "AR-OF-FX",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("2.00"),
            party("US Co", "U1", "US"),
            party("Cust", "C1", "DE"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        inv_fx_of.subtotal = Decimal::MAX;
        inv_fx_of.grand_total = Decimal::MAX;
        let r_fx = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.post_ar_invoice(&store, &admin, &inv_fx_of, Currency::USD, None)
        }));
        assert!(r_fx.is_ok());
        assert!(matches!(r_fx.unwrap(), Err(ErpError::Validation(_))));

        // Settlement overflow on AP payment and AR receipt.
        let ap_big = make_invoice(
            "AP-SET-OF",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.00"),
            party("Vend", "V1", "DE"),
            party("US Co", "U1", "US"),
            dec("1000000000000000000000"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &ap_big, Currency::USD, None).unwrap();
        let r_pay = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-OF".into(),
                    company: us01.clone(),
                    invoice_id: "AP-SET-OF".into(),
                    payment_date: d(2026, 1, 15),
                    amount: dec("1000000000000000000000"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1000000000000"),
                    cash_account: None,
                    reference: "OF".into(),
                },
            )
        }));
        assert!(r_pay.is_ok());
        assert!(matches!(r_pay.unwrap(), Err(ErpError::Validation(_))));

        let ar_big = make_invoice(
            "AR-SET-OF",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.00"),
            party("US Co", "U1", "US"),
            party("Cust", "C1", "DE"),
            dec("1000000000000000000000"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &ar_big, Currency::USD, None).unwrap();
        let r_rec = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-OF".into(),
                    company: us01.clone(),
                    invoice_id: "AR-SET-OF".into(),
                    receipt_date: d(2026, 1, 15),
                    amount: dec("1000000000000000000000"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1000000000000"),
                    cash_account: None,
                    reference: "OF".into(),
                },
            )
        }));
        assert!(r_rec.is_ok());
        assert!(matches!(r_rec.unwrap(), Err(ErpError::Validation(_))));
    }

    // 4. costing rollup_standard_cost and post_standard_cost_revaluation overflow -> Err, never panic.
    {
        let mut catalog = CostingCatalog::new();
        catalog.insert(PartCostInput::manufactured(
            "OVERFLOW-ASM",
            Currency::USD,
            Decimal::ONE,
            vec![],
            vec![RoutingStep {
                operation_no: 10,
                work_center: "WC-1".into(),
                cost_center: None,
                setup_hours: Decimal::ZERO,
                run_hours_per_unit: dec("1000000000000000"),
                labor_rate_per_hour: dec("1000000000000000"),
                machine_hours_per_unit: Decimal::ZERO,
                machine_overhead_rate_per_hour: Decimal::ZERO,
                subcontract_cost_per_unit: Decimal::ZERO,
            }],
        ));
        let r_roll = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rollup_standard_cost(&catalog, &PartId::new("OVERFLOW-ASM"), d(2026, 1, 1))
        }));
        assert!(r_roll.is_ok());
        assert!(matches!(r_roll.unwrap(), Err(ErpError::Validation(_))));

        let store = InMemoryEventStore::new();
        let r_reval = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.post_standard_cost_revaluation(
                &store,
                &admin,
                &StandardCostRevaluationRequest {
                    revaluation_id: "STD-OF-1".into(),
                    company: us01.clone(),
                    part_id: PartId::new("OVERFLOW-ASM"),
                    posting_date: d(2026, 1, 15),
                    currency: Currency::USD,
                    on_hand_qty: Decimal::MAX,
                    old_standard_cost: Decimal::ONE,
                    new_standard_cost: dec("10.00"),
                    inventory_account: AccountCode::from(accounts::INVENTORY_FG),
                    variance_account: None,
                    wbs: None,
                    cost_center: None,
                },
            )
        }));
        assert!(r_reval.is_ok());
        assert!(matches!(r_reval.unwrap(), Err(ErpError::Validation(_))));
    }
}

#[test]
fn rt1_p6_p0_01_temporal_reversal_paradox_blocked_in_ar_ap_cn_and_invoice_reversal() {
    let engine = FinanceEngine::new("finance-rt1-p6-01");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");
    let seller = party("US01 Corp", "US-111", "US");
    let customer = party("Acme Customer", "US-222", "US");
    let vendor = party("Beta Vendor", "US-333", "US");

    // (1A) AR temporal settlement paradox: INV-1 ($100 Jan 10) -> REC-1 ($100 Jan 20) ->
    // reverse REC-1 on Feb 10 -> backdated REC-2 ($100) on Jan 25 or Jan 15 MUST be rejected.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::USD,
            Decimal::ONE,
            seller.clone(),
            customer.clone(),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine
            .post_ar_invoice(&store, &admin, &inv, Currency::USD, None)
            .unwrap();
        let rec1 = engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-1".into(),
                    company: us01.clone(),
                    invoice_id: "INV-1".into(),
                    receipt_date: d(2026, 1, 20),
                    amount: dec("100.00"),
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    cash_account: None,
                    reference: "REC-1".into(),
                },
            )
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &rec1.journal.entry.id, d(2026, 2, 10))
            .unwrap();

        for bad_date in [d(2026, 1, 25), d(2026, 1, 15)] {
            let err = engine
                .post_ar_receipt(
                    &store,
                    &admin,
                    &ArReceiptRequest {
                        receipt_id: format!("REC-BAD-{bad_date}"),
                        company: us01.clone(),
                        invoice_id: "INV-1".into(),
                        receipt_date: bad_date,
                        amount: dec("100.00"),
                        currency: Currency::USD,
                        fx_rate_to_functional: Decimal::ONE,
                        cash_account: None,
                        reference: format!("REC-BAD-{bad_date}"),
                    },
                )
                .unwrap_err();
            assert!(
                matches!(err, ErpError::Validation(_)),
                "AR receipt backdated to {bad_date} before Feb 10 reversal must be rejected, got {err:?}"
            );
        }

        // GL 1200 and AR aging both report exact 0.00 as of Jan 31.
        let tb_jan = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
        let gl_ar_jan = tb_jan
            .lines
            .iter()
            .find(|l| l.account.as_str() == accounts::ACCOUNTS_RECEIVABLE)
            .map(|l| l.net_debit - l.net_credit)
            .unwrap_or(Decimal::ZERO);
        let aging_jan = engine.ar_aging_report(&store, &us01, d(2026, 1, 31)).unwrap();
        assert_eq!(gl_ar_jan, Decimal::ZERO);
        assert_eq!(aging_jan.total, Decimal::ZERO);

        // Posting REC-2 on or after Feb 10 (the reversal date) succeeds cleanly.
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-2".into(),
                    company: us01.clone(),
                    invoice_id: "INV-1".into(),
                    receipt_date: d(2026, 2, 10),
                    amount: dec("100.00"),
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    cash_account: None,
                    reference: "REC-1".into(),
                },
            )
            .unwrap();
    }

    // (1B) AR invoice reversal paradox: reverse_journal("AR-INV-INV-1", 2026-01-15 / 2026-01-25)
    // MUST be rejected while REC-1's reversal isn't effective until Feb 10; Feb 10 succeeds.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-1B",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::USD,
            Decimal::ONE,
            seller.clone(),
            customer.clone(),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let inv_post = engine
            .post_ar_invoice(&store, &admin, &inv, Currency::USD, None)
            .unwrap();
        let rec1 = engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-1B".into(),
                    company: us01.clone(),
                    invoice_id: "INV-1B".into(),
                    receipt_date: d(2026, 1, 20),
                    amount: dec("100.00"),
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    cash_account: None,
                    reference: "REC-1".into(),
                },
            )
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &rec1.journal.entry.id, d(2026, 2, 10))
            .unwrap();

        for bad_date in [d(2026, 1, 15), d(2026, 1, 25), d(2026, 2, 9)] {
            let err = engine
                .reverse_journal_for_company(&store, &admin, &us01, &inv_post.journal.entry.id, bad_date)
                .unwrap_err();
            assert!(
                matches!(err, ErpError::Validation(_)),
                "reversing AR invoice on {bad_date} before settlement reversal on Feb 10 must be rejected, got {err:?}"
            );
        }
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &inv_post.journal.entry.id, d(2026, 2, 10))
            .unwrap();
    }

    // (1C) AP temporal payment paradox + credit-note application temporal paradox.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AP-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::USD,
            Decimal::ONE,
            vendor.clone(),
            seller.clone(),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine
            .post_ap_invoice(&store, &admin, &inv, Currency::USD, None)
            .unwrap();
        let pay1 = engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-1".into(),
                    company: us01.clone(),
                    invoice_id: "AP-1".into(),
                    payment_date: d(2026, 1, 20),
                    amount: dec("100.00"),
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    cash_account: None,
                    reference: "REC-1".into(),
                },
            )
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &pay1.journal.entry.id, d(2026, 2, 10))
            .unwrap();

        let err_pay = engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-2".into(),
                    company: us01.clone(),
                    invoice_id: "AP-1".into(),
                    payment_date: d(2026, 1, 25),
                    amount: dec("100.00"),
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    cash_account: None,
                    reference: "REC-1".into(),
                },
            )
            .unwrap_err();
        assert!(matches!(err_pay, ErpError::Validation(_)));

        // Credit note posted Jan 12 cannot be applied on Jan 25 while PAY-1 is active until Feb 10.
        let cn = make_invoice(
            "AP-CN-1",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 12),
            d(2026, 2, 12),
            Currency::USD,
            Decimal::ONE,
            vendor.clone(),
            seller.clone(),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine
            .post_ap_invoice(&store, &admin, &cn, Currency::USD, None)
            .unwrap();
        let err_cn = engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ap,
                &us01,
                "AP-CN-1",
                "AP-1",
                dec("100.00"),
                d(2026, 1, 25),
            )
            .unwrap_err();
        assert!(matches!(err_cn, ErpError::Validation(_)));

        // Applying on Feb 10 succeeds cleanly.
        engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ap,
                &us01,
                "AP-CN-1",
                "AP-1",
                dec("100.00"),
                d(2026, 2, 10),
            )
            .unwrap();
    }

    // Sticky PeriodStatus::Closed: raw period.opened appended after period.closed cannot reopen it.
    {
        let store = InMemoryEventStore::new();
        let p = FiscalPeriod::new(2026, 1).unwrap();
        engine.close_period(&store, &admin, &us01, p).unwrap();
        assert_eq!(engine.period_status(&store, &us01, p).unwrap(), PeriodStatus::Closed);
        let raw_reopen = bomcad_erp_core::EventEnvelope::new(
            us01.clone(),
            None,
            "rogue",
            "rogue",
            "period",
            p.key(),
            "period.opened",
            serde_json::json!({}),
        );
        store.append(&[raw_reopen]).unwrap();
        assert_eq!(engine.period_status(&store, &us01, p).unwrap(), PeriodStatus::Closed);
    }
}

#[test]
fn rt1_p6_p1_01_consolidation_mr21_zero_writedown_and_261_5110_usage_variance_release_1395() {
    let engine = FinanceEngine::new("finance-rt1-p6-p1-01");
    let admin = Actor::system_admin("admin");
    let de01 = CompanyCode::new("DE01");
    let us01 = CompanyCode::new("US01");
    let part = PartId::new("STD-PART-1");
    let fg_part = PartId::new("FG-PART-1");
    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::USD, Decimal::ONE, d(2026, 1, 1), "test")
        .unwrap();

    let seed_sto = |store: &InMemoryEventStore| {
        // DE01 initial inventory $100 (DR 1300 / CR 3000)
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: "DE-SEED".into(),
                    company: de01.clone(),
                    posting_date: d(2026, 1, 5),
                    document_date: d(2026, 1, 5),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "SEED".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "Seed stock")
                            .with_part(Some(part.clone()), None),
                        JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "Seed eq"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        // DE01 -> US01 physical IC STO: cost 100, transfer 120, IC profit 20.
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: "DE-STO".into(),
                    company: de01.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "STO-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("120.00"), Currency::USD, "IC AR")
                            .with_partner(Some(us01.clone())),
                        JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("120.00"), Currency::USD, "IC STO Rev")
                            .with_partner(Some(us01.clone()))
                            .with_part(Some(part.clone()), None),
                        JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "IC STO COGS")
                            .with_partner(Some(us01.clone()))
                            .with_part(Some(part.clone()), None),
                        JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "IC STO Relief")
                            .with_part(Some(part.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: "US-STO".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "STO-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INVENTORY_RAW, dec("120.00"), Currency::USD, "STO Receipt")
                            .with_partner(Some(de01.clone()))
                            .with_part(Some(part.clone()), None),
                        JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("120.00"), Currency::USD, "IC AP")
                            .with_partner(Some(de01.clone())),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    // Case (4A): MR21 write-down to standard cost 0 (DR 5110 120 / CR 1300 120) -> 1395 MUST be 0.
    {
        let store = InMemoryEventStore::new();
        seed_sto(&store);
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "US-MR21-ZERO".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 15),
                    document_date: d(2026, 1, 15),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "MR21-ZERO".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            accounts::MFG_USAGE_VARIANCE,
                            dec("120.00"),
                            Currency::USD,
                            "Std cost revaluation variance (unfavorable) STD-PART-1",
                        )
                        .with_part(Some(part.clone()), None),
                        JournalLine::credit(
                            accounts::INVENTORY_RAW,
                            dec("120.00"),
                            Currency::USD,
                            "Std cost write-down MR21 STD-PART-1 -> 0 (MR21-ZERO)",
                        )
                        .with_part(Some(part.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        let report = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(report.balance_sheet.is_balanced);
        assert_eq!(
            report
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INVENTORY_RAW))
                .copied()
                .unwrap_or(Decimal::ZERO),
            Decimal::ZERO
        );
        assert_eq!(
            report
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO),
            Decimal::ZERO,
            "MR21 write-down to zero must release 1395 completely"
        );
        assert_eq!(
            report
                .income_statement
                .statement
                .account_balances
                .get(&AccountCode::from(accounts::MFG_USAGE_VARIANCE))
                .copied()
                .unwrap_or(Decimal::ZERO),
            dec("100.00")
        );
    }

    // Case (4A-ii): 261 WO issue with planned_qty = 0 (DR 5110 120 / CR 1300 120) -> 1395 MUST be 0.
    {
        let store = InMemoryEventStore::new();
        seed_sto(&store);
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "US-261-ZERO-PLAN".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 15),
                    document_date: d(2026, 1, 15),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "WO-ZERO-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            accounts::MFG_USAGE_VARIANCE,
                            dec("120.00"),
                            Currency::USD,
                            "Mfg usage variance WO-ZERO-1",
                        )
                        .with_part(Some(part.clone()), None),
                        JournalLine::credit(
                            accounts::INVENTORY_RAW,
                            dec("120.00"),
                            Currency::USD,
                            "Inventory issue 261 WO-ZERO-1",
                        )
                        .with_part(Some(part.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        let report = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(report.balance_sheet.is_balanced);
        assert_eq!(
            report
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO),
            Decimal::ZERO,
            "261 issue with planned_qty=0 must pop FIFO and release 1395 to 5110"
        );
    }

    // Case (4A-iii): 261 WO issue with partial excess usage (DR 1310 72 + DR 5110 48 / CR 1300 120):
    // 40% (8.00) IC profit releases immediately to 5110, leaving 1395 = -12.00 matching 60% in WIP;
    // then 101-WO + 601 sale releases the remaining 12.00 to COGS 5000, leaving 1395 = 0.00.
    {
        let store = InMemoryEventStore::new();
        seed_sto(&store);
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "US-261-EXCESS".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 15),
                    document_date: d(2026, 1, 15),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "WO-EX-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            accounts::INVENTORY_WIP,
                            dec("72.00"),
                            Currency::USD,
                            "WO issue 261 WO-EX-1",
                        )
                        .with_part(Some(part.clone()), None),
                        JournalLine::debit(
                            accounts::MFG_USAGE_VARIANCE,
                            dec("48.00"),
                            Currency::USD,
                            "Mfg usage variance WO-EX-1",
                        )
                        .with_part(Some(part.clone()), None),
                        JournalLine::credit(
                            accounts::INVENTORY_RAW,
                            dec("120.00"),
                            Currency::USD,
                            "Inventory issue 261 WO-EX-1",
                        )
                        .with_part(Some(part.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        let mid = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 20),
            )
            .unwrap();
        assert!(mid.balance_sheet.is_balanced);
        assert_eq!(
            mid.balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO),
            dec("-12.00"),
            "40% excess usage in 5110 must release $8.00 of $20.00 IC profit immediately"
        );
        assert_eq!(
            mid.income_statement
                .statement
                .account_balances
                .get(&AccountCode::from(accounts::MFG_USAGE_VARIANCE))
                .copied()
                .unwrap_or(Decimal::ZERO),
            dec("40.00")
        );

        // Complete WO-EX-1 into FG and sell externally -> remaining $12.00 IC profit releases to 5000.
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "US-101-WO".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 22),
                    document_date: d(2026, 1, 22),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "WO-EX-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            accounts::INVENTORY_FG,
                            dec("72.00"),
                            Currency::USD,
                            "WO receipt 101-WO WO-EX-1",
                        )
                        .with_part(Some(fg_part.clone()), None),
                        JournalLine::credit(
                            accounts::INVENTORY_WIP,
                            dec("72.00"),
                            Currency::USD,
                            "WIP absorption WO-EX-1",
                        )
                        .with_part(Some(fg_part.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "US-601-EXT".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 25),
                    document_date: d(2026, 1, 25),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "SO-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::COGS, dec("72.00"), Currency::USD, "Sales delivery COGS 601 SO-1")
                            .with_part(Some(fg_part.clone()), None),
                        JournalLine::credit(accounts::INVENTORY_FG, dec("72.00"), Currency::USD, "Inventory delivery 601 SO-1")
                            .with_part(Some(fg_part.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        let final_rep = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(final_rep.balance_sheet.is_balanced);
        assert_eq!(
            final_rep
                .balance_sheet
                .assets
                .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
                .copied()
                .unwrap_or(Decimal::ZERO),
            Decimal::ZERO
        );
        assert_eq!(
            final_rep
                .income_statement
                .statement
                .account_balances
                .get(&AccountCode::from(accounts::COGS))
                .copied()
                .unwrap_or(Decimal::ZERO),
            dec("60.00")
        );
    }
}

#[test]
fn rt1_p6_p1_02_ias21_cross_period_reversal_standalone_601_and_ic_ar_zero_1395() {
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("finance-rt1-p6-p1-02");
    let admin = Actor::system_admin("admin");
    let de01 = CompanyCode::new("DE01");
    let us01 = CompanyCode::new("US01");
    let part = PartId::new("FG-STANDALONE-1");

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 1), "test")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "test")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 2, 1), "test")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.30"), d(2026, 2, 28), "test")
        .unwrap();

    // DE01 initial FG inventory = 100 EUR (DR 1320 / CR 3000) on Jan 10 (rate 1.10).
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-INIT".into(),
                company: de01.clone(),
                posting_date: d(2026, 1, 10),
                document_date: d(2026, 1, 10),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "INIT".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INVENTORY_FG, dec("100.00"), Currency::EUR, "Init FG")
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::EUR, "Init Eq"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    // Period 1 (Jan 15, EUR/USD = 1.10): Two-JE standalone IC sale flow:
    // JE 1: DE01 standalone SalesDelivery 601 (DR 5055 100 EUR / CR 1320 100 EUR)
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-601".into(),
                company: de01.clone(),
                posting_date: d(2026, 1, 15),
                document_date: d(2026, 1, 15),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "SO-IC-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(
                        accounts::INTERCOMPANY_SELLER_COGS,
                        dec("100.00"),
                        Currency::EUR,
                        "Sales delivery COGS 601 SO-IC-1",
                    )
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                    JournalLine::credit(
                        accounts::INVENTORY_FG,
                        dec("100.00"),
                        Currency::EUR,
                        "Inventory delivery 601 SO-IC-1",
                    )
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part.clone()), None),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();
    // JE 2: DE01 separate IC AR Invoice (DR 1250 150 EUR / CR 4050 150 EUR, IC profit = 50 EUR)
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-AR".into(),
                company: de01.clone(),
                posting_date: d(2026, 1, 15),
                document_date: d(2026, 1, 15),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "IC-INV-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("150.00"), Currency::EUR, "IC AR")
                        .with_partner(Some(us01.clone())),
                    JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("150.00"), Currency::EUR, "IC Rev")
                        .with_partner(Some(us01.clone())),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();
    // JE 3: US01 Buyer capitalizes inventory (DR 1320 165 USD / CR 2300 165 USD)
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "US-GR".into(),
                company: us01.clone(),
                posting_date: d(2026, 1, 15),
                document_date: d(2026, 1, 15),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "PO-IC-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::INVENTORY_FG, dec("165.00"), Currency::USD, "IC GR")
                        .with_partner(Some(de01.clone()))
                        .with_part(Some(part.clone()), None),
                    JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("165.00"), Currency::USD, "IC AP")
                        .with_partner(Some(de01.clone())),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    // Period 2 (Feb 10): Reverse all three JEs across periods.
    engine
        .reverse_journal_for_company(&store, &admin, &de01, "DE-601", d(2026, 2, 10))
        .unwrap();
    engine
        .reverse_journal_for_company(&store, &admin, &de01, "DE-AR", d(2026, 2, 10))
        .unwrap();
    engine
        .reverse_journal_for_company(&store, &admin, &us01, "US-GR", d(2026, 2, 10))
        .unwrap();

    let p2 = engine
        .consolidate_group(
            &store,
            &[de01, us01],
            Currency::USD,
            &fx,
            d(2026, 2, 1),
            d(2026, 2, 28),
        )
        .unwrap();
    assert!(p2.balance_sheet.is_balanced);
    assert!(p2.unmatched_intercompany.is_empty());
    assert_eq!(
        p2.balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INVENTORY_FG))
            .copied()
            .unwrap_or(Decimal::ZERO),
        dec("130.00"),
        "DE01 100 EUR FG @ closing 1.30 = 130.00 USD"
    );
    assert_eq!(
        p2.balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO),
        Decimal::ZERO,
        "fully reversed standalone 601 + IC AR must leave 1395 == 0.00, not phantom -5.00"
    );
    assert_eq!(p2.balance_sheet.prior_unclosed_net_income, Decimal::ZERO);
    assert_eq!(p2.balance_sheet.current_period_net_income, Decimal::ZERO);
    assert_eq!(p2.balance_sheet.cta_total, dec("20.00"));
}

// ============================================================================
// Wave 8 Pass 7 Permanent Regression Tests (RT1-P7-P0-01, RT1-P7-P1-01)
// ============================================================================

#[test]
fn rt1_p7_p0_01_fx_revaluation_temporal_reversal_paradox_guards() {
    let engine = FinanceEngine::new("finance-rt1-p7-p0-01");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Case A1 (AP): FX revaluation reversal on Feb 6 before later-dated PAY-1 reversal (Mar 10)
    // MUST fail, preserving GL 2100 == 0, GL 6110 == 0, and ap_aging == 0 as of Feb 28.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AP-P7-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("EU Vendor", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap();
        let reval_je = reval.revaluation_journal.as_ref().unwrap().entry.id.clone();

        let pay = engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-P7-1".into(),
                    company: us01.clone(),
                    invoice_id: "AP-P7-1".into(),
                    payment_date: d(2026, 2, 5),
                    amount: dec("100.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .unwrap();

        engine
            .reverse_journal_for_company(&store, &admin, &us01, &pay.journal.entry.id, d(2026, 3, 10))
            .unwrap();

        // Attempting to reverse FX-REVAL on Feb 6 (while PAY-1 is still active through Mar 9) MUST fail.
        let err = engine
            .reverse_journal_for_company(&store, &admin, &us01, &reval_je, d(2026, 2, 6))
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert!(tb_feb.is_balanced);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ap_aging_report(&store, &us01, d(2026, 2, 28)).unwrap().total, Decimal::ZERO);

        // Reversing FX-REVAL on Mar 10 (on/after PAY-1 reversal) MUST succeed and reconcile on Mar 31.
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &reval_je, d(2026, 3, 10))
            .unwrap();
        let tb_mar = engine.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
        assert!(tb_mar.is_balanced);
        assert_eq!(tb_mar.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), dec("-110.00"));
        assert_eq!(tb_mar.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ap_aging_report(&store, &us01, d(2026, 3, 31)).unwrap().total, dec("110.00"));
    }

    // Case A2 (AR): Same temporal reversal paradox for AR receipt reversed on Mar 10.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-P7-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap();
        let reval_je = reval.revaluation_journal.as_ref().unwrap().entry.id.clone();

        let rcpt = engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "RCPT-P7-1".into(),
                    company: us01.clone(),
                    invoice_id: "AR-P7-1".into(),
                    receipt_date: d(2026, 2, 5),
                    amount: dec("100.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .unwrap();

        engine
            .reverse_journal_for_company(&store, &admin, &us01, &rcpt.journal.entry.id, d(2026, 3, 10))
            .unwrap();

        let err = engine
            .reverse_journal_for_company(&store, &admin, &us01, &reval_je, d(2026, 2, 6))
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ar_aging_report(&store, &us01, d(2026, 2, 28)).unwrap().total, Decimal::ZERO);
    }

    // Case A3 (CN application + chained FX reval): both must block FX reversal dated before their reversal date.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-CN-P7",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let cn = make_invoice(
            "CN-P7",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 12),
            d(2026, 1, 12),
            Currency::EUR,
            dec("1.15"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap();
        let reval_je = reval.revaluation_journal.as_ref().unwrap().entry.id.clone();

        let _cn_app = engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ar,
                &us01,
                "CN-P7",
                "AR-CN-P7",
                dec("100.00"),
                d(2026, 2, 5),
            )
            .unwrap();
        let cn_events = store
            .query(&bomcad_erp_core::EventFilter {
                company: Some(us01.clone()),
                event_type: Some("ar.credit_note_applied".into()),
                ..Default::default()
            })
            .unwrap();
        let cn_je = cn_events
            .last()
            .unwrap()
            .payload["journal_entry_id"]
            .as_str()
            .unwrap()
            .to_string();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &cn_je, d(2026, 3, 10))
            .unwrap();

        let err = engine
            .reverse_journal_for_company(&store, &admin, &us01, &reval_je, d(2026, 2, 6))
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }

    // Case A4 (Chained FX revaluations): reversing Jan reval before Feb reval's reversal date MUST fail.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AP-CHAIN-P7",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 3, 10),
            Currency::EUR,
            dec("1.10"),
            party("EU Vendor", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.25"), d(2026, 2, 28), "ECB")
            .unwrap();
        let r1 = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap();
        let r2 = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx, false)
            .unwrap();
        let r1_je = r1.revaluation_journal.as_ref().unwrap().entry.id.clone();
        let r2_je = r2.revaluation_journal.as_ref().unwrap().entry.id.clone();

        engine
            .reverse_journal_for_company(&store, &admin, &us01, &r2_je, d(2026, 3, 10))
            .unwrap();
        let err = engine
            .reverse_journal_for_company(&store, &admin, &us01, &r1_je, d(2026, 3, 5))
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        // Reversing r1 on Mar 10 (after/on r2's reversal) succeeds and restores carrying balance to 110.
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &r1_je, d(2026, 3, 10))
            .unwrap();
        let tb_mar = engine.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
        assert_eq!(tb_mar.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), dec("-110.00"));
        assert_eq!(tb_mar.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }

    // Case B1 (Ghost FX reval via non-reversing reval after a settlement reversed strictly later):
    // MUST fail, keeping GL 2100 == 0, GL 6110 == 0, and ap_aging == 0 as of Feb 28.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AP-GHOST-P7",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("EU Vendor", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        let pay = engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-GHOST-P7".into(),
                    company: us01.clone(),
                    invoice_id: "AP-GHOST-P7".into(),
                    payment_date: d(2026, 2, 5),
                    amount: dec("100.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &pay.journal.entry.id, d(2026, 3, 10))
            .unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let err = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ap_aging_report(&store, &us01, d(2026, 2, 28)).unwrap().total, Decimal::ZERO);
    }

    // Case B2 (Ghost FX reval after later-reversed CN application and after later auto-reversed FX reval).
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-GHOST-CN",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let cn = make_invoice(
            "CN-GHOST",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 12),
            d(2026, 1, 12),
            Currency::EUR,
            dec("1.15"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();

        let _cn_app = engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ar,
                &us01,
                "CN-GHOST",
                "AR-GHOST-CN",
                dec("100.00"),
                d(2026, 2, 5),
            )
            .unwrap();
        let cn_events = store
            .query(&bomcad_erp_core::EventFilter {
                company: Some(us01.clone()),
                event_type: Some("ar.credit_note_applied".into()),
                ..Default::default()
            })
            .unwrap();
        let cn_je = cn_events
            .last()
            .unwrap()
            .payload["journal_entry_id"]
            .as_str()
            .unwrap()
            .to_string();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &cn_je, d(2026, 3, 10))
            .unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let err = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }

    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AP-LATER-REV",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 3, 10),
            Currency::EUR,
            dec("1.10"),
            party("EU Vendor", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.25"), d(2026, 2, 28), "ECB")
            .unwrap();
        // Post Feb 28 auto-reversing reval (reversed on Mar 1, so active on Feb 28).
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx, true)
            .unwrap();
        // Retroactive Jan 31 non-reversing reval MUST be rejected because Feb 28 reval had an active window.
        let err = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, false)
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));
    }
}

#[test]
fn rt1_p7_p1_01_same_day_period_end_partial_settlement_and_cn_allow_fx_revaluation() {
    let engine = FinanceEngine::new("finance-rt1-p7-p1-01");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // AP same-day partial payment on period_end works with BOTH auto_reverse=false and auto_reverse=true.
    for auto_reverse in [false, true] {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AP-SAMEDAY-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("EU Vendor", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-PART-1".into(),
                    company: us01.clone(),
                    invoice_id: "AP-SAMEDAY-1".into(),
                    payment_date: d(2026, 1, 31),
                    amount: dec("400.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.15"),
                    cash_account: None,
                    reference: "WIRE-1".into(),
                },
            )
            .unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, auto_reverse)
            .unwrap();
        // Remaining 600 EUR @ 1.10 = 660 USD -> @ 1.20 = 720 USD => balance_delta = +60 (AP loss -60).
        assert_eq!(reval.net_unrealized_gain_loss, dec("-60.00"));
        assert_eq!(reval.reversal_journal.is_some(), auto_reverse);

        let tb_jan = engine.trial_balance(&store, &us01, d(2026, 1, 31)).unwrap();
        assert_eq!(tb_jan.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), dec("-720.00"));
        assert_eq!(tb_jan.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), dec("60.00"));

        // Another same-day payment on period_end AFTER revaluation must remain blocked.
        let blocked = engine.post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-BLOCKED".into(),
                company: us01.clone(),
                invoice_id: "AP-SAMEDAY-1".into(),
                payment_date: d(2026, 1, 31),
                amount: dec("100.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.20"),
                cash_account: None,
                reference: "WIRE-BLK".into(),
            },
        );
        assert!(matches!(blocked, Err(ErpError::Validation(_))));

        // Final payment in Feb clears GL 2100 and GL 6110 to exact 0.00.
        engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-FINAL".into(),
                    company: us01.clone(),
                    invoice_id: "AP-SAMEDAY-1".into(),
                    payment_date: d(2026, 2, 15),
                    amount: dec("600.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.25"),
                    cash_account: None,
                    reference: "WIRE-2".into(),
                },
            )
            .unwrap();

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert!(tb_feb.is_balanced);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ap_aging_report(&store, &us01, d(2026, 2, 28)).unwrap().total, Decimal::ZERO);
    }

    // AR same-day partial receipt & partial CN application on period_end also work with both modes.
    for auto_reverse in [false, true] {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "AR-SAMEDAY-1",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let cn = make_invoice(
            "AR-CN-SAMEDAY",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 15),
            d(2026, 1, 15),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("200.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();

        engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ar,
                &us01,
                "AR-CN-SAMEDAY",
                "AR-SAMEDAY-1",
                dec("200.00"),
                d(2026, 1, 31),
            )
            .unwrap();
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "RCPT-PART-1".into(),
                    company: us01.clone(),
                    invoice_id: "AR-SAMEDAY-1".into(),
                    receipt_date: d(2026, 1, 31),
                    amount: dec("300.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.15"),
                    cash_account: None,
                    reference: "WIRE-1".into(),
                },
            )
            .unwrap();

        let mut fx = FxTable::new();
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB")
            .unwrap();
        let reval = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx, auto_reverse)
            .unwrap();
        // Remaining 500 EUR @ 1.10 = 550 USD -> @ 1.20 = 600 USD => +50 gain.
        assert_eq!(reval.net_unrealized_gain_loss, dec("50.00"));

        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "RCPT-FINAL".into(),
                    company: us01.clone(),
                    invoice_id: "AR-SAMEDAY-1".into(),
                    receipt_date: d(2026, 2, 15),
                    amount: dec("500.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.25"),
                    cash_account: None,
                    reference: "WIRE-2".into(),
                },
            )
            .unwrap();

        let tb_feb = engine.trial_balance(&store, &us01, d(2026, 2, 28)).unwrap();
        assert!(tb_feb.is_balanced);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb_feb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ar_aging_report(&store, &us01, d(2026, 2, 28)).unwrap().total, Decimal::ZERO);
    }
}

#[test]
fn rt1_p8_p0_01_persisted_fx_reval_reversal_blocked_after_zero_delta_settlement_and_cn_apply() {
    let engine = FinanceEngine::new("finance-rt1-p8-p0-01");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // 1. AR Settlement after offsetting multi-period non-reversing FX revaluations (+100 / -100 -> delta_cleared = 0).
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-AR-P8",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 15),
            d(2026, 3, 15),
            Currency::EUR,
            dec("1.00"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let mut fx_jan = FxTable::new();
        fx_jan.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 31), "ECB").unwrap();
        let r_jan = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx_jan, false)
            .unwrap();
        assert_eq!(r_jan.net_unrealized_gain_loss, dec("100.00"));
        let je_jan = r_jan.revaluation_journal.as_ref().unwrap().entry.id.clone();

        let mut fx_feb = FxTable::new();
        fx_feb.add_rate(Currency::EUR, Currency::USD, dec("1.00"), d(2026, 2, 28), "ECB").unwrap();
        let r_feb = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx_feb, false)
            .unwrap();
        assert_eq!(r_feb.net_unrealized_gain_loss, dec("-100.00"));
        let je_feb = r_feb.revaluation_journal.as_ref().unwrap().entry.id.clone();

        // Full AR receipt on Mar 5 with active_revaluation_deltas = +100 + (-100) = 0.
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "AR-REC-P8".into(),
                    company: us01.clone(),
                    invoice_id: "INV-AR-P8".into(),
                    receipt_date: d(2026, 3, 5),
                    amount: dec("1000.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.00"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .unwrap();

        // Reversing the persisted Feb (or Jan) FX reval on or before Mar 5 MUST be rejected!
        for (je_id, rev_date) in [
            (&je_feb, d(2026, 2, 28)),
            (&je_feb, d(2026, 3, 5)),
            (&je_jan, d(2026, 2, 1)),
        ] {
            let err = engine
                .reverse_journal_for_company(&store, &admin, &us01, je_id, rev_date)
                .unwrap_err();
            assert!(
                matches!(err, ErpError::Validation(_)),
                "reversing persisted {je_id} on {rev_date} after settlement must fail, got {err:?}"
            );
        }

        let tb = engine.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ar_aging_report(&store, &us01, d(2026, 3, 31)).unwrap().total, Decimal::ZERO);
    }

    // 2. AP Settlement after offsetting multi-period non-reversing FX revaluations.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-AP-P8",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 15),
            d(2026, 3, 15),
            Currency::EUR,
            dec("1.00"),
            party("EU Vendor", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let mut fx_jan = FxTable::new();
        fx_jan.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 31), "ECB").unwrap();
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx_jan, false)
            .unwrap();

        let mut fx_feb = FxTable::new();
        fx_feb.add_rate(Currency::EUR, Currency::USD, dec("1.00"), d(2026, 2, 28), "ECB").unwrap();
        let r_feb = engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx_feb, false)
            .unwrap();
        let je_feb = r_feb.revaluation_journal.as_ref().unwrap().entry.id.clone();

        engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "AP-PAY-P8".into(),
                    company: us01.clone(),
                    invoice_id: "INV-AP-P8".into(),
                    payment_date: d(2026, 3, 5),
                    amount: dec("1000.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.00"),
                    cash_account: None,
                    reference: "WIRE".into(),
                },
            )
            .unwrap();

        for rev_date in [d(2026, 2, 28), d(2026, 3, 5)] {
            let err = engine
                .reverse_journal_for_company(&store, &admin, &us01, &je_feb, rev_date)
                .unwrap_err();
            assert!(
                matches!(err, ErpError::Validation(_)),
                "reversing persisted AP FX reval on {rev_date} must fail, got {err:?}"
            );
        }

        let tb = engine.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        assert_eq!(engine.ap_aging_report(&store, &us01, d(2026, 3, 31)).unwrap().total, Decimal::ZERO);
    }

    // 3. AR & AP Credit-Note applications (covering both target invoice AND credit note revalued)
    //    after offsetting multi-period non-reversing FX revaluations.
    for kind in [SubledgerKind::Ar, SubledgerKind::Ap] {
        // 3a: Target invoice revalued in Jan (+100) and Feb (-100); CN posted on Mar 1 (no reval) and applied Mar 5.
        {
            let store = InMemoryEventStore::new();
            let (seller, buyer) = match kind {
                SubledgerKind::Ar => (party("US Co", "U1", "US"), party("EU Cust", "DE1", "DE")),
                SubledgerKind::Ap => (party("EU Vendor", "DE1", "DE"), party("US Co", "U1", "US")),
            };
            let inv = make_invoice(
                "INV-CN-TGT",
                "US01",
                InvoiceKind::Standard,
                d(2026, 1, 15),
                d(2026, 3, 15),
                Currency::EUR,
                dec("1.00"),
                seller.clone(),
                buyer.clone(),
                dec("1000.00"),
                Decimal::ZERO,
                Decimal::ZERO,
                None,
                None,
            );
            let cn = make_invoice(
                "CN-LATE",
                "US01",
                InvoiceKind::CreditNote,
                d(2026, 3, 1),
                d(2026, 3, 1),
                Currency::EUR,
                dec("1.00"),
                seller,
                buyer,
                dec("1000.00"),
                Decimal::ZERO,
                Decimal::ZERO,
                None,
                None,
            );
            match kind {
                SubledgerKind::Ar => {
                    engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
                }
                SubledgerKind::Ap => {
                    engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
                }
            }

            let mut fx_jan = FxTable::new();
            fx_jan.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 31), "ECB").unwrap();
            engine
                .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx_jan, false)
                .unwrap();

            let mut fx_feb = FxTable::new();
            fx_feb.add_rate(Currency::EUR, Currency::USD, dec("1.00"), d(2026, 2, 28), "ECB").unwrap();
            let r_feb = engine
                .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx_feb, false)
                .unwrap();
            let je_feb = r_feb.revaluation_journal.as_ref().unwrap().entry.id.clone();

            match kind {
                SubledgerKind::Ar => {
                    engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();
                }
                SubledgerKind::Ap => {
                    engine.post_ap_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();
                }
            }
            engine
                .apply_credit_note(
                    &store,
                    &admin,
                    kind,
                    &us01,
                    "CN-LATE",
                    "INV-CN-TGT",
                    dec("1000.00"),
                    d(2026, 3, 5),
                )
                .unwrap();

            let err = engine
                .reverse_journal_for_company(&store, &admin, &us01, &je_feb, d(2026, 2, 28))
                .unwrap_err();
            assert!(
                matches!(err, ErpError::Validation(_)),
                "reversing persisted {kind:?} FX reval after target CN apply must fail, got {err:?}"
            );

            let tb = engine.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
            assert!(tb.is_balanced);
            let ctrl = match kind {
                SubledgerKind::Ar => accounts::ACCOUNTS_RECEIVABLE,
                SubledgerKind::Ap => accounts::ACCOUNTS_PAYABLE,
            };
            assert_eq!(tb.account_debit_minus_credit(ctrl), Decimal::ZERO);
            assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        }

        // 3b: Credit note itself revalued in Jan/Feb; target invoice posted Mar 1 and CN applied Mar 5.
        {
            let store = InMemoryEventStore::new();
            let (seller, buyer) = match kind {
                SubledgerKind::Ar => (party("US Co", "U1", "US"), party("EU Cust", "DE1", "DE")),
                SubledgerKind::Ap => (party("EU Vendor", "DE1", "DE"), party("US Co", "U1", "US")),
            };
            let cn = make_invoice(
                "CN-REVAL",
                "US01",
                InvoiceKind::CreditNote,
                d(2026, 1, 15),
                d(2026, 1, 15),
                Currency::EUR,
                dec("1.00"),
                seller.clone(),
                buyer.clone(),
                dec("1000.00"),
                Decimal::ZERO,
                Decimal::ZERO,
                None,
                None,
            );
            let inv = make_invoice(
                "INV-LATE",
                "US01",
                InvoiceKind::Standard,
                d(2026, 3, 1),
                d(2026, 4, 1),
                Currency::EUR,
                dec("1.00"),
                seller,
                buyer,
                dec("1000.00"),
                Decimal::ZERO,
                Decimal::ZERO,
                None,
                None,
            );
            match kind {
                SubledgerKind::Ar => {
                    engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();
                }
                SubledgerKind::Ap => {
                    engine.post_ap_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();
                }
            }

            let mut fx_jan = FxTable::new();
            fx_jan.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 31), "ECB").unwrap();
            engine
                .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx_jan, false)
                .unwrap();

            let mut fx_feb = FxTable::new();
            fx_feb.add_rate(Currency::EUR, Currency::USD, dec("1.00"), d(2026, 2, 28), "ECB").unwrap();
            let r_feb = engine
                .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx_feb, false)
                .unwrap();
            let je_feb = r_feb.revaluation_journal.as_ref().unwrap().entry.id.clone();

            match kind {
                SubledgerKind::Ar => {
                    engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
                }
                SubledgerKind::Ap => {
                    engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
                }
            }
            engine
                .apply_credit_note(
                    &store,
                    &admin,
                    kind,
                    &us01,
                    "CN-REVAL",
                    "INV-LATE",
                    dec("1000.00"),
                    d(2026, 3, 5),
                )
                .unwrap();

            let err = engine
                .reverse_journal_for_company(&store, &admin, &us01, &je_feb, d(2026, 3, 5))
                .unwrap_err();
            assert!(
                matches!(err, ErpError::Validation(_)),
                "reversing persisted {kind:?} FX reval after credit-note apply must fail, got {err:?}"
            );

            let tb = engine.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
            assert!(tb.is_balanced);
            let ctrl = match kind {
                SubledgerKind::Ar => accounts::ACCOUNTS_RECEIVABLE,
                SubledgerKind::Ap => accounts::ACCOUNTS_PAYABLE,
            };
            assert_eq!(tb.account_debit_minus_credit(ctrl), Decimal::ZERO);
            assert_eq!(tb.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
        }
    }
}

#[test]
fn rt1_p9_p0_01_settlement_before_later_reversal_and_reversing_before_reval_rejected() {
    let engine = FinanceEngine::new("finance-test");
    let us01 = CompanyCode::new("US01");
    let admin = Actor::system_admin("admin");

    // Case 1: AR invoice with FX revaluation, partial receipt reversed on Apr 5.
    // Reversing REC-1 on Jan 25 (<= Jan 31 reval period_end) must fail;
    // posting REC-2 on Mar 20 (< Apr 5 reversal) must fail; posting on Apr 5+ succeeds cleanly.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-P9-AR",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 15),
            d(2026, 3, 15),
            Currency::EUR,
            dec("1.00"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();

        let rec1 = engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-1".into(),
                    company: us01.clone(),
                    invoice_id: "INV-P9-AR".into(),
                    receipt_date: d(2026, 1, 20),
                    amount: dec("500.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.00"),
                    cash_account: None,
                    reference: "WIRE-1".into(),
                },
            )
            .unwrap();

        let mut fx_jan = FxTable::new();
        fx_jan.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB").unwrap();
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx_jan, false)
            .unwrap();

        // Reversing REC-1 on Jan 25 (<= Jan 31 FX reval period_end) must be rejected.
        let early_rev = engine.reverse_journal_for_company(
            &store,
            &admin,
            &us01,
            &rec1.journal.entry.id,
            d(2026, 1, 25),
        );
        assert!(
            matches!(early_rev, Err(ErpError::Validation(_))),
            "reversing settlement on or before active FX reval period_end must fail, got {early_rev:?}"
        );

        // Reversing REC-1 on Apr 5 (> Jan 31) succeeds.
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &rec1.journal.entry.id, d(2026, 4, 5))
            .unwrap();

        // Posting REC-2 on Mar 20 (< Apr 5 reversal) must be rejected.
        let backdated_rec2 = engine.post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-2".into(),
                company: us01.clone(),
                invoice_id: "INV-P9-AR".into(),
                receipt_date: d(2026, 3, 20),
                amount: dec("500.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.20"),
                cash_account: None,
                reference: "WIRE-2".into(),
            },
        );
        assert!(
            matches!(backdated_rec2, Err(ErpError::Validation(_))),
            "AR receipt dated before prior receipt reversal date must fail, got {backdated_rec2:?}"
        );

        // Posting on Apr 5 (on/after reversal date) and settling the full 1000 EUR clears GL 1200 and 6110 cleanly.
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-2-OK".into(),
                    company: us01.clone(),
                    invoice_id: "INV-P9-AR".into(),
                    receipt_date: d(2026, 4, 5),
                    amount: dec("500.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE-2-OK".into(),
                },
            )
            .unwrap();
        engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-3-OK".into(),
                    company: us01.clone(),
                    invoice_id: "INV-P9-AR".into(),
                    receipt_date: d(2026, 4, 10),
                    amount: dec("500.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.20"),
                    cash_account: None,
                    reference: "WIRE-3-OK".into(),
                },
            )
            .unwrap();
        let tb_apr = engine.trial_balance(&store, &us01, d(2026, 4, 30)).unwrap();
        assert_eq!(tb_apr.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), Decimal::ZERO);
        assert_eq!(tb_apr.account_debit_minus_credit(accounts::FX_UNREALIZED_GAIN_LOSS), Decimal::ZERO);
    }

    // Case 2: AP payment & downward FX revaluation symmetric check.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-P9-AP",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 15),
            d(2026, 3, 15),
            Currency::EUR,
            dec("1.00"),
            party("EU Vendor", "DE1", "DE"),
            party("US Co", "U1", "US"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ap_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        let pay1 = engine
            .post_ap_payment(
                &store,
                &admin,
                &ApPaymentRequest {
                    payment_id: "PAY-1".into(),
                    company: us01.clone(),
                    invoice_id: "INV-P9-AP".into(),
                    payment_date: d(2026, 1, 20),
                    amount: dec("500.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.00"),
                    cash_account: None,
                    reference: "ACH-1".into(),
                },
            )
            .unwrap();
        let mut fx_jan = FxTable::new();
        fx_jan.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB").unwrap();
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx_jan, false)
            .unwrap();
        let mut fx_feb = FxTable::new();
        fx_feb.add_rate(Currency::EUR, Currency::USD, dec("0.80"), d(2026, 2, 28), "ECB").unwrap();
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 2, 28), &fx_feb, false)
            .unwrap();

        assert!(matches!(
            engine.reverse_journal_for_company(&store, &admin, &us01, &pay1.journal.entry.id, d(2026, 2, 15)),
            Err(ErpError::Validation(_))
        ));
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &pay1.journal.entry.id, d(2026, 4, 5))
            .unwrap();
        let backdated_pay2 = engine.post_ap_payment(
            &store,
            &admin,
            &ApPaymentRequest {
                payment_id: "PAY-2".into(),
                company: us01.clone(),
                invoice_id: "INV-P9-AP".into(),
                payment_date: d(2026, 3, 20),
                amount: dec("500.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("0.80"),
                cash_account: None,
                reference: "ACH-2".into(),
            },
        );
        assert!(matches!(backdated_pay2, Err(ErpError::Validation(_))));
    }

    // Case 3: Credit-note application reversed before reval period_end rejected, and new CN application
    // dated before later-dated reversal rejected.
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-P9-CN",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 10),
            d(2026, 3, 10),
            Currency::EUR,
            dec("1.00"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("1000.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        let cn = make_invoice(
            "CN-P9-1",
            "US01",
            InvoiceKind::CreditNote,
            d(2026, 1, 12),
            d(2026, 1, 12),
            Currency::EUR,
            dec("1.10"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("500.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        engine.post_ar_invoice(&store, &admin, &cn, Currency::USD, None).unwrap();
        engine
            .apply_credit_note(
                &store,
                &admin,
                SubledgerKind::Ar,
                &us01,
                "CN-P9-1",
                "INV-P9-CN",
                dec("500.00"),
                d(2026, 1, 20),
            )
            .unwrap();
        let cn_je = store
            .query(&bomcad_erp_core::EventFilter {
                company: Some(us01.clone()),
                event_type: Some("ar.credit_note_applied".into()),
                ..Default::default()
            })
            .unwrap()
            .last()
            .unwrap()
            .payload["journal_entry_id"]
            .as_str()
            .unwrap()
            .to_string();

        let mut fx_jan = FxTable::new();
        fx_jan.add_rate(Currency::EUR, Currency::USD, dec("1.20"), d(2026, 1, 31), "ECB").unwrap();
        engine
            .revalue_foreign_balances(&store, &admin, &us01, d(2026, 1, 31), &fx_jan, false)
            .unwrap();

        // Reversing CN application on Jan 25 (<= Jan 31 reval) must fail.
        assert!(matches!(
            engine.reverse_journal_for_company(&store, &admin, &us01, &cn_je, d(2026, 1, 25)),
            Err(ErpError::Validation(_))
        ));

        // Reversing CN application on Apr 5 succeeds; applying CN backdated to Mar 20 must fail.
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &cn_je, d(2026, 4, 5))
            .unwrap();
        let backdated_cn = engine.apply_credit_note(
            &store,
            &admin,
            SubledgerKind::Ar,
            &us01,
            "CN-P9-1",
            "INV-P9-CN",
            dec("500.00"),
            d(2026, 3, 20),
        );
        assert!(matches!(backdated_cn, Err(ErpError::Validation(_))));
    }

    // Case 4: Without FX revaluation, 3 EUR @ 1.0017 ($3.01) with 1 EUR receipt reversed Apr 5
    // must reject a 2 EUR receipt dated Mar 20 (preventing a 0.00 EUR / $0.01 zombie open item on Mar 31).
    {
        let store = InMemoryEventStore::new();
        let inv = make_invoice(
            "INV-P9-ZOMBIE",
            "US01",
            InvoiceKind::Standard,
            d(2026, 1, 15),
            d(2026, 3, 15),
            Currency::EUR,
            dec("1.0017"),
            party("US Co", "U1", "US"),
            party("EU Cust", "DE1", "DE"),
            dec("3.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            None,
        );
        engine.post_ar_invoice(&store, &admin, &inv, Currency::USD, None).unwrap();
        let rec1 = engine
            .post_ar_receipt(
                &store,
                &admin,
                &ArReceiptRequest {
                    receipt_id: "REC-Z1".into(),
                    company: us01.clone(),
                    invoice_id: "INV-P9-ZOMBIE".into(),
                    receipt_date: d(2026, 1, 20),
                    amount: dec("1.00"),
                    currency: Currency::EUR,
                    fx_rate_to_functional: dec("1.0017"),
                    cash_account: None,
                    reference: "Z1".into(),
                },
            )
            .unwrap();
        engine
            .reverse_journal_for_company(&store, &admin, &us01, &rec1.journal.entry.id, d(2026, 4, 5))
            .unwrap();
        let backdated_z2 = engine.post_ar_receipt(
            &store,
            &admin,
            &ArReceiptRequest {
                receipt_id: "REC-Z2".into(),
                company: us01.clone(),
                invoice_id: "INV-P9-ZOMBIE".into(),
                receipt_date: d(2026, 3, 20),
                amount: dec("2.00"),
                currency: Currency::EUR,
                fx_rate_to_functional: dec("1.0017"),
                cash_account: None,
                reference: "Z2".into(),
            },
        );
        assert!(matches!(backdated_z2, Err(ErpError::Validation(_))));
    }
}

#[test]
fn rt1_p9_p1_03_standalone_ic_601_and_capitalized_ap_invoice_realizes_markup() {
    use bomcad_erp_core::{PartId, TaxInvoiceLine, Unit};

    let engine = FinanceEngine::new("finance-test");
    let de01 = CompanyCode::new("DE01");
    let us01 = CompanyCode::new("US01");
    let admin = Actor::system_admin("admin");
    let fx = FxTable::new();
    let part_a = PartId::new("PART-A");

    // Helper to post Seller DE01 opening inventory ($60), standalone 601 (DR 5055 $60 with part_id=PART-A),
    // and standalone IC AR invoice (CR 4050 $100 with partner=US01, part_id=None).
    let setup_seller = |store: &InMemoryEventStore| {
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: "JE-DE-OPEN".into(),
                    company: de01.clone(),
                    posting_date: d(2026, 1, 1),
                    document_date: d(2026, 1, 1),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "OPEN".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INVENTORY_RAW, dec("60.00"), Currency::USD, "Open stock")
                            .with_part(Some(part_a.clone()), None),
                        JournalLine::credit(accounts::COMMON_STOCK, dec("60.00"), Currency::USD, "Equity"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        // Standalone SalesDelivery 601 seller IC COGS (no 4050 in this JE)
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: "JE-DE-601".into(),
                    company: de01.clone(),
                    posting_date: d(2026, 1, 10),
                    document_date: d(2026, 1, 10),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "SD-601".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("60.00"), Currency::USD, "IC COGS")
                            .with_partner(Some(us01.clone()))
                            .with_part(Some(part_a.clone()), None),
                        JournalLine::credit(accounts::INVENTORY_RAW, dec("60.00"), Currency::USD, "GI")
                            .with_part(Some(part_a.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        // Standalone IC AR invoice (CR 4050 $100, partner=US01)
        let ar_inv = make_invoice(
            "IC-AR-01",
            "DE01",
            InvoiceKind::Intercompany,
            d(2026, 1, 10),
            d(2026, 2, 10),
            Currency::USD,
            dec("1.00"),
            party("DE GmbH", "DE1", "DE"),
            party("US Corp", "US1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            Some(us01.clone()),
        );
        engine.post_ar_invoice(store, &admin, &ar_inv, Currency::USD, None).unwrap();
    };

    // Case A: Buyer capitalizes IC AP invoice with part_id=PART-A via post_ap_invoice(..., offset=1300)
    // and resells 100% externally.
    {
        let store = InMemoryEventStore::new();
        setup_seller(&store);
        let mut ap_inv = make_invoice(
            "IC-AP-01",
            "US01",
            InvoiceKind::Intercompany,
            d(2026, 1, 11),
            d(2026, 2, 10),
            Currency::USD,
            dec("1.00"),
            party("DE GmbH", "DE1", "DE"),
            party("US Corp", "US1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            Some(de01.clone()),
        );
        ap_inv.lines = vec![TaxInvoiceLine {
            line_no: 1,
            part_id: part_a.clone(),
            description: "Part A".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            line_total: dec("100.00"),
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }];
        let posted = engine
            .post_ap_invoice(
                &store,
                &admin,
                &ap_inv,
                Currency::USD,
                Some(AccountCode::from(accounts::INVENTORY_RAW)),
            )
            .unwrap();
        // Verify part_id traceability on the capitalized inventory debit line.
        let inv_line = posted
            .journal
            .entry
            .lines
            .iter()
            .find(|l| l.account.as_str() == accounts::INVENTORY_RAW)
            .unwrap();
        assert_eq!(inv_line.part_id.as_ref(), Some(&part_a));

        // Buyer sells 100% externally (untagged COGS/Inventory JE).
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-US-SALE".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 20),
                    document_date: d(2026, 1, 20),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "EXT-SALE".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::CASH, dec("150.00"), Currency::USD, "Cash"),
                        JournalLine::credit(accounts::PRODUCT_REVENUE, dec("150.00"), Currency::USD, "Rev"),
                        JournalLine::debit(accounts::COGS, dec("100.00"), Currency::USD, "COGS")
                            .with_part(Some(part_a.clone()), None),
                        JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "Inv out")
                            .with_part(Some(part_a.clone()), None),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        let cons = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(cons.balance_sheet.is_balanced);
        let elim_1395 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(elim_1395, Decimal::ZERO, "1395 must be zero after 100% external resale");
        assert_eq!(cons.income_statement.statement.total_revenue, dec("150.00"));
        assert_eq!(cons.income_statement.statement.total_cogs, dec("60.00"));
        assert_eq!(cons.income_statement.statement.net_income, dec("90.00"));
    }

    // Case B: Buyer capitalizes untagged IC AP invoice (no part_id on lines) to 1300 and resells 100% externally.
    {
        let store = InMemoryEventStore::new();
        setup_seller(&store);
        let mut ap_inv = make_invoice(
            "IC-AP-UNTAGGED",
            "US01",
            InvoiceKind::Intercompany,
            d(2026, 1, 11),
            d(2026, 2, 10),
            Currency::USD,
            dec("1.00"),
            party("DE GmbH", "DE1", "DE"),
            party("US Corp", "US1", "US"),
            dec("100.00"),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            Some(de01.clone()),
        );
        ap_inv.lines.clear();
        engine
            .post_ap_invoice(
                &store,
                &admin,
                &ap_inv,
                Currency::USD,
                Some(AccountCode::from(accounts::INVENTORY_RAW)),
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-US-SALE-UNTAG".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 20),
                    document_date: d(2026, 1, 20),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "EXT-SALE".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::CASH, dec("150.00"), Currency::USD, "Cash"),
                        JournalLine::credit(accounts::PRODUCT_REVENUE, dec("150.00"), Currency::USD, "Rev"),
                        JournalLine::debit(accounts::COGS, dec("100.00"), Currency::USD, "COGS"),
                        JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "Inv out"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        let cons = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        let elim_1395 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(elim_1395, Decimal::ZERO, "untagged pair fallback must realize 100% IC markup");
        assert_eq!(cons.income_statement.statement.total_cogs, dec("60.00"));
        assert_eq!(cons.income_statement.statement.net_income, dec("90.00"));
    }

    // Case C: In-transit protection preserved — Seller ships PART-A, Buyer has NO receipt from DE01
    // (only sells unrelated third-party stock) -> 100% of $40 IC markup remains eliminated in 1395.
    {
        let store = InMemoryEventStore::new();
        setup_seller(&store);
        // Buyer has unrelated third-party inventory receipt and sells it externally.
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-US-3P".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 5),
                    document_date: d(2026, 1, 5),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "3P".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::INVENTORY_RAW, dec("200.00"), Currency::USD, "3P buy"),
                        JournalLine::credit(accounts::CASH, dec("200.00"), Currency::USD, "3P cash"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-US-3P-SALE".into(),
                    company: us01.clone(),
                    posting_date: d(2026, 1, 15),
                    document_date: d(2026, 1, 15),
                    period: FiscalPeriod::new(2026, 1).unwrap(),
                    reference: "3P-SALE".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::CASH, dec("250.00"), Currency::USD, "3P cash"),
                        JournalLine::credit(accounts::PRODUCT_REVENUE, dec("250.00"), Currency::USD, "3P rev"),
                        JournalLine::debit(accounts::COGS, dec("200.00"), Currency::USD, "3P COGS"),
                        JournalLine::credit(accounts::INVENTORY_RAW, dec("200.00"), Currency::USD, "3P inv out"),
                    ],
                    posted_by: "admin".into(),
                },
            )
            .unwrap();

        let cons = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        let elim_1395 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(elim_1395, dec("-40.00"), "in-transit IC shipment must keep $40 unrealized markup eliminated");
    }
}

#[test]
fn rt1_p10_p1_01_101_wo_unfavorable_receipt_variance_splits_ic_markup_and_reverses_cleanly() {
    let engine = FinanceEngine::new("rt1-p10-p1-01");
    let admin = Actor::system_admin("admin");
    let de01 = CompanyCode::new("DE01");
    let us01 = CompanyCode::new("US01");
    let fx = FxTable::new();
    let part_raw = PartId::new("PART-RAW");
    let part_fg = PartId::new("PART-FG");

    let post_je = |store: &InMemoryEventStore,
                   id: &str,
                   co: &CompanyCode,
                   dt: NaiveDate,
                   reverses: Option<&str>,
                   lines: Vec<JournalLine>| {
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: "WO-1".into(),
                    source_event_id: None,
                    reverses_entry_id: reverses.map(str::to_string),
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    let setup_base = |store: &InMemoryEventStore| {
        // DE01 seeds $100 PART-RAW and sells via IC STO to US01 at $120 ($20 IC profit).
        post_je(
            store,
            "DE-SEED",
            &de01,
            d(2026, 1, 1),
            None,
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            store,
            "DE-STO-OUT",
            &de01,
            d(2026, 1, 5),
            None,
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("120.00"), Currency::USD, "ar")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("120.00"), Currency::USD, "rev")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        post_je(
            store,
            "US-STO-IN",
            &us01,
            d(2026, 1, 5),
            None,
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("120.00"), Currency::USD, "recv")
                    .with_partner(Some(de01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("120.00"), Currency::USD, "ap")
                    .with_partner(Some(de01.clone())),
            ],
        );
        // US01 issues $120 PART-RAW into WO-1 (261).
        post_je(
            store,
            "US-261-WO",
            &us01,
            d(2026, 1, 10),
            None,
            vec![
                JournalLine::debit(accounts::INVENTORY_WIP, dec("120.00"), Currency::USD, "WO issue 261 WO-1")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("120.00"), Currency::USD, "Inventory issue 261 WO-1")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        // US01 completes PART-FG at StandardCost $10 (101-WO: DR 1320 $10 + DR 5110 $110 / CR 1310 $120).
        post_je(
            store,
            "US-101-WO",
            &us01,
            d(2026, 1, 15),
            None,
            vec![
                JournalLine::debit(accounts::INVENTORY_FG, dec("10.00"), Currency::USD, "FG receipt 101-WO")
                    .with_part(Some(part_fg.clone()), None),
                JournalLine::debit(accounts::MFG_USAGE_VARIANCE, dec("110.00"), Currency::USD, "Std receipt variance 101-WO")
                    .with_part(Some(part_fg.clone()), None),
                JournalLine::credit(accounts::INVENTORY_WIP, dec("120.00"), Currency::USD, "WIP clearance on completion of WO-1")
                    .with_part(Some(part_fg.clone()), None),
            ],
        );
    };

    // Case A: After 101-WO unfavorable receipt variance, net consolidated inventory & 5110 are accurate,
    // and subsequent external FG sale produces positive consolidated COGS.
    {
        let store = InMemoryEventStore::new();
        setup_base(&store);

        let cons = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(cons.balance_sheet.is_balanced);
        let fg_1320 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INVENTORY_FG))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let elim_1395 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(fg_1320, dec("10.00"));
        assert_eq!(elim_1395, dec("-1.67"));
        assert_eq!(fg_1320 + elim_1395, dec("8.33"), "net consolidated inventory must be positive $8.33");
        let var_5110 = cons.income_statement.statement.mfg_usage_variance;
        assert_eq!(var_5110, dec("91.67"), "5110 must absorb 110/120 of the $20 IC markup");

        // Now sell PART-FG externally for $50 (COGS $10).
        post_je(
            &store,
            "US-SELL-FG",
            &us01,
            d(2026, 1, 20),
            None,
            vec![
                JournalLine::debit(accounts::CASH, dec("50.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("50.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, dec("10.00"), Currency::USD, "cogs")
                    .with_part(Some(part_fg.clone()), None),
                JournalLine::credit(accounts::INVENTORY_FG, dec("10.00"), Currency::USD, "ship")
                    .with_part(Some(part_fg.clone()), None),
            ],
        );
        let cons_sold = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(cons_sold.balance_sheet.is_balanced);
        let elim_after = cons_sold
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(elim_after, Decimal::ZERO);
        let cogs_5000 = cons_sold.income_statement.statement.cogs;
        assert_eq!(cogs_5000, dec("8.33"), "external FG sale COGS must be positive $8.33");
        assert_eq!(
            cons_sold.income_statement.statement.total_cogs
                + cons_sold.income_statement.statement.total_variances,
            dec("100.00")
        );
    }

    // Case B: Cross-period reversal of 101-WO in Feb re-defers full $20 IC markup into 1395 and mirrors 5110.
    {
        let store = InMemoryEventStore::new();
        setup_base(&store);
        engine
            .reverse_journal_for_company(&store, &admin, &us01, "US-101-WO", d(2026, 2, 2))
            .unwrap();
        let cons_feb = engine
            .consolidate_group(
                &store,
                &[de01, us01],
                Currency::USD,
                &fx,
                d(2026, 2, 1),
                d(2026, 2, 28),
            )
            .unwrap();
        assert!(cons_feb.balance_sheet.is_balanced);
        let elim_feb = cons_feb
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(elim_feb, dec("-20.00"), "reversed 101-WO must restore full $20 elimination in 1395");
        let var_feb = cons_feb.income_statement.statement.mfg_usage_variance;
        assert_eq!(var_feb, dec("-91.67"));
    }
}

#[test]
fn rt1_p10_p1_02_partial_mr21_writedown_scales_ic_markup_and_reverses_cleanly() {
    let engine = FinanceEngine::new("rt1-p10-p1-02");
    let admin = Actor::system_admin("admin");
    let de01 = CompanyCode::new("DE01");
    let us01 = CompanyCode::new("US01");
    let fx = FxTable::new();
    let part_raw = PartId::new("PART-RAW");

    let post_je = |store: &InMemoryEventStore,
                   id: &str,
                   co: &CompanyCode,
                   dt: NaiveDate,
                   reverses: Option<&str>,
                   lines: Vec<JournalLine>| {
        engine
            .post_journal(
                store,
                &admin,
                JournalEntry {
                    id: id.into(),
                    company: co.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: reverses.map(str::to_string),
                    lines,
                    posted_by: "admin".into(),
                },
            )
            .unwrap();
    };

    let seed_sto = |store: &InMemoryEventStore| {
        post_je(
            store,
            "DE-SEED",
            &de01,
            d(2026, 1, 1),
            None,
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "seed")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::USD, "cap"),
            ],
        );
        post_je(
            store,
            "DE-STO",
            &de01,
            d(2026, 1, 5),
            None,
            vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("120.00"), Currency::USD, "ar")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("120.00"), Currency::USD, "rev")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::debit(accounts::INTERCOMPANY_SELLER_COGS, dec("100.00"), Currency::USD, "5055")
                    .with_partner(Some(us01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("100.00"), Currency::USD, "inv")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        post_je(
            store,
            "US-RECV",
            &us01,
            d(2026, 1, 5),
            None,
            vec![
                JournalLine::debit(accounts::INVENTORY_RAW, dec("120.00"), Currency::USD, "recv")
                    .with_partner(Some(de01.clone()))
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("120.00"), Currency::USD, "ap")
                    .with_partner(Some(de01.clone())),
            ],
        );
    };

    // Case A: MR21 partial write-down $120 -> $10 + external sale at $10.
    {
        let store = InMemoryEventStore::new();
        seed_sto(&store);
        post_je(
            &store,
            "US-MR21-10",
            &us01,
            d(2026, 1, 10),
            None,
            vec![
                JournalLine::debit(accounts::MFG_USAGE_VARIANCE, dec("110.00"), Currency::USD, "MR21 std cost write-down")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("110.00"), Currency::USD, "MR21 std cost write-down")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );

        let cons = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(cons.balance_sheet.is_balanced);
        let raw_1300 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INVENTORY_RAW))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let elim_1395 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(raw_1300, dec("10.00"));
        assert_eq!(elim_1395, dec("-1.67"));
        assert_eq!(raw_1300 + elim_1395, dec("8.33"));
        let var_5110 = cons.income_statement.statement.mfg_usage_variance;
        assert_eq!(var_5110, dec("91.67"));

        // External sale at $10 produces positive consolidated COGS ($8.33).
        post_je(
            &store,
            "US-SALE-10",
            &us01,
            d(2026, 1, 15),
            None,
            vec![
                JournalLine::debit(accounts::CASH, dec("25.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("25.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, dec("10.00"), Currency::USD, "cogs")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("10.00"), Currency::USD, "ship")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        let cons_sold = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(cons_sold.balance_sheet.is_balanced);
        let cogs_5000 = cons_sold.income_statement.statement.cogs;
        assert_eq!(cogs_5000, dec("8.33"));
        assert_eq!(
            cons_sold.income_statement.statement.total_cogs
                + cons_sold.income_statement.statement.total_variances,
            dec("100.00")
        );
    }

    // Case B: Continuity check — MR21 write-down $120 -> $0.01 keeps net inventory non-negative ($0.01).
    {
        let store = InMemoryEventStore::new();
        seed_sto(&store);
        post_je(
            &store,
            "US-MR21-001",
            &us01,
            d(2026, 1, 10),
            None,
            vec![
                JournalLine::debit(accounts::MFG_USAGE_VARIANCE, dec("119.99"), Currency::USD, "MR21 near-zero write-down")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("119.99"), Currency::USD, "MR21 near-zero write-down")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        let cons = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 1, 1),
                d(2026, 1, 31),
            )
            .unwrap();
        assert!(cons.balance_sheet.is_balanced);
        let raw_1300 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INVENTORY_RAW))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let elim_1395 = cons
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(raw_1300, dec("0.01"));
        assert!(raw_1300 + elim_1395 >= Decimal::ZERO, "net consolidated inventory must be non-negative");
        let var_5110 = cons.income_statement.statement.mfg_usage_variance;
        assert_eq!(var_5110, dec("99.99"));
    }

    // Case C: Cross-period reversal of partial MR21 write-down restores $120 carrying value and full $20 IC deferral.
    {
        let store = InMemoryEventStore::new();
        seed_sto(&store);
        post_je(
            &store,
            "US-MR21-JAN",
            &us01,
            d(2026, 1, 10),
            None,
            vec![
                JournalLine::debit(accounts::MFG_USAGE_VARIANCE, dec("110.00"), Currency::USD, "MR21 std cost write-down")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("110.00"), Currency::USD, "MR21 std cost write-down")
                    .with_part(Some(part_raw.clone()), None),
            ],
        );
        engine
            .reverse_journal_for_company(&store, &admin, &us01, "US-MR21-JAN", d(2026, 2, 2))
            .unwrap();
        let cons_feb = engine
            .consolidate_group(
                &store,
                &[de01.clone(), us01.clone()],
                Currency::USD,
                &fx,
                d(2026, 2, 1),
                d(2026, 2, 28),
            )
            .unwrap();
        assert!(cons_feb.balance_sheet.is_balanced);
        let elim_feb = cons_feb
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(elim_feb, dec("-20.00"), "cross-period MR21 reversal must restore full -$20.00 elimination");
        let var_feb = cons_feb.income_statement.statement.mfg_usage_variance;
        assert_eq!(var_feb, dec("-91.67"));

        // Selling restored inventory in Feb realizes full $20 markup -> consolidated COGS = $100.
        post_je(
            &store,
            "US-SALE-FEB",
            &us01,
            d(2026, 2, 15),
            None,
            vec![
                JournalLine::debit(accounts::CASH, dec("150.00"), Currency::USD, "cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("150.00"), Currency::USD, "rev"),
                JournalLine::debit(accounts::COGS, dec("120.00"), Currency::USD, "cogs")
                    .with_part(Some(part_raw.clone()), None),
                JournalLine::credit(accounts::INVENTORY_RAW, dec("120.00"), Currency::USD, "ship")
                    .with_part(Some(part_raw), None),
            ],
        );
        let cons_feb_sold = engine
            .consolidate_group(
                &store,
                &[de01, us01],
                Currency::USD,
                &fx,
                d(2026, 2, 1),
                d(2026, 2, 28),
            )
            .unwrap();
        assert!(cons_feb_sold.balance_sheet.is_balanced);
        let elim_feb_sold = cons_feb_sold
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
            .copied()
            .unwrap_or(Decimal::ZERO);
        assert_eq!(elim_feb_sold, Decimal::ZERO);
        let cogs_feb = cons_feb_sold.income_statement.statement.cogs;
        assert_eq!(cogs_feb, dec("100.00"));
    }
}

#[test]
fn two_desks_settle_a_bill_only_once() {
    use bomcad_erp_core::SqliteWalServerStore;
    use std::sync::Barrier;

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("company.sqlite");
    let store = SqliteWalServerStore::open(&path).unwrap();
    let engine = FinanceEngine::default();
    let actor = Actor::system_admin("accounting");
    let date = d(2026, 6, 30);
    let company = CompanyCode::from("US01");
    let invoice = make_invoice(
        "A", "US01", InvoiceKind::Standard, date, date, Currency::USD, Decimal::ONE,
        party("Vendor", "V", "US"), party("Buyer", "B", "US"),
        dec("300"), Decimal::ZERO, Decimal::ZERO, None, None,
    );
    engine.post_ap_invoice(&store, &actor, &invoice, Currency::USD, None).unwrap();
    engine.post_ar_invoice(&store, &actor, &invoice, Currency::USD, None).unwrap();

    let barrier = Barrier::new(2);
    let left = SqliteWalServerStore::open(&path).unwrap();
    let right = SqliteWalServerStore::open(&path).unwrap();
    let post = |desk: &str, connection: &SqliteWalServerStore| {
        barrier.wait();
        let payable = engine.post_ap_payment(connection, &actor, &ApPaymentRequest {
            payment_id: desk.into(),
            company: company.clone(),
            invoice_id: "A".into(),
            payment_date: date,
            amount: dec("300"),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "vendor".into(),
        });
        barrier.wait();
        let receivable = engine.post_ar_receipt(connection, &actor, &ArReceiptRequest {
            receipt_id: desk.into(),
            company: company.clone(),
            invoice_id: "A".into(),
            receipt_date: date,
            amount: dec("300"),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "customer".into(),
        });
        (payable, receivable)
    };
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| post("desk-1", &left));
        let b = s.spawn(|| post("desk-2", &right));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.0.is_ok(), b.0.is_ok(), "{a:?} {b:?}");
    assert_ne!(a.1.is_ok(), b.1.is_ok(), "{a:?} {b:?}");
    let trial = engine.trial_balance(&store, &company, date).unwrap();
    assert!(trial.is_balanced);
    for account in [accounts::ACCOUNTS_RECEIVABLE, accounts::ACCOUNTS_PAYABLE] {
        assert_eq!(trial.account_debit_minus_credit(account), Decimal::ZERO);
    }
    assert!(engine.open_ap_items(&store, &company, date).unwrap().is_empty());
    assert!(engine.open_ar_items(&store, &company, date).unwrap().is_empty());
}

#[test]
fn rt1_p0_01_post_manual_journal_enforces_control_accounts_source_id_scale_and_posted_by() {
    use bomcad_erp_core::EventId;

    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-manual");
    let acct = accountant("real-accountant", vec!["US01", "JP01"]);
    let us01 = CompanyCode::new("US01");
    let jp01 = CompanyCode::new("JP01");
    let p1 = FiscalPeriod::new(2026, 1).unwrap();

    // 1. Reject all 6 inventory control accounts on manual journals.
    for ctrl in [
        accounts::INVENTORY_RAW,
        accounts::INVENTORY_WIP,
        accounts::INVENTORY_FG,
        accounts::INVENTORY_Q_STOCK,
        accounts::INVENTORY_QUARANTINE,
        accounts::INTERCOMPANY_IN_TRANSIT,
    ] {
        let je = JournalEntry {
            id: format!("JE-CTRL-{ctrl}"),
            company: us01.clone(),
            posting_date: d(2026, 1, 5),
            document_date: d(2026, 1, 5),
            period: p1,
            reference: "CTRL".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(ctrl, dec("100.00"), Currency::USD, "Dr ctrl"),
                JournalLine::credit(accounts::CASH, dec("100.00"), Currency::USD, "Cr cash"),
            ],
            posted_by: acct.id.clone(),
        };
        assert!(
            matches!(engine.post_manual_journal(&store, &acct, je), Err(ErpError::Validation(_))),
            "manual journal must reject inventory control account {ctrl}"
        );
    }

    // 2. Reject caller-supplied source_event_id.
    let src_je = JournalEntry {
        id: "JE-SRC-SPOOF".into(),
        company: us01.clone(),
        posting_date: d(2026, 1, 5),
        document_date: d(2026, 1, 5),
        period: p1,
        reference: "SRC".into(),
        source_event_id: Some(EventId::now()),
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("100.00"), Currency::USD, "Dr"),
            JournalLine::credit(accounts::CASH, dec("100.00"), Currency::USD, "Cr"),
        ],
        posted_by: acct.id.clone(),
    };
    assert!(matches!(
        engine.post_manual_journal(&store, &acct, src_je),
        Err(ErpError::Validation(_))
    ));

    // 3. Reject sub-minor-unit decimal precision (100.005 USD and 100.5 JPY).
    let usd_frac = JournalEntry {
        id: "JE-USD-FRAC".into(),
        company: us01.clone(),
        posting_date: d(2026, 1, 5),
        document_date: d(2026, 1, 5),
        period: p1,
        reference: "FRAC".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("100.005"), Currency::USD, "Dr"),
            JournalLine::credit(accounts::CASH, dec("100.005"), Currency::USD, "Cr"),
        ],
        posted_by: acct.id.clone(),
    };
    assert!(matches!(
        engine.post_manual_journal(&store, &acct, usd_frac.clone()),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        engine.post_journal(&store, &acct, usd_frac),
        Err(ErpError::Validation(_))
    ));

    let jpy_frac = JournalEntry {
        id: "JE-JPY-FRAC".into(),
        company: jp01.clone(),
        posting_date: d(2026, 1, 5),
        document_date: d(2026, 1, 5),
        period: p1,
        reference: "JPY-FRAC".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("100.5"), Currency::JPY, "Dr"),
            JournalLine::credit(accounts::CASH, dec("100.5"), Currency::JPY, "Cr"),
        ],
        posted_by: acct.id.clone(),
    };
    assert!(matches!(
        engine.post_manual_journal(&store, &acct, jpy_frac),
        Err(ErpError::Validation(_))
    ));

    // 4. Overwrite spoofed posted_by with authenticated actor.id on valid manual entry.
    let valid = JournalEntry {
        id: "JE-VALID-MANUAL".into(),
        company: us01.clone(),
        posting_date: d(2026, 1, 5),
        document_date: d(2026, 1, 5),
        period: p1,
        reference: "ACCRUAL".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::PAYROLL_EXPENSE, dec("250.00"), Currency::USD, "Dr"),
            JournalLine::credit(accounts::CASH, dec("250.00"), Currency::USD, "Cr"),
        ],
        posted_by: "forged-cfo".into(),
    };
    let posted = engine.post_manual_journal(&store, &acct, valid).unwrap();
    assert_eq!(posted.entry.posted_by, "real-accountant");
}
