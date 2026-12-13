//! Gate 2 Permanent End-to-End Customer Replay Suite #2:
//! **Marcus Vance — Senior SAP PP/MM MRP Controller (VoltTrack Multi-Plant Manufacturing)**
//!
//! Proves every SAP PP/MM/OData/APS/CPQ audit defect is permanently dead:
//! 1. Live multi-plant cutover (`US-01`, `DE-01`, `MX-01`) via `TenantDb` + `MasterStore` +
//!    `cutover_sap_to_master` (zero frozen JSON files!)
//! 2. Strict multi-plant `(PartId, PlantId, PlanningSegment)` stock isolation:
//!    - `DE-01` sees exactly 88 `VT-BRUSH-V4` (NEVER 158 pooled across plants)
//!    - `US-01` sees exactly 560 `VT-CABLE-400V` (NEVER 940 pooled across plants)
//!    - `ProjectQStock` excluded from unrestricted `available` across `StockLedger`,
//!      `WhatIfScenario::run_with_store_fork`, and `MD04`!
//! 3. `SOBSL=40` STO transfer propagates dependent demand to `source_plant`!
//! 4. Live `PO -> MIGO 101` receipt updates `StockLedger`, live `WhatIfScenario::run_with_store_fork`,
//!    live `MD04`, AND live `live_odata_router` (`A_MaterialDocumentHeader`) immediately with
//!    `0.00` GL reconciliation variance!
//! 5. Live OData `POST A_SalesOrder` persists atomically into BOTH `TenantDb` (`SalesOrder::replay_from_store`
//!    + `proj_documents`) AND `MasterStore` (`SalesOrderRecord`)!
//! 6. Full SAP PP MRP II semantics:
//!    - Strategy `40` forecast consumption (`Forecast 100 + SO 40 -> plans 100, NOT 140`)
//!    - `FX` discrete lot splitting (25 net req with `FX=10` -> three `10`-ea orders)
//!    - `FXHOR` firming (planning time fence pushes new proposals past fence & preserves firmed orders)
//!    - `SOBSL=50` phantom blow-through (0 phantom planned orders, direct raw child explosion)
//!    - `SOBSL=30` subcontracting (`subcontract_vendor` explodes vendor-provided component demand)
//!    - Iterative `OMDU` rescheduling (zero double-ordering; expedites/defers existing scheduled receipt)
//! 7. `MD07` Collective MRP Controller Cockpit (`DISPO` filter & plant filter)
//! 8. Persistent `pm.breakdown_reported` outage hydrated from live `TenantDb` into APS & MD04
//! 9. `run_fast_multiplant_mrp_v2` 100% parity with `run_mrp_v2`
//! 10. Real `bomcad-configurator` 3D `bomcad-fit` clash blocking (`IEC132 + Compact + 400mm` blocked!)

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use bomcad_configurator::{
    ConfigurationInput, ConfiguredQuoteEngine, QuoteStatus, volttrack_family,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, EventEnvelope, EventStore, PartId,
    PlantId, Qty, Role, Unit, VendorId, WbsId,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockKey, StockLedger, ValuationMethod,
};
use bomcad_master::{
    BomRecord, ItemRecord, MasterStore, MrpLotSizing, RoutingRecord, SalesOrderRecord,
    VendorRecord, WorkCenterRecord,
};
use bomcad_mrp::{
    ApsConfig, BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MakeOrBuyV2,
    Md04ElementKind, Md07ActionPriority, MrpExceptionKind, MrpInput, MrpPart, MrpPartV2,
    MrpV2Input, PlannedOrder, PlannedOrderKind, PlanningStrategy, PlantPartKey,
    ScheduledReceipt, SupplySource, WhatIfScenario, build_md07_cockpit,
    hydrate_scenario_from_store, run_fast_multiplant_mrp_v2, run_mrp_v2,
};
use bomcad_ops::{Routing, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_sales::SalesOrder;
use bomcad_wire::{TenantDbODataProvider, cutover_sap_to_master, live_odata_router};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tower::ServiceExt;

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().unwrap()
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn cal() -> BusinessCalendar {
    BusinessCalendar::standard_mon_fri("VT-STD")
}

fn marcus_actor() -> Actor {
    Actor {
        id: "marcus.vance".into(),
        display_name: "Marcus Vance (MRP Controller)".into(),
        roles: vec![
            Role::Admin,
            Role::Buyer,
            Role::Planner,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::Accountant,
        ],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![
            PlantId::new("US-01"),
            PlantId::new("DE-01"),
            PlantId::new("MX-01"),
        ],
    }
}

async fn odata_get(router: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

async fn odata_post(router: &axum::Router, uri: &str, payload: Value) -> (StatusCode, Value) {
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn customer_marcus_mrp_live_cutover_multiplant_odata_and_pm_outages() {
    // 1. Live multi-plant SAP S/4HANA + B1 LTMC cutover into TenantDb + MasterStore (zero frozen JSON)
    let tmp = tempfile::tempdir().expect("tempdir");
    let s4_dir = tmp.path().join("s4");
    let b1_dir = tmp.path().join("b1");
    fs::create_dir_all(&s4_dir).unwrap();
    fs::create_dir_all(&b1_dir).unwrap();

    fs::write(
        s4_dir.join("MARA.csv"),
        "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\n\
         VT-MCR-600,FERT,EA,VoltTrack 600mm Motorized Cable Reel,84.0,KG\n\
         VT-BRUSH-V4,HALB,EA,Carbon Slip-Ring Brush Block V4,0.4,KG\n\
         VT-CABLE-400V,ROH,M,PUR-HF 400V Reeling Cable,0.6,KG\n\
         VT-MOTOR-132,ROH,EA,IEC132 Geared Drive Motor,24.0,KG\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("MARC.csv"),
        "MATNR,WERKS,DISMM,DISPO,STRGR,DISLS,BSTFE,BSTMI,BSTMA,BSTRF,PLIFZ,EISBE,SHZET,WEBAZ,FXHOR,AUSSS,BESKZ,SOBSL\n\
         VT-MCR-600,US-01,PD,M01,40,EX,,1,50,1,10,2,1,1,10,0.0,E,\n\
         VT-BRUSH-V4,US-01,PD,M01,10,FX,25,10,100,5,7,10,2,1,7,0.0,F,\n\
         VT-BRUSH-V4,DE-01,PD,D01,10,EX,,1,100,1,5,10,1,1,5,0.0,F,40\n\
         VT-CABLE-400V,US-01,PD,B01,10,EX,,50,5000,10,12,100,2,1,7,0.0,F,\n\
         VT-CABLE-400V,DE-01,PD,D01,10,EX,,50,5000,10,12,50,2,1,7,0.0,F,\n\
         VT-CABLE-400V,MX-01,PD,X01,10,EX,,50,5000,10,14,40,2,1,7,0.0,F,\n\
         VT-MOTOR-132,US-01,PD,B01,10,FX,10,5,50,5,15,4,2,1,10,0.0,F,\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("STKO.csv"),
        "STLNR,MATNR,WERKS,STLAN,STLAL,BMENG,BMEIN,DATUV,DATUB\n\
         BOM-VT-600,VT-MCR-600,US-01,1,01,1,EA,2026-01-01,2030-12-31\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("STPO.csv"),
        "STLNR,MATNR,IDNRK,MENGE,MEINS,DUMPS,DATUV,DATUB,POSNR,WERKS\n\
         BOM-VT-600,VT-MCR-600,VT-MOTOR-132,1,EA,,2026-01-01,2030-12-31,0010,US-01\n\
         BOM-VT-600,VT-MCR-600,VT-BRUSH-V4,4,EA,,2026-01-01,2030-12-31,0020,US-01\n\
         BOM-VT-600,VT-MCR-600,VT-CABLE-400V,60,M,,2026-01-01,2030-12-31,0030,US-01\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("CRHD.csv"),
        "ARBPL,WERKS,KTEXT,DAILY_CAP_MIN,SHIFTS,LABOR_RATE,MACHINE_RATE\n\
         WC-ASM-01,US-01,VoltTrack Drive Assembly Bay,480,1,82.00,32.00\n\
         WC-WIND-01,US-01,High-Tension Cable Winding Line,480,1,78.00,48.00\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("PLKO.csv"),
        "PLNNR,PLNAL,MATNR,WERKS,KTEXT\n\
         RTG-VT-600,01,VT-MCR-600,US-01,VoltTrack 600mm Reel Assembly\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("PLPO.csv"),
        "PLNNR,VORNR,ARBPL,VGW01,VGW02,VGE01,VGE02,LTXA1\n\
         RTG-VT-600,0010,WC-ASM-01,30,120,MIN,MIN,Mount Drive Motor & Slip Ring\n\
         RTG-VT-600,0020,WC-WIND-01,15,90,MIN,MIN,Wind 400V Reeling Cable\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("LFA1.csv"),
        "LIFNR,NAME1,LAND1,ORT01,REGIO,PSTLZ,STRAS,WAERS,ZTERM\n\
         VEND-SEW,SEW-Eurodrive USA,US,Lyman,SC,29365,1295 Old Spartanburg Hwy,USD,NT30\n\
         VEND-LAPP,Lapp Cable GmbH,DE,Stuttgart,BW,70565,Schulze-Delitzsch-Str 25,EUR,NT30\n",
    )
    .unwrap();
    fs::write(
        s4_dir.join("EINA.csv"),
        "INFNR,MATNR,LIFNR,WERKS,NETPR,PEINH,WAERS,MINBM,APLFZ\n\
         5300010,VT-MOTOR-132,VEND-SEW,US-01,1240.00,1,USD,5,15\n\
         5300011,VT-CABLE-400V,VEND-LAPP,US-01,14.50,1,USD,100,12\n",
    )
    .unwrap();
    fs::write(
        b1_dir.join("OITM.csv"),
        "ItemCode,ItemName,InvntryUom,AvgPrice,OnHand,U_CorpMatnr\n\
         MX-BRKT-KIT,Mexico Pedestal Kit,EA,95.00,20,\n",
    )
    .unwrap();
    fs::write(
        b1_dir.join("OITT.csv"),
        "Code,TreeType,Quantity,ToWH\n",
    )
    .unwrap();
    fs::write(
        b1_dir.join("ITT1.csv"),
        "Father,Code,Quantity,Warehouse,IssueMthd\n",
    )
    .unwrap();
    fs::write(
        b1_dir.join("OCRD.csv"),
        "CardCode,CardName,CardType,LicTradNum,Currency\n\
         VEND-MX-STL,Acero Norte SA,S,ANO990101AAA,MXN\n",
    )
    .unwrap();

    let db = Arc::new(TenantDb::open_in_memory().expect("open tenant db"));
    let cutover = cutover_sap_to_master(
        Some(&s4_dir),
        Some(&b1_dir),
        "US01",
        "US-01",
        db.as_ref(),
    )
    .expect("LTMC cutover");
    assert!(cutover.cutover_executed, "LTMC cutover must execute: {:?}", cutover.blocking_errors);
    assert!(!cutover.blocked);
    assert!(cutover.imported_counts.items >= 5);
    assert!(cutover.imported_counts.boms >= 1);
    assert!(cutover.imported_counts.routings >= 1);
    assert!(cutover.imported_counts.work_centers >= 2);
    assert!(cutover.imported_counts.vendors >= 3);

    // Verify MasterStore holds multi-plant MARC settings directly in SQLite (zero static JSON!)
    db.with_reader(|conn| {
        let brush = MasterStore::get::<ItemRecord>(conn, "VT-BRUSH-V4")?.expect("VT-BRUSH-V4");
        assert!(brush.data.plant_mrp.contains_key("US-01"));
        assert!(brush.data.plant_mrp.contains_key("DE-01"));
        assert_eq!(brush.data.plant_mrp["US-01"].lot_sizing, MrpLotSizing::FX);
        assert_eq!(brush.data.plant_mrp["US-01"].mrp_controller, "M01");
        assert_eq!(brush.data.plant_mrp["DE-01"].mrp_controller, "D01");

        let cable = MasterStore::get::<ItemRecord>(conn, "VT-CABLE-400V")?.expect("VT-CABLE-400V");
        assert!(cable.data.plant_mrp.contains_key("US-01"));
        assert!(cable.data.plant_mrp.contains_key("DE-01"));
        assert!(cable.data.plant_mrp.contains_key("MX-01"));

        assert!(MasterStore::get::<BomRecord>(conn, "BOM-VT-600")?.is_some());
        assert!(MasterStore::get::<RoutingRecord>(conn, "RTG-VT-600")?.is_some());
        assert!(MasterStore::get::<WorkCenterRecord>(conn, "WC-ASM-01")?.is_some());
        assert!(MasterStore::get::<VendorRecord>(conn, "VEND-SEW")?.is_some());
        Ok(())
    })
    .expect("verify MasterStore multi-plant cutover");

    // 2. Seed live multi-plant stock into TenantDb via LedgerService (MIGO 101):
    //    - VT-BRUSH-V4: US-01 = 70 unrestricted, DE-01 = 88 unrestricted (total 158 across plants!)
    //      PLUS DE-01 has 30 in ProjectQStock (WBS-SIEMENS-01) — MUST NOT leak into unrestricted!
    //    - VT-CABLE-400V: US-01 = 560 unrestricted, DE-01 = 200 unrestricted, MX-01 = 180 unrestricted (total 940!)
    //      PLUS US-01 has 120 in ProjectQStock (WBS-CRANE-99) — MUST NOT leak into US-01 unrestricted!
    let marcus = marcus_actor();
    let mut ledger_policy = LedgerPolicy::new(Currency::USD).with_writer("marcus-seed");
    ledger_policy.parts.insert(
        PartId::new("VT-BRUSH-V4"),
        PartValuationConfig::new(
            "VT-BRUSH-V4",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ),
    );
    ledger_policy.parts.insert(
        PartId::new("VT-CABLE-400V"),
        PartValuationConfig::new(
            "VT-CABLE-400V",
            Unit::M,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ),
    );
    ledger_policy.parts.insert(
        PartId::new("VT-MOTOR-132"),
        PartValuationConfig::new(
            "VT-MOTOR-132",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ),
    );
    let post_date = date(2026, 6, 1);

    let seed_receipts: Vec<(&str, &str, &str, &str, StockBucket, Unit)> = vec![
        ("VT-BRUSH-V4", "US-01", "70", "18.50", StockBucket::Unrestricted, Unit::Ea),
        ("VT-BRUSH-V4", "DE-01", "88", "18.50", StockBucket::Unrestricted, Unit::Ea),
        (
            "VT-BRUSH-V4",
            "DE-01",
            "30",
            "18.50",
            StockBucket::ProjectQStock(WbsId::new("WBS-SIEMENS-01")),
            Unit::Ea,
        ),
        ("VT-CABLE-400V", "US-01", "560", "14.50", StockBucket::Unrestricted, Unit::M),
        ("VT-CABLE-400V", "DE-01", "200", "14.50", StockBucket::Unrestricted, Unit::M),
        ("VT-CABLE-400V", "MX-01", "180", "14.50", StockBucket::Unrestricted, Unit::M),
        (
            "VT-CABLE-400V",
            "US-01",
            "120",
            "14.50",
            StockBucket::ProjectQStock(WbsId::new("WBS-CRANE-99")),
            Unit::M,
        ),
        ("VT-MOTOR-132", "US-01", "2", "1240.00", StockBucket::Unrestricted, Unit::Ea),
    ];

    for (idx, (part, plant, qty, cost, bucket, unit)) in seed_receipts.into_iter().enumerate() {
        let mut req = MovementRequest::goods_receipt_po(
            "US01",
            plant,
            "RAW",
            part,
            Qty::new(d(qty), unit),
            d(cost),
            post_date,
            format!("INIT-GR-{idx}"),
        );
        req.bucket = bucket;
        LedgerService::post_movement(db.as_ref(), &marcus, &ledger_policy, req)
            .expect("post opening stock receipt");
    }

    // Verify live StockLedger strict plant + bucket isolation & 0.00 GL variance!
    let stock_ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("US01"))
        .expect("project stock ledger");
    let recon_before = stock_ledger.reconcile();
    assert!(
        recon_before.is_reconciled,
        "opening stock ledger must reconcile to GL with 0.00 variance: {recon_before:?}"
    );
    assert_eq!(recon_before.difference, Decimal::ZERO);

    let de_brush_sum = stock_ledger.summary_filtered(
        &PartId::new("VT-BRUSH-V4"),
        Some(&PlantId::new("DE-01")),
        None,
    );
    assert_eq!(de_brush_sum.unrestricted, d("88"));
    assert_eq!(de_brush_sum.q_stock, d("30"));
    assert_eq!(
        de_brush_sum.available,
        d("88"),
        "DE-01 available MUST be strictly 88 (excluding 30 ProjectQStock AND excluding US-01's 70!)"
    );

    let us_cable_sum = stock_ledger.summary_filtered(
        &PartId::new("VT-CABLE-400V"),
        Some(&PlantId::new("US-01")),
        None,
    );
    assert_eq!(us_cable_sum.unrestricted, d("560"));
    assert_eq!(us_cable_sum.q_stock, d("120"));
    assert_eq!(
        us_cable_sum.available,
        d("560"),
        "US-01 available MUST be strictly 560 (excluding 120 ProjectQStock AND excluding DE-01/MX-01!)"
    );

    // 3. Live PO -> MIGO 101 receipt updates StockLedger, WhatIfScenario::run_with_store_fork,
    //    MD04, AND live_odata_router (A_MaterialDocumentHeader) immediately with 0.00 GL variance!
    let odata_provider = Arc::new(
        TenantDbODataProvider::new(Arc::clone(&db))
            .expect("odata provider")
            .with_company("US01")
            .with_default_plant("US-01"),
    );
    let odata_router = live_odata_router(odata_provider);

    let po = PurchaseOrder::draft(
        "PO-VT-2026-101",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("VEND-SEW"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: PartId::new("VT-MOTOR-132"),
            description: "IEC132 Geared Drive Motor".into(),
            ordered_qty: d("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("1240.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(date(2026, 6, 10)),
        }],
        &marcus,
        db.as_ref(),
        "procure-api",
    )
    .expect("draft PO");
    assert_eq!(po.id, "PO-VT-2026-101");

    // Check PO visible immediately in live OData!
    let (st, po_odata) = odata_get(
        &odata_router,
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder?$filter=PurchaseOrder%20eq%20'PO-VT-2026-101'&$expand=to_PurchaseOrderItem",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(po_odata["value"].as_array().unwrap().len(), 1);
    assert_eq!(po_odata["value"][0]["TotalNetAmount"], "12400.00");

    // Post live MIGO 101 goods receipt for 10x VT-MOTOR-132 against PO-VT-2026-101!
    let migo_key = StockKey::new(
        "US01",
        "US-01",
        "RAW",
        "VT-MOTOR-132",
        StockBucket::Unrestricted,
        None,
        None,
    );
    let migo_req = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "VT-MOTOR-132",
        Qty::new(d("10"), Unit::Ea),
        d("1240.00"),
        date(2026, 6, 5),
        "PO-VT-2026-101",
    );
    LedgerService::post_movement(db.as_ref(), &marcus, &ledger_policy, migo_req)
        .expect("post MIGO 101");

    // StockLedger sees 2 + 10 = 12 immediately with 0.00 GL variance!
    let stock_after_migo =
        StockLedger::project(db.as_ref(), &CompanyCode::new("US01")).expect("project stock");
    assert_eq!(stock_after_migo.available(&migo_key), d("12"));
    let recon_after = stock_after_migo.reconcile();
    assert!(recon_after.is_reconciled, "GL variance after MIGO 101: {recon_after:?}");
    assert_eq!(recon_after.difference, Decimal::ZERO);

    // Live OData A_MaterialDocumentHeader sees MIGO 101 immediately!
    let (st, mdoc_json) = odata_get(
        &odata_router,
        "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader?$filter=ReferenceDocument%20eq%20'PO-VT-2026-101'&$expand=to_MaterialDocumentItem",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mdocs = mdoc_json["value"].as_array().unwrap();
    assert_eq!(mdocs.len(), 1, "MIGO 101 for PO-VT-2026-101 must appear live in OData");
    assert_eq!(mdocs[0]["GoodsMovementCode"], "01");
    assert_eq!(mdocs[0]["to_MaterialDocumentItem"][0]["GoodsMovementType"], "101");
    assert_eq!(mdocs[0]["to_MaterialDocumentItem"][0]["QuantityInEntryUnit"], "10");

    // 4. Live OData POST A_SalesOrder persists into TenantDb + MasterStore immediately!
    let (st, created_so) = odata_post(
        &odata_router,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
        json!({
            "SalesOrder": "SO-MARCUS-2026-01",
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-KONECRANES",
            "PurchaseOrderByCustomer": "KC-PO-8841",
            "TransactionCurrency": "USD",
            "SalesOrderDate": "2026-06-05",
            "RequestedDeliveryDate": "2026-06-25",
            "Plant": "US-01",
            "to_Item": [{
                "Material": "VT-MCR-600",
                "SalesOrderItemText": "VoltTrack 600mm Motorized Reel",
                "RequestedQuantity": "8",
                "RequestedQuantityUnit": "EA",
                "UnitPrice": "5400.00"
            }]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "POST A_SalesOrder failed: {created_so}");
    assert_eq!(created_so["SalesOrder"], "SO-MARCUS-2026-01");
    assert_eq!(created_so["TotalNetAmount"], "43200.00");

    // Immediately visible in TenantDb EventStore replay + proj_documents + MasterStore!
    let replayed_so = SalesOrder::replay_from_store(db.as_ref(), "SO-MARCUS-2026-01")
        .expect("SalesOrder::replay_from_store");
    assert_eq!(replayed_so.customer_po.as_deref(), Some("KC-PO-8841"));
    assert_eq!(replayed_so.subtotal, d("43200.00"));

    let proj_so = db
        .query_documents(&CompanyCode::new("US01"), Some("so"), None)
        .expect("query proj_documents");
    assert!(proj_so.iter().any(|doc| doc.doc_id == "SO-MARCUS-2026-01"));

    let master_so = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-MARCUS-2026-01"))
        .expect("MasterStore query")
        .expect("SalesOrderRecord persisted atomically");
    assert_eq!(master_so.data.customer_po.as_deref(), Some("KC-PO-8841"));

    // 5. Persist a real `pm.breakdown_reported` outage on WC-ASM-01 into TenantDb!
    let mut pm_ev = EventEnvelope::new(
        "US01",
        Some(PlantId::new("US-01")),
        "maint-lead",
        "pm",
        "pm",
        "PM-BD-2026-01",
        "pm.breakdown_reported",
        json!({
            "order": {
                "order_id": "PM-BD-2026-01",
                "equipment_id": "EQ-ASM-CRANE-01",
                "work_center_id": "WC-ASM-01",
                "plant": "US-01",
                "kind": "breakdown",
                "status": "in_progress",
                "scheduled_start": "2026-06-08",
                "scheduled_end": "2026-06-12",
                "description": "Overhead gantry crane hoist motor burnt out on WC-ASM-01"
            }
        }),
    );
    pm_ev.occurred_at = Utc.with_ymd_and_hms(2026, 6, 8, 6, 0, 0).unwrap();
    db.append(&[pm_ev]).expect("append pm.breakdown_reported");

    // 6. Hydrate WhatIfScenario::run_with_store_fork directly from live TenantDb!
    //    Prove:
    //    - DE-01 MD04 sees 88 VT-BRUSH-V4 (NOT 158!) & excludes 30 Q-stock
    //    - US-01 MD04 sees 560 VT-CABLE-400V (NOT 940!) & excludes 120 Q-stock
    //    - US-01 VT-MOTOR-132 sees 12 (2 + 10 MIGO 101) immediately -> covers 8-reel SO without buying more!
    //    - Persistent `pm.breakdown_reported` outage on WC-ASM-01 (June 8–12) is hydrated into APS!
    let planning_date = date(2026, 6, 8);
    let base_mrp = MrpInput {
        planning_date,
        calendar: cal(),
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-MCR-600"),
                plant: PlantId::new("US-01"),
                lead_days: 3,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: d("2800"),
            },
            MrpPart {
                part_id: PartId::new("VT-MOTOR-132"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: d("1240"),
            },
            MrpPart {
                part_id: PartId::new("VT-BRUSH-V4"),
                plant: PlantId::new("DE-01"),
                lead_days: 4,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: d("18.50"),
            },
            MrpPart {
                part_id: PartId::new("VT-CABLE-400V"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: d("14.50"),
            },
        ],
        bom_edges: vec![
            BomEdge {
                parent: PartId::new("VT-MCR-600"),
                child: PartId::new("VT-MOTOR-132"),
                qty_per: d("1"),
                scrap_rate: Decimal::ZERO,
            },
            BomEdge {
                parent: PartId::new("VT-MCR-600"),
                child: PartId::new("VT-CABLE-400V"),
                qty_per: d("60"),
                scrap_rate: Decimal::ZERO,
            },
        ],
        initial_stock: BTreeMap::new(), // Intentionally empty — MUST hydrate from live TenantDb!
        scheduled_receipts: vec![],
        independent_demands: vec![
            IndependentDemand {
                id: "SO-MARCUS-2026-01".into(),
                part_id: PartId::new("VT-MCR-600"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: date(2026, 6, 15),
                qty: d("8"),
            },
            IndependentDemand {
                id: "SO-DE-BRUSH-01".into(),
                part_id: PartId::new("VT-BRUSH-V4"),
                plant: PlantId::new("DE-01"),
                source: DemandSource::SalesOrder,
                due_date: date(2026, 6, 18),
                qty: d("100"),
            },
        ],
    };

    let wc_asm = WorkCenter::new(
        "WC-ASM-01",
        PlantId::new("US-01"),
        "VoltTrack Drive Assembly Bay",
        WorkCenterKind::Assembly,
        480,
        d("82"),
        d("32"),
        cal(),
    );
    let mut routings = BTreeMap::new();
    routings.insert(
        PartId::new("VT-MCR-600"),
        Routing {
            id: "RTG-VT-600".into(),
            part_id: PartId::new("VT-MCR-600"),
            revision: bomcad_erp_core::Revision::new("A"),
            plant: PlantId::new("US-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-ASM-01"),
                description: "Assemble Reel".into(),
                setup_minutes: d("30"),
                run_minutes_per_unit: d("120"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        },
    );
    let aps_cfg = ApsConfig::new(vec![wc_asm], routings, vec![]);

    // Inspect direct store hydration first
    let hydrated = hydrate_scenario_from_store(&base_mrp, Some(&aps_cfg), db.as_ref(), planning_date)
        .expect("hydrate_scenario_from_store");
    assert!(hydrated.saw_stock_events);
    assert_eq!(
        hydrated
            .mrp_v2_input
            .plant_initial_stock
            .get(&(PartId::new("VT-BRUSH-V4"), PlantId::new("DE-01")))
            .copied(),
        Some(d("88")),
        "DE-01 must hydrate 88 VT-BRUSH-V4 (NOT 158 pooled, NOT 118 with Q-stock!)"
    );
    assert_eq!(
        hydrated
            .mrp_v2_input
            .plant_initial_stock
            .get(&(PartId::new("VT-CABLE-400V"), PlantId::new("US-01")))
            .copied(),
        Some(d("560")),
        "US-01 must hydrate 560 VT-CABLE-400V (NOT 940 pooled, NOT 680 with Q-stock!)"
    );
    assert_eq!(
        hydrated
            .mrp_v2_input
            .plant_initial_stock
            .get(&(PartId::new("VT-MOTOR-132"), PlantId::new("US-01")))
            .copied(),
        Some(d("12")),
        "US-01 VT-MOTOR-132 must immediately reflect MIGO 101 receipt (2 + 10 = 12)!"
    );
    assert_eq!(
        hydrated.excluded_q_stock_balances.get(&(
            PartId::new("VT-BRUSH-V4"),
            PlantId::new("DE-01"),
            "WBS-SIEMENS-01".to_string()
        )),
        Some(&d("30")),
        "ProjectQStock must be explicitly excluded from unrestricted!"
    );
    assert_eq!(
        hydrated.hydrated_pm_outages.len(),
        1,
        "persistent pm.breakdown_reported outage must hydrate into APS!"
    );
    assert_eq!(hydrated.hydrated_pm_outages[0].order_id, "PM-BD-2026-01");
    assert!(hydrated.hydrated_pm_outages[0].is_breakdown);

    // Run live WhatIfScenario::run_with_store_fork!
    let what_if = WhatIfScenario::new("Marcus Live Store + Rush Order", base_mrp)
        .with_aps(aps_cfg)
        .add_rush_order(IndependentDemand {
            id: "SO-RUSH-02".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 17),
            qty: d("6"),
        })
        .run_with_store_fork(db.as_ref())
        .expect("run_with_store_fork");

    // Verify MD04 in live baseline:
    // - DE-01 VT-BRUSH-V4 opening stock row is strictly 88 (so demand 100 plans exactly 12, NOT 0!)
    let de_brush_md04 = what_if
        .baseline_mrp
        .md04_by_key
        .get(&PlantPartKey::unrestricted("VT-BRUSH-V4", "DE-01"))
        .expect("DE-01 VT-BRUSH-V4 MD04");
    assert_eq!(de_brush_md04.rows[0].kind, Md04ElementKind::Stock);
    assert_eq!(de_brush_md04.rows[0].available_qty, d("88"));
    let de_brush_planned: Decimal = what_if
        .baseline_mrp
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-BRUSH-V4" && o.plant.as_str() == "DE-01")
        .map(|o| o.qty)
        .sum();
    assert_eq!(
        de_brush_planned,
        d("12"),
        "DE-01 has 88 stock vs 100 demand -> must plan 12 (never borrow US-01's 70 or Q-stock 30!)"
    );

    // - US-01 VT-CABLE-400V opening stock row is strictly 560 (8 reels * 60 m = 480 m -> covered by 560, 0 planned!)
    let us_cable_md04 = what_if
        .baseline_mrp
        .md04_by_key
        .get(&PlantPartKey::unrestricted("VT-CABLE-400V", "US-01"))
        .expect("US-01 VT-CABLE-400V MD04");
    assert_eq!(us_cable_md04.rows[0].available_qty, d("560"));

    // - US-01 VT-MOTOR-132 has 12 after MIGO 101: baseline needs 8 (0 planned); rush scenario needs 8+6=14 (plans 2!)
    let base_motor_planned: Decimal = what_if
        .baseline_mrp
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-MOTOR-132")
        .map(|o| o.qty)
        .sum();
    let scen_motor_planned: Decimal = what_if
        .scenario_mrp
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-MOTOR-132")
        .map(|o| o.qty)
        .sum();
    assert_eq!(base_motor_planned, Decimal::ZERO, "MIGO 101 12 motors cover 8-unit SO");
    assert_eq!(scen_motor_planned, d("2"), "rush 6 units -> 14 needed - 12 on hand = 2 motors");

    // - Persistent pm.breakdown_reported outage on WC-ASM-01 (June 8-12) forces APS operations
    //   for VT-MCR-600 to start ONLY after June 12 (first open business day June 15)!
    let base_aps = what_if.baseline_aps.expect("baseline APS scheduled");
    let asm_ops: Vec<_> = base_aps
        .operations
        .iter()
        .filter(|op| op.work_center_id.as_str() == "WC-ASM-01")
        .collect();
    assert!(!asm_ops.is_empty(), "WC-ASM-01 must have scheduled operations");
    for op in &asm_ops {
        assert!(
            op.start_date > date(2026, 6, 12),
            "WC-ASM-01 breakdown outage June 8-12 must block scheduling during outage; op started {}",
            op.start_date
        );
    }
}

#[test]
fn customer_marcus_mrp_sap_pp_rules_md07_fast_parity_and_3d_configurator() {
    let planning_date = date(2026, 6, 1);

    // Build comprehensive multi-plant SAP PP MRP II scenario covering:
    //  1. SOBSL=40 STO transfer (DE-01 pulls VT-HUB-600 from US-01 with 3-day transit) -> propagates demand to US-01!
    //  2. Strategy 40 forecast consumption (VT-STRAT40: Forecast 100 + SO 40 -> plans 100, NOT 140!)
    //  3. FX discrete lot splitting (VT-FX-GEAR: net req 25 with FX=10 -> 3 discrete orders of 10 = 30!)
    //  4. FXHOR planning time fence firming (VT-FXHOR: 10 working-day fence pushes new proposal outside fence + preserves firmed order!)
    //  5. SOBSL=50 phantom blow-through (VT-PHANTOM-SUB -> 0 planned orders for phantom, direct demand on VT-PHANTOM-RAW!)
    //  6. SOBSL=30 subcontracting (VT-SUBCON-SHAFT Buy with vendor VEND-COAT -> explodes VT-RAW-BAR to vendor!)
    //  7. Iterative OMDU rescheduling (VT-OMDU-VALVE has existing PO arriving late -> Expedite exception, ZERO double-ordering!)
    //  8. Multi-plant + WBS Q-stock segment isolation (VT-BRUSH-V4 DE-01=88 vs US-01=70 + WBS Q-stock!)
    let mut input = MrpV2Input::new(planning_date, cal())
        .with_rescheduling_horizon_days(30)
        .with_isolate_wbs_segments(true)
        // --- 1. SOBSL=40 STO chain: DE-01 Transfer from US-01 (Make) -> US-01 Buy raw ---
        .with_part(
            MrpPartV2::new(
                "VT-HUB-600",
                "DE-01",
                MakeOrBuyV2::Transfer {
                    source_plant: PlantId::new("US-01"),
                    transit_days: 3,
                },
                3,
                d("420"),
            )
            .with_mrp_controller("D01"),
        )
        .with_part(
            MrpPartV2::new("VT-HUB-600", "US-01", MakeOrBuyV2::Make, 4, d("400"))
                .with_mrp_controller("M01"),
        )
        .with_part(
            MrpPartV2::new("VT-HUB-CASTING", "US-01", MakeOrBuyV2::Buy, 5, d("180"))
                .with_mrp_controller("B01"),
        )
        // --- 2. Strategy 40 Forecast Consumption ---
        .with_part(
            MrpPartV2::new("VT-STRAT40", "US-01", MakeOrBuyV2::Make, 2, d("500"))
                .with_mrp_controller("M01")
                .with_planning_strategy(PlanningStrategy::PlanningWithFinalAssembly40 {
                    backward_days: 10,
                    forward_days: 10,
                }),
        )
        // --- 3. FX Discrete Lot Splitting ---
        .with_part(
            MrpPartV2::new("VT-FX-GEAR", "US-01", MakeOrBuyV2::Buy, 3, d("90"))
                .with_mrp_controller("B01")
                .with_lot_sizing(LotSizingRule::FixedOrderQty(d("10"))),
        )
        // --- 4. FXHOR Firming Fence ---
        .with_part(
            MrpPartV2::new("VT-FXHOR", "US-01", MakeOrBuyV2::Make, 2, d("300"))
                .with_mrp_controller("M01")
                .with_planning_time_fence_days(10),
        )
        // --- 5. SOBSL=50 Phantom Blow-Through ---
        .with_part(
            MrpPartV2::new("VT-TOP-ASSY", "US-01", MakeOrBuyV2::Make, 2, d("900"))
                .with_mrp_controller("M01"),
        )
        .with_part(
            MrpPartV2::new("VT-PHANTOM-SUB", "US-01", MakeOrBuyV2::Make, 1, d("0"))
                .with_mrp_controller("M01")
                .with_phantom(true),
        )
        .with_part(
            MrpPartV2::new("VT-PHANTOM-RAW", "US-01", MakeOrBuyV2::Buy, 3, d("25"))
                .with_mrp_controller("B01"),
        )
        // --- 6. SOBSL=30 Subcontracting ---
        .with_part(
            MrpPartV2::new("VT-SUBCON-SHAFT", "US-01", MakeOrBuyV2::Buy, 5, d("140"))
                .with_mrp_controller("B01")
                .with_subcontract_vendor("VEND-MILWAUKEE-COAT"),
        )
        .with_part(
            MrpPartV2::new("VT-RAW-BAR", "US-01", MakeOrBuyV2::Buy, 4, d("35"))
                .with_mrp_controller("B01"),
        )
        // --- 7. Iterative OMDU Rescheduling ---
        .with_part(
            MrpPartV2::new("VT-OMDU-VALVE", "US-01", MakeOrBuyV2::Buy, 5, d("65"))
                .with_mrp_controller("B01"),
        )
        // --- 8. Strict multi-plant + WBS isolation ---
        .with_part(
            MrpPartV2::new("VT-BRUSH-V4", "US-01", MakeOrBuyV2::Buy, 4, d("18.50"))
                .with_mrp_controller("M01"),
        )
        .with_part(
            MrpPartV2::new("VT-BRUSH-V4", "DE-01", MakeOrBuyV2::Buy, 4, d("18.50"))
                .with_mrp_controller("D01"),
        )
        .with_part(
            MrpPartV2::new("VT-CABLE-400V", "US-01", MakeOrBuyV2::Buy, 5, d("14.50"))
                .with_mrp_controller("B01"),
        )
        .with_part(
            MrpPartV2::new("VT-CABLE-400V", "DE-01", MakeOrBuyV2::Buy, 5, d("14.50"))
                .with_mrp_controller("D01"),
        )
        .with_part(
            MrpPartV2::new("VT-CABLE-400V", "MX-01", MakeOrBuyV2::Buy, 5, d("14.50"))
                .with_mrp_controller("X01"),
        )
        // Strict per-plant unrestricted stock
        .with_plant_stock("VT-BRUSH-V4", "US-01", d("70"))
        .with_plant_stock("VT-BRUSH-V4", "DE-01", d("88"))
        .with_segment_stock(
            PlantPartKey::project_wbs("VT-BRUSH-V4", "DE-01", "WBS-SIEMENS-01"),
            d("30"),
        )
        .with_plant_stock("VT-CABLE-400V", "US-01", d("560"))
        .with_plant_stock("VT-CABLE-400V", "DE-01", d("200"))
        .with_plant_stock("VT-CABLE-400V", "MX-01", d("180"))
        // Firmed planned order inside FXHOR fence
        .with_firmed_planned_orders(vec![PlannedOrder {
            id: "FIRM-FXHOR-01".into(),
            part_id: PartId::new("VT-FXHOR"),
            plant: PlantId::new("US-01"),
            kind: PlannedOrderKind::Make,
            llc: 0,
            start_date: date(2026, 6, 3),
            due_date: date(2026, 6, 5),
            qty: d("10"),
            estimated_cost: d("3000"),
        }]);

    // BOM edges
    input.bom_edges = vec![
        BomEdge {
            parent: PartId::new("VT-HUB-600"),
            child: PartId::new("VT-HUB-CASTING"),
            qty_per: d("1"),
            scrap_rate: Decimal::ZERO,
        },
        BomEdge {
            parent: PartId::new("VT-TOP-ASSY"),
            child: PartId::new("VT-PHANTOM-SUB"),
            qty_per: d("1"),
            scrap_rate: Decimal::ZERO,
        },
        BomEdge {
            parent: PartId::new("VT-PHANTOM-SUB"),
            child: PartId::new("VT-PHANTOM-RAW"),
            qty_per: d("3"),
            scrap_rate: Decimal::ZERO,
        },
        BomEdge {
            parent: PartId::new("VT-SUBCON-SHAFT"),
            child: PartId::new("VT-RAW-BAR"),
            qty_per: d("2"),
            scrap_rate: Decimal::ZERO,
        },
    ];

    // Existing PO for OMDU rescheduling: arrives June 24, but demand is June 15 (within 30-day OMDU horizon -> Expedite, zero double-order!)
    input.scheduled_receipts = vec![ScheduledReceipt {
        id: "PO-OMDU-5501".into(),
        part_id: PartId::new("VT-OMDU-VALVE"),
        plant: PlantId::new("US-01"),
        source: SupplySource::PurchaseOrder,
        due_date: date(2026, 6, 24),
        qty: d("50"),
    }];

    // Independent demands
    input.independent_demands = vec![
        // 1. STO transfer demand at DE-01 -> propagates to US-01!
        IndependentDemand {
            id: "SO-DE-HUB-01".into(),
            part_id: PartId::new("VT-HUB-600"),
            plant: PlantId::new("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 25),
            qty: d("15"),
        },
        // 2. Strategy 40: Forecast 100 + SO 40 -> plans 100 (NOT 140!)
        IndependentDemand {
            id: "PIR-S40-JUN".into(),
            part_id: PartId::new("VT-STRAT40"),
            plant: PlantId::new("US-01"),
            source: DemandSource::Forecast,
            due_date: date(2026, 6, 22),
            qty: d("100"),
        },
        IndependentDemand {
            id: "SO-S40-01".into(),
            part_id: PartId::new("VT-STRAT40"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 22),
            qty: d("40"),
        },
        // 3. FX discrete lot splitting: 25 net req -> 3 orders of 10
        IndependentDemand {
            id: "SO-FX-25".into(),
            part_id: PartId::new("VT-FX-GEAR"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 18),
            qty: d("25"),
        },
        // 4. FXHOR: demand 25 on June 8 (inside 10-working-day fence ending June 15) -> 10 covered by firmed order, remaining 15 pushed past fence!
        IndependentDemand {
            id: "SO-FXHOR-01".into(),
            part_id: PartId::new("VT-FXHOR"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 8),
            qty: d("25"),
        },
        // 5. SOBSL=50 phantom blow-through: 10 VT-TOP-ASSY -> 0 VT-PHANTOM-SUB, 30 VT-PHANTOM-RAW
        IndependentDemand {
            id: "SO-PHANTOM-01".into(),
            part_id: PartId::new("VT-TOP-ASSY"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 22),
            qty: d("10"),
        },
        // 6. SOBSL=30 subcontracting: 12 VT-SUBCON-SHAFT -> 24 VT-RAW-BAR
        IndependentDemand {
            id: "SO-SUBCON-01".into(),
            part_id: PartId::new("VT-SUBCON-SHAFT"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 24),
            qty: d("12"),
        },
        // 7. OMDU rescheduling: demand 50 on June 15 covered by PO-OMDU-5501 (arriving June 24) -> Expedite, 0 new planned orders!
        IndependentDemand {
            id: "SO-OMDU-01".into(),
            part_id: PartId::new("VT-OMDU-VALVE"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 15),
            qty: d("50"),
        },
        // 8. Multi-plant isolation verification
        IndependentDemand {
            id: "SO-DE-BRUSH-ISO".into(),
            part_id: PartId::new("VT-BRUSH-V4"),
            plant: PlantId::new("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 20),
            qty: d("100"),
        },
        IndependentDemand {
            id: "SO-US-CABLE-ISO".into(),
            part_id: PartId::new("VT-CABLE-400V"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 20),
            qty: d("600"),
        },
    ];

    // Execute canonical `run_mrp_v2` AND parallel `run_fast_multiplant_mrp_v2`!
    let mrp_out = run_mrp_v2(&input).expect("run_mrp_v2");
    let fast_out = run_fast_multiplant_mrp_v2(&input).expect("run_fast_multiplant_mrp_v2");

    // --- Assertion 1: SOBSL=40 STO transfer propagates dependent demand to US-01! ---
    let sto_orders: Vec<_> = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-HUB-600" && o.plant.as_str() == "DE-01")
        .collect();
    assert_eq!(sto_orders.len(), 1);
    assert_eq!(
        sto_orders[0].kind,
        PlannedOrderKind::Transfer {
            source_plant: PlantId::new("US-01"),
        }
    );
    assert_eq!(sto_orders[0].qty, d("15"));

    let us_hub_orders: Vec<_> = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-HUB-600" && o.plant.as_str() == "US-01")
        .collect();
    assert_eq!(us_hub_orders.len(), 1, "STO must propagate Make demand to source_plant US-01");
    assert_eq!(us_hub_orders[0].kind, PlannedOrderKind::Make);
    assert_eq!(us_hub_orders[0].qty, d("15"));
    assert!(
        us_hub_orders[0].due_date <= sto_orders[0].start_date,
        "source plant due date {} must precede STO departure {}",
        us_hub_orders[0].due_date,
        sto_orders[0].start_date
    );

    let casting_qty: Decimal = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-HUB-CASTING" && o.plant.as_str() == "US-01")
        .map(|o| o.qty)
        .sum();
    assert_eq!(casting_qty, d("15"), "US-01 hub Make must explode to VT-HUB-CASTING");

    // --- Assertion 2: Strategy 40 forecast consumption (Forecast 100 + SO 40 -> plans 100, NOT 140!) ---
    let strat40_qty: Decimal = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-STRAT40")
        .map(|o| o.qty)
        .sum();
    assert_eq!(
        strat40_qty,
        d("100"),
        "Strategy 40 MUST consume 40 of 100 forecast -> plan 100, NEVER 140!"
    );
    assert!(
        mrp_out
            .forecast_consumptions
            .iter()
            .any(|fc| fc.part_id.as_str() == "VT-STRAT40" && fc.consumed_qty == d("40")),
        "ForecastConsumption audit trail must record 40 consumed"
    );

    // --- Assertion 3: FX discrete lot splitting (25 net req with FX=10 -> three 10-ea orders!) ---
    let fx_orders: Vec<_> = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-FX-GEAR")
        .collect();
    assert_eq!(
        fx_orders.len(),
        3,
        "FX=10 on 25 net req must split into 3 discrete orders of 10: {fx_orders:?}"
    );
    assert!(fx_orders.iter().all(|o| o.qty == d("10")));

    // --- Assertion 4: FXHOR firming preserves firmed order & pushes new proposal past fence ---
    let fxhor_orders: Vec<_> = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-FXHOR")
        .collect();
    assert!(
        fxhor_orders.iter().any(|o| o.id == "FIRM-FXHOR-01" && o.qty == d("10")),
        "Firmed order FIRM-FXHOR-01 must be preserved untouched: {fxhor_orders:?}"
    );
    let new_fxhor: Vec<_> = fxhor_orders
        .iter()
        .filter(|o| o.id != "FIRM-FXHOR-01")
        .collect();
    assert_eq!(new_fxhor.len(), 1);
    assert_eq!(new_fxhor[0].qty, d("15"));
    let fence_end = cal().add_working_days(planning_date, 10);
    assert!(
        new_fxhor[0].due_date > fence_end,
        "New proposal inside FXHOR must be pushed past fence end {fence_end}; got {}",
        new_fxhor[0].due_date
    );

    // --- Assertion 5: SOBSL=50 phantom blow-through ---
    let phantom_orders: Vec<_> = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-PHANTOM-SUB")
        .collect();
    assert!(
        phantom_orders.is_empty(),
        "SOBSL=50 phantom assembly must produce ZERO planned orders"
    );
    let phantom_raw_qty: Decimal = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-PHANTOM-RAW")
        .map(|o| o.qty)
        .sum();
    assert_eq!(phantom_raw_qty, d("30"), "10 top * 3 raw per phantom = 30");

    // --- Assertion 6: SOBSL=30 subcontracting ---
    assert!(
        mrp_out.subcontract_orders.iter().any(|sc| {
            sc.part_id.as_str() == "VT-SUBCON-SHAFT"
                && sc.vendor_id == "VEND-MILWAUKEE-COAT"
                && sc.qty == d("12")
        }),
        "SOBSL=30 must emit SubcontractPlannedOrder for VEND-MILWAUKEE-COAT"
    );
    let subcon_bar_qty: Decimal = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-RAW-BAR")
        .map(|o| o.qty)
        .sum();
    assert_eq!(subcon_bar_qty, d("24"), "12 subcontracted shafts * 2 bars = 24");

    // --- Assertion 7: Iterative OMDU rescheduling (ZERO double-ordering!) ---
    let omdu_new_orders: Vec<_> = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-OMDU-VALVE")
        .collect();
    assert!(
        omdu_new_orders.is_empty(),
        "OMDU must expedite existing PO-OMDU-5501 with ZERO double-ordering: {omdu_new_orders:?}"
    );
    assert!(
        mrp_out.rescheduled_receipts.iter().any(|r| {
            r.receipt_id == "PO-OMDU-5501"
                && r.action == MrpExceptionKind::Expedite
                && r.recommended_date == Some(date(2026, 6, 15))
        }),
        "OMDU must recommend expediting PO-OMDU-5501 to 2026-06-15: {:?}",
        mrp_out.rescheduled_receipts
    );

    // --- Assertion 8: Strict multi-plant isolation in MD04 ---
    let de_brush_md04 = &mrp_out.md04_by_key[&PlantPartKey::unrestricted("VT-BRUSH-V4", "DE-01")];
    assert_eq!(de_brush_md04.rows[0].available_qty, d("88"), "DE-01 sees 88 (NOT 158)");
    let us_cable_md04 = &mrp_out.md04_by_key[&PlantPartKey::unrestricted("VT-CABLE-400V", "US-01")];
    assert_eq!(us_cable_md04.rows[0].available_qty, d("560"), "US-01 sees 560 (NOT 940)");
    let us_cable_planned: Decimal = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str() == "VT-CABLE-400V" && o.plant.as_str() == "US-01")
        .map(|o| o.qty)
        .sum();
    assert_eq!(us_cable_planned, d("40"), "600 demand - 560 US-01 stock = 40 (never steals DE/MX!)");

    // --- Assertion 9: MD07 Controller Cockpit filtered by DISPO & Plant ---
    let cockpit_m01 = build_md07_cockpit(&mrp_out, Some("M01"), Some("US-01"));
    assert!(!cockpit_m01.rows.is_empty());
    assert!(cockpit_m01.rows.iter().all(|r| {
        r.mrp_controller.as_deref() == Some("M01") && r.plant_id.as_str() == "US-01"
    }));
    assert!(cockpit_m01.total_convertible_wo_orders > 0);

    let cockpit_b01 = build_md07_cockpit(&mrp_out, Some("B01"), Some("US-01"));
    assert!(cockpit_b01.rows.iter().all(|r| r.mrp_controller.as_deref() == Some("B01")));
    assert!(cockpit_b01.total_convertible_pr_orders > 0);
    // OMDU valve row must carry Warning/Expedite (SAP exception group 4)
    let valve_row = cockpit_b01
        .rows
        .iter()
        .find(|r| r.part_id.as_str() == "VT-OMDU-VALVE")
        .expect("VT-OMDU-VALVE in B01 MD07 cockpit");
    assert!(valve_row.group_count(4) >= 1, "expected SAP group 4 Expedite exception");
    assert_ne!(valve_row.action_priority, Md07ActionPriority::Healthy);

    // --- Assertion 10: `run_fast_multiplant_mrp_v2` 100% parity with `run_mrp_v2`! ---
    assert_eq!(
        fast_out.planned_orders, mrp_out.planned_orders,
        "run_fast_multiplant_mrp_v2 planned_orders MUST match run_mrp_v2 identically!"
    );
    assert_eq!(
        fast_out.exceptions, mrp_out.exceptions,
        "run_fast_multiplant_mrp_v2 exceptions MUST match run_mrp_v2 identically!"
    );
    assert_eq!(
        fast_out.forecast_consumptions, mrp_out.forecast_consumptions,
        "run_fast_multiplant_mrp_v2 forecast_consumptions MUST match run_mrp_v2!"
    );
    assert_eq!(
        fast_out.subcontract_orders, mrp_out.subcontract_orders,
        "run_fast_multiplant_mrp_v2 subcontract_orders MUST match run_mrp_v2!"
    );
    assert_eq!(
        fast_out.rescheduled_receipts, mrp_out.rescheduled_receipts,
        "run_fast_multiplant_mrp_v2 rescheduled_receipts MUST match run_mrp_v2!"
    );
    assert_eq!(fast_out.md04_by_key, mrp_out.md04_by_key);

    // --- Assertion 11: Real `bomcad-configurator` 3D clash blocking via `bomcad-fit`! ---
    let (vt_model, vt_builder) = volttrack_family();
    let cpq = ConfiguredQuoteEngine::new();

    // Clashing combination: IEC132 + Compact bracket + 400mm drum -> passes declarative rules,
    // BLOCKED by real 3D solid intersection check!
    let clashing_cfg = ConfigurationInput::new()
        .with("drum_diameter_mm", 400)
        .with("motor_frame", "IEC132")
        .with("bracket_profile", "Compact")
        .with("travel_length_m", 50)
        .with("voltage", "400V")
        .with("slip_ring_poles", 8)
        .with("atex_zone", "None");
    let blocked_quote = cpq
        .configure_and_verify(&vt_model, &vt_builder, &clashing_cfg)
        .expect("3D geometry check executes");
    assert_eq!(blocked_quote.status, QuoteStatus::BlockedByGeometry);
    assert!(!blocked_quote.is_verified());
    let motor_base_hit = blocked_quote
        .violations
        .iter()
        .find(|v| v.spec_id == "VT-FIT-MOTOR-BASE")
        .expect("real bomcad-fit must detect VT-FIT-MOTOR-BASE clash");
    assert_eq!(motor_base_hit.fit_state, "cuts");
    assert!(motor_base_hit.gap_mm < -20.0);
    assert!(motor_base_hit.interference_mm3 > 0.0);

    // Valid ATEX Zone 1 quote clears all 6 real 3D fit checks!
    let valid_cfg = ConfigurationInput::new()
        .with("drum_diameter_mm", 600)
        .with("motor_frame", "IEC132")
        .with("bracket_profile", "Standard")
        .with("travel_length_m", 100)
        .with("voltage", "400V")
        .with("slip_ring_poles", 8)
        .with("atex_zone", "Zone1");
    let verified_quote = cpq
        .configure_and_verify(&vt_model, &vt_builder, &valid_cfg)
        .expect("valid ATEX Zone 1 quote");
    assert_eq!(verified_quote.status, QuoteStatus::Verified);
    assert!(verified_quote.is_verified());
    assert!(verified_quote.fit_results.iter().all(|f| f.passed));
}
