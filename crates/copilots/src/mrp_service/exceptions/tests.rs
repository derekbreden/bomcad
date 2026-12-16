use super::*;
use std::collections::BTreeMap;
use bomcad_erp_core::{Actor, Currency, Unit, VendorId};
use bomcad_master::{
    BusinessProfile, CompanyRecord, PlantMrpSettings, PoLineRecord, PostalAddress,
};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
}

fn seed_basic_tenant(db: &TenantDb, co: &CompanyCode) {
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(
            tx,
            &CompanyRecord {
                company_code: co.clone(),
                legal_name: "Planning Co".into(),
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
        for (pid, name) in [("P100", "Milwaukee"), ("P200", "Stuttgart")] {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new(pid),
                    company: co.clone(),
                    name: name.into(),
                    address: PostalAddress::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
        }
        let mut plant_mrp = BTreeMap::new();
        plant_mrp.insert(
            "P100".to_string(),
            PlantMrpSettings {
                lead_time_days: 7,
                ..Default::default()
            },
        );
        MasterStore::create(
            tx,
            &ItemRecord {
                id: PartId::new("SHAFT-10"),
                company: co.clone(),
                sku: "SHAFT-10".into(),
                name: "Drive Shaft".into(),
                description: String::new(),
                kind: ItemKind::Purchased,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::from(15),
                default_sell_price: Decimal::from(40),
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp,
                revision: None,
                material_status: None,
                purchasing_group: None,
                procurement_type: Some("F".into()),
            },
        )?;
        Ok(())
    })
    .expect("seed planning tenant");
}

#[test]
fn reschedule_uses_working_days_without_weekend_inflation() {
    let cal = BusinessCalendar::standard_mon_fri("STD");
    let plan_date = d(2026, 12, 14); // Monday
    // Past-due order spanning 7 working days across two weekends (11 calendar days).
    let (new_start, new_due) = compute_planned_order_reschedule_dates(
        "reschedule",
        d(2026, 12, 10),
        d(2026, 12, 21),
        plan_date,
        Some(plan_date),
        7,
        &cal,
        "PLO-1",
    )
    .expect("reschedule past-due order");
    assert_eq!(new_start, d(2026, 12, 14));
    assert_eq!(new_due, d(2026, 12, 23));

    // When item lead time is 0, fallback uses working days between cur_start and cur_due (7).
    let (fb_start, fb_due) = compute_planned_order_reschedule_dates(
        "expedite",
        d(2026, 12, 10),
        d(2026, 12, 21),
        plan_date,
        None,
        0,
        &cal,
        "PLO-1",
    )
    .expect("fallback working-day span");
    assert_eq!(fb_start, d(2026, 12, 14));
    assert_eq!(fb_due, d(2026, 12, 23));

    // Deferring into the future subtracts 7 working days from the target date.
    let (def_start, def_due) = compute_planned_order_reschedule_dates(
        "defer",
        d(2026, 12, 14),
        d(2026, 12, 23),
        plan_date,
        Some(d(2027, 1, 14)),
        7,
        &cal,
        "PLO-1",
    )
    .expect("defer order");
    assert_eq!(def_start, d(2027, 1, 5));
    assert_eq!(def_due, d(2027, 1, 14));
}

#[test]
fn bucket_create_order_clamps_start_date_and_writes_plant_scoped_triage_key() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let co = CompanyCode::new("US01");
    seed_basic_tenant(&db, &co);
    let caller = MrpCaller {
        actor: Actor::system_admin("planner"),
        is_agent: false,
    };

    let out = execute_exception(
        &db,
        &caller,
        ExecuteExceptionRequest {
            company: Some("US01".into()),
            exception_code: Some("shortage".into()),
            reference_id: "BUCKET-2026-12-14".into(),
            action: "create_order".into(),
            target_date: None,
            reason: None,
            part_id: Some("SHAFT-10".into()),
            plant: Some("P100".into()),
            quantity: Some(json!("10")),
            planning_date: Some("2026-12-14".into()),
        },
    )
    .expect("execute bucket create_order");

    assert_eq!(out.data["planned_order"]["start_date"], "2026-12-14");
    assert_eq!(out.data["planned_order"]["due_date"], "2026-12-23");
    assert_eq!(
        out.data["triage"]["exception_key"],
        "P100:shortage:BUCKET-2026-12-14"
    );
}

#[test]
fn plant_scoped_triage_keys_isolate_plants_and_preserve_unprefixed_keys() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let co = CompanyCode::new("US01");
    seed_basic_tenant(&db, &co);
    let caller = MrpCaller {
        actor: Actor::system_admin("planner"),
        is_agent: false,
    };

    let k_p100 = build_omdu_triage_key(Some("P100"), Some("shortage"), "BUCKET-2026-12-14");
    let k_p200 = build_omdu_triage_key(Some("P200"), Some("shortage"), "BUCKET-2026-12-14");
    assert_eq!(k_p100, "P100:shortage:BUCKET-2026-12-14");
    assert_eq!(k_p200, "P200:shortage:BUCKET-2026-12-14");
    assert_ne!(k_p100, k_p200);
    assert!(triage_key_matches_exception(
        &k_p100,
        Some("P100"),
        Some("shortage"),
        "BUCKET-2026-12-14"
    ));
    assert!(!triage_key_matches_exception(
        &k_p200,
        Some("P100"),
        Some("shortage"),
        "BUCKET-2026-12-14"
    ));
    assert!(triage_key_matches_exception(
        "shortage:BUCKET-2026-12-14",
        Some("P100"),
        Some("shortage"),
        "BUCKET-2026-12-14"
    ));

    for key in [&k_p100, &k_p200, &"shortage:BUCKET-2026-06-15".to_string()] {
        save_exception_triage(
            &db,
            &caller,
            SaveTriageRequest {
                company: Some("US01".into()),
                exception_key: key.clone(),
                status: "acknowledged".into(),
                note: None,
            },
        )
        .expect("save triage");
    }

    let p100_list = list_exception_triage(
        &db,
        &caller,
        &TriageQuery {
            company: Some("US01".into()),
            plant: Some("P100".into()),
        },
    )
    .expect("list P100 triage");
    let keys: Vec<&str> = p100_list["triage"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["exception_key"].as_str())
        .collect();
    assert!(keys.contains(&"P100:shortage:BUCKET-2026-12-14"));
    assert!(keys.contains(&"shortage:BUCKET-2026-06-15"));
    assert!(!keys.contains(&"P200:shortage:BUCKET-2026-12-14"));
}

#[test]
fn po_defer_and_reschedule_clear_stale_vendor_confirmed_date_for_mrp_refresh() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let co = CompanyCode::new("US01");
    seed_basic_tenant(&db, &co);

    let po_line = |line_no: u32, qty_ord: i64, qty_rec: i64, conf: NaiveDate| PoLineRecord {
        line_no,
        item_id: PartId::new("SHAFT-10"),
        description: "Drive Shaft".into(),
        unit_cost: Decimal::from(15),
        unit: Unit::Ea,
        qty_ordered: Decimal::from(qty_ord),
        qty_received: Decimal::from(qty_rec),
        require_mtr_cert: false,
        item_category: "stock".into(),
        expense_account: None,
        cost_center: None,
        vendor_promise_date: Some(conf),
        work_order_id: None,
        wbs_id: None,
        required_date: None,
        vendor_confirmed_date: Some(conf),
    };

    let stale = d(2026, 12, 20);
    let closed_dt = d(2026, 12, 10);
    db.with_writer_tx(|tx| {
        MasterStore::create(
            tx,
            &PurchaseOrderRecord {
                id: "PO-CONF-1".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                vendor_id: VendorId::new("V-1"),
                order_date: d(2026, 12, 1),
                expected_date: Some(stale),
                currency: Currency::USD,
                is_subcontract: false,
                parent_wo_id: None,
                status: PurchaseOrderStatus::Issued,
                lines: vec![po_line(1, 10, 0, stale), po_line(2, 5, 5, closed_dt)],
                landed_cost_charges: Vec::new(),
                required_date: None,
                vendor_confirmed_date: Some(stale),
                vendor_ack_status: Some("confirmed".into()),
                carrier: None,
                tracking_number: None,
                expedite_notes: Vec::new(),
            },
        )?;
        Ok(())
    })
    .expect("seed confirmed PO");

    let caller = MrpCaller {
        actor: Actor::system_admin("planner"),
        is_agent: false,
    };
    let new_dt = d(2027, 1, 5);
    execute_exception(
        &db,
        &caller,
        ExecuteExceptionRequest {
            company: Some("US01".into()),
            exception_code: Some("15".into()),
            reference_id: "PO-CONF-1".into(),
            action: "defer".into(),
            target_date: Some("2027-01-05".into()),
            reason: Some("Push out excess supply".into()),
            part_id: None,
            plant: Some("P100".into()),
            quantity: None,
            planning_date: Some("2026-12-14".into()),
        },
    )
    .expect("defer PO");

    let updated = db
        .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-CONF-1"))
        .expect("read PO")
        .expect("PO exists")
        .data;
    assert_eq!(updated.expected_date, Some(new_dt));
    assert_eq!(updated.vendor_confirmed_date, None);
    assert_eq!(updated.vendor_ack_status.as_deref(), Some("unconfirmed"));
    assert_eq!(updated.lines[0].vendor_promise_date, Some(new_dt));
    assert_eq!(updated.lines[0].vendor_confirmed_date, None);
    assert_eq!(updated.lines[1].vendor_confirmed_date, Some(closed_dt));

    let hydrated = hydrate_live_tenant_mrp(&db, &co, Some("P100"), d(2026, 12, 14), None)
        .expect("hydrate after defer");
    let rcpt = hydrated
        .mrp_input
        .scheduled_receipts
        .iter()
        .find(|r| r.id == "PO-CONF-1-L1")
        .expect("rescheduled PO receipt");
    assert_eq!(rcpt.due_date, new_dt);
}

#[test]
fn a_late_transfer_can_be_changed_from_the_shipping_plant() {
    let db = TenantDb::open_in_memory().unwrap();
    let company = CompanyCode::new("US01");
    seed_basic_tenant(&db, &company);
    let caller = MrpCaller { actor: Actor::system_admin("planner"), is_agent: false };
    let id = "STO-EXP-0001";
    db.upsert_sto(&bomcad_platform_db::StoRow {
        sto_id: id.into(),
        company: company.clone(),
        supplying_plant: "P200".into(),
        receiving_plant: "P100".into(),
        part_id: "SHAFT-10".into(),
        qty_ordered_str: "13".into(),
        qty_received_str: "0".into(),
        qty_in_transit_str: "0".into(),
        due_date: Some("2026-12-15".into()),
        status: "open".into(),
        segment: None,
        payload_json: json!({
            "sto_id": id, "part_id": "SHAFT-10", "qty_ordered": "13", "status": "open",
            "supplying_plant": "P200", "receiving_plant": "P100", "due_date": "2026-12-15"
        }).to_string(),
        updated_seq: 0,
        updated_at: "2026-12-15T13:00:00Z".into(),
    }).unwrap();
    let plan_date = d(2026, 12, 15);
    let mut cache = None;
    let (_, plan) = load_live_mrp(&mut cache, &db, &company, plan_date).unwrap();
    let issue = plan.exceptions.iter().find(|e| {
        e.kind == MrpExceptionKind::PastDue && e.plant == Some(PlantId::new("P200"))
            && e.qty == Decimal::from(13)
    }).expect("shipping plant has an overdue issue");
    assert_eq!(issue.reference_id, id);
    assert!(issue.message.contains("due to ship"));
    let change = |plant: &str, part: &str, action: &str| {
        execute_exception(&db, &caller, ExecuteExceptionRequest {
            company: Some("US01".into()),
            exception_code: Some("past_due".into()),
            reference_id: issue.reference_id.clone(),
            action: action.into(),
            target_date: (action != "cancel").then(|| plan_date.to_string()),
            reason: None,
            part_id: Some(part.into()),
            plant: Some(plant.into()),
            quantity: None,
            planning_date: Some(plan_date.to_string()),
        })
    };
    assert!(change("P300", "SHAFT-10", "cancel").is_err());
    assert!(change("P200", "WRONG", "cancel").is_err());
    let moved = change("P200", "SHAFT-10", "expedite").unwrap();
    assert_eq!(moved.data["triage"]["exception_key"], "P200:past_due:STO-EXP-0001");
    assert_eq!(moved.data["document"]["start_date"], plan_date.to_string());
    let order = db.get_sto(id).unwrap().unwrap();
    assert!(order.due_date.unwrap().parse::<NaiveDate>().unwrap() > plan_date);
    let cancelled = change("P200", "SHAFT-10", "cancel").unwrap();
    assert_eq!(cancelled.data["document"]["status"], "cancelled");
    assert_eq!(db.get_sto(id).unwrap().unwrap().status, "cancelled");
    assert!(change("P100", "SHAFT-10", "cancel").is_err());
    let mut updated = None;
    let (data, _) = load_live_mrp(&mut updated, &db, &company, plan_date).unwrap();
    assert!(!data.mrp_input.scheduled_receipts.iter().any(|r| r.id == id));
    assert!(!data.mrp_input.wo_reservations.iter().any(|r| r.source.order_id() == id));
}
