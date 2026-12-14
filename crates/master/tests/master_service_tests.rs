use bomcad_erp_core::{Actor, CompanyCode, Role};
use bomcad_master::{
    AccountsListParams, ApplyCoaTemplateRequest, BusinessProfile, MasterEngine, MasterError,
    MasterListParams, NextSequenceRequest, UpsertAccountInput, has_master_schema,
};
use bomcad_platform_db::TenantDb;
use serde_json::json;

fn actor(id: &str, roles: Vec<Role>, companies: Vec<&str>) -> Actor {
    Actor {
        id: id.into(),
        display_name: id.into(),
        roles,
        allowed_companies: companies.into_iter().map(CompanyCode::new).collect(),
        allowed_plants: vec![],
    }
}

#[test]
fn master_engine_reads_stay_read_only_and_enforce_governance_and_where_used() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = TenantDb::open(dir.path().join("erp.sqlite")).expect("tenant db");

    let admin = actor("u-admin", vec![Role::Admin], vec!["US01"]);
    let sales = actor("u-sales", vec![Role::SalesRep], vec!["US01"]);
    let planner = actor("u-planner", vec![Role::Planner], vec!["US01"]);
    let eng = actor("u-eng", vec![Role::Engineer], vec!["US01"]);

    // Reads on a fresh TenantDb do not create master tables.
    let empty_items =
        MasterEngine::list_entities(&db, &admin, "items", &MasterListParams::default())
            .expect("empty list");
    assert_eq!(empty_items["total"], 0);
    assert!(
        !db.with_reader(has_master_schema).expect("schema check"),
        "GET list_entities should not mutate schema on fresh DB"
    );

    // Seed company, plant, vendor, customer, items, and BOMs.
    MasterEngine::create_entity(
        &db,
        &admin,
        "companies",
        json!({
            "company_code": "US01",
            "legal_name": "VoltTrack Mfg",
            "business_profile": "enterprise_mfg",
            "base_currency": "USD"
        }),
    )
    .expect("company");
    MasterEngine::create_entity(
        &db,
        &admin,
        "plants",
        json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Detroit Plant",
            "country_iso2": "US",
            "timezone": "America/Detroit",
            "calendar_code": "US-5D"
        }),
    )
    .expect("plant");

    // SalesRep cannot set customer credit_limit or credit_hold (finance SOD).
    assert!(matches!(
        MasterEngine::create_entity(
            &db,
            &sales,
            "customers",
            json!({
                "id": "CUST-BLOCKED",
                "company": "US01",
                "code": "BLK",
                "name": "Blocked Customer",
                "credit_limit": "50000.00"
            }),
        ),
        Err(MasterError::Forbidden(_))
    ));

    // Create parent assembly, sub-assembly, component, and MMSTA-01 procurement-blocked part.
    for item_json in [
        json!({
            "id": "ASM-TOP",
            "company": "US01",
            "sku": "TOP-1",
            "name": "Top Pump Assembly",
            "kind": "manufactured",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "200.000000",
            "default_sell_price": "450.00",
            "revision": "A"
        }),
        json!({
            "id": "SUB-VALVE",
            "company": "US01",
            "sku": "SUB-1",
            "name": "Valve Subassembly",
            "kind": "manufactured",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "80.000000",
            "default_sell_price": "160.00",
            "revision": "A"
        }),
        json!({
            "id": "BOLT-M6",
            "company": "US01",
            "sku": "M6-BOLT",
            "name": "M6 Hex Bolt",
            "kind": "purchased",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "0.250000",
            "default_sell_price": "0.50",
            "material_status": "01 - Blocked for procurement"
        }),
    ] {
        MasterEngine::create_entity(&db, &eng, "items", item_json).expect("item");
    }

    // Creating a PO for an MMSTA-01 blocked item fails with MaterialStatusBlocked.
    assert!(matches!(
        MasterEngine::create_entity(
            &db,
            &admin,
            "purchase-orders",
            json!({
                "id": "PO-1",
                "company": "US01",
                "plant_id": "US-01",
                "vendor_id": "V-1",
                "currency": "USD",
                "order_date": "2026-06-01",
                "status": "draft",
                "lines": [{
                    "line_no": 1,
                    "item_id": "BOLT-M6",
                    "description": "M6 Hex Bolt",
                    "qty_ordered": "100",
                    "unit": "ea",
                    "unit_cost": "0.25"
                }]
            }),
        ),
        Err(MasterError::MaterialStatusBlocked { .. })
    ));

    // Planner cannot create an issued PO (must be Draft).
    assert!(matches!(
        MasterEngine::create_entity(
            &db,
            &planner,
            "purchase-orders",
            json!({
                "id": "PO-2",
                "company": "US01",
                "plant_id": "US-01",
                "vendor_id": "V-1",
                "currency": "USD",
                "order_date": "2026-06-01",
                "status": "issued",
                "lines": []
            }),
        ),
        Err(MasterError::Forbidden(_))
    ));

    // Released Rev A BOM vs Draft BOM edit-in-place guard.
    MasterEngine::create_entity(
        &db,
        &eng,
        "boms",
        json!({
            "id": "BOM-SUB-A",
            "company": "US01",
            "plant_id": "US-01",
            "parent_item_id": "SUB-VALVE",
            "revision": "A",
            "base_qty": "1",
            "lines": [{
                "component_item_id": "BOLT-M6",
                "qty_per": "4",
                "unit": "ea",
                "component_scrap_pct": "0"
            }]
        }),
    )
    .expect("sub bom");
    MasterEngine::create_entity(
        &db,
        &eng,
        "boms",
        json!({
            "id": "BOM-TOP-A",
            "company": "US01",
            "plant_id": "US-01",
            "parent_item_id": "ASM-TOP",
            "revision": "A",
            "base_qty": "1",
            "lines": [{
                "component_item_id": "SUB-VALVE",
                "qty_per": "2",
                "unit": "ea",
                "component_scrap_pct": "0"
            }]
        }),
    )
    .expect("top bom");
    MasterEngine::create_entity(
        &db,
        &eng,
        "boms",
        json!({
            "id": "BOM-SUB-DRAFT",
            "company": "US01",
            "plant_id": "US-01",
            "parent_item_id": "SUB-VALVE",
            "revision": "DRAFT",
            "base_qty": "1",
            "lines": [{
                "component_item_id": "BOLT-M6",
                "qty_per": "4",
                "unit": "ea",
                "component_scrap_pct": "0"
            }]
        }),
    )
    .expect("draft bom");

    assert!(matches!(
        MasterEngine::update_entity(
            &db,
            &eng,
            "boms",
            "BOM-SUB-A",
            1,
            json!({
                "id": "BOM-SUB-A",
                "company": "US01",
                "plant_id": "US-01",
                "parent_item_id": "SUB-VALVE",
                "revision": "A",
                "base_qty": "1",
                "lines": [{
                    "component_item_id": "BOLT-M6",
                    "qty_per": "6",
                    "unit": "ea",
                    "component_scrap_pct": "0"
                }]
            }),
        ),
        Err(MasterError::ReleasedRevisionConflict { .. })
    ));

    let updated_draft = MasterEngine::update_entity(
        &db,
        &eng,
        "boms",
        "BOM-SUB-DRAFT",
        1,
        json!({
            "id": "BOM-SUB-DRAFT",
            "company": "US01",
            "plant_id": "US-01",
            "parent_item_id": "SUB-VALVE",
            "revision": "DRAFT",
            "base_qty": "1",
            "lines": [{
                "component_item_id": "BOLT-M6",
                "qty_per": "6",
                "unit": "ea",
                "component_scrap_pct": "0"
            }]
        }),
    )
    .expect("update draft bom");
    assert_eq!(updated_draft["version"], 2);

    // Multi-level CS15 where-used traverses BOLT-M6 -> SUB-VALVE (qty 4) -> ASM-TOP (cum qty 8).
    let wu = MasterEngine::item_where_used(&db, &admin, "M6-BOLT", Some("US01")).expect("wu");
    assert_eq!(wu["part_id"], "BOLT-M6");
    let parents = wu["parents"].as_array().expect("parents");
    assert!(parents.iter().any(|p| p["parent_part_id"] == "ASM-TOP" && p["depth"] == 2));

    // Archive and restore an entity with optimistic concurrency.
    let arch = MasterEngine::archive_entity(&db, &eng, "boms", "BOM-SUB-DRAFT", 2).expect("arch");
    assert_eq!(arch["archived"], true);
    let rest =
        MasterEngine::restore_entity(&db, &eng, "boms", "BOM-SUB-DRAFT", None).expect("restore");
    assert_eq!(rest["restored"], true);

    // Chart of Accounts template, upsert, lookup, deactivation, and sequences.
    let seeded = MasterEngine::apply_coa_template(
        &db,
        &admin,
        &ApplyCoaTemplateRequest {
            company: "US01".into(),
            business_profile: BusinessProfile::EnterpriseMfg,
        },
    )
    .expect("apply coa");
    assert!(seeded["count"].as_u64().unwrap_or(0) > 5);

    let custom: UpsertAccountInput = serde_json::from_value(json!({
        "company": "US01",
        "code": "6999",
        "name": "Test Misc Expense",
        "account_type": "expense",
        "is_control": false
    }))
    .expect("acct input");
    MasterEngine::upsert_account(&db, &admin, &custom).expect("upsert acct");
    let listed_accts = MasterEngine::list_accounts(
        &db,
        &admin,
        &AccountsListParams {
            company: Some("US01".into()),
            include_inactive: false,
        },
    )
    .expect("list accts");
    assert!(listed_accts["count"].as_u64().unwrap_or(0) > 5);

    let deact = MasterEngine::deactivate_account(&db, &admin, "6999", Some("US01")).expect("deact");
    assert!(!deact.is_active);

    let seq = MasterEngine::next_sequence_number(
        &db,
        &eng,
        &NextSequenceRequest {
            company: "US01".into(),
            prefix: "ECO".into(),
            year: Some(2026),
        },
    )
    .expect("seq");
    assert_eq!(seq["number"], "ECO-2026-0001");
}
