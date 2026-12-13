//! Gate 2 Permanent Customer Replay Suite #1: Harlan & Cheryl Voss
//! (`Voss Family Farms LLC` & `Voss Land Holdings LLC`, Wahoo, NE 68066).
//!
//! Exercises a full 2026 cash-basis & accrual farm year end-to-end with zero mocks:
//! - `ag_farm` Schedule F COA (zero locked SAP intercompany accounts, deactivatable unused accounts)
//! - Second LLC (`Voss Land Holdings LLC`) + Combined Balance Sheet (`combine_balance_sheets`)
//! - Opening balances (Checking `1100`, Cattle Checking `1105`, Machinery `1500`, Accum Depr `1590`,
//!   Farm Credit LOC `2310`, AgDirect Combine Loan `2500`)
//! - Multi-line Frontier Co-op bill under 1 printed invoice # (`FC-2026-88412`)
//! - Cargill grain settlement: 18,000 bu corn (`$81,000`) minus drying/storage/NE Corn Checkoff/
//!   hauling negative deduction lines = `$73,980` net deposit, grossed up cleanly on Cash-Basis P&L
//! - Deferred Nov 2026 -> Jan 5, 2027 `$126,000` soybean contract excluded from 2026 Cash-Basis P&L
//!   and included in 2026 Accrual P&L & 2027 Cash-Basis P&L
//! - `$160,000` Farm Credit LOC draw + `$120,000` principal paydown excluded from Cash-Basis P&L &
//!   classified as Financing in `MultiBankCashFlow`
//! - AgDirect Combine Loan P+I split + 80/20 OPPD farm/personal utility split (`$520` electric
//!   recognized on Cash P&L — NOT dropped because of `$130` Owner's Draw!)
//! - Dec 22 Ag Visa repair parts (`$1,840`) recognized in 2026 Cash-Basis P&L (IRS Rev. Rul. 78-38)
//! - Fixed Asset MACRS / Sec 179 depreciation (`Dr 6520 / Cr 1590`) + Form 4797 Sec 1245 recapture
//!   on equipment disposal & Sec 1231 raised breeding cattle disposal
//! - Cody Miller Form 943 harvest payroll -> `2200 Sales Tax Payable == $0.00` and
//!   `2230 Employer Payroll Tax == $321.30`
//! - Wahoo NE `68066` tax quote -> NO Omaha city tax & agricultural input = `$0.00` exempt
//! - Pinnacle `.QBO` (`<CHECKNUM>`, `<LEDGERBAL>`) + US `MM/DD/YYYY` & `Debit,Credit` CSVs
//! - Check register write + laser voucher check PDF + void check + unmatch bank typo
//!   (`WAHOO FEED MILL`) + Dec close -> audited reopen -> Delbert's `$14,200` property tax JE
//! - 1099-MISC Box 1 (Merle Novak `$38,000` cash rent) + 1099-NEC (excluding credit card payments)
//! - Enterprise P&L (`Corn-2026` vs `Beans-2026` vs `Cattle-2026`), Combined Balance Sheet,
//!   11-file downloadable CPA `.zip`, and CPA adjusting-entry CSV round-trip!

use std::collections::BTreeSet;
use std::io::{Cursor, Read};
use std::str::FromStr;

use bomcad_books::{
    AccountRole, AccountingBasis, ActionSignOff, BankSplitLineInput, BillLineInput, BooksWorkspace,
    BoundedUsTaxV2Request, CheckSplitLine, CloseMonthRequest, CreateAccountRequest,
    CreateCompanyRequest, CreateInvoiceV2Request, CreateSplitFromLineRequest,
    DeactivateAccountRequest, DepreciationMethod, DisposeFixedAssetRequest, Form1099Type,
    ImportStatementRequest, InvoiceLineV2, LivestockClass, LoanKind, ManualJournalLineInput,
    MatchLineRequest, OpeningBalanceLine, OpeningBalanceRequest, PayBillRequest, PaymentChannel,
    PaymentFrequency, PayrollLineV2Input, PayrollRegisterImportV2Request,
    PostDepreciationRunRequest, PostManualJournalRequest, RecordBillV2Request,
    RecordCustomerPaymentV2Request, RecordLoanDrawRequest, RecordLoanPaymentRequest,
    RecordVendorPaymentRequest, RegisterFixedAssetRequest, RegisterLoanRequest, ReopenMonthRequest,
    StatementFormat, UnmatchLineRequest, UpsertVendorTaxProfileRequest, VendorEntityType,
    VoidCheckRequest, WriteCheckRequest, build_accountant_zip_bytes, calculate_bounded_us_tax_v2,
    close_month, company_branding_from_workspace, compute_1099_summary,
    create_account, create_and_match_from_statement, create_customer_invoice,
    create_split_and_match_from_statement, dimension_profit_and_loss, dispose_fixed_asset,
    financial_statements, fixed_asset_schedule, import_cpa_adjusting_entries_csv,
    import_payroll_register_v2, import_statement, list_accounts, list_checks, list_statement_lines,
    match_statement_line, pay_vendor_bill, payroll_tax_filing_summary, post_depreciation_run,
    post_manual_journal, record_customer_payment, record_loan_draw, record_loan_payment,
    record_opening_balances, record_vendor_1099_payment, record_vendor_bill, register_fixed_asset,
    register_loan, reopen_month, set_account_active, unmatch_statement_line,
    upsert_vendor_tax_profile, void_check, write_check,
};
use bomcad_compliance::us_tax::TaxableCategory;
use bomcad_docs_pdf::{CheckStubLine, MicrLine, VoucherCheckDoc, render_voucher_check_pdf};
use bomcad_erp_core::{
    AccountCode, AccountType, Currency, DimensionTags, FxTable, PeriodStatus, accounts,
};
use bomcad_finance::combine_balance_sheets;
use bomcad_master::{BusinessProfile, MasterStore, coa_template_for_profile};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use flate2::read::ZlibDecoder;
use rust_decimal::Decimal;
use tempfile::tempdir;
use zip::ZipArchive;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid decimal")
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn harlan() -> ActionSignOff {
    ActionSignOff::owner_confirmed("harlan-voss")
}

fn delbert_cpa() -> ActionSignOff {
    ActionSignOff {
        confirmed: true,
        actor_id: Some("delbert-cpa".into()),
        display_name: Some("Delbert Halvorsen CPA".into()),
        role: Some("accountant".into()),
    }
}

fn extract_pdf_text(pdf: &[u8]) -> String {
    let mut combined = String::new();
    let mut pos = 0usize;
    while let Some(rel) = pdf[pos..].windows(6).position(|w| w == b"stream") {
        let st = pos + rel + 6;
        let data_start = if pdf.get(st) == Some(&b'\r') && pdf.get(st + 1) == Some(&b'\n') {
            st + 2
        } else if matches!(pdf.get(st), Some(b'\n' | b'\r')) {
            st + 1
        } else {
            pos = st;
            continue;
        };
        let Some(end_rel) = pdf[data_start..].windows(9).position(|w| w == b"endstream") else {
            break;
        };
        let mut chunk = &pdf[data_start..data_start + end_rel];
        if chunk.ends_with(b"\r\n") {
            chunk = &chunk[..chunk.len() - 2];
        } else if chunk.ends_with(b"\n") || chunk.ends_with(b"\r") {
            chunk = &chunk[..chunk.len() - 1];
        }
        let mut decoded = Vec::new();
        let mut decoder = ZlibDecoder::new(chunk);
        if decoder.read_to_end(&mut decoded).is_ok() {
            let s = String::from_utf8_lossy(&decoded);
            if s.contains("Tj") {
                combined.push_str(&s);
                combined.push('\n');
            }
        }
        pos = data_start + end_rel + 9;
    }
    combined
}

fn acct_bal(ws: &BooksWorkspace, code: &str, as_of: NaiveDate) -> Decimal {
    list_accounts(ws, as_of)
        .expect("list_accounts")
        .into_iter()
        .find(|a| a.code.as_str() == code)
        .map(|a| a.balance)
        .unwrap_or(Decimal::ZERO)
}

#[test]
fn voss_family_farms_full_2026_farm_year_e2e() {
    let tmp = tempdir().expect("tempdir");

    // =========================================================================
    // 1. ag_farm Schedule F COA (zero locked SAP intercompany accounts,
    //    deactivatable unused accounts) + second LLC (Voss Land Holdings LLC)
    // =========================================================================
    let ag_template = coa_template_for_profile(BusinessProfile::AgFarm);
    let ag_codes: BTreeSet<&str> = ag_template.iter().map(|a| a.code).collect();
    assert!(ag_codes.contains("4120"), "ag_farm must include Grain & Crop Sales");
    assert!(ag_codes.contains("6170"), "ag_farm must include Fertilizers & Lime");
    assert!(ag_codes.contains("6260"), "ag_farm must include Seeds & Plants");
    assert!(ag_codes.contains("6245"), "ag_farm must include Cash Rent — Farmland");
    assert!(ag_codes.contains("6320"), "ag_farm must include Commodity Checkoff Fees");
    assert!(ag_codes.contains("6325"), "ag_farm must include Grain Drying & Conditioning");
    assert!(
        ag_template
            .iter()
            .any(|a| a.tax_line_hint.is_some_and(|h| h.contains("Schedule F"))),
        "ag_farm COA must map Schedule F tax line hints"
    );
    // ZERO SAP intercompany / industrial GR/IR clutter!
    for sap_code in ["1250", "2300", "4050", "5050", "2110", "1310", "1315", "1330"] {
        assert!(
            !ag_codes.contains(sap_code),
            "ag_farm COA must NOT contain SAP/manufacturing account {sap_code}"
        );
    }

    // Seed ag_farm COA into TenantDb MasterStore and prove unused accounts can be deactivated cleanly.
    let master_db = TenantDb::open_in_memory().expect("tenant db");
    master_db
        .with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let seeded = MasterStore::seed_coa_for_profile(tx, "VOSS-FARM", BusinessProfile::AgFarm)?;
            assert_eq!(seeded.len(), ag_template.len());
            // Deactivate an unused Schedule F account (e.g. 6120 Conservation Expenses)
            let deactivated = MasterStore::deactivate_account(tx, "VOSS-FARM", "6120", Decimal::ZERO)?;
            assert!(!deactivated.is_active);
            Ok(())
        })
        .expect("seed & deactivate ag_farm COA");

    // Create two isolated private SQLite company vaults: Voss Family Farms LLC & Voss Land Holdings LLC.
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("voss-family-farms"),
        CreateCompanyRequest {
            company_code: "VOSS-FARM".into(),
            legal_name: "Voss Family Farms LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: Some("47-4029182".into()),
            street: Some("1842 County Rd M".into()),
            city: Some("Wahoo".into()),
            state: Some("NE".into()),
            postal_code: Some("68066".into()),
            country_iso2: "US".into(),
        },
    )
    .expect("create Voss Family Farms vault");

    let land_ws = BooksWorkspace::create_blank(
        tmp.path().join("voss-land-holdings"),
        CreateCompanyRequest {
            company_code: "VOSS-LAND".into(),
            legal_name: "Voss Land Holdings LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: Some("47-4029910".into()),
            street: Some("1842 County Rd M".into()),
            city: Some("Wahoo".into()),
            state: Some("NE".into()),
            postal_code: Some("68066".into()),
            country_iso2: "US".into(),
        },
    )
    .expect("create Voss Land Holdings vault");

    // Prove unused SAP intercompany / manufacturing accounts in BooksWorkspace are NOT locked!
    for unused_code in [
        accounts::INTERCOMPANY_RECEIVABLE,
        accounts::INTERCOMPANY_PAYABLE,
        accounts::INTERCOMPANY_REVENUE,
        accounts::INTERCOMPANY_COGS,
    ] {
        let deact = set_account_active(
            &ws,
            DeactivateAccountRequest {
                code: unused_code.into(),
                active: false,
                sign_off: harlan(),
            },
        )
        .expect("unused SAP intercompany account must be deactivatable");
        assert!(!deact.active);
    }

    // Add Schedule F farm accounts to Voss Family Farms vault
    let farm_custom_accounts: &[(&str, &str, AccountType, AccountRole, Option<&str>)] = &[
        ("1105", "Pinnacle Cattle Checking", AccountType::Asset, AccountRole::Bank, None),
        ("4120", "Corn Grain Sales", AccountType::Revenue, AccountRole::Revenue, Some("Schedule F Line 2")),
        ("4121", "Soybean Grain Sales", AccountType::Revenue, AccountRole::Revenue, Some("Schedule F Line 2")),
        ("4125", "Market Cattle Sales", AccountType::Revenue, AccountRole::Revenue, Some("Schedule F Line 2")),
        ("6110", "Chemicals & Crop Protection", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 11")),
        ("6160", "Feed Purchased", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 16")),
        ("6170", "Fertilizers & Lime", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 17")),
        ("6180", "Grain Hauling & Freight", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 18")),
        ("6245", "Cash Rent — Farmland", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 24b")),
        ("6250", "Repairs & Maintenance", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 25")),
        ("6260", "Seeds & Plants", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 26")),
        ("6270", "Grain Storage & Warehousing", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 27")),
        ("6290", "Farm Property Taxes", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 29")),
        ("6325", "Grain Drying & Conditioning", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 32")),
        ("6326", "NE Corn Checkoff Fee", AccountType::Expense, AccountRole::Expense, Some("Schedule F Line 32")),
    ];
    for &(code, name, acct_type, role, hint) in farm_custom_accounts {
        create_account(
            &ws,
            CreateAccountRequest {
                code: code.into(),
                name: name.into(),
                account_type: acct_type,
                role,
                tax_line_hint: hint.map(ToOwned::to_owned),
                sign_off: harlan(),
            },
        )
        .expect("create Schedule F account");
    }

    // Add Farmland & Farmland Mortgage accounts to Voss Land Holdings LLC
    create_account(
        &land_ws,
        CreateAccountRequest {
            code: "1530".into(),
            name: "Saunders County Farmland (320 Acres)".into(),
            account_type: AccountType::Asset,
            role: AccountRole::Other,
            tax_line_hint: None,
            sign_off: harlan(),
        },
    )
    .expect("create farmland account");
    create_account(
        &land_ws,
        CreateAccountRequest {
            code: "2530".into(),
            name: "Farm Credit Farmland Mortgage".into(),
            account_type: AccountType::Liability,
            role: AccountRole::Other,
            tax_line_hint: None,
            sign_off: harlan(),
        },
    )
    .expect("create farmland mortgage account");

    // =========================================================================
    // 2. Opening Balances (Checking 1100, Cattle Checking 1105, Machinery 1500,
    //    Accum Depr 1590, Farm Credit LOC 2310, AgDirect Combine Loan 2500)
    // =========================================================================
    // Assets: 1100=$65,000 + 1105=$24,500 + 1500=$480,000 = $569,500
    // Credits: 1590=$145,000 + 2310=$35,000 + 2500=$185,000 + 3000=$204,500 = $569,500
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "VOSS-2026-OPEN".into(),
            date: d(2026, 1, 1),
            memo: "Voss Family Farms LLC 2026 Opening Balances".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("65000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "1105".into(), amount: dec("24500.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "1500".into(), amount: dec("480000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "1590".into(), amount: dec("145000.00"), side: Some("credit".into()) },
                OpeningBalanceLine { account: "2310".into(), amount: dec("35000.00"), side: Some("credit".into()) },
                OpeningBalanceLine { account: "2500".into(), amount: dec("185000.00"), side: Some("credit".into()) },
                OpeningBalanceLine { account: "3000".into(), amount: dec("204500.00"), side: Some("credit".into()) },
            ],
            sign_off: harlan(),
        },
    )
    .expect("record Voss Farm opening balances");

    // Voss Land Holdings LLC opening balances: Checking $18,000 + Farmland $2,400,000 = $2,418,000;
    // Mortgage $920,000 + Equity $1,498,000 = $2,418,000.
    record_opening_balances(
        &land_ws,
        OpeningBalanceRequest {
            entry_id: "LAND-2026-OPEN".into(),
            date: d(2026, 1, 1),
            memo: "Voss Land Holdings LLC 2026 Opening Balances".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("18000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "1530".into(), amount: dec("2400000.00"), side: Some("debit".into()) },
                OpeningBalanceLine { account: "2530".into(), amount: dec("920000.00"), side: Some("credit".into()) },
                OpeningBalanceLine { account: "3000".into(), amount: dec("1498000.00"), side: Some("credit".into()) },
            ],
            sign_off: harlan(),
        },
    )
    .expect("record Voss Land Holdings opening balances");

    // =========================================================================
    // 3. Multi-line Frontier Co-op Bill under 1 printed invoice # (`FC-2026-88412`)
    // =========================================================================
    let coop_bill = record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-FRONTIER-88412".into(),
            date: d(2026, 4, 10),
            due_date: Some(d(2026, 5, 10)),
            vendor_id: "V-FRONTIER".into(),
            vendor_name: "Frontier Cooperative".into(),
            printed_reference: "FC-2026-88412".into(),
            receipt_id: None,
            offset_account: None,
            description: "Spring planting seed, anhydrous fertilizer, and herbicide".into(),
            amount: None,
            lines: vec![
                BillLineInput {
                    account_code: "6260".into(),
                    amount: dec("18400.00"),
                    memo: "Pioneer P1197 seed corn — North 160".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026").with_field_tract("North-160")),
                },
                BillLineInput {
                    account_code: "6170".into(),
                    amount: dec("22600.00"),
                    memo: "Anhydrous ammonia & starter fertilizer".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026").with_field_tract("North-160")),
                },
                BillLineInput {
                    account_code: "6110".into(),
                    amount: dec("9500.00"),
                    memo: "Pre-emerge soybean herbicide — South 80".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("Beans-2026").with_field_tract("South-80")),
                },
            ],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: harlan(),
        },
    )
    .expect("record multi-line Frontier Co-op bill");
    assert_eq!(coop_bill.printed_reference, "FC-2026-88412");
    assert_eq!(coop_bill.lines.len(), 3);
    assert_eq!(coop_bill.amount, dec("50500.00"));

    // =========================================================================
    // 4. Farm Credit Operating LOC ($160,000 draw + $120,000 principal paydown)
    //    & AgDirect Combine Loan P+I Split
    // =========================================================================
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOC-FCS-2026".into(),
            loan_kind: LoanKind::OperatingLoc,
            lender_name: "Farm Credit Services of America".into(),
            liability_account: Some("2310".into()),
            original_principal: dec("35000.00"), // matches opening balance (no duplicate origination JE)
            credit_limit: Some(dec("300000.00")),
            apr_percent: dec("7.50"),
            origination_date: d(2026, 1, 1),
            maturity_date: d(2027, 3, 1),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(1),
            proceeds_account: None,
            enterprise_tag: Some("Corn-2026".into()),
            notes: "2026 operating line of credit".into(),
            sign_off: harlan(),
        },
    )
    .expect("register Farm Credit LOC");

    let loc_draw = record_loan_draw(
        &ws,
        RecordLoanDrawRequest {
            draw_id: "LOC-DRAW-APR".into(),
            loan_id: "LOC-FCS-2026".into(),
            date: d(2026, 4, 15),
            amount: dec("160000.00"),
            deposit_account: "1100".into(),
            memo: "Spring planting operating LOC draw".into(),
            sign_off: harlan(),
        },
    )
    .expect("record $160k LOC draw");
    assert_eq!(loc_draw.resulting_principal_balance, dec("195000.00"));

    // Pay Frontier Co-op bill ($50,500) out of checking
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-FRONTIER-1".into(),
            bill_id: coop_bill.internal_bill_id.clone(),
            vendor_id: Some("V-FRONTIER".into()),
            date: d(2026, 4, 20),
            amount: dec("50500.00"),
            pay_from_account: "1100".into(),
            reference: "ACH-FRONTIER-88412".into(),
            sign_off: harlan(),
        },
    )
    .expect("pay Frontier Co-op bill");

    // Register AgDirect Combine Loan ($185,000 opening balance on 2500) & record annual P+I split
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-AGDIRECT-COMBINE".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "AgDirect Equipment Finance".into(),
            liability_account: Some("2500".into()),
            original_principal: dec("185000.00"),
            credit_limit: None,
            apr_percent: dec("6.25"),
            origination_date: d(2024, 11, 1),
            maturity_date: d(2030, 11, 1),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(6),
            proceeds_account: None,
            enterprise_tag: Some("Corn-2026".into()),
            notes: "John Deere S780 Combine term note".into(),
            sign_off: harlan(),
        },
    )
    .expect("register AgDirect Combine Loan");

    let combine_pay = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "AGDIRECT-PMT-2026".into(),
            loan_id: "LOAN-AGDIRECT-COMBINE".into(),
            date: d(2026, 11, 1),
            total_payment: Some(dec("39562.50")),
            principal_amount: Some(dec("28000.00")),
            interest_amount: Some(dec("11562.50")),
            use_actual_365_interest: false,
            pay_from_account: "1100".into(),
            memo: "Annual AgDirect S780 Combine payment (P+I split)".into(),
            sign_off: harlan(),
        },
    )
    .expect("record AgDirect Combine Loan P+I split");
    assert_eq!(combine_pay.principal_amount, dec("28000.00"));
    assert_eq!(combine_pay.interest_amount, dec("11562.50"));
    assert_eq!(combine_pay.remaining_principal_balance, dec("157000.00"));

    // =========================================================================
    // 5. Cargill Grain Settlement: 18,000 bu corn ($81,000) minus negative
    //    deduction lines = $73,980 net deposit, traced cleanly on Cash-Basis P&L!
    // =========================================================================
    let cargill_inv = create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "CARGILL-SETTLE-2026-01".into(),
            date: d(2026, 10, 28),
            due_date: Some(d(2026, 10, 30)),
            customer_id: "CUST-CARGILL".into(),
            customer_name: "Cargill Grain — Blair Elevator".into(),
            shipment_id: None,
            estimate_id: None,
            selected_option_index: None,
            customer_po: Some("TICKET-CORN-18000".into()),
            revenue_account: Some("4120".into()),
            lines: vec![
                InvoiceLineV2 {
                    part_id: "CORN-NO2".into(),
                    description: "18,000 bu #2 Yellow Corn @ $4.50/bu".into(),
                    quantity: dec("18000"),
                    unit_price: dec("4.50"),
                    is_service: false,
                    revenue_account: Some("4120".into()),
                    deduction_expense_account: None,
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "DED-DRYING".into(),
                    description: "Grain drying (18.5% -> 15.0% moisture)".into(),
                    quantity: dec("1"),
                    unit_price: dec("-2880.00"),
                    is_service: true,
                    revenue_account: None,
                    deduction_expense_account: Some("6325".into()),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "DED-STORAGE".into(),
                    description: "Elevator storage deduction".into(),
                    quantity: dec("1"),
                    unit_price: dec("-1440.00"),
                    is_service: true,
                    revenue_account: None,
                    deduction_expense_account: Some("6270".into()),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "DED-CHECKOFF".into(),
                    description: "Nebraska Corn Checkoff ($0.01/bu)".into(),
                    quantity: dec("1"),
                    unit_price: dec("-180.00"),
                    is_service: true,
                    revenue_account: None,
                    deduction_expense_account: Some("6326".into()),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "DED-HAUL".into(),
                    description: "Commercial semi hauling to Blair terminal".into(),
                    quantity: dec("1"),
                    unit_price: dec("-2520.00"),
                    is_service: true,
                    revenue_account: None,
                    deduction_expense_account: Some("6180".into()),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                    option_label: None,
                },
            ],
            dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Exempt wholesale agricultural commodity".into(),
            sign_off: harlan(),
        },
    )
    .expect("post Cargill grain settlement");
    assert_eq!(cargill_inv.gross_revenue, dec("81000.00"));
    assert_eq!(cargill_inv.total_deductions, dec("7020.00"));
    assert_eq!(cargill_inv.grand_total, dec("73980.00"));

    // Receive net $73,980.00 ACH settlement from Cargill on Oct 30, 2026
    record_customer_payment(
        &ws,
        RecordCustomerPaymentV2Request {
            payment_id: "ACH-CARGILL-1".into(),
            invoice_id: cargill_inv.invoice_id.clone(),
            date: d(2026, 10, 30),
            amount: dec("73980.00"),
            deposit_account: "1100".into(),
            tip_amount: None,
            tip_account: None,
            reference: "CARGILL-ACH-73980".into(),
            sign_off: harlan(),
        },
    )
    .expect("deposit Cargill $73,980 net settlement");

    // Pay down $120,000 principal + $4,800 interest on Farm Credit LOC after harvest settlement
    let loc_paydown = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LOC-PAYDOWN-NOV".into(),
            loan_id: "LOC-FCS-2026".into(),
            date: d(2026, 11, 5),
            total_payment: Some(dec("124800.00")),
            principal_amount: Some(dec("120000.00")),
            interest_amount: Some(dec("4800.00")),
            use_actual_365_interest: false,
            pay_from_account: "1100".into(),
            memo: "Post-harvest LOC principal paydown + accrued interest".into(),
            sign_off: harlan(),
        },
    )
    .expect("record $120k LOC principal paydown");
    assert_eq!(loc_paydown.remaining_principal_balance, dec("75000.00"));

    // =========================================================================
    // 6. Deferred Nov 2026 -> Jan 5, 2027 $126,000 Soybean Contract
    //    (EXCLUDED from 2026 Cash-Basis P&L, INCLUDED in 2026 Accrual P&L!)
    // =========================================================================
    let bean_inv = create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "DEFERRED-BEANS-2026".into(),
            date: d(2026, 11, 18),
            due_date: Some(d(2027, 1, 5)),
            customer_id: "CUST-ADM".into(),
            customer_name: "ADM Grain — Fremont".into(),
            shipment_id: None,
            estimate_id: None,
            selected_option_index: None,
            customer_po: Some("DEFERRED-PAY-2027-0105".into()),
            revenue_account: Some("4121".into()),
            lines: vec![InvoiceLineV2 {
                part_id: "SOY-NO1".into(),
                description: "12,000 bu #1 Yellow Soybeans @ $10.50/bu (Deferred Pay Jan 5, 2027)".into(),
                quantity: dec("12000"),
                unit_price: dec("10.50"),
                is_service: false,
                revenue_account: Some("4121".into()),
                deduction_expense_account: None,
                dimensions: Some(DimensionTags::new().with_enterprise("Beans-2026")),
                option_label: None,
            }],
            dimensions: Some(DimensionTags::new().with_enterprise("Beans-2026")),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "IRS deferred-payment grain contract payable Jan 5, 2027".into(),
            sign_off: harlan(),
        },
    )
    .expect("record deferred Nov 2026 soybean contract");
    assert_eq!(bean_inv.grand_total, dec("126000.00"));

    // Also record a 2026 cash Cattle-2026 enterprise sale ($42,000 into Cattle Checking 1105)
    let cattle_inv = create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "CATTLE-SALE-2026".into(),
            date: d(2026, 9, 15),
            due_date: Some(d(2026, 9, 15)),
            customer_id: "CUST-WAHOO-LIVESTOCK".into(),
            customer_name: "Wahoo Livestock Sales".into(),
            shipment_id: None,
            estimate_id: None,
            selected_option_index: None,
            customer_po: None,
            revenue_account: Some("4125".into()),
            lines: vec![InvoiceLineV2 {
                part_id: "STEERS-2026".into(),
                description: "24 head raised market steers".into(),
                quantity: dec("24"),
                unit_price: dec("1750.00"),
                is_service: false,
                revenue_account: Some("4125".into()),
                deduction_expense_account: None,
                dimensions: Some(DimensionTags::new().with_enterprise("Cattle-2026")),
                option_label: None,
            }],
            dimensions: Some(DimensionTags::new().with_enterprise("Cattle-2026")),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Exempt raised market cattle".into(),
            sign_off: harlan(),
        },
    )
    .expect("record market cattle sale");
    record_customer_payment(
        &ws,
        RecordCustomerPaymentV2Request {
            payment_id: "DEP-CATTLE-2026".into(),
            invoice_id: cattle_inv.invoice_id.clone(),
            date: d(2026, 9, 16),
            amount: dec("42000.00"),
            deposit_account: "1105".into(),
            tip_amount: None,
            tip_account: None,
            reference: "WAHOO-LIVESTOCK-CHK".into(),
            sign_off: harlan(),
        },
    )
    .expect("deposit cattle sale into Cattle Checking 1105");

    // =========================================================================
    // 7. 80/20 OPPD Farm/Personal Utility Split ($520 electric + $130 Draw)
    //    & Dec 22 Ag Visa Repair Parts ($1,840, IRS Rev. Rul. 78-38)
    // =========================================================================
    // Import Pinnacle Checking .QBO (<CHECKNUM>, <LEDGERBAL>) containing OPPD $650 & WAHOO FEED MILL typo
    let qbo_pinnacle = "\
<OFX>
<BANKMSGSRSV1>
<STMTTRNRS>
<STMTRS>
<BANKTRANLIST>
<DTSTART>20261101
<DTEND>20261130
<STMTTRN>
<TRNTYPE>DEBIT
<DTPOSTED>20261112
<TRNAMT>-650.00
<FITID>PINN-OPPD-202611
<NAME>OPPD OMAHA PUBLIC POWER
</STMTTRN>
<STMTTRN>
<TRNTYPE>DEBIT
<DTPOSTED>20261114
<TRNAMT>-3400.00
<FITID>PINN-WFM-202611
<NAME>WAHOO FEED MILL
</STMTTRN>
<STMTTRN>
<TRNTYPE>CHECK
<DTPOSTED>20261120
<TRNAMT>-38000.00
<FITID>PINN-CHK-1001
<CHECKNUM>1001
<NAME>CHECK 1001 MERLE NOVAK
</STMTTRN>
</BANKTRANLIST>
<LEDGERBAL>
<BALAMT>11937.50
<DTASOF>20261130
</LEDGERBAL>
</STMTRS>
</STMTTRNRS>
</BANKMSGSRSV1>
</OFX>";

    let qbo_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Ofx,
            source_label: "pinnacle_nov_2026.qbo".into(),
            sign_convention: None,
            statement_id: Some("PINN-2026-11".into()),
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(qbo_pinnacle.into()),
            lines: vec![],
            sign_off: harlan(),
        },
    )
    .expect("import Pinnacle .QBO");
    assert_eq!(qbo_imp.imported_count, 3);
    assert_eq!(qbo_imp.statement_balance, Some(dec("11937.50")));

    let stmt_lines = list_statement_lines(&ws, "1100").expect("list 1100 lines");
    let oppd_line = stmt_lines
        .iter()
        .find(|l| l.description.contains("OPPD"))
        .expect("OPPD line");
    let wahoo_feed_line = stmt_lines
        .iter()
        .find(|l| l.description.contains("WAHOO FEED MILL"))
        .expect("WAHOO FEED MILL line");
    let check_1001_line = stmt_lines
        .iter()
        .find(|l| l.check_number.as_deref() == Some("1001"))
        .expect("QBO <CHECKNUM>1001 must parse");
    assert_eq!(check_1001_line.amount, dec("-38000.00"));

    // Split OPPD $650: 80% Farm Electric ($520 -> 6350 Utilities) + 20% Farmhouse Personal ($130 -> 3300 Draw)
    create_split_and_match_from_statement(
        &ws,
        CreateSplitFromLineRequest {
            line_id: oppd_line.line_id.clone(),
            splits: vec![
                BankSplitLineInput {
                    account_code: "6350".into(),
                    amount: dec("520.00"),
                    memo: "OPPD grain bin & shop electric (80% farm)".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                },
                BankSplitLineInput {
                    account_code: "3300".into(),
                    amount: dec("130.00"),
                    memo: "OPPD personal residence share (20% owner's draw)".into(),
                    dimensions: None,
                },
            ],
            memo: "OPPD 80/20 farm/personal split".into(),
            sign_off: harlan(),
        },
    )
    .expect("post 80/20 OPPD split");

    // Unmatch bank typo (`WAHOO FEED MILL`): mistakenly categorize to 6320 Supplies, then unmatch + reverse,
    // then re-post cleanly to 6160 Feed Purchased (Cattle-2026)!
    let bad_match = create_and_match_from_statement(
        &ws,
        bomcad_books::CreateFromLineRequest {
            line_id: wahoo_feed_line.line_id.clone(),
            category_account: "6320".into(),
            memo: "Typo — misc supplies".into(),
            sign_off: harlan(),
        },
    )
    .expect("initial mistaken match");
    assert!(bad_match.created_new_journal);

    let unmatch_res = unmatch_statement_line(
        &ws,
        UnmatchLineRequest {
            line_id: wahoo_feed_line.line_id.clone(),
            reason: "WAHOO FEED MILL is Cattle-2026 feed (6160), not shop supplies (6320)".into(),
            reverse_created_journal: true,
            reversal_date: Some(d(2026, 11, 14)),
            sign_off: harlan(),
        },
    )
    .expect("unmatch & reverse typo bank match");
    assert!(unmatch_res.reversed_journal_id.is_some());
    assert_eq!(acct_bal(&ws, "6320", d(2026, 12, 31)), Decimal::ZERO);

    create_split_and_match_from_statement(
        &ws,
        CreateSplitFromLineRequest {
            line_id: wahoo_feed_line.line_id.clone(),
            splits: vec![BankSplitLineInput {
                account_code: "6160".into(),
                amount: dec("3400.00"),
                memo: "Wahoo Feed Mill — cattle mineral & protein tubs".into(),
                dimensions: Some(DimensionTags::new().with_enterprise("Cattle-2026")),
            }],
            memo: "Wahoo Feed Mill corrected feed posting".into(),
            sign_off: harlan(),
        },
    )
    .expect("re-post WAHOO FEED MILL cleanly to 6160");

    // Import US MM/DD/YYYY CSV on Cattle Checking (1105) AND Debit,Credit CSV on Ag Visa (2050)
    let us_mmddyyyy_csv = "\
Date,Description,Amount
09/16/2026,WAHOO LIVESTOCK SALES DEPOSIT,42000.00
";
    let cattle_csv_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1105".into(),
            format: StatementFormat::Csv,
            source_label: "cattle_checking_us_dates.csv".into(),
            sign_convention: None,
            statement_id: Some("CATTLE-CSV-2026".into()),
            period_start: Some(d(2026, 9, 1)),
            period_end: Some(d(2026, 9, 30)),
            opening_balance: Some(dec("24500.00")),
            closing_balance: Some(dec("66500.00")),
            raw_content: Some(us_mmddyyyy_csv.into()),
            lines: vec![],
            sign_off: harlan(),
        },
    )
    .expect("import US MM/DD/YYYY CSV cleanly");
    assert_eq!(cattle_csv_imp.imported_count, 1);

    // Dec 22 Ag Visa repair parts ($1,840.00) via Debit,Credit CSV — recognized in 2026 Cash P&L (Rev. Rul. 78-38)!
    let ag_visa_debit_credit_csv = "\
Transaction Date,Description,Debit,Credit
12/22/2026,PLATTE VALLEY EQUIPMENT COMBINE REPAIR PARTS,1840.00,
";
    let visa_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2050".into(),
            format: StatementFormat::Csv,
            source_label: "ag_visa_dec_2026.csv".into(),
            sign_convention: None,
            statement_id: Some("AGVISA-2026-12".into()),
            period_start: Some(d(2026, 12, 1)),
            period_end: Some(d(2026, 12, 31)),
            opening_balance: Some(Decimal::ZERO),
            closing_balance: Some(dec("1840.00")),
            raw_content: Some(ag_visa_debit_credit_csv.into()),
            lines: vec![],
            sign_off: harlan(),
        },
    )
    .expect("import Debit,Credit Ag Visa CSV cleanly");
    assert_eq!(visa_imp.imported_count, 1);
    let visa_lines = list_statement_lines(&ws, "2050").expect("list 2050 lines");
    assert_eq!(visa_lines[0].date, d(2026, 12, 22));
    assert_eq!(visa_lines[0].amount, dec("1840.00"), "CreditCard Debit column charge must be +1840.00");

    create_split_and_match_from_statement(
        &ws,
        CreateSplitFromLineRequest {
            line_id: visa_lines[0].line_id.clone(),
            splits: vec![BankSplitLineInput {
                account_code: "6250".into(),
                amount: dec("1840.00"),
                memo: "Dec 22 combine hydraulic pump & belts on Ag Visa".into(),
                dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
            }],
            memo: "Ag Visa Dec 22 repair parts (Rev. Rul. 78-38)".into(),
            sign_off: harlan(),
        },
    )
    .expect("post Dec 22 Ag Visa repair parts");

    // =========================================================================
    // 8. Check Register Write + Laser Voucher Check PDF + Void Check
    //    + 1099-MISC Box 1 (Merle Novak $38,000 Cash Rent) + 1099-NEC
    // =========================================================================
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-MERLE-NOVAK".into(),
            legal_name: "Merle Novak".into(),
            tin_or_ein: "505-00-4412".into(),
            entity_type: VendorEntityType::Individual,
            track_1099: true,
            form_1099_type: Form1099Type::MiscRent,
            is_attorney_or_medical: false,
            address: Some("RR 2 Box 44, Wahoo, NE 68066".into()),
            w9_on_file: true,
            sign_off: harlan(),
        },
    )
    .expect("register Merle Novak 1099-MISC Box 1");

    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-KRUSE-HARVEST".into(),
            legal_name: "Kruse Custom Harvesting LLC".into(),
            tin_or_ein: "47-8821044".into(),
            entity_type: VendorEntityType::Llc,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("412 Hwy 77, Ceresco, NE 68017".into()),
            w9_on_file: true,
            sign_off: harlan(),
        },
    )
    .expect("register Kruse Custom Harvesting 1099-NEC");

    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-CARD-VET".into(),
            legal_name: "Saunders Vet Clinic LLC".into(),
            tin_or_ein: "47-7712345".into(),
            entity_type: VendorEntityType::Llc,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("100 Main St, Wahoo, NE 68066".into()),
            w9_on_file: true,
            sign_off: harlan(),
        },
    )
    .expect("register vet paid by credit card (excluded 1099-K)");

    // Write Check #1001 to Merle Novak for $38,000 cash farmland rent -> matches QBO <CHECKNUM>1001!
    let chk_1001 = write_check(
        &ws,
        WriteCheckRequest {
            check_id: None,
            check_number: None, // auto-sequences to "1001"
            bank_account_code: "1100".into(),
            date: d(2026, 11, 15),
            payee_vendor_id: Some("V-MERLE-NOVAK".into()),
            payee_name: "Merle Novak".into(),
            memo: "2026 cash farmland rent — West 160 acres".into(),
            lines: vec![CheckSplitLine {
                account_code: "6245".into(),
                amount: dec("38000.00"),
                memo: "2026 cash rent (West 160)".into(),
                dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
            }],
            sign_off: harlan(),
        },
    )
    .expect("write Check #1001 to Merle Novak");
    assert_eq!(chk_1001.check_number, "1001");

    // Render 3-Part US Laser Voucher Check PDF for Check #1001!
    let voucher_pdf = render_voucher_check_pdf(&VoucherCheckDoc {
        check_number: chk_1001.check_number.clone(),
        date: chk_1001.date,
        branding: company_branding_from_workspace(&ws),
        bank_name: Some("Pinnacle Bank — Wahoo, NE".into()),
        bank_account_label: Some("Farm Operating Checking (1100)".into()),
        payee_name: chk_1001.payee_name.clone(),
        payee_address_lines: vec!["RR 2 Box 44".into(), "Wahoo, NE 68066".into()],
        amount: chk_1001.total_amount,
        currency: Currency::USD,
        memo: chk_1001.memo.clone(),
        stub_lines: vec![CheckStubLine {
            reference: "RENT-2026-W160".into(),
            date: Some(chk_1001.date),
            account_code: Some("6245".into()),
            description: "2026 Cash Rent — West 160 Acres".into(),
            class_or_enterprise: Some("Corn-2026".into()),
            amount: dec("38000.00"),
        }],
        micr: Some(MicrLine {
            routing_number: "104100856".into(),
            account_number: "440918201".into(),
            check_number: Some("1001".into()),
        }),
        draw_form_guides: true,
        is_void: false,
    })
    .expect("render laser voucher check PDF");
    assert!(voucher_pdf.starts_with(b"%PDF-1.7"));
    let voucher_text = extract_pdf_text(&voucher_pdf);
    assert!(!voucher_text.contains("BOMCAD INDUSTRIAL ERP"));
    assert!(voucher_text.contains("Voss Family Farms LLC"));
    assert!(voucher_text.contains("Merle Novak"));
    assert!(voucher_text.contains("Thirty-Eight Thousand and 00/100 Dollars"));

    // Match Check #1001 against Pinnacle QBO <CHECKNUM>1001
    match_statement_line(
        &ws,
        MatchLineRequest {
            line_id: check_1001_line.line_id.clone(),
            journal_entry_id: chk_1001.journal_entry_id.clone(),
            sign_off: harlan(),
        },
    )
    .expect("match Check #1001 to QBO line");

    // Write Check #1002 and VOID it (misprinted check stock)
    let chk_1002 = write_check(
        &ws,
        WriteCheckRequest {
            check_id: None,
            check_number: None, // auto-sequences to "1002"
            bank_account_code: "1100".into(),
            date: d(2026, 11, 16),
            payee_vendor_id: None,
            payee_name: "Printer Jam Payee".into(),
            memo: "Misprinted check".into(),
            lines: vec![CheckSplitLine {
                account_code: "6250".into(),
                amount: dec("900.00"),
                memo: "Misprinted check".into(),
                dimensions: None,
            }],
            sign_off: harlan(),
        },
    )
    .expect("write Check #1002");
    assert_eq!(chk_1002.check_number, "1002");
    let voided_1002 = void_check(
        &ws,
        VoidCheckRequest {
            check_id: chk_1002.check_id.clone(),
            void_date: d(2026, 11, 16),
            reason: "Laser check stock jammed in tray".into(),
            sign_off: harlan(),
        },
    )
    .expect("void Check #1002");
    assert_eq!(voided_1002.status, bomcad_books::CheckStatus::Voided);

    let reg = list_checks(&ws).expect("list check register");
    assert_eq!(reg.len(), 2);
    assert_eq!(reg[0].status, bomcad_books::CheckStatus::Cleared);
    assert_eq!(reg[1].status, bomcad_books::CheckStatus::Voided);

    // 1099-NEC contractor payment via ACH ($4,500) + credit-card payment ($1,200, MUST be excluded under IRC § 6050W!)
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VPAY-KRUSE-1".into(),
            vendor_id: "V-KRUSE-HARVEST".into(),
            date: d(2026, 10, 20),
            amount: dec("4500.00"),
            payment_channel: PaymentChannel::Ach,
            expense_account: "6360".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: Some("Beans-2026".into()),
            memo: "Custom soybean combining — 150 acres".into(),
            sign_off: harlan(),
        },
    )
    .expect("pay Kruse Custom Harvesting via ACH");

    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VPAY-VET-CC-1".into(),
            vendor_id: "V-CARD-VET".into(),
            date: d(2026, 8, 12),
            amount: dec("1200.00"),
            payment_channel: PaymentChannel::CreditCard,
            expense_account: "6360".into(),
            paid_from_account: "2050".into(),
            enterprise_tag: Some("Cattle-2026".into()),
            memo: "Fall cattle vaccinations paid on Ag Visa (1099-K excluded)".into(),
            sign_off: harlan(),
        },
    )
    .expect("pay vet on credit card");

    let summary_1099 = compute_1099_summary(&ws, 2026).expect("compute 2026 1099 summary");
    assert_eq!(summary_1099.misc_rent_vendors.len(), 1);
    assert_eq!(summary_1099.misc_rent_vendors[0].legal_name, "Merle Novak");
    assert_eq!(summary_1099.misc_rent_vendors[0].reportable_amount, dec("38000.00"));
    assert_eq!(summary_1099.nec_vendors.len(), 1);
    assert_eq!(summary_1099.nec_vendors[0].legal_name, "Kruse Custom Harvesting LLC");
    assert_eq!(summary_1099.nec_vendors[0].reportable_amount, dec("4500.00"));
    assert_eq!(summary_1099.excluded_card_1099k_total, dec("1200.00"));

    // =========================================================================
    // 9. Fixed Asset MACRS / Sec 179 Depreciation (`Dr 6520 / Cr 1590`)
    //    + Form 4797 Sec 1245 Recapture on Equipment Disposal & Livestock
    // =========================================================================
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "FA-PLANTER-2026".into(),
            name: "John Deere 1775NT 16-Row Planter".into(),
            category: "machinery".into(),
            in_service_date: d(2026, 3, 15),
            cost_basis: dec("120000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: Some(dec("50000.00")),
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: Some("2500".into()),
            enterprise_tag: Some("Corn-2026".into()),
            serial_or_vin: Some("1A01775NTRM804122".into()),
            notes: "New 2026 planter with $50k Sec 179 + MACRS 7-yr on $70k".into(),
            sign_off: harlan(),
        },
    )
    .expect("register 2026 planter");

    // Existing grain cart placed in service in 2024 (already in 1500 opening balance, funding_account: None)
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "FA-CART-2024".into(),
            name: "Kinze 1050 Grain Cart".into(),
            category: "machinery".into(),
            in_service_date: d(2024, 9, 10),
            cost_basis: dec("40000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: Some("Corn-2026".into()),
            serial_or_vin: Some("KZ-1050-2411".into()),
            notes: "Prior-year grain cart to sell in late 2026 for Form 4797 Sec 1245 recapture".into(),
            sign_off: harlan(),
        },
    )
    .expect("register 2024 grain cart");

    // Raised breeding cows ($0 tax basis, held > 24 months -> 100% Form 4797 Part I Sec 1231 capital gain!)
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "FA-COWS-RAISED".into(),
            name: "4 Cull Raised Angus Breeding Cows".into(),
            category: "livestock".into(),
            in_service_date: d(2023, 5, 1),
            cost_basis: Decimal::ZERO,
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs5,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::RaisedBreeding,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: Some("Cattle-2026".into()),
            serial_or_vin: None,
            notes: "Raised breeding herd held > 24 months".into(),
            sign_off: harlan(),
        },
    )
    .expect("register raised breeding cows");

    // Post 2026 MACRS + Sec 179 depreciation run (`Dr 6520 / Cr 1590`)
    let depr_2026 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEPR-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 15),
            asset_ids: vec![],
            sign_off: harlan(),
        },
    )
    .expect("post 2026 MACRS + Sec 179 depreciation");
    assert!(depr_2026.journal_entry_id.is_some());
    // Planter: $50,000 Sec 179 + ($70,000 * 14.29% = $10,003.00) = $60,003.00
    // Cart (yr 3 MACRS 7-yr = 17.49%): $40,000 * 17.49% = $6,996.00
    // Total 2026 depreciation = $66,999.00!
    assert_eq!(depr_2026.total_depreciation, dec("66999.00"));
    assert_eq!(acct_bal(&ws, accounts::DEPRECIATION_EXPENSE, d(2026, 12, 31)), dec("66999.00"));

    // Dispose Kinze Grain Cart on 2026-12-20 for $38,000 (adjusted basis = $40,000 - $6,996 = $33,004 -> gain $4,996, 100% Sec 1245 recapture!)
    let cart_disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "DISP-CART-2026".into(),
            asset_id: "FA-CART-2024".into(),
            disposal_date: d(2026, 12, 20),
            sale_proceeds: dec("38000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1100".into(),
            post_to_ledger: true,
            is_cattle_or_horse: false,
            notes: "Sold Kinze 1050 grain cart at local farm auction".into(),
            sign_off: harlan(),
        },
    )
    .expect("dispose grain cart with Sec 1245 recapture");
    assert_eq!(cart_disp.total_gain_loss, dec("4996.00"));
    assert_eq!(cart_disp.section_1245_recapture, dec("4996.00"));
    assert_eq!(cart_disp.section_1231_gain_loss, Decimal::ZERO);
    assert!(cart_disp.form_4797_part.contains("Part III"));

    // Dispose 4 Raised Breeding Cows ($0 basis, held > 24 months) for $6,800 -> 100% Form 4797 Part I Sec 1231!
    let cow_disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "DISP-COWS-2026".into(),
            asset_id: "FA-COWS-RAISED".into(),
            disposal_date: d(2026, 12, 21),
            sale_proceeds: dec("6800.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1105".into(),
            post_to_ledger: true,
            is_cattle_or_horse: true,
            notes: "Cull raised breeding cows held > 24 months".into(),
            sign_off: harlan(),
        },
    )
    .expect("dispose raised breeding cows");
    assert_eq!(cow_disp.section_1245_recapture, Decimal::ZERO);
    assert_eq!(cow_disp.section_1231_gain_loss, dec("6800.00"));
    assert!(cow_disp.form_4797_part.contains("Part I"));

    let fa_sched = fixed_asset_schedule(&ws, 2026).expect("2026 fixed asset schedule");
    assert_eq!(fa_sched.form_4797_disposals.len(), 2);
    assert_eq!(fa_sched.total_section_1245_recapture, dec("4996.00"));
    assert_eq!(fa_sched.total_section_1231_gain_loss, dec("6800.00"));

    // =========================================================================
    // 10. Cody Miller Form 943 Harvest Payroll -> 2200 == $0.00 & 2230 == $321.30
    // =========================================================================
    let payroll = import_payroll_register_v2(
        &ws,
        PayrollRegisterImportV2Request {
            batch_id: "FORM943-HARVEST-2026".into(),
            provider_name: "Gusto Ag Payroll (Form 943)".into(),
            pay_period_start: d(2026, 10, 1),
            pay_period_end: d(2026, 10, 31),
            posting_date: d(2026, 11, 2),
            bank_account: "1100".into(),
            lines: vec![PayrollLineV2Input {
                cost_center: "HARVEST-CODY".into(),
                gross_wages: dec("4200.00"),
                employer_taxes: dec("321.30"), // 7.65% employer FICA on $4,200 = $321.30
                employee_withholdings: dec("630.00"),
                net_pay: dec("3570.00"),
                is_h2a_exempt: false,
                h2a_exempt_wages: None,
                enterprise_tag: Some("Corn-2026".into()),
            }],
            tax_remittance_date: None, // keep liability open on BS to prove 2230 == $321.30 & 2200 == $0.00
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            sign_off: harlan(),
        },
    )
    .expect("import Cody Miller Form 943 harvest payroll");
    assert!(payroll.is_agricultural_form_943);
    assert_eq!(payroll.payroll_form, "943");
    assert_eq!(
        payroll.employer_tax_liability_account.as_str(),
        accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
    );
    assert_eq!(
        acct_bal(&ws, accounts::TAX_PAYABLE, d(2026, 12, 31)),
        Decimal::ZERO,
        "2200 Sales Tax Payable MUST remain $0.00 after Form 943 payroll!"
    );
    assert_eq!(
        acct_bal(&ws, accounts::EMPLOYER_PAYROLL_TAX_PAYABLE, d(2026, 12, 31)),
        dec("321.30"),
        "2230 Employer Payroll Tax Payable MUST equal exactly $321.30!"
    );
    let pr_annual = payroll_tax_filing_summary(&ws, 2026).expect("2026 Form 943 summary");
    assert_eq!(pr_annual.form_943_batch_count, 1);

    // =========================================================================
    // 11. Wahoo NE 68066 Tax Quote -> NO Omaha city tax & Ag Input = $0.00 exempt
    // =========================================================================
    let wahoo_goods = calculate_bounded_us_tax_v2(
        &ws,
        BoundedUsTaxV2Request {
            date: d(2026, 6, 1),
            ship_to_state: "NE".into(),
            ship_to_city: "Wahoo".into(),
            ship_to_postal_code: "68066".into(),
            ship_to_country: "US".into(),
            subtotal: dec("1000.00"),
            is_credit_note: false,
            nexus_states: vec!["NE".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
            item_category: Some(TaxableCategory::TangibleGoods),
        },
    )
    .expect("Wahoo NE 68066 goods tax quote");
    assert!(
        !wahoo_goods.jurisdiction.to_ascii_lowercase().contains("omaha"),
        "Wahoo NE 68066 must NEVER fabricate Omaha city tax: {:?}",
        wahoo_goods
    );
    // NE state baseline is 5.5% ($55.00), NOT Omaha's 7.0% ($70.00)!
    assert_ne!(wahoo_goods.tax_total, dec("70.00"), "must NOT apply Omaha 7.0% rate to Wahoo");

    let wahoo_ag = calculate_bounded_us_tax_v2(
        &ws,
        BoundedUsTaxV2Request {
            date: d(2026, 6, 1),
            ship_to_state: "NE".into(),
            ship_to_city: "Wahoo".into(),
            ship_to_postal_code: "68066".into(),
            ship_to_country: "US".into(),
            subtotal: dec("18400.00"),
            is_credit_note: false,
            nexus_states: vec!["NE".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
            item_category: Some(TaxableCategory::AgriculturalInput),
        },
    )
    .expect("Wahoo NE 68066 agricultural input tax quote");
    assert_eq!(
        wahoo_ag.tax_total,
        Decimal::ZERO,
        "Agricultural input in Wahoo NE must be $0.00 exempt"
    );

    // =========================================================================
    // 12. Verify Cash-Basis vs Accrual P&L & Financing Cash Flow BEFORE Dec Close
    // =========================================================================
    let cash_2026 =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .expect("2026 cash statements");
    let accrual_2026 =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Accrual)
            .expect("2026 accrual statements");

    assert_eq!(cash_2026.ledger_imbalance, Decimal::ZERO);
    assert!(cash_2026.cash_flow.reconciles_to_gl, "Multi-bank cash flow must reconcile to GL");

    // Cargill grain settlement gross-up on 2026 Cash-Basis P&L:
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("4120")).copied().unwrap_or(Decimal::ZERO),
        dec("81000.00"),
        "Cargill 18,000 bu corn gross revenue must be $81,000.00 on Cash P&L"
    );
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("6325")).copied().unwrap_or(Decimal::ZERO),
        dec("2880.00"),
        "Cargill drying deduction must trace to 6325 on Cash P&L"
    );
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("6270")).copied().unwrap_or(Decimal::ZERO),
        dec("1440.00"),
        "Cargill storage deduction must trace to 6270 on Cash P&L"
    );
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("6326")).copied().unwrap_or(Decimal::ZERO),
        dec("180.00"),
        "Cargill NE Corn Checkoff deduction must trace to 6326 on Cash P&L"
    );
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("6180")).copied().unwrap_or(Decimal::ZERO),
        dec("2520.00"),
        "Cargill hauling deduction must trace to 6180 on Cash P&L"
    );

    // Deferred Nov 2026 -> Jan 5, 2027 $126,000 soybean contract:
    // EXCLUDED from 2026 Cash P&L, INCLUDED in 2026 Accrual P&L!
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("4121")).copied().unwrap_or(Decimal::ZERO),
        Decimal::ZERO,
        "Deferred $126k soybean contract MUST be excluded from 2026 Cash-Basis P&L"
    );
    assert_eq!(
        accrual_2026.income_statement.account_balances.get(&AccountCode::from("4121")).copied().unwrap_or(Decimal::ZERO),
        dec("126000.00"),
        "Deferred $126k soybean contract MUST be included in 2026 Accrual P&L"
    );

    // 80/20 OPPD utility split: $520 electric MUST be recognized on Cash P&L (NOT dropped because of $130 Owner's Draw!)
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("6350")).copied().unwrap_or(Decimal::ZERO),
        dec("520.00"),
        "80/20 OPPD farm electric ($520) must be recognized on Cash-Basis P&L"
    );

    // Dec 22 Ag Visa repair parts ($1,840) recognized in 2026 Cash-Basis P&L under Rev. Rul. 78-38!
    assert_eq!(
        cash_2026.income_statement.account_balances.get(&AccountCode::from("6250")).copied().unwrap_or(Decimal::ZERO),
        dec("1840.00"),
        "Dec 22 Ag Visa repair parts ($1,840) must be recognized in 2026 Cash-Basis P&L (Rev. Rul. 78-38)"
    );

    // $160,000 LOC draw + $120,000 paydown excluded from Cash-Basis P&L:
    // Total Cash-Basis Revenue = $81,000 (Corn) + $42,000 (Cattle) + $4,996 (4797 cart gain) + $6,800 (4797 cows gain) = $134,796.00!
    assert_eq!(
        cash_2026.income_statement.total_revenue,
        dec("134796.00"),
        "LOC draw ($160k) & deferred soybeans ($126k) MUST NOT inflate Cash-Basis revenue"
    );
    // Cash Flow Statement Financing section:
    // +$160,000 (LOC draw) - $120,000 (LOC paydown) + $120,000 (Planter financed on 2500) - $28,000 (Combine principal) - $130 (OPPD Draw)
    // = +$131,870.00 Financing Cash Flow (while Planter $120k capital acquisition is Investing -$120,000, net cash effect = +$11,870 + disposal proceeds!)
    assert_eq!(
        cash_2026.cash_flow.financing_cash_flow,
        dec("131870.00"),
        "LOC draw/paydown, term loan principal & Owner's Draw must classify in Financing Cash Flow"
    );

    // =========================================================================
    // 13. Dec 2026 Close -> Audited Reopen -> Delbert's $14,200 Property Tax JE
    // =========================================================================
    let closed_dec = close_month(
        &ws,
        CloseMonthRequest {
            year: 2026,
            month: 12,
            require_bank_reconciliation: false,
            sign_off: harlan(),
        },
    )
    .expect("close Dec 2026");
    assert_eq!(closed_dec.status, PeriodStatus::Closed);

    // Attempt posting while Dec 2026 is closed -> MUST be rejected!
    let blocked_je = post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "DELBERT-PROPTAX-2026".into(),
            date: d(2026, 12, 31),
            reference: "SAUNDERS-CO-TREAS".into(),
            memo: "Delbert CPA year-end county property tax accrual".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6290".into(),
                    debit: Some(dec("14200.00")),
                    credit: None,
                    memo: "2026 Saunders County real estate & personal property tax".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                    cost_center: None,
                    wbs: None,
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("14200.00")),
                    memo: "Paid Saunders County Treasurer".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                },
            ],
            sign_off: delbert_cpa(),
        },
    );
    assert!(blocked_je.is_err(), "posting into closed Dec 2026 must be blocked");

    // Audited reopen by Delbert CPA
    let reopened = reopen_month(
        &ws,
        ReopenMonthRequest {
            year: 2026,
            month: 12,
            reason: "Delbert CPA year-end $14,200 Saunders County property tax adjustment".into(),
            sign_off: delbert_cpa(),
        },
    )
    .expect("audited reopen Dec 2026");
    assert_eq!(reopened.previous_status, PeriodStatus::Closed);
    assert_eq!(reopened.status, PeriodStatus::Open);

    // Now Delbert's $14,200 property tax JE posts cleanly!
    let prop_tax_je = post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "DELBERT-PROPTAX-2026".into(),
            date: d(2026, 12, 31),
            reference: "SAUNDERS-CO-TREAS".into(),
            memo: "Delbert CPA year-end Saunders County property tax".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6290".into(),
                    debit: Some(dec("14200.00")),
                    credit: None,
                    memo: "2026 Saunders County farm property tax".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("Corn-2026")),
                    cost_center: None,
                    wbs: None,
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("14200.00")),
                    memo: "Saunders County Treasurer check".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                },
            ],
            sign_off: delbert_cpa(),
        },
    )
    .expect("post Delbert's $14,200 property tax JE after audited reopen");
    assert_eq!(prop_tax_je.entry.id, "DELBERT-PROPTAX-2026");
    assert_eq!(acct_bal(&ws, "6290", d(2026, 12, 31)), dec("14200.00"));

    // =========================================================================
    // 14. Enterprise P&L (`Corn-2026` vs `Beans-2026` vs `Cattle-2026`),
    //     Combined `Voss Farm + Voss Land` Balance Sheet,
    //     11-file CPA `.zip` & CPA Adjusting-Entry CSV Round-Trip!
    // =========================================================================
    let ent_pnl_accrual = dimension_profit_and_loss(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Accrual,
        "enterprise",
    )
    .expect("enterprise P&L (accrual)");
    let corn_col = ent_pnl_accrual
        .columns
        .iter()
        .find(|c| c.dimension_value == "Corn-2026")
        .expect("Corn-2026 column");
    let beans_col = ent_pnl_accrual
        .columns
        .iter()
        .find(|c| c.dimension_value == "Beans-2026")
        .expect("Beans-2026 column");
    let cattle_col = ent_pnl_accrual
        .columns
        .iter()
        .find(|c| c.dimension_value == "Cattle-2026")
        .expect("Cattle-2026 column");
    assert_eq!(corn_col.total_revenue, dec("85996.00")); // $81,000 corn + $4,996 Form 4797 cart gain
    assert_eq!(beans_col.total_revenue, dec("126000.00")); // Accrual includes Nov deferred bean contract
    assert_eq!(cattle_col.total_revenue, dec("48800.00")); // $42,000 steers + $6,800 cull cows

    // Cash-basis Enterprise P&L proves Beans-2026 has $0.00 cash revenue in 2026!
    let ent_pnl_cash = dimension_profit_and_loss(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Cash,
        "enterprise",
    )
    .expect("enterprise P&L (cash)");
    let beans_cash = ent_pnl_cash
        .columns
        .iter()
        .find(|c| c.dimension_value == "Beans-2026")
        .expect("Beans-2026 cash column");
    assert_eq!(beans_cash.total_revenue, Decimal::ZERO);

    // Combined Voss Farm + Voss Land Holdings Balance Sheet
    let farm_bs = financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Accrual)
        .expect("farm BS")
        .balance_sheet;
    let land_bs = financial_statements(&land_ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Accrual)
        .expect("land BS")
        .balance_sheet;
    let combined_bs = combine_balance_sheets(
        &[farm_bs.clone(), land_bs.clone()],
        d(2026, 12, 31),
        Currency::USD,
        &FxTable::new(),
    )
    .expect("combine Voss Farm + Voss Land Balance Sheet");
    assert!(combined_bs.is_balanced);
    assert_eq!(combined_bs.balance_difference, Decimal::ZERO);
    assert_eq!(combined_bs.total_assets, farm_bs.total_assets + land_bs.total_assets);
    assert_eq!(
        combined_bs.assets.get(&AccountCode::from("1530")).copied().unwrap_or(Decimal::ZERO),
        dec("2400000.00"),
        "Combined BS must include Voss Land Holdings $2.4M farmland"
    );
    assert_eq!(
        combined_bs.liabilities.get(&AccountCode::from("2530")).copied().unwrap_or(Decimal::ZERO),
        dec("920000.00"),
        "Combined BS must include Voss Land Holdings $920k mortgage"
    );

    // Downloadable 11-file CPA Accountant Package `.zip`
    let zip_artifact = build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 12, 31), "ag_farm")
        .expect("build 11-file CPA .zip");
    assert_eq!(zip_artifact.files.len(), 11, "CPA .zip must contain exactly 11 files");
    let mut archive = ZipArchive::new(Cursor::new(&zip_artifact.zip_bytes)).expect("valid zip");
    assert_eq!(archive.len(), 11);
    for expected in [
        "01_profit_and_loss_cash.csv",
        "02_profit_and_loss_accrual.csv",
        "03_balance_sheet.csv",
        "04_trial_balance.csv",
        "05_general_ledger_detail.csv",
        "06_cogs_inventory_rollforward.csv",
        "07_1099_summary.csv",
        "08_fixed_assets_depreciation.csv",
        "09_bank_reconciliation.pdf",
        "10_cpa_adjustments_template.csv",
        "manifest.json",
    ] {
        assert!(
            archive.by_name(expected).is_ok(),
            "CPA .zip missing expected file {expected}"
        );
    }

    // Extract 10_cpa_adjustments_template.csv header & round-trip Delbert's year-end adjusting entry CSV!
    let mut template_hdr = String::new();
    archive
        .by_name("10_cpa_adjustments_template.csv")
        .expect("template csv")
        .read_to_string(&mut template_hdr)
        .expect("read template");
    let cpa_adj_csv = format!(
        "{template_hdr}\
2026-12-31,DELBERT-AJE-01,6250,350.00,0.00,Corn-2026,Accrue small shop welding supplies\n\
2026-12-31,DELBERT-AJE-01,2100,0.00,350.00,Corn-2026,Accrued shop vendor payable\n"
    );
    let adj_res = import_cpa_adjusting_entries_csv(&ws, &cpa_adj_csv, delbert_cpa())
        .expect("import Delbert CPA adjusting-entry CSV");
    assert_eq!(adj_res.posted_count, 1);
    assert_eq!(adj_res.total_debits, dec("350.00"));
    assert_eq!(adj_res.total_credits, dec("350.00"));

    // Settle the Nov 2026 deferred soybean contract on Jan 5, 2027 -> verify 2027 Cash P&L captures $126,000!
    record_customer_payment(
        &ws,
        RecordCustomerPaymentV2Request {
            payment_id: "ACH-ADM-BEANS-2027".into(),
            invoice_id: bean_inv.invoice_id,
            date: d(2027, 1, 5),
            amount: dec("126000.00"),
            deposit_account: "1100".into(),
            tip_amount: None,
            tip_account: None,
            reference: "ADM-DEFERRED-20270105".into(),
            sign_off: harlan(),
        },
    )
    .expect("deposit deferred soybean payment on Jan 5, 2027");

    let cash_2027 =
        financial_statements(&ws, d(2027, 1, 1), d(2027, 1, 31), AccountingBasis::Cash)
            .expect("Jan 2027 cash statements");
    assert_eq!(
        cash_2027.income_statement.account_balances.get(&AccountCode::from("4121")).copied().unwrap_or(Decimal::ZERO),
        dec("126000.00"),
        "Deferred soybean contract settled Jan 5, 2027 MUST appear in 2027 Cash-Basis P&L!"
    );
    assert_eq!(cash_2027.ledger_imbalance, Decimal::ZERO);
}
