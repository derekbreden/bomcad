use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventFilter, EventStore, PartId, PlantId, Qty, Revision,
    StorageLocation, Unit,
};
use bomcad_ledger::inventory_service::build_tenant_ledger_policy;
use bomcad_ledger::{LedgerService, MovementRequest};
use bomcad_master::{
    BomLineRecord, BomRecord, BusinessProfile, CompanyRecord, ItemKind, ItemRecord, MasterStore,
    PlantRecord, WorkOrderRecord,
};
use bomcad_ops::service::OpsCaller;
use bomcad_ops::service::work_orders::{CreateWorkOrderBody, create_work_order};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::json;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn setup_trial_db(dir: &std::path::Path, name: &str) -> Arc<TenantDb> {
    let db = Arc::new(TenantDb::open(dir.join(name)).expect("open file-backed tenant db"));
    let co = CompanyCode::new("US01");
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(
            tx,
            &CompanyRecord {
                company_code: co.clone(),
                legal_name: "Cedar Valve & Pump".into(),
                business_profile: BusinessProfile::EnterpriseMfg,
                base_currency: Currency::USD,
                fiscal_year_start_month: 1,
                tax_id: String::new(),
                street: String::new(),
                city: String::new(),
                state: String::new(),
                postal_code: String::new(),
                country_iso2: "US".into(),
                phone: None,
                email: None,
                website: None,
                remit_to_note: None,
                logo_base64: None,
                show_barcode: false,
                multi_entity_group_id: None,
            },
        )?;
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Main Plant",
            "country_iso2": "US",
            "timezone": "UTC",
            "calendar_code": "STD"
        }))
        .unwrap();
        MasterStore::create(tx, &plant)?;
        for (id, kind, rev) in [
            ("ASM-MAIN", ItemKind::Manufactured, "B"),
            ("PH-SUB", ItemKind::Manufactured, "A"),
            ("LEAF-B", ItemKind::Purchased, "A"),
        ] {
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new(id),
                    company: co.clone(),
                    sku: id.into(),
                    name: id.into(),
                    description: String::new(),
                    kind,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(10),
                    default_sell_price: Decimal::from(50),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: Some("fifo".into()),
                    plant_mrp: BTreeMap::new(),
                    revision: Some(Revision::new(rev)),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
        }
        let line = |part: &str, qty: i64, is_phantom: bool| BomLineRecord {
            component_item_id: PartId::new(part),
            qty_per: Decimal::from(qty),
            unit: Unit::Ea,
            is_phantom,
            is_optional: false,
            operation_seq: None,
            effective_from: None,
            effective_to: None,
            fixed_qty: false,
            component_scrap_pct: Decimal::ZERO,
            alt_group: None,
            usage_probability_pct: Some(Decimal::from(100)),
            is_co_product: false,
            is_by_product: false,
        };
        MasterStore::create(
            tx,
            &BomRecord {
                id: "BOM-MAIN-P100-B".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                parent_item_id: PartId::new("ASM-MAIN"),
                revision: Revision::new("B"),
                alt_bom: "01".into(),
                valid_from: Some(d(2026, 1, 1)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![line("PH-SUB", 2, true)],
            },
        )?;
        MasterStore::create(
            tx,
            &BomRecord {
                id: "BOM-PH-SUB-P100".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                parent_item_id: PartId::new("PH-SUB"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![line("LEAF-B", 3, false)],
            },
        )?;
        Ok(())
    })
    .expect("seed trial db");

    let admin = Actor::system_admin("planner");
    let policy = build_tenant_ledger_policy(&db, &co, "seed").expect("policy");
    let receipt = MovementRequest::goods_receipt_po(
        co,
        PlantId::new("P100"),
        StorageLocation::new("WH-MKE"),
        PartId::new("LEAF-B"),
        Qty::new(Decimal::from(25), Unit::Ea),
        Decimal::from(10),
        d(2026, 12, 1),
        "PO-SEED",
    );
    LedgerService::post_movement(db.as_ref(), &admin, &policy, receipt).expect("seed stock");
    db
}

#[test]
fn concurrent_work_order_releases_never_exceed_available_stock_and_rollback_atomically() {
    let uniq = format!(
        "bomcad_wo_race_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let td = std::env::temp_dir().join(uniq);
    std::fs::create_dir_all(&td).expect("create temp dir");

    // Five concurrent two-planner trials: 25 LEAF-B available, two 3-unit jobs (18 each = 36).
    for trial in 0..5 {
        let db = setup_trial_db(&td, &format!("race_{trial}.sqlite"));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for wo_num in 1..=2 {
            let db_c = Arc::clone(&db);
            let b_c = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let admin = Actor::system_admin(format!("planner-{wo_num}"));
                let caller = OpsCaller {
                    actor: &admin,
                    is_agent: false,
                };
                let req: CreateWorkOrderBody = serde_json::from_value(json!({
                    "id": format!("WO-RACE-{wo_num}"),
                    "company": "US01",
                    "plant_id": "P100",
                    "item_id": "ASM-MAIN",
                    "qty_ordered": "3",
                    "start_date": "2026-12-14",
                    "due_date": "2026-12-20",
                    "auto_release": true
                }))
                .unwrap();
                b_c.wait();
                create_work_order(&db_c, caller, req)
            }));
        }
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let ok_count = results.iter().filter(|r| r.is_ok()).count();
        let err_count = results.iter().filter(|r| r.is_err()).count();
        assert_eq!(ok_count, 1, "trial {trial}: expected 1 release, got {results:?}");
        assert_eq!(err_count, 1, "trial {trial}: expected 1 MISSING_PARTS rejection");
        let err_msg = results
            .iter()
            .find_map(|r| r.as_ref().err())
            .unwrap()
            .to_string();
        assert!(
            err_msg.contains("short of available stock"),
            "trial {trial}: unexpected rejection reason: {err_msg}"
        );
    }

    // Injecting a SQLite abort on `wo.released` during `auto_release=true` rolls back
    // `wo.created` and the master WorkOrderRecord atomically.
    let db_fail = setup_trial_db(&td, "fail_release.sqlite");
    db_fail
        .with_writer_tx(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER abort_wo_release BEFORE INSERT ON events \
                 WHEN NEW.event_type = 'wo.released' \
                 BEGIN SELECT RAISE(ABORT, 'injected release failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    let admin = Actor::system_admin("planner");
    let req: CreateWorkOrderBody = serde_json::from_value(json!({
        "id": "WO-ATOMIC-FAIL",
        "company": "US01",
        "plant_id": "P100",
        "item_id": "ASM-MAIN",
        "qty_ordered": "1",
        "start_date": "2026-12-14",
        "due_date": "2026-12-20",
        "auto_release": true
    }))
    .unwrap();
    let err = create_work_order(
        &db_fail,
        OpsCaller {
            actor: &admin,
            is_agent: false,
        },
        req,
    )
    .expect_err("injected release failure must fail create_work_order");
    assert!(err.to_string().contains("injected release failure"), "{err}");

    let wo_events = db_fail
        .query(&EventFilter {
            company: Some(CompanyCode::new("US01")),
            aggregate_type: Some("wo".into()),
            aggregate_id: Some("WO-ATOMIC-FAIL".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(wo_events.is_empty(), "wo.created must roll back: {wo_events:?}");
    let master_rec = db_fail
        .with_reader(|c| MasterStore::get::<WorkOrderRecord>(c, "WO-ATOMIC-FAIL"))
        .unwrap();
    assert!(master_rec.is_none());
    let _ = std::fs::remove_dir_all(&td);
}

#[test]
fn phantom_bom_cycle_and_missing_effective_phantom_bom_fail_work_order_creation() {
    let uniq = format!(
        "bomcad_wo_phantom_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let td = std::env::temp_dir().join(uniq);
    std::fs::create_dir_all(&td).expect("create temp dir");
    let db = setup_trial_db(&td, "phantom.sqlite");
    let co = CompanyCode::new("US01");

    let line = |part: &str, qty: i64, is_phantom: bool| BomLineRecord {
        component_item_id: PartId::new(part),
        qty_per: Decimal::from(qty),
        unit: Unit::Ea,
        is_phantom,
        is_optional: false,
        operation_seq: None,
        effective_from: None,
        effective_to: None,
        fixed_qty: false,
        component_scrap_pct: Decimal::ZERO,
        alt_group: None,
        usage_probability_pct: Some(Decimal::from(100)),
        is_co_product: false,
        is_by_product: false,
    };

    db.with_writer_tx(|tx| {
        for (id, kind) in [
            ("ASM-MISSING-PH", ItemKind::Manufactured),
            ("PH-NO-BOM", ItemKind::Phantom),
            ("ASM-CYC", ItemKind::Manufactured),
            ("PH-CYC-A", ItemKind::Phantom),
            ("PH-CYC-B", ItemKind::Phantom),
        ] {
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new(id),
                    company: co.clone(),
                    sku: id.into(),
                    name: id.into(),
                    description: String::new(),
                    kind,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(10),
                    default_sell_price: Decimal::from(50),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: Some("fifo".into()),
                    plant_mrp: BTreeMap::new(),
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
        }
        MasterStore::create(
            tx,
            &BomRecord {
                id: "BOM-MISSING-PH".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                parent_item_id: PartId::new("ASM-MISSING-PH"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![line("PH-NO-BOM", 1, true)],
            },
        )?;
        MasterStore::create(
            tx,
            &BomRecord {
                id: "BOM-CYC-TOP".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                parent_item_id: PartId::new("ASM-CYC"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![line("PH-CYC-A", 1, true)],
            },
        )?;
        MasterStore::create(
            tx,
            &BomRecord {
                id: "BOM-CYC-A".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                parent_item_id: PartId::new("PH-CYC-A"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![line("PH-CYC-B", 1, true)],
            },
        )?;
        MasterStore::create(
            tx,
            &BomRecord {
                id: "BOM-CYC-B".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                parent_item_id: PartId::new("PH-CYC-B"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![line("PH-CYC-A", 1, true)],
            },
        )?;
        Ok(())
    })
    .unwrap();

    let admin = Actor::system_admin("planner");
    let caller = OpsCaller {
        actor: &admin,
        is_agent: false,
    };

    let missing_err = create_work_order(
        &db,
        caller,
        serde_json::from_value(json!({
            "id": "WO-MISS-PH",
            "company": "US01",
            "plant_id": "P100",
            "item_id": "ASM-MISSING-PH",
            "qty_ordered": "1",
            "start_date": "2026-12-14",
            "due_date": "2026-12-20",
            "auto_release": false
        }))
        .unwrap(),
    )
    .expect_err("missing phantom BOM must reject WO creation");
    assert!(
        missing_err.to_string().contains("no effective BOM"),
        "{missing_err}"
    );

    let cyc_err = create_work_order(
        &db,
        caller,
        serde_json::from_value(json!({
            "id": "WO-CYC-PH",
            "company": "US01",
            "plant_id": "P100",
            "item_id": "ASM-CYC",
            "qty_ordered": "1",
            "start_date": "2026-12-14",
            "due_date": "2026-12-20",
            "auto_release": false
        }))
        .unwrap(),
    )
    .expect_err("cyclic phantom BOM must reject WO creation");
    assert!(
        cyc_err.to_string().contains("Cyclic phantom BOM"),
        "{cyc_err}"
    );
    let _ = std::fs::remove_dir_all(&td);
}
