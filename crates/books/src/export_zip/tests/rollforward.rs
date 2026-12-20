use super::*;

const OPENING: &str = "Beginning Inventory";
const PURCHASES: &str = "Purchases (Materials & Merchandise)";
const LABOR: &str = "Cost of Direct Labor";
const OTHER: &str = "Subcontract, Overhead & Production Variances";
const DIRECT: &str = "Direct Costs Expensed Without Inventory";
const AVAILABLE: &str = "Goods Available for Sale";
const ENDING: &str = "Less: Ending Inventory";
const CALCULATED: &str = "Calculated Cost of Goods Sold (Rollforward)";
const RECORDED: &str = "GL Recorded Cost of Goods Sold";
const DIFFERENCE: &str = "Rollforward vs GL Variance";

fn shop() -> (TempDir, BooksWorkspace) {
    let dir = TempDir::new().unwrap();
    let ws = testing::books(dir.path().join("shop"), testing::company("SHOP", "Garden Shop")).unwrap();
    (dir, ws)
}

fn post(ws: &BooksWorkspace, date: NaiveDate, id: &str, amounts: &[(&str, &str)]) {
    let actor = ActionSignOff::owner_confirmed("owner")
        .require_confirmed(ws.company(), "books.journal.post")
        .unwrap();
    let lines = amounts
        .iter()
        .map(|&(account, amount)| {
            let value = dec(amount);
            if value < Decimal::ZERO {
                JournalLine::credit(account, -value, Currency::USD, id)
            } else {
                JournalLine::debit(account, value, Currency::USD, id)
            }
        })
        .collect();
    build_finance_engine(ws)
        .unwrap()
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: id.into(),
                company: ws.company().clone(),
                posting_date: date,
                document_date: date,
                period: FiscalPeriod::from_date(date),
                reference: id.into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines,
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();
}

fn parse_schedule(csv: &str) -> BTreeMap<String, String> {
    let mut rows = BTreeMap::new();
    for row in csv::Reader::from_reader(csv.as_bytes()).records() {
        let row = row.unwrap();
        assert!(rows.insert(row[0].to_string(), row[2].to_string()).is_none());
    }
    rows
}

fn quarter(ws: &BooksWorkspace) -> BTreeMap<String, String> {
    let from = nd(2026, 7, 1);
    let to = nd(2026, 9, 30);
    let engine = build_finance_engine(ws).unwrap();
    let stmts = financial_statements(ws, from, to, AccountingBasis::Accrual).unwrap();
    let all_entries = engine.load_journal_entries(ws.store(), ws.company()).unwrap();
    let catalog = export_accounts(ws, engine.coa(), &all_entries, to).unwrap();
    let (csv, _) =
        build_cogs_rollforward_csv(ws, &catalog, engine.coa(), &stmts, &all_entries).unwrap();
    parse_schedule(&csv)
}

#[test]
fn receipt_and_check_paid_directly_to_cost_of_sales() {
    let (_dir, ws) = shop();
    post(&ws, nd(2026, 9, 1), "CAPITAL", &[("1100", "2000"), ("3000", "-2000")]);
    post(&ws, nd(2026, 9, 10), "SALE", &[("1100", "300"), ("4000", "-300")]);
    post(&ws, nd(2026, 9, 14), "RECEIPT", &[("5000", "41.25"), ("1100", "-41.25")]);
    post(&ws, nd(2026, 9, 28), "CHECK-102", &[("5000", "75"), ("1100", "-75")]);
    post(&ws, nd(2026, 9, 30), "BANK-FEE", &[("6210", "4"), ("1100", "-4")]);
    post(&ws, nd(2026, 10, 1), "NEXT", &[("5000", "9"), ("1100", "-9")]);

    let rows = quarter(&ws);
    for row in [OPENING, PURCHASES, LABOR, OTHER, ENDING, DIFFERENCE] {
        assert_eq!(rows[row], "0.00", "{row}");
    }
    for row in [DIRECT, AVAILABLE, CALCULATED, RECORDED] {
        assert_eq!(rows[row], "116.25", "{row}");
    }
}

#[test]
fn opening_stock_supplier_refund_and_customer_return_keep_their_own_costs() {
    let (_dir, ws) = shop();
    post(&ws, nd(2026, 6, 30), "PRIOR", &[("1300", "100"), ("2100", "-100")]);
    let date = nd(2026, 7, 1);
    post(&ws, date, "OPEN-PERIOD", &[("1300", "20"), ("3000", "-20")]);
    post(&ws, date, "PURCHASE", &[("1300", "60"), ("2100", "-60")]);
    post(&ws, date, "SUPPLIER-CREDIT", &[("2100", "12"), ("1300", "-12")]);
    post(&ws, date, "TRANSFER", &[("1320", "35"), ("1300", "-35")]);
    post(&ws, date, "SHIP", &[("5000", "30"), ("1320", "-30")]);
    post(&ws, date, "RETURN", &[
        ("1320", "8"), ("5000", "-8"), ("4000", "24"), ("1100", "-24"),
    ]);

    let rows = quarter(&ws);
    assert_eq!(rows[OPENING], "120.00");
    assert_eq!(rows[PURCHASES], "48.00");
    assert_eq!(rows[DIRECT], "0.00");
    assert_eq!(rows[ENDING], "146.00");
    assert_eq!(rows[CALCULATED], "22.00");
    assert_eq!(rows[RECORDED], "22.00");
    assert_eq!(rows[DIFFERENCE], "0.00");
}

#[test]
fn reversals_reduce_the_original_categories_in_the_period_posted() {
    let (_dir, ws) = shop();
    let prior = nd(2026, 6, 30);
    post(&ws, prior, "PRIOR-PURCHASE", &[("1300", "20"), ("2100", "-20")]);
    post(&ws, prior, "PRIOR-CHECK", &[("5000", "15"), ("1100", "-15")]);
    post(&ws, prior, "PRIOR-SALE", &[("5000", "10"), ("1300", "-10")]);
    post(&ws, prior, "PRIOR-BUILD", &[("1310", "22"), ("5200", "-12"), ("5210", "-10")]);
    post(&ws, nd(2026, 7, 1), "VOID-CHECK", &[("5000", "9"), ("1100", "-9")]);
    post(&ws, nd(2026, 7, 1), "OPEN-STOCK", &[("1300", "6"), ("3000", "-6")]);
    let actor = ActionSignOff::owner_confirmed("owner")
        .require_confirmed(ws.company(), "books.journal.reverse")
        .unwrap();
    let engine = build_finance_engine(&ws).unwrap();
    for id in ["PRIOR-CHECK", "PRIOR-SALE", "PRIOR-BUILD", "PRIOR-PURCHASE", "VOID-CHECK", "OPEN-STOCK"] {
        engine
            .reverse_journal_for_company(ws.store(), &actor, ws.company(), id, nd(2026, 7, 2))
            .unwrap();
    }

    let rows = quarter(&ws);
    assert_eq!(rows[OPENING], "32.00");
    assert_eq!(rows[PURCHASES], "-20.00");
    assert_eq!(rows[DIRECT], "-15.00");
    assert_eq!(rows[LABOR], "-12.00");
    assert_eq!(rows[OTHER], "-10.00");
    assert_eq!(rows[ENDING], "0.00");
    assert_eq!(rows[CALCULATED], "-25.00");
    assert_eq!(rows[RECORDED], "-25.00");
    assert_eq!(rows[DIFFERENCE], "0.00");
}

#[test]
fn split_costs_and_manufacturing_leave_a_stock_write_off_visible_once() {
    let (_dir, ws) = shop();
    let date = nd(2026, 8, 5);
    post(&ws, date, "MATERIALS", &[("1300", "40"), ("2100", "-40")]);
    post(&ws, date, "BUILD", &[("1310", "30"), ("5200", "-20"), ("5210", "-10")]);
    post(&ws, date, "SUBCONTRACT", &[("5020", "15"), ("2100", "-15")]);
    post(&ws, date, "WARRANTY", &[("5620", "5"), ("1100", "-5")]);
    post(&ws, date, "SPLIT", &[("5000", "30"), ("1300", "-22"), ("1100", "-8")]);
    post(&ws, date, "WRITE-OFF", &[("5120", "10"), ("1300", "-10")]);

    let rows = quarter(&ws);
    assert_eq!(rows[PURCHASES], "40.00");
    assert_eq!(rows[LABOR], "20.00");
    assert_eq!(rows[OTHER], "25.00");
    assert_eq!(rows[DIRECT], "13.00");
    assert_eq!(rows[ENDING], "38.00");
    assert_eq!(rows[CALCULATED], "60.00");
    assert_eq!(rows[RECORDED], "50.00");
    assert_eq!(rows[DIFFERENCE], "10.00");
}

#[test]
fn customer_cash_cannot_cover_a_loss_or_erase_an_unrelated_supplier_credit() {
    let (_dir, ws) = shop();
    let date = nd(2026, 7, 1);
    post(&ws, date, "OPEN-SHELF", &[("1300", "100"), ("3000", "-100")]);
    post(&ws, date, "TILL", &[
        ("1100", "35"), ("4000", "-32"), ("2200", "-3"),
        ("5000", "20"), ("1300", "-20"),
        ("5120", "10"), ("1300", "-10"),
        ("1100", "12"), ("1300", "-12"),
    ]);
    post(&ws, date, "REFUND-AND-RESTOCK", &[
        ("4000", "18"), ("1100", "-18"),
        ("1300", "8"), ("5000", "-8"),
        ("1300", "5"), ("1100", "-5"),
    ]);

    let rows = quarter(&ws);
    assert_eq!(rows[PURCHASES], "-7.00");
    assert_eq!(rows[DIRECT], "0.00");
    assert_eq!(rows[ENDING], "71.00");
    assert_eq!(rows[CALCULATED], "22.00");
    assert_eq!(rows[RECORDED], "12.00");
    assert_eq!(rows[DIFFERENCE], "10.00");
}

#[test]
fn statements_and_exports_name_stock_accounts_outside_the_manual_chart() {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_master::MasterStore;
    use bomcad_platform_db::TenantDb;

    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("SHOP");
    let profile = BusinessProfile::SmbGeneral;
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::seed_coa_for_profile(tx, company.as_str(), profile)?;
        Ok(())
    })
    .unwrap();
    let ws = BooksWorkspace::open_on_tenant_db(
        db, company, dir.path().join("attachments"), Some(profile),
    )
    .unwrap();
    crate::rename_account(&ws, crate::RenameAccountRequest {
        code: "1120".into(),
        new_name: "Front counter till".into(),
        sign_off: ActionSignOff::owner_confirmed("owner"),
    }).unwrap();
    let manual = load_accounts_catalog(&ws).unwrap();
    for code in ["1300", "2110", "5120"] {
        assert!(!manual.contains_key(&AccountCode::from(code)));
    }

    let date = nd(2026, 7, 1);
    post(&ws, date, "OPEN-SHELF", &[("1300", "100"), ("3000", "-100")]);
    post(&ws, date, "RECEIVE", &[("1300", "60"), ("2110", "-60")]);
    post(&ws, date, "SEND-BACK", &[("2110", "12"), ("1300", "-12")]);
    post(&ws, date, "SALE", &[("1120", "45"), ("4000", "-45")]);
    post(&ws, date, "DELIVER", &[("5000", "30"), ("1300", "-30")]);
    post(&ws, date, "CREDIT", &[("4000", "12"), ("1200", "-12")]);
    post(&ws, date, "RESTOCK", &[("1300", "8"), ("5000", "-8")]);
    post(&ws, nd(2026, 8, 4), "COUNT", &[("5120", "10"), ("1300", "-10")]);

    for basis in [AccountingBasis::Accrual, AccountingBasis::Cash] {
        let statements = financial_statements(&ws, date, nd(2026, 9, 30), basis).unwrap();
        let sheet = statements.balance_sheet_classification.unwrap();
        let named = |code: &str, name: &str| {
            assert_eq!(statements.account_names[&AccountCode::from(code)], name);
            let line = sheet.current_assets.iter().chain(&sheet.current_liabilities)
                .find(|line| line.account_code.as_str() == code).unwrap();
            assert_eq!(line.account_name, name);
            line.balance
        };
        assert_eq!(named("1120", "Front counter till"), dec("45"));
        assert_eq!(named("1300", "Raw Material Inventory"), dec("116"));
        if basis == AccountingBasis::Accrual {
            assert_eq!(named("2110", "GR/IR Clearing"), dec("48"));
        }
    }

    // Unsupported GL-only inventory must fail closed on full CPA export and period close.
    assert!(
        build_accountant_zip_bytes_extended(&ws, date, nd(2026, 9, 30), "smb_general", true)
            .is_err(),
        "unsupported GL 1300 without stock layers must fail closed on CPA export"
    );

    let to = nd(2026, 9, 30);
    let engine = build_finance_engine(&ws).unwrap();
    let stmts = financial_statements(&ws, date, to, AccountingBasis::Accrual).unwrap();
    let all_entries = engine.load_journal_entries(ws.store(), ws.company()).unwrap();
    let catalog = export_accounts(&ws, engine.coa(), &all_entries, to).unwrap();
    let enrich = build_gl_enrichment(&ws, &all_entries).unwrap();

    let (cogs_csv, _) =
        build_cogs_rollforward_csv(&ws, &catalog, engine.coa(), &stmts, &all_entries).unwrap();
    let rows = parse_schedule(&cogs_csv);
    assert_eq!(rows[OPENING], "100.00");
    assert_eq!(rows[PURCHASES], "48.00");
    assert_eq!(rows[DIRECT], "0.00");
    assert_eq!(rows[ENDING], "116.00");
    assert_eq!(rows[CALCULATED], "32.00");
    assert_eq!(rows[RECORDED], "22.00");
    assert_eq!(rows[DIFFERENCE], "10.00");

    let pl = build_accrual_pl_csv(
        &catalog,
        engine.coa(),
        &all_entries,
        &stmts.income_statement,
        "smb_general",
    )
    .unwrap();
    assert!(pl.contains("Total,,Total Cost of Goods Sold,,-22.00"), "{pl}");
    assert!(pl.contains("Summary,,Gross Profit,,11.00"), "{pl}");
    assert!(pl.contains("Inventory and Production Variances,5120,Scrap and Cycle-Count Variance,"), "{pl}");
    assert!(pl.contains("Net Income,,Net Accrual Income,,1.00"), "{pl}");
    let bs = build_balance_sheet_csv(&catalog, &stmts.balance_sheet, stmts.balance_sheet_basis).unwrap();
    assert!(bs.contains("Asset,1120,Front counter till,Asset,45.00"), "{bs}");
    assert!(bs.contains("Asset,1300,Raw Material Inventory,Asset,116.00"), "{bs}");
    assert!(bs.contains("Liability,2110,GR/IR Clearing,Clearing,48.00"), "{bs}");
    let gl = build_gl_detail_csv(&catalog, &all_entries, &enrich, date, to).unwrap();
    assert!(gl.contains(",5120,Scrap and Cycle-Count Variance,"), "{gl}");
    assert!(gl.contains(",4000,Sales & Product Revenue,"), "{gl}");
    let bridge = build_cash_to_accrual_bridge_csv(
        &ws,
        &catalog,
        &stmts.income_statement,
        date,
        to,
    )
    .unwrap();
    assert!(bridge.contains(",5120,Scrap and Cycle-Count Variance,-10.00,"), "{bridge}");
    assert_eq!(load_accounts_catalog(&ws).unwrap(), manual);
}

#[test]
fn a_multi_year_report_keeps_the_name_of_last_years_sales() {
    let (_dir, ws) = shop();
    let start = nd(2025, 12, 31);
    post(&ws, start, "MARKET", &[("1100", "36"), ("4000", "-36")]);
    crate::rename_account(&ws, crate::RenameAccountRequest {
        code: "4000".into(),
        new_name: "Farmers market sales".into(),
        sign_off: ActionSignOff::owner_confirmed("owner"),
    }).unwrap();
    for basis in [AccountingBasis::Accrual, AccountingBasis::Cash] {
        let statements = financial_statements(&ws, start, nd(2026, 1, 1), basis).unwrap();
        let sales = AccountCode::from("4000");
        assert!(!statements.trial_balance.lines.iter().any(|line| line.account == sales));
        assert_eq!(statements.income_statement.account_balances[&sales], dec("36"));
        assert_eq!(statements.account_names[&sales], "Farmers market sales");
    }
}
