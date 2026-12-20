use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;
use tempfile::TempDir;

use bomcad_erp_core::{
    AccountCode, Actor, CompanyCode, Currency, ErpError, InMemoryEventStore,
    JsonlSqliteStore, LotId, PartId, PlantId, Qty, Role, SerialNo, StorageLocation, Unit, WbsId,
    accounts,
};
use bomcad_ledger::*;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(val: i64, scale: u32) -> Decimal {
    Decimal::new(val, scale)
}

fn assert_fully_reconciled(ledger: &StockLedger) {
    let rec = ledger.reconcile();
    assert!(
        rec.is_reconciled,
        "Subledger != GL! subledger={}, gl={}, diff={}\nrec={rec:#?}",
        rec.subledger_total_value, rec.gl_inventory_total, rec.difference
    );
    assert_eq!(rec.difference, Decimal::ZERO);
    // Verify each of the 6 inventory GL accounts matches its subledger bucket individually!
    assert_eq!(
        rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_RAW)],
        rec.gl_raw_1300,
        "1300 Raw mismatch"
    );
    assert_eq!(
        rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_WIP)],
        rec.gl_wip_1310,
        "1310 WIP mismatch"
    );
    assert_eq!(
        rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_AT_SUBCONTRACTOR)],
        rec.gl_at_subcontractor_1315,
        "1315 AtSubcontractor mismatch"
    );
    assert_eq!(
        rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_FG)],
        rec.gl_fg_1320,
        "1320 FG mismatch"
    );
    assert_eq!(
        rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_Q_STOCK)],
        rec.gl_q_stock_1330,
        "1330 Q-Stock mismatch"
    );
    assert_eq!(
        rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_QUARANTINE)],
        rec.gl_quarantine_1340,
        "1340 Quarantine mismatch"
    );
    assert_eq!(
        rec.subledger_by_account[&AccountCode::from(accounts::INTERCOMPANY_IN_TRANSIT)],
        rec.gl_in_transit_1390,
        "1390 In-Transit mismatch"
    );
}

#[test]
fn fifo_layers_strict_ordering_and_transfers() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("warehouse-lead");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "BRG-608",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));

    // Layer 1: 10 ea @ $2.00 = $20.00
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BRG-608",
            Qty::each(10),
            dec(200, 2),
            d(2026, 3, 1),
            "PO-1001",
        ),
    )
    .unwrap();

    // Layer 2: 10 ea @ $3.50 = $35.00
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BRG-608",
            Qty::each(10),
            dec(350, 2),
            d(2026, 3, 5),
            "PO-1002",
        ),
    )
    .unwrap();

    // Layer 3: 3 ea @ $3.3333 -> total $10.00 (fractional cent test!)
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BRG-608",
            Qty::each(3),
            dec(33333, 4),
            d(2026, 3, 8),
            "PO-1003",
        ),
    )
    .unwrap();

    // Deliver 14 ea -> must consume all 10 of Layer 1 ($20) + 4 of Layer 2 ($14) = $34.00
    let del = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "BRG-608",
            Qty::each(14),
            d(2026, 3, 10),
            "SO-5001",
        ),
    )
    .unwrap();
    assert_eq!(del.total_value.amount, dec(3400, 2));

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.gl_balance(accounts::COGS), dec(3400, 2));
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_RAW), dec(3100, 2)); // $21 + $10

    // Storage transfer (311) 7 ea from RAW -> LINE: takes remaining 6 of Layer 2 ($21) + 1 of Layer 3 ($3.33)
    let xfer = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::storage_transfer(
            "US01",
            "US-01",
            "RAW",
            "LINE",
            "BRG-608",
            Qty::each(7),
            d(2026, 3, 12),
            "TR-311-1",
        ),
    )
    .unwrap();
    assert_eq!(xfer.total_value.amount, dec(2433, 2));

    // Plant transfer (301) remaining 2 ea from US-01/RAW -> US-02/RAW: takes exact remaining $6.67 of Layer 3
    let pxfer = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::plant_transfer(
            "US01",
            "US-01",
            "RAW",
            "US-02",
            "RAW",
            "BRG-608",
            Qty::each(2),
            d(2026, 3, 13),
            "TR-301-1",
        ),
    )
    .unwrap();
    assert_eq!(pxfer.total_value.amount, dec(667, 2));

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);

    // US-01/RAW is now completely empty (0 qty, 0.00 value — zero residual pennies!)
    let raw_key = StockKey::new(
        "US01",
        "US-01",
        "RAW",
        "BRG-608",
        StockBucket::Unrestricted,
        None,
        None,
    );
    assert_eq!(ledger.on_hand(&raw_key), Decimal::ZERO);
    assert_eq!(ledger.fifo_layers(&raw_key).len(), 0);

    // Verify FIFO age preserved at US-01/LINE: 2 layers (6 @ $3.50 first, then 1 @ $3.33)
    let line_key = StockKey::new(
        "US01",
        "US-01",
        "LINE",
        "BRG-608",
        StockBucket::Unrestricted,
        None,
        None,
    );
    let line_layers = ledger.fifo_layers(&line_key);
    assert_eq!(line_layers.len(), 2);
    assert_eq!(line_layers[0].remaining_qty, Decimal::from(6));
    assert_eq!(line_layers[0].remaining_value, dec(2100, 2));
    assert_eq!(line_layers[1].remaining_qty, Decimal::from(1));
    assert_eq!(line_layers[1].remaining_value, dec(333, 2));

    // Total inventory value across all plants still equals $31.00
    assert_eq!(ledger.total_fifo_layer_value(), dec(3100, 2));
    assert_eq!(ledger.inventory_gl_balance(), dec(3100, 2));
}

#[test]
fn moving_average_updates_on_receipts_and_drains_cleanly() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("buyer");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "ALU-BAR",
        Unit::Kg,
        ValuationMethod::MovingAverage,
        InventoryClass::Raw,
        Currency::USD,
    ));

    // Receive 10 kg @ $10.00 = $100.00 (avg = $10.00)
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "ALU-BAR",
            Qty::new(Decimal::from(10), Unit::Kg),
            dec(1000, 2),
            d(2026, 4, 1),
            "PO-MA-1",
        ),
    )
    .unwrap();

    // Receive 10 kg @ $20.00 = $200.00 (total 20 kg = $300.00 -> avg = $15.00)
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "ALU-BAR",
            Qty::new(Decimal::from(10), Unit::Kg),
            dec(2000, 2),
            d(2026, 4, 2),
            "PO-MA-2",
        ),
    )
    .unwrap();

    // Issue 5 kg to WO-10 -> 5 * $15.00 = $75.00; remaining 15 kg = $225.00
    let iss1 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "ALU-BAR",
            Qty::new(Decimal::from(5), Unit::Kg),
            d(2026, 4, 3),
            "WO-10",
        ),
    )
    .unwrap();
    assert_eq!(iss1.total_value.amount, dec(7500, 2));

    // Receive 5 kg @ $30.00 = $150.00 -> total 20 kg = $375.00 -> avg = $18.75
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "ALU-BAR",
            Qty::new(Decimal::from(5), Unit::Kg),
            dec(3000, 2),
            d(2026, 4, 4),
            "PO-MA-3",
        ),
    )
    .unwrap();

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let key = StockKey::new(
        "US01",
        "US-01",
        "RAW",
        "ALU-BAR",
        StockBucket::Unrestricted,
        None,
        None,
    );
    assert_eq!(
        ledger.position(&key).unwrap().average_unit_cost().unwrap(),
        dec(1875, 2)
    );
    assert_fully_reconciled(&ledger);

    // Issue in 3 uneven slices (7 kg, 7 kg, 6 kg) until empty — exact drain with zero penny drift!
    let d1 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "ALU-BAR",
            Qty::new(Decimal::from(7), Unit::Kg),
            d(2026, 4, 5),
            "SO-1",
        ),
    )
    .unwrap();
    let d2 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "ALU-BAR",
            Qty::new(Decimal::from(7), Unit::Kg),
            d(2026, 4, 6),
            "SO-2",
        ),
    )
    .unwrap();
    let d3 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "ALU-BAR",
            Qty::new(Decimal::from(6), Unit::Kg),
            d(2026, 4, 7),
            "SO-3",
        ),
    )
    .unwrap();
    assert_eq!(
        d1.total_value.amount + d2.total_value.amount + d3.total_value.amount,
        dec(37500, 2)
    );

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_eq!(ledger.on_hand(&key), Decimal::ZERO);
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_WIP), dec(7500, 2));
    assert_fully_reconciled(&ledger);
}

#[test]
fn standard_cost_ppv_mfg_usage_and_scrap_cycle_variances() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("cost-accountant");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "VALVE-RAW",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(5000, 2), // $50.00 standard
        },
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "PUMP-FG",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(20000, 2), // $200.00 standard
        },
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));

    // 1. Unfavorable PPV (5100): PO buys 10 @ $55.00 = $550.00 vs std $500.00 -> PPV Dr $50.00
    let gr1 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "VALVE-RAW",
            Qty::each(10),
            dec(5500, 2),
            d(2026, 5, 1),
            "PO-STD-1",
        ),
    )
    .unwrap();
    assert_eq!(gr1.total_value.amount, dec(50000, 2));
    let (var_acct, var_money) = gr1.variance.unwrap();
    assert_eq!(var_acct, AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE));
    assert_eq!(var_money.amount, dec(5000, 2));

    // 2. Favorable PPV (5100): PO buys 4 @ $47.00 = $188.00 vs std $200.00 -> PPV Cr $12.00
    let gr2 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "VALVE-RAW",
            Qty::each(4),
            dec(4700, 2),
            d(2026, 5, 2),
            "PO-STD-2",
        ),
    )
    .unwrap();
    assert_eq!(gr2.variance.unwrap().1.amount, dec(-1200, 2));

    // 3. Issue 5 valves to WO-200 when planned_qty was 4 -> $200 WIP, $50 Mfg Usage Variance (5110)
    let gi = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "VALVE-RAW",
            Qty::each(5),
            d(2026, 5, 3),
            "WO-200",
        )
        .with_planned_qty(Qty::each(4)),
    )
    .unwrap();
    assert_eq!(gi.variance.as_ref().unwrap().0, AccountCode::from(accounts::MFG_USAGE_VARIANCE));
    assert_eq!(gi.variance.as_ref().unwrap().1.amount, dec(5000, 2));

    // 4. Complete 1 PUMP-FG from WO-200 with actual absorbed WIP cost $185.00 vs standard $200.00
    //    -> Dr 1320 $200, Cr 1310 $185, Cr 5110 $15 (favorable mfg variance!)
    let gr_wo = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_from_order(
            "US01",
            "US-01",
            "FG",
            "PUMP-FG",
            Qty::each(1),
            dec(18500, 2),
            d(2026, 5, 4),
            "WO-200",
        ),
    )
    .unwrap();
    assert_eq!(gr_wo.total_value.amount, dec(20000, 2));
    assert_eq!(gr_wo.variance.unwrap().1.amount, dec(-1500, 2));

    // 5. Scrap 1 valve (551 -> Dr 5120 $50) + Cycle count gain +2 (701 -> Cr 5120 $100) + loss -1 (702 -> Dr 5120 $50)
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::scrap(
            "US01",
            "US-01",
            "RAW",
            "VALVE-RAW",
            Qty::each(1),
            d(2026, 5, 5),
            "SCRAP-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::cycle_count(
            "US01",
            "US-01",
            "RAW",
            "VALVE-RAW",
            Qty::each(2),
            d(2026, 5, 6),
            "CC-701",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::cycle_count(
            "US01",
            "US-01",
            "RAW",
            "VALVE-RAW",
            Qty::each(-1),
            d(2026, 5, 7),
            "CC-702",
        ),
    )
    .unwrap();

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);

    // Net PPV (5100) = +$50 - $12 = +$38.00
    assert_eq!(ledger.gl_balance(accounts::PURCHASE_PRICE_VARIANCE), dec(3800, 2));
    // Net Mfg Usage Variance (5110) = +$50 - $15 = +$35.00
    assert_eq!(ledger.gl_balance(accounts::MFG_USAGE_VARIANCE), dec(3500, 2));
    // Net Scrap/Cycle Variance (5120) = +$50 - $100 + $50 = $0.00
    assert_eq!(ledger.gl_balance(accounts::SCRAP_CYCLE_VARIANCE), dec(0, 2));
    // WIP (1310) = $200 issued - $185 absorbed = $15.00 remaining
    assert_eq!(ledger.wip_balance_for_order("WO-200"), dec(1500, 2));
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_WIP), dec(1500, 2));
    // FG (1320) = 1 @ $200
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_FG), dec(20000, 2));
    // Raw (1300) = (10 + 4 - 5 - 1 + 2 - 1) = 9 @ $50 = $450
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_RAW), dec(45000, 2));
}

#[test]
fn q_stock_isolation_and_quarantine_workflows() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("eto-ops");
    let policy = LedgerPolicy::new(Currency::USD);
    let wbs_a = WbsId::from("WBS-ETO-A");
    let wbs_b = WbsId::from("WBS-ETO-B");

    // Receive 5 into Project Q-Stock WBS-A -> GL 1330
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "Q-PROJ",
            "SERVO-X",
            Qty::each(5),
            dec(40000, 2),
            d(2026, 6, 1),
            "PO-ETO-1",
        )
        .with_bucket(StockBucket::ProjectQStock(wbs_a.clone())),
    )
    .unwrap();

    // Unrestricted issue MUST fail — Q-stock is strictly isolated!
    let err = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "Q-PROJ",
            "SERVO-X",
            Qty::each(1),
            d(2026, 6, 2),
            "WO-STD",
        ),
    )
    .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // WBS-B issue MUST fail — cannot steal WBS-A's project stock!
    let err = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "Q-PROJ",
            "SERVO-X",
            Qty::each(1),
            d(2026, 6, 2),
            "WO-B",
        )
        .with_bucket(StockBucket::ProjectQStock(wbs_b.clone())),
    )
    .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // WBS mismatch on explicit wbs_id MUST fail!
    let err = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "Q-PROJ",
            "SERVO-X",
            Qty::each(1),
            d(2026, 6, 2),
            "WO-B",
        )
        .with_bucket(StockBucket::ProjectQStock(wbs_a.clone()))
        .with_wbs(wbs_b.clone()),
    )
    .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // Move 3 units from WBS-A Q-Stock into Quarantine (322): Dr 1340 $1200 / Cr 1330 $1200
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::move_to_quarantine(
            "US01",
            "US-01",
            "Q-PROJ",
            "SERVO-X",
            Qty::each(3),
            d(2026, 6, 3),
            "NCR-101",
        )
        .with_bucket(StockBucket::ProjectQStock(wbs_a.clone()))
        .with_dest_location("QA"),
    )
    .unwrap();

    // Quarantined stock CANNOT be issued to WO, delivered, or reserved!
    for bad in [
        MovementRequest::goods_issue_to_order("US01", "US-01", "QA", "SERVO-X", Qty::each(1), d(2026, 6, 4), "WO-A")
            .with_bucket(StockBucket::Quarantine),
        MovementRequest::sales_delivery("US01", "US-01", "QA", "SERVO-X", Qty::each(1), d(2026, 6, 4), "SO-1")
            .with_bucket(StockBucket::Quarantine),
        MovementRequest::reserve("US01", "US-01", "QA", "SERVO-X", Qty::each(1), d(2026, 6, 4), "RES-1")
            .with_bucket(StockBucket::Quarantine),
    ] {
        assert!(matches!(
            LedgerService::post_movement(&store, &admin, &policy, bad),
            Err(ErpError::Validation(_))
        ));
    }

    // Release 2 from Quarantine back to WBS-A Q-Stock (321) and scrap 1 directly from Quarantine (551)
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::release_from_quarantine(
            "US01",
            "US-01",
            "QA",
            "SERVO-X",
            Qty::each(2),
            d(2026, 6, 5),
            "QM-PASS-1",
        )
        .with_dest_location("Q-PROJ")
        .with_dest_bucket(StockBucket::ProjectQStock(wbs_a.clone())),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::scrap(
            "US01",
            "US-01",
            "QA",
            "SERVO-X",
            Qty::each(1),
            d(2026, 6, 5),
            "NCR-SCRAP-1",
        )
        .with_bucket(StockBucket::Quarantine),
    )
    .unwrap();

    // Issue 2 from WBS-A Q-Stock to WO-A
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "Q-PROJ",
            "SERVO-X",
            Qty::each(2),
            d(2026, 6, 6),
            "WO-A",
        )
        .with_bucket(StockBucket::ProjectQStock(wbs_a.clone())),
    )
    .unwrap();

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);

    let sum = ledger.part_summary(&PartId::from("SERVO-X"));
    assert_eq!(sum.unrestricted, Decimal::ZERO);
    assert_eq!(sum.available, Decimal::ZERO);
    assert_eq!(sum.q_stock, Decimal::from(2)); // 5 - 3 + 2 - 2 = 2
    assert_eq!(sum.q_stock_by_wbs[&wbs_a], Decimal::from(2));
    assert_eq!(sum.quarantine, Decimal::ZERO);
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_Q_STOCK), dec(80000, 2));
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_QUARANTINE), Decimal::ZERO);
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_WIP), dec(80000, 2));
    assert_eq!(ledger.gl_balance(accounts::SCRAP_CYCLE_VARIANCE), dec(40000, 2));
}

#[test]
fn intercompany_sto_in_transit_multi_currency_and_reversal() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("global-logistics");
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR);
    policy
        .fx_table
        .add_rate(Currency::USD, Currency::EUR, dec(92, 2), d(2026, 1, 1), "ECB")
        .unwrap();
    policy.register_part(PartValuationConfig::new(
        "CTRL-PCB",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));

    // US01 receives 10 units @ $100 = $1,000 USD
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG",
            "CTRL-PCB",
            Qty::each(10),
            dec(10000, 2),
            d(2026, 7, 1),
            "PO-US-1",
        ),
    )
    .unwrap();

    // US01 ships 4 units via Intercompany STO (641) to DE01/DE-01
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sto_ship(
            "US01",
            "US-01",
            "FG",
            "DE-01",
            "FG",
            "CTRL-PCB",
            Qty::each(4),
            d(2026, 7, 2),
            "IC-STO-900",
        )
        .with_partner_company("DE01"),
    )
    .unwrap();

    // While in transit: US01 has 6 FG ($600) + 4 InTransit ($400) in 1390; DE01 has 0.
    let us_mid = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let de_mid = StockLedger::project(&store, &CompanyCode::from("DE01")).unwrap();
    assert_fully_reconciled(&us_mid);
    assert_fully_reconciled(&de_mid);
    assert_eq!(us_mid.part_summary(&PartId::from("CTRL-PCB")).in_transit, Decimal::from(4));
    assert_eq!(us_mid.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT), dec(40000, 2));
    assert_eq!(de_mid.part_summary(&PartId::from("CTRL-PCB")).total_on_hand, Decimal::ZERO);

    // DE01 receives 4 units via Intercompany STO Receive (101-STO) at transfer price 115.00 EUR/ea = 460.00 EUR
    let recv = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sto_receive(
            "DE01",
            "DE-01",
            "FG",
            "CTRL-PCB",
            Qty::each(4),
            d(2026, 7, 5),
            "IC-STO-900",
        )
        .with_partner_company("US01")
        .with_unit_cost(dec(11500, 2)),
    )
    .unwrap();

    let us_after = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let de_after = StockLedger::project(&store, &CompanyCode::from("DE01")).unwrap();
    assert_fully_reconciled(&us_after);
    assert_fully_reconciled(&de_after);

    // US01 cleared 1390 -> 0, booked IC Seller COGS (5055) = $400.00, IC AR (1250) = IC Rev (4050) = $500.00 (460 / 0.92)
    assert_eq!(us_after.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT), Decimal::ZERO);
    assert_eq!(us_after.gl_balance(accounts::INTERCOMPANY_SELLER_COGS), dec(40000, 2));
    assert_eq!(us_after.gl_balance(accounts::INTERCOMPANY_RECEIVABLE), dec(50000, 2));
    assert_eq!(us_after.gl_balance(accounts::INTERCOMPANY_REVENUE), dec(-50000, 2));

    // DE01 received 4 units @ 115 EUR = 460.00 EUR in 1320 FG, Cr 2300 IC Payable 460.00 EUR
    assert_eq!(de_after.part_summary(&PartId::from("CTRL-PCB")).unrestricted, Decimal::from(4));
    assert_eq!(de_after.gl_balance(accounts::INVENTORY_FG), dec(46000, 2));
    assert_eq!(de_after.gl_balance(accounts::INTERCOMPANY_PAYABLE), dec(-46000, 2));

    // Reverse the intercompany STO receipt! Both US01 and DE01 revert atomically!
    LedgerService::reverse_movement(
        &store,
        &admin,
        recv.stock_event_id,
        "customs hold — shipment returned to transit",
        d(2026, 7, 6),
    )
    .unwrap();

    let us_rev = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let de_rev = StockLedger::project(&store, &CompanyCode::from("DE01")).unwrap();
    assert_fully_reconciled(&us_rev);
    assert_fully_reconciled(&de_rev);
    assert_eq!(us_rev.part_summary(&PartId::from("CTRL-PCB")).in_transit, Decimal::from(4));
    assert_eq!(us_rev.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT), dec(40000, 2));
    assert_eq!(us_rev.gl_balance(accounts::INTERCOMPANY_SELLER_COGS), Decimal::ZERO);
    assert_eq!(de_rev.part_summary(&PartId::from("CTRL-PCB")).unrestricted, Decimal::ZERO);
    assert_eq!(de_rev.gl_balance(accounts::INVENTORY_FG), Decimal::ZERO);
    assert_eq!(de_rev.gl_balance(accounts::INTERCOMPANY_PAYABLE), Decimal::ZERO);
}

#[test]
fn reservations_negative_stock_guard_and_reversals() {
    stock_history();
}

#[path = "../../../proofs/model.rs"]
mod model;

#[test]
#[ignore = "runs Lean on demand"]
fn stock_agrees_with_lean() {
    let mut cases: serde_json::Value = serde_json::from_str(&model::run("Operations")).unwrap();
    let expected: Vec<[Decimal; 6]> = serde_json::from_value(cases["stock"].take()).unwrap();
    assert_eq!(stock_history(), expected);
}

#[test]
#[ignore = "runs Lean on demand"]
fn fifo_agrees_with_lean() {
    let mut cases: serde_json::Value = serde_json::from_str(&model::run("Operations")).unwrap();
    let expected: Vec<[Decimal; 4]> = serde_json::from_value(cases["fifo"].take()).unwrap();

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("wh-mgr");
    let policy = LedgerPolicy::new(Currency::USD);
    let key = StockKey::new(
        "US01",
        "US-01",
        "RAW",
        "FIFO-MULTI",
        StockBucket::Unrestricted,
        None,
        None,
    );
    let mut rows = Vec::new();
    let mut observe = || {
        let ledger = StockLedger::project(&store, &key.company).unwrap();
        assert_fully_reconciled(&ledger);
        let active_layers = ledger
            .fifo_layers(&key)
            .iter()
            .filter(|l| !l.remaining_qty.is_zero())
            .count();
        rows.push([
            ledger.on_hand(&key),
            ledger.total_fifo_layer_value(),
            ledger.gl_balance(accounts::COGS),
            Decimal::from(active_layers),
        ]);
    };

    for (idx, (qty, unit_cost, day)) in [(5, 10, 1), (7, 15, 2), (4, 25, 3)].into_iter().enumerate() {
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "RAW",
                "FIFO-MULTI",
                Qty::each(qty),
                Decimal::from(unit_cost),
                d(2026, 9, day),
                &format!("PO-{}", idx + 1),
            ),
        )
        .unwrap();
        observe();
    }

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01", "US-01", "RAW", "FIFO-MULTI", Qty::each(8), d(2026, 9, 4), "SO-1",
        ),
    )
    .unwrap();
    observe();

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "FIFO-MULTI",
            Qty::each(6),
            Decimal::from(30),
            d(2026, 9, 5),
            "PO-4",
        ),
    )
    .unwrap();
    observe();

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01", "US-01", "RAW", "FIFO-MULTI", Qty::each(9), d(2026, 9, 6), "SO-2",
        ),
    )
    .unwrap();
    observe();

    assert!(matches!(
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery(
                "US01", "US-01", "RAW", "FIFO-MULTI", Qty::each(6), d(2026, 9, 7), "SO-3",
            ),
        ),
        Err(ErpError::Validation(_))
    ));
    observe();

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01", "US-01", "RAW", "FIFO-MULTI", Qty::each(5), d(2026, 9, 8), "SO-4",
        ),
    )
    .unwrap();
    observe();

    assert_eq!(rows, expected);
}

fn stock_history() -> Vec<[Decimal; 6]> {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("wh-mgr");
    let policy = LedgerPolicy::new(Currency::USD);

    let key = StockKey::new(
        "US01",
        "US-01",
        "RAW",
        "BOLT-M8",
        StockBucket::Unrestricted,
        None,
        None,
    );
    let mut rows = Vec::new();
    let mut observe = || {
        let ledger = StockLedger::project(&store, &key.company).unwrap();
        assert_fully_reconciled(&ledger);
        rows.push([
            ledger.on_hand(&key),
            ledger.reserved(&key),
            ledger.available(&key),
            ledger.total_fifo_layer_value(),
            ledger.total_wip_value(),
            ledger.gl_balance(accounts::COGS),
        ]);
    };

    // Receipt 1: 10 @ $10
    let gr1 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 8, 1),
            "PO-1",
        ),
    )
    .unwrap();
    observe();
    // Receipt 2: 10 @ $20
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(10),
            dec(2000, 2),
            d(2026, 8, 2),
            "PO-2",
        ),
    )
    .unwrap();

    observe();
    // Reserve 12 units for WO-50
    let res = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::reserve(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(12),
            d(2026, 8, 3),
            "WO-50",
        ),
    )
    .unwrap();
    assert!(res.journal_entry.is_none());

    observe();
    // Cannot reserve 9 more (only 8 available)
    assert!(matches!(
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::reserve("US01", "US-01", "RAW", "BOLT-M8", Qty::each(9), d(2026, 8, 3), "WO-51"),
        ),
        Err(ErpError::Validation(_))
    ));

    observe();
    // Cannot deliver 9 unreserved units when only 8 are available!
    assert!(matches!(
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery("US01", "US-01", "RAW", "BOLT-M8", Qty::each(9), d(2026, 8, 4), "SO-9"),
        ),
        Err(ErpError::Validation(_))
    ));

    observe();
    // Unreserve 2 -> reserved=10, available=10
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::unreserve(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(2),
            d(2026, 8, 4),
            "WO-50",
        ),
    )
    .unwrap();

    observe();
    // Issue 10 consuming the reservation (depletes all of Layer 1 @ $10 = $100)
    let iss = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(10),
            d(2026, 8, 5),
            "WO-50",
        )
        .with_consume_reservation(true),
    )
    .unwrap();
    assert_eq!(iss.total_value.amount, dec(10000, 2));

    observe();
    // Cannot reverse gr1 because Layer 1 was already consumed!
    assert!(matches!(
        LedgerService::reverse_movement(&store, &admin, gr1.stock_event_id, "too late", d(2026, 8, 6)),
        Err(ErpError::Validation(_))
    ));

    // Reverse the issue -> restores Layer 1 (10 @ $10) at the front of FIFO AND restores reserved = 10!
    let rev = LedgerService::reverse_movement(
        &store,
        &admin,
        iss.stock_event_id,
        "wrong work order",
        d(2026, 8, 6),
    )
    .unwrap();
    assert!(rev.journal_entry.is_some());

    observe();
    // Double-reversal MUST fail!
    assert!(matches!(
        LedgerService::reverse_movement(&store, &admin, iss.stock_event_id, "duplicate", d(2026, 8, 6)),
        Err(ErpError::Validation(_))
    ));
    // Reversing a reversal MUST fail!
    assert!(matches!(
        LedgerService::reverse_movement(&store, &admin, rev.stock_event_id, "rev of rev", d(2026, 8, 6)),
        Err(ErpError::Validation(_))
    ));

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.on_hand(&key), Decimal::from(20));
    assert_eq!(ledger.reserved(&key), Decimal::from(10));
    assert_eq!(ledger.available(&key), Decimal::from(10));
    // Verify restored Layer 1 is back at index 0 (oldest FIFO)!
    let layers = ledger.fifo_layers(&key);
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0].unit_cost, dec(1000, 2));
    assert_eq!(layers[0].remaining_qty, Decimal::from(10));
    assert_eq!(layers[1].unit_cost, dec(2000, 2));
    assert_eq!(layers[1].remaining_qty, Decimal::from(10));
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::unreserve(
            "US01", "US-01", "RAW", "BOLT-M8", Qty::each(10), d(2026, 8, 7), "WO-50",
        ),
    ).unwrap();
    observe();
    let shipment = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01", "US-01", "RAW", "BOLT-M8", Qty::each(14), d(2026, 8, 8), "SO-9",
        ),
    ).unwrap();
    observe();
    LedgerService::reverse_movement(
        &store, &admin, shipment.stock_event_id, "shipment returned", d(2026, 8, 9),
    ).unwrap();
    observe();
    rows
}

#[test]
fn uom_conversion_and_rbac_enforcement() {
    let store = InMemoryEventStore::new();
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "TUBE-SS",
        Unit::Mm,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(
        PartValuationConfig::new(
            "SCR-M3",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        )
        .with_unit_factor(Unit::Pack, Decimal::from(100)),
    );

    // RBAC checks: Agent and Accountant cannot post stock; scoped WarehouseOperator can only post in scope
    let agent = Actor {
        id: "ai-agent".into(),
        display_name: "AI Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let wh_us1 = Actor {
        id: "wh-us1".into(),
        display_name: "US-01 Warehouse".into(),
        roles: vec![Role::WarehouseOperator],
        allowed_companies: vec![CompanyCode::from("US01")],
        allowed_plants: vec![PlantId::from("US-01")],
    };

    let req = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "TUBE-SS",
        Qty::new(dec(25, 1), Unit::M), // 2.5 M -> 2500 Mm
        dec(4000, 2),                  // $40.00 / M -> $100.00 total ($0.04 / Mm)
        d(2026, 9, 1),
        "PO-TUBE-1",
    );
    assert!(matches!(
        LedgerService::post_movement(&store, &agent, &policy, req.clone()),
        Err(ErpError::Unauthorized { .. })
    ));

    // Wrong plant denied for scoped operator
    let wrong_plant = MovementRequest::goods_receipt_po(
        "US01",
        "US-02",
        "RAW",
        "TUBE-SS",
        Qty::new(Decimal::from(1), Unit::M),
        dec(4000, 2),
        d(2026, 9, 1),
        "PO-TUBE-2",
    );
    assert!(matches!(
        LedgerService::post_movement(&store, &wh_us1, &policy, wrong_plant),
        Err(ErpError::Unauthorized { .. })
    ));

    // Authorized receipt with M -> Mm conversion
    let gr = LedgerService::post_movement(&store, &wh_us1, &policy, req).unwrap();
    assert_eq!(gr.base_qty, Qty::new(Decimal::from(2500), Unit::Mm));
    assert_eq!(gr.total_value.amount, dec(10000, 2));

    // Issue 50 Cm -> 500 Mm ($20.00)
    let iss = LedgerService::post_movement(
        &store,
        &wh_us1,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "TUBE-SS",
            Qty::new(Decimal::from(50), Unit::Cm),
            d(2026, 9, 2),
            "WO-CUT-1",
        ),
    )
    .unwrap();
    assert_eq!(iss.base_qty, Qty::new(Decimal::from(500), Unit::Mm));
    assert_eq!(iss.total_value.amount, dec(2000, 2));

    // Dimension mismatch (Kg on Mm part) MUST fail!
    assert!(matches!(
        LedgerService::post_movement(
            &store,
            &wh_us1,
            &policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "US-01",
                "RAW",
                "TUBE-SS",
                Qty::new(Decimal::from(1), Unit::Kg),
                d(2026, 9, 3),
                "WO-BAD",
            ),
        ),
        Err(ErpError::DimensionMismatch { .. })
    ));

    // Custom Pack factor: 3 Packs of SCR-M3 = 300 Ea
    let gr_pack = LedgerService::post_movement(
        &store,
        &wh_us1,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "SCR-M3",
            Qty::new(Decimal::from(3), Unit::Pack),
            dec(1200, 2), // $12/pack -> $36 total
            d(2026, 9, 3),
            "PO-SCR-1",
        ),
    )
    .unwrap();
    assert_eq!(gr_pack.base_qty, Qty::each(300));
    assert_eq!(gr_pack.total_value.amount, dec(3600, 2));

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
}

#[test]
fn lot_and_serial_genealogy_end_to_end() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("mfg-ops");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "SODA-ASM",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));

    // 1. Receive raw steel lot LOT-STL-42 -> Quarantine -> Release -> Issue to WO-800
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "QA",
            "STEEL-PLATE",
            Qty::each(10),
            dec(1500, 2),
            d(2026, 10, 1),
            "PO-STL-1",
        )
        .with_bucket(StockBucket::Quarantine)
        .with_lot("LOT-STL-42"),
    )
    .unwrap();

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::release_from_quarantine(
            "US01",
            "US-01",
            "QA",
            "STEEL-PLATE",
            Qty::each(10),
            d(2026, 10, 2),
            "QM-OK-42",
        )
        .with_dest_location("RAW")
        .with_lot("LOT-STL-42"),
    )
    .unwrap();

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "STEEL-PLATE",
            Qty::each(2),
            d(2026, 10, 3),
            "WO-800",
        )
        .with_lot("LOT-STL-42"),
    )
    .unwrap();

    // 2. Receive serialized PCB SN-PCB-007 (lot LOT-PCB-7) -> verify duplicate serial blocked -> issue to WO-800
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "PCB-MAIN",
            Qty::each(1),
            dec(8500, 2),
            d(2026, 10, 2),
            "PO-PCB-1",
        )
        .with_lot("LOT-PCB-7")
        .with_serial("SN-PCB-007"),
    )
    .unwrap();

    // Duplicate active serial rejected!
    assert!(matches!(
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "RAW",
                "PCB-MAIN",
                Qty::each(1),
                dec(8500, 2),
                d(2026, 10, 2),
                "PO-PCB-DUP",
            )
            .with_serial("SN-PCB-007"),
        ),
        Err(ErpError::Validation(_))
    ));

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "PCB-MAIN",
            Qty::each(1),
            d(2026, 10, 3),
            "WO-800",
        )
        .with_lot("LOT-PCB-7")
        .with_serial("SN-PCB-007"),
    )
    .unwrap();

    // 3. Complete finished assembly SN-ASM-9001 (LOT-FG-800) from WO-800 and ship on SO-999
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_from_order(
            "US01",
            "US-01",
            "FG",
            "SODA-ASM",
            Qty::each(1),
            dec(11500, 2), // $30 steel + $85 PCB
            d(2026, 10, 4),
            "WO-800",
        )
        .with_lot("LOT-FG-800")
        .with_serial("SN-ASM-9001"),
    )
    .unwrap();

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "FG",
            "SODA-ASM",
            Qty::each(1),
            d(2026, 10, 5),
            "SO-999",
        )
        .with_lot("LOT-FG-800")
        .with_serial("SN-ASM-9001"),
    )
    .unwrap();

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);

    // Forward genealogy from raw steel lot -> finished serial!
    let steel_trace = ledger.trace_lot(&LotId::from("LOT-STL-42"));
    assert_eq!(steel_trace.steps.len(), 3);
    assert_eq!(steel_trace.current_on_hand, Decimal::from(8));
    assert!(steel_trace.issued_to_orders.contains("WO-800"));
    assert!(steel_trace.downstream_lots.contains(&LotId::from("LOT-FG-800")));
    assert!(steel_trace.downstream_serials.contains(&SerialNo::from("SN-ASM-9001")));

    // Backward genealogy from delivered serial -> raw steel lot & PCB serial!
    let asm_trace = ledger.trace_serial(&SerialNo::from("SN-ASM-9001"));
    assert_eq!(
        asm_trace.status,
        SerialStatus::Delivered {
            reference: "SO-999".to_string()
        }
    );
    assert_eq!(asm_trace.produced_from_order.as_deref(), Some("WO-800"));
    assert!(asm_trace.upstream_lots.contains(&LotId::from("LOT-STL-42")));
    assert!(asm_trace.upstream_lots.contains(&LotId::from("LOT-PCB-7")));
    assert!(asm_trace.upstream_serials.contains(&SerialNo::from("SN-PCB-007")));
}

#[test]
fn jsonl_sqlite_wal_replay_and_fork_equivalence() {
    let dir = TempDir::new().unwrap();
    let jsonl_store = JsonlSqliteStore::open(dir.path()).unwrap();
    let admin = Actor::system_admin("derek");
    let mut policy = LedgerPolicy::new(Currency::USD).with_writer("macbook-m3");
    policy.register_part(PartValuationConfig::new(
        "P-FIFO",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "P-STD",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1250, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    // Post a full variety of movements into Tier 1 JsonlSqliteStore
    LedgerService::post_movement(
        &jsonl_store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "P-FIFO",
            Qty::each(20),
            dec(525, 2),
            d(2026, 11, 1),
            "PO-1",
        )
        .with_lot("L1"),
    )
    .unwrap();
    LedgerService::post_movement(
        &jsonl_store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "P-FIFO",
            Qty::each(10),
            dec(675, 2),
            d(2026, 11, 1),
            "PO-2",
        )
        .with_lot("L1"),
    )
    .unwrap();
    let iss = LedgerService::post_movement(
        &jsonl_store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "P-FIFO",
            Qty::each(12),
            d(2026, 11, 1),
            "WO-1",
        )
        .with_lot("L1"),
    )
    .unwrap();
    LedgerService::post_movement(
        &jsonl_store,
        &admin,
        &policy,
        MovementRequest::sto_ship(
            "US01",
            "US-01",
            "RAW",
            "US-02",
            "RAW",
            "P-FIFO",
            Qty::each(5),
            d(2026, 11, 2),
            "STO-1",
        )
        .with_lot("L1"),
    )
    .unwrap();
    LedgerService::post_movement(
        &jsonl_store,
        &admin,
        &policy,
        MovementRequest::sto_receive(
            "US01",
            "US-02",
            "RAW",
            "P-FIFO",
            Qty::each(3),
            d(2026, 11, 3),
            "STO-1",
        )
        .with_lot("L1"),
    )
    .unwrap();
    LedgerService::post_movement(
        &jsonl_store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "P-STD",
            Qty::each(8),
            dec(1310, 2),
            d(2026, 11, 3),
            "PO-STD",
        ),
    )
    .unwrap();
    LedgerService::reverse_movement(
        &jsonl_store,
        &admin,
        iss.stock_event_id,
        "re-kit",
        d(2026, 11, 4),
    )
    .unwrap();

    let co = CompanyCode::from("US01");
    let proj_live = StockLedger::project(&jsonl_store, &co).unwrap();
    assert_fully_reconciled(&proj_live);

    // Simulate fresh git clone: delete SQLite index and rebuild purely from sharded JSONL files!
    drop(jsonl_store);
    std::fs::remove_file(dir.path().join(".bomcad/ledger.sqlite")).unwrap();
    let rebuilt_jsonl = JsonlSqliteStore::open(dir.path()).unwrap();
    let proj_rebuilt = StockLedger::project(&rebuilt_jsonl, &co).unwrap();
    assert_fully_reconciled(&proj_rebuilt);

    // Fork into InMemoryEventStore
    let mem = InMemoryEventStore::fork_from(&rebuilt_jsonl).unwrap();
    let proj_mem = StockLedger::project(&mem, &co).unwrap();
    assert_fully_reconciled(&proj_mem);

    // All three projections agree exactly
    for other in [&proj_rebuilt, &proj_mem] {
        assert_eq!(proj_live.reconcile(), other.reconcile());
        assert_eq!(
            proj_live.part_summary(&PartId::from("P-FIFO")),
            other.part_summary(&PartId::from("P-FIFO"))
        );
        assert_eq!(
            proj_live.part_summary(&PartId::from("P-STD")),
            other.part_summary(&PartId::from("P-STD"))
        );
        assert_eq!(
            proj_live.trace_lot(&LotId::from("L1")),
            other.trace_lot(&LotId::from("L1"))
        );
    }
}

#[test]
fn foreign_currency_po_receipt_balances_tx_and_functional() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("buyer");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy
        .fx_table
        .add_rate(Currency::EUR, Currency::USD, dec(110, 2), d(2026, 1, 1), "ECB")
        .unwrap();

    // US01 (USD functional) buys 10 ea @ 25.00 EUR (250.00 EUR = 275.00 USD)
    let res = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "SENSOR-DE",
            Qty::each(10),
            dec(2500, 2),
            d(2026, 5, 10),
            "PO-EUR-1",
        )
        .with_currency(Currency::EUR),
    )
    .unwrap();

    let je = res.journal_entry.unwrap();
    je.validate_balanced().unwrap();
    assert_eq!(je.lines[0].currency, Currency::EUR);
    assert_eq!(je.lines[0].debit, dec(25000, 2));
    assert_eq!(je.lines[0].functional_currency, Currency::USD);
    assert_eq!(je.lines[0].functional_debit, dec(27500, 2));

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_RAW), dec(27500, 2));
}

// ============================================================================
// Property-Based Tests (proptest): Stock Conservation & Subledger == GL
// ============================================================================

#[derive(Debug, Clone)]
enum Op {
    ReceivePo { qty: i64, cents: i64, q_stock: bool },
    IssueToWo { qty: i64, q_stock: bool },
    ReceiveFromWo { qty: i64, cents: i64 },
    StorageTransfer { qty: i64, to_line: bool },
    MoveToQuarantine { qty: i64 },
    ReleaseFromQuarantine { qty: i64 },
    StoShip { qty: i64 },
    StoReceive { qty: i64 },
    SalesDelivery { qty: i64 },
    Scrap { qty: i64, from_quarantine: bool },
    CycleCountGain { qty: i64, cents: i64 },
    CycleCountLoss { qty: i64 },
    Reserve { qty: i64 },
    Unreserve { qty: i64 },
    ReverseLast,
}

fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (1i64..=30, 10i64..=10_000, any::<bool>()).prop_map(|(qty, cents, q_stock)| Op::ReceivePo { qty, cents, q_stock }),
        3 => (1i64..=15, any::<bool>()).prop_map(|(qty, q_stock)| Op::IssueToWo { qty, q_stock }),
        2 => (1i64..=10, 50i64..=10_000).prop_map(|(qty, cents)| Op::ReceiveFromWo { qty, cents }),
        2 => (1i64..=15, any::<bool>()).prop_map(|(qty, to_line)| Op::StorageTransfer { qty, to_line }),
        2 => (1i64..=10).prop_map(|qty| Op::MoveToQuarantine { qty }),
        2 => (1i64..=10).prop_map(|qty| Op::ReleaseFromQuarantine { qty }),
        2 => (1i64..=10).prop_map(|qty| Op::StoShip { qty }),
        2 => (1i64..=10).prop_map(|qty| Op::StoReceive { qty }),
        3 => (1i64..=15).prop_map(|qty| Op::SalesDelivery { qty }),
        2 => (1i64..=10, any::<bool>()).prop_map(|(qty, from_quarantine)| Op::Scrap { qty, from_quarantine }),
        2 => (1i64..=10, 10i64..=5_000).prop_map(|(qty, cents)| Op::CycleCountGain { qty, cents }),
        2 => (1i64..=10).prop_map(|qty| Op::CycleCountLoss { qty }),
        2 => (1i64..=10).prop_map(|qty| Op::Reserve { qty }),
        2 => (1i64..=10).prop_map(|qty| Op::Unreserve { qty }),
        2 => Just(Op::ReverseLast),
    ]
}

fn arb_valuation_method() -> impl Strategy<Value = ValuationMethod> {
    prop_oneof![
        Just(ValuationMethod::Fifo),
        Just(ValuationMethod::MovingAverage),
        (50i64..=5_000).prop_map(|c| ValuationMethod::StandardCost {
            standard_unit_cost: Decimal::new(c, 2),
        }),
    ]
}

#[test]
fn blocked_bucket_zero_cost_fractional_standard_and_tuple_stock_key() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("qa-lead");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "RES-0402",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(33, 4), // $0.0033 per resistor
        },
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "SAMPLE-FREE",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));

    // Verify 7-tuple StockKey round-trip
    let tuple = (
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        StorageLocation::from("RAW"),
        PartId::from("RES-0402"),
        StockBucket::Unrestricted,
        Some(LotId::from("L-R1")),
        None,
    );
    let key = StockKey::from(tuple.clone());
    assert_eq!(key.as_tuple(), tuple);

    // Receive 3 resistors @ $0.0033 std ($0.01 std value) at $0.00 PO cost (free reel sample -> favorable PPV -$0.01)
    let gr_res = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "RES-0402",
            Qty::each(3),
            Decimal::ZERO,
            d(2026, 5, 1),
            "PO-FREE-STD",
        )
        .with_lot("L-R1"),
    )
    .unwrap();
    assert_eq!(gr_res.total_value.amount, dec(1, 2));
    assert_eq!(gr_res.variance.unwrap().1.amount, dec(-1, 2));

    // Issue 1, 1, 1 until empty -> zero residual penny!
    for i in 1..=3 {
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "US-01",
                "RAW",
                "RES-0402",
                Qty::each(1),
                d(2026, 5, 2),
                format!("WO-R-{i}"),
            )
            .with_lot("L-R1"),
        )
        .unwrap();
    }

    // Free FIFO sample ($0.00): balanced zero-amount JE, then move to Quarantine -> Blocked -> Unblocked
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "SAMPLE-FREE",
            Qty::each(5),
            Decimal::ZERO,
            d(2026, 5, 3),
            "PO-FREE-FIFO",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::move_to_quarantine(
            "US01",
            "US-01",
            "RAW",
            "SAMPLE-FREE",
            Qty::each(5),
            d(2026, 5, 3),
            "QA-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::release_from_quarantine(
            "US01",
            "US-01",
            "RAW",
            "SAMPLE-FREE",
            Qty::each(5),
            d(2026, 5, 4),
            "QA-BLOCK",
        )
        .with_dest_bucket(StockBucket::Blocked),
    )
    .unwrap();

    // Blocked stock cannot be issued, delivered, or reserved
    assert!(matches!(
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery("US01", "US-01", "RAW", "SAMPLE-FREE", Qty::each(1), d(2026, 5, 5), "SO-1")
                .with_bucket(StockBucket::Blocked),
        ),
        Err(ErpError::Validation(_))
    ));

    // Unblock via StorageTransfer (311) to Unrestricted, then reverse via MovementType::Reversal!
    let unblock = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::storage_transfer(
            "US01",
            "US-01",
            "RAW",
            "RAW",
            "SAMPLE-FREE",
            Qty::each(5),
            d(2026, 5, 6),
            "UNBLOCK-1",
        )
        .with_bucket(StockBucket::Blocked)
        .with_dest_bucket(StockBucket::Unrestricted),
    )
    .unwrap();

    let mut rev_req = MovementRequest::scrap(
        "US01",
        "US-01",
        "RAW",
        "SAMPLE-FREE",
        Qty::each(5),
        d(2026, 5, 7),
        "REV-UNBLOCK",
    );
    rev_req.movement_type = MovementType::Reversal;
    rev_req.reverses_event_id = Some(unblock.stock_event_id);
    LedgerService::post_movement(&store, &admin, &policy, rev_req).unwrap();

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.on_hand(&key), Decimal::ZERO);
    assert_eq!(ledger.part_summary(&PartId::from("SAMPLE-FREE")).blocked, Decimal::from(5));
}

#[test]
fn intercompany_sto_standard_cost_ppv_and_serial_reversal_guard() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("global-admin");
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "MOTOR-STD",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(10000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    // US01 receives 2 @ $100 -> ships 1 to DE01 -> DE01 receives at IC transfer price $115 -> $15 PPV in DE01
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01", "US-01", "RAW", "MOTOR-STD", Qty::each(1), dec(10000, 2), d(2026, 7, 1), "PO-M1",
        )
        .with_serial("SN-M-1"),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sto_ship(
            "US01", "US-01", "RAW", "DE-01", "RAW", "MOTOR-STD", Qty::each(1), d(2026, 7, 2), "STO-M1",
        )
        .with_partner_company("DE01")
        .with_serial("SN-M-1"),
    )
    .unwrap();
    let recv = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sto_receive(
            "DE01", "DE-01", "RAW", "MOTOR-STD", Qty::each(1), d(2026, 7, 3), "STO-M1",
        )
        .with_partner_company("US01")
        .with_unit_cost(dec(11500, 2))
        .with_serial("SN-M-1"),
    )
    .unwrap();
    assert_eq!(recv.variance.unwrap().1.amount, dec(1500, 2));

    // Serial qty != 1 rejected!
    assert!(matches!(
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01", "US-01", "RAW", "MOTOR-STD", Qty::each(2), dec(10000, 2), d(2026, 7, 4), "PO-BAD-SN",
            )
            .with_serial("SN-M-2"),
        ),
        Err(ErpError::Validation(_))
    ));

    // Deliver SN-M-1 in DE01, re-receive SN-M-1 in DE01 (RMA/new receipt), then reversing old delivery MUST fail!
    let del = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "DE01", "DE-01", "RAW", "MOTOR-STD", Qty::each(1), d(2026, 7, 5), "SO-DE-1",
        )
        .with_serial("SN-M-1"),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "DE01", "DE-01", "RAW", "MOTOR-STD", Qty::each(1), dec(10000, 2), d(2026, 7, 6), "PO-DE-RMA",
        )
        .with_serial("SN-M-1"),
    )
    .unwrap();
    assert!(matches!(
        LedgerService::reverse_movement(&store, &admin, del.stock_event_id, "would duplicate serial", d(2026, 7, 7)),
        Err(ErpError::Validation(_))
    ));

    let us = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let de = StockLedger::project(&store, &CompanyCode::from("DE01")).unwrap();
    assert_fully_reconciled(&us);
    assert_fully_reconciled(&de);
    assert_eq!(de.gl_balance(accounts::PURCHASE_PRICE_VARIANCE), dec(1500, 2));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(80))]

    #[test]
    fn prop_stock_conservation_and_exact_gl_reconciliation(
        method in arb_valuation_method(),
        ops in prop::collection::vec(arb_op(), 1..40),
    ) {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("prop-runner");
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "PROP-PART",
            Unit::Ea,
            method,
            InventoryClass::Raw,
            Currency::USD,
        ));
        let co = CompanyCode::from("US01");
        let wbs = WbsId::from("WBS-PROP");
        let date = d(2026, 6, 15);

        // Track net external stock delta (receipts/gains - issues/deliveries/scrap/losses)
        let mut expected_total_on_hand = Decimal::ZERO;
        // Track reversible events and their external qty effect
        let mut posted_history: Vec<(bomcad_erp_core::EventId, Decimal)> = Vec::new();

        for (step_idx, op) in ops.into_iter().enumerate() {
            let ref_id = format!("OP-{step_idx}");
            match op {
                Op::ReceivePo { qty, cents, q_stock } => {
                    let mut req = MovementRequest::goods_receipt_po(
                        "US01", "US-01", "RAW", "PROP-PART",
                        Qty::each(qty), Decimal::new(cents, 2), date, &ref_id,
                    );
                    if q_stock {
                        req = req.with_bucket(StockBucket::ProjectQStock(wbs.clone()));
                    }
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        let dq = Decimal::from(qty);
                        expected_total_on_hand += dq;
                        posted_history.push((res.stock_event_id, dq));
                    }
                }
                Op::IssueToWo { qty, q_stock } => {
                    let mut req = MovementRequest::goods_issue_to_order(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, "WO-PROP",
                    );
                    if q_stock {
                        req = req.with_bucket(StockBucket::ProjectQStock(wbs.clone()));
                    }
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        let dq = -Decimal::from(qty);
                        expected_total_on_hand += dq;
                        posted_history.push((res.stock_event_id, dq));
                    }
                }
                Op::ReceiveFromWo { qty, cents } => {
                    let req = MovementRequest::goods_receipt_from_order(
                        "US01", "US-01", "RAW", "PROP-PART",
                        Qty::each(qty), Decimal::new(cents, 2), date, "WO-PROP",
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        let dq = Decimal::from(qty);
                        expected_total_on_hand += dq;
                        posted_history.push((res.stock_event_id, dq));
                    }
                }
                Op::StorageTransfer { qty, to_line } => {
                    let (from_loc, to_loc) = if to_line { ("RAW", "LINE") } else { ("LINE", "RAW") };
                    let req = MovementRequest::storage_transfer(
                        "US01", "US-01", from_loc, to_loc, "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        // Internal transfer conserves total stock (dq = 0)
                        posted_history.push((res.stock_event_id, Decimal::ZERO));
                    }
                }
                Op::MoveToQuarantine { qty } => {
                    let req = MovementRequest::move_to_quarantine(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        posted_history.push((res.stock_event_id, Decimal::ZERO));
                    }
                }
                Op::ReleaseFromQuarantine { qty } => {
                    let req = MovementRequest::release_from_quarantine(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        posted_history.push((res.stock_event_id, Decimal::ZERO));
                    }
                }
                Op::StoShip { qty } => {
                    let req = MovementRequest::sto_ship(
                        "US01", "US-01", "RAW", "US-02", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        posted_history.push((res.stock_event_id, Decimal::ZERO));
                    }
                }
                Op::StoReceive { qty } => {
                    let req = MovementRequest::sto_receive(
                        "US01", "US-02", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        posted_history.push((res.stock_event_id, Decimal::ZERO));
                    }
                }
                Op::SalesDelivery { qty } => {
                    let req = MovementRequest::sales_delivery(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        let dq = -Decimal::from(qty);
                        expected_total_on_hand += dq;
                        posted_history.push((res.stock_event_id, dq));
                    }
                }
                Op::Scrap { qty, from_quarantine } => {
                    let mut req = MovementRequest::scrap(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if from_quarantine {
                        req = req.with_bucket(StockBucket::Quarantine);
                    }
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        let dq = -Decimal::from(qty);
                        expected_total_on_hand += dq;
                        posted_history.push((res.stock_event_id, dq));
                    }
                }
                Op::CycleCountGain { qty, cents } => {
                    let req = MovementRequest::cycle_count(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    )
                    .with_unit_cost(Decimal::new(cents, 2));
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        let dq = Decimal::from(qty);
                        expected_total_on_hand += dq;
                        posted_history.push((res.stock_event_id, dq));
                    }
                }
                Op::CycleCountLoss { qty } => {
                    let req = MovementRequest::cycle_count(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(-qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        let dq = -Decimal::from(qty);
                        expected_total_on_hand += dq;
                        posted_history.push((res.stock_event_id, dq));
                    }
                }
                Op::Reserve { qty } => {
                    let req = MovementRequest::reserve(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        posted_history.push((res.stock_event_id, Decimal::ZERO));
                    }
                }
                Op::Unreserve { qty } => {
                    let req = MovementRequest::unreserve(
                        "US01", "US-01", "RAW", "PROP-PART", Qty::each(qty), date, &ref_id,
                    );
                    if let Ok(res) = LedgerService::post_movement(&store, &admin, &policy, req) {
                        posted_history.push((res.stock_event_id, Decimal::ZERO));
                    }
                }
                Op::ReverseLast => {
                    if let Some((orig_id, orig_dq)) = posted_history.pop()
                        && LedgerService::reverse_movement(&store, &admin, orig_id, "prop-rev", date).is_ok()
                    {
                        expected_total_on_hand -= orig_dq;
                    }
                }
            }

            // Assert EVERY invariant after EVERY single operation!
            let ledger = StockLedger::project(&store, &co).unwrap();
            let sum = ledger.part_summary(&PartId::from("PROP-PART"));

            // 1. Stock conservation
            prop_assert_eq!(sum.total_on_hand, expected_total_on_hand);

            // 2. Non-negative balances & zero-qty => zero-value
            for pos in ledger.positions() {
                prop_assert!(pos.on_hand >= Decimal::ZERO);
                prop_assert!(pos.reserved >= Decimal::ZERO);
                prop_assert!(pos.reserved <= pos.on_hand);
                prop_assert!(pos.total_value() >= Decimal::ZERO);
                if pos.on_hand.is_zero() {
                    prop_assert_eq!(pos.total_value(), Decimal::ZERO);
                }
            }

            // 3. Exact subledger == inventory GL (1300+1310+1320+1330+1340+1390) to 0.00!
            let rec = ledger.reconcile();
            prop_assert!(rec.is_reconciled);
            prop_assert_eq!(rec.difference, Decimal::ZERO);
            prop_assert_eq!(rec.subledger_total_value, rec.gl_inventory_total);
            prop_assert_eq!(rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_RAW)], rec.gl_raw_1300);
            prop_assert_eq!(rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_WIP)], rec.gl_wip_1310);
            prop_assert_eq!(rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_FG)], rec.gl_fg_1320);
            prop_assert_eq!(rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_Q_STOCK)], rec.gl_q_stock_1330);
            prop_assert_eq!(rec.subledger_by_account[&AccountCode::from(accounts::INVENTORY_QUARANTINE)], rec.gl_quarantine_1340);
            prop_assert_eq!(rec.subledger_by_account[&AccountCode::from(accounts::INTERCOMPANY_IN_TRANSIT)], rec.gl_in_transit_1390);
        }

        // Every posted journal entry in the store is strictly balanced!
        let final_ledger = StockLedger::project(&store, &co).unwrap();
        for je in final_ledger.journal_entries() {
            prop_assert!(je.validate_balanced().is_ok());
        }
    }

    #[test]
    fn prop_fifo_cost_conservation_under_partial_deliveries(
        receipts in prop::collection::vec((1i64..=50, 1i64..=20_000), 1..15),
        deliveries in prop::collection::vec(1i64..=40, 1..20),
    ) {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("fifo-prop");
        let policy = LedgerPolicy::new(Currency::USD);
        let date = d(2026, 4, 1);

        let mut total_received_qty = Decimal::ZERO;
        let mut total_received_val = Decimal::ZERO;
        for (i, (qty, cents)) in receipts.into_iter().enumerate() {
            let res = LedgerService::post_movement(
                &store,
                &admin,
                &policy,
                MovementRequest::goods_receipt_po(
                    "US01", "US-01", "RAW", "FIFO-X",
                    Qty::each(qty), Decimal::new(cents, 2), date, format!("PO-{i}"),
                ),
            )
            .unwrap();
            total_received_qty += Decimal::from(qty);
            total_received_val += res.total_value.amount;
        }

        let mut total_delivered_qty = Decimal::ZERO;
        let mut total_cogs = Decimal::ZERO;
        for (i, qty) in deliveries.into_iter().enumerate() {
            if let Ok(res) = LedgerService::post_movement(
                &store,
                &admin,
                &policy,
                MovementRequest::sales_delivery(
                    "US01", "US-01", "RAW", "FIFO-X", Qty::each(qty), date, format!("SO-{i}"),
                ),
            ) {
                total_delivered_qty += Decimal::from(qty);
                total_cogs += res.total_value.amount;
            }
        }

        let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
        let sum = ledger.part_summary(&PartId::from("FIFO-X"));
        prop_assert_eq!(sum.total_on_hand + total_delivered_qty, total_received_qty);
        prop_assert_eq!(ledger.total_fifo_layer_value() + total_cogs, total_received_val);
        prop_assert_eq!(ledger.gl_balance(accounts::COGS), total_cogs);
        prop_assert!(ledger.reconcile().is_reconciled);
    }
}

#[test]
fn rt1_p0_01_ledger_enforces_closed_and_soft_closed_period_locks() {
    use bomcad_erp_core::{EventEnvelope, EventStore, FiscalPeriod, PeriodStatus, Role};

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let wh_clerk = Actor {
        id: "wh-clerk".into(),
        display_name: "Warehouse Clerk".into(),
        roles: vec![Role::WarehouseOperator],
        allowed_companies: vec![CompanyCode::from("US01")],
        allowed_plants: vec![PlantId::from("US-01")],
    };
    let policy = LedgerPolicy::new(Currency::USD);

    // Post initial GR in open 2026-01.
    let gr = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 10),
            "PO-OPEN",
        ),
    )
    .unwrap();

    // Soft-close 2026-01 -> warehouse clerk (no ClosePeriod) must be blocked; admin allowed!
    let soft_ev = EventEnvelope::new(
        "US01",
        None,
        "admin",
        "finance",
        "period",
        FiscalPeriod::new(2026, 1).unwrap().key(),
        "period.soft_closed",
        serde_json::json!({ "period": { "year": 2026, "period": 1 }, "status": PeriodStatus::SoftClosed }),
    );
    store.append(&[soft_ev]).unwrap();

    let err = LedgerService::post_movement(
        &store,
        &wh_clerk,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(5),
            dec(1000, 2),
            d(2026, 1, 15),
            "PO-SOFT-BLOCK",
        ),
    )
    .unwrap_err();
    assert!(matches!(err, ErpError::ClosedPeriod { .. }));

    // Hard-close 2026-01 -> even admin must be blocked for BOTH post_movement and reverse_movement!
    let close_ev = EventEnvelope::new(
        "US01",
        None,
        "admin",
        "finance",
        "period",
        FiscalPeriod::new(2026, 1).unwrap().key(),
        "period.closed",
        serde_json::json!({ "period": { "year": 2026, "period": 1 }, "status": PeriodStatus::Closed }),
    );
    store.append(&[close_ev]).unwrap();

    let post_err = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "BOLT-M8",
            Qty::each(50),
            dec(1000, 2),
            d(2026, 1, 20),
            "PO-HARD-BLOCK",
        ),
    )
    .unwrap_err();
    assert!(matches!(post_err, ErpError::ClosedPeriod { .. }));

    let rev_err = LedgerService::reverse_movement(
        &store,
        &admin,
        gr.stock_event_id,
        "attempt reversal in closed period",
        d(2026, 1, 25),
    )
    .unwrap_err();
    assert!(matches!(rev_err, ErpError::ClosedPeriod { .. }));

    // Reversal in open 2026-02 succeeds cleanly.
    LedgerService::reverse_movement(
        &store,
        &admin,
        gr.stock_event_id,
        "valid reversal in open Feb",
        d(2026, 2, 1),
    )
    .unwrap();
}

#[test]
fn rt1_p0_03_reverse_movement_blocks_double_reversal_of_paired_journal() {
    use bomcad_erp_core::{EventEnvelope, EventStore, JournalEntry};

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let policy = LedgerPolicy::new(Currency::USD);

    let gr = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "PLATE-1",
            Qty::each(10),
            dec(10000, 2),
            d(2026, 2, 1),
            "PO-S1",
        ),
    )
    .unwrap();

    // Simulate a legacy/external journal.reversed event already reversing the paired journal event.
    let orig_je_ev = &gr.journal_events[0];
    let orig_je: JournalEntry = serde_json::from_value(orig_je_ev.payload.clone()).unwrap();
    let rev_je = orig_je.reversal("REV-EXTERNAL", d(2026, 2, 2), "external");
    let rev_je_env = EventEnvelope::new(
        "US01",
        None,
        "external",
        "external",
        "journal",
        &rev_je.id,
        "journal.reversed",
        serde_json::to_value(&rev_je).unwrap(),
    )
    .with_reverses(orig_je_ev.id);
    store.append(&[rev_je_env]).unwrap();

    // LedgerService::reverse_movement must refuse to emit a SECOND journal.reversed!
    let err = LedgerService::reverse_movement(
        &store,
        &admin,
        gr.stock_event_id,
        "undo",
        d(2026, 2, 3),
    )
    .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));
}

#[test]
fn rt1_p1_06_switching_valuation_method_with_stock_on_hand_rejected_no_zombie_layers() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "VAL-PART",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "VAL-PART",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 3, 1),
            "PO-FIFO-1",
        ),
    )
    .unwrap();

    // Switching policy to MovingAverage while 10 units remain on hand must be rejected!
    policy.register_part(PartValuationConfig::new(
        "VAL-PART",
        Unit::Ea,
        ValuationMethod::MovingAverage,
        InventoryClass::Raw,
        Currency::USD,
    ));
    let switch_err = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "VAL-PART",
            Qty::each(10),
            dec(2000, 2),
            d(2026, 3, 2),
            "PO-MA-BAD",
        ),
    )
    .unwrap_err();
    assert!(matches!(switch_err, ErpError::Validation(_)));

    // Drain FIFO stock cleanly first, then switching to MovingAverage succeeds with zero zombie layers.
    policy.register_part(PartValuationConfig::new(
        "VAL-PART",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "VAL-PART",
            Qty::each(10),
            d(2026, 3, 3),
            "SO-DRAIN",
        ),
    )
    .unwrap();

    policy.register_part(PartValuationConfig::new(
        "VAL-PART",
        Unit::Ea,
        ValuationMethod::MovingAverage,
        InventoryClass::Raw,
        Currency::USD,
    ));
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "VAL-PART",
            Qty::each(10),
            dec(2000, 2),
            d(2026, 3, 4),
            "PO-MA-OK",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "VAL-PART",
            Qty::each(10),
            d(2026, 3, 5),
            "SO-MA-DRAIN",
        ),
    )
    .unwrap();

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.part_summary(&PartId::from("VAL-PART")).total_on_hand, Decimal::ZERO);
    for pos in ledger.positions() {
        assert!(pos.layers.is_empty(), "zero-stock position must have no zombie layers");
    }
}

#[test]
fn rt1_p1_07_cross_uom_decimal_drift_drains_cleanly() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "STEEL",
        Unit::Lb,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));

    // Receive 3 Kg into a part whose base_unit is Lb.
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "STEEL",
            Qty::new(Decimal::from(3), Unit::Kg),
            dec(1000, 2),
            d(2026, 4, 1),
            "PO-STEEL-3KG",
        ),
    )
    .unwrap();

    // Issue 1 Kg three times: the 3rd issue must succeed despite 1e-28 Decimal division drift.
    for i in 1..=3 {
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "US-01",
                "RAW",
                "STEEL",
                Qty::new(Decimal::ONE, Unit::Kg),
                d(2026, 4, 1 + i),
                format!("WO-STEEL-{i}"),
            ),
        )
        .unwrap();
    }

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    let summary = ledger.part_summary(&PartId::from("STEEL"));
    assert_eq!(summary.total_on_hand, Decimal::ZERO);
    for pos in ledger.positions() {
        assert!(pos.layers.is_empty(), "no 1e-28 dust layer should remain");
    }
}

#[test]
fn rt1_p2_p0_01_plant_scoped_rbac_on_sto_receive_and_reverse_movement() {
    use bomcad_erp_core::Role;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_company_currency("US01", Currency::USD);
    policy.register_company_currency("DE01", Currency::EUR);
    policy
        .fx_table
        .add_rate(Currency::EUR, Currency::USD, dec(110, 2), d(2026, 1, 1), "ECB")
        .unwrap();

    // 1) Intracompany StoReceive source_plant bypass check:
    // Seed 10 Ea in PLANT-A -> StoShip into PLANT-A InTransit; Bob (only PLANT-B) must be denied.
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "PLANT-A",
            "RAW",
            "RAW1",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 5),
            "PO-A",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sto_ship(
            "US01",
            "PLANT-A",
            "RAW",
            "PLANT-A",
            "RAW",
            "RAW1",
            Qty::each(10),
            d(2026, 1, 6),
            "STO-INTRA-1",
        ),
    )
    .unwrap();

    let bob = Actor {
        id: "bob".into(),
        display_name: "Bob".into(),
        roles: vec![Role::WarehouseOperator],
        allowed_companies: vec![CompanyCode::from("US01")],
        allowed_plants: vec![PlantId::from("PLANT-B")],
    };
    let mut intra_recv = MovementRequest::sto_receive(
        "US01",
        "PLANT-B",
        "RAW",
        "RAW1",
        Qty::each(10),
        d(2026, 1, 7),
        "STO-INTRA-1",
    );
    intra_recv.source_plant = Some(PlantId::from("PLANT-A"));
    let err1 = LedgerService::post_movement(&store, &bob, &policy, intra_recv).unwrap_err();
    assert!(matches!(err1, ErpError::Unauthorized { .. }));

    // 2) PlantTransfer reversal dest_plant bypass check:
    // Admin seeds PLANT-B and posts PlantTransfer(PLANT-B -> PLANT-A, 5 Ea); Bob (PLANT-B only) cannot reverse!
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "PLANT-B",
            "RAW",
            "RAW2",
            Qty::each(5),
            dec(2000, 2),
            d(2026, 1, 8),
            "PO-B",
        ),
    )
    .unwrap();
    let xfer = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::plant_transfer(
            "US01",
            "PLANT-B",
            "RAW",
            "PLANT-A",
            "RAW",
            "RAW2",
            Qty::each(5),
            d(2026, 1, 9),
            "XFER-BA",
        ),
    )
    .unwrap();
    let err2 = LedgerService::reverse_movement(
        &store,
        &bob,
        xfer.stock_event_id,
        "unauthorized pull from PLANT-A",
        d(2026, 1, 10),
    )
    .unwrap_err();
    assert!(matches!(err2, ErpError::Unauthorized { .. }));

    // 3) Intercompany StoReceive sender source_plant bypass check:
    // DE01/DE-01 ships into InTransit; actor allowed only in US-01 (both US01 & DE01 companies, but no DE-01 plant)
    // MUST be denied!
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "DE01",
            "DE-01",
            "RAW",
            "IC-PART",
            Qty::each(4),
            dec(5000, 2),
            d(2026, 1, 10),
            "PO-DE",
        ),
    )
    .unwrap();
    let mut ic_ship = MovementRequest::sto_ship(
        "DE01",
        "DE-01",
        "RAW",
        "DE-01",
        "RAW",
        "IC-PART",
        Qty::each(4),
        d(2026, 1, 11),
        "IC-STO-1",
    );
    ic_ship.partner_company = Some(CompanyCode::from("US01"));
    LedgerService::post_movement(&store, &admin, &policy, ic_ship).unwrap();

    let us_plant_only = Actor {
        id: "us-plant-only".into(),
        display_name: "US Plant Only".into(),
        roles: vec![Role::WarehouseOperator],
        allowed_companies: vec![CompanyCode::from("US01"), CompanyCode::from("DE01")],
        allowed_plants: vec![PlantId::from("US-01")],
    };
    let mut ic_recv = MovementRequest::sto_receive(
        "US01",
        "US-01",
        "RAW",
        "IC-PART",
        Qty::each(4),
        d(2026, 1, 12),
        "IC-STO-1",
    );
    ic_recv.partner_company = Some(CompanyCode::from("DE01"));
    ic_recv.source_plant = Some(PlantId::from("DE-01"));
    let err3 = LedgerService::post_movement(&store, &us_plant_only, &policy, ic_recv).unwrap_err();
    assert!(matches!(err3, ErpError::Unauthorized { .. }));
}

#[test]
fn rt1_p2_p1_06_cycle_count_fx_conversion_and_no_backdated_reversal() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy
        .fx_table
        .add_rate(Currency::EUR, Currency::USD, dec(120, 2), d(2026, 1, 1), "ECB")
        .unwrap();

    // 1) Foreign-currency CycleCountAdjustment (701) in EUR on USD company -> 10 * 100 EUR * 1.20 = 1200.00 USD.
    let mut cc = MovementRequest::cycle_count(
        "US01",
        "US-01",
        "RAW",
        "FX-PART",
        Qty::each(10),
        d(2026, 1, 15),
        "CC-EUR-1",
    );
    cc.unit_cost = Some(dec(10000, 2));
    cc.currency = Some(Currency::EUR);
    let res = LedgerService::post_movement(&store, &admin, &policy, cc).unwrap();
    assert_eq!(res.total_value.amount, dec(120000, 2));
    assert_eq!(res.total_value.currency, Currency::USD);

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.total_stock_value(), dec(120000, 2));

    // 2) Backdated stock reversal before original posting date MUST be rejected.
    let gr = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "REV-PART",
            Qty::each(10),
            dec(5000, 2),
            d(2026, 1, 20),
            "PO-JAN20",
        ),
    )
    .unwrap();
    let back_err = LedgerService::reverse_movement(
        &store,
        &admin,
        gr.stock_event_id,
        "backdated reversal",
        d(2026, 1, 5),
    )
    .unwrap_err();
    assert!(matches!(back_err, ErpError::Validation(_)));
}

#[test]
fn rt1_p2_p0_06_ledger_standard_cost_revaluation_keeps_matdoc_and_acdoca_reconciled() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "P-STD",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    // Receive 10 Ea @ $10.00 -> subledger = 100, GL 1300 = 100.
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "P-STD",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 10),
            "PO-STD-1",
        ),
    )
    .unwrap();

    let before = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&before);
    assert_eq!(before.total_stock_value(), dec(10000, 2));

    // Atomically revalue STD:* layers from $10.00 -> $12.00 via LedgerService::revalue_standard_cost.
    let reval = LedgerService::revalue_standard_cost(
        &store,
        &admin,
        &policy,
        StandardCostRevaluationCommand {
            company: CompanyCode::from("US01"),
            part_id: PartId::from("P-STD"),
            posting_date: d(2026, 1, 15),
            new_standard_cost: dec(1200, 2),
            reference: "MR21-2026-01".into(),
            variance_account: None,
            cost_center: None,
            wbs_id: None,
        },
    )
    .unwrap();
    assert_eq!(reval.total_value.amount, dec(2000, 2));

    let after = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let rec = after.reconcile();
    assert!(rec.is_reconciled, "reconcile failed: {rec:?}");
    assert_eq!(rec.subledger_total_value, dec(12000, 2));
    assert_eq!(rec.gl_raw_1300, dec(12000, 2));
    assert_eq!(rec.difference, Decimal::ZERO);

    // Subsequent issue of 5 Ea depletes at new $12.00 standard cost ($60.00) and stays reconciled!
    policy.register_part(PartValuationConfig::new(
        "P-STD",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1200, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));
    let issue = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "RAW",
            "P-STD",
            Qty::each(5),
            d(2026, 1, 20),
            "WO-STD-1",
        ),
    )
    .unwrap();
    assert_eq!(issue.total_value.amount, dec(6000, 2));
    let final_ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&final_ledger);
    assert_eq!(final_ledger.total_stock_value(), dec(6000, 2));
}

#[test]
fn rt1_p3_p0_03_mr21_reversal_restores_prior_standard_cost_and_blocks_post_consumption_reversal() {
    // Case A: Immediate MR21 reversal must restore valuation_method to prior StandardCost ($10.00).
    let store_a = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "STD-PART",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    let gr1 = LedgerService::post_movement(
        &store_a,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "STD-PART",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 10),
            "PO-1",
        ),
    )
    .unwrap();

    let mr21 = LedgerService::revalue_standard_cost(
        &store_a,
        &admin,
        &policy,
        StandardCostRevaluationCommand {
            company: CompanyCode::from("US01"),
            part_id: PartId::from("STD-PART"),
            posting_date: d(2026, 1, 15),
            new_standard_cost: dec(1200, 2),
            reference: "MR21-A".into(),
            variance_account: None,
            cost_center: None,
            wbs_id: None,
        },
    )
    .unwrap();

    // Cannot reverse pre-MR21 receipt while MR21 is still active (even if another receipt existed).
    let pre_err = LedgerService::reverse_movement(
        &store_a,
        &admin,
        gr1.stock_event_id,
        "attempt pre-MR21 reversal",
        d(2026, 1, 16),
    )
    .unwrap_err();
    assert!(matches!(pre_err, ErpError::Validation(_)));

    // Immediately reverse MR21 -> valuation_method must revert to StandardCost($10.00).
    LedgerService::reverse_movement(
        &store_a,
        &admin,
        mr21.stock_event_id,
        "undo MR21",
        d(2026, 1, 16),
    )
    .unwrap();

    let after_rev = StockLedger::project(&store_a, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&after_rev);
    let pos = after_rev
        .positions()
        .find(|p| p.key.part_id == PartId::from("STD-PART"))
        .unwrap();
    assert_eq!(
        pos.valuation_method,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2)
        }
    );
    assert_eq!(pos.total_value(), dec(10000, 2));

    // Issuing 5 Ea must now deplete at $10.00 = $50.00 COGS, leaving 5 Ea @ $50.00.
    let del = LedgerService::post_movement(
        &store_a,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "STD-PART",
            Qty::each(5),
            d(2026, 1, 20),
            "SO-1",
        ),
    )
    .unwrap();
    assert_eq!(del.total_value.amount, dec(5000, 2));
    let final_a = StockLedger::project(&store_a, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&final_a);
    assert_eq!(final_a.total_stock_value(), dec(5000, 2));
    assert_eq!(final_a.gl_balance(accounts::COGS), dec(5000, 2));

    // Case B: Late MR21 reversal after partial consumption must be rejected.
    let store_b = InMemoryEventStore::new();
    let gr_b1 = LedgerService::post_movement(
        &store_b,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "STD-PART",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 2, 1),
            "PO-B1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store_b,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "STD-PART",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 2, 2),
            "PO-B2",
        ),
    )
    .unwrap();
    let mr21_b = LedgerService::revalue_standard_cost(
        &store_b,
        &admin,
        &policy,
        StandardCostRevaluationCommand {
            company: CompanyCode::from("US01"),
            part_id: PartId::from("STD-PART"),
            posting_date: d(2026, 2, 5),
            new_standard_cost: dec(1200, 2),
            reference: "MR21-B".into(),
            variance_account: None,
            cost_center: None,
            wbs_id: None,
        },
    )
    .unwrap();

    // Even with 20 Ea on hand (so reversing gr_b1 leaves 10 Ea > 0), reversing gr_b1 while MR21 is active must fail!
    let pre_err_b = LedgerService::reverse_movement(
        &store_b,
        &admin,
        gr_b1.stock_event_id,
        "pre-MR21 receipt reversal",
        d(2026, 2, 6),
    )
    .unwrap_err();
    assert!(matches!(pre_err_b, ErpError::Validation(_)));

    // Issue 5 Ea at $12.00 ($60.00 COGS).
    let del_b = LedgerService::post_movement(
        &store_b,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "STD-PART",
            Qty::each(5),
            d(2026, 2, 10),
            "SO-B1",
        ),
    )
    .unwrap();
    assert_eq!(del_b.total_value.amount, dec(6000, 2));

    // Attempting to reverse MR21 after partial consumption must be rejected!
    let late_err = LedgerService::reverse_movement(
        &store_b,
        &admin,
        mr21_b.stock_event_id,
        "late MR21 reversal",
        d(2026, 2, 12),
    )
    .unwrap_err();
    assert!(matches!(late_err, ErpError::Validation(_)));

    // Reversing the delivery first (LIFO unwind) unblocks reversing MR21 cleanly.
    LedgerService::reverse_movement(
        &store_b,
        &admin,
        del_b.stock_event_id,
        "unwind delivery first",
        d(2026, 2, 12),
    )
    .unwrap();
    LedgerService::reverse_movement(
        &store_b,
        &admin,
        mr21_b.stock_event_id,
        "now unwind MR21",
        d(2026, 2, 12),
    )
    .unwrap();
    let final_b = StockLedger::project(&store_b, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&final_b);
    assert_eq!(final_b.total_stock_value(), dec(20000, 2));
}

#[test]
fn rt1_p3_p1_05_wo_gr_standard_cost_unit_cost_none_foreign_currency_does_not_multiply_by_fx() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD).with_company_currency("US01", Currency::USD);
    policy
        .fx_table
        .add_rate(Currency::EUR, Currency::USD, dec(125, 2), d(2026, 1, 1), "ECB")
        .unwrap();
    policy.register_part(PartValuationConfig::new(
        "FG-STD",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(10000, 2),
        },
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));

    // Build GoodsReceiptFromOrder with unit_cost = None and currency = Some(EUR).
    let mut req = MovementRequest::goods_receipt_from_order(
        "US01",
        "US-01",
        "FG",
        "FG-STD",
        Qty::each(1),
        dec(10000, 2),
        d(2026, 1, 15),
        "WO-FX-1",
    )
    .with_currency(Currency::EUR);
    req.unit_cost = None;

    let res = LedgerService::post_movement(&store, &admin, &policy, req).unwrap();
    assert_eq!(res.total_value.amount, dec(10000, 2));
    assert!(res.variance.is_none(), "expected zero variance, got {:?}", res.variance);

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_FG), dec(10000, 2));
    assert_eq!(ledger.gl_balance(accounts::INVENTORY_WIP), dec(-10000, 2));
    assert_eq!(ledger.gl_balance(accounts::MFG_USAGE_VARIANCE), Decimal::ZERO);
}

#[test]
fn rt1_p4_p0_03_backdated_movement_before_mr21_rejected_and_creation_order_guarded() {
    use bomcad_erp_core::{EventEnvelope, EventFilter, EventId, EventStore};
    use chrono::TimeZone;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "MR21-BACKDATE",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    // 1. Receive 10 Ea @ $10.00 on 2026-01-10 ($100 total).
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "MR21-BACKDATE",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 10),
            "PO-BD-1",
        ),
    )
    .unwrap();

    // 2. Run MR21 to $20.00 on 2026-01-20 ($200 total).
    let mr21 = LedgerService::revalue_standard_cost(
        &store,
        &admin,
        &policy,
        StandardCostRevaluationCommand {
            company: CompanyCode::from("US01"),
            part_id: PartId::from("MR21-BACKDATE"),
            posting_date: d(2026, 1, 20),
            new_standard_cost: dec(2000, 2),
            reference: "MR21-BD".into(),
            variance_account: None,
            cost_center: None,
            wbs_id: None,
        },
    )
    .unwrap();

    // 3. Attempting to post a backdated issue (2026-01-15 < 2026-01-20) must be REJECTED.
    let err = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "MR21-BACKDATE",
            Qty::each(5),
            d(2026, 1, 15),
            "SO-BACKDATE",
        ),
    )
    .unwrap_err();
    assert!(
        matches!(err, ErpError::Validation(_)),
        "backdated issue before active MR21 must be rejected, got {err:?}"
    );

    // 4. Even if a backdated event is already present in the store with occurred_at < MR21
    // (but recorded_at > MR21), validate_reversal_feasibility must STILL block MR21 reversal
    // in monotonic creation order, and after reversing it, prior_methods must restore $10.00!
    let mut del_post_mr21 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            "MR21-BACKDATE",
            Qty::each(5),
            d(2026, 1, 25),
            "SO-POST-MR21",
        ),
    )
    .unwrap();
    // Simulate a legacy/imported backdated occurred_at on the delivery in a fresh store.
    let store2 = InMemoryEventStore::new();
    let all_evs = store.query(&EventFilter::default()).unwrap();
    let backdated_ts = chrono::Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();
    let patched: Vec<EventEnvelope> = all_evs
        .into_iter()
        .map(|mut ev| {
            if ev.id == del_post_mr21.stock_event_id {
                ev.occurred_at = backdated_ts;
            }
            ev
        })
        .collect();
    store2.append(&patched).unwrap();

    let rev_err = LedgerService::reverse_movement(
        &store2,
        &admin,
        mr21.stock_event_id,
        "attempt MR21 reversal with backdated delivery",
        d(2026, 1, 26),
    )
    .unwrap_err();
    assert!(
        matches!(rev_err, ErpError::Validation(_)),
        "MR21 reversal must be blocked by subsequent creation-order event even if occurred_at is backdated"
    );

    // Reverse the delivery first, then reverse MR21 -> must restore StandardCost($10.00) and $100.00!
    let del_id = std::mem::replace(&mut del_post_mr21.stock_event_id, EventId::now());
    LedgerService::reverse_movement(&store2, &admin, del_id, "undo delivery", d(2026, 1, 26))
        .unwrap();
    LedgerService::reverse_movement(
        &store2,
        &admin,
        mr21.stock_event_id,
        "undo MR21 cleanly",
        d(2026, 1, 26),
    )
    .unwrap();

    let restored = StockLedger::project(&store2, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&restored);
    let pos = restored
        .positions()
        .find(|p| p.key.part_id == PartId::from("MR21-BACKDATE"))
        .unwrap();
    assert_eq!(pos.on_hand, Decimal::from(10));
    assert_eq!(pos.total_value(), dec(10000, 2));
    assert_eq!(
        pos.valuation_method,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2)
        }
    );
}

#[test]
fn rt1_p4_p1_05_standard_cost_policy_drift_blocked_and_post_mr21_wo_issue_zero_variance() {
    // Case A: StandardCost policy drift ($10 -> $20) without MR21 while on_hand > 0 must be rejected.
    let store_a = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy_a = LedgerPolicy::new(Currency::USD);
    policy_a.register_part(PartValuationConfig::new(
        "STD-DRIFT",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    LedgerService::post_movement(
        &store_a,
        &admin,
        &policy_a,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "STD-DRIFT",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 10),
            "PO-DRIFT-1",
        ),
    )
    .unwrap();

    // Mutate policy standard cost to $20 without calling MR21 -> receipt must fail!
    policy_a.register_part(PartValuationConfig::new(
        "STD-DRIFT",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(2000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));
    let drift_err = LedgerService::post_movement(
        &store_a,
        &admin,
        &policy_a,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "STD-DRIFT",
            Qty::each(10),
            dec(2000, 2),
            d(2026, 1, 12),
            "PO-DRIFT-2",
        ),
    )
    .unwrap_err();
    assert!(
        matches!(drift_err, ErpError::Validation(_)),
        "policy drift without MR21 must be rejected, got {drift_err:?}"
    );

    // Case B: Legitimate MR21 ($10 -> $15) followed by GoodsIssueToOrder with actual_qty == planned_qty == 10
    // must use active post-MR21 standard cost ($15) and produce ZERO 5110 variance!
    let store_b = InMemoryEventStore::new();
    let mut policy_b = LedgerPolicy::new(Currency::USD);
    policy_b.register_part(PartValuationConfig::new(
        "STD-WO",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    LedgerService::post_movement(
        &store_b,
        &admin,
        &policy_b,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "STD-WO",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 10),
            "PO-WO-1",
        ),
    )
    .unwrap();

    LedgerService::revalue_standard_cost(
        &store_b,
        &admin,
        &policy_b,
        StandardCostRevaluationCommand {
            company: CompanyCode::from("US01"),
            part_id: PartId::from("STD-WO"),
            posting_date: d(2026, 1, 15),
            new_standard_cost: dec(1500, 2),
            reference: "MR21-WO".into(),
            variance_account: None,
            cost_center: None,
            wbs_id: None,
        },
    )
    .unwrap();

    let mut issue_req = MovementRequest::goods_issue_to_order(
        "US01",
        "US-01",
        "RAW",
        "STD-WO",
        Qty::each(10),
        d(2026, 1, 20),
        "WO-STD-15",
    );
    issue_req.planned_qty = Some(Qty::each(10));
    let issue_res = LedgerService::post_movement(&store_b, &admin, &policy_b, issue_req).unwrap();
    assert_eq!(issue_res.total_value.amount, dec(15000, 2));
    assert!(
        issue_res.variance.is_none(),
        "expected zero 5110 variance when actual_qty == planned_qty after MR21, got {:?}",
        issue_res.variance
    );

    let ledger_b = StockLedger::project(&store_b, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger_b);
    assert_eq!(ledger_b.gl_balance(accounts::INVENTORY_WIP), dec(15000, 2));
    // Note: MR21 itself booked -$50.00 credit to 5110 (favorable revaluation variance); WO issue added 0.00!
    assert_eq!(ledger_b.gl_balance(accounts::MFG_USAGE_VARIANCE), dec(-5000, 2));
}

#[test]
fn rt1_p5_p1_02_mr21_updates_zero_delta_positions_and_prevents_standard_cost_deadlock() {
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");
    let part = PartId::from("PART-STD");
    let old_std = dec(10000, 3); // 10.000
    let new_std = dec(10004, 3); // 10.004

    // Case A: Mixed non-zero delta (100 EA in P1/RAW1: +$0.40) + zero-delta rounding (1 EA in P1/RAW2: $0.00).
    // Both positions MUST update valuation_method to 10.004 so subsequent receipts never deadlock!
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "PART-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: old_std,
            },
            InventoryClass::Raw,
            Currency::USD,
        ));

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "RAW1",
                "PART-STD",
                Qty::each(100),
                old_std,
                d(2026, 1, 10),
                "PO-RAW1-1",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "RAW2",
                "PART-STD",
                Qty::each(1),
                old_std,
                d(2026, 1, 10),
                "PO-RAW2-1",
            ),
        )
        .unwrap();

        let reval = LedgerService::revalue_standard_cost(
            &store,
            &admin,
            &policy,
            StandardCostRevaluationCommand {
                company: us01.clone(),
                part_id: part.clone(),
                posting_date: d(2026, 1, 15),
                new_standard_cost: new_std,
                reference: "MR21-FRAC-1".into(),
                variance_account: None,
                cost_center: None,
                wbs_id: None,
            },
        )
        .unwrap();
        assert_eq!(reval.total_value.amount, dec(40, 2));
        assert!(reval.journal_entry.is_some());

        let ledger = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&ledger);
        for loc in ["RAW1", "RAW2"] {
            let pos = ledger
                .positions()
                .find(|p| {
                    p.key.part_id == part
                        && p.key.plant == PlantId::from("P1")
                        && p.key.storage_location == StorageLocation::from(loc)
                })
                .unwrap();
            assert_eq!(
                pos.valuation_method,
                ValuationMethod::StandardCost {
                    standard_unit_cost: new_std,
                },
                "location {loc} must be updated to new standard cost 10.004"
            );
        }

        // Update policy to 10.004 and post subsequent receipts into BOTH RAW1 and RAW2 -> must succeed!
        policy.register_part(PartValuationConfig::new(
            "PART-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: new_std,
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "RAW1",
                "PART-STD",
                Qty::each(50),
                new_std,
                d(2026, 1, 20),
                "PO-RAW1-2",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "RAW2",
                "PART-STD",
                Qty::each(10),
                new_std,
                d(2026, 1, 20),
                "PO-RAW2-2",
            ),
        )
        .unwrap();

        let final_ledger = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&final_ledger);
    }

    // Case B: Pure zero-delta MR21 (only 1 EA in P1/RAW2, delta rounds to 0.00):
    // emits stock.revalued with no GL journal, updates valuation_method to 10.004, unblocks receipts,
    // and cleanly supports reversal back to 10.000!
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "PART-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: old_std,
            },
            InventoryClass::Raw,
            Currency::USD,
        ));

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "RAW2",
                "PART-STD",
                Qty::each(1),
                old_std,
                d(2026, 1, 10),
                "PO-ONLY-RAW2",
            ),
        )
        .unwrap();

        let reval = LedgerService::revalue_standard_cost(
            &store,
            &admin,
            &policy,
            StandardCostRevaluationCommand {
                company: us01.clone(),
                part_id: part.clone(),
                posting_date: d(2026, 1, 15),
                new_standard_cost: new_std,
                reference: "MR21-ZERO-DELTA".into(),
                variance_account: None,
                cost_center: None,
                wbs_id: None,
            },
        )
        .unwrap();
        assert_eq!(reval.stock_events.len(), 1);
        assert!(reval.journal_events.is_empty());
        assert!(reval.journal_entry.is_none());
        assert!(reval.variance.is_none());
        assert_eq!(reval.total_value.amount, Decimal::ZERO);

        let after_mr21 = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&after_mr21);
        let pos = after_mr21
            .positions()
            .find(|p| p.key.part_id == part)
            .unwrap();
        assert_eq!(
            pos.valuation_method,
            ValuationMethod::StandardCost {
                standard_unit_cost: new_std,
            }
        );

        // Receipt at 10.004 succeeds without deadlock.
        policy.register_part(PartValuationConfig::new(
            "PART-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: new_std,
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
        let gr2 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "RAW2",
                "PART-STD",
                Qty::each(100),
                new_std,
                d(2026, 1, 20),
                "PO-RAW2-NEWSTD",
            ),
        )
        .unwrap();
        assert_fully_reconciled(&StockLedger::project(&store, &us01).unwrap());

        // Unwind gr2 and then reverse the zero-delta MR21 -> restores valuation_method to 10.000!
        LedgerService::reverse_movement(&store, &admin, gr2.stock_event_id, "undo gr2", d(2026, 1, 21))
            .unwrap();
        LedgerService::reverse_movement(
            &store,
            &admin,
            reval.stock_event_id,
            "undo zero-delta mr21",
            d(2026, 1, 22),
        )
        .unwrap();

        let restored = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&restored);
        let pos_restored = restored
            .positions()
            .find(|p| p.key.part_id == part)
            .unwrap();
        assert_eq!(
            pos_restored.valuation_method,
            ValuationMethod::StandardCost {
                standard_unit_cost: old_std,
            }
        );
    }
}

#[test]
fn rt1_p6_p0_02_backdated_depletion_and_backdated_mr21_rejected() {
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // (2A) Backdated SalesDelivery on Jan 25 must NOT consume Feb 5's FIFO receipt into Jan.
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "PART-FIFO",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "PART-FIFO",
                Qty::each(10),
                dec(1000, 2),
                d(2026, 1, 10),
                "PO-JAN",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery(
                "US01",
                "P1",
                "MAIN",
                "PART-FIFO",
                Qty::each(10),
                d(2026, 1, 20),
                "SO-JAN",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "PART-FIFO",
                Qty::each(10),
                dec(2000, 2),
                d(2026, 2, 5),
                "PO-FEB",
            ),
        )
        .unwrap();

        let err = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery(
                "US01",
                "P1",
                "MAIN",
                "PART-FIFO",
                Qty::each(5),
                d(2026, 1, 25),
                "SO-BACKDATED",
            ),
        )
        .unwrap_err();
        assert!(
            matches!(err, ErpError::Validation(_)),
            "backdated SalesDelivery before Feb 5 GR must be rejected, got {err:?}"
        );

        let ledger = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&ledger);
        assert_eq!(ledger.part_summary(&PartId::new("PART-FIFO")).total_on_hand, dec(10, 0));
        assert_eq!(ledger.gl_balance(accounts::INVENTORY_RAW), dec(20000, 2));
    }

    // (2B) Backdated MR21 on Jan 20 must NOT revalue Feb 5's receipt into January.
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "PART-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec(1000, 2),
            },
            InventoryClass::Raw,
            Currency::USD,
        ));

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "PART-STD",
                Qty::each(10),
                dec(1000, 2),
                d(2026, 1, 10),
                "PO-JAN-STD",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "PART-STD",
                Qty::each(90),
                dec(1000, 2),
                d(2026, 2, 5),
                "PO-FEB-STD",
            ),
        )
        .unwrap();

        let err = LedgerService::revalue_standard_cost(
            &store,
            &admin,
            &policy,
            StandardCostRevaluationCommand {
                company: us01.clone(),
                part_id: PartId::new("PART-STD"),
                posting_date: d(2026, 1, 20),
                new_standard_cost: dec(500, 2),
                reference: "MR21-BACKDATED".into(),
                variance_account: None,
                cost_center: None,
                wbs_id: None,
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, ErpError::Validation(_)),
            "backdated MR21 before Feb 5 GR must be rejected, got {err:?}"
        );

        // Posting MR21 on Feb 5 (on or after latest movement) succeeds and reconciles cleanly.
        LedgerService::revalue_standard_cost(
            &store,
            &admin,
            &policy,
            StandardCostRevaluationCommand {
                company: us01.clone(),
                part_id: PartId::new("PART-STD"),
                posting_date: d(2026, 2, 5),
                new_standard_cost: dec(500, 2),
                reference: "MR21-FEB5".into(),
                variance_account: None,
                cost_center: None,
                wbs_id: None,
            },
        )
        .unwrap();
        let ledger = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&ledger);
        assert_eq!(ledger.gl_balance(accounts::INVENTORY_RAW), dec(50000, 2));
    }
}

#[test]
fn rt1_p6_p0_03_reverse_261_after_101_wo_and_601_rejected_wip_non_negative() {
    use bomcad_erp_core::{EventEnvelope, EventStore};

    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::new("US01");

    // Case 1: Reversing 261 after 101-WO completion and 601 sale must be rejected (WIP would go -1000).
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "RAW-A",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));
        policy.register_part(PartValuationConfig::new(
            "FG-A",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            Currency::USD,
        ));

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "RAW-A",
                Qty::each(10),
                dec(10000, 2),
                d(2026, 1, 5),
                "PO-RAW",
            ),
        )
        .unwrap();
        let gi261 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "P1",
                "MAIN",
                "RAW-A",
                Qty::each(10),
                d(2026, 1, 10),
                "WO-1",
            ),
        )
        .unwrap();
        let gr101 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_from_order(
                "US01",
                "P1",
                "MAIN",
                "FG-A",
                Qty::each(1),
                dec(100000, 2),
                d(2026, 1, 12),
                "WO-1",
            ),
        )
        .unwrap();
        let sd601 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery(
                "US01",
                "P1",
                "MAIN",
                "FG-A",
                Qty::each(1),
                d(2026, 1, 15),
                "SO-1",
            ),
        )
        .unwrap();

        let err = LedgerService::reverse_movement(
            &store,
            &admin,
            gi261.stock_event_id,
            "attempt illegal 261 reversal",
            d(2026, 1, 20),
        )
        .unwrap_err();
        assert!(
            matches!(err, ErpError::Validation(_)),
            "reversing 261 after 101-WO completion must be rejected, got {err:?}"
        );

        let ledger = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&ledger);
        assert_eq!(ledger.wip_balance_for_order("WO-1"), Decimal::ZERO);
        assert_eq!(ledger.gl_balance(accounts::INVENTORY_WIP), Decimal::ZERO);

        // Properly reversing downstream 601 -> 101-WO first unblocks reversing 261.
        LedgerService::reverse_movement(&store, &admin, sd601.stock_event_id, "rev 601", d(2026, 1, 21))
            .unwrap();
        LedgerService::reverse_movement(&store, &admin, gr101.stock_event_id, "rev 101", d(2026, 1, 22))
            .unwrap();
        LedgerService::reverse_movement(&store, &admin, gi261.stock_event_id, "rev 261", d(2026, 1, 23))
            .unwrap();
        let after = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&after);
        assert_eq!(after.wip_balance_for_order("WO-1"), Decimal::ZERO);
        assert_eq!(after.gl_balance(accounts::INVENTORY_RAW), dec(100000, 2));
    }

    // Case 2: Timeline WIP check + sticky PeriodStatus::Closed in ledger.
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "RAW-B",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));
        policy.register_part(PartValuationConfig::new(
            "FG-B",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            Currency::USD,
        ));

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "RAW-B",
                Qty::each(20),
                dec(10000, 2),
                d(2026, 1, 5),
                "PO-RAW-B",
            ),
        )
        .unwrap();
        let gi1 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "P1",
                "MAIN",
                "RAW-B",
                Qty::each(10),
                d(2026, 1, 10),
                "WO-2",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_from_order(
                "US01",
                "P1",
                "MAIN",
                "FG-B",
                Qty::each(1),
                dec(100000, 2),
                d(2026, 1, 12),
                "WO-2",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "P1",
                "MAIN",
                "RAW-B",
                Qty::each(10),
                d(2026, 1, 15),
                "WO-2",
            ),
        )
        .unwrap();

        // Cumulative WIP is +1000, but reversing gi1 on Jan 11 would leave WIP = -1000 on Jan 12..14!
        let err = LedgerService::reverse_movement(
            &store,
            &admin,
            gi1.stock_event_id,
            "backdated rev before 101-WO",
            d(2026, 1, 11),
        )
        .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        // Reversing gi1 on Jan 15 keeps WIP >= 0 at every date.
        LedgerService::reverse_movement(
            &store,
            &admin,
            gi1.stock_event_id,
            "rev on Jan 15",
            d(2026, 1, 15),
        )
        .unwrap();

        // Sticky PeriodStatus::Closed: raw period.opened after period.closed cannot unlock stock posting.
        store
            .append(&[
                EventEnvelope::new(
                    us01.clone(),
                    None,
                    "admin",
                    "test",
                    "period",
                    "2026-01",
                    "period.closed",
                    serde_json::json!({}),
                ),
                EventEnvelope::new(
                    us01.clone(),
                    None,
                    "rogue",
                    "test",
                    "period",
                    "2026-01",
                    "period.opened",
                    serde_json::json!({}),
                ),
            ])
            .unwrap();
        let closed_err = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "RAW-B",
                Qty::each(1),
                dec(10000, 2),
                d(2026, 1, 20),
                "PO-CLOSED",
            ),
        )
        .unwrap_err();
        assert!(matches!(closed_err, ErpError::ClosedPeriod { .. }));
    }
}

#[test]
fn rt1_p7_p0_02_temporal_reversal_paradox_blocked_for_stock_mr21_reservations_and_serials() {
    use bomcad_erp_core::{EventFilter, EventStore, JournalEntry};

    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");

    let project_as_of = |store: &InMemoryEventStore, as_of: NaiveDate| -> StockLedger {
        let all = store
            .query(&EventFilter {
                company: Some(us01.clone()),
                ..Default::default()
            })
            .unwrap();
        let filtered: Vec<_> = all
            .into_iter()
            .filter(|ev| {
                if ev.aggregate_type == "stock" {
                    serde_json::from_value::<StockEventPayload>(ev.payload.clone())
                        .map(|p| p.posting_date <= as_of)
                        .unwrap_or(false)
                } else if ev.aggregate_type == "journal" {
                    serde_json::from_value::<JournalEntry>(ev.payload.clone())
                        .map(|je| je.posting_date <= as_of)
                        .unwrap_or(false)
                } else {
                    false
                }
            })
            .collect();
        StockLedger::project_events(&us01, &filtered).unwrap()
    };

    // Case A: GR-1 (Jan 10) -> SD-1 (Jan 15) -> REV-SD-1 (Feb 10) -> REV-GR-1 on Jan 20 MUST FAIL.
    {
        let store = InMemoryEventStore::new();
        let policy = LedgerPolicy::new(Currency::USD);
        let gr1 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "PART-A",
                Qty::each(10),
                dec(10000, 2),
                d(2026, 1, 10),
                "GR-1",
            ),
        )
        .unwrap();
        let sd1 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery(
                "US01",
                "P1",
                "MAIN",
                "PART-A",
                Qty::each(10),
                d(2026, 1, 15),
                "SD-1",
            ),
        )
        .unwrap();
        LedgerService::reverse_movement(
            &store,
            &admin,
            sd1.stock_event_id,
            "return",
            d(2026, 2, 10),
        )
        .unwrap();

        let err = LedgerService::reverse_movement(
            &store,
            &admin,
            gr1.stock_event_id,
            "backdated GR undo",
            d(2026, 1, 20),
        )
        .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        // Period-end Jan 31 GL 1300 and stock must remain >= 0 (exact 0).
        let jan31 = project_as_of(&store, d(2026, 1, 31));
        assert_fully_reconciled(&jan31);
        assert_eq!(jan31.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        let key = StockKey::new("US01", "P1", "MAIN", "PART-A", StockBucket::Unrestricted, None, None);
        assert_eq!(jan31.on_hand(&key), Decimal::ZERO);

        // Reversing GR-1 on Feb 10 (when SD-1 reversal takes effect) succeeds cleanly.
        LedgerService::reverse_movement(
            &store,
            &admin,
            gr1.stock_event_id,
            "valid Feb 10 GR undo",
            d(2026, 2, 10),
        )
        .unwrap();
        assert_fully_reconciled(&StockLedger::project(&store, &us01).unwrap());
    }

    // Case B: MR21 StandardCostRevaluation temporal reversal paradox.
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "STD-P7",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec(1000, 2),
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "STD-P7",
                Qty::each(10),
                dec(1000, 2),
                d(2026, 1, 10),
                "GR-STD-1",
            ),
        )
        .unwrap();
        let mr21 = LedgerService::revalue_standard_cost(
            &store,
            &admin,
            &policy,
            StandardCostRevaluationCommand {
                company: us01.clone(),
                part_id: PartId::from("STD-P7"),
                posting_date: d(2026, 1, 15),
                new_standard_cost: dec(2000, 2),
                reference: "MR21-P7".into(),
                variance_account: None,
                cost_center: None,
                wbs_id: None,
            },
        )
        .unwrap();
        policy.register_part(PartValuationConfig::new(
            "STD-P7",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec(2000, 2),
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
        let sd1 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::sales_delivery(
                "US01",
                "P1",
                "MAIN",
                "STD-P7",
                Qty::each(10),
                d(2026, 1, 20),
                "SD-STD-1",
            ),
        )
        .unwrap();
        LedgerService::reverse_movement(
            &store,
            &admin,
            sd1.stock_event_id,
            "return",
            d(2026, 2, 10),
        )
        .unwrap();

        let err = LedgerService::reverse_movement(
            &store,
            &admin,
            mr21.stock_event_id,
            "backdated MR21 undo",
            d(2026, 1, 25),
        )
        .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));

        let jan31 = project_as_of(&store, d(2026, 1, 31));
        assert_fully_reconciled(&jan31);
        assert_eq!(jan31.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        let key = StockKey::new("US01", "P1", "MAIN", "STD-P7", StockBucket::Unrestricted, None, None);
        assert_eq!(jan31.on_hand(&key), Decimal::ZERO);
    }

    // Case C: Reservation temporal paradox (GR -> Reserve Jan 15 -> Unreserve Feb 10 -> GR undo Jan 20 MUST FAIL).
    {
        let store = InMemoryEventStore::new();
        let policy = LedgerPolicy::new(Currency::USD);
        let gr1 = LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "PART-RES",
                Qty::each(10),
                dec(5000, 2),
                d(2026, 1, 10),
                "GR-RES",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::reserve(
                "US01",
                "P1",
                "MAIN",
                "PART-RES",
                Qty::each(10),
                d(2026, 1, 15),
                "SO-RES",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::unreserve(
                "US01",
                "P1",
                "MAIN",
                "PART-RES",
                Qty::each(10),
                d(2026, 2, 10),
                "SO-RES",
            ),
        )
        .unwrap();

        let err = LedgerService::reverse_movement(
            &store,
            &admin,
            gr1.stock_event_id,
            "backdated GR undo while reserved",
            d(2026, 1, 20),
        )
        .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));
    }

    // Case D: Serialized temporal paradox (GR SN-1 P1 Jan 10 -> SD Jan 15 -> GR SN-1 P2 Jan 20 -> SD Jan 30 -> undo SD Jan 18 MUST FAIL).
    {
        let store = InMemoryEventStore::new();
        let policy = LedgerPolicy::new(Currency::USD);
        let sn = SerialNo::new("SN-TEMPORAL-1");
        let mut gr1 = MovementRequest::goods_receipt_po(
            "US01",
            "P1",
            "MAIN",
            "PART-SN",
            Qty::each(1),
            dec(10000, 2),
            d(2026, 1, 10),
            "GR-SN-1",
        );
        gr1.serial_no = Some(sn.clone());
        LedgerService::post_movement(&store, &admin, &policy, gr1).unwrap();

        let mut sd1 = MovementRequest::sales_delivery(
            "US01",
            "P1",
            "MAIN",
            "PART-SN",
            Qty::each(1),
            d(2026, 1, 15),
            "SD-SN-1",
        );
        sd1.serial_no = Some(sn.clone());
        let sd1_res = LedgerService::post_movement(&store, &admin, &policy, sd1).unwrap();

        let mut gr2 = MovementRequest::goods_receipt_po(
            "US01",
            "P2",
            "MAIN",
            "PART-SN",
            Qty::each(1),
            dec(10000, 2),
            d(2026, 1, 20),
            "GR-SN-2",
        );
        gr2.serial_no = Some(sn.clone());
        LedgerService::post_movement(&store, &admin, &policy, gr2).unwrap();

        let mut sd2 = MovementRequest::sales_delivery(
            "US01",
            "P2",
            "MAIN",
            "PART-SN",
            Qty::each(1),
            d(2026, 2, 10),
            "SD-SN-2",
        );
        sd2.serial_no = Some(sn.clone());
        LedgerService::post_movement(&store, &admin, &policy, sd2).unwrap();

        // At HEAD serial total is 0, but reversing sd1 on Jan 18 would cause SN-1 qty == 2 on Jan 20..Feb 9!
        let err = LedgerService::reverse_movement(
            &store,
            &admin,
            sd1_res.stock_event_id,
            "duplicate serial timeline",
            d(2026, 1, 18),
        )
        .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));
    }
}

#[test]
fn rt1_p7_p1_02_unchecked_decimal_overflow_returns_validation_error_never_panics() {
    let admin = Actor::system_admin("admin");
    let big = Decimal::from(1_000_000_000_000_000i64); // 1e15; big * big = 1e30 > Decimal::MAX

    // 1. GoodsReceiptPo qty * unit_cost overflow
    {
        let store = InMemoryEventStore::new();
        let policy = LedgerPolicy::new(Currency::USD);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LedgerService::post_movement(
                &store,
                &admin,
                &policy,
                MovementRequest::goods_receipt_po(
                    "US01",
                    "P1",
                    "MAIN",
                    "PART-OVF-1",
                    Qty::each(1_000_000_000_000_000i64),
                    big,
                    d(2026, 1, 10),
                    "PO-OVF-1",
                ),
            )
        }));
        assert!(res.is_ok(), "GoodsReceiptPo overflow must not panic");
        assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));
    }

    // 2. Foreign-currency GoodsReceiptPo fx_rate overflow
    {
        let store = InMemoryEventStore::new();
        let policy = LedgerPolicy::new(Currency::USD);
        let mut req = MovementRequest::goods_receipt_po(
            "US01",
            "P1",
            "MAIN",
            "PART-OVF-FX",
            Qty::each(1_000_000_000i64),
            Decimal::from(1_000_000_000i64),
            d(2026, 1, 10),
            "PO-OVF-FX",
        );
        req.currency = Some(Currency::EUR);
        req.fx_rate = Some(big);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LedgerService::post_movement(&store, &admin, &policy, req)
        }));
        assert!(res.is_ok(), "FX receipt overflow must not panic");
        assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));
    }

    // 3. StandardCost GoodsReceiptPo and GoodsReceiptFromOrder overflow
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "STD-OVF",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: big,
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
        let res1 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LedgerService::post_movement(
                &store,
                &admin,
                &policy,
                MovementRequest::goods_receipt_po(
                    "US01",
                    "P1",
                    "MAIN",
                    "STD-OVF",
                    Qty::each(1_000_000_000_000_000i64),
                    Decimal::ONE,
                    d(2026, 1, 10),
                    "PO-STD-OVF",
                ),
            )
        }));
        assert!(res1.is_ok(), "StandardCost PO receipt overflow must not panic");
        assert!(matches!(res1.unwrap(), Err(ErpError::Validation(_))));

        let mut wo_gr = MovementRequest::goods_receipt_from_order(
            "US01",
            "P1",
            "MAIN",
            "STD-OVF",
            Qty::each(1_000_000_000_000_000i64),
            Decimal::ONE,
            d(2026, 1, 10),
            "WO-OVF",
        );
        wo_gr.unit_cost = None;
        let res2 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LedgerService::post_movement(&store, &admin, &policy, wo_gr)
        }));
        assert!(res2.is_ok(), "GoodsReceiptFromOrder StandardCost overflow must not panic");
        assert!(matches!(res2.unwrap(), Err(ErpError::Validation(_))));
    }

    // 4. FIFO proportional depletion & GoodsIssueToOrder planned_qty overflow
    {
        let store = InMemoryEventStore::new();
        let policy = LedgerPolicy::new(Currency::USD);
        // Receipt 1e14 @ 1e8 = 1e22 (fits easily inside Decimal::MAX ~ 7.9e28)
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P1",
                "MAIN",
                "PART-DEP-OVF",
                Qty::each(100_000_000_000_000i64),
                Decimal::from(1_000_000_000i64),
                d(2026, 1, 10),
                "GR-BIG",
            ),
        )
        .unwrap();

        // Partial depletion of 5e13: remaining_value (1e25 cents) * take (5e13) = 5e38 > u128::MAX.
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LedgerService::post_movement(
                &store,
                &admin,
                &policy,
                MovementRequest::sales_delivery(
                    "US01",
                    "P1",
                    "MAIN",
                    "PART-DEP-OVF",
                    Qty::each(50_000_000_000_000i64),
                    d(2026, 1, 12),
                    "SD-BIG",
                ),
            )
        }));
        assert!(res.is_ok(), "FIFO proportional depletion overflow must not panic");
        assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));

        // Full issue with huge planned_qty overflowing dep.total_value * planned_qty
        let mut gi = MovementRequest::goods_issue_to_order(
            "US01",
            "P1",
            "MAIN",
            "PART-DEP-OVF",
            Qty::each(100_000_000_000_000i64),
            d(2026, 1, 12),
            "WO-BIG",
        );
        gi.planned_qty = Some(Qty::each(100_000_000_000_000i64));
        let res_gi = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LedgerService::post_movement(&store, &admin, &policy, gi)
        }));
        assert!(res_gi.is_ok(), "GoodsIssueToOrder planned_qty overflow must not panic");
        assert!(matches!(res_gi.unwrap(), Err(ErpError::Validation(_))));
    }

    // 5. Intercompany STO receive overflow
    {
        let store = InMemoryEventStore::new();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_company_currency("US01", Currency::USD);
        policy.register_company_currency("DE01", Currency::EUR);
        policy
            .fx_table
            .add_rate(Currency::USD, Currency::EUR, dec(90, 2), d(2026, 1, 1), "test")
            .unwrap();
        policy
            .fx_table
            .add_rate(Currency::EUR, Currency::USD, dec(110, 2), d(2026, 1, 1), "test")
            .unwrap();

        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "DE01",
                "P-DE",
                "MAIN",
                "STO-OVF",
                Qty::each(1_000_000_000_000_000i64),
                Decimal::ONE,
                d(2026, 1, 10),
                "GR-DE",
            ),
        )
        .unwrap();
        let mut ship = MovementRequest::sto_ship(
            "DE01",
            "P-DE",
            "MAIN",
            "P-US",
            "MAIN",
            "STO-OVF",
            Qty::each(1_000_000_000_000_000i64),
            d(2026, 1, 11),
            "STO-1",
        );
        ship.partner_company = Some(CompanyCode::from("US01"));
        LedgerService::post_movement(&store, &admin, &policy, ship).unwrap();

        let mut recv = MovementRequest::sto_receive(
            "US01",
            "P-US",
            "MAIN",
            "STO-OVF",
            Qty::each(1_000_000_000_000_000i64),
            d(2026, 1, 12),
            "STO-1",
        );
        recv.source_plant = Some(PlantId::from("P-DE"));
        recv.source_storage_location = Some(StorageLocation::from("MAIN"));
        recv.partner_company = Some(CompanyCode::from("DE01"));
        recv.unit_cost = Some(big);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LedgerService::post_movement(&store, &admin, &policy, recv)
        }));
        assert!(res.is_ok(), "Intercompany STO receive overflow must not panic");
        assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));
    }
}

#[test]
fn rt1_p0_04_intercompany_sto_receive_converts_sender_base_unit_m_to_mm_and_kg_to_g() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");
    let de01 = CompanyCode::from("DE01");

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR);
    policy
        .fx_table
        .add_rate(Currency::USD, Currency::EUR, dec(90, 2), d(2026, 1, 1), "ECB")
        .unwrap();
    policy
        .fx_table
        .add_rate(Currency::EUR, Currency::USD, dec(110, 2), d(2026, 1, 1), "ECB")
        .unwrap();

    // Direction 1: US01 stocks CABLE-01 in meters (m); DE01 stocks CABLE-01 in millimeters (mm).
    policy.register_company_part(
        "US01",
        PartValuationConfig::new(
            "CABLE-01",
            Unit::M,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ),
    );
    policy.register_company_part(
        "DE01",
        PartValuationConfig::new(
            "CABLE-01",
            Unit::Mm,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::EUR,
        ),
    );

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "CABLE-01",
            Qty::new(dec(5, 0), Unit::M),
            dec(1000, 2),
            d(2026, 1, 5),
            "PO-CABLE-1",
        ),
    )
    .unwrap();

    let mut ship1 = MovementRequest::sto_ship(
        "US01",
        "US-01",
        "RAW",
        "US-01",
        "RAW",
        "CABLE-01",
        Qty::new(dec(2, 0), Unit::M),
        d(2026, 1, 6),
        "STO-M-MM-1",
    );
    ship1.partner_company = Some(de01.clone());
    LedgerService::post_movement(&store, &admin, &policy, ship1).unwrap();

    let mut recv1 = MovementRequest::sto_receive(
        "DE01",
        "DE-01",
        "RAW",
        "CABLE-01",
        Qty::new(dec(2000, 0), Unit::Mm),
        d(2026, 1, 7),
        "STO-M-MM-1",
    );
    recv1.source_plant = Some(PlantId::from("US-01"));
    recv1.source_storage_location = Some(StorageLocation::from("RAW"));
    recv1.partner_company = Some(us01.clone());
    LedgerService::post_movement(&store, &admin, &policy, recv1).unwrap();

    let us_after_1 = StockLedger::project(&store, &us01).unwrap();
    let de_after_1 = StockLedger::project(&store, &de01).unwrap();
    assert_fully_reconciled(&us_after_1);
    assert_fully_reconciled(&de_after_1);
    assert_eq!(us_after_1.part_summary(&PartId::from("CABLE-01")).in_transit, Decimal::ZERO);
    assert_eq!(us_after_1.part_summary(&PartId::from("CABLE-01")).unrestricted, dec(3, 0));
    assert_eq!(de_after_1.part_summary(&PartId::from("CABLE-01")).unrestricted, dec(2000, 0));
    assert_eq!(us_after_1.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT), Decimal::ZERO);

    // Direction 2 (reverse): DE01 stocks RESIN-01 in grams (g); US01 stocks RESIN-01 in kilograms (kg).
    policy.register_company_part(
        "DE01",
        PartValuationConfig::new(
            "RESIN-01",
            Unit::G,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::EUR,
        ),
    );
    policy.register_company_part(
        "US01",
        PartValuationConfig::new(
            "RESIN-01",
            Unit::Kg,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ),
    );

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "DE01",
            "DE-01",
            "RAW",
            "RESIN-01",
            Qty::new(dec(5000, 0), Unit::G),
            dec(2, 2), // €0.02/g = €100.00
            d(2026, 1, 8),
            "PO-RESIN-1",
        ),
    )
    .unwrap();

    let mut ship2 = MovementRequest::sto_ship(
        "DE01",
        "DE-01",
        "RAW",
        "DE-01",
        "RAW",
        "RESIN-01",
        Qty::new(dec(2000, 0), Unit::G),
        d(2026, 1, 9),
        "STO-G-KG-1",
    );
    ship2.partner_company = Some(us01.clone());
    LedgerService::post_movement(&store, &admin, &policy, ship2).unwrap();

    let mut recv2 = MovementRequest::sto_receive(
        "US01",
        "US-01",
        "RAW",
        "RESIN-01",
        Qty::new(dec(2, 0), Unit::Kg),
        d(2026, 1, 10),
        "STO-G-KG-1",
    );
    recv2.source_plant = Some(PlantId::from("DE-01"));
    recv2.source_storage_location = Some(StorageLocation::from("RAW"));
    recv2.partner_company = Some(de01.clone());
    LedgerService::post_movement(&store, &admin, &policy, recv2).unwrap();

    let us_after_2 = StockLedger::project(&store, &us01).unwrap();
    let de_after_2 = StockLedger::project(&store, &de01).unwrap();
    assert_fully_reconciled(&us_after_2);
    assert_fully_reconciled(&de_after_2);
    assert_eq!(de_after_2.part_summary(&PartId::from("RESIN-01")).in_transit, Decimal::ZERO);
    assert_eq!(de_after_2.part_summary(&PartId::from("RESIN-01")).unrestricted, dec(3000, 0));
    assert_eq!(us_after_2.part_summary(&PartId::from("RESIN-01")).unrestricted, dec(2, 0));
    assert_eq!(de_after_2.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT), Decimal::ZERO);
}

#[test]
fn rt1_p1_04_mr21_rejects_inventory_control_accounts_as_variance_account() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "MR21-CTRL",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1000, 2),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "MR21-CTRL",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 5),
            "PO-MR21-CTRL",
        ),
    )
    .unwrap();

    for ctrl_acct in [
        accounts::INVENTORY_RAW,
        accounts::INVENTORY_WIP,
        accounts::INVENTORY_FG,
        accounts::INVENTORY_Q_STOCK,
        accounts::INVENTORY_QUARANTINE,
        accounts::INTERCOMPANY_IN_TRANSIT,
    ] {
        let err = LedgerService::revalue_standard_cost(
            &store,
            &admin,
            &policy,
            StandardCostRevaluationCommand {
                company: CompanyCode::from("US01"),
                part_id: PartId::from("MR21-CTRL"),
                posting_date: d(2026, 1, 10),
                new_standard_cost: dec(1200, 2),
                reference: format!("MR21-BAD-{ctrl_acct}"),
                variance_account: Some(AccountCode::from(ctrl_acct)),
                cost_center: None,
                wbs_id: None,
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, ErpError::Validation(_)),
            "MR21 must reject inventory control account '{ctrl_acct}' as variance_account, got {err:?}"
        );
    }

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);
    assert_eq!(ledger.total_stock_value(), dec(10000, 2));
}

#[test]
fn rt1_p1_05_part_config_for_never_copies_standard_cost_across_currencies() {
    let part = PartId::from("STD-XCCY");
    let us01 = CompanyCode::from("US01");
    let jp01 = CompanyCode::from("JP01");
    let mx01 = CompanyCode::from("MX01");

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("JP01", Currency::JPY)
        .with_company_currency("MX01", Currency::MXN)
        .with_part(PartValuationConfig::new(
            part.clone(),
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec(10000, 2), // $100.00 USD
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
    policy
        .fx_table
        .add_rate(Currency::USD, Currency::MXN, dec(1850, 2), d(2026, 1, 1), "BANXICO")
        .unwrap();

    // Same currency (US01 USD) preserves exact $100.00 StandardCost
    let us_cfg = policy.part_config_for(&us01, &part);
    assert_eq!(
        us_cfg.valuation_method,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(10000, 2),
        }
    );

    // Different currency with FX rate (MX01 MXN) converts via FX ($100 * 18.50 = 1850 MXN)
    let mx_cfg = policy.part_config_for(&mx01, &part);
    assert_eq!(mx_cfg.currency, Currency::MXN);
    assert_eq!(
        mx_cfg.valuation_method,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1850, 0),
        }
    );

    // Different currency WITHOUT FX rate (JP01 JPY) falls back to Fifo (never copies 100 USD as 100 JPY!)
    let jp_cfg = policy.part_config_for(&jp01, &part);
    assert_eq!(jp_cfg.currency, Currency::JPY);
    assert_eq!(jp_cfg.valuation_method, ValuationMethod::Fifo);
}

#[test]
fn rt1_p1_06_per_layer_inventory_class_survives_old_raw_reversal_without_reclassifying_fg() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");

    let raw_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "MIX-CLS",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));
    let fg_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "MIX-CLS",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            Currency::USD,
        ));

    // 1. Receive 10 Ea Raw ($100 in 1300), then fully issue 10 Ea to WO-MIX (drains stock to 0).
    let raw_gr = LedgerService::post_movement(
        &store,
        &admin,
        &raw_policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            "MIX-CLS",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 5),
            "PO-RAW-MIX",
        ),
    )
    .unwrap();
    let raw_issue = LedgerService::post_movement(
        &store,
        &admin,
        &raw_policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "MAIN",
            "MIX-CLS",
            Qty::each(10),
            d(2026, 1, 6),
            "WO-MIX",
        ),
    )
    .unwrap();

    // 2. Receive 5 Ea FinishedGoods ($150 in 1320) into the SAME StockKey.
    LedgerService::post_movement(
        &store,
        &admin,
        &fg_policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            "MIX-CLS",
            Qty::each(5),
            dec(3000, 2),
            d(2026, 1, 7),
            "PO-FG-MIX",
        ),
    )
    .unwrap();

    // 3. Reverse the old Raw issue -> restores 10 Ea Raw ($100 in 1300) alongside 5 Ea FG ($150 in 1320).
    LedgerService::reverse_movement(
        &store,
        &admin,
        raw_issue.stock_event_id,
        "undo old raw issue",
        d(2026, 1, 8),
    )
    .unwrap();

    let mid = StockLedger::project(&store, &us01).unwrap();
    let mid_rec = mid.reconcile();
    assert!(
        mid_rec.is_reconciled,
        "mixed Raw (1300) + FG (1320) layers must reconcile per-account: {mid_rec:?}"
    );
    assert_eq!(mid_rec.gl_raw_1300, dec(10000, 2));
    assert_eq!(mid_rec.gl_fg_1320, dec(15000, 2));

    // 4. Now reverse the old Raw receipt -> removes Raw layer without reclassifying newer FG layer!
    LedgerService::reverse_movement(
        &store,
        &admin,
        raw_gr.stock_event_id,
        "undo old raw receipt",
        d(2026, 1, 9),
    )
    .unwrap();

    let after = StockLedger::project(&store, &us01).unwrap();
    let after_rec = after.reconcile();
    assert!(
        after_rec.is_reconciled,
        "reversing old Raw movement must never reclassify newer FG layer: {after_rec:?}"
    );
    assert_eq!(after_rec.gl_raw_1300, Decimal::ZERO);
    assert_eq!(after_rec.gl_fg_1320, dec(15000, 2));
}

#[test]
fn rt1_p1_02_prepare_sto_rescue_batch_is_single_transaction_atomic() {
    use bomcad_erp_core::EventStore;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");
    let de01 = CompanyCode::from("DE01");

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR);
    policy
        .fx_table
        .add_rate(Currency::USD, Currency::EUR, dec(90, 2), d(2026, 1, 1), "ECB")
        .unwrap();
    policy
        .fx_table
        .add_rate(Currency::EUR, Currency::USD, dec(110, 2), d(2026, 1, 1), "ECB")
        .unwrap();

    // Seed two distinct lots in US01 so rescue spans 2 slices (4 movements total).
    for (lot, qty) in [("LOT-A", 3), ("LOT-B", 4)] {
        let mut gr = MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG",
            "RESCUE-PART",
            Qty::each(qty),
            dec(5000, 2),
            d(2026, 1, 5),
            format!("PO-{lot}"),
        );
        gr.lot_id = Some(LotId::from(lot));
        LedgerService::post_movement(&store, &admin, &policy, gr).unwrap();
    }

    let mut pairs = Vec::new();
    for (lot, qty) in [("LOT-A", 3), ("LOT-B", 2)] {
        let mut ship = MovementRequest::sto_ship(
            "US01",
            "US-01",
            "FG",
            "US-01",
            "FG",
            "RESCUE-PART",
            Qty::each(qty),
            d(2026, 1, 10),
            "STO-ATOMIC-1",
        );
        ship.lot_id = Some(LotId::from(lot));
        ship.partner_company = Some(de01.clone());

        let mut recv = MovementRequest::sto_receive(
            "DE01",
            "DE-01",
            "FG",
            "RESCUE-PART",
            Qty::each(qty),
            d(2026, 1, 10),
            "STO-ATOMIC-1",
        );
        recv.source_plant = Some(PlantId::from("US-01"));
        recv.source_storage_location = Some(StorageLocation::from("FG"));
        recv.lot_id = Some(LotId::from(lot));
        recv.partner_company = Some(us01.clone());
        pairs.push((ship, recv));
    }

    let prepared = LedgerService::prepare_sto_rescue_batch(&store, &admin, &policy, pairs).unwrap();
    assert_eq!(prepared.ship_event_ids.len(), 2);
    assert_eq!(prepared.receive_event_ids.len(), 2);

    // Stale expected_version aborts the ENTIRE batch with ZERO 1390 InTransit stranded!
    let conflict = store
        .append_expected_all(
            &[("stock", prepared.stock_aggregate_id.as_str(), prepared.stock_expected_version + 1)],
            &prepared.events,
        )
        .unwrap_err();
    assert!(matches!(conflict, ErpError::ConcurrencyConflict { .. }));
    assert_eq!(
        StockLedger::project(&store, &us01)
            .unwrap()
            .gl_balance(accounts::INTERCOMPANY_IN_TRANSIT),
        Decimal::ZERO
    );

    // Single atomic commit succeeds with exact 0.00 GL reconciliation across both entities!
    store
        .append_expected_all(
            &[("stock", prepared.stock_aggregate_id.as_str(), prepared.stock_expected_version)],
            &prepared.events,
        )
        .unwrap();

    let us_after = StockLedger::project(&store, &us01).unwrap();
    let de_after = StockLedger::project(&store, &de01).unwrap();
    assert_fully_reconciled(&us_after);
    assert_fully_reconciled(&de_after);
    assert_eq!(us_after.gl_balance(accounts::INTERCOMPANY_IN_TRANSIT), Decimal::ZERO);
    assert_eq!(us_after.part_summary(&PartId::from("RESCUE-PART")).unrestricted, dec(2, 0));
    assert_eq!(de_after.part_summary(&PartId::from("RESCUE-PART")).unrestricted, dec(5, 0));
}

#[test]
fn rt1_p0_02_path_a_reversal_rejects_valuation_method_switch_and_drifted_standard_cost() {
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");

    // (a) Fifo -> drain -> switch to MovingAverage -> reverse old Fifo issue MUST fail closed!
    let store_fam = InMemoryEventStore::new();
    let fifo_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "SW-FAM",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));
    let ma_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "SW-FAM",
            Unit::Ea,
            ValuationMethod::MovingAverage,
            InventoryClass::Raw,
            Currency::USD,
        ));
    LedgerService::post_movement(
        &store_fam,
        &admin,
        &fifo_policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            "SW-FAM",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 5),
            "PO-FIFO-1",
        ),
    )
    .unwrap();
    let fifo_issue = LedgerService::post_movement(
        &store_fam,
        &admin,
        &fifo_policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "MAIN",
            "SW-FAM",
            Qty::each(10),
            d(2026, 1, 6),
            "WO-FIFO-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store_fam,
        &admin,
        &ma_policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            "SW-FAM",
            Qty::each(5),
            dec(3000, 2),
            d(2026, 1, 7),
            "PO-MA-1",
        ),
    )
    .unwrap();

    let err_fam = LedgerService::reverse_movement(
        &store_fam,
        &admin,
        fifo_issue.stock_event_id,
        "attempt mixed valuation family via reversal",
        d(2026, 1, 8),
    )
    .unwrap_err();
    assert!(
        matches!(err_fam, ErpError::Validation(_)),
        "reversing old Fifo issue into live MA stock must fail closed, got {err_fam:?}"
    );
    let led_fam = StockLedger::project(&store_fam, &us01).unwrap();
    assert_fully_reconciled(&led_fam);
    assert_eq!(led_fam.total_stock_value(), dec(15000, 2));

    // (b) Drifted StandardCost ($10 -> drain -> $20) -> reverse old $10 issue MUST fail closed
    //     so subsequent $20 depletions can never create negative-value zombie layers!
    let store_std = InMemoryEventStore::new();
    let std10_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "SW-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec(1000, 2),
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
    let std20_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "SW-STD",
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: dec(2000, 2),
            },
            InventoryClass::Raw,
            Currency::USD,
        ));
    LedgerService::post_movement(
        &store_std,
        &admin,
        &std10_policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            "SW-STD",
            Qty::each(10),
            dec(1000, 2),
            d(2026, 1, 5),
            "PO-STD10",
        ),
    )
    .unwrap();
    let std10_issue = LedgerService::post_movement(
        &store_std,
        &admin,
        &std10_policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "MAIN",
            "SW-STD",
            Qty::each(10),
            d(2026, 1, 6),
            "WO-STD10",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store_std,
        &admin,
        &std20_policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            "SW-STD",
            Qty::each(5),
            dec(2000, 2),
            d(2026, 1, 7),
            "PO-STD20",
        ),
    )
    .unwrap();

    let err_std = LedgerService::reverse_movement(
        &store_std,
        &admin,
        std10_issue.stock_event_id,
        "attempt drifted standard cost reversal",
        d(2026, 1, 8),
    )
    .unwrap_err();
    assert!(
        matches!(err_std, ErpError::Validation(_)),
        "reversing old $10 StandardCost issue into live $20 StandardCost stock must fail closed, got {err_std:?}"
    );
    let led_std = StockLedger::project(&store_std, &us01).unwrap();
    assert_fully_reconciled(&led_std);
    assert_eq!(led_std.total_stock_value(), dec(10000, 2));

    // (c) Backdated timeline collision: MA stock was subsequently drained on Jan 8 (HEAD on_hand=0),
    //     but backdating reversal of Jan 6's Fifo issue to Jan 7 would overlap live MA stock on Jan 7!
    LedgerService::post_movement(
        &store_fam,
        &admin,
        &ma_policy,
        MovementRequest::goods_issue_to_order(
            "US01",
            "US-01",
            "MAIN",
            "SW-FAM",
            Qty::each(5),
            d(2026, 1, 8),
            "WO-MA-1",
        ),
    )
    .unwrap();
    let err_timeline = LedgerService::reverse_movement(
        &store_fam,
        &admin,
        fifo_issue.stock_event_id,
        "backdated reversal overlapping MA window",
        d(2026, 1, 7),
    )
    .unwrap_err();
    assert!(
        matches!(err_timeline, ErpError::Validation(_)),
        "backdated reversal overlapping incompatible valuation method window must fail closed, got {err_timeline:?}"
    );
    let led_fam_after = StockLedger::project(&store_fam, &us01).unwrap();
    assert_fully_reconciled(&led_fam_after);
}

#[test]
fn rt1_p0_02_path_c_reversal_rejects_pooled_layer_inventory_class_collision() {
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");

    for (label, method) in [
        ("MA", ValuationMethod::MovingAverage),
        (
            "STD",
            ValuationMethod::StandardCost {
                standard_unit_cost: dec(1000, 2),
            },
        ),
    ] {
        let store = InMemoryEventStore::new();
        let part_id = format!("POOL-CLS-{label}");
        let raw_policy = LedgerPolicy::new(Currency::USD)
            .with_company_currency("US01", Currency::USD)
            .with_part(PartValuationConfig::new(
                part_id.clone(),
                Unit::Ea,
                method,
                InventoryClass::Raw,
                Currency::USD,
            ));
        let fg_policy = LedgerPolicy::new(Currency::USD)
            .with_company_currency("US01", Currency::USD)
            .with_part(PartValuationConfig::new(
                part_id.clone(),
                Unit::Ea,
                method,
                InventoryClass::FinishedGoods,
                Currency::USD,
            ));

        // 1. Receive 10 Ea Raw ($100 in 1300) and drain to 0 via WO issue.
        LedgerService::post_movement(
            &store,
            &admin,
            &raw_policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "MAIN",
                part_id.clone(),
                Qty::each(10),
                dec(1000, 2),
                d(2026, 1, 5),
                format!("PO-RAW-{label}"),
            ),
        )
        .unwrap();
        let raw_issue = LedgerService::post_movement(
            &store,
            &admin,
            &raw_policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "US-01",
                "MAIN",
                part_id.clone(),
                Qty::each(10),
                d(2026, 1, 6),
                format!("WO-RAW-{label}"),
            ),
        )
        .unwrap();

        // 2. Receive 5 Ea FinishedGoods ($50 in 1320) into the SAME StockKey -> opens MA:*/STD:* as FG!
        LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "MAIN",
                part_id.clone(),
                Qty::each(5),
                dec(1000, 2),
                d(2026, 1, 7),
                format!("PO-FG-{label}"),
            ),
        )
        .unwrap();

        // 3. Reversing the old Raw issue into an already-open FG pooled layer MUST fail closed!
        let err = LedgerService::reverse_movement(
            &store,
            &admin,
            raw_issue.stock_event_id,
            "attempt raw restoration into open FG pooled layer",
            d(2026, 1, 8),
        )
        .unwrap_err();
        assert!(
            matches!(err, ErpError::Validation(_)),
            "{label}: restoring Raw delta into open FG pooled layer must fail closed, got {err:?}"
        );

        let ledger = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&ledger);
        assert_eq!(ledger.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        assert_eq!(ledger.gl_balance(accounts::INVENTORY_FG), dec(5000, 2));
    }
}

#[test]
fn rt1_p0_02_path_b_multi_class_fifo_depletion_reconciles_across_all_5_callers() {
    let admin = Actor::system_admin("admin");
    let us01 = CompanyCode::from("US01");

    let raw_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "MIX-DEP",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));
    let fg_policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            "MIX-DEP",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            Currency::USD,
        ));

    // Helper that creates a fresh reconciled store where ONE StockKey (US-01/MAIN/MIX-DEP/Unrestricted)
    // holds two open FIFO layers of DIFFERENT InventoryClass:
    //   - Layer 1 (Jan 5): 10 Ea Raw @ $10 = $100.00 in GL 1300
    //   - Layer 2 (Jan 7): 5 Ea FinishedGoods @ $30 = $150.00 in GL 1320
    let seed_mixed_fifo = || -> InMemoryEventStore {
        let store = InMemoryEventStore::new();
        LedgerService::post_movement(
            &store,
            &admin,
            &raw_policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "MAIN",
                "MIX-DEP",
                Qty::each(10),
                dec(1000, 2),
                d(2026, 1, 5),
                "PO-RAW-SEED",
            ),
        )
        .unwrap();
        let raw_issue = LedgerService::post_movement(
            &store,
            &admin,
            &raw_policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "US-01",
                "MAIN",
                "MIX-DEP",
                Qty::each(10),
                d(2026, 1, 6),
                "WO-SEED",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "MAIN",
                "MIX-DEP",
                Qty::each(5),
                dec(3000, 2),
                d(2026, 1, 7),
                "PO-FG-SEED",
            ),
        )
        .unwrap();
        LedgerService::reverse_movement(
            &store,
            &admin,
            raw_issue.stock_event_id,
            "restore raw FIFO layer alongside FG layer",
            d(2026, 1, 8),
        )
        .unwrap();
        let led = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&led);
        assert_eq!(led.gl_balance(accounts::INVENTORY_RAW), dec(10000, 2));
        assert_eq!(led.gl_balance(accounts::INVENTORY_FG), dec(15000, 2));
        store
    };

    let assert_split_credits = |je: &bomcad_erp_core::JournalEntry, label: &str| {
        assert!(
            je.lines
                .iter()
                .any(|l| l.account.as_str() == accounts::INVENTORY_RAW && l.credit == dec(10000, 2)),
            "{label}: must credit 1300 Raw for $100.00: {je:?}"
        );
        assert!(
            je.lines
                .iter()
                .any(|l| l.account.as_str() == accounts::INVENTORY_FG && l.credit == dec(6000, 2)),
            "{label}: must credit 1320 FG for $60.00: {je:?}"
        );
    };

    // 1. GoodsIssueToOrder (261): depletes 12 Ea -> 10 Ea Raw ($100) + 2 Ea FG ($60)
    {
        let store = seed_mixed_fifo();
        let res = LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::goods_issue_to_order(
                "US01",
                "US-01",
                "MAIN",
                "MIX-DEP",
                Qty::each(12),
                d(2026, 1, 9),
                "WO-MIX-261",
            ),
        )
        .unwrap();
        assert_split_credits(res.journal_entry.as_ref().unwrap(), "261");
        let led = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&led);
        assert_eq!(led.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        assert_eq!(led.gl_balance(accounts::INVENTORY_FG), dec(9000, 2));
        assert_eq!(led.gl_balance(accounts::INVENTORY_WIP), dec(16000, 2));

        // Reversing the multi-class depletion ALSO preserves exact per-account reconciliation!
        LedgerService::reverse_movement(
            &store,
            &admin,
            res.stock_event_id,
            "reverse multi-class 261",
            d(2026, 1, 10),
        )
        .unwrap();
        let led_rev = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&led_rev);
        assert_eq!(led_rev.gl_balance(accounts::INVENTORY_RAW), dec(10000, 2));
        assert_eq!(led_rev.gl_balance(accounts::INVENTORY_FG), dec(15000, 2));
        assert_eq!(led_rev.gl_balance(accounts::INVENTORY_WIP), Decimal::ZERO);
    }

    // 2. SalesDelivery (601): depletes 12 Ea -> 10 Ea Raw ($100) + 2 Ea FG ($60)
    {
        let store = seed_mixed_fifo();
        let res = LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::sales_delivery(
                "US01",
                "US-01",
                "MAIN",
                "MIX-DEP",
                Qty::each(12),
                d(2026, 1, 9),
                "SO-MIX-601",
            ),
        )
        .unwrap();
        assert_split_credits(res.journal_entry.as_ref().unwrap(), "601");
        let led = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&led);
        assert_eq!(led.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        assert_eq!(led.gl_balance(accounts::INVENTORY_FG), dec(9000, 2));
        assert_eq!(led.gl_balance(accounts::COGS), dec(16000, 2));
    }

    // 3. Scrap (551): depletes 12 Ea -> 10 Ea Raw ($100) + 2 Ea FG ($60)
    {
        let store = seed_mixed_fifo();
        let res = LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::scrap(
                "US01",
                "US-01",
                "MAIN",
                "MIX-DEP",
                Qty::each(12),
                d(2026, 1, 9),
                "SCRAP-MIX-551",
            ),
        )
        .unwrap();
        assert_split_credits(res.journal_entry.as_ref().unwrap(), "551");
        let led = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&led);
        assert_eq!(led.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        assert_eq!(led.gl_balance(accounts::INVENTORY_FG), dec(9000, 2));
    }

    // 4. CycleCountAdjustment shrinkage (702): depletes 12 Ea -> 10 Ea Raw ($100) + 2 Ea FG ($60)
    {
        let store = seed_mixed_fifo();
        let res = LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::cycle_count(
                "US01",
                "US-01",
                "MAIN",
                "MIX-DEP",
                Qty::new(dec(-12, 0), Unit::Ea),
                d(2026, 1, 9),
                "CC-MIX-702",
            ),
        )
        .unwrap();
        assert_split_credits(res.journal_entry.as_ref().unwrap(), "702");
        let led = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&led);
        assert_eq!(led.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        assert_eq!(led.gl_balance(accounts::INVENTORY_FG), dec(9000, 2));
    }

    // 5. Value-preserving transfer (StorageTransfer 311): depletes 12 Ea -> 10 Ea Raw ($100) + 2 Ea FG ($60)
    {
        let store = seed_mixed_fifo();
        let res = LedgerService::post_movement(
            &store,
            &admin,
            &fg_policy,
            MovementRequest::storage_transfer(
                "US01",
                "US-01",
                "MAIN",
                "FG-BIN",
                "MIX-DEP",
                Qty::each(12),
                d(2026, 1, 9),
                "XFER-MIX-311",
            ),
        )
        .unwrap();
        assert_split_credits(res.journal_entry.as_ref().unwrap(), "311");
        let led = StockLedger::project(&store, &us01).unwrap();
        assert_fully_reconciled(&led);
        assert_eq!(led.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
        assert_eq!(led.gl_balance(accounts::INVENTORY_FG), dec(25000, 2));
    }
}

#[test]
fn rt1_p1_01_part_config_for_adapts_unregistered_default_standard_cost_across_currencies() {
    let part = PartId::from("UNREG-STD-DEFAULT");
    let us01 = CompanyCode::from("US01");
    let mx01 = CompanyCode::from("MX01");
    let jp01 = CompanyCode::from("JP01");

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("MX01", Currency::MXN)
        .with_company_currency("JP01", Currency::JPY);
    policy.default_valuation = ValuationMethod::StandardCost {
        standard_unit_cost: dec(10000, 2), // $100.00 USD default
    };
    policy
        .fx_table
        .add_rate(Currency::USD, Currency::MXN, dec(1850, 2), d(2026, 1, 1), "BANXICO")
        .unwrap();

    // Same currency as default_currency (USD): preserves exact $100.00 StandardCost.
    let us_cfg = policy.part_config_for(&us01, &part);
    assert_eq!(us_cfg.currency, Currency::USD);
    assert_eq!(
        us_cfg.valuation_method,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(10000, 2),
        }
    );

    // Different currency with FX rate (MXN): converts via FX ($100 * 18.50 = 1850 MXN).
    let mx_cfg = policy.part_config_for(&mx01, &part);
    assert_eq!(mx_cfg.currency, Currency::MXN);
    assert_eq!(
        mx_cfg.valuation_method,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1850, 0),
        }
    );

    // Different currency WITHOUT FX rate (JPY): falls back to Fifo (never copies 100 USD as 100 JPY!).
    let jp_cfg = policy.part_config_for(&jp01, &part);
    assert_eq!(jp_cfg.currency, Currency::JPY);
    assert_eq!(jp_cfg.valuation_method, ValuationMethod::Fifo);

    // Posting real movements for the unregistered part in MX01 & JP01 reconciles cleanly.
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "MX01",
            "MX-01",
            "MAIN",
            part.clone(),
            Qty::each(2),
            dec(190000, 2),
            d(2026, 1, 10),
            "PO-MX-UNREG",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "JP01",
            "JP-01",
            "MAIN",
            part,
            Qty::each(2),
            dec(15000, 0),
            d(2026, 1, 10),
            "PO-JP-UNREG",
        ),
    )
    .unwrap();

    let mx_led = StockLedger::project(&store, &mx01).unwrap();
    assert_fully_reconciled(&mx_led);
    assert_eq!(mx_led.total_stock_value(), dec(370000, 2)); // 2 * 1850 MXN standard cost

    let jp_led = StockLedger::project(&store, &jp01).unwrap();
    assert_fully_reconciled(&jp_led);
    assert_eq!(jp_led.total_stock_value(), dec(30000, 0)); // 2 * 15000 JPY FIFO actual cost
}

#[test]
fn q_stock_isolated_from_general_available() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("marcus-db85");
    let policy = LedgerPolicy::new(Currency::USD);
    let part = PartId::from("MOTOR-BLDC-48V");
    let wbs = WbsId::from("WBS-ETO-CRANE-01");

    // Receive 10 unrestricted + 4 project Q-stock
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            part.clone(),
            Qty::each(10),
            dec(12500, 2),
            d(2026, 4, 1),
            "PO-GEN-10",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "Q-PROJ",
            part.clone(),
            Qty::each(4),
            dec(12500, 2),
            d(2026, 4, 1),
            "PO-ETO-4",
        )
        .with_bucket(StockBucket::ProjectQStock(wbs.clone())),
    )
    .unwrap();

    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger);

    let sum = ledger.part_summary(&part);
    assert_eq!(sum.unrestricted, Decimal::from(10));
    assert_eq!(sum.q_stock, Decimal::from(4));
    assert_eq!(sum.q_stock_by_wbs[&wbs], Decimal::from(4));
    assert_eq!(
        sum.available,
        Decimal::from(10),
        "ProjectQStock (4) must NEVER leak into PartStockSummary.available!"
    );
    assert_eq!(sum.total_on_hand, Decimal::from(14));

    // Reserving 3 from Unrestricted drops general available to 7; reserving 2 from Q-Stock
    // must NOT reduce general unrestricted availability below 7.
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::reserve(
            "US01",
            "US-01",
            "MAIN",
            part.clone(),
            Qty::each(3),
            d(2026, 4, 2),
            "WO-STD-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::reserve(
            "US01",
            "US-01",
            "Q-PROJ",
            part.clone(),
            Qty::each(2),
            d(2026, 4, 2),
            "WO-ETO-1",
        )
        .with_bucket(StockBucket::ProjectQStock(wbs.clone())),
    )
    .unwrap();

    let ledger2 = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    assert_fully_reconciled(&ledger2);
    let sum2 = ledger2.part_summary(&part);
    assert_eq!(sum2.unrestricted, Decimal::from(10));
    assert_eq!(sum2.reserved, Decimal::from(3));
    assert_eq!(sum2.available, Decimal::from(7));
    assert_eq!(sum2.q_stock, Decimal::from(4));
    let q_key = StockKey::new(
        "US01",
        "US-01",
        "Q-PROJ",
        part,
        StockBucket::ProjectQStock(wbs),
        None,
        None,
    );
    assert_eq!(ledger2.reserved(&q_key), Decimal::from(2));
    assert_eq!(ledger2.available(&q_key), Decimal::from(2));
}

#[test]
fn outside_processing_541_543_subcontractor_capitalization_and_reversal() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("owen-subcon");
    let us01 = CompanyCode::from("US01");
    let part = PartId::from("HSG-AL6061-ANOD");

    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        part.clone(),
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Wip,
        Currency::USD,
    ));

    // Seed 10 machined housings in WIP (1310) across 2 FIFO layers:
    // Layer 1: 4 pcs @ $35.00 = $140.00; Layer 2: 6 pcs @ $43.333333 = $260.00 -> total $400.00
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "WIP",
            part.clone(),
            Qty::each(4),
            dec(3500, 2),
            d(2026, 5, 1),
            "WO-CNC-1A",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "WIP",
            part.clone(),
            Qty::each(6),
            "43.333333".parse().unwrap(),
            d(2026, 5, 2),
            "WO-CNC-1B",
        ),
    )
    .unwrap();

    // 1) SAP 541: Transfer 10 pcs from WIP (1310) -> AtSubcontractor (1315) at Milwaukee Anodizing
    let m541 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::transfer_to_subcontractor(
            "US01",
            "US-01",
            "WIP",
            part.clone(),
            "V-MILW-ANOD",
            Qty::each(10),
            d(2026, 5, 3),
            "SUB-PO-541",
        )
        .with_dest_location("SUBCON"),
    )
    .unwrap();

    let mid = StockLedger::project(&store, &us01).unwrap();
    assert_fully_reconciled(&mid);
    let mid_rec = mid.reconcile();
    assert_eq!(mid_rec.gl_wip_1310, Decimal::ZERO);
    assert_eq!(mid_rec.gl_at_subcontractor_1315, dec(40000, 2));
    let mid_sum = mid.part_summary(&part);
    assert_eq!(mid_sum.unrestricted, Decimal::ZERO);
    assert_eq!(mid_sum.available, Decimal::ZERO);
    assert_eq!(mid_sum.at_subcontractor, Decimal::from(10));
    assert_eq!(mid.at_subcontractor_for_vendor("V-MILW-ANOD").len(), 1);
    let sub_key = StockKey::new(
        "US01",
        "US-01",
        "SUBCON",
        part.clone(),
        StockBucket::AtSubcontractor {
            vendor_id: "V-MILW-ANOD".to_string(),
        },
        None,
        None,
    );
    let sub_layers = mid.fifo_layers(&sub_key);
    assert_eq!(sub_layers.len(), 2);
    assert_eq!(sub_layers[0].remaining_value, dec(14000, 2));
    assert_eq!(sub_layers[1].remaining_value, dec(26000, 2));

    // Verify StockBucket::AtSubcontractor serde JSON round-trip & backwards compatibility
    let sub_json = serde_json::to_value(&sub_key.bucket).unwrap();
    assert_eq!(
        sub_json,
        serde_json::json!({"kind": "at_subcontractor", "vendor_id": "V-MILW-ANOD"})
    );
    assert_eq!(
        serde_json::from_value::<StockBucket>(sub_json).unwrap(),
        sub_key.bucket
    );
    let q_json = serde_json::json!({"kind": "project_q_stock", "wbs_id": "WBS-100"});
    assert_eq!(
        serde_json::from_value::<StockBucket>(q_json).unwrap(),
        StockBucket::ProjectQStock(WbsId::from("WBS-100"))
    );

    // 2) SAP 543 / 101-SUB: Receive 10 anodized pcs back from 1315 -> 1320 FG, atomically
    //    capitalizing Milwaukee Anodizing fee of $150.00 ($15.00/pc) via Dr 1320 +$150 / Cr 2110 $150!
    let m543 = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::receive_from_subcontractor(
            "US01",
            "US-01",
            "FG01",
            part.clone(),
            "V-MILW-ANOD",
            Qty::each(10),
            dec(15000, 2),
            d(2026, 5, 10),
            "SUB-PO-541-GR",
        )
        .with_source_transit("US-01", "SUBCON")
        .with_dest_inventory_class(InventoryClass::FinishedGoods),
    )
    .unwrap();

    let after = StockLedger::project(&store, &us01).unwrap();
    assert_fully_reconciled(&after);
    let after_rec = after.reconcile();
    assert_eq!(after_rec.gl_at_subcontractor_1315, Decimal::ZERO);
    assert_eq!(after_rec.gl_fg_1320, dec(55000, 2)); // $400 material + $150 anodizing
    assert_eq!(after_rec.difference, Decimal::ZERO);
    assert!(after_rec.is_reconciled);

    // Check explicit Dr 1320 +$150 / Cr 2110 $150 lines in 101-SUB journal
    let je543 = m543.journal_entry.as_ref().unwrap();
    assert!(je543.lines.iter().any(|l| {
        l.account.as_str() == accounts::INVENTORY_FG && l.debit == dec(15000, 2)
    }));
    assert!(je543.lines.iter().any(|l| {
        l.account.as_str() == accounts::GR_IR_CLEARING && l.credit == dec(15000, 2)
    }));

    // Check FIFO layers in FG01 increased by exact +$15.00/pc (+$60 on 4 pcs, +$90 on 6 pcs)
    let fg_key = StockKey::new(
        "US01",
        "US-01",
        "FG01",
        part.clone(),
        StockBucket::Unrestricted,
        None,
        None,
    );
    let fg_layers = after.fifo_layers(&fg_key);
    assert_eq!(fg_layers.len(), 2);
    assert_eq!(fg_layers[0].remaining_value, dec(20000, 2)); // $140 + $60
    assert_eq!(fg_layers[0].unit_cost, dec(5000, 2)); // $50.00/pc
    assert_eq!(fg_layers[1].remaining_value, dec(35000, 2)); // $260 + $90
    assert_eq!(fg_layers[1].unit_cost, "58.333333".parse::<Decimal>().unwrap());

    // 3) Full atomic reversal of 101-SUB then 541 restores exact 1310 WIP and 0.00 variance!
    LedgerService::reverse_movement(&store, &admin, m543.stock_event_id, "wrong spec", d(2026, 5, 11))
        .unwrap();
    let rev_543 = StockLedger::project(&store, &us01).unwrap();
    assert_fully_reconciled(&rev_543);
    assert_eq!(rev_543.reconcile().gl_at_subcontractor_1315, dec(40000, 2));
    assert_eq!(rev_543.reconcile().gl_fg_1320, Decimal::ZERO);

    LedgerService::reverse_movement(&store, &admin, m541.stock_event_id, "cancel outproc", d(2026, 5, 12))
        .unwrap();
    let rev_541 = StockLedger::project(&store, &us01).unwrap();
    assert_fully_reconciled(&rev_541);
    assert_eq!(rev_541.reconcile().gl_at_subcontractor_1315, Decimal::ZERO);
    assert_eq!(rev_541.reconcile().gl_wip_1310, dec(40000, 2));
}

#[test]
fn bar_stock_remnants_saw_kerf_mtr_heat_certs_and_auto_stub_scrap() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("owen-saw");
    let us01 = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let part = PartId::from("BAR-6061T6-2DIA");

    // 1) Bar/Lb/Inch dimensional conversions
    let bar_len = BarStockConverter::standard_bars_to_inches(Decimal::ONE).unwrap();
    assert_eq!(bar_len, Decimal::from(144));
    let cost_per_in =
        BarStockConverter::cost_per_in_from_bar_price(dec(19200, 2), bar_len).unwrap();
    assert_eq!(cost_per_in, "1.333333".parse::<Decimal>().unwrap());

    let cs = CrossSection::Round {
        diameter_in: dec(20, 1),
    };
    let density = alloy_density_lb_per_in3("6061-T6").expect("6061 density");
    let bar_wt_lb = BarStockConverter::inches_to_lb(bar_len, &cs, density).unwrap();
    assert!(bar_wt_lb > Decimal::from(44) && bar_wt_lb < Decimal::from(45));
    let roundtrip_in = BarStockConverter::lb_to_inches(bar_wt_lb, &cs, density).unwrap();
    assert!((roundtrip_in - bar_len).abs() < "0.001".parse::<Decimal>().unwrap());

    // 2) Receive 1x 12-ft bar (144 in @ $1.333333/in = $192.00) with Ryerson MTR & Heat #AL6061-H88412
    let rcv = RemnantService::receive_bar(
        &store,
        &admin,
        "saw-ui",
        ReceiveBarRequest {
            remnant_id: "REM-H88412-01".into(),
            company: us01.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            alloy: "6061-T6".into(),
            cross_section: cs,
            original_length_in: dec(144000, 3),
            min_usable_length_in: dec(4000, 3),
            saw_kerf_in: dec(125, 3),
            unit_cost_per_in: cost_per_in,
            currency: Currency::USD,
            heat_number: "AL6061-H88412".into(),
            dfars_melt_country: Some("US".into()),
            mtr_attachment_id: Some("MTR-RYERSON-88412.pdf".into()),
            lot_id: Some(LotId::from("LOT-H88412")),
            rack_location: "RACK-BAR-A1".into(),
            posting_date: d(2026, 6, 1),
            reference: "PO-RYERSON-88412".into(),
        },
    )
    .unwrap();
    assert_eq!(rcv.remnant.original_value, dec(19200, 2));
    assert_eq!(rcv.remnant.remaining_length_in, dec(144000, 3));
    assert!(rcv.remnant.is_dfars_compliant());
    assert_eq!(
        rcv.remnant.mtr_attachment_id.as_deref(),
        Some("MTR-RYERSON-88412.pdf")
    );

    // 3) Cut 10 blanks (2.250 in part + 0.125 in saw kerf = 2.375 in each -> 23.750 in total)
    let cut1 = RemnantService::cut_blanks(
        &store,
        &admin,
        "saw-ui",
        CutBlanksRequest {
            company: us01.clone(),
            remnant_id: "REM-H88412-01".into(),
            order_id: "WO-CNC-101".into(),
            blank_count: 10,
            blank_length_in: dec(2250, 3),
            saw_kerf_override_in: None,
            posting_date: d(2026, 6, 2),
            reference: "SAW-CUT-101".into(),
            wbs_id: None,
            cost_center: None,
        },
    )
    .unwrap();
    assert_eq!(cut1.total_consumed_in, dec(23750, 3));
    assert_eq!(cut1.remnant.remaining_length_in, dec(120250, 3));
    assert_eq!(cut1.cut_value.amount, dec(3167, 2)); // 23.75 * 1.333333 = $31.67
    assert_eq!(cut1.remnant.remaining_value, dec(16033, 2));
    assert_eq!(cut1.remnant.status, RemnantStatus::Available);
    assert!(!cut1.auto_scrapped_stub);

    // 4) Cut 50 more blanks (50 * 2.375 = 118.750 in), leaving 1.500 in < min_usable_length_in (4.000 in)
    //    -> MUST automatically transition to ScrappedStub and emit balanced 5120 scrap variance!
    let cut2 = RemnantService::cut_blanks(
        &store,
        &admin,
        "saw-ui",
        CutBlanksRequest {
            company: us01.clone(),
            remnant_id: "REM-H88412-01".into(),
            order_id: "WO-CNC-102".into(),
            blank_count: 50,
            blank_length_in: dec(2250, 3),
            saw_kerf_override_in: None,
            posting_date: d(2026, 6, 3),
            reference: "SAW-CUT-102".into(),
            wbs_id: None,
            cost_center: None,
        },
    )
    .unwrap();
    assert!(cut2.auto_scrapped_stub);
    assert_eq!(cut2.remnant.remaining_length_in, dec(1500, 3));
    assert_eq!(cut2.remnant.status, RemnantStatus::ScrappedStub);
    assert_eq!(cut2.remnant.remaining_value, Decimal::ZERO);
    let scrap_je = cut2
        .scrap_journal_entry
        .as_ref()
        .expect("balanced scrap JE");
    scrap_je.validate_balanced().unwrap();
    assert!(scrap_je
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::SCRAP_CYCLE_VARIANCE && l.debit > Decimal::ZERO));
    assert!(scrap_je
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::INVENTORY_RAW && l.credit > Decimal::ZERO));

    // 5) Replay RemnantLedger::project(events) deterministically & trace MTR heat number
    let all_events = bomcad_erp_core::EventStore::query(
        &store,
        &bomcad_erp_core::EventFilter::default(),
    )
    .unwrap();
    let rem_ledger = RemnantLedger::project(&all_events).unwrap();
    let rec = rem_ledger.get("REM-H88412-01").unwrap();
    assert_eq!(rec.status, RemnantStatus::ScrappedStub);
    assert_eq!(rec.remaining_length_in, dec(1500, 3));
    assert_eq!(rec.cut_history.len(), 2);
    assert_eq!(rem_ledger.by_heat_number("AL6061-H88412").len(), 1);
    assert_eq!(rem_ledger.cuts_for_order("WO-CNC-101").len(), 1);
    assert_eq!(
        rem_ledger.cuts_for_order("WO-CNC-101")[0]
            .0
            .mtr_attachment_id
            .as_deref(),
        Some("MTR-RYERSON-88412.pdf")
    );

    // 6) Verify StockLedger::reconcile() stays 100% reconciled (0.00 variance) across 1300/1310/5120!
    let stock_ledger = StockLedger::project(&store, &us01).unwrap();
    assert_fully_reconciled(&stock_ledger);
    assert_eq!(stock_ledger.gl_balance(accounts::INVENTORY_RAW), Decimal::ZERO);
    assert_eq!(
        stock_ledger.gl_balance(accounts::INVENTORY_WIP)
            + stock_ledger.gl_balance(accounts::SCRAP_CYCLE_VARIANCE),
        dec(19200, 2)
    );
}

#[test]
fn landed_cost_capitalization_fifo_layer_reconciles_to_gl() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("priya-landed");
    let us01 = CompanyCode::from("US01");
    let part = PartId::from("PCB-CTRL-CN01");
    let policy = LedgerPolicy::new(Currency::USD);

    // Receive 50 pcs @ $18.50 = $925.00
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            part.clone(),
            Qty::each(50),
            dec(1850, 2),
            d(2026, 7, 1),
            "PO-CN-50",
        ),
    )
    .unwrap();

    // Capitalize DHL freight ($92.50) + Section 301 China tariff ($231.25) = $323.75
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::capitalize_landed_cost(
            "US01",
            "US-01",
            "RAW",
            part.clone(),
            dec(32375, 2),
            d(2026, 7, 2),
            "LC-DHL-301",
        ),
    )
    .unwrap();

    let led = StockLedger::project(&store, &us01).unwrap();
    assert_fully_reconciled(&led);
    let key = StockKey::new(
        "US01",
        "US-01",
        "RAW",
        part.clone(),
        StockBucket::Unrestricted,
        None,
        None,
    );
    let layers = led.fifo_layers(&key);
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].remaining_value, dec(124875, 2)); // $925.00 + $323.75
    assert_eq!(layers[0].unit_cost, "24.975".parse::<Decimal>().unwrap()); // $24.98/pc at 2dp!
    assert_eq!(led.gl_balance(accounts::INVENTORY_RAW), dec(124875, 2));
    assert_eq!(led.gl_balance(accounts::GR_IR_CLEARING), dec(-124875, 2));

    // Deliver 10 pcs -> COGS absorbs exact capitalized unit cost ($249.75) and stays reconciled!
    let deliv = LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::sales_delivery(
            "US01",
            "US-01",
            "RAW",
            part,
            Qty::each(10),
            d(2026, 7, 5),
            "SO-CN-10",
        ),
    )
    .unwrap();
    assert_eq!(deliv.total_value.amount, dec(24975, 2));
    assert_fully_reconciled(&StockLedger::project(&store, &us01).unwrap());
}
