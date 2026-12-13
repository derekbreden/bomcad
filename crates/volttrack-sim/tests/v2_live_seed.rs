//! End-to-end integration tests for [`bomcad_volttrack_sim::seed_volttrack_v2_tenant`]:
//! proves live SQLite WAL `TenantDb` + `MasterStore` + `StockLedger` + `EventStore` seeding
//! with zero frozen `state/erp_state.json` files on disk, hydrating cleanly into
//! `bomcad_mrp::run_mrp_v2` and `bomcad_wire::TenantDbODataProvider`.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use bomcad_erp_core::{CompanyCode, PartId, PlantId, accounts};
use bomcad_ledger::StockLedger;
use bomcad_maintenance::MaintenanceRegistry;
use bomcad_master::{
    BomRecord, CompanyRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, PlantRecord,
    PurchaseOrderRecord, RoutingRecord, SalesOrderRecord, VendorRecord, WorkCenterRecord,
    WorkOrderRecord,
};
use bomcad_mrp::{
    Md04ElementKind, PlannedOrderKind, PlantPartKey, run_fast_multiplant_mrp_v2, run_mrp_v2,
    schedule_finite_capacity,
};
use bomcad_platform_db::TenantRegistry;
use bomcad_sales::SalesOrder;
use bomcad_volttrack_sim::{
    VOLTTRACK_V2_BREAKDOWN_ORDER_ID, VoltTrackV2SeedConfig, hydrate_volttrack_v2_mrp,
    seed_volttrack_v2_tenant,
};
use bomcad_wire::{
    CreateSalesOrderItemRequest, CreateSalesOrderRequest, LiveODataProvider, TenantDbODataProvider,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn collect_json_files(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|e| e.to_str()) == Some("json") {
                found.push(p.display().to_string());
            }
        }
    }
    found
}

#[test]
fn volttrack_v2_live_seed_zero_json_hydrates_mrp_v2_aps_and_live_odata() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let as_of = NaiveDate::from_ymd_opt(2026, 6, 8).expect("anchor date");
    let cfg = VoltTrackV2SeedConfig::new(tmp.path())
        .with_tenant_slug("volttrack-prod")
        .with_as_of(as_of);

    let summary = seed_volttrack_v2_tenant(&cfg).expect("seed_volttrack_v2_tenant");

    // 1. Zero frozen JSON files anywhere under tenant root!
    assert!(summary.zero_frozen_erp_state_json);
    let json_files = collect_json_files(tmp.path());
    assert!(
        json_files.is_empty(),
        "live v2 tenant seed must produce zero JSON snapshot files on disk, found: {json_files:?}"
    );

    // 2. Re-creating the same tenant slug must be rejected to protect live data.
    assert!(
        seed_volttrack_v2_tenant(&cfg).is_err(),
        "re-seeding an existing tenant slug must fail cleanly"
    );

    // 3. Re-open cold from `<root>/tenants/volttrack-prod/workspace.sqlite`.
    let registry = TenantRegistry::open(tmp.path()).expect("open TenantRegistry");
    let db = registry
        .open_tenant("volttrack-prod")
        .expect("open seeded tenant");

    // Verify MasterStore entities directly across all 3 companies and 3 plants.
    db.with_reader(|conn| {
        let q = ListQuery {
            limit: Some(500),
            ..Default::default()
        };
        assert_eq!(MasterStore::list::<CompanyRecord>(conn, &q)?.total, 3);
        assert_eq!(MasterStore::list::<PlantRecord>(conn, &q)?.total, 3);
        assert_eq!(MasterStore::list::<WorkCenterRecord>(conn, &q)?.total, 7);
        assert_eq!(MasterStore::list::<RoutingRecord>(conn, &q)?.total, 6);
        assert_eq!(MasterStore::list::<BomRecord>(conn, &q)?.total, 6);
        assert_eq!(MasterStore::list::<ItemRecord>(conn, &q)?.total, 16);
        assert_eq!(MasterStore::list::<VendorRecord>(conn, &q)?.total, 6);
        assert_eq!(MasterStore::list::<CustomerRecord>(conn, &q)?.total, 7);
        assert_eq!(MasterStore::list::<PurchaseOrderRecord>(conn, &q)?.total, 4);
        assert_eq!(MasterStore::list::<SalesOrderRecord>(conn, &q)?.total, 4);
        assert_eq!(MasterStore::list::<WorkOrderRecord>(conn, &q)?.total, 3);

        // Verify enterprise_mfg COA accounts exist for all 3 legal entities.
        for co in ["US01", "DE01", "MX01"] {
            let accts = MasterStore::list_accounts(conn, co, false)?;
            assert!(
                accts.len() >= 40,
                "expected full enterprise_mfg COA for {co}, got {}",
                accts.len()
            );
            assert!(accts.iter().any(|a| a.code.as_str() == accounts::INVENTORY_Q_STOCK));
            assert!(accts.iter().any(|a| a.code.as_str() == accounts::INTERCOMPANY_RECEIVABLE));
        }
        Ok(())
    })
    .expect("verify MasterStore tables");

    // 4. Verify live MaintenanceRegistry replay sees active breakdown outage on WC-US-FAB.
    let pm_replayed = MaintenanceRegistry::replay(db.as_ref(), &PlantId::new("US-01"))
        .expect("replay US-01 PM");
    assert_eq!(pm_replayed.all_equipment().len(), 2);
    let brk_order = pm_replayed
        .orders()
        .values()
        .find(|o| o.order_id.as_str() == VOLTTRACK_V2_BREAKDOWN_ORDER_ID)
        .expect("replayed breakdown order");
    assert_eq!(brk_order.work_center_id.as_str(), "WC-US-FAB");
    assert!(brk_order.status.is_open());

    // 5. Verify live StockLedger 0.00 GL variance across US01, DE01, MX01 & zero Q-stock leakage.
    for (co, plant, part, expected_unrestr, expected_q) in [
        ("US01", "US-01", "VT-CABLE-400V", "560", "120"),
        ("US01", "US-01", "VT-CRANE-BRACKET", "6", "8"),
        ("DE01", "DE-01", "VT-BRUSH-V4", "88", "30"),
        ("MX01", "MX-01", "VT-CABLE-400V", "180", "60"),
    ] {
        let ledger =
            StockLedger::project(db.as_ref(), &CompanyCode::new(co)).expect("StockLedger::project");
        let recon = ledger.reconcile();
        assert!(recon.is_reconciled);
        assert_eq!(recon.difference, Decimal::ZERO);

        let sum = ledger.summary_filtered(&PartId::new(part), Some(&PlantId::new(plant)), None);
        assert_eq!(sum.unrestricted, dec(expected_unrestr));
        assert_eq!(sum.q_stock, dec(expected_q));
        assert_eq!(sum.available, dec(expected_unrestr));
    }

    // 6. Hydrate into `bomcad_mrp::run_mrp_v2` + `run_fast_multiplant_mrp_v2` + APS!
    let hydrated_before =
        hydrate_volttrack_v2_mrp(db.as_ref(), as_of).expect("hydrate_volttrack_v2_mrp");
    let mrp_before = run_mrp_v2(&hydrated_before.mrp_v2).expect("run_mrp_v2");
    let fast_before =
        run_fast_multiplant_mrp_v2(&hydrated_before.mrp_v2).expect("run_fast_multiplant_mrp_v2");
    assert_eq!(fast_before.planned_orders, mrp_before.planned_orders);

    // Check strict multi-plant MD04 stock isolation & SOBSL=40 STO propagation.
    assert_eq!(
        mrp_before.md04_by_key[&PlantPartKey::unrestricted("VT-CABLE-400V", "US-01")].rows[0]
            .available_qty,
        dec("560")
    );
    assert_eq!(
        mrp_before.md04_by_key[&PlantPartKey::unrestricted("VT-BRUSH-V4", "DE-01")].rows[0]
            .available_qty,
        dec("88")
    );
    assert_eq!(
        mrp_before.md04_by_key[&PlantPartKey::unrestricted("VT-CABLE-400V", "MX-01")].rows[0]
            .available_qty,
        dec("180")
    );
    assert_eq!(
        mrp_before.md04_by_key[&PlantPartKey::project_wbs(
            "VT-CRANE-BRACKET",
            "US-01",
            "WBS-CRANE-2026"
        )]
        .rows[0]
        .kind,
        Md04ElementKind::Stock
    );
    assert_eq!(
        mrp_before.md04_by_key[&PlantPartKey::project_wbs(
            "VT-CRANE-BRACKET",
            "US-01",
            "WBS-CRANE-2026"
        )]
        .rows[0]
        .available_qty,
        dec("8")
    );
    assert!(mrp_before.planned_orders.iter().any(|o| {
        o.part_id.as_str() == "VT-SLIPRING-8P"
            && o.plant.as_str() == "US-01"
            && matches!(
                &o.kind,
                PlannedOrderKind::Transfer { source_plant } if source_plant.as_str() == "DE-01"
            )
    }));

    let aps = schedule_finite_capacity(
        as_of,
        &hydrated_before.aps_config,
        &mrp_before.planned_orders,
        &mrp_before.pegging_links,
    )
    .expect("schedule_finite_capacity");
    assert!(!aps.operations.is_empty());

    // 7. Hydrate into live `bomcad_wire::TenantDbODataProvider` AND verify live OData mutation
    //    flows immediately back into `SalesOrder::replay_from_store` AND `run_mrp_v2`!
    let odata = TenantDbODataProvider::new(Arc::clone(&db)).expect("TenantDbODataProvider::new");
    assert_eq!(odata.list_products().expect("A_Product").len(), 16);
    assert_eq!(odata.list_boms().expect("MaterialBOM").len(), 6);
    assert_eq!(odata.list_purchase_orders().expect("PurchaseOrder").len(), 4);
    assert_eq!(odata.list_sales_orders().expect("A_SalesOrder").len(), 4);
    assert_eq!(
        odata
            .list_material_documents()
            .expect("A_MaterialDocumentHeader")
            .len(),
        24
    );

    let baseline_mcr600_planned: Decimal = mrp_before
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-MCR-600-ATEX" && o.plant.as_str() == "US-01")
        .map(|o| o.qty)
        .sum();

    let created = odata
        .create_sales_order(CreateSalesOrderRequest {
            sales_order: Some("SO-ODATA-LIVE-01".into()),
            sales_order_type: "OR".into(),
            sales_organization: "US01".into(),
            sold_to_party: "CUST-US-HEARTLAND-EX".into(),
            purchase_order_by_customer: "HC-LIVE-999".into(),
            transaction_currency: "USD".into(),
            total_net_amount: None,
            sales_order_date: Some(as_of),
            requested_delivery_date: Some(NaiveDate::from_ymd_opt(2026, 7, 10).expect("due date")),
            plant: "US-01".into(),
            to_item: vec![CreateSalesOrderItemRequest {
                sales_order_item: Some("10".into()),
                material: "VT-MCR-600-ATEX".into(),
                item_text: "Rush 600mm ATEX Motorized Reel".into(),
                requested_quantity: dec("5"),
                requested_quantity_unit: "EA".into(),
                net_amount: None,
                unit_price: Some(dec("9400.00")),
                production_plant: "US-01".into(),
            }],
        })
        .expect("live OData create_sales_order");
    assert_eq!(created.sales_order, "SO-ODATA-LIVE-01");
    assert_eq!(odata.list_sales_orders().expect("A_SalesOrder after").len(), 5);

    let replayed_so = SalesOrder::replay_from_store(db.as_ref(), "SO-ODATA-LIVE-01")
        .expect("SalesOrder::replay_from_store");
    assert_eq!(replayed_so.subtotal, dec("47000.00"));

    // Re-hydrate MRP directly from TenantDb: the 5-unit OData SO increases US-01 planned Make qty by +5!
    let hydrated_after =
        hydrate_volttrack_v2_mrp(db.as_ref(), as_of).expect("re-hydrate after OData SO");
    let mrp_after = run_mrp_v2(&hydrated_after.mrp_v2).expect("run_mrp_v2 after OData SO");
    let after_mcr600_planned: Decimal = mrp_after
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-MCR-600-ATEX" && o.plant.as_str() == "US-01")
        .map(|o| o.qty)
        .sum();
    assert_eq!(
        after_mcr600_planned,
        baseline_mcr600_planned + dec("5"),
        "live OData POST A_SalesOrder must propagate immediately into run_mrp_v2 planned orders!"
    );
}
