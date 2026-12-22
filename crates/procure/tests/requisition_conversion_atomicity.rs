use std::sync::{Arc, Barrier};

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventFilter, EventStore, PartId, PlantId, Role, Unit, VendorId,
};
use bomcad_master::{
    BusinessProfile, CompanyRecord, Form1099Type, ListQuery, MasterStore, PlantRecord,
    PostalAddress, PurchaseOrderRecord, PurchaseRequisitionRecord, PurchaseRequisitionStatus,
    VendorRecord,
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::service::ProcureCaller;
use bomcad_procure::service::requisitions::{
    ConvertRequisitionsRequest, convert_requisitions_to_po,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use tempfile::TempDir;

fn d(s: &str) -> Decimal {
    s.parse().expect("valid decimal")
}

fn buyer(id: &str) -> Actor {
    Actor {
        id: id.into(),
        display_name: id.into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("P-US01")],
    }
}

fn seed_cedar_env() -> (TempDir, Arc<TenantDb>) {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("cedar.sqlite")).unwrap());
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("P-US01");
    let mk_pr = |id: &str, qty: &str, needed: NaiveDate| PurchaseRequisitionRecord {
        id: id.into(),
        company: company.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("PART-VLV-01"),
        qty: d(qty),
        unit: Unit::Ea,
        needed_date: needed,
        source_planned_order_id: None,
        preferred_vendor_id: Some(VendorId::new("V-EUR")),
        buyer: Some("buyer".into()),
        status: PurchaseRequisitionStatus::Open,
        converted_po_id: None,
        item_category: "stock".into(),
        description: Some("Valve body EUR order".into()),
        expense_account: None,
        cost_center: None,
        work_order_id: None,
        estimated_unit_cost: Some(d("115.00")),
        currency: Some("EUR".into()),
    };
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(
            tx,
            &CompanyRecord {
                company_code: company.clone(),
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
        MasterStore::create(
            tx,
            &PlantRecord {
                plant_id: plant.clone(),
                company: company.clone(),
                name: "Omaha Plant".into(),
                address: PostalAddress::default(),
                country_iso2: "US".into(),
                timezone: "America/Chicago".into(),
                calendar_code: "US".into(),
            },
        )?;
        MasterStore::create(
            tx,
            &VendorRecord {
                id: VendorId::new("V-EUR"),
                company: company.clone(),
                code: "V-EUR".into(),
                name: "Bosch Hydraulics GmbH".into(),
                email: None,
                phone: None,
                address: None,
                currency: Currency::EUR,
                payment_terms_days: 30,
                tax_id_tin: None,
                legal_entity_type: None,
                track_1099: false,
                form_1099_type: Form1099Type::None,
                default_expense_account: None,
                is_subcontractor: false,
                intercompany_partner: None,
            },
        )?;
        MasterStore::create(
            tx,
            &mk_pr("PR-1001", "10", NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()),
        )?;
        MasterStore::create(
            tx,
            &mk_pr("PR-1002", "5", NaiveDate::from_ymd_opt(2026, 6, 20).unwrap()),
        )?;
        Ok(())
    })
    .unwrap();
    (dir, db)
}

#[test]
fn convert_requisitions_rejects_duplicates_carries_eur_fx_and_is_atomic_under_race() {
    let (_dir, db) = seed_cedar_env();
    let actor = buyer("buyer-1");
    let caller = ProcureCaller {
        actor: &actor,
        display_name: "Buyer One",
        is_agent: false,
    };

    // 1. Duplicate requisition ID in one batch fails closed with zero POs created.
    let dup_err = convert_requisitions_to_po(
        &db,
        caller,
        ConvertRequisitionsRequest {
            company: Some("US01".into()),
            requisition_ids: vec!["PR-1001".into(), "PR-1001".into()],
            vendor_id: Some("V-EUR".into()),
            order_date: Some("2026-06-01".into()),
            expected_date: Some("2026-06-15".into()),
            currency: Some("EUR".into()),
            fx_rate_to_functional: Some("1.10".into()),
        },
    )
    .expect_err("duplicate requisition IDs must be rejected");
    assert!(dup_err.to_string().contains("duplicate"), "{dup_err}");
    let po_events_after_dup = db
        .query(&EventFilter {
            aggregate_type: Some("po".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        po_events_after_dup.is_empty(),
        "zero PO events should exist after rejected duplicate batch"
    );

    // 2. EUR requisition conversion into USD company succeeds when fx_rate_to_functional is supplied.
    let eur_res = convert_requisitions_to_po(
        &db,
        caller,
        ConvertRequisitionsRequest {
            company: Some("US01".into()),
            requisition_ids: vec!["PR-1001".into()],
            vendor_id: Some("V-EUR".into()),
            order_date: Some("2026-06-01".into()),
            expected_date: Some("2026-06-15".into()),
            currency: Some("EUR".into()),
            fx_rate_to_functional: Some("1.10".into()),
        },
    )
    .expect("EUR requisition conversion with fx_rate_to_functional should succeed");
    let po_id = eur_res.data["record"]["id"].as_str().unwrap().to_string();
    assert_eq!(eur_res.data["record"]["currency"], "EUR");
    assert_eq!(
        eur_res.data["purchase_order"]["fx_rate_to_functional"],
        "1.10"
    );
    let pr1 = db
        .with_reader(|c| MasterStore::get::<PurchaseRequisitionRecord>(c, "PR-1001"))
        .unwrap()
        .unwrap();
    assert_eq!(pr1.data.status, PurchaseRequisitionStatus::Converted);
    assert_eq!(pr1.data.converted_po_id.as_deref(), Some(po_id.as_str()));

    // 3. Two concurrent buyers racing to convert PR-1002 produce exactly 1 PO and 1 conflict.
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for idx in 1..=2 {
        let db_c = Arc::clone(&db);
        let b_c = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let a = buyer(&format!("race-buyer-{idx}"));
            let c = ProcureCaller {
                actor: &a,
                display_name: "Race Buyer",
                is_agent: false,
            };
            b_c.wait();
            convert_requisitions_to_po(
                &db_c,
                c,
                ConvertRequisitionsRequest {
                    company: Some("US01".into()),
                    requisition_ids: vec!["PR-1002".into()],
                    vendor_id: Some("V-EUR".into()),
                    order_date: Some("2026-06-01".into()),
                    expected_date: Some("2026-06-20".into()),
                    currency: Some("EUR".into()),
                    fx_rate_to_functional: Some("1.12".into()),
                },
            )
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let err_count = results.iter().filter(|r| r.is_err()).count();
    assert_eq!(ok_count, 1, "exactly one buyer must win PR-1002 conversion");
    assert_eq!(err_count, 1, "losing buyer must fail with conflict");

    // Verify zero orphaned POs exist in EventStore or MasterStore (2 total POs: PR-1001 + PR-1002).
    let all_pos: Vec<PurchaseOrderRecord> = db
        .with_reader(|c| {
            let page = MasterStore::list::<PurchaseOrderRecord>(
                c,
                &ListQuery {
                    company: Some("US01".into()),
                    limit: Some(100),
                    ..Default::default()
                },
            )?;
            Ok(page.items.into_iter().map(|s| s.data).collect())
        })
        .unwrap();
    assert_eq!(
        all_pos.len(),
        2,
        "expected exactly 2 PO master records, got {}",
        all_pos.len()
    );
    let drafted_events = db
        .query(&EventFilter {
            aggregate_type: Some("po".into()),
            event_type: Some("po.drafted".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        drafted_events.len(),
        2,
        "expected zero orphaned PO draft events"
    );
}
