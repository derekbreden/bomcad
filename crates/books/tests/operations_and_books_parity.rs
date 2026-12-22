use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::str::FromStr;
use std::sync::{Arc, Barrier};

use bomcad_books::finance_service::{FinanceCaller, execute_books_op, open_books_workspace};
use bomcad_books::{
    ActionSignOff, BooksWorkspace, CloseMonthRequest, CreateInvoiceRequest, InvoiceLineInput,
    LoanKind, PaymentFrequency, PayrollLineInput, PayrollRegisterImportRequest,
    PostDepreciationRunRequest, RecordLoanPaymentRequest, RegisterFixedAssetRequest,
    RegisterLoanRequest, ReverseJournalRequest, ReversePayrollRequest,
    build_accountant_zip_bytes, build_accountant_zip_bytes_extended, close_month,
    create_customer_invoice, import_payroll_register, list_fixed_assets, list_stock,
    payroll_tax_filing_summary, post_depreciation_run, preview_depreciation, record_loan_payment,
    register_fixed_asset, register_loan, reverse_journal, reverse_payroll_register,
    verify_workspace,
};
use bomcad_erp_core::{Actor, CompanyCode, PartId, PlantId, Qty, Revision, Role, accounts};
use bomcad_ledger::{
    LedgerService, MovementRequest, StockLedger,
    inventory_service::build_tenant_ledger_policy,
};
use bomcad_master::{
    BomLineRecord, BomRecord, BusinessProfile, CompanyRecord, ItemRecord, MasterStore, PlantRecord,
    RoutingOpRecord, RoutingRecord, VendorRecord, WorkCenterRecord,
};
use bomcad_ops::service::OpsCaller;
use bomcad_ops::service::execution::{
    CompleteWorkOrderBody, ConfirmWorkOrderBody, KitWorkOrderBody, complete_work_order,
    confirm_work_order, kit_work_order,
};
use bomcad_ops::service::work_orders::{CreateWorkOrderBody, create_work_order};
use bomcad_platform_db::TenantDb;
use bomcad_procure::service::ProcureCaller;
use bomcad_procure::service::orders::{CreatePoRequest, create_po};
use bomcad_procure::service::receipts::{ReceivePoRequest, receive_po};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{from_value, json};
use tempfile::TempDir;
use zip::ZipArchive;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn owner_sign_off() -> ActionSignOff {
    ActionSignOff {
        confirmed: true,
        actor_id: Some("owner".into()),
        display_name: Some("Owner".into()),
        role: Some("admin".into()),
    }
}

fn unpack_zip(bytes: &[u8]) -> BTreeMap<String, String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let mut buf = String::new();
        let _ = f.read_to_string(&mut buf);
        out.insert(f.name().to_string(), buf);
    }
    out
}

fn setup_bike_shop(tmp: &TempDir, name: &str) -> (Arc<TenantDb>, BooksWorkspace) {
    let db = Arc::new(TenantDb::open(tmp.path().join(format!("{name}.sqlite"))).unwrap());
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "BIKES",
            "legal_name": "Maple Spoke Bikes",
            "business_profile": BusinessProfile::SmbGeneral,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        let tube: ItemRecord = from_value(json!({
            "id": "T0",
            "company": "BIKES",
            "sku": "T0",
            "name": "700x28 Inner Tube",
            "kind": "purchased",
            "base_unit": "ea",
            "valuation_method": "fifo",
            "standard_unit_cost_6dp": "4.00",
            "default_sell_price": "9.00"
        }))?;
        MasterStore::create(tx, &tube)?;
        let labor: ItemRecord = from_value(json!({
            "id": "LABOR",
            "company": "BIKES",
            "sku": "LABOR",
            "name": "Bench labor",
            "kind": "service",
            "base_unit": "hr",
            "standard_unit_cost_6dp": "0.00",
            "default_sell_price": "40.00"
        }))?;
        MasterStore::create(tx, &labor)?;
        Ok(())
    })
    .unwrap();

    let admin = Actor::system_admin("owner");
    let policy = build_tenant_ledger_policy(&db, &CompanyCode::new("BIKES"), "seed").unwrap();
    LedgerService::post_movement(
        db.as_ref(),
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "BIKES",
            "SHOP",
            "Main Shelf",
            "T0",
            Qty::each(1),
            dec("4.00"),
            d(2026, 12, 1),
            "PO-TUBE-1",
        ),
    )
    .unwrap();

    let ws = open_books_workspace(&db, tmp.path(), &CompanyCode::new("BIKES")).unwrap();
    (db, ws)
}

#[test]
fn mixed_repair_invoice_and_counter_sale_deplete_stocked_parts_with_labor() {
    let tmp = TempDir::new().unwrap();
    let admin = Actor::system_admin("owner");
    let cashier = Actor {
        id: "clerk-1".into(),
        display_name: "Sam".into(),
        roles: vec![Role::Cashier],
        allowed_companies: vec![CompanyCode::new("BIKES")],
        allowed_plants: vec![PlantId::new("SHOP")],
    };
    let cashier_caller = FinanceCaller {
        actor: &cashier,
        display_name: "Sam",
        is_agent: false,
    };
    let admin_caller = FinanceCaller {
        actor: &admin,
        display_name: "Owner",
        is_agent: false,
    };

    // 1. Direct mixed repair invoice (bench labor + 1 stocked tube) must atomically issue stock,
    //    post FIFO COGS ($4), block a subsequent cashier sale of T0, and pass verify_workspace.
    let (db_inv, ws_inv) = setup_bike_shop(&tmp, "repair_invoice");
    let inv = create_customer_invoice(
        &ws_inv,
        CreateInvoiceRequest {
            invoice_id: "INV-REP-1".into(),
            date: d(2026, 12, 10),
            due_date: Some(d(2026, 12, 10)),
            customer_id: "CUST-1".into(),
            customer_name: "Alex Rider".into(),
            estimate_id: None,
            customer_po: None,
            revenue_account: None,
            lines: vec![
                InvoiceLineInput {
                    part_id: "LABOR".into(),
                    description: "Flat repair bench labor".into(),
                    quantity: dec("1"),
                    unit_price: dec("40.00"),
                    is_service: true,
                    revenue_account: None,
                    deduction_expense_account: None,
                    dimensions: None,
                },
                InvoiceLineInput {
                    part_id: "T0".into(),
                    description: "700x28 Inner Tube".into(),
                    quantity: dec("1"),
                    unit_price: dec("9.00"),
                    is_service: false,
                    revenue_account: None,
                    deduction_expense_account: None,
                    dimensions: None,
                },
            ],
            dimensions: None,
            tax_amount: None,
            tax_note: String::new(),
            sign_off: owner_sign_off(),
        },
    )
    .expect("mixed repair invoice must succeed");
    assert_eq!(inv.grand_total, dec("49.00"));

    let stock_after = list_stock(&ws_inv, d(2026, 12, 31)).unwrap();
    let t0_qty: Decimal = stock_after
        .positions
        .iter()
        .filter(|s| s.part_id.as_str() == "T0")
        .map(|s| s.on_hand)
        .sum();
    assert_eq!(t0_qty, Decimal::ZERO);
    let tb_inv = bomcad_books::build_finance_engine(&ws_inv)
        .unwrap()
        .trial_balance(ws_inv.store(), ws_inv.company(), d(2026, 12, 31))
        .unwrap();
    assert_eq!(tb_inv.account_debit_minus_credit(accounts::COGS), dec("4.00"));
    assert_eq!(
        tb_inv.account_debit_minus_credit(accounts::INVENTORY_RAW),
        Decimal::ZERO
    );

    let second_sale = execute_books_op(
        &db_inv,
        tmp.path(),
        cashier_caller,
        "books.counter.sale",
        json!({
            "company": "BIKES",
            "receipt_id": "RCPT-TOO-LATE",
            "date": "2026-12-10",
            "plant": "SHOP",
            "part_id": "T0",
            "storage_location": "Main Shelf",
            "quantity": "1",
            "unit_price": "9.00",
            "currency": "USD",
            "tax_rate": "0",
            "amount_paid": "9.00",
            "payment": "cash",
            "confirmed": true
        }),
    );
    assert!(
        second_sale.is_err(),
        "already-invoiced T0 must not be sellable at counter"
    );
    let v_inv = verify_workspace(&ws_inv).unwrap();
    assert!(
        v_inv.passed,
        "verify_workspace failed after repair invoice: {v_inv:#?}"
    );

    // 2. Counter checkout selling BOTH bench labor (service) and 1x T0 (stocked) in one receipt
    //    must issue T0 + post COGS, allow returning service cleanly, and pass verify_workspace.
    let (db_pos, ws_pos) = setup_bike_shop(&tmp, "repair_counter");
    let sale_res = execute_books_op(
        &db_pos,
        tmp.path(),
        cashier_caller,
        "books.counter.sale",
        json!({
            "company": "BIKES",
            "receipt_id": "RCPT-REPAIR-1",
            "date": "2026-12-11",
            "plant": "SHOP",
            "lines": [
                {
                    "part_id": "LABOR",
                    "quantity": "1",
                    "unit_price": "40.00"
                },
                {
                    "part_id": "T0",
                    "storage_location": "Main Shelf",
                    "quantity": "1",
                    "unit_price": "9.00"
                }
            ],
            "currency": "USD",
            "tax_rate": "0",
            "amount_paid": "49.00",
            "payment": "cash",
            "confirmed": true
        }),
    )
    .expect("mixed labor + tube counter sale must succeed");
    assert_eq!(sale_res.data["grand_total"], "49.00");

    let tb_pos = bomcad_books::build_finance_engine(&ws_pos)
        .unwrap()
        .trial_balance(ws_pos.store(), ws_pos.company(), d(2026, 12, 31))
        .unwrap();
    assert_eq!(tb_pos.account_debit_minus_credit(accounts::COGS), dec("4.00"));
    assert_eq!(
        tb_pos.account_debit_minus_credit(accounts::INVENTORY_RAW),
        Decimal::ZERO
    );

    let dup_pos = execute_books_op(
        &db_pos,
        tmp.path(),
        cashier_caller,
        "books.counter.sale",
        json!({
            "company": "BIKES",
            "receipt_id": "RCPT-REPAIR-2",
            "date": "2026-12-11",
            "plant": "SHOP",
            "part_id": "T0",
            "storage_location": "Main Shelf",
            "quantity": "1",
            "unit_price": "9.00",
            "currency": "USD",
            "tax_rate": "0",
            "amount_paid": "9.00",
            "payment": "cash",
            "confirmed": true
        }),
    );
    assert!(dup_pos.is_err());

    // Returning the stocked tube on the mixed receipt restocks 1x T0 at $4 FIFO cost.
    execute_books_op(
        &db_pos,
        tmp.path(),
        admin_caller,
        "books.invoices.credit",
        json!({
            "company": "BIKES",
            "source_receipt_id": "RCPT-REPAIR-1",
            "source_receipt_line": 2,
            "credit_id": "CM-TUBE-1",
            "date": "2026-12-12",
            "customer_id": "CUST-POS",
            "customer_name": "Alex Rider",
            "amount": "9.00",
            "rma_restock": {
                "part_id": "T0",
                "quantity": "1",
                "destination": "fg"
            },
            "confirmed": true
        }),
    )
    .expect("returning stocked tube on mixed counter receipt must succeed");
    assert_eq!(
        list_stock(&ws_pos, d(2026, 12, 31))
            .unwrap()
            .positions
            .iter()
            .filter(|s| s.part_id.as_str() == "T0")
            .map(|s| s.on_hand)
            .sum::<Decimal>(),
        Decimal::ONE
    );

    // Crediting the remaining $40 bench labor line on the same mixed receipt succeeds without stock.
    execute_books_op(
        &db_pos,
        tmp.path(),
        admin_caller,
        "books.invoices.credit",
        json!({
            "company": "BIKES",
            "source_receipt_id": "RCPT-REPAIR-1",
            "source_receipt_line": 1,
            "credit_id": "CM-LABOR-1",
            "date": "2026-12-12",
            "customer_id": "CUST-POS",
            "customer_name": "Alex Rider",
            "amount": "40.00",
            "confirmed": true
        }),
    )
    .expect("crediting service labor line on mixed counter receipt must succeed");

    let v_pos = verify_workspace(&ws_pos).unwrap();
    assert!(
        v_pos.passed,
        "verify_workspace failed after mixed counter sale/return: {v_pos:#?}"
    );
}

fn setup_mfg_shop(tmp: &TempDir, name: &str, fg_std_cost: &str) -> (Arc<TenantDb>, BooksWorkspace) {
    let db = Arc::new(TenantDb::open(tmp.path().join(format!("{name}.sqlite"))).unwrap());
    let co = CompanyCode::new("MFG1");
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let company: CompanyRecord = from_value(json!({
            "company_code": "MFG1",
            "legal_name": "Cedar Valve & Pump",
            "business_profile": BusinessProfile::EnterpriseMfg,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &company)?;
        let plant: PlantRecord = from_value(json!({
            "plant_id": "P100",
            "company": "MFG1",
            "name": "Main Plant",
            "country_iso2": "US",
            "timezone": "UTC",
            "calendar_code": "STD"
        }))?;
        MasterStore::create(tx, &plant)?;
        MasterStore::create(
            tx,
            &WorkCenterRecord {
                id: "WC-CNC-01".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                code: "CNC01".into(),
                name: "CNC Machining Center".into(),
                daily_capacity_minutes: 480,
                shifts_per_day: 1,
                machine_count: 1,
                labor_rate_per_hr: dec("65.00"),
                setup_rate_per_hr: None,
                machine_overhead_rate_per_hr: dec("45.00"),
                alternate_wc_id: None,
                equipment_ids: vec![],
            },
        )?;
        let raw: ItemRecord = from_value(json!({
            "id": "RAW-CAST",
            "company": "MFG1",
            "sku": "RAW-CAST",
            "name": "Bronze Casting",
            "kind": "purchased",
            "base_unit": "ea",
            "valuation_method": "fifo",
            "standard_unit_cost_6dp": "15.00",
            "default_sell_price": "0.00"
        }))?;
        MasterStore::create(tx, &raw)?;
        let fg: ItemRecord = from_value(json!({
            "id": "FG-VALVE",
            "company": "MFG1",
            "sku": "FG-VALVE",
            "name": "Finished Valve Assembly",
            "kind": "manufactured",
            "base_unit": "ea",
            "valuation_method": "standard",
            "standard_unit_cost_6dp": fg_std_cost,
            "default_sell_price": "250.00"
        }))?;
        MasterStore::create(tx, &fg)?;
        MasterStore::create(
            tx,
            &RoutingRecord {
                id: "RTG-VALVE-A".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                item_id: PartId::new("FG-VALVE"),
                revision: Revision::new("A"),
                ops: vec![RoutingOpRecord {
                    op_seq: 10,
                    name: "Machine valve body".into(),
                    work_center_id: "WC-CNC-01".into(),
                    setup_minutes: dec("30"),
                    run_minutes_per_unit: dec("30"),
                    is_outside_process: false,
                    subcontract_vendor_id: None,
                    outside_min_lot_charge: None,
                    outside_per_unit_charge: None,
                    inspection_plan_id: None,
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                }],
            },
        )?;
        let bom_line: BomLineRecord = from_value(json!({
            "component_item_id": "RAW-CAST",
            "qty_per": "6",
            "unit": "ea",
            "scrap_pct": "0",
            "is_phantom": false
        }))?;
        MasterStore::create(
            tx,
            &BomRecord {
                id: "BOM-VALVE-A".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                parent_item_id: PartId::new("FG-VALVE"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: Some(d(2026, 1, 1)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![bom_line],
            },
        )?;
        Ok(())
    })
    .unwrap();

    let admin = Actor::system_admin("planner");
    let policy = build_tenant_ledger_policy(&db, &co, "seed").unwrap();
    LedgerService::post_movement(
        db.as_ref(),
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "MFG1",
            "P100",
            "MAIN",
            "RAW-CAST",
            Qty::each(10),
            dec("12.00"),
            d(2026, 12, 1),
            "PO-CAST-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        db.as_ref(),
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "MFG1",
            "P100",
            "MAIN",
            "RAW-CAST",
            Qty::each(8),
            dec("18.00"),
            d(2026, 12, 2),
            "PO-CAST-2",
        ),
    )
    .unwrap();

    let ws = open_books_workspace(&db, tmp.path(), &co).unwrap();
    (db, ws)
}

#[test]
fn work_order_variance_and_open_conversion_costs_reconcile_close_and_bridge_cpa_rollforward() {
    let tmp = TempDir::new().unwrap();
    let admin = Actor::system_admin("planner");
    let caller = OpsCaller {
        actor: &admin,
        is_agent: false,
    };

    // Trial A: 3-unit WO with $264 FIFO kit completed at $90 std ($270 FG, -$6 favorable variance).
    let (db_a, ws_a) = setup_mfg_shop(&tmp, "mfg_var", "90.00");
    let create_a: CreateWorkOrderBody = from_value(json!({
        "company": "MFG1",
        "id": "WO-VAR",
        "plant_id": "P100",
        "item_id": "FG-VALVE",
        "revision": "A",
        "qty_ordered": "3",
        "start_date": "2026-12-03",
        "due_date": "2026-12-10"
    }))
    .unwrap();
    create_work_order(&db_a, caller, create_a).unwrap();
    let kit_a: KitWorkOrderBody = from_value(json!({
        "company": "MFG1",
        "posting_date": "2026-12-04",
        "storage_location": "MAIN"
    }))
    .unwrap();
    kit_work_order(&db_a, caller, "WO-VAR", kit_a).unwrap();
    let cmp_a: CompleteWorkOrderBody = from_value(json!({
        "company": "MFG1",
        "good_qty": "3",
        "scrap_qty": "0",
        "storage_location": "FG",
        "completion_date": "2026-12-08",
        "close_when_complete": true
    }))
    .unwrap();
    complete_work_order(&db_a, caller, "WO-VAR", cmp_a).unwrap();

    let ledger_a = StockLedger::project(db_a.as_ref(), &CompanyCode::new("MFG1")).unwrap();
    assert_eq!(ledger_a.wip_balance_for_order("WO-VAR"), Decimal::ZERO);
    let rec_a = ledger_a.reconcile();
    assert!(
        rec_a.is_reconciled,
        "Trial A stock ledger failed reconcile: {rec_a:#?}"
    );

    let ver_a = verify_workspace(&ws_a).unwrap();
    assert!(ver_a.passed, "Trial A verify_workspace failed: {ver_a:#?}");
    close_month(
        &ws_a,
        CloseMonthRequest {
            year: 2026,
            month: 12,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner_sign_off(),
        },
    )
    .expect("Trial A December close must succeed");
    let zip_a = build_accountant_zip_bytes(
        &ws_a,
        d(2026, 12, 1),
        d(2026, 12, 31),
        "enterprise_mfg",
    )
    .unwrap();
    let files_a = unpack_zip(&zip_a.zip_bytes);
    let cogs_a = &files_a["06_cogs_inventory_rollforward.csv"];
    assert!(
        cogs_a.contains("Less: P&L Variance Bridge") && cogs_a.contains("5110"),
        "expected 5110 variance bridge in rollforward CSV:\n{cogs_a}"
    );
    assert!(
        cogs_a.contains(
            "Unexplained Rollforward Variance After P&L Bridge,Reconciliation Check,0.00,"
        ),
        "expected 0.00 unexplained variance after P&L bridge:\n{cogs_a}"
    );

    // Trial B & C: Open WO with $264 kit + 120m labor ($130) + 90m machine ($67.50) = $461.50 WIP,
    // verify & export while open, then complete at $88 std ($264 FG, +$197.50 unfavorable variance).
    let (db_b, ws_b) = setup_mfg_shop(&tmp, "mfg_open_and_close", "88.00");
    let create_b: CreateWorkOrderBody = from_value(json!({
        "company": "MFG1",
        "id": "WO-CONV",
        "plant_id": "P100",
        "item_id": "FG-VALVE",
        "revision": "A",
        "qty_ordered": "3",
        "start_date": "2026-12-03",
        "due_date": "2026-12-20"
    }))
    .unwrap();
    create_work_order(&db_b, caller, create_b).unwrap();
    kit_work_order(
        &db_b,
        caller,
        "WO-CONV",
        from_value(json!({
            "company": "MFG1",
            "posting_date": "2026-12-04",
            "storage_location": "MAIN"
        }))
        .unwrap(),
    )
    .unwrap();
    let conf_b: ConfirmWorkOrderBody = from_value(json!({
        "company": "MFG1",
        "seq": 10,
        "good_qty": "3",
        "scrap_qty": "0",
        "actual_labor_minutes": "120",
        "actual_machine_minutes": "90"
    }))
    .unwrap();
    confirm_work_order(&db_b, caller, "WO-CONV", conf_b).unwrap();

    let ledger_open = StockLedger::project(db_b.as_ref(), &CompanyCode::new("MFG1")).unwrap();
    assert_eq!(ledger_open.wip_balance_for_order("WO-CONV"), dec("461.50"));
    let rec_open = ledger_open.reconcile();
    assert!(
        rec_open.is_reconciled,
        "Trial B open WO reconcile failed: {rec_open:#?}"
    );
    let ver_open = verify_workspace(&ws_b).unwrap();
    assert!(
        ver_open.passed,
        "Trial B open WO verify_workspace failed: {ver_open:#?}"
    );
    let zip_open = build_accountant_zip_bytes(
        &ws_b,
        d(2026, 12, 1),
        d(2026, 12, 31),
        "enterprise_mfg",
    )
    .unwrap();
    assert!(!zip_open.zip_bytes.is_empty());

    // Complete WO-CONV at $88 std ($264 FG, $197.50 unfavorable variance).
    complete_work_order(
        &db_b,
        caller,
        "WO-CONV",
        from_value(json!({
            "company": "MFG1",
            "good_qty": "3",
            "scrap_qty": "0",
            "storage_location": "FG",
            "completion_date": "2026-12-18",
            "close_when_complete": true
        }))
        .unwrap(),
    )
    .unwrap();
    let ledger_done = StockLedger::project(db_b.as_ref(), &CompanyCode::new("MFG1")).unwrap();
    assert_eq!(ledger_done.wip_balance_for_order("WO-CONV"), Decimal::ZERO);
    let rec_done = ledger_done.reconcile();
    assert!(
        rec_done.is_reconciled,
        "Trial C completed WO reconcile failed: {rec_done:#?}"
    );
    let ver_done = verify_workspace(&ws_b).unwrap();
    assert!(
        ver_done.passed,
        "Trial C verify_workspace failed: {ver_done:#?}"
    );
    close_month(
        &ws_b,
        CloseMonthRequest {
            year: 2026,
            month: 12,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner_sign_off(),
        },
    )
    .expect("Trial C December close must succeed");
    let zip_done = build_accountant_zip_bytes(
        &ws_b,
        d(2026, 12, 1),
        d(2026, 12, 31),
        "enterprise_mfg",
    )
    .unwrap();
    let files_done = unpack_zip(&zip_done.zip_bytes);
    let cogs_done = &files_done["06_cogs_inventory_rollforward.csv"];
    assert!(
        cogs_done.contains(
            "Unexplained Rollforward Variance After P&L Bridge,Reconciliation Check,0.00,"
        ),
        "expected 0.00 unexplained variance after P&L bridge on Trial C:\n{cogs_done}"
    );
}

#[test]
fn depreciation_reversal_syncs_register_payroll_cutoff_and_pre_origination_loan_payment() {
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(tmp.path().join("farm_controls.sqlite")).unwrap());
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "FARM",
            "legal_name": "Prairie Line Farm",
            "business_profile": BusinessProfile::AgFarm,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        Ok(())
    })
    .unwrap();
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("FARM"),
        tmp.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();

    // 1. Fixed asset depreciation reversal resets register, passes verify, and allows replacement.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SPRAY-1".into(),
            name: "Field Sprayer".into(),
            category: "Farm Machinery".into(),
            in_service_date: d(2026, 3, 1),
            acquisition_date: Some(d(2026, 3, 1)),
            cost_basis: dec("20000.00"),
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
            enterprise_tag: Some("Corn".into()),
            serial_or_vin: None,
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let run1 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "D1".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    assert_eq!(run1.total_depreciation, dec("4000.00"));
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: run1.journal_entry_id.clone().unwrap(),
            date: d(2026, 12, 31),
            reason: "Recomputing depreciation method".into(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let after_rev = list_fixed_assets(&ws).unwrap();
    let sprayer = after_rev.iter().find(|a| a.asset_id == "SPRAY-1").unwrap();
    assert_eq!(sprayer.accumulated_depreciation, Decimal::ZERO);
    assert_eq!(sprayer.net_book_value, dec("20000.00"));
    assert!(sprayer.depreciated_tax_years.is_empty());
    let ver_rev = verify_workspace(&ws).unwrap();
    assert!(
        ver_rev.passed,
        "verify_workspace failed after depreciation reversal: {ver_rev:#?}"
    );

    let run2 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "D1".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner_sign_off(),
        },
    )
    .expect("replacement depreciation run must succeed after reversing prior run");
    assert_eq!(run2.total_depreciation, dec("4000.00"));
    assert_eq!(run2.journal_entry_id.as_deref(), Some("DEPR-D1-R2"));
    let sprayer_after = list_fixed_assets(&ws)
        .unwrap()
        .into_iter()
        .find(|a| a.asset_id == "SPRAY-1")
        .unwrap();
    assert_eq!(sprayer_after.accumulated_depreciation, dec("4000.00"));
    assert_eq!(sprayer_after.net_book_value, dec("16000.00"));

    // 2. Subsequent-year (2027-01-03) reversal of a 2026 Form 943 payroll batch keeps 2026
    //    annual Form 943 summary and CPA CSV 13 reconciled as of 2026-12-31 with disclosure.
    let pr = import_payroll_register(
        &ws,
        PayrollRegisterImportRequest {
            batch_id: "PR-2026-DEC".into(),
            provider_name: "Manual".into(),
            pay_period_start: d(2026, 12, 1),
            pay_period_end: d(2026, 12, 15),
            posting_date: d(2026, 12, 20),
            bank_account: "1100".into(),
            lines: vec![
                PayrollLineInput {
                    cost_center: "FIELD".into(),
                    gross_wages: dec("4000.00"),
                    employer_taxes: dec("346.00"),
                    employee_withholdings: dec("706.00"),
                    net_pay: dec("3294.00"),
                    is_h2a_exempt: false,
                    h2a_exempt_wages: None,
                    enterprise_tag: Some("Corn".into()),
                },
                PayrollLineInput {
                    cost_center: "H2A".into(),
                    gross_wages: dec("2500.00"),
                    employer_taxes: Decimal::ZERO,
                    employee_withholdings: Decimal::ZERO,
                    net_pay: dec("2500.00"),
                    is_h2a_exempt: true,
                    h2a_exempt_wages: Some(dec("2500.00")),
                    enterprise_tag: Some("Corn".into()),
                },
            ],
            tax_remittance_date: None,
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: pr.payroll_journal_id.clone(),
            date: d(2027, 1, 3),
            reason: "Voided duplicate check after year-end".into(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let f943 = payroll_tax_filing_summary(&ws, 2026).unwrap();
    assert_eq!(f943.form_943_batch_count, 1);
    assert_eq!(f943.total_gross_wages, dec("6500.00"));
    assert_eq!(f943.total_fica_subject_wages, dec("4000.00"));
    assert_eq!(f943.total_h2a_exempt_wages, dec("2500.00"));

    let zip_2026 = build_accountant_zip_bytes_extended(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        true,
    )
    .unwrap();
    let files_2026 = unpack_zip(&zip_2026.zip_bytes);
    let csv_943 = &files_2026["13_form_943_payroll_summary.csv"];
    assert!(
        !csv_943.contains("UNRECONCILED"),
        "2026 Form 943 CSV must stay reconciled on 2027 reversal:\n{csv_943}"
    );
    assert!(
        csv_943.contains("6500.00") && csv_943.contains("subsequent_period_reversal"),
        "expected $6,500.00 and subsequent_period_reversal disclosure in CSV 13:\n{csv_943}"
    );

    // 3. Loan payment dated before origination must be rejected in every split mode.
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LN-DEC".into(),
            lender_name: "County Ag Bank".into(),
            loan_kind: LoanKind::TermLoan,
            origination_date: d(2025, 12, 4),
            maturity_date: d(2030, 12, 4),
            original_principal: dec("50000.00"),
            credit_limit: None,
            apr_percent: dec("7.00"),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(5),
            liability_account: None,
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    for (pay_id, actual_365, exp_p, exp_i) in [
        ("PAY-PRE-DEFAULT", false, None, None),
        ("PAY-PRE-365", true, None, None),
        (
            "PAY-PRE-EXPLICIT",
            false,
            Some(dec("800.00")),
            Some(dec("200.00")),
        ),
    ] {
        let err = record_loan_payment(
            &ws,
            RecordLoanPaymentRequest {
                payment_id: pay_id.into(),
                loan_id: "LN-DEC".into(),
                date: d(2025, 11, 4),
                total_payment: Some(dec("1000.00")),
                principal_amount: exp_p,
                interest_amount: exp_i,
                use_actual_365_interest: actual_365,
                pay_from_account: "1100".into(),
                memo: String::new(),
                sign_off: owner_sign_off(),
            },
        )
        .expect_err("pre-origination loan payment must be rejected");
        assert!(
            err.to_string().contains("cannot precede loan"),
            "unexpected error for {pay_id}: {err}"
        );
    }

    let ver_final = verify_workspace(&ws).unwrap();
    assert!(
        ver_final.passed,
        "final farm workspace verify failed: {ver_final:#?}"
    );
}

#[test]
fn concurrent_work_order_confirmations_never_double_yield_labor_or_journals_and_require_approved_work_center() {
    let tmp = TempDir::new().unwrap();
    let admin = Actor::system_admin("planner");
    let caller = OpsCaller {
        actor: &admin,
        is_agent: false,
    };

    // 1. Race two unversioned confirm_work_order calls (with 60m labor) across 20 fresh runs.
    //    Every single run must admit exactly 1 confirmation (3 units, $329 WIP) and pass CPA ZIP.
    for run in 0..20 {
        let (db, ws) = setup_mfg_shop(&tmp, &format!("race_{run}"), "90.00");
        let wo_id = format!("WO-RACE-{run}");
        create_work_order(
            &db,
            caller,
            from_value(json!({
                "company": "MFG1",
                "id": wo_id,
                "plant_id": "P100",
                "item_id": "FG-VALVE",
                "revision": "A",
                "qty_ordered": "3",
                "start_date": "2026-12-03",
                "due_date": "2026-12-10"
            }))
            .unwrap(),
        )
        .unwrap();
        kit_work_order(
            &db,
            caller,
            &wo_id,
            from_value(json!({
                "company": "MFG1",
                "posting_date": "2026-12-04",
                "storage_location": "MAIN"
            }))
            .unwrap(),
        )
        .unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let results: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = ["op-a", "op-b"]
                .into_iter()
                .map(|actor_id| {
                    let db = Arc::clone(&db);
                    let barrier = Arc::clone(&barrier);
                    let wo_id = wo_id.clone();
                    s.spawn(move || {
                        let actor = Actor::system_admin(actor_id);
                        let c = OpsCaller {
                            actor: &actor,
                            is_agent: false,
                        };
                        let body: ConfirmWorkOrderBody = from_value(json!({
                            "company": "MFG1",
                            "seq": 10,
                            "good_qty": "3",
                            "scrap_qty": "0",
                            "actual_labor_minutes": "60",
                            "actual_machine_minutes": "0",
                            "confirmed_at": "2026-12-05"
                        }))
                        .unwrap();
                        barrier.wait();
                        confirm_work_order(&db, c, &wo_id, body)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let ok_count = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(ok_count, 1, "run {run} expected 1 winner, got {results:#?}");

        let ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("MFG1")).unwrap();
        assert_eq!(
            ledger.wip_balance_for_order(&wo_id),
            dec("329.00"),
            "run {run}: $264 kit + $65 labor must be $329.00"
        );
        let ver = verify_workspace(&ws).unwrap();
        assert!(ver.passed, "run {run} verify failed: {ver:#?}");
        if run == 0 {
            let zip = build_accountant_zip_bytes(
                &ws,
                d(2026, 12, 1),
                d(2026, 12, 31),
                "enterprise_mfg",
            )
            .expect("CPA export must pass after raced confirmation");
            assert!(!zip.zip_bytes.is_empty());
        }
    }

    // 2. Closed December must reject even a quantity-only confirmation dated in December.
    let (db_closed, ws_closed) = setup_mfg_shop(&tmp, "closed_qty_confirm", "90.00");
    create_work_order(
        &db_closed,
        caller,
        from_value(json!({
            "company": "MFG1",
            "id": "WO-CLOSED",
            "plant_id": "P100",
            "item_id": "FG-VALVE",
            "revision": "A",
            "qty_ordered": "3",
            "start_date": "2026-12-03",
            "due_date": "2026-12-10"
        }))
        .unwrap(),
    )
    .unwrap();
    close_month(
        &ws_closed,
        CloseMonthRequest {
            year: 2026,
            month: 12,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let closed_err = confirm_work_order(
        &db_closed,
        caller,
        "WO-CLOSED",
        from_value(json!({
            "company": "MFG1",
            "seq": 10,
            "good_qty": "1",
            "scrap_qty": "0",
            "actual_labor_minutes": "0",
            "actual_machine_minutes": "0",
            "confirmed_at": "2026-12-20"
        }))
        .unwrap(),
    )
    .expect_err("quantity-only confirmation inside closed December must fail closed");
    assert!(
        closed_err.to_string().to_ascii_lowercase().contains("closed"),
        "expected closed period error, got: {closed_err}"
    );

    // 3. Omitting WorkCenterRecord must refuse to fabricate $65/$45 labor/machine entries.
    let (db_nowc, _ws_nowc) = setup_mfg_shop(&tmp, "missing_wc", "90.00");
    db_nowc
        .with_writer_tx(|tx| {
            tx.execute(
                "DELETE FROM master_entities WHERE id = 'WC-CNC-01'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    create_work_order(
        &db_nowc,
        caller,
        from_value(json!({
            "company": "MFG1",
            "id": "WO-NOWC",
            "plant_id": "P100",
            "item_id": "FG-VALVE",
            "revision": "A",
            "qty_ordered": "3",
            "start_date": "2026-12-03",
            "due_date": "2026-12-10"
        }))
        .unwrap(),
    )
    .unwrap();
    let nowc_err = confirm_work_order(
        &db_nowc,
        caller,
        "WO-NOWC",
        from_value(json!({
            "company": "MFG1",
            "seq": 10,
            "good_qty": "1",
            "scrap_qty": "0",
            "actual_labor_minutes": "60",
            "actual_machine_minutes": "0",
            "confirmed_at": "2026-12-05"
        }))
        .unwrap(),
    )
    .expect_err("missing work center master must fail closed when confirming labor");
    assert!(
        nowc_err.to_string().contains("Work center 'WC-CNC-01' is missing"),
        "unexpected missing work center error: {nowc_err}"
    );
}

#[test]
fn eur_service_po_receipt_uses_receipt_fx_rate_consistently_for_preview_and_journal() {
    let tmp = TempDir::new().unwrap();
    let (db, ws) = setup_mfg_shop(&tmp, "eur_service_po", "90.00");
    db.with_writer_tx(|tx| {
        let vendor: VendorRecord = from_value(json!({
            "id": "VEND-EU",
            "company": "MFG1",
            "code": "V-EU",
            "name": "Euro Precision Machining GmbH",
            "currency": "EUR"
        }))?;
        MasterStore::create(tx, &vendor)?;
        Ok(())
    })
    .unwrap();

    let admin = Actor::system_admin("buyer");
    let pc = ProcureCaller {
        actor: &admin,
        display_name: "Buyer",
        is_agent: false,
    };
    let po_req: CreatePoRequest = from_value(json!({
        "id": "PO-EU-SVC",
        "company": "MFG1",
        "plant_id": "P100",
        "vendor_id": "VEND-EU",
        "order_date": "2026-12-01",
        "currency": "EUR",
        "fx_rate_to_functional": "1.20",
        "lines": [{
            "line_no": 1,
            "item_id": "SVC-ANODIZE",
            "description": "Outsourced anodizing service",
            "unit_cost": "100.00",
            "qty_ordered": "1",
            "item_category": "service",
            "expense_account": "6100"
        }]
    }))
    .unwrap();
    create_po(&db, pc, po_req).unwrap();

    let rec_req: ReceivePoRequest = from_value(json!({
        "company": "MFG1",
        "receipt_id": "GR-EU-SVC",
        "posting_date": "2026-12-05",
        "fx_rate_to_functional": "1.25",
        "lines": [{
            "po_line_no": 1,
            "quantity_received": "1"
        }]
    }))
    .unwrap();
    let outcome = receive_po(&db, pc, "PO-EU-SVC", rec_req).unwrap();
    let ns = &outcome.data["non_stock_receipts"][0];
    assert_eq!(ns["functional_amount"], "125");

    let tb = bomcad_books::build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
        .unwrap();
    assert_eq!(tb.account_debit_minus_credit("6100"), dec("125.00"));
    // $264 seeded castings GR/IR + $125 EUR service receipt at 1.25 FX = $389.00.
    assert_eq!(
        -tb.account_debit_minus_credit(accounts::GR_IR_CLEARING),
        dec("389.00")
    );
    let ver = verify_workspace(&ws).unwrap();
    assert!(ver.passed, "verify failed after EUR service receipt: {ver:#?}");
}

#[test]
fn opening_sec179_carryforward_loan_reversal_cutoff_and_atomic_payroll_reversal() {
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(tmp.path().join("farm_edge.sqlite")).unwrap());
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "FARM2",
            "legal_name": "Prairie Creek Orchards",
            "business_profile": BusinessProfile::AgFarm,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        Ok(())
    })
    .unwrap();
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("FARM2"),
        tmp.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();

    // 1. Opening Section 179 carryforward must apply in the first later-year Bomcad preview.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SPRAY-CF".into(),
            name: "Migrated Orchard Sprayer".into(),
            category: "Farm Machinery".into(),
            in_service_date: d(2025, 4, 1),
            acquisition_date: Some(d(2025, 4, 1)),
            cost_basis: dec("20000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: Some(dec("10000.00")),
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: Some("Orchard".into()),
            serial_or_vin: None,
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: Some(dec("7000.00")),
            opening_depreciated_through_year: Some(2025),
            opening_section_179_carryforward: Some(dec("5000.00")),
            notes: String::new(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let preview = preview_depreciation(
        &ws,
        &PostDepreciationRunRequest {
            run_id: "DEPR-2026-CF".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["SPRAY-CF".into()],
            business_income_limit: Some(dec("50000.00")),
            tax_regime: None,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    assert_eq!(preview.lines.len(), 1);
    assert_eq!(
        preview.lines[0].section_179_amount,
        dec("5000.00"),
        "opening Sec 179 carryforward must be claimed in first later-year run: {:#?}",
        preview.lines[0]
    );

    // 2. January 2027 reversal of a December 2026 loan payment must preserve 2026 loan schedule.
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LN-CUTOFF".into(),
            lender_name: "Ag Credit".into(),
            loan_kind: LoanKind::TermLoan,
            origination_date: d(2026, 1, 15),
            maturity_date: d(2031, 1, 15),
            original_principal: dec("20000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(5),
            liability_account: None,
            proceeds_account: Some("1100".into()),
            is_mortgage: Some(false),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let pmt = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LPMT-DEC".into(),
            loan_id: "LN-CUTOFF".into(),
            date: d(2026, 12, 15),
            total_payment: Some(dec("1200.00")),
            principal_amount: Some(dec("1000.00")),
            interest_amount: Some(dec("200.00")),
            use_actual_365_interest: false,
            pay_from_account: "1100".into(),
            memo: "Dec installment".into(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: pmt.journal_entry_id.clone(),
            date: d(2027, 1, 3),
            reason: "Returned ACH".into(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let zip_2026 = build_accountant_zip_bytes_extended(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        "ag_farm",
        true,
    )
    .unwrap();
    let files_2026 = unpack_zip(&zip_2026.zip_bytes);
    let loan_csv = &files_2026["14_loan_loc_interest_schedule.csv"];
    assert!(
        loan_csv.contains("LN-CUTOFF,TermLoan,Ag Credit")
            && loan_csv.contains(",1000.00,200.00,19000.00,"),
        "2026 loan schedule must retain Dec 2026 payment when reversed in Jan 2027:\n{loan_csv}"
    );
    assert!(
        !loan_csv.contains("UNRECONCILED"),
        "2026 loan schedule must not show UNRECONCILED variance:\n{loan_csv}"
    );

    // 3. reverse_payroll_register must be atomic: if remittance journal fails to reverse, wages
    //    journal must NOT be reversed either.
    let pr = import_payroll_register(
        &ws,
        PayrollRegisterImportRequest {
            batch_id: "PR-ATOM-1".into(),
            provider_name: "Manual".into(),
            pay_period_start: d(2026, 11, 1),
            pay_period_end: d(2026, 11, 15),
            posting_date: d(2026, 11, 15),
            bank_account: "1100".into(),
            lines: vec![PayrollLineInput {
                cost_center: "ORCHARD".into(),
                gross_wages: dec("2000.00"),
                employer_taxes: dec("153.00"),
                employee_withholdings: dec("300.00"),
                net_pay: dec("1700.00"),
                is_h2a_exempt: false,
                h2a_exempt_wages: None,
                enterprise_tag: Some("Orchard".into()),
            }],
            tax_remittance_date: Some(d(2026, 11, 16)),
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    // Pre-reverse ONLY the remittance journal so reversing the full payroll batch fails on step 2.
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: pr.tax_remittance_journal_id.clone().unwrap(),
            date: d(2026, 11, 17),
            reason: "Already reversed".into(),
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let atom_err = reverse_payroll_register(
        &ws,
        ReversePayrollRequest {
            batch_id: "PR-ATOM-1".into(),
            reversal_date: d(2026, 11, 18),
            sign_off: owner_sign_off(),
        },
    )
    .expect_err("batch reversal must fail when remittance journal is already reversed");
    assert!(atom_err.to_string().contains("already been reversed"), "{atom_err}");
    // Because reverse_payroll_register stages both reversals into one append, PAYROLL-PR-ATOM-1
    // must still be unreversed!
    let still_active = bomcad_books::list_payroll_imports(&ws)
        .unwrap()
        .into_iter()
        .find(|b| b.batch_id == "PR-ATOM-1")
        .unwrap();
    assert!(!still_active.is_reversed, "failed atomic reversal must not reverse wages journal");
}

#[test]
fn cpa_export_snapshot_stays_internally_consistent_under_concurrent_journal_posting() {
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(tmp.path().join("cpa_snap.sqlite")).unwrap());
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "SNAP",
            "legal_name": "Cedar Snapshot Co",
            "business_profile": BusinessProfile::SmbGeneral,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        Ok(())
    })
    .unwrap();
    let ws = Arc::new(
        BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            CompanyCode::new("SNAP"),
            tmp.path().join("att"),
            Some(BusinessProfile::SmbGeneral),
        )
        .unwrap(),
    );
    bomcad_books::record_opening_balances(
        &ws,
        bomcad_books::OpeningBalanceRequest {
            entry_id: "OPEN-SNAP".into(),
            date: d(2026, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                bomcad_books::OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("10000.00"),
                    side: Some("debit".into()),
                },
                bomcad_books::OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("10000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let ws_writer = Arc::clone(&ws);
    let b_writer = Arc::clone(&barrier);
    let writer = std::thread::spawn(move || {
        b_writer.wait();
        for i in 1..=15 {
            bomcad_books::post_manual_journal(
                &ws_writer,
                bomcad_books::PostManualJournalRequest {
                    entry_id: format!("JE-RACE-{i:02}"),
                    date: d(2026, 1, 10),
                    reference: format!("ADJ-{i:02}"),
                    memo: format!("Concurrent posting {i}"),
                    period_13_adjustment: false,
                    lines: vec![
                        bomcad_books::ManualJournalLineInput {
                            account: "6300".into(),
                            debit: Some(dec("10.00")),
                            credit: None,
                            memo: format!("Expense {i}"),
                            dimensions: None,
                            cost_center: None,
                            wbs: None,
                            ..Default::default()
                        },
                        bomcad_books::ManualJournalLineInput {
                            account: "1100".into(),
                            debit: None,
                            credit: Some(dec("10.00")),
                            memo: format!("Cash {i}"),
                            dimensions: None,
                            cost_center: None,
                            wbs: None,
                            ..Default::default()
                        },
                    ],
                    sign_off: owner_sign_off(),
                },
            )
            .unwrap();
        }
    });

    barrier.wait();
    for attempt in 0..6 {
        let zip = build_accountant_zip_bytes(
            &ws,
            d(2026, 1, 1),
            d(2026, 1, 31),
            "smb_general",
        )
        .unwrap();
        let files = unpack_zip(&zip.zip_bytes);
        let extract_1100_tb = |csv_text: &str| -> Decimal {
            let mut rdr = csv::Reader::from_reader(csv_text.as_bytes());
            for rec in rdr.records().flatten() {
                if rec.get(0) == Some("1100") {
                    let dr = dec(rec.get(3).unwrap_or("0"));
                    let cr = dec(rec.get(4).unwrap_or("0"));
                    return dr - cr;
                }
            }
            Decimal::ZERO
        };
        let extract_1100_bs = |csv_text: &str| -> Decimal {
            let mut rdr = csv::Reader::from_reader(csv_text.as_bytes());
            for rec in rdr.records().flatten() {
                if rec.get(1) == Some("1100") {
                    return dec(rec.get(4).unwrap_or("0"));
                }
            }
            Decimal::ZERO
        };
        let extract_1100_gl = |csv_text: &str| -> Decimal {
            let mut rdr = csv::Reader::from_reader(csv_text.as_bytes());
            let mut net = Decimal::ZERO;
            for rec in rdr.records().flatten() {
                if rec.get(2) == Some("1100") {
                    let dr = dec(rec.get(7).unwrap_or("0"));
                    let cr = dec(rec.get(8).unwrap_or("0"));
                    net += dr - cr;
                }
            }
            net
        };
        let tb_cash = extract_1100_tb(&files["04_trial_balance.csv"]);
        let bs_cash = extract_1100_bs(&files["03_balance_sheet.csv"]);
        let gl_cash = extract_1100_gl(&files["05_general_ledger_detail.csv"]);
        assert_eq!(
            bs_cash, tb_cash,
            "attempt {attempt}: BS cash ({bs_cash}) != TB cash ({tb_cash})"
        );
        assert_eq!(
            gl_cash, tb_cash,
            "attempt {attempt}: GL detail cash ({gl_cash}) != TB cash ({tb_cash})"
        );
    }
    writer.join().unwrap();
}

#[test]
fn bank_csv_rejects_comma_decimal_schedule_f_routes_spraying_repairs_and_migrated_asset_blocks_funding() {
    // 1. Bank CSV parser must reject European comma-decimal '-218,40' instead of posting -$21,840.
    assert!(
        bomcad_books::banking::parse_flexible_money("-218,40").is_err(),
        "European comma decimal must fail closed"
    );
    assert_eq!(
        bomcad_books::banking::parse_flexible_money("-$1,218.40").unwrap(),
        dec("-1218.40")
    );

    // 2. Schedule F routes 'Custom Spraying Repairs' to Line 25 (Repairs), not Line 13 (Custom hire),
    //    and migrated fixed assets with opening depreciation reject funding_account to prevent double-crediting.
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(tmp.path().join("farm_guards.sqlite")).unwrap());
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "FGRD",
            "legal_name": "Prairie Guard Farm",
            "business_profile": BusinessProfile::AgFarm,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        Ok(())
    })
    .unwrap();
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        CompanyCode::new("FGRD"),
        tmp.path().join("att"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    bomcad_books::create_account(
        &ws,
        bomcad_books::CreateAccountRequest {
            code: "6255".into(),
            name: "Custom Spraying Repairs".into(),
            account_type: bomcad_erp_core::AccountType::Expense,
            role: bomcad_books::AccountRole::Expense,
            parent_code: None,
            tax_line_hint: None,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    bomcad_books::post_manual_journal(
        &ws,
        bomcad_books::PostManualJournalRequest {
            entry_id: "JE-REP-1".into(),
            date: d(2026, 5, 1),
            reference: "REP-1".into(),
            memo: "Boom nozzle repair".into(),
            period_13_adjustment: false,
            lines: vec![
                bomcad_books::ManualJournalLineInput {
                    account: "6255".into(),
                    debit: Some(dec("350.00")),
                    credit: None,
                    memo: String::new(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                bomcad_books::ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("350.00")),
                    memo: String::new(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let sf = bomcad_books::build_schedule_f_report(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        bomcad_books::AccountingBasis::Cash,
    )
    .unwrap();
    let rep_line = sf
        .part_ii_expenses
        .iter()
        .find(|l| l.line == "25")
        .expect("Schedule F Line 25 should contain Custom Spraying Repairs");
    assert_eq!(rep_line.amount, dec("350.00"));

    let mig_err = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "FA-MIG-DUP".into(),
            name: "Existing Tractor".into(),
            category: "Farm Machinery".into(),
            in_service_date: d(2023, 3, 1),
            acquisition_date: Some(d(2023, 3, 1)),
            cost_basis: dec("50000.00"),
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
            opening_accumulated_depreciation: Some(dec("15000.00")),
            opening_depreciated_through_year: Some(2025),
            opening_section_179_carryforward: None,
            notes: String::new(),
            sign_off: owner_sign_off(),
        },
    )
    .expect_err("migrated asset with opening depreciation must reject funding_account");
    assert!(mig_err.to_string().contains("Register Only"), "{mig_err}");
}

#[test]
fn catalog_price_tamper_changes_audit_digest_unsupported_grir_fails_and_fruit_tree_uses_macrs10_sl() {
    // 1. Direct SQLite edit of ItemRecord.default_sell_price changes audit_digest_sha256.
    let tmp = TempDir::new().unwrap();
    let (db, ws) = setup_bike_shop(&tmp, "price_digest");
    let before = verify_workspace(&ws).unwrap();
    assert!(before.passed, "{before:#?}");
    db.with_writer_tx(|tx| {
        tx.execute(
            "UPDATE master_entities SET payload_json = replace(payload_json, '\"default_sell_price\":\"9.00\"', '\"default_sell_price\":\"8.00\"') WHERE id = 'T0'",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let after = verify_workspace(&ws).unwrap();
    assert_ne!(
        before.audit_digest_sha256, after.audit_digest_sha256,
        "mutating catalog sell price in master_entities must change audit_digest_sha256"
    );

    // 2. Unsupported $5,000 credit to GR/IR Clearing 2110 without goods receipts fails verify & CPA export.
    bomcad_books::create_account(
        &ws,
        bomcad_books::CreateAccountRequest {
            code: "2110".into(),
            name: "GR/IR Clearing".into(),
            account_type: bomcad_erp_core::AccountType::Liability,
            role: bomcad_books::AccountRole::ReceiptClearing,
            parent_code: None,
            tax_line_hint: None,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    bomcad_books::post_manual_journal(
        &ws,
        bomcad_books::PostManualJournalRequest {
            entry_id: "JE-UNBACKED-GRIR".into(),
            date: d(2026, 2, 1),
            reference: "ACCR-2110".into(),
            memo: "Manual GR/IR accrual without goods receipt".into(),
            period_13_adjustment: false,
            lines: vec![
                bomcad_books::ManualJournalLineInput {
                    account: "6300".into(),
                    debit: Some(dec("5000.00")),
                    credit: None,
                    memo: String::new(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                bomcad_books::ManualJournalLineInput {
                    account: "2110".into(),
                    debit: None,
                    credit: Some(dec("5000.00")),
                    memo: String::new(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    let bad_grir = verify_workspace(&ws).unwrap();
    assert!(!bad_grir.passed, "unbacked GR/IR 2110 must fail verify: {bad_grir:#?}");
    assert!(
        bad_grir
            .checks
            .iter()
            .flat_map(|c| c.issues.iter())
            .any(|i| i.contains("GR/IR clearing (2110)")),
        "{bad_grir:#?}"
    );
    assert!(
        build_accountant_zip_bytes(&ws, d(2026, 1, 1), d(2026, 12, 31), "smb_general").is_err(),
        "CPA export must fail closed on unbacked GR/IR 2110"
    );

    // 3. Bearing fruit trees reject 10-yr DB and use 10-yr MACRS Straight-Line (5% yr 1 = $2,500 on $50k).
    let fdb = Arc::new(TenantDb::open(tmp.path().join("orchard.sqlite")).unwrap());
    fdb.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = from_value(json!({
            "company_code": "ORCH",
            "legal_name": "Prairie Creek Orchards",
            "business_profile": BusinessProfile::AgFarm,
            "base_currency": "USD"
        }))?;
        MasterStore::create(tx, &co)?;
        Ok(())
    })
    .unwrap();
    let fws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&fdb),
        CompanyCode::new("ORCH"),
        tmp.path().join("att_orch"),
        Some(BusinessProfile::AgFarm),
    )
    .unwrap();
    let db_err = register_fixed_asset(
        &fws,
        bomcad_books::RegisterFixedAssetRequest {
            asset_id: "FA-APPLE-BAD".into(),
            name: "Honeycrisp Apple Trees (Block B)".into(),
            category: "fruit_trees".into(),
            in_service_date: d(2026, 4, 15),
            cost_basis: dec("50000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Macrs10,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: Some("orchard".into()),
            serial_or_vin: None,
            notes: String::new(),
            sign_off: owner_sign_off(),
            ..Default::default()
        },
    )
    .expect_err("fruit trees must reject 10-yr declining balance");
    assert!(db_err.to_string().contains("macrs10_sl"), "{db_err}");

    register_fixed_asset(
        &fws,
        bomcad_books::RegisterFixedAssetRequest {
            asset_id: "FA-APPLE-OK".into(),
            name: "Honeycrisp Apple Trees (Block B)".into(),
            category: "fruit_trees".into(),
            in_service_date: d(2026, 4, 15),
            cost_basis: dec("50000.00"),
            salvage_value: Decimal::ZERO,
            method: bomcad_books::DepreciationMethod::Macrs10Sl,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: bomcad_books::LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: Some("orchard".into()),
            serial_or_vin: None,
            notes: String::new(),
            sign_off: owner_sign_off(),
            ..Default::default()
        },
    )
    .unwrap();
    let run_2026 = post_depreciation_run(
        &fws,
        PostDepreciationRunRequest {
            run_id: "DEPR-ORCH-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["FA-APPLE-OK".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    assert_eq!(run_2026.total_depreciation, dec("2500.00"));
    let prev_2027 = preview_depreciation(
        &fws,
        &PostDepreciationRunRequest {
            run_id: "DEPR-ORCH-2027".into(),
            tax_year: 2027,
            posting_date: d(2027, 12, 31),
            asset_ids: vec!["FA-APPLE-OK".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner_sign_off(),
        },
    )
    .unwrap();
    assert_eq!(prev_2027.total_depreciation, dec("5000.00"));
}
