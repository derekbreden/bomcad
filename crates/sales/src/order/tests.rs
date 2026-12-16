use bomcad_ledger::{InventoryClass, PartValuationConfig, StockLedger, ValuationMethod};

use super::*;

#[test]
fn ship_sales_order_handles_distinct_storage_locations_within_single_plant() {
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("warehouse-admin");
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("P100");
    let part_a = PartId::new("PART-A");
    let part_b = PartId::new("PART-B");
    let ship_date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer("sd-order-test")
        .with_company_currency("US01", Currency::USD);
    for part in [&part_a, &part_b] {
        policy.register_part(PartValuationConfig::new(
            part.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            Currency::USD,
        ));
    }

    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "P100",
            "WH-A",
            part_a.clone(),
            Qty::each(10),
            Decimal::from(20),
            ship_date,
            "GR-WH-A",
        ),
    )
    .expect("receive PART-A into WH-A");
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "P100",
            "WH-B",
            part_b.clone(),
            Qty::each(10),
            Decimal::from(30),
            ship_date,
            "GR-WH-B",
        ),
    )
    .expect("receive PART-B into WH-B");

    let mut so = SalesOrder::create(
        "SO-MULTI-SLOC-1",
        company.clone(),
        plant.clone(),
        CustomerId::new("CUST-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        ship_date,
        ship_date,
        vec![
            SalesOrderLine {
                line_no: 10,
                part_id: part_a.clone(),
                description: "Part A".to_string(),
                ordered_qty: Decimal::from(4),
                allocated_qty: Decimal::ZERO,
                shipped_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                list_unit_price: Decimal::from(50),
                discount_pct: Decimal::ZERO,
                net_unit_price: Decimal::from(50),
                line_total: Decimal::from(200),
                commodity_code: None,
                wbs_id: None,
                source_plant: Some(plant.clone()),
                fulfillment_path: None,
                promised_date: Some(ship_date),
            },
            SalesOrderLine {
                line_no: 20,
                part_id: part_b.clone(),
                description: "Part B".to_string(),
                ordered_qty: Decimal::from(3),
                allocated_qty: Decimal::ZERO,
                shipped_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                list_unit_price: Decimal::from(75),
                discount_pct: Decimal::ZERO,
                net_unit_price: Decimal::from(75),
                line_total: Decimal::from(225),
                commodity_code: None,
                wbs_id: None,
                source_plant: Some(plant.clone()),
                fulfillment_path: None,
                promised_date: Some(ship_date),
            },
        ],
        None,
        &actor,
        &store,
        "sd-order-test",
    )
    .expect("create sales order");

    let shipment = ship_sales_order(
        &mut so,
        ShipmentRequest {
            shipment_id: "SHP-MULTI-SLOC-1".to_string(),
            ship_date,
            ship_from_plant: Some(plant.clone()),
            carrier: "Freight".to_string(),
            tracking_no: None,
            lines: vec![
                ShipmentLineInput {
                    so_line_no: 10,
                    quantity: Decimal::from(4),
                    storage_location: StorageLocation::new("WH-A"),
                    lot_id: None,
                    serial_nos: Vec::new(),
                    source_bucket: None,
                    consume_reservation: false,
                },
                ShipmentLineInput {
                    so_line_no: 20,
                    quantity: Decimal::from(3),
                    storage_location: StorageLocation::new("WH-B"),
                    lot_id: None,
                    serial_nos: Vec::new(),
                    source_bucket: None,
                    consume_reservation: false,
                },
            ],
        },
        &policy,
        &actor,
        &store,
        "sd-order-test",
    )
    .expect("ship across two storage locations in one pass");

    assert_eq!(shipment.lines.len(), 2);
    assert_eq!(
        shipment.lines[0].storage_location,
        Some(StorageLocation::new("WH-A"))
    );
    assert_eq!(
        shipment.lines[1].storage_location,
        Some(StorageLocation::new("WH-B"))
    );
    assert_eq!(so.status, SalesOrderStatus::Shipped);

    let ledger = StockLedger::project(&store, &company).expect("project stock ledger");
    assert_eq!(
        ledger
            .summary_filtered(&part_a, Some(&plant), None)
            .total_on_hand,
        Decimal::from(6)
    );
    assert_eq!(
        ledger
            .summary_filtered(&part_b, Some(&plant), None)
            .total_on_hand,
        Decimal::from(7)
    );
}

#[test]
fn sync_lines_preserves_shipped_qty_handles_sku_swap_transitions_status_and_blocks_overship() {
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("warehouse-admin");
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("P100");
    let (part_a, part_b, part_c) = (
        PartId::new("PART-A"),
        PartId::new("PART-B"),
        PartId::new("PART-C"),
    );
    let ship_date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();

    let make_line = |line_no: u32,
                     part: &PartId,
                     qty: i64,
                     price: i64,
                     alloc: i64,
                     path: Option<FulfillmentPath>| SalesOrderLine {
        line_no,
        part_id: part.clone(),
        description: part.as_str().to_string(),
        ordered_qty: Decimal::from(qty),
        allocated_qty: Decimal::from(alloc),
        shipped_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        list_unit_price: Decimal::from(price),
        discount_pct: Decimal::ZERO,
        net_unit_price: Decimal::from(price),
        line_total: Decimal::from(qty * price),
        commodity_code: None,
        wbs_id: None,
        source_plant: Some(plant.clone()),
        fulfillment_path: path,
        promised_date: Some(ship_date),
    };
    let ship_req = |id: &str, line_no: u32, qty: i64| ShipmentRequest {
        shipment_id: id.to_string(),
        ship_date,
        ship_from_plant: Some(plant.clone()),
        carrier: "Freight".to_string(),
        tracking_no: None,
        lines: vec![ShipmentLineInput {
            so_line_no: line_no,
            quantity: Decimal::from(qty),
            storage_location: StorageLocation::new("WH-A"),
            lot_id: None,
            serial_nos: Vec::new(),
            source_bucket: None,
            consume_reservation: false,
        }],
    };

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer("sd-order-test")
        .with_company_currency("US01", Currency::USD);
    for part in [&part_a, &part_b, &part_c] {
        policy.register_part(PartValuationConfig::new(
            part.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            Currency::USD,
        ));
        LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P100",
                "WH-A",
                part.clone(),
                Qty::each(10),
                Decimal::from(25),
                ship_date,
                format!("GR-{}", part.as_str()),
            ),
        )
        .expect("receive stock");
    }

    let mut so = SalesOrder::create(
        "SO-SYNC-1",
        company.clone(),
        plant.clone(),
        CustomerId::new("CUST-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        ship_date,
        ship_date,
        vec![
            make_line(1, &part_a, 10, 50, 10, Some(FulfillmentPath::LocalStock)),
            make_line(2, &part_b, 4, 75, 4, Some(FulfillmentPath::LocalStock)),
        ],
        None,
        &actor,
        &store,
        "sd-order-test",
    )
    .expect("create sales order");

    ship_sales_order(&mut so, ship_req("SHP-SYNC-1", 1, 5), &policy, &actor, &store, "sd-order-test")
        .expect("ship 5 of 10 on line 1");
    assert_eq!(so.status, SalesOrderStatus::PartiallyShipped);
    assert_eq!(so.lines[0].shipped_qty, Decimal::from(5));

    // Swap line 2 from PART-B to PART-C while keeping line 1 unchanged.
    let l2_swapped = make_line(2, &part_c, 4, 80, 0, None);
    so.sync_lines(
        vec![make_line(1, &part_a, 10, 50, 0, None), l2_swapped.clone()],
        None,
        &actor,
        &store,
        "sd-order-test",
    )
    .expect("sync sku swap");
    assert_eq!(so.lines[0].shipped_qty, Decimal::from(5));
    assert_eq!(so.lines[0].allocated_qty, Decimal::from(10));
    assert_eq!(so.lines[0].fulfillment_path, Some(FulfillmentPath::LocalStock));
    assert_eq!(so.lines[1].part_id, part_c);
    assert_eq!(so.lines[1].allocated_qty, Decimal::ZERO);
    assert_eq!(so.lines[1].fulfillment_path, None);
    assert_eq!(so.status, SalesOrderStatus::PartiallyShipped);
    assert_eq!(
        SalesOrder::replay_from_store_for_company(&store, &company, &so.id).expect("replay swap"),
        so
    );

    let ship2 = ship_sales_order(&mut so, ship_req("SHP-SYNC-2", 2, 4), &policy, &actor, &store, "sd-order-test")
        .expect("ship swapped line 2");
    assert_eq!(ship2.lines[0].part_id, part_c);

    // Reject reducing ordered_qty below already-shipped quantity.
    assert!(
        so.sync_lines(
            vec![make_line(1, &part_a, 3, 50, 0, None), l2_swapped.clone()],
            None,
            &actor,
            &store,
            "sd-order-test",
        )
        .is_err()
    );

    // Reduce line 1 ordered_qty from 10 to 5; open qty reaches zero and status becomes Shipped.
    so.sync_lines(
        vec![make_line(1, &part_a, 5, 50, 0, None), l2_swapped],
        None,
        &actor,
        &store,
        "sd-order-test",
    )
    .expect("sync reduced qty");
    assert_eq!(so.lines[0].ordered_qty, Decimal::from(5));
    assert_eq!(so.lines[0].shipped_qty, Decimal::from(5));
    assert_eq!(so.lines[0].open_to_ship(), Decimal::ZERO);
    assert_eq!(so.lines[0].allocated_qty, Decimal::from(5));
    assert_eq!(so.status, SalesOrderStatus::Shipped);
    let replayed = SalesOrder::replay_from_store_for_company(&store, &company, &so.id)
        .expect("replay after reduction");
    assert_eq!(replayed, so);

    let overship = ship_sales_order(
        &mut so,
        ship_req("SHP-SYNC-OVERSHIP", 1, 1),
        &policy,
        &actor,
        &store,
        "sd-order-test",
    )
    .expect_err("over-shipping beyond reduced ordered_qty should fail");
    assert!(overship.to_string().contains("exceeds open unshipped qty (0)"), "{overship}");
}
