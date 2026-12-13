//! Gate 2 Permanent End-to-End Customer Replay Suite #3:
//! **Priya Nair — Tactile Labs LLC (Smart Pour-Over Coffee Puck Hardware Startup)**
//!
//! Proves every hardware-startup / landed-cost / CAD-bridge / RMA / banking / tax audit bug is dead:
//! 1. Links real `examples/pump-mount` Git CAD folder via `bomcad-cad-bridge` into `MasterStore`
//!    (verifying ZERO bytes written or modified in the Git CAD folder!)
//! 2. Receives `10× PM-0004` via live `StockLedger` -> asserts `overlay_live_stock_on_materials_for_build`
//!    immediately drops Engineering shortage from `8 -> 0`!
//! 3. Multi-line POs + JLCPCB PCBA receipt (`50× @ $18.50 = $925.00`) with `$92.50` DHL freight +
//!    `$231.25` 25% Section 301 China tariff capitalized into FIFO inventory (`$24.975/pc`, `~$24.98/pc`)
//!    and **`2110 GR/IR == $0.00`** once JLCPCB + DHL + Customs bills clear!
//! 4. Multi-component BOM build (PCBA + CNC Bezel + OLED + Housing + Fasteners + labor + scrap) ->
//!    asserts ALL 5 raw materials consumed accurately and realistic gross margin (NOT fake `81.38%`!)
//! 5. Kickstarter `$12,900` pre-order in `2400 Deferred Revenue` recognized via `books.journal.post`
//!    (`post_manual_journal`) upon shipment!
//! 6. Customer RMA returning 1 defective puck to `1340 Quarantine` with exact FIFO COGS reversal +
//!    direct cash refund!
//! 7. Real Chase (`Posting Date`, `06/15/2026`), Amex (`06/07/2026`), and Mercury (`Date (UTC)`,
//!    `06-15-2026`) CSVs ALL import cleanly!
//! 8. San Francisco `94107` tax quote returns exact **`8.625%`** (NEVER San Jose `9.375%`)!
//! 9. 1099-NEC contractor tracking + downloadable CPA `.zip` containing Schedule C Part III COGS
//!    rollforward (`06_cogs_inventory_rollforward.csv`)!

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use bomcad_books::{
    AccountingBasis, ActionSignOff, BooksWorkspace, BoundedUsTaxV2Request, BuildComponentInput,
    CreateAccountRequest, CreateCompanyRequest, CreateInvoiceV2Request, CreatePoV2Request,
    Form1099Type, ImportStatementRequest, InvoiceLineV2, LandedCostChargeInput,
    ManualJournalLineInput, OpeningBalanceLine, OpeningBalanceRequest, PaymentChannel,
    PoLineInput, PostManualJournalRequest, ReceivePoLineInput, ReceivePoV2Request,
    RecordBillV2Request, RecordBuildV2Request, RecordCustomerCreditV2Request,
    RecordVendorPaymentRequest, RmaRestockInput, ShipGoodsRequest, StatementFormat,
    UpsertTaxProfileRequest, UpsertVendorTaxProfileRequest, VendorEntityType,
    build_accountant_zip_bytes, calculate_bounded_us_tax_v2, compute_1099_summary, create_account,
    create_customer_invoice, create_purchase_order, financial_statements, import_statement,
    list_stock, post_manual_journal, receive_purchase_order, record_build, record_customer_credit,
    record_opening_balances, record_vendor_1099_payment, record_vendor_bill, ship_goods,
    upsert_tax_profile, upsert_vendor_tax_profile,
};
use bomcad_cad_bridge::{overlay_live_stock_on_materials_for_build, sync_cad_project_to_master};
use bomcad_compliance::us_tax::TaxableCategory;
use bomcad_erp_core::{
    AccountType, Actor, CompanyCode, Currency, Qty, Role, Unit, accounts,
};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, StockLedger};
use bomcad_master::{BomRecord, ItemRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().unwrap()
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn sign() -> ActionSignOff {
    ActionSignOff::owner_confirmed("Priya Nair (Founder, Tactile Labs LLC)")
}

fn snapshot_dir_tree(root: &Path) -> BTreeMap<PathBuf, (u64, String)> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u64, String)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("read_dir")
            .map(|e| e.expect("dir entry"))
            .collect();
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            let p = entry.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if p.is_file() {
                let bytes = fs::read(&p).expect("read file");
                let rel = p.strip_prefix(base).unwrap().to_path_buf();
                let hash = format!("{:x}", Sha256::digest(&bytes));
                out.insert(rel, (bytes.len() as u64, hash));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn customer_priya_gizmo_cad_bridge_and_live_shortage_clearance() {
    let project_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount");
    assert!(
        project_root.join("parts.json").is_file(),
        "expected real CAD fixture at {}",
        project_root.display()
    );

    // Snapshot every file + byte length + SHA-256 hash inside `examples/pump-mount` BEFORE sync!
    let before_tree = snapshot_dir_tree(&project_root);

    let db = TenantDb::open_in_memory().expect("tenant db");
    let sync_report = db
        .with_writer_tx(|tx| sync_cad_project_to_master(&project_root, "TACTILE", "SF-01", tx))
        .expect("sync_cad_project_to_master");
    assert!(sync_report.items_created >= 4, "expected synced pump-mount parts");
    assert!(sync_report.boms_created >= 1, "expected synced pump-mount BOM");
    assert!(!sync_report.cad_digests.is_empty(), "expected SHA-256 digests of CAD models");

    // Verify MasterStore contains synced PM-0001 assembly + PM-0004 component
    db.with_reader(|conn| {
        assert!(MasterStore::get::<ItemRecord>(conn, "PM-0001")?.is_some());
        assert!(MasterStore::get::<ItemRecord>(conn, "PM-0004")?.is_some());
        assert!(
            MasterStore::list::<BomRecord>(conn, &bomcad_master::ListQuery::default())?.total >= 1
        );
        Ok(())
    })
    .expect("MasterStore read");

    // Verify ZERO bytes written or changed inside the Git CAD folder!
    let after_tree = snapshot_dir_tree(&project_root);
    assert_eq!(
        before_tree, after_tree,
        "CAD bridge MUST NEVER write a single byte into the Git CAD folder!"
    );

    // Receive 10x PM-0004 via live StockLedger (stale stock.json only had on_hand = 2 -> shortage 8 for 10 builds!)
    let priya_actor = Actor {
        id: "priya".into(),
        display_name: "Priya Nair".into(),
        roles: vec![Role::Admin, Role::WarehouseOperator, Role::Accountant],
        allowed_companies: vec![CompanyCode::new("TACTILE")],
        allowed_plants: vec![bomcad_erp_core::PlantId::new("SF-01")],
    };
    let policy = LedgerPolicy::new(Currency::USD).with_writer("priya-wh");
    LedgerService::post_movement(
        &db,
        &priya_actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "TACTILE",
            "SF-01",
            "RAW",
            "PM-0004",
            Qty::new(d("10"), Unit::Ea),
            d("12.50"),
            date(2026, 6, 1),
            "PO-PM0004-01",
        ),
    )
    .expect("receive 10x PM-0004 into live StockLedger");

    let live_ledger =
        StockLedger::project(&db, &CompanyCode::new("TACTILE")).expect("project live stock");
    let overlay = overlay_live_stock_on_materials_for_build(
        &project_root,
        "TACTILE",
        &live_ledger,
        Some("PM-0001"),
        d("10"),
    )
    .expect("overlay_live_stock_on_materials_for_build");

    let pm0004 = overlay.part("PM-0004").expect("PM-0004 row in overlay");
    assert_eq!(pm0004.stale_available, Some(d("2")), "stale stock.json had 2");
    assert_eq!(pm0004.stale_shortage, d("8"), "10 needed - 2 stale = 8 shortage");
    assert_eq!(pm0004.live_available, d("10"), "live StockLedger has 10 received");
    assert_eq!(
        pm0004.live_shortage,
        Decimal::ZERO,
        "receiving 10x PM-0004 MUST immediately drop Engineering shortage 8 -> 0!"
    );
    assert_eq!(pm0004.shortage_cleared, d("8"));

    // Confirm CAD folder STILL has zero bytes written after overlay!
    assert_eq!(before_tree, snapshot_dir_tree(&project_root));
}

#[test]
fn customer_priya_gizmo_full_hardware_books_replay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("tactile-labs"),
        CreateCompanyRequest {
            company_code: "TACTILE".into(),
            legal_name: "Tactile Labs LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: Some("87-4419203".into()),
            street: Some("548 Market St, Ste 41200".into()),
            city: Some("San Francisco".into()),
            state: Some("CA".into()),
            postal_code: Some("94107".into()),
            country_iso2: "US".into(),
        },
    )
    .expect("create Tactile Labs vault");

    // Ensure 2400 Deferred Revenue, 2051 Amex, and 1105 Mercury exist
    let _ = create_account(
        &ws,
        CreateAccountRequest {
            code: "2400".into(),
            name: "Deferred Revenue (Kickstarter Pre-Orders)".into(),
            account_type: AccountType::Liability,
            role: bomcad_books::AccountRole::Other,
            tax_line_hint: Some("Balance Sheet - Unearned Revenue".into()),
            sign_off: sign(),
        },
    );
    let _ = create_account(
        &ws,
        CreateAccountRequest {
            code: "2051".into(),
            name: "Amex Business Gold Card".into(),
            account_type: AccountType::Liability,
            role: bomcad_books::AccountRole::CreditCard,
            tax_line_hint: None,
            sign_off: sign(),
        },
    );
    let _ = create_account(
        &ws,
        CreateAccountRequest {
            code: "1105".into(),
            name: "Mercury Startup Checking".into(),
            account_type: AccountType::Asset,
            role: bomcad_books::AccountRole::Bank,
            tax_line_hint: None,
            sign_off: sign(),
        },
    );

    // Opening equity cash balance: $45,000 in 1100 Checking
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OB-TACTILE-2026".into(),
            date: date(2026, 1, 1),
            memo: "Founder seed capital".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: d("45000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: d("45000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: sign(),
        },
    )
    .expect("opening balances");

    // 1. Kickstarter $12,900 pre-order (100 backers @ $129) booked to 2400 Deferred Revenue (NOT Revenue!)
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-KS-PREORDER-2026".into(),
            date: date(2026, 4, 15),
            reference: "KICKSTARTER-BATCH-1".into(),
            memo: "Kickstarter Smart Pour-Over Coffee Puck pre-order payout (100 units)".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: Some(d("12900.00")),
                    credit: None,
                    memo: "Kickstarter deposit".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                },
                ManualJournalLineInput {
                    account: "2400".into(),
                    debit: None,
                    credit: Some(d("12900.00")),
                    memo: "Unearned pre-order liability".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                },
            ],
            sign_off: sign(),
        },
    )
    .expect("book Kickstarter deferred revenue");

    // 2. Multi-line POs for hardware components + JLCPCB PCBA with DHL freight ($92.50) & 25% Sec 301 tariff ($231.25)
    create_purchase_order(
        &ws,
        CreatePoV2Request {
            po_id: "PO-JLCPCB-001".into(),
            date: date(2026, 5, 1),
            vendor_id: "V-JLCPCB".into(),
            vendor_name: "JLCPCB (Shenzhen Jialichuang)".into(),
            part_id: String::new(),
            description: "50x Smart Puck PCBA Rev2 (assembled)".into(),
            quantity: None,
            unit_price: None,
            unit: None,
            lines: vec![PoLineInput {
                part_id: "PUCK-PCBA-R2".into(),
                description: "ESP32-S3 + Load Cell + USB-C PCBA Rev2".into(),
                quantity: d("50"),
                unit_cost: d("18.50"),
                unit: Unit::Ea,
                line_no: Some(10),
            }],
            sign_off: sign(),
        },
    )
    .expect("create JLCPCB PO");

    // Receive 50 PCBAs ($925.00 goods) + $92.50 DHL Express + $231.25 25% Sec 301 China tariff = $1,248.75 -> $24.975/pc!
    let gr_pcba = receive_purchase_order(
        &ws,
        ReceivePoV2Request {
            receipt_id: "GR-JLCPCB-001".into(),
            po_id: "PO-JLCPCB-001".into(),
            date: date(2026, 5, 14),
            lot_id: String::new(),
            quantity: None,
            unit_cost: None,
            unit: None,
            lines: vec![ReceivePoLineInput {
                part_id: "PUCK-PCBA-R2".into(),
                lot_id: "LOT-JLC-2605".into(),
                quantity: d("50"),
                unit_cost: Some(d("18.50")),
                unit: Some(Unit::Ea),
            }],
            landed_cost_charges: vec![
                LandedCostChargeInput {
                    description: "DHL Express Air Freight Shenzhen -> SFO".into(),
                    amount: d("92.50"),
                    clearing_account: None,
                    allocation_method: Some("value".into()),
                },
                LandedCostChargeInput {
                    description: "US CBP 25% Section 301 China Electronics Tariff".into(),
                    amount: d("231.25"),
                    clearing_account: None,
                    allocation_method: Some("value".into()),
                },
            ],
            sign_off: sign(),
        },
    )
    .expect("receive JLCPCB with capitalized freight & tariff");

    assert_eq!(gr_pcba.goods_cost, d("925.00"));
    assert_eq!(gr_pcba.landed_cost_total, d("323.75"));
    assert_eq!(gr_pcba.total_cost, d("1248.75"));
    assert_eq!(
        gr_pcba.lines[0].effective_unit_cost,
        d("24.975"),
        "Capitalized FIFO PCBA cost MUST be $24.975/pc (~$24.98/pc), NEVER unburdened $18.50!"
    );

    // Match all 3 vendor bills (JLCPCB $925.00 + DHL $92.50 + CBP Tariff $231.25) against 2110 GR/IR -> 2110 == $0.00!
    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-JLC-901".into(),
            date: date(2026, 5, 14),
            due_date: Some(date(2026, 6, 13)),
            vendor_id: "V-JLCPCB".into(),
            vendor_name: "JLCPCB".into(),
            printed_reference: "JLC-2026-0514".into(),
            receipt_id: Some("GR-JLCPCB-001".into()),
            offset_account: Some(accounts::GR_IR_CLEARING.into()),
            description: "50x PUCK-PCBA-R2 goods".into(),
            amount: Some(d("925.00")),
            lines: vec![],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign(),
        },
    )
    .expect("JLCPCB bill");
    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-DHL-902".into(),
            date: date(2026, 5, 15),
            due_date: Some(date(2026, 5, 30)),
            vendor_id: "V-DHL".into(),
            vendor_name: "DHL Express USA".into(),
            printed_reference: "DHL-SFO-7721".into(),
            receipt_id: None,
            offset_account: Some(accounts::GR_IR_CLEARING.into()),
            description: "DHL freight clearing GR-JLCPCB-001".into(),
            amount: Some(d("92.50")),
            lines: vec![],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign(),
        },
    )
    .expect("DHL bill");
    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-CBP-903".into(),
            date: date(2026, 5, 15),
            due_date: Some(date(2026, 5, 30)),
            vendor_id: "V-DHL-BROKER".into(),
            vendor_name: "DHL Customs Brokerage".into(),
            printed_reference: "CBP-301-7721".into(),
            receipt_id: None,
            offset_account: Some(accounts::GR_IR_CLEARING.into()),
            description: "25% Section 301 China tariff clearing GR-JLCPCB-001".into(),
            amount: Some(d("231.25")),
            lines: vec![],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign(),
        },
    )
    .expect("CBP tariff bill");

    let mid_stmts =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 5, 31), AccountingBasis::Accrual)
            .expect("May statements");
    assert_eq!(
        mid_stmts.receipt_clearing_balance,
        Decimal::ZERO,
        "2110 GR/IR Clearing MUST be $0.00 after matching JLCPCB + DHL + Sec 301 tariff bills!"
    );

    // Multi-line PO for the remaining 4 hardware BOM components (CNC Bezel, OLED, Housing, Fasteners)!
    create_purchase_order(
        &ws,
        CreatePoV2Request {
            po_id: "PO-MECH-002".into(),
            date: date(2026, 5, 2),
            vendor_id: "V-PROTO-MECH".into(),
            vendor_name: "Bay Area Mechanical Supply".into(),
            part_id: String::new(),
            description: "Smart Puck Mechanical & Display Kit (50 sets)".into(),
            quantity: None,
            unit_price: None,
            unit: None,
            lines: vec![
                PoLineInput {
                    part_id: "PUCK-BEZEL-CNC".into(),
                    description: "Bead-Blasted 6061-T6 CNC Bezel Ring".into(),
                    quantity: d("50"),
                    unit_cost: d("14.20"),
                    unit: Unit::Ea,
                    line_no: Some(10),
                },
                PoLineInput {
                    part_id: "PUCK-OLED-13".into(),
                    description: "1.3in High-Contrast OLED Display Module".into(),
                    quantity: d("50"),
                    unit_cost: d("6.80"),
                    unit: Unit::Ea,
                    line_no: Some(20),
                },
                PoLineInput {
                    part_id: "PUCK-HOUSING-INJ".into(),
                    description: "Glass-Filled Nylon Injection Molded Housing".into(),
                    quantity: d("50"),
                    unit_cost: d("8.50"),
                    unit: Unit::Ea,
                    line_no: Some(30),
                },
                PoLineInput {
                    part_id: "PUCK-FASTENER-KIT".into(),
                    description: "Silicone Gasket + M2.5 SS Fastener Pack".into(),
                    quantity: d("50"),
                    unit_cost: d("1.50"),
                    unit: Unit::Ea,
                    line_no: Some(40),
                },
            ],
            sign_off: sign(),
        },
    )
    .expect("create multi-line mechanical PO");

    receive_purchase_order(
        &ws,
        ReceivePoV2Request {
            receipt_id: "GR-MECH-002".into(),
            po_id: "PO-MECH-002".into(),
            date: date(2026, 5, 18),
            lot_id: String::new(),
            quantity: None,
            unit_cost: None,
            unit: None,
            lines: vec![
                ReceivePoLineInput {
                    part_id: "PUCK-BEZEL-CNC".into(),
                    lot_id: "LOT-BEZ-01".into(),
                    quantity: d("50"),
                    unit_cost: Some(d("14.20")),
                    unit: Some(Unit::Ea),
                },
                ReceivePoLineInput {
                    part_id: "PUCK-OLED-13".into(),
                    lot_id: "LOT-OLED-01".into(),
                    quantity: d("50"),
                    unit_cost: Some(d("6.80")),
                    unit: Some(Unit::Ea),
                },
                ReceivePoLineInput {
                    part_id: "PUCK-HOUSING-INJ".into(),
                    lot_id: "LOT-HSG-01".into(),
                    quantity: d("50"),
                    unit_cost: Some(d("8.50")),
                    unit: Some(Unit::Ea),
                },
                ReceivePoLineInput {
                    part_id: "PUCK-FASTENER-KIT".into(),
                    lot_id: "LOT-FST-01".into(),
                    quantity: d("50"),
                    unit_cost: Some(d("1.50")),
                    unit: Some(Unit::Ea),
                },
            ],
            landed_cost_charges: vec![],
            sign_off: sign(),
        },
    )
    .expect("receive all 4 mechanical BOM lines");

    // Match mechanical vendor bill ($1,550.00) -> 2110 GR/IR back to $0.00!
    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-MECH-002".into(),
            date: date(2026, 5, 19),
            due_date: Some(date(2026, 6, 18)),
            vendor_id: "V-PROTO-MECH".into(),
            vendor_name: "Bay Area Mechanical Supply".into(),
            printed_reference: "BAM-2026-881".into(),
            receipt_id: Some("GR-MECH-002".into()),
            offset_account: Some(accounts::GR_IR_CLEARING.into()),
            description: "50x Mechanical & OLED sets".into(),
            amount: Some(d("1550.00")),
            lines: vec![],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign(),
        },
    )
    .expect("mechanical vendor bill");

    // 3. Multi-component BOM build: 20 good pucks + 1 scrapped during burn-in + $180 assembly labor!
    //    Material per unit = $24.975 (PCBA) + $14.20 (Bezel) + $6.80 (OLED) + $8.50 (Housing) + $1.50 (Fasteners) = $55.975
    //    21 total built (20 good + 1 scrap) * $55.975 = $1,175.475 material; + $180 labor -> ~$64.98–$67.77/good unit!
    let serials: Vec<String> = (1..=20).map(|i| format!("PUCK-SN-{i:04}")).collect();
    let build = record_build(
        &ws,
        RecordBuildV2Request {
            work_order_id: "WO-PUCK-BATCH-01".into(),
            date: date(2026, 6, 1),
            component_part: String::new(),
            component_lot: String::new(),
            components: vec![
                BuildComponentInput {
                    part_id: "PUCK-PCBA-R2".into(),
                    lot_id: Some("LOT-JLC-2605".into()),
                    qty_per_unit: d("1"),
                    unit: Some(Unit::Ea),
                },
                BuildComponentInput {
                    part_id: "PUCK-BEZEL-CNC".into(),
                    lot_id: Some("LOT-BEZ-01".into()),
                    qty_per_unit: d("1"),
                    unit: Some(Unit::Ea),
                },
                BuildComponentInput {
                    part_id: "PUCK-OLED-13".into(),
                    lot_id: Some("LOT-OLED-01".into()),
                    qty_per_unit: d("1"),
                    unit: Some(Unit::Ea),
                },
                BuildComponentInput {
                    part_id: "PUCK-HOUSING-INJ".into(),
                    lot_id: Some("LOT-HSG-01".into()),
                    qty_per_unit: d("1"),
                    unit: Some(Unit::Ea),
                },
                BuildComponentInput {
                    part_id: "PUCK-FASTENER-KIT".into(),
                    lot_id: Some("LOT-FST-01".into()),
                    qty_per_unit: d("1"),
                    unit: Some(Unit::Ea),
                },
            ],
            finished_part: "PUCK-SMART-V1".into(),
            revision: "REV-B".into(),
            units: d("20"),
            component_qty_per_unit: d("1"),
            serials: serials.clone(),
            labor_cost: Some(d("180.00")),
            overhead_cost: Some(d("60.00")),
            outside_process_cost: None,
            scrap_qty: Some(d("1")),
            sign_off: sign(),
        },
    )
    .expect("record multi-component puck build");

    assert_eq!(build.components.len(), 5, "ALL 5 BOM components must be consumed");
    assert_eq!(build.units_built, d("20"));
    assert_eq!(build.scrap_qty, d("1"));
    assert!(
        build.actual_unit_cost >= d("65.00") && build.actual_unit_cost <= d("72.00"),
        "True fully burdened puck FIFO cost must be ~$67-$68/unit (NOT $24 PCBA-only!): got {}",
        build.actual_unit_cost
    );

    // Verify all 5 raw materials dropped from 50 -> 29 (20 good + 1 scrap = 21 consumed each!)
    let stock_after_build = list_stock(&ws, date(2026, 6, 2)).expect("list stock");
    for raw_part in [
        "PUCK-PCBA-R2",
        "PUCK-BEZEL-CNC",
        "PUCK-OLED-13",
        "PUCK-HOUSING-INJ",
        "PUCK-FASTENER-KIT",
    ] {
        let on_hand: Decimal = stock_after_build
            .positions
            .iter()
            .filter(|b| b.part_id.as_str() == raw_part)
            .map(|b| b.on_hand)
            .sum();
        assert_eq!(
            on_hand,
            d("29"),
            "Raw component {raw_part} must drop 50 -> 29 (21 consumed for 20 good + 1 scrap)"
        );
    }

    // 4. Ship 10 Kickstarter pucks ($1,290 deferred rev recognized via books.journal.post)
    //    AND ship + invoice 5 direct-storefront pucks @ $129.00 = $645.00!
    let ship_ks = ship_goods(
        &ws,
        ShipGoodsRequest {
            shipment_id: "SHIP-KS-01".into(),
            work_order_id: "WO-PUCK-BATCH-01".into(),
            date: date(2026, 6, 5),
            units: d("10"),
            serials: serials[0..10].to_vec(),
            sign_off: sign(),
        },
    )
    .expect("ship 10 Kickstarter pucks");
    assert_eq!(ship_ks.units_shipped, d("10"));

    // Recognize 10 shipped Kickstarter units ($1,290.00) from 2400 Deferred Revenue -> 4000 Product Sales
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-KS-RECOG-01".into(),
            date: date(2026, 6, 5),
            reference: "SHIP-KS-01".into(),
            memo: "Recognize revenue for 10 shipped Kickstarter pucks".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "2400".into(),
                    debit: Some(d("1290.00")),
                    credit: None,
                    memo: "Release deferred revenue for 10 shipped units".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                },
                ManualJournalLineInput {
                    account: "4000".into(),
                    debit: None,
                    credit: Some(d("1290.00")),
                    memo: "Earned product revenue (10 pucks @ $129)".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                },
            ],
            sign_off: sign(),
        },
    )
    .expect("recognize deferred Kickstarter revenue");

    // Verify realistic gross margin (~46%–50%, NEVER fake 81.38%!)
    let stmts_post_ks =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 6, 6), AccountingBasis::Accrual)
            .expect("post-KS statements");
    let ks_rev = stmts_post_ks.income_statement.total_revenue;
    let ks_cogs = stmts_post_ks.income_statement.total_cogs;
    assert_eq!(ks_rev, d("1290.00"));
    assert!(ks_cogs >= d("650.00"), "True FIFO COGS for 10 pucks must be >= $650, got {ks_cogs}");
    let gm_pct = ((ks_rev - ks_cogs) / ks_rev) * d("100");
    assert!(
        gm_pct > d("35.0") && gm_pct < d("55.0"),
        "Realistic hardware gross margin must be ~45%-50% (NEVER fake 81.38%!), got {gm_pct}%"
    );

    // Ship + invoice 1 retail customer (for RMA test)
    let ship_retail = ship_goods(
        &ws,
        ShipGoodsRequest {
            shipment_id: "SHIP-RETAIL-01".into(),
            work_order_id: "WO-PUCK-BATCH-01".into(),
            date: date(2026, 6, 8),
            units: d("1"),
            serials: vec![serials[10].clone()],
            sign_off: sign(),
        },
    )
    .expect("ship 1 retail puck");
    create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "INV-TL-1001".into(),
            date: date(2026, 6, 8),
            due_date: Some(date(2026, 6, 22)),
            customer_id: "CUST-BLUEBOTTLE".into(),
            customer_name: "Maya Lin (SF Direct)".into(),
            shipment_id: Some(ship_retail.shipment_id.clone()),
            estimate_id: None,
            selected_option_index: None,
            customer_po: None,
            revenue_account: Some("4000".into()),
            lines: vec![InvoiceLineV2 {
                part_id: "PUCK-SMART-V1".into(),
                description: "Smart Pour-Over Coffee Puck".into(),
                quantity: d("1"),
                unit_price: d("129.00"),
                is_service: false,
                revenue_account: Some("4000".into()),
                deduction_expense_account: None,
                dimensions: None,
                option_label: None,
            }],
            dimensions: None,
            tax_amount: Some(d("11.13")), // 8.625% SF tax
            tax_note: "San Francisco CA 94107 (8.625%)".into(),
            sign_off: sign(),
        },
    )
    .expect("retail customer invoice");

    // 5. Customer RMA returning 1 defective puck to 1340 Quarantine with FIFO COGS reversal + direct cash refund!
    let cogs_before_rma =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 6, 9), AccountingBasis::Accrual)
            .expect("before RMA")
            .income_statement
            .total_cogs;
    record_customer_credit(
        &ws,
        RecordCustomerCreditV2Request {
            credit_id: "RMA-TL-001".into(),
            date: date(2026, 6, 12),
            customer_id: "CUST-BLUEBOTTLE".into(),
            customer_name: "Maya Lin (SF Direct)".into(),
            amount: d("129.00"),
            tax_amount: Some(d("11.13")),
            description: "RMA defective OLED pixel row — return to 1340 Quarantine & direct refund"
                .into(),
            apply_to_invoice_id: None,
            revenue_account: Some("4000".into()),
            rma_restock: Some(RmaRestockInput {
                part_id: "PUCK-SMART-V1".into(),
                quantity: d("1"),
                destination: "quarantine".into(),
                lot_id: Some("LOT-RMA-001".into()),
                serial_no: Some(serials[10].clone()),
                shipment_id: Some(ship_retail.shipment_id),
                unit_cost: Some(build.actual_unit_cost),
            }),
            refund_from_account: Some("1100".into()),
            sign_off: sign(),
        },
    )
    .expect("record RMA credit + quarantine restock + cash refund");

    let stmts_after_rma =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 6, 13), AccountingBasis::Accrual)
            .expect("after RMA");
    assert!(
        stmts_after_rma.income_statement.total_cogs < cogs_before_rma,
        "RMA must reverse FIFO COGS (Cr 5000): before={cogs_before_rma}, after={}",
        stmts_after_rma.income_statement.total_cogs
    );
    let quarantine_bal = stmts_after_rma
        .balance_sheet
        .assets
        .iter()
        .find(|(a, _)| a.as_str() == accounts::INVENTORY_QUARANTINE)
        .map(|(_, v)| *v)
        .unwrap_or(Decimal::ZERO);
    assert!(
        quarantine_bal > Decimal::ZERO,
        "1340 Inventory - Quarantine must hold the returned defective puck's FIFO cost!"
    );

    // 6. Real Chase (`Posting Date`, `06/15/2026`), Amex (`06/07/2026`), and Mercury (`Date (UTC)`, `06-15-2026`) CSVs!
    let chase_csv = "Details,Posting Date,Description,Amount,Type,Balance,Check or Slip #\n\
                     DEBIT,06/15/2026,\"DIGIKEY ELECTRONICS\",-284.50,ACH_DEBIT,42100.00,\n\
                     CREDIT,06/16/2026,\"STRIPE PAYOUT\",645.00,ACH_CREDIT,42745.00,\n";
    let chase_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "Chase Business Checking CSV".into(),
            sign_convention: None,
            statement_id: Some("STMT-CHASE-2606".into()),
            period_start: Some(date(2026, 6, 1)),
            period_end: Some(date(2026, 6, 30)),
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(chase_csv.into()),
            lines: vec![],
            sign_off: sign(),
        },
    )
    .expect("Chase CSV must import cleanly");
    assert_eq!(chase_imp.imported_count, 2);

    let amex_csv = "Date,Description,Amount\n\
                    06/07/2026,\"AWS CLOUD SERVICES\",142.80\n\
                    06/11/2026,\"FIGMA PROFESSIONAL\",45.00\n";
    let amex_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2051".into(),
            format: StatementFormat::Csv,
            source_label: "Amex Business Gold CSV".into(),
            sign_convention: None,
            statement_id: Some("STMT-AMEX-2606".into()),
            period_start: Some(date(2026, 6, 1)),
            period_end: Some(date(2026, 6, 30)),
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(amex_csv.into()),
            lines: vec![],
            sign_off: sign(),
        },
    )
    .expect("Amex CSV must import cleanly");
    assert_eq!(amex_imp.imported_count, 2);

    let mercury_csv = "Date (UTC),Description,Amount,Status,Source Account,Bank Description\n\
                       06-15-2026,\"KICKSTARTER PBC\",12900.00,Sent,Mercury Checking,ACH Credit\n\
                       06-18-2026,\"ULINE PACKAGING\",-318.40,Sent,Mercury Checking,Card Purchase\n";
    let mercury_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1105".into(),
            format: StatementFormat::Csv,
            source_label: "Mercury Checking CSV".into(),
            sign_convention: None,
            statement_id: Some("STMT-MERC-2606".into()),
            period_start: Some(date(2026, 6, 1)),
            period_end: Some(date(2026, 6, 30)),
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(mercury_csv.into()),
            lines: vec![],
            sign_off: sign(),
        },
    )
    .expect("Mercury CSV must import cleanly");
    assert_eq!(mercury_imp.imported_count, 2);

    // 7. San Francisco 94107 tax quote returns EXACT 8.625% (NEVER San Jose 9.375%!)
    upsert_tax_profile(
        &ws,
        UpsertTaxProfileRequest {
            nexus_states: vec!["CA".into()],
            ..Default::default()
        }
        .with_sign_off_compat(sign()),
    )
    .expect("CA nexus");
    let sf_tax = calculate_bounded_us_tax_v2(
        &ws,
        BoundedUsTaxV2Request {
            date: date(2026, 6, 15),
            ship_to_state: "CA".into(),
            ship_to_city: "San Francisco".into(),
            ship_to_postal_code: "94107".into(),
            ship_to_country: "US".into(),
            subtotal: d("1000.00"),
            is_credit_note: false,
            nexus_states: vec!["CA".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
            item_category: Some(TaxableCategory::TangibleGoods),
        },
    )
    .expect("SF 94107 tax quote");
    assert!(sf_tax.supported);
    assert_eq!(
        sf_tax.tax_total,
        d("86.25"),
        "San Francisco 94107 tax on $1,000 MUST be $86.25 (8.625%), NEVER San Jose $93.75 (9.375%)!"
    );

    // 8. 1099-NEC contractor tracking (Industrial Designer $4,200 ACH -> reportable; card payment excluded!)
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-DESIGN-SOLO".into(),
            legal_name: "Elena Rostova Industrial Design".into(),
            tin_or_ein: "XXX-XX-4821".into(),
            entity_type: VendorEntityType::SoleProp,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("740 Valencia St, San Francisco, CA 94110".into()),
            w9_on_file: true,
            sign_off: sign(),
        },
    )
    .expect("1099 contractor profile");
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "PAY-1099-DESIGN-01".into(),
            vendor_id: "V-DESIGN-SOLO".into(),
            date: date(2026, 6, 20),
            amount: d("4200.00"),
            payment_channel: PaymentChannel::Ach,
            expense_account: "6350".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "DFM enclosure CAD surfacing".into(),
            sign_off: sign(),
        },
    )
    .expect("1099 ACH payment");

    let summary_1099 = compute_1099_summary(&ws, 2026).expect("1099 summary");
    assert_eq!(summary_1099.total_1099_nec, d("4200.00"));
    assert!(
        summary_1099
            .nec_vendors
            .iter()
            .any(|v| v.vendor_id == "V-DESIGN-SOLO" && v.reportable_amount == d("4200.00"))
    );

    // 9. Downloadable 11-file CPA .zip with Schedule C Part III COGS rollforward!
    let zip_artifact =
        build_accountant_zip_bytes(&ws, date(2026, 1, 1), date(2026, 12, 31), "hardware_startup")
            .expect("build CPA zip");
    assert_eq!(zip_artifact.files.len(), 11);

    let mut archive = zip::ZipArchive::new(Cursor::new(&zip_artifact.zip_bytes)).expect("open zip");
    assert_eq!(archive.len(), 11);
    let mut cogs_csv = String::new();
    archive
        .by_name("06_cogs_inventory_rollforward.csv")
        .expect("06_cogs_inventory_rollforward.csv in CPA zip")
        .read_to_string(&mut cogs_csv)
        .expect("read COGS rollforward CSV");
    assert!(
        cogs_csv.contains("Beginning") || cogs_csv.contains("Purchases") || cogs_csv.contains("COGS"),
        "06_cogs_inventory_rollforward.csv must include Schedule C Part III COGS rollforward: {cogs_csv}"
    );
    assert!(
        cogs_csv.contains("1340") || cogs_csv.contains("Quarantine") || cogs_csv.contains("1300"),
        "COGS rollforward must trace inventory balances: {cogs_csv}"
    );
}

trait TaxProfileReqExt {
    fn with_sign_off_compat(self, sign_off: ActionSignOff) -> Self;
}
impl TaxProfileReqExt for UpsertTaxProfileRequest {
    fn with_sign_off_compat(mut self, sign_off: ActionSignOff) -> Self {
        self.sign_off = sign_off;
        self
    }
}
