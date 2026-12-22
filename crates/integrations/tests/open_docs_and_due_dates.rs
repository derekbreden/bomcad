use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, BooksWorkspace, CloseMonthRequest, CreateInvoiceRequest, InvoiceLineInput,
    RecognizeCustomerDepositRequest, RecordBillRequest, build_accountant_zip_bytes,
    close_month, create_customer_invoice, export_quickbooks_iif, list_accounts,
    list_customer_deposits, recognize_customer_deposit, record_vendor_bill, verify_workspace,
};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventFilter, EventStore, PlantId, Qty, VendorId,
};
use bomcad_integrations::migrate::quickbooks::{QuickBooksImportOptions, QuickBooksImporter};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};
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
fn iif_transfer_preserves_unbilled_grir_receipts_even_when_all_stock_is_sold_out() {
    let src_dir = TempDir::new().unwrap();
    let src_db = Arc::new(TenantDb::open(src_dir.path().join("src.sqlite")).unwrap());
    let company = CompanyCode::new("BIKE");
    let plant = PlantId::new("SHOP");

    src_db
        .with_writer_tx(|tx| {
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
                "name": "700c Tube",
                "kind": "purchased",
                "base_unit": "ea",
                "valuation_method": "fifo",
                "standard_unit_cost_6dp": "4.000000",
                "default_sell_price": "12.00"
            }))
            .unwrap();
            MasterStore::create(tx, &tube)?;
            Ok(())
        })
        .unwrap();

    let src_ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&src_db),
        company.clone(),
        src_dir.path().join("att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let actor = Actor::system_admin("owner");
    let policy = LedgerPolicy::new(Currency::USD);

    // Receive 2 units at $4.00 via GoodsReceiptPo (Dr 1300 $8 / Cr 2110 $8) with no bill yet.
    let gr = MovementRequest::goods_receipt_po(
        company.clone(),
        plant.clone(),
        "BIN1",
        "TUBE-700",
        Qty::each(2),
        dec("4.00"),
        d(2026, 2, 1),
        "PO-100",
    );
    LedgerService::post_movement(src_db.as_ref(), &actor, &policy, gr).unwrap();
    // Sell both tubes before the supplier bill arrives so remaining FIFO stock on hand is 0.
    let sale = MovementRequest::sales_delivery(
        company.clone(),
        plant,
        "BIN1",
        "TUBE-700",
        Qty::each(2),
        d(2026, 2, 2),
        "SALE-100",
    );
    LedgerService::post_movement(src_db.as_ref(), &actor, &policy, sale).unwrap();

    assert!(verify_workspace(&src_ws).unwrap().passed);

    // Export IIF and companion CSVs to disk and import into a brand-new tenant.
    let export = export_quickbooks_iif(&src_ws, None, None).unwrap();
    assert!(export.open_receipt_count >= 1);
    let iif_path = src_dir.path().join("shop.iif");
    std::fs::write(&iif_path, export.content.as_bytes()).unwrap();
    if let Some(ref layers) = export.stock_layers_csv {
        std::fs::write(iif_path.with_extension("stock-layers.csv"), layers.as_bytes()).unwrap();
    }
    if let Some(ref receipts) = export.open_receipts_csv {
        std::fs::write(iif_path.with_extension("open-receipts.csv"), receipts.as_bytes()).unwrap();
    }

    let dst_dir = TempDir::new().unwrap();
    let dst_db = Arc::new(TenantDb::open(dst_dir.path().join("dst.sqlite")).unwrap());
    let opts = QuickBooksImportOptions {
        company: company.clone(),
        currency: Currency::USD,
        commit: true,
        ..Default::default()
    };
    let report = QuickBooksImporter::import_path(&iif_path, &dst_db, &opts).unwrap();
    assert!(report.committed, "errors={:?}", report.errors);
    assert!(report.open_receipts_hydrated >= 1);

    let dst_ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&dst_db),
        company,
        dst_dir.path().join("att"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let ver = verify_workspace(&dst_ws).unwrap();
    assert!(ver.passed, "destination verify failed: {:?}", ver.checks);
    let cpa = build_accountant_zip_bytes(&dst_ws, d(2026, 1, 1), d(2026, 12, 31), "smb_general").unwrap();
    assert!(!cpa.zip_bytes.is_empty());

    // Record the supplier bill in the destination workspace and clear GR/IR (2110) to $0.00.
    let gr_id = dst_ws
        .store()
        .query(&EventFilter {
            company: Some(dst_ws.company().clone()),
            aggregate_type: Some("po".into()),
            event_type: Some("po.received".into()),
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .find_map(|ev| {
            ev.payload
                .get("receipt")
                .and_then(|r| r.get("gr_id"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
        })
        .expect("migrated po.received event must exist");
    record_vendor_bill(
        &dst_ws,
        RecordBillRequest {
            bill_id: "VEND-BILL-100".into(),
            date: d(2026, 2, 10),
            due_date: Some(d(2026, 3, 12)),
            vendor_id: VendorId::new("VEND-STOCK").to_string(),
            vendor_name: "Tube Wholesale".into(),
            printed_reference: "VEND-BILL-100".into(),
            receipt_id: Some(gr_id),
            offset_account: None,
            description: "Supplier bill for 2 tubes".into(),
            amount: Some(dec("8.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let ver_after = verify_workspace(&dst_ws).unwrap();
    assert!(ver_after.passed, "post-bill verify failed: {:?}", ver_after.checks);
}

#[test]
fn raw_iif_hydrates_named_2400_customer_deposit_without_gl_duplication_and_closes_cleanly() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("mfg.sqlite")).unwrap());
    let company = CompanyCode::new("MFG");

    let iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tOperating Checking\tBANK\t1100
ACCNT\tAccounts Receivable\tAR\t1200
ACCNT\tCustomer Deposits\tOCLIAB\t2400
ACCNT\tProduct Sales\tINC\t4000
ACCNT\tOpening Balance Equity\tEQUITY\t3000
!CUST\tNAME\tBADDR1
CUST\tAerospace Corp\t100 Hangar Way
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1\tDEPOSIT\t01/15/2026\tOperating Checking\tAerospace Corp\t10000.00\tDEP-100\t50% build advance
SPL\t2\tDEPOSIT\t01/15/2026\tCustomer Deposits\tAerospace Corp\t-10000.00\tDEP-100\t50% build advance
ENDTRNS
";
    let iif_path = dir.path().join("mfg_opening.iif");
    std::fs::write(&iif_path, iif).unwrap();

    let opts = QuickBooksImportOptions {
        company: company.clone(),
        currency: Currency::USD,
        commit: true,
        ..Default::default()
    };
    let first = QuickBooksImporter::import_path(&iif_path, &db, &opts).unwrap();
    assert!(first.committed, "errors={:?}", first.errors);
    assert_eq!(first.customer_deposits_hydrated, 1);
    assert!(
        !first
            .warnings
            .iter()
            .any(|w| w.contains("without matching customer deposit")),
        "unexpected deposit warning: {:?}",
        first.warnings
    );

    // Idempotent retry skips existing deposits without duplicating GL 2400.
    let retry = QuickBooksImporter::import_path(&iif_path, &db, &opts).unwrap();
    assert!(retry.committed, "retry errors={:?}", retry.errors);
    assert_eq!(retry.customer_deposits_hydrated, 0);

    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company.clone(),
        dir.path().join("att"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    let accts = list_accounts(&ws, d(2026, 1, 31)).unwrap();
    let dep_gl = accts.iter().find(|a| a.code.as_str() == "2400").unwrap().balance;
    assert_eq!(dep_gl, dec("10000.00"));
    let deps = list_customer_deposits(&ws).unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].remaining_amount, dec("10000.00"));
    assert_eq!(deps[0].customer_name, "Aerospace Corp");

    // Verify, close January, apply $4,000 against a February invoice, and export CPA ZIP.
    assert!(verify_workspace(&ws).unwrap().passed);
    close_month(
        &ws,
        CloseMonthRequest {
            year: 2026,
            month: 1,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: Some("Cutover month".into()),
            sign_off: owner(),
        },
    )
    .unwrap();

    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-200".into(),
            date: d(2026, 2, 10),
            due_date: Some(d(2026, 3, 12)),
            customer_id: deps[0].customer_id.clone(),
            customer_name: deps[0].customer_name.clone(),
            estimate_id: None,
            revenue_account: Some("4000".into()),
            lines: vec![InvoiceLineInput {
                part_id: String::new(),
                description: "Milestone 1 assembly".into(),
                quantity: Decimal::ONE,
                unit_price: dec("12000.00"),
                is_service: false,
                ..Default::default()
            }],
            tax_amount: Some(Decimal::ZERO),
            tax_note: String::new(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    recognize_customer_deposit(
        &ws,
        RecognizeCustomerDepositRequest {
            recognition_id: "REC-200".into(),
            deposit_id: deps[0].deposit_id.clone(),
            date: d(2026, 2, 10),
            amount: dec("4000.00"),
            apply_to_invoice_id: Some("INV-200".into()),
            revenue_account: None,
            memo: "Apply milestone 1 advance".into(),
            dimensions: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    let updated = list_customer_deposits(&ws).unwrap();
    assert_eq!(updated[0].remaining_amount, dec("6000.00"));
    assert!(verify_workspace(&ws).unwrap().passed);
    let cpa = build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 2, 28), "hardware_mfg").unwrap();
    assert!(!cpa.zip_bytes.is_empty());

    // Export IIF with companion .open-deposits.csv and transfer into a second workspace.
    let exp = export_quickbooks_iif(&ws, None, None).unwrap();
    assert_eq!(exp.open_deposit_count, 1);
    let exp_path = dir.path().join("mfg_out.iif");
    std::fs::write(&exp_path, exp.content.as_bytes()).unwrap();
    std::fs::write(
        exp_path.with_extension("open-deposits.csv"),
        exp.open_deposits_csv.unwrap().as_bytes(),
    )
    .unwrap();
    let dst_db = Arc::new(TenantDb::open(dir.path().join("mfg2.sqlite")).unwrap());
    let rep2 = QuickBooksImporter::import_path(&exp_path, &dst_db, &opts).unwrap();
    assert!(rep2.committed, "rep2 errors={:?}", rep2.errors);
    assert_eq!(rep2.customer_deposits_hydrated, 1);
    let dst_ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&dst_db),
        company,
        dir.path().join("att2"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    assert!(verify_workspace(&dst_ws).unwrap().passed);
}

#[test]
fn iif_inferred_terms_warns_due_date_replay_conflicts_and_gl_csv_warns_opening_balance() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("farm.sqlite")).unwrap());
    let company = CompanyCode::new("FARM");

    let iif_no_terms = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tAccounts Payable\tAP\t2100
ACCNT\tSeed Expense\tEXP\t6110
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t10\tBILL\t03/01/2026\tAccounts Payable\tPrairie Seed Co\t-500.00\tBILL-10\tCorn seed
SPL\t11\tBILL\t03/01/2026\tSeed Expense\tPrairie Seed Co\t500.00\tBILL-10\tCorn seed
ENDTRNS
";
    let p1 = dir.path().join("bill1.iif");
    std::fs::write(&p1, iif_no_terms).unwrap();
    let opts = QuickBooksImportOptions {
        company: company.clone(),
        currency: Currency::USD,
        commit: true,
        ..Default::default()
    };
    let r1 = QuickBooksImporter::import_path(&p1, &db, &opts).unwrap();
    assert!(r1.committed, "errors={:?}", r1.errors);
    assert!(
        r1.warnings.iter().any(|w| w.contains("Net 30") && w.contains("DUEDATE")),
        "expected inferred Net 30 warning, got {:?}",
        r1.warnings
    );

    // Re-importing same TRNSID with an explicit different DUEDATE fails closed with Re-import conflict.
    let iif_changed_due = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tAccounts Payable\tAP\t2100
ACCNT\tSeed Expense\tEXP\t6110
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE
!ENDTRNS
TRNS\t10\tBILL\t03/01/2026\tAccounts Payable\tPrairie Seed Co\t-500.00\tBILL-10\tCorn seed\t03/15/2026
SPL\t11\tBILL\t03/01/2026\tSeed Expense\tPrairie Seed Co\t500.00\tBILL-10\tCorn seed\t
ENDTRNS
";
    let p2 = dir.path().join("bill1_due_changed.iif");
    std::fs::write(&p2, iif_changed_due).unwrap();
    let r2 = QuickBooksImporter::import_path(&p2, &db, &opts).unwrap();
    assert!(!r2.committed, "modified due date must fail closed");
    assert!(
        r2.errors.iter().any(|e| e.contains("Re-import conflict") && e.contains("due")),
        "expected due-date Re-import conflict, got {:?}",
        r2.errors
    );

    // GL-only CSV with a non-zero Beginning Balance row emits an explicit omitted-balance warning.
    let gl_csv = "\
Account,Date,Type,Num,Name,Memo,Split,Debit,Credit,Balance
1100 Checking,Beginning Balance,,,,,,,,12500.00
1100 Checking,01/05/2026,Check,101,Coop,Fuel,6170 Fuel,,250.00,12250.00
6170 Fuel,01/05/2026,Check,101,Coop,Fuel,1100 Checking,250.00,,250.00
";
    let gl_path = dir.path().join("gl_only.csv");
    std::fs::write(&gl_path, gl_csv).unwrap();
    let db2 = Arc::new(TenantDb::open(dir.path().join("gl2.sqlite")).unwrap());
    let opts2 = QuickBooksImportOptions {
        company,
        currency: Currency::USD,
        commit: false,
        ..Default::default()
    };
    let r3 = QuickBooksImporter::import_path(&gl_path, &db2, &opts2).unwrap();
    assert!(
        r3.warnings.iter().any(|w| w.contains("Beginning/Opening Balance") && w.contains("12500")),
        "expected non-zero Beginning Balance warning, got {:?}",
        r3.warnings
    );
}

#[test]
fn iif_rejects_blank_amounts_and_bad_split_dates_and_cash_pnl_includes_split_fx_loss_and_gain() {
    let dir = TempDir::new().unwrap();
    let company = CompanyCode::new("MFX");

    // 1. Damaged check with blank AMOUNT cells must fail closed (0 written), not skip silently.
    let blank_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tRent\tEXP\t6200
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1005\tCHECK\t01/15/2026\tChecking\tLandlord\t\t1042\tDamaged check
SPL\t1006\tCHECK\t01/15/2026\tRent\tLandlord\t\t1042\tDamaged check
ENDTRNS
";
    let blank_path = dir.path().join("blank.iif");
    std::fs::write(&blank_path, blank_iif).unwrap();
    let db_blank = Arc::new(TenantDb::open(dir.path().join("blank.sqlite")).unwrap());
    let opts = QuickBooksImportOptions {
        company: company.clone(),
        currency: Currency::USD,
        commit: true,
        ..Default::default()
    };
    let rb = QuickBooksImporter::import_path(&blank_path, &db_blank, &opts).unwrap();
    assert!(!rb.committed, "blank AMOUNT check must not commit");
    assert!(
        rb.errors.iter().any(|e| e.contains("missing AMOUNT")),
        "expected missing AMOUNT error, got {:?}",
        rb.errors
    );

    // 2. Malformed SPL DATE (01/45/2026) must fail closed.
    let bad_date_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tRent\tEXP\t6200
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1007\tCHECK\t01/15/2026\tChecking\tLandlord\t-500.00\t1043\tRent
SPL\t1008\tCHECK\t01/45/2026\tRent\tLandlord\t500.00\t1043\tRent
ENDTRNS
";
    let bad_date_path = dir.path().join("bad_date.iif");
    std::fs::write(&bad_date_path, bad_date_iif).unwrap();
    let db_date = Arc::new(TenantDb::open(dir.path().join("bad_date.sqlite")).unwrap());
    let rd = QuickBooksImporter::import_path(&bad_date_path, &db_date, &opts).unwrap();
    assert!(!rd.committed, "malformed SPL date must not commit");
    assert!(
        rd.errors.iter().any(|e| e.contains("invalid SPL DATE")),
        "expected invalid SPL DATE error, got {:?}",
        rd.errors
    );

    // 3. Imported EUR bill (€100 @ 1.15 = $115) paid at 1.19 ($119) with a separate $4 realized FX
    //    loss journal must match Accrual and Cash P&L ($640 - $119 = $521) and keep Cash BS balanced.
    let fx_loss_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tAccounts Receivable\tAR\t1200
ACCNT\tAccounts Payable\tAP\t2100
ACCNT\tSales\tINC\t4000
ACCNT\tRealized FX Loss\tEXP\t6110
ACCNT\tSupplies\tEXP\t6150
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE
!ENDTRNS
TRNS\t1\tDEPOSIT\t02/05/2026\tChecking\tCustomer A\t640.00\tDEP-1\tCash sale\tUSD\t1
SPL\t2\tDEPOSIT\t02/05/2026\tSales\tCustomer A\t-640.00\tDEP-1\tCash sale\tUSD\t1
ENDTRNS
TRNS\t3\tBILL\t01/15/2026\tAccounts Payable\tBosch GmbH\t-100.00\tEUR-1\tCastings\tEUR\t1.15
SPL\t4\tBILL\t01/15/2026\tSupplies\tBosch GmbH\t100.00\tEUR-1\tCastings\tEUR\t1.15
ENDTRNS
TRNS\t5\tBILLPMT\t02/15/2026\tChecking\tBosch GmbH\t-100.00\tWIRE-1\tPay EUR-1\tEUR\t1.19
SPL\t6\tBILLPMT\t02/15/2026\tAccounts Payable\tBosch GmbH\t100.00\tWIRE-1\tPay EUR-1\tEUR\t1.19
ENDTRNS
TRNS\t7\tGENERAL JOURNAL\t02/15/2026\tRealized FX Loss\tBosch GmbH\t4.00\tFX-1\tFX loss on EUR-1\tUSD\t1
SPL\t8\tGENERAL JOURNAL\t02/15/2026\tAccounts Payable\tBosch GmbH\t-4.00\tFX-1\tFX loss on EUR-1\tUSD\t1
ENDTRNS
";
    let fx_path = dir.path().join("fx_loss.iif");
    std::fs::write(&fx_path, fx_loss_iif).unwrap();
    let db_fx = Arc::new(TenantDb::open(dir.path().join("fx_loss.sqlite")).unwrap());
    let rf = QuickBooksImporter::import_path(&fx_path, &db_fx, &opts).unwrap();
    assert!(rf.committed, "fx_loss import failed: {:?}", rf.errors);

    let ws_fx = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_fx),
        company.clone(),
        dir.path().join("att_fx"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    assert!(verify_workspace(&ws_fx).unwrap().passed);
    let feb_cash = bomcad_books::financial_statements(
        &ws_fx,
        d(2026, 2, 1),
        d(2026, 2, 28),
        bomcad_books::AccountingBasis::Cash,
    )
    .unwrap();
    assert_eq!(feb_cash.income_statement.net_income, dec("521.00"));
    assert!(feb_cash.balance_sheet.is_balanced);

    // 4. Symmetric FX gain case (€100 @ 1.15 paid at 1.11 = $111 with separate $4 FX gain journal)
    //    yields Cash P&L $640 - $111 = $529 and balanced Cash BS.
    let fx_gain_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tAccounts Payable\tAP\t2100
ACCNT\tSales\tINC\t4000
ACCNT\tRealized FX Gain\tINC\t4910
ACCNT\tSupplies\tEXP\t6150
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\tCURRENCY\tEXCHRATE
!ENDTRNS
TRNS\t1\tDEPOSIT\t02/05/2026\tChecking\tCustomer A\t640.00\tDEP-1\tCash sale\tUSD\t1
SPL\t2\tDEPOSIT\t02/05/2026\tSales\tCustomer A\t-640.00\tDEP-1\tCash sale\tUSD\t1
ENDTRNS
TRNS\t3\tBILL\t01/15/2026\tAccounts Payable\tBosch GmbH\t-100.00\tEUR-2\tCastings\tEUR\t1.15
SPL\t4\tBILL\t01/15/2026\tSupplies\tBosch GmbH\t100.00\tEUR-2\tCastings\tEUR\t1.15
ENDTRNS
TRNS\t5\tBILLPMT\t02/15/2026\tChecking\tBosch GmbH\t-100.00\tWIRE-2\tPay EUR-2\tEUR\t1.11
SPL\t6\tBILLPMT\t02/15/2026\tAccounts Payable\tBosch GmbH\t100.00\tWIRE-2\tPay EUR-2\tEUR\t1.11
ENDTRNS
TRNS\t7\tGENERAL JOURNAL\t02/15/2026\tAccounts Payable\tBosch GmbH\t4.00\tFX-2\tFX gain on EUR-2\tUSD\t1
SPL\t8\tGENERAL JOURNAL\t02/15/2026\tRealized FX Gain\tBosch GmbH\t-4.00\tFX-2\tFX gain on EUR-2\tUSD\t1
ENDTRNS
";
    let fxg_path = dir.path().join("fx_gain.iif");
    std::fs::write(&fxg_path, fx_gain_iif).unwrap();
    let db_fxg = Arc::new(TenantDb::open(dir.path().join("fx_gain.sqlite")).unwrap());
    let rfg = QuickBooksImporter::import_path(&fxg_path, &db_fxg, &opts).unwrap();
    assert!(rfg.committed, "fx_gain import failed: {:?}", rfg.errors);
    let ws_fxg = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db_fxg),
        company,
        dir.path().join("att_fxg"),
        Some(BusinessProfile::EnterpriseMfg),
    )
    .unwrap();
    assert!(verify_workspace(&ws_fxg).unwrap().passed);
    let feb_gain_cash = bomcad_books::financial_statements(
        &ws_fxg,
        d(2026, 2, 1),
        d(2026, 2, 28),
        bomcad_books::AccountingBasis::Cash,
    )
    .unwrap();
    assert_eq!(feb_gain_cash.income_statement.net_income, dec("529.00"));
    assert!(feb_gain_cash.balance_sheet.is_balanced);
}

#[test]
fn iif_same_batch_duplicate_under_different_id_warns() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("dup_warn.sqlite")).unwrap());
    let company = CompanyCode::new("FARM");
    let dup_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tOpening Balance Equity\tEQUITY\t3000
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t100\tGENERAL JOURNAL\t01/01/2026\tChecking\t\t25000.00\tOPEN-1\tOpening balance
SPL\t101\tGENERAL JOURNAL\t01/01/2026\tOpening Balance Equity\t\t-25000.00\tOPEN-1\tOpening balance
ENDTRNS
TRNS\t200\tGENERAL JOURNAL\t01/01/2026\tChecking\t\t25000.00\tOPEN-1\tOpening balance
SPL\t201\tGENERAL JOURNAL\t01/01/2026\tOpening Balance Equity\t\t-25000.00\tOPEN-1\tOpening balance
ENDTRNS
";
    let path = dir.path().join("dup.iif");
    std::fs::write(&path, dup_iif).unwrap();
    let opts = QuickBooksImportOptions {
        company,
        currency: Currency::USD,
        commit: false,
        business_profile: Some(BusinessProfile::AgFarm),
        ..Default::default()
    };
    let rep = QuickBooksImporter::import_path(&path, &db, &opts).unwrap();
    assert!(
        rep.warnings.iter().any(|w| w.contains("possible duplicate in this import batch")),
        "expected same-batch duplicate warning, got {:?}",
        rep.warnings
    );
}
