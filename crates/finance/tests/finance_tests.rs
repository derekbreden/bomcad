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
    rollup_standard_cost, rollup_standard_cost_with_fx, AgingBucket, ApPaymentRequest,
    ArReceiptRequest, BomComponent, ChartOfAccounts, CostingCatalog, FinanceEngine,
    IntercompanyCategory, NormalBalance, PartCostInput, PayrollBatch, PayrollCostCenterLine,
    RoutingStep, StandardCostRevaluationRequest,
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
        (accounts::ACCOUNTS_RECEIVABLE, AccountType::Asset, NormalBalance::Debit),
        (accounts::INTERCOMPANY_RECEIVABLE, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_RAW, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_WIP, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_FG, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_Q_STOCK, AccountType::Asset, NormalBalance::Debit),
        (accounts::INVENTORY_QUARANTINE, AccountType::Asset, NormalBalance::Debit),
        (accounts::INTERCOMPANY_IN_TRANSIT, AccountType::Asset, NormalBalance::Debit),
        (accounts::INPUT_VAT_RECEIVABLE, AccountType::Asset, NormalBalance::Debit),
        (accounts::ACCOUNTS_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::GR_IR_CLEARING, AccountType::Clearing, NormalBalance::Credit),
        (accounts::TAX_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::WITHHOLDING_TAX_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::INTERCOMPANY_PAYABLE, AccountType::Liability, NormalBalance::Credit),
        (accounts::DEFERRED_REVENUE, AccountType::Liability, NormalBalance::Credit),
        (accounts::COMMON_STOCK, AccountType::Equity, NormalBalance::Credit),
        (accounts::RETAINED_EARNINGS, AccountType::Equity, NormalBalance::Credit),
        (accounts::CTA_FX_TRANSLATION, AccountType::Equity, NormalBalance::Credit),
        (accounts::PRODUCT_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::INTERCOMPANY_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::ETO_PROJECT_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::SPARE_PARTS_REVENUE, AccountType::Revenue, NormalBalance::Credit),
        (accounts::COGS, AccountType::Expense, NormalBalance::Debit),
        (accounts::INTERCOMPANY_COGS, AccountType::Expense, NormalBalance::Debit),
        (accounts::PURCHASE_PRICE_VARIANCE, AccountType::Expense, NormalBalance::Debit),
        (accounts::MFG_USAGE_VARIANCE, AccountType::Expense, NormalBalance::Debit),
        (accounts::SCRAP_CYCLE_VARIANCE, AccountType::Expense, NormalBalance::Debit),
        (accounts::DIRECT_LABOR_APPLIED, AccountType::Expense, NormalBalance::Debit),
        (accounts::MACHINE_OVERHEAD_APPLIED, AccountType::Expense, NormalBalance::Debit),
        (accounts::PAYROLL_EXPENSE, AccountType::Expense, NormalBalance::Debit),
        (accounts::FX_REALIZED_GAIN_LOSS, AccountType::Expense, NormalBalance::Debit),
        (accounts::FX_UNREALIZED_GAIN_LOSS, AccountType::Expense, NormalBalance::Debit),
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
        party("Bosch Precision GmbH", "DE123456789", "DE"),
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
    let store = InMemoryEventStore::new();
    let engine = FinanceEngine::new("test-cost");
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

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
                inventory_account: AccountCode::from(accounts::INVENTORY_FG),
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
    assert_eq!(bs.asset(accounts::INVENTORY_FG), dec("415.00"));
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
    assert_eq!(bs.liability(accounts::TAX_PAYABLE), dec("2677.50"));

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

const ALL_STANDARD_ACCOUNTS: [&str; 33] = [
    accounts::CASH,
    accounts::ACCOUNTS_RECEIVABLE,
    accounts::INTERCOMPANY_RECEIVABLE,
    accounts::INVENTORY_RAW,
    accounts::INVENTORY_WIP,
    accounts::INVENTORY_FG,
    accounts::INVENTORY_Q_STOCK,
    accounts::INVENTORY_QUARANTINE,
    accounts::INTERCOMPANY_IN_TRANSIT,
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
