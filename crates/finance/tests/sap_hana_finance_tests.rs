use chrono::NaiveDate;
use rust_decimal::Decimal;

use bomcad_erp_core::{
    accounts, tcurx_scale_factor, AccountCode, AccountType, Actor, CompanyCode, CostCenter,
    Currency, DimensionTags, FiscalPeriod, FxTable, InMemoryEventStore, JournalEntry, JournalLine,
    PartId, WbsId,
};
use bomcad_finance::sap_hana::{
    analyze_miro_blocks, build_controlling_pnl, build_dual_book_assets, build_material_ledger_pup,
    build_open_items_fbl1n, build_wrx_gr_ir_aging, compare_ledgers_0l_vs_2l, ControllingPnlFilter,
    GrIrAgingBucket, MiroBlockReason, OpenItemStatus, SapAnlaAsset, SapAnlcValue, SapCkmlcrRecord,
    SapCkmlhdRecord, SapRbkpHeader, SapRsegLine,
};
use bomcad_finance::{
    sap_alpha_pad, sap_alpha_strip, AccountDef, ChartOfAccounts, FinanceEngine, FiscalYearVariant,
    SapSka1Account, UnrealizedIcInventoryPosition,
};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn sap_ska1_catalog() -> Vec<SapSka1Account> {
    vec![
        SapSka1Account {
            ktopl: "YCOA".into(),
            saknr: "0000113100".into(),
            ktoks: "FIN".into(),
            xbilk: "X".into(),
            gvtyp: "".into(),
            description: "Deutsche Bank EUR Operating Account".into(),
            fsv_node: Some("cash".into()),
            account_type: None,
            is_intercompany: false,
        },
        SapSka1Account {
            ktopl: "YCOA".into(),
            saknr: "1550".into(),
            ktoks: "ANL".into(),
            xbilk: "X".into(),
            gvtyp: "".into(),
            description: "Capitalized R&D Intangible Assets (IFRS IAS 38)".into(),
            fsv_node: Some("fixed_asset".into()),
            account_type: None,
            is_intercompany: false,
        },
        SapSka1Account {
            ktopl: "YCOA".into(),
            saknr: "6450".into(),
            ktoks: "EXP".into(),
            xbilk: "".into(),
            gvtyp: "X".into(),
            description: "Research & Development Expense (US GAAP ASC 730)".into(),
            fsv_node: Some("rd_expense".into()),
            account_type: None,
            is_intercompany: false,
        },
        SapSka1Account {
            ktopl: "YCOA".into(),
            saknr: "0000410000".into(),
            ktoks: "REV".into(),
            xbilk: "".into(),
            gvtyp: "X".into(),
            description: "Actuator Product Sales Revenue".into(),
            fsv_node: Some("product_revenue".into()),
            account_type: None,
            is_intercompany: false,
        },
        SapSka1Account {
            ktopl: "YCOA".into(),
            saknr: "0000511000".into(),
            ktoks: "COST".into(),
            xbilk: "".into(),
            gvtyp: "X".into(),
            description: "Actuator Cost of Goods Sold".into(),
            fsv_node: Some("cogs".into()),
            account_type: None,
            is_intercompany: false,
        },
    ]
}

#[test]
fn test_sap_coa_classify_alpha_zero_padded_and_ska1_registration() {
    // 1. Unregistered SAP zero-padded codes MUST classify by first non-zero digit, NEVER Expense!
    let std_coa = ChartOfAccounts::standard();
    assert_eq!(sap_alpha_strip("0000113100"), "113100");
    assert_eq!(sap_alpha_pad("113100", 10), "0000113100");
    assert_eq!(
        std_coa.classify(&AccountCode::from("0000113100")),
        AccountType::Asset
    );
    assert_eq!(
        std_coa.classify(&AccountCode::from("0000210000")),
        AccountType::Liability
    );
    assert_eq!(
        std_coa.classify(&AccountCode::from("0000310000")),
        AccountType::Equity
    );
    assert_eq!(
        std_coa.classify(&AccountCode::from("0000400000")),
        AccountType::Revenue
    );
    assert_eq!(
        std_coa.classify(&AccountCode::from("0000645000")),
        AccountType::Expense
    );
    // ALPHA-stripped lookup into standard() resolves ContraAsset (1590) and Clearing (2110).
    assert_eq!(
        std_coa.classify(&AccountCode::from("0000001590")),
        AccountType::ContraAsset
    );
    assert_eq!(
        std_coa.classify(&AccountCode::from("0000002110")),
        AccountType::Clearing
    );
    assert!(std_coa.contains(&AccountCode::from("0000001100")));
    assert!(!std_coa.contains(&AccountCode::from("999999")));

    // 2. SKA1 registration supports KTOKS/XBILK/GVTYP + bidirectional ALPHA lookup.
    let mut engine = FinanceEngine::from_master_coa(
        "sap-master",
        vec![AccountDef::new(
            "710000",
            "Deferred Tax Expense",
            AccountType::Expense,
        )],
    );
    engine.register_sap_accounts(&sap_ska1_catalog());

    assert!(engine.coa().contains(&AccountCode::from("0000113100")));
    assert!(engine.coa().contains(&AccountCode::from("113100")));
    assert_eq!(
        engine.coa().classify(&AccountCode::from("0000113100")),
        AccountType::Asset
    );
    assert_eq!(
        engine.coa().classify(&AccountCode::from("113100")),
        AccountType::Asset
    );
    assert_eq!(
        engine.coa().name_or_code(&AccountCode::from("113100")),
        "Deutsche Bank EUR Operating Account"
    );
    assert_eq!(
        engine.coa().classify(&AccountCode::from("0000001550")),
        AccountType::Asset
    );
    assert_eq!(
        engine.coa().classify(&AccountCode::from("0000006450")),
        AccountType::Expense
    );
    assert_eq!(
        engine.coa().classify(&AccountCode::from("410000")),
        AccountType::Revenue
    );
    assert_eq!(
        engine.coa().classify(&AccountCode::from("710000")),
        AccountType::Expense
    );

    // 3. SKA1 XBILK/GVTYP fallback when KTOKS is blank.
    let mut custom = ChartOfAccounts::empty();
    custom.register_sap_ska1(&[
        SapSka1Account {
            ktopl: "INT".into(),
            saknr: "0000199900".into(),
            ktoks: "".into(),
            xbilk: "X".into(),
            gvtyp: "".into(),
            description: "Other Current Assets".into(),
            fsv_node: None,
            account_type: None,
            is_intercompany: false,
        },
        SapSka1Account {
            ktopl: "INT".into(),
            saknr: "0000499900".into(),
            ktoks: "".into(),
            xbilk: "".into(),
            gvtyp: "X".into(),
            description: "Other Operating Revenue".into(),
            fsv_node: None,
            account_type: None,
            is_intercompany: false,
        },
    ]);
    assert_eq!(
        custom.classify(&AccountCode::from("199900")),
        AccountType::Asset
    );
    assert_eq!(
        custom.classify(&AccountCode::from("499900")),
        AccountType::Revenue
    );
}

#[test]
fn test_sap_k4_special_audit_periods_13_to_16() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("claudia");
    let co = CompanyCode::new("2000");

    // Default Standard13 engine rejects period 14.
    let std_engine = FinanceEngine::new("std-13");
    assert_eq!(std_engine.fiscal_year_variant(), FiscalYearVariant::Standard13);
    assert!(std_engine.make_fiscal_period(2026, 14).is_err());

    // SAP K4 engine allows special audit periods 13..=16 on December dates even after 2026-12 closes.
    let k4_engine = FinanceEngine::new("sap-k4").enable_sap_k4_special_periods();
    assert_eq!(k4_engine.fiscal_year_variant(), FiscalYearVariant::SapK4);
    assert_eq!(k4_engine.max_special_period(), 16);
    assert!(k4_engine.make_fiscal_period(2026, 17).is_err());

    k4_engine
        .close_period(&store, &admin, &co, FiscalPeriod::new(2026, 12).unwrap())
        .expect("close 2026-12");

    for sp in 13u8..=16u8 {
        let p = k4_engine.make_fiscal_period(2026, sp).unwrap();
        let je = JournalEntry {
            id: format!("JE-K4-P{sp}"),
            company: co.clone(),
            posting_date: d(2026, 12, 31),
            document_date: d(2026, 12, 31),
            period: p,
            reference: format!("AUDIT-K4-P{sp}"),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                JournalLine::debit(
                    accounts::OUTSIDE_SERVICES_EXPENSE,
                    dec("1000.00"),
                    Currency::EUR,
                    format!("Audit adj P{sp}"),
                ),
                JournalLine::credit(
                    accounts::ACCOUNTS_PAYABLE,
                    dec("1000.00"),
                    Currency::EUR,
                    format!("Audit accrual P{sp}"),
                ),
            ],
        };
        k4_engine
            .post_journal(&store, &admin, je)
            .expect("K4 special audit posting succeeds");
    }

    // Reversing a Period-15 entry in December preserves Period 15.
    let rev = k4_engine
        .reverse_journal_for_company(&store, &admin, &co, "JE-K4-P15", d(2026, 12, 31))
        .expect("reverse P15");
    assert_eq!(rev.entry.period, FiscalPeriod { year: 2026, period: 15 });

    // Non-December posting date is still rejected for special period 14.
    let bad_p14 = JournalEntry {
        id: "JE-K4-BAD-NOV".into(),
        company: co.clone(),
        posting_date: d(2026, 11, 30),
        document_date: d(2026, 11, 30),
        period: FiscalPeriod { year: 2026, period: 14 },
        reference: "BAD".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("100.00"), Currency::EUR, "x"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("100.00"), Currency::EUR, "y"),
        ],
    };
    assert!(k4_engine.post_journal(&store, &admin, bad_p14).is_err());

    // Closing period 16 locks it cleanly.
    let p16 = k4_engine.make_fiscal_period(2026, 16).unwrap();
    k4_engine
        .close_period(&store, &admin, &co, p16)
        .expect("close 2026-16");
    assert!(k4_engine
        .validate_entry_period_writable(&store, &admin, &co, p16, d(2026, 12, 31))
        .is_err());
}

#[test]
fn test_h6_14_dual_ledger_0l_vs_2l_isolation_and_ksl_comparison() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("claudia");
    let bk_de = CompanyCode::new("2000");
    let engine = FinanceEngine::new("hana-fi").with_sap_accounts(&sap_ska1_catalog());

    let ksl_line = |line: JournalLine, rldnr: &str, ksl_dr: Decimal, ksl_cr: Decimal| {
        let mut dims = DimensionTags::new()
            .with_ledger(rldnr)
            .with_group_currency(Currency::USD);
        if !ksl_dr.is_zero() {
            dims = dims.with_group_debit(ksl_dr);
        }
        if !ksl_cr.is_zero() {
            dims = dims.with_group_credit(ksl_cr);
        }
        line.with_dimensions(dims)
    };

    // Opening bank capitalization on zero-padded 10-digit SAP account 0000113100 in both 0L and 2L.
    for rldnr in ["0L", "2L"] {
        let je = JournalEntry {
            id: format!("ACDOCA-{rldnr}-2000-2026-1000000001"),
            company: bk_de.clone(),
            posting_date: d(2026, 6, 1),
            document_date: d(2026, 6, 1),
            period: FiscalPeriod::new(2026, 6).unwrap(),
            reference: "OPEN-BANK".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                ksl_line(
                    JournalLine::debit("0000113100", dec("100000.00"), Currency::EUR, "Bank cash"),
                    rldnr,
                    dec("108500.00"),
                    Decimal::ZERO,
                ),
                ksl_line(
                    JournalLine::credit(accounts::COMMON_STOCK, dec("100000.00"), Currency::EUR, "Equity"),
                    rldnr,
                    Decimal::ZERO,
                    dec("108500.00"),
                ),
            ],
        };
        engine.post_journal(&store, &admin, je).unwrap();
    }

    // H6-14: Doc 1900004410 posts separately in 0L IFRS (1550 Cap R&D) and 2L US GAAP (6450 R&D Exp).
    let doc_0l = JournalEntry {
        id: "ACDOCA-0L-2000-2026-1900004410".into(),
        company: bk_de.clone(),
        posting_date: d(2026, 6, 5),
        document_date: d(2026, 6, 5),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "1900004410".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            ksl_line(
                JournalLine::debit("1550", dec("48000.00"), Currency::EUR, "IFRS IAS 38 Cap R&D"),
                "0L",
                dec("52080.00"),
                Decimal::ZERO,
            ),
            ksl_line(
                JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("48000.00"), Currency::EUR, "AP"),
                "0L",
                Decimal::ZERO,
                dec("52080.00"),
            ),
        ],
    };
    let doc_2l = JournalEntry {
        id: "ACDOCA-2L-2000-2026-1900004410".into(),
        company: bk_de.clone(),
        posting_date: d(2026, 6, 5),
        document_date: d(2026, 6, 5),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "1900004410".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            ksl_line(
                JournalLine::debit("6450", dec("48000.00"), Currency::EUR, "US GAAP R&D Expense"),
                "2L",
                dec("52080.00"),
                Decimal::ZERO,
            ),
            ksl_line(
                JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("48000.00"), Currency::EUR, "AP"),
                "2L",
                Decimal::ZERO,
                dec("52080.00"),
            ),
        ],
    };
    engine.post_journal(&store, &admin, doc_0l).unwrap();
    engine.post_journal(&store, &admin, doc_2l).unwrap();

    // Default statements operate strictly on 0L (zero double-counting from 2L!).
    let tb_0l = engine.trial_balance(&store, &bk_de, d(2026, 6, 15)).unwrap();
    assert!(tb_0l.is_balanced);
    assert_eq!(tb_0l.total_debits, dec("148000.00"));
    assert_eq!(tb_0l.account_debit_minus_credit("1550"), dec("48000.00"));
    assert_eq!(tb_0l.account_debit_minus_credit("6450"), dec("0.00"));
    assert_eq!(tb_0l.account_debit_minus_credit("2100"), dec("-48000.00")); // NEVER -96000!
    assert_eq!(tb_0l.account_debit_minus_credit("113100"), dec("100000.00"));

    let bs_0l = engine.balance_sheet(&store, &bk_de, d(2026, 6, 15)).unwrap();
    assert!(bs_0l.is_balanced);
    assert_eq!(bs_0l.asset("0000113100"), dec("100000.00"));
    assert_eq!(bs_0l.asset("113100"), dec("100000.00"));
    assert_eq!(bs_0l.asset("1550"), dec("48000.00"));
    assert_eq!(bs_0l.liability("2100"), dec("48000.00"));
    assert_eq!(bs_0l.current_period_net_income, dec("0.00"));
    assert_eq!(bs_0l.total_assets, dec("148000.00"));

    // 2L US GAAP statements cleanly show 6450 expense and 0 in 1550.
    let is_2l = engine
        .income_statement_for_ledger(&store, &bk_de, d(2026, 6, 1), d(2026, 6, 30), "2L")
        .unwrap();
    assert_eq!(is_2l.other_opex, dec("48000.00"));
    assert_eq!(is_2l.net_income, dec("-48000.00"));

    let bs_2l = engine
        .balance_sheet_for_ledger(&store, &bk_de, d(2026, 6, 15), "2L")
        .unwrap();
    assert!(bs_2l.is_balanced);
    assert_eq!(bs_2l.asset("1550"), dec("0.00"));
    assert_eq!(bs_2l.liability("2100"), dec("48000.00"));
    assert_eq!(bs_2l.current_period_net_income, dec("-48000.00"));
    assert_eq!(bs_2l.total_assets, dec("100000.00"));
    assert_eq!(bs_2l.total_liabilities + bs_2l.total_equity, dec("100000.00"));

    // Side-by-side 0L vs 2L comparison in both HSL (EUR) and KSL (USD).
    let cmp = compare_ledgers_0l_vs_2l(&engine, &store, &bk_de, d(2026, 6, 15), None).unwrap();
    assert!(cmp.leading_trial_balance.is_balanced);
    assert!(cmp.parallel_trial_balance.is_balanced);
    assert!(cmp.leading_ksl_balanced);
    assert!(cmp.parallel_ksl_balanced);
    assert_eq!(cmp.leading_total_ksl_debits, dec("160580.00"));
    assert_eq!(cmp.parallel_total_ksl_debits, dec("160580.00"));
    assert_eq!(cmp.accounts_with_differences, 2);

    let r1550 = cmp.account("1550").expect("1550 row");
    assert_eq!(r1550.leading_hsl, dec("48000.00"));
    assert_eq!(r1550.parallel_hsl, dec("0.00"));
    assert_eq!(r1550.delta_hsl, dec("-48000.00"));
    assert_eq!(r1550.leading_ksl, dec("52080.00"));
    assert_eq!(r1550.parallel_ksl, dec("0.00"));
    assert_eq!(r1550.delta_ksl, dec("-52080.00"));
    assert!(r1550.has_difference);

    let r6450 = cmp.account("6450").expect("6450 row");
    assert_eq!(r6450.leading_hsl, dec("0.00"));
    assert_eq!(r6450.parallel_hsl, dec("48000.00"));
    assert_eq!(r6450.delta_hsl, dec("48000.00"));
    assert_eq!(r6450.leading_ksl, dec("0.00"));
    assert_eq!(r6450.parallel_ksl, dec("52080.00"));
    assert_eq!(r6450.delta_ksl, dec("52080.00"));
    assert!(r6450.has_difference);

    let r2100 = cmp.account("2100").expect("2100 row");
    assert_eq!(r2100.leading_hsl, dec("-48000.00"));
    assert_eq!(r2100.parallel_hsl, dec("-48000.00"));
    assert_eq!(r2100.delta_hsl, dec("0.00"));
    assert!(!r2100.has_difference);
}

#[test]
fn test_h6_15_open_items_fbl1n_jpy_partial_clearing_residual_and_realized_fx() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("claudia");
    let bk_jp = CompanyCode::new("3000");
    let engine = FinanceEngine::new("hana-fbl1n");

    // Verify raw HANA JPY TCURX scaling (15425.00 * 100 = 1,542,500 JPY).
    let inv_jpy = (dec("15425.00") * tcurx_scale_factor(0)).normalize();
    assert_eq!(inv_jpy, dec("1542500"));

    // 1. Vendor Invoice 1900004891 (VEND-US-MOOG): $10,000 USD / ¥1,542,500 @ 154.25, cleared by 1500000912.
    let inv = JournalEntry {
        id: "ACDOCA-0L-3000-2026-1900004891".into(),
        company: bk_jp.clone(),
        posting_date: d(2026, 6, 1),
        document_date: d(2026, 6, 1),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "1900004891".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(
                accounts::OUTSIDE_SERVICES_EXPENSE,
                dec("10000.00"),
                Currency::USD,
                "Moog servo testing",
            )
            .with_functional(Currency::JPY, dec("154.25"))
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_doc_type("KR")
                    .with_group_currency(Currency::USD)
                    .with_group_debit(dec("10000.00"))
                    .with_custom("BELNR", "1900004891"),
            ),
            JournalLine::credit(
                accounts::ACCOUNTS_PAYABLE,
                dec("10000.00"),
                Currency::USD,
                "AP Moog Invoice",
            )
            .with_functional(Currency::JPY, dec("154.25"))
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_doc_type("KR")
                    .with_clearing_doc("1500000912")
                    .with_clearing_date(d(2026, 6, 12))
                    .with_group_currency(Currency::USD)
                    .with_group_credit(dec("10000.00"))
                    .with_custom("BELNR", "1900004891")
                    .with_custom("DOCLN", "000002")
                    .with_custom("LIFNR", "VEND-US-MOOG"),
            ),
        ],
    };
    engine.post_journal(&store, &admin, inv).unwrap();

    // 2. Partial Payment 1500000912 on 2026-06-12 @ spot 156.00 JPY/USD:
    //    Clears 1900004891 ($10,000 / ¥1,542,500), pays $6,000 (¥936,000),
    //    recognizes ¥10,500 realized FX loss on 6100, and spawns Residual Item 1500000912/000004
    //    for $4,000.00 / ¥617,000 (REBZG='1900004891')!
    let mut fx_loss_line = JournalLine::debit(
        accounts::FX_REALIZED_GAIN_LOSS,
        Decimal::ZERO,
        Currency::USD,
        "Realized FX loss on partial settlement ($6,000 * (156.00 - 154.25))",
    );
    fx_loss_line.functional_currency = Currency::JPY;
    fx_loss_line.functional_debit = dec("10500");
    fx_loss_line = fx_loss_line.with_dimensions(
        DimensionTags::new()
            .with_ledger("0L")
            .with_doc_type("KZ")
            .with_custom("BELNR", "1500000912")
            .with_custom("DOCLN", "000002"),
    );

    let pay = JournalEntry {
        id: "ACDOCA-0L-3000-2026-1500000912".into(),
        company: bk_jp.clone(),
        posting_date: d(2026, 6, 12),
        document_date: d(2026, 6, 12),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "1500000912".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(
                accounts::ACCOUNTS_PAYABLE,
                dec("10000.00"),
                Currency::USD,
                "Clear original invoice 1900004891",
            )
            .with_functional(Currency::JPY, dec("154.25"))
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_doc_type("KZ")
                    .with_clearing_doc("1500000912")
                    .with_clearing_date(d(2026, 6, 12))
                    .with_group_currency(Currency::USD)
                    .with_group_debit(dec("10000.00"))
                    .with_custom("BELNR", "1500000912")
                    .with_custom("DOCLN", "000001")
                    .with_custom("LIFNR", "VEND-US-MOOG"),
            ),
            fx_loss_line,
            JournalLine::credit(
                accounts::CASH,
                dec("6000.00"),
                Currency::USD,
                "Wire payment $6,000 @ 156.00",
            )
            .with_functional(Currency::JPY, dec("156.00"))
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_doc_type("KZ")
                    .with_group_currency(Currency::USD)
                    .with_group_credit(dec("6000.00"))
                    .with_custom("BELNR", "1500000912")
                    .with_custom("DOCLN", "000003"),
            ),
            JournalLine::credit(
                accounts::ACCOUNTS_PAYABLE,
                dec("4000.00"),
                Currency::USD,
                "Residual open item from 1900004891",
            )
            .with_functional(Currency::JPY, dec("154.25"))
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_doc_type("KZ")
                    .with_residual_ref("1900004891")
                    .with_group_currency(Currency::USD)
                    .with_group_credit(dec("4000.00"))
                    .with_custom("BELNR", "1500000912")
                    .with_custom("DOCLN", "000004")
                    .with_custom("LIFNR", "VEND-US-MOOG"),
            ),
        ],
    };
    engine.post_journal(&store, &admin, pay).unwrap();

    let fbl1n = build_open_items_fbl1n(&engine, &store, &bk_jp, d(2026, 6, 15), "0L").unwrap();
    assert!(fbl1n.reconciles_to_gl);
    assert_eq!(fbl1n.reconciliation_delta, dec("0"));
    assert_eq!(fbl1n.gl_control_balance_functional, dec("617000"));
    assert_eq!(fbl1n.total_open_functional, dec("617000"));
    assert_eq!(fbl1n.total_residual_functional, dec("617000"));
    assert_eq!(
        fbl1n.total_open_by_tx_currency.get(&Currency::USD),
        Some(&dec("4000.00"))
    );
    assert_eq!(fbl1n.cleared_count, 2);
    assert_eq!(fbl1n.residual_count, 1);
    assert_eq!(fbl1n.open_count, 0);
    assert_eq!(fbl1n.total_realized_fx_loss_functional, dec("10500"));
    assert_eq!(fbl1n.total_realized_fx_gain_loss_functional, dec("-10500"));

    let orig = fbl1n
        .items
        .iter()
        .find(|i| i.document_number == "1900004891")
        .expect("original invoice");
    assert_eq!(orig.status, OpenItemStatus::Cleared);
    assert_eq!(orig.clearing_doc.as_deref(), Some("1500000912"));
    assert_eq!(orig.clearing_date, Some(d(2026, 6, 12)));

    let res = fbl1n.residual_items();
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].document_number, "1500000912");
    assert_eq!(res[0].line_item, "000004");
    assert_eq!(res[0].residual_ref.as_deref(), Some("1900004891"));
    assert_eq!(res[0].tx_amount, dec("4000.00"));
    assert_eq!(res[0].functional_amount, dec("617000"));
    assert_eq!(res[0].group_amount, Some(dec("4000.00")));

    // Also verify partial-payment style (¥3,000,000 invoice + ¥2,383,000 partial = ¥617,000 open).
    let store2 = InMemoryEventStore::new();
    let inv2 = JournalEntry {
        id: "JP-INV-3M".into(),
        company: bk_jp.clone(),
        posting_date: d(2026, 6, 2),
        document_date: d(2026, 6, 2),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "1900009001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(
                accounts::OUTSIDE_SERVICES_EXPENSE,
                dec("3000000"),
                Currency::JPY,
                "Domestic invoice",
            ),
            JournalLine::credit(
                accounts::ACCOUNTS_PAYABLE,
                dec("3000000"),
                Currency::JPY,
                "AP open",
            )
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_doc_type("KR")
                    .with_custom("BELNR", "1900009001"),
            ),
        ],
    };
    let part_pay = JournalEntry {
        id: "JP-PART-2383K".into(),
        company: bk_jp.clone(),
        posting_date: d(2026, 6, 10),
        document_date: d(2026, 6, 10),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "1500009002".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(
                accounts::ACCOUNTS_PAYABLE,
                dec("2383000"),
                Currency::JPY,
                "Partial payment",
            )
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_doc_type("KZ")
                    .with_residual_ref("1900009001")
                    .with_custom("BELNR", "1500009002"),
            ),
            JournalLine::credit(accounts::CASH, dec("2383000"), Currency::JPY, "Bank"),
        ],
    };
    engine.post_journal(&store2, &admin, inv2).unwrap();
    engine.post_journal(&store2, &admin, part_pay).unwrap();

    let fbl1n_part = build_open_items_fbl1n(&engine, &store2, &bk_jp, d(2026, 6, 15), "0L").unwrap();
    assert!(fbl1n_part.reconciles_to_gl);
    assert_eq!(fbl1n_part.total_open_functional, dec("617000"));
    assert_eq!(fbl1n_part.gl_control_balance_functional, dec("617000"));
}

#[test]
fn test_h6_16_miro_blocked_invoice_5105610402_and_wrx_gr_ir_aging() {
    // 1. MIRO RBKP/RSEG 5105610402 (SPGRP price block + SPGRM qty block).
    let headers = vec![
        SapRbkpHeader {
            belnr: "5105610402".into(),
            gjahr: 2026,
            bukrs: CompanyCode::new("2000"),
            lifnr: "VEND-SEW".into(),
            vendor_name: "SEW-Eurodrive GmbH".into(),
            budat: d(2026, 6, 11),
            bldat: d(2026, 6, 10),
            waers: Currency::EUR,
            rmwwr: dec("28850.00"),
            rbstat: "5".into(),
            zlspr: "R".into(),
            xblnr: "SEW-2026-8841".into(),
        },
        SapRbkpHeader {
            belnr: "5105610499".into(),
            gjahr: 2026,
            bukrs: CompanyCode::new("2000"),
            lifnr: "VEND-CLEAN".into(),
            vendor_name: "Clean Supplier GmbH".into(),
            budat: d(2026, 6, 12),
            bldat: d(2026, 6, 12),
            waers: Currency::EUR,
            rmwwr: dec("5000.00"),
            rbstat: "5".into(),
            zlspr: "".into(),
            xblnr: "CLN-01".into(),
        },
    ];
    let lines = vec![
        SapRsegLine {
            belnr: "5105610402".into(),
            gjahr: 2026,
            buzei: "0001".into(),
            ebeln: "4500088410".into(),
            ebelp: "0010".into(),
            matnr: "BK-MOTOR-7KW".into(),
            werks: "2010".into(),
            invoiced_qty: dec("10"),
            invoiced_amount: dec("13850.00"), // €1,385/ea vs PO €1,240/ea
            po_unit_price: dec("1240.00"),
            gr_received_qty: dec("10"),
            spgrp: true,
            spgrm: false,
            spgrt: false,
            spgrq: false,
            spgr_manual: false,
        },
        SapRsegLine {
            belnr: "5105610402".into(),
            gjahr: 2026,
            buzei: "0002".into(),
            ebeln: "4500088410".into(),
            ebelp: "0020".into(),
            matnr: "BK-BRAKE-MODULE".into(),
            werks: "2010".into(),
            invoiced_qty: dec("25"),
            invoiced_amount: dec("15000.00"), // €600/ea, 25 billed vs 15 received
            po_unit_price: dec("600.00"),
            gr_received_qty: dec("15"),
            spgrp: false,
            spgrm: true,
            spgrt: false,
            spgrq: false,
            spgr_manual: false,
        },
        SapRsegLine {
            belnr: "5105610499".into(),
            gjahr: 2026,
            buzei: "0001".into(),
            ebeln: "4500088500".into(),
            ebelp: "0010".into(),
            matnr: "BK-BOLT-M10".into(),
            werks: "2010".into(),
            invoiced_qty: dec("100"),
            invoiced_amount: dec("5000.00"),
            po_unit_price: dec("50.00"),
            gr_received_qty: dec("100"),
            spgrp: false,
            spgrm: false,
            spgrt: false,
            spgrq: false,
            spgr_manual: false,
        },
    ];

    let blocked = analyze_miro_blocks(&headers, &lines);
    assert_eq!(blocked.len(), 1);
    let inv = &blocked[0];
    assert_eq!(inv.belnr, "5105610402");
    assert!(inv.is_payment_blocked);
    assert!(inv.has_price_block);
    assert!(inv.has_qty_block);
    assert_eq!(inv.total_price_variance, dec("1450.00"));
    assert_eq!(inv.total_qty_variance, dec("10"));

    assert_eq!(inv.lines[0].buzei, "0001");
    assert_eq!(inv.lines[0].price_variance_amount, dec("1450.00"));
    assert_eq!(inv.lines[0].price_variance_pct, Some(dec("11.69")));
    assert_eq!(inv.lines[0].block_reasons, vec![MiroBlockReason::PriceSpgrp]);

    assert_eq!(inv.lines[1].buzei, "0002");
    assert_eq!(inv.lines[1].qty_variance, dec("10"));
    assert_eq!(inv.lines[1].price_variance_amount, dec("0.00"));
    assert_eq!(
        inv.lines[1].block_reasons,
        vec![MiroBlockReason::QuantitySpgrm]
    );

    // 2. WRX GR/IR Clearing (2110) PO-level aging: 19 open PO lines = €412,850.00
    //    (4 stale lines >90 days = €38,200.00) + 1 cleared PO line, tied 0.00 to ACDOCA 2110.
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("claudia");
    let bk_de = CompanyCode::new("2000");
    let engine = FinanceEngine::new("hana-wrx");

    let post_wrx = |id: &str,
                        date: NaiveDate,
                        ebeln: &str,
                        ebelp: &str,
                        cr_amt: Decimal,
                        dr_amt: Decimal,
                        rldnr: &str| {
        let mut lines = Vec::new();
        let wrx_dims = DimensionTags::new()
            .with_ledger(rldnr)
            .with_tx_key("WRX")
            .with_po_ref(ebeln, Some(ebelp.to_string()));
        if cr_amt > Decimal::ZERO {
            lines.push(
                JournalLine::debit(accounts::INVENTORY_RAW, cr_amt, Currency::EUR, "GR 101")
                    .with_dimensions(DimensionTags::new().with_ledger(rldnr).with_tx_key("BSX")),
            );
            lines.push(
                JournalLine::credit(accounts::GR_IR_CLEARING, cr_amt, Currency::EUR, "WRX GR")
                    .with_dimensions(wrx_dims),
            );
        } else {
            lines.push(
                JournalLine::debit(accounts::GR_IR_CLEARING, dr_amt, Currency::EUR, "WRX IR")
                    .with_dimensions(wrx_dims),
            );
            lines.push(
                JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dr_amt, Currency::EUR, "MIRO AP")
                    .with_dimensions(DimensionTags::new().with_ledger(rldnr)),
            );
        }
        let je = JournalEntry {
            id: id.into(),
            company: bk_de.clone(),
            posting_date: date,
            document_date: date,
            period: FiscalPeriod::from_date(date),
            reference: ebeln.into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines,
        };
        engine.post_journal(&store, &admin, je).unwrap();
    };

    // 4 stale lines > 90 days before 2026-06-15 summing to €38,200.00
    let stale_specs = [
        ("4500080101", "0010", d(2026, 2, 10), dec("10000.00")),
        ("4500080102", "0010", d(2026, 2, 18), dec("9500.00")),
        ("4500080103", "0020", d(2026, 3, 1), dec("11200.00")),
        ("4500080104", "0010", d(2026, 3, 10), dec("7500.00")),
    ];
    for (idx, (po, item, dt, amt)) in stale_specs.iter().enumerate() {
        post_wrx(&format!("WRX-S-{idx}"), *dt, po, item, *amt, Decimal::ZERO, "0L");
    }

    // 5 lines in 61-90 days (€94,650.00)
    let b61_90 = [
        ("4500082001", "0010", d(2026, 3, 25), dec("20000.00")),
        ("4500082002", "0010", d(2026, 3, 30), dec("18650.00")),
        ("4500082003", "0010", d(2026, 4, 2), dec("22000.00")),
        ("4500082004", "0010", d(2026, 4, 5), dec("19000.00")),
        ("4500082005", "0010", d(2026, 4, 10), dec("15000.00")),
    ];
    for (idx, (po, item, dt, amt)) in b61_90.iter().enumerate() {
        post_wrx(&format!("WRX-61-{idx}"), *dt, po, item, *amt, Decimal::ZERO, "0L");
    }

    // 5 lines in 31-60 days (€130,000.00)
    let b31_60 = [
        ("4500084001", "0010", d(2026, 4, 20), dec("26000.00")),
        ("4500084002", "0010", d(2026, 4, 25), dec("24000.00")),
        ("4500084003", "0010", d(2026, 5, 1), dec("30000.00")),
        ("4500084004", "0010", d(2026, 5, 5), dec("25000.00")),
        ("4500084005", "0010", d(2026, 5, 10), dec("25000.00")),
    ];
    for (idx, (po, item, dt, amt)) in b31_60.iter().enumerate() {
        post_wrx(&format!("WRX-31-{idx}"), *dt, po, item, *amt, Decimal::ZERO, "0L");
    }

    // 5 lines in 0-30 days (€150,000.00) -> grand total = 38200 + 94650 + 130000 + 150000 = €412,850.00
    let b0_30 = [
        ("4500088001", "0010", d(2026, 5, 20), dec("30000.00")),
        ("4500088002", "0010", d(2026, 5, 28), dec("35000.00")),
        ("4500088003", "0010", d(2026, 6, 3), dec("28000.00")),
        ("4500088004", "0010", d(2026, 6, 8), dec("27000.00")),
        ("4500088005", "0010", d(2026, 6, 12), dec("30000.00")),
    ];
    for (idx, (po, item, dt, amt)) in b0_30.iter().enumerate() {
        post_wrx(&format!("WRX-00-{idx}"), *dt, po, item, *amt, Decimal::ZERO, "0L");
    }

    // Fully cleared PO line (GR €12,000 + IR €12,000 -> net 0) + 2L decoy (must not leak into 0L!).
    post_wrx("WRX-CLR-GR", d(2026, 6, 1), "4500088999", "0010", dec("12000.00"), Decimal::ZERO, "0L");
    post_wrx("WRX-CLR-IR", d(2026, 6, 4), "4500088999", "0010", Decimal::ZERO, dec("12000.00"), "0L");
    post_wrx("WRX-2L-DECOY", d(2026, 6, 5), "4500099999", "0010", dec("99999.00"), Decimal::ZERO, "2L");

    let aging = build_wrx_gr_ir_aging(&engine, &store, &bk_de, d(2026, 6, 15), "0L").unwrap();
    assert!(aging.reconciles_to_gl);
    assert_eq!(aging.reconciliation_delta, dec("0.00"));
    assert_eq!(aging.open_po_lines.len(), 19);
    assert_eq!(aging.cleared_po_line_count, 1);
    assert_eq!(aging.total_net_balance, dec("412850.00"));
    assert_eq!(aging.gl_2110_balance, dec("412850.00"));
    assert_eq!(aging.bucket_90_plus, dec("38200.00"));
    assert_eq!(aging.bucket_61_90, dec("94650.00"));
    assert_eq!(aging.bucket_31_60, dec("130000.00"));
    assert_eq!(aging.bucket_0_30, dec("150000.00"));
    assert_eq!(aging.stale_90_plus_count, 4);
    assert!(aging
        .open_po_lines
        .iter()
        .filter(|l| l.bucket == GrIrAgingBucket::Days90Plus)
        .all(|l| l.requires_mr11_review));
}

#[test]
fn test_h6_17_consolidation_rassc_and_unrealized_ic_profit_11718() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("claudia");
    let bk_us = CompanyCode::new("1000");
    let bk_de = CompanyCode::new("2000");
    let bk_jp = CompanyCode::new("3000");
    let engine = FinanceEngine::new("hana-cons").with_sap_accounts(&sap_ska1_catalog());
    let gear_part = PartId::new("BK-GEAR-400");

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.085"), d(2026, 6, 1), "TCURR")
        .unwrap();
    fx.add_rate(Currency::USD, Currency::JPY, dec("154.25"), d(2026, 6, 1), "TCURR")
        .unwrap();

    // Seed opening inventory in BK-DE (2000): 8 EA BK-GEAR-400 @ €8,400 = €67,200.
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-OPEN-0L".into(),
                company: bk_de.clone(),
                posting_date: d(2026, 6, 1),
                document_date: d(2026, 6, 1),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "OPEN-DE".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(
                        accounts::INVENTORY_FG,
                        dec("67200.00"),
                        Currency::EUR,
                        "8 EA BK-GEAR-400 @ €8,400",
                    )
                    .with_part(Some(gear_part.clone()), None),
                    JournalLine::credit(
                        accounts::COMMON_STOCK,
                        dec("67200.00"),
                        Currency::EUR,
                        "DE Equity",
                    ),
                ],
            }
            .with_ledger("0L"),
        )
        .unwrap();

    // Parallel 2L journal in BK-DE must NOT leak into 0L consolidation!
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "DE-2L-ONLY".into(),
                company: bk_de.clone(),
                posting_date: d(2026, 6, 5),
                document_date: d(2026, 6, 5),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "2L-ONLY".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit("6450", dec("48000.00"), Currency::EUR, "2L R&D"),
                    JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("48000.00"), Currency::EUR, "2L AP"),
                ],
            }
            .with_ledger("2L"),
        )
        .unwrap();

    // BK-DE (2000) sells 8 EA BK-GEAR-400 to BK-US (1000) @ €12,000/ea (€96,000 IC Rev, €67,200 IC Seller COGS)
    // using SAP RASSC custom dimension & exact KSL ($104,160 / $72,912)!
    let de_ic_sale = JournalEntry {
        id: "DE-IC-SALE-0L".into(),
        company: bk_de.clone(),
        posting_date: d(2026, 6, 10),
        document_date: d(2026, 6, 10),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "IC-2000-1000".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(
                accounts::INTERCOMPANY_RECEIVABLE,
                dec("96000.00"),
                Currency::EUR,
                "IC AR from 1000",
            )
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_group_currency(Currency::USD)
                    .with_group_debit(dec("104160.00"))
                    .with_custom("RASSC", "1000"),
            ),
            JournalLine::credit(
                accounts::INTERCOMPANY_REVENUE,
                dec("96000.00"),
                Currency::EUR,
                "IC Rev 8 EA @ €12,000",
            )
            .with_part(Some(gear_part.clone()), None)
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_group_currency(Currency::USD)
                    .with_group_credit(dec("104160.00"))
                    .with_custom("RASSC", "1000"),
            ),
            JournalLine::debit(
                accounts::INTERCOMPANY_SELLER_COGS,
                dec("67200.00"),
                Currency::EUR,
                "IC Seller COGS 8 EA @ €8,400",
            )
            .with_part(Some(gear_part.clone()), None)
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_group_currency(Currency::USD)
                    .with_group_debit(dec("72912.00"))
                    .with_custom("RASSC", "1000"),
            ),
            JournalLine::credit(
                accounts::INVENTORY_FG,
                dec("67200.00"),
                Currency::EUR,
                "Relieve FG 8 EA",
            )
            .with_part(Some(gear_part.clone()), None)
            .with_dimensions(
                DimensionTags::new()
                    .with_ledger("0L")
                    .with_group_currency(Currency::USD)
                    .with_group_credit(dec("72912.00")),
            ),
        ],
    };
    engine.post_journal(&store, &admin, de_ic_sale).unwrap();

    // BK-US (1000) receives 8 EA @ $13,020/ea ($104,160) from RASSC='2000', sells 5 EA externally
    // (@ $18,000/ea = $90,000 rev, $65,100 COGS), leaving 3 EA ($39,060) unsold in ending stock.
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "US-IC-RECV-0L".into(),
                company: bk_us.clone(),
                posting_date: d(2026, 6, 10),
                document_date: d(2026, 6, 10),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "IC-GR-2000".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(
                        accounts::INVENTORY_FG,
                        dec("104160.00"),
                        Currency::USD,
                        "Receive 8 EA BK-GEAR-400 from 2000",
                    )
                    .with_part(Some(gear_part.clone()), None)
                    .with_dimensions(
                        DimensionTags::new()
                            .with_ledger("0L")
                            .with_custom("RASSC", "2000"),
                    ),
                    JournalLine::credit(
                        accounts::INTERCOMPANY_PAYABLE,
                        dec("104160.00"),
                        Currency::USD,
                        "IC AP to 2000",
                    )
                    .with_dimensions(
                        DimensionTags::new()
                            .with_ledger("0L")
                            .with_custom("RASSC", "2000"),
                    ),
                ],
            },
        )
        .unwrap();

    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "US-EXT-SALE-5EA".into(),
                company: bk_us.clone(),
                posting_date: d(2026, 6, 14),
                document_date: d(2026, 6, 14),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "SO-EXT-5".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("90000.00"), Currency::USD, "Ext cash"),
                    JournalLine::credit(
                        accounts::PRODUCT_REVENUE,
                        dec("90000.00"),
                        Currency::USD,
                        "Ext sale 5 EA",
                    ),
                    JournalLine::debit(accounts::COGS, dec("65100.00"), Currency::USD, "COGS 5 EA")
                        .with_part(Some(gear_part.clone()), None),
                    JournalLine::credit(
                        accounts::INVENTORY_FG,
                        dec("65100.00"),
                        Currency::USD,
                        "Relieve 5 EA",
                    )
                    .with_part(Some(gear_part.clone()), None),
                ],
            }
            .with_ledger("0L"),
        )
        .unwrap();

    // BK-JP (3000) holds JPY cash & equity (3-entity consolidation across 1000/2000/3000).
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "JP-OPEN-0L".into(),
                company: bk_jp.clone(),
                posting_date: d(2026, 6, 1),
                document_date: d(2026, 6, 1),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "OPEN-JP".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("1542500"), Currency::JPY, "JP Cash"),
                    JournalLine::credit(
                        accounts::COMMON_STOCK,
                        dec("1542500"),
                        Currency::JPY,
                        "JP Equity",
                    ),
                ],
            }
            .with_ledger("0L"),
        )
        .unwrap();

    // Path A: Journal/FIFO consolidation + idempotent position enrichment (no double-elimination!).
    let positions = vec![UnrealizedIcInventoryPosition {
        seller: bk_de.clone(),
        buyer: bk_us.clone(),
        part_id: Some(gear_part.clone()),
        unsold_qty: dec("3"),
        transfer_unit_price: dec("12000.00"),
        seller_unit_cost: dec("8400.00"),
        seller_currency: Currency::EUR,
    }];
    let report = engine
        .consolidate_group_for_ledger_with_ic_inventory(
            &store,
            &[bk_us.clone(), bk_de.clone(), bk_jp.clone()],
            Currency::USD,
            &fx,
            d(2026, 6, 1),
            d(2026, 6, 15),
            "0L",
            &positions,
        )
        .unwrap();

    assert!(report.balance_sheet.is_balanced);
    assert_eq!(report.balance_sheet.balance_difference, dec("0.00"));
    assert!(report.unmatched_intercompany.is_empty());
    assert_eq!(report.balance_sheet.intercompany_arap_eliminated, dec("104160.00"));
    assert_eq!(
        report.income_statement.intercompany_revenue_eliminated,
        dec("104160.00")
    );
    // Exact $11,718.00 unrealized IC profit in 3 EA ending inventory (3 * €3,600 * 1.085)!
    assert_eq!(report.total_unrealized_ic_profit_eliminated(), dec("11718.00"));
    assert_eq!(
        report
            .balance_sheet
            .assets
            .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM)),
        Some(&dec("-11718.00"))
    );
    // Net consolidated FG inventory = $39,060 - $11,718 = $27,342.00 (= 3 * €8,400 * 1.085)!
    let fg = report
        .balance_sheet
        .assets
        .get(&AccountCode::from(accounts::INVENTORY_FG))
        .copied()
        .unwrap_or(Decimal::ZERO);
    let elim = report
        .balance_sheet
        .assets
        .get(&AccountCode::from(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM))
        .copied()
        .unwrap_or(Decimal::ZERO);
    assert_eq!(fg + elim, dec("27342.00"));
    // Consolidated COGS = 5 * €8,400 * 1.085 = $45,570.00; Consolidated Net Income = $90,000 - $45,570 = $44,430.00!
    assert_eq!(report.income_statement.statement.total_revenue, dec("90000.00"));
    assert_eq!(report.income_statement.statement.cogs, dec("45570.00"));
    assert_eq!(report.income_statement.statement.net_income, dec("44430.00"));
    // 2L R&D expense (€48k) did NOT leak into 0L consolidation!
    assert_eq!(report.income_statement.statement.other_opex, dec("0.00"));

    // Path B: Billing-only 4050/5050 IC entries + explicit UnrealizedIcInventoryPosition elimination.
    let store_b = InMemoryEventStore::new();
    engine
        .post_journal(
            &store_b,
            &admin,
            JournalEntry {
                id: "DE-IC-BILL".into(),
                company: bk_de.clone(),
                posting_date: d(2026, 6, 10),
                document_date: d(2026, 6, 10),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "IC-BILL".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("96000.00"), Currency::EUR, "IC AR")
                        .with_dimensions(DimensionTags::new().with_ledger("0L").with_custom("RASSC", "1000")),
                    JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec("96000.00"), Currency::EUR, "IC Rev")
                        .with_dimensions(DimensionTags::new().with_ledger("0L").with_custom("RASSC", "1000")),
                    JournalLine::debit(accounts::COGS, dec("67200.00"), Currency::EUR, "Std COGS"),
                    JournalLine::credit(accounts::INVENTORY_FG, dec("67200.00"), Currency::EUR, "Relieve FG"),
                ],
            },
        )
        .unwrap();
    engine
        .post_journal(
            &store_b,
            &admin,
            JournalEntry {
                id: "US-IC-PUR".into(),
                company: bk_us.clone(),
                posting_date: d(2026, 6, 10),
                document_date: d(2026, 6, 10),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "IC-AP".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::INTERCOMPANY_COGS, dec("104160.00"), Currency::USD, "IC COGS")
                        .with_dimensions(DimensionTags::new().with_ledger("0L").with_custom("RASSC", "2000")),
                    JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("104160.00"), Currency::USD, "IC AP")
                        .with_dimensions(DimensionTags::new().with_ledger("0L").with_custom("RASSC", "2000")),
                ],
            },
        )
        .unwrap();

    let rep_b_before = engine
        .consolidate_group_for_ledger(
            &store_b,
            &[bk_us.clone(), bk_de.clone()],
            Currency::USD,
            &fx,
            d(2026, 6, 1),
            d(2026, 6, 15),
            "0L",
        )
        .unwrap();
    let rep_b_after = engine
        .consolidate_group_for_ledger_with_ic_inventory(
            &store_b,
            &[bk_us, bk_de],
            Currency::USD,
            &fx,
            d(2026, 6, 1),
            d(2026, 6, 15),
            "0L",
            &positions,
        )
        .unwrap();
    assert!(rep_b_after.balance_sheet.is_balanced);
    assert_eq!(rep_b_after.balance_sheet.balance_difference, dec("0.00"));
    assert_eq!(rep_b_after.total_unrealized_ic_profit_eliminated(), dec("11718.00"));
    assert_eq!(
        rep_b_after.balance_sheet.total_assets,
        rep_b_before.balance_sheet.total_assets - dec("11718.00")
    );
    assert_eq!(
        rep_b_after.income_statement.statement.net_income,
        rep_b_before.income_statement.statement.net_income - dec("11718.00")
    );
    let elim_rec = &rep_b_after.unrealized_ic_profit_eliminations[0];
    assert_eq!(elim_rec.unsold_qty, Some(dec("3")));
    assert_eq!(elim_rec.unit_ic_margin_local, Some(dec("3600.00")));
    assert_eq!(elim_rec.unrealized_profit_local, Some(dec("10800.00")));
    assert_eq!(elim_rec.fx_rate, dec("1.085"));
    assert_eq!(elim_rec.eliminated_amount, dec("11718.00"));
}

#[test]
fn test_h6_17_controlling_pnl_dual_book_assets_and_material_ledger_pup() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("claudia");
    let bk_de = CompanyCode::new("2000");
    let engine = FinanceEngine::new("hana-co").with_sap_accounts(&sap_ska1_catalog());

    // 1. Controlling P&L sliced by RCNTR, PRCTR, PS_POSID (WBS), and ZZ_PRODUCT_LINE.
    let mut rev_line = JournalLine::credit(
        "0000410000",
        dec("180000.00"),
        Currency::EUR,
        "Chevron offshore actuators",
    )
    .with_wbs(Some(WbsId::new("P-2026-CHEV-01")))
    .with_dimensions(
        DimensionTags::new()
            .with_ledger("0L")
            .with_profit_center("PC-DRIVES")
            .with_segment("OFFSHORE")
            .with_group_currency(Currency::USD)
            .with_group_credit(dec("195300.00"))
            .with_custom("ZZ_PRODUCT_LINE", "ACTUATORS"),
    );
    rev_line.cost_center = Some(CostCenter::new("CC-2010-ASM"));

    let mut cogs_line = JournalLine::debit(
        "0000511000",
        dec("112000.00"),
        Currency::EUR,
        "Actuator COGS",
    )
    .with_wbs(Some(WbsId::new("P-2026-CHEV-01")))
    .with_dimensions(
        DimensionTags::new()
            .with_ledger("0L")
            .with_profit_center("PC-DRIVES")
            .with_segment("OFFSHORE")
            .with_group_currency(Currency::USD)
            .with_group_debit(dec("121520.00"))
            .with_custom("ZZ_PRODUCT_LINE", "ACTUATORS"),
    );
    cogs_line.cost_center = Some(CostCenter::new("CC-2010-ASM"));

    let mut opex_line = JournalLine::debit(
        accounts::PAYROLL_EXPENSE,
        dec("14000.00"),
        Currency::EUR,
        "Assembly labor overhead",
    )
    .with_wbs(Some(WbsId::new("P-2026-CHEV-01")))
    .with_dimensions(
        DimensionTags::new()
            .with_ledger("0L")
            .with_profit_center("PC-DRIVES")
            .with_segment("OFFSHORE")
            .with_group_currency(Currency::USD)
            .with_group_debit(dec("15190.00"))
            .with_custom("ZZ_PRODUCT_LINE", "ACTUATORS"),
    );
    opex_line.cost_center = Some(CostCenter::new("CC-2010-ASM"));

    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "CO-ACTUATORS-01".into(),
                company: bk_de.clone(),
                posting_date: d(2026, 6, 10),
                document_date: d(2026, 6, 10),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "CO-ACT-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::ACCOUNTS_RECEIVABLE, dec("180000.00"), Currency::EUR, "AR")
                        .with_dimensions(DimensionTags::new().with_ledger("0L")),
                    rev_line,
                    cogs_line,
                    opex_line,
                    JournalLine::credit(accounts::CASH, dec("126000.00"), Currency::EUR, "Cash offset")
                        .with_dimensions(DimensionTags::new().with_ledger("0L")),
                ],
            },
        )
        .unwrap();

    // Second product line (MANIFOLDS) to prove slice filtering isolates ACTUATORS cleanly.
    let mut mani_rev = JournalLine::credit("0000410000", dec("50000.00"), Currency::EUR, "Manifolds")
        .with_dimensions(
            DimensionTags::new()
                .with_ledger("0L")
                .with_profit_center("PC-SKIDS")
                .with_custom("ZZ_PRODUCT_LINE", "MANIFOLDS"),
        );
    mani_rev.cost_center = Some(CostCenter::new("CC-2010-FAB"));
    engine
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "CO-MANIFOLDS-01".into(),
                company: bk_de.clone(),
                posting_date: d(2026, 6, 11),
                document_date: d(2026, 6, 11),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: "CO-MAN-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("50000.00"), Currency::EUR, "Cash")
                        .with_dimensions(DimensionTags::new().with_ledger("0L")),
                    mani_rev,
                ],
            },
        )
        .unwrap();

    let full_co = build_controlling_pnl(
        &engine,
        &store,
        &bk_de,
        d(2026, 6, 1),
        d(2026, 6, 30),
        "0L",
        &ControllingPnlFilter::default(),
    )
    .unwrap();
    assert_eq!(full_co.total_revenue, dec("230000.00"));
    assert_eq!(full_co.total_cogs, dec("112000.00"));
    assert_eq!(full_co.total_opex, dec("14000.00"));
    assert_eq!(full_co.net_margin, dec("104000.00"));

    let cc_asm = full_co.cost_center("CC-2010-ASM").expect("CC-2010-ASM");
    assert_eq!(cc_asm.revenue, dec("180000.00"));
    assert_eq!(cc_asm.cogs, dec("112000.00"));
    assert_eq!(cc_asm.opex_and_other_expenses, dec("14000.00"));
    assert_eq!(cc_asm.net_margin, dec("54000.00"));
    assert_eq!(cc_asm.margin_pct, Some(dec("30.00")));
    assert_eq!(cc_asm.net_margin_ksl, Some(dec("58590.00")));

    assert_eq!(full_co.profit_center("PC-DRIVES").unwrap().net_margin, dec("54000.00"));
    assert_eq!(full_co.wbs("P-2026-CHEV-01").unwrap().net_margin, dec("54000.00"));
    assert_eq!(full_co.product_line("ACTUATORS").unwrap().net_margin, dec("54000.00"));
    assert_eq!(full_co.product_line("MANIFOLDS").unwrap().revenue, dec("50000.00"));

    // Explicit multi-dimensional filter isolates exact intersection.
    let filtered_co = build_controlling_pnl(
        &engine,
        &store,
        &bk_de,
        d(2026, 6, 1),
        d(2026, 6, 30),
        "0L",
        &ControllingPnlFilter::default()
            .with_cost_center("CC-2010-ASM")
            .with_profit_center("PC-DRIVES")
            .with_wbs("P-2026-CHEV-01")
            .with_product_line("ACTUATORS"),
    )
    .unwrap();
    assert_eq!(filtered_co.total_revenue, dec("180000.00"));
    assert_eq!(filtered_co.net_margin, dec("54000.00"));
    assert_eq!(filtered_co.by_product_line.len(), 1);

    // 2. Dual-Book Fixed Assets (ANLA/ANLC): Asset 000001000420 (€420k IFRS vs €318k Tax/HGB = €102k).
    let assets = vec![SapAnlaAsset {
        bukrs: bk_de.clone(),
        anln1: "000001000420".into(),
        anln2: "0000".into(),
        anlkl: "2000".into(),
        txt50: "DMG Mori DMU 75 monoBLOCK 5-Axis".into(),
        aktiv: d(2023, 1, 1),
        kostl: Some("CC-2010-ASM".into()),
        currency: Currency::EUR,
    }];
    let anlc_values = vec![
        SapAnlcValue {
            bukrs: bk_de.clone(),
            anln1: "000001000420".into(),
            anln2: "0000".into(),
            gjahr: 2026,
            afabe: "01".into(),
            ledger: "0L".into(),
            depreciation_key: "LINR".into(),
            useful_life_years: 10,
            kansw: dec("600000.00"),
            answl: Decimal::ZERO,
            knafa: dec("-150000.00"), // SAP native negative accum depr
            nafap: dec("-30000.00"),
        },
        SapAnlcValue {
            bukrs: bk_de.clone(),
            anln1: "000001000420".into(),
            anln2: "0000".into(),
            gjahr: 2026,
            afabe: "30".into(),
            ledger: "2L".into(),
            depreciation_key: "DG20".into(),
            useful_life_years: 7,
            kansw: dec("600000.00"),
            answl: Decimal::ZERO,
            knafa: dec("-240000.00"),
            nafap: dec("-42000.00"),
        },
    ];
    let aa_report = build_dual_book_assets(
        &bk_de,
        2026,
        "01",
        "30",
        &assets,
        &anlc_values,
        Some(dec("0.30")),
    )
    .unwrap();
    let dmg = aa_report.asset("1000420").expect("DMG Mori by ALPHA lookup");
    assert_eq!(dmg.anln1, "000001000420");
    assert_eq!(dmg.acquisition_cost, dec("600000.00"));
    assert_eq!(dmg.book_accum_depr, dec("180000.00"));
    assert_eq!(dmg.book_nbv, dec("420000.00"));
    assert_eq!(dmg.tax_accum_depr, dec("282000.00"));
    assert_eq!(dmg.tax_nbv, dec("318000.00"));
    assert_eq!(dmg.nbv_basis_delta, dec("102000.00"));
    assert_eq!(dmg.accum_depr_delta, dec("102000.00"));
    assert_eq!(dmg.deferred_tax_impact, Some(dec("30600.00")));
    assert_eq!(aa_report.total_basis_delta, dec("102000.00"));

    // 3. Material Ledger Actual Costing (CKMLHD/CKMLCR): BK-GEAR-400 PUP = €8,942.50!
    let ml_headers = vec![SapCkmlhdRecord {
        kalnr: "000100042100".into(),
        matnr: "BK-GEAR-400".into(),
        bwkey: "2010".into(),
        description: "Planetary Servo Gearhead 400".into(),
    }];
    let ml_records = vec![SapCkmlcrRecord {
        kalnr: "000100042100".into(),
        bdatj: 2026,
        poper: 6,
        curtp: "10".into(),
        waers: Currency::EUR,
        vprsv: "S".into(),
        peinh: dec("1"),
        stprs: dec("8400.00"),
        prd_single_level: dec("6850.00"), // +€342.50/ea single-level labor/machining variance
        pry_multi_level: dec("4000.00"),  // +€200.00/ea multi-level steel casting variance
        kdm_fx_diff: Decimal::ZERO,
        ending_inventory_qty: dec("20"),
        cumulative_qty: dec("20"),
        reported_pvprs: Some(dec("8942.50")),
    }];
    let ml_report = build_material_ledger_pup(
        "2010",
        2026,
        6,
        &ml_headers,
        &ml_records,
        Some(dec("178850.00")),
    )
    .unwrap();
    assert!(ml_report.ties_to_ending_inventory);
    assert_eq!(ml_report.gl_tie_out_delta, Some(dec("0.00")));
    let gear = ml_report.material("BK-GEAR-400").expect("BK-GEAR-400");
    assert_eq!(gear.standard_unit_price, dec("8400.00"));
    assert_eq!(gear.single_level_variance_per_unit, dec("342.50"));
    assert_eq!(gear.multi_level_variance_per_unit, dec("200.00"));
    assert_eq!(gear.total_variance_per_unit, dec("542.50"));
    assert_eq!(gear.periodic_unit_price, dec("8942.50"));
    assert_eq!(gear.pup_tie_out_delta, Some(dec("0.00")));
    assert_eq!(gear.ending_inventory_standard_value, dec("168000.00"));
    assert_eq!(gear.ending_inventory_variance_allocated, dec("10850.00"));
    assert_eq!(gear.ending_inventory_actual_value, dec("178850.00"));
}

#[test]
fn test_legacy_4digit_coa_zero_regression() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("voss-owner");
    let co = CompanyCode::new("US01");
    let engine = FinanceEngine::new("legacy-4digit");

    // Standard untagged 4-digit industrial journals default cleanly to "0L".
    let seed = JournalEntry {
        id: "JE-LEG-01".into(),
        company: co.clone(),
        posting_date: d(2026, 3, 1),
        document_date: d(2026, 3, 1),
        period: FiscalPeriod::new(2026, 3).unwrap(),
        reference: "SEED".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("50000.00"), Currency::USD, "Seed cash"),
            JournalLine::credit(accounts::COMMON_STOCK, dec("50000.00"), Currency::USD, "Equity"),
        ],
    };
    assert_eq!(seed.ledger(), "0L");
    engine.post_journal(&store, &admin, seed).unwrap();

    let sale = JournalEntry {
        id: "JE-LEG-02".into(),
        company: co.clone(),
        posting_date: d(2026, 3, 15),
        document_date: d(2026, 3, 15),
        period: FiscalPeriod::new(2026, 3).unwrap(),
        reference: "INV-100".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: admin.id.clone(),
        lines: vec![
            JournalLine::debit(accounts::CASH, dec("12000.00"), Currency::USD, "Cash sale"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec("12000.00"), Currency::USD, "Rev"),
        ],
    };
    engine.post_journal(&store, &admin, sale).unwrap();

    let tb = engine.trial_balance(&store, &co, d(2026, 3, 31)).unwrap();
    assert!(tb.is_balanced);
    assert_eq!(tb.total_debits, dec("62000.00"));

    let is = engine
        .income_statement(&store, &co, d(2026, 3, 1), d(2026, 3, 31))
        .unwrap();
    assert_eq!(is.product_revenue, dec("12000.00"));
    assert_eq!(is.net_income, dec("12000.00"));

    let bs = engine.balance_sheet(&store, &co, d(2026, 3, 31)).unwrap();
    assert!(bs.is_balanced);
    assert_eq!(bs.asset(accounts::CASH), dec("62000.00"));
    assert_eq!(bs.total_equity, dec("62000.00"));

    let cf = engine
        .cash_flow_statement(&store, &co, d(2026, 3, 1), d(2026, 3, 31))
        .unwrap();
    assert!(cf.reconciles_to_gl);
    assert_eq!(cf.ending_cash, dec("62000.00"));
}
