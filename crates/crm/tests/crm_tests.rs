use std::sync::Arc;

use bomcad_books::BooksWorkspace;
use bomcad_crm::{
    AssignCustomerOwnerRequest, BlanketLineInput, BlanketReleaseLineInput, CreateActivityRequest,
    CreateBlanketOrderRequest, CreateBlanketReleaseRequest, CreateOpportunityRequest,
    CreateRmaLineInput, CreateRmaRequest, CrmContext, CrmEngine, FlexAddressInput,
    IssueCreditMemoRequest, ListFollowUpsQuery, ListOpportunitiesQuery, MemberInfo,
    QuoteActionRequest, QuoteLineOverrideInput, ReceiveRmaLineInput, ReceiveRmaRequest,
    ReviseQuoteRequest, UpdateActivityRequest, UpdateOpportunityRequest, UpsertShipToRequest,
};
use bomcad_erp_core::{Actor, CompanyCode, ErpError, Role};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemRecord, MasterStore, PlantRecord, QuoteEstimateRecord,
    SalesOrderRecord,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, Utc};
use rust_decimal::Decimal;
use serde_json::json;

fn seed_tenant() -> (Arc<TenantDb>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(TenantDb::open(dir.path().join("erp.sqlite")).expect("tenant db"));
    let company = CompanyCode::new("US01");

    // Seed company, plant, customer, item, and draft quote via MasterStore + Books COA.
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = serde_json::from_value(json!({
            "company_code": "US01",
            "legal_name": "VoltTrack Manufacturing LLC",
            "business_profile": "enterprise_mfg",
            "base_currency": "USD"
        }))
        .expect("company");
        MasterStore::create(tx, &co)?;

        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Detroit Assembly",
            "country_iso2": "US",
            "timezone": "America/Detroit",
            "calendar_code": "US-5D"
        }))
        .expect("plant");
        MasterStore::create(tx, &plant)?;

        let cust: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-001",
            "company": "US01",
            "code": "MIDWEST",
            "name": "Midwest Pump Co",
            "email": "orders@midwestpump.test",
            "phone": "+1 (313) 555-0199",
            "payment_terms_days": 30
        }))
        .expect("customer");
        MasterStore::create(tx, &cust)?;

        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-VALVE-01",
            "company": "US01",
            "sku": "VLV-01",
            "name": "High-Pressure Check Valve",
            "kind": "manufactured",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "45.000000",
            "default_sell_price": "120.00"
        }))
        .expect("item");
        MasterStore::create(tx, &item)?;

        let quote: QuoteEstimateRecord = serde_json::from_value(json!({
            "id": "QT-1001",
            "company": "US01",
            "customer_id": "CUST-001",
            "quote_date": "2026-04-01",
            "valid_until": "2030-12-31",
            "title": "Q2 Valve Batch",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-VALVE-01",
                "description": "High-Pressure Check Valve",
                "qty": "10",
                "unit": "ea",
                "unit_price": "120.00",
                "line_total": "1200.00",
                "taxable": false
            }],
            "tax_amount": "0.00",
            "status": "draft"
        }))
        .expect("quote");
        MasterStore::create(tx, &quote)?;
        Ok(())
    })
    .expect("seed master");

    // Initialize default chart of accounts on the tenant DB for credit memo GL postings.
    BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company,
        dir.path().join("attachments"),
        None,
    )
    .expect("books workspace");

    (db, dir)
}

fn member(id: &str, name: &str, email: &str, role: Role, active: bool) -> MemberInfo {
    MemberInfo {
        user_id: id.into(),
        display_name: name.into(),
        email: email.into(),
        roles: vec![role],
        is_active: active,
    }
}

#[test]
fn an_undated_estimate_request_stays_in_follow_ups_until_completed() {
    let (db, _dir) = seed_tenant();
    let actor = Actor {
        id: "u-shari".into(),
        display_name: "Shari Chen".into(),
        roles: vec![Role::SalesRep],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![],
    };
    let ctx = CrmContext { actor: &actor, members: &[] };
    let query = ListFollowUpsQuery { company: Some("US01".into()), ..Default::default() };
    let request = CrmEngine::create_customer_activity(
        &db, &ctx, "CUST-001",
        serde_json::from_value(json!({
            "company": "US01", "kind": "estimate_request", "subject": "Garage workshop",
            "summary": "Measure the distance from the panel."
        })).unwrap(),
    ).unwrap();
    let id = request["id"].as_str().unwrap();

    let list = CrmEngine::list_follow_ups(&db, &ctx, &query).unwrap();
    assert_eq!(list["follow_ups"][0]["id"], id);
    assert_eq!(list["follow_ups"][0]["subject"], "Garage workshop");
    assert_eq!(list["overdue_count"], 0);

    CrmEngine::update_activity(
        &db, &ctx, id,
        UpdateActivityRequest {
            company: Some("US01".into()), follow_up_completed: Some(true), ..Default::default()
        },
    ).unwrap();
    assert_eq!(CrmEngine::list_follow_ups(&db, &ctx, &query).unwrap()["total"], 0);
}

#[test]
fn crm_end_to_end_opportunities_activities_accounts_blankets_quotes_and_rmas() {
    let (db, dir) = seed_tenant();
    let members = vec![
        member("u-shari", "Shari Chen", "shari@volt.test", Role::SalesRep, true),
        member("u-admin", "Derek Admin", "derek@volt.test", Role::Admin, true),
        member("u-inactive", "Left Company", "old@volt.test", Role::SalesRep, false),
    ];
    let admin = Actor {
        id: "u-admin".into(),
        display_name: "Derek Admin".into(),
        roles: vec![Role::Admin],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![],
    };
    let de_only = Actor {
        id: "u-de".into(),
        display_name: "Hans DE".into(),
        roles: vec![Role::SalesRep],
        allowed_companies: vec![CompanyCode::new("DE01")],
        allowed_plants: vec![],
    };
    let ctx = CrmContext {
        actor: &admin,
        members: &members,
    };
    let de_ctx = CrmContext {
        actor: &de_only,
        members: &members,
    };

    // 1. Opportunities & weighted forecast + company scope check.
    let opp = CrmEngine::create_opportunity(
        &db,
        &ctx,
        CreateOpportunityRequest {
            company: Some("US01".into()),
            title: "Midwest Pump Annual Valve Supply".into(),
            customer_id: "CUST-001".into(),
            stage: Some("proposal".into()),
            amount: Decimal::new(50_000, 0),
            currency: None,
            probability_pct: Some(60),
            expected_close_date: Some("2026-08-15".into()),
            owner_user_id: Some("u-shari".into()),
            quote_id: Some("QT-1001".into()),
            sales_order_id: None,
            next_step: Some("Review spec sheet".into()),
            loss_reason: None,
            notes: None,
        },
    )
    .expect("create opp");
    let opp_id = opp["id"].as_str().expect("opp id").to_string();
    assert_eq!(opp["weighted_amount"], "30000.00");

    assert!(matches!(
        CrmEngine::get_opportunity(&db, &de_ctx, &opp_id, Some("US01")),
        Err(ErpError::Unauthorized { .. })
    ));

    let opp_updated = CrmEngine::update_opportunity(
        &db,
        &ctx,
        &opp_id,
        UpdateOpportunityRequest {
            stage: Some("negotiation".into()),
            probability_pct: Some(80),
            next_step: Some(None),
            ..Default::default()
        },
    )
    .expect("update opp");
    assert_eq!(opp_updated["weighted_amount"], "40000.00");
    assert!(opp_updated["next_step"].is_null());

    let forecast = CrmEngine::pipeline_forecast(&db, &ctx, Some("US01")).expect("forecast");
    assert_eq!(forecast["total_weighted"], "40000.00");
    let opp_list = CrmEngine::list_opportunities(&db, &ctx, &ListOpportunitiesQuery::default())
        .expect("list opps");
    assert_eq!(opp_list["total"], 1);

    // 2. Activities, overdue follow-ups, mailto/tel links.
    let yesterday = (Utc::now().date_naive() - Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let act = CrmEngine::create_customer_activity(
        &db,
        &ctx,
        "CUST-001",
        CreateActivityRequest {
            company: Some("US01".into()),
            kind: "call".into(),
            subject: "Confirm Q2 delivery cadence".into(),
            summary: "Buyer wants split monthly releases.".into(),
            outcome: Some("requested_blanket_po".into()),
            contact_name: Some("Sam Buyer".into()),
            contact_email: None,
            contact_phone: None,
            occurred_at: None,
            follow_up_due_date: Some(yesterday),
            owner_user_id: Some("u-shari".into()),
            opportunity_id: Some(opp_id),
            sales_order_id: None,
        },
    )
    .expect("create activity");
    let act_id = act["id"].as_str().expect("act id").to_string();
    assert_eq!(act["mailto_href"], "mailto:orders@midwestpump.test");
    assert_eq!(act["tel_href"], "tel:+13135550199");
    assert_eq!(act["is_overdue"], true);

    let overdue_list = CrmEngine::list_follow_ups(
        &db,
        &ctx,
        &ListFollowUpsQuery {
            overdue_only: true,
            ..Default::default()
        },
    )
    .expect("overdue activities");
    assert_eq!(overdue_list["overdue_count"], 1);

    let done_act = CrmEngine::update_activity(
        &db,
        &ctx,
        &act_id,
        UpdateActivityRequest {
            follow_up_completed: Some(true),
            ..Default::default()
        },
    )
    .expect("complete follow-up");
    assert_eq!(done_act["is_overdue"], false);

    // 3. Account owner assignment (inactive rejected) & ship-to locations synced to master.
    assert!(matches!(
        CrmEngine::assign_customer_owner(
            &db,
            &ctx,
            "CUST-001",
            AssignCustomerOwnerRequest {
                company: Some("US01".into()),
                owner_user_id: "u-inactive".into(),
            },
        ),
        Err(ErpError::Validation(_))
    ));
    let owner_res = CrmEngine::assign_customer_owner(
        &db,
        &ctx,
        "CUST-001",
        AssignCustomerOwnerRequest {
            company: Some("US01".into()),
            owner_user_id: "u-shari".into(),
        },
    )
    .expect("assign owner");
    assert_eq!(owner_res["owner_user_id"], "u-shari");

    let ship_to = CrmEngine::create_customer_ship_to(
        &db,
        &ctx,
        "CUST-001",
        UpsertShipToRequest {
            company: Some("US01".into()),
            label: "Ohio Plant Dock B".into(),
            recipient_name: Some("Receiving Dock B".into()),
            phone: None,
            email: None,
            address: Some(FlexAddressInput {
                street: Some("400 Industrial Pkwy".into()),
                street2: None,
                city: Some("Toledo".into()),
                state: Some("OH".into()),
                postal_code: Some("43604".into()),
                country_iso2: Some("US".into()),
            }),
            street: None,
            street2: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: None,
            delivery_instructions: Some("Call 30m prior".into()),
            is_default: Some(true),
        },
    )
    .expect("create ship_to");
    let ship_to_id = ship_to["location"]["id"].as_str().expect("ship_to id").to_string();

    let synced_cust = db
        .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, "CUST-001"))
        .expect("read cust")
        .expect("cust exists")
        .data;
    assert_eq!(
        synced_cust.shipping_address.as_ref().map(|a| a.city.as_str()),
        Some("Toledo")
    );

    // 4. Blanket POs & real SalesOrderRecord releases (plus over-release rejection).
    let bpo = CrmEngine::create_blanket_order(
        &db,
        &ctx,
        CreateBlanketOrderRequest {
            company: Some("US01".into()),
            customer_id: "CUST-001".into(),
            blanket_po_number: "MW-BPO-2026".into(),
            valid_from: "2026-01-01".into(),
            valid_until: "2030-12-31".into(),
            plant_id: Some("US-01".into()),
            currency: Some("USD".into()),
            max_value: Some(Decimal::new(12_000, 0)),
            ship_to_id: Some(ship_to_id),
            notes: None,
            lines: vec![BlanketLineInput {
                item_id: "PART-VALVE-01".into(),
                description: None,
                agreed_qty: Decimal::new(100, 0),
                unit_price: Decimal::new(120, 0),
                unit: None,
            }],
        },
    )
    .expect("create bpo");
    let bpo_id = bpo["id"].as_str().expect("bpo id").to_string();

    let rel = CrmEngine::create_blanket_release(
        &db,
        &ctx,
        &bpo_id,
        CreateBlanketReleaseRequest {
            company: Some("US01".into()),
            requested_date: "2026-06-15".into(),
            ship_to_id: None,
            notes: None,
            lines: vec![BlanketReleaseLineInput {
                line_no: Some(1),
                item_id: None,
                release_qty: Decimal::new(40, 0),
            }],
        },
    )
    .expect("release 40");
    let so_id = rel["sales_order"]["id"].as_str().expect("so id").to_string();
    assert_eq!(rel["blanket_order"]["remaining_qty"], "60");
    assert!(
        db.with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))
            .expect("read so")
            .is_some()
    );

    assert!(matches!(
        CrmEngine::create_blanket_release(
            &db,
            &ctx,
            &bpo_id,
            CreateBlanketReleaseRequest {
                company: Some("US01".into()),
                requested_date: "2026-07-15".into(),
                ship_to_id: None,
                notes: None,
                lines: vec![BlanketReleaseLineInput {
                    line_no: Some(1),
                    item_id: None,
                    release_qty: Decimal::new(61, 0),
                }],
            },
        ),
        Err(ErpError::Validation(_))
    ));

    // 5. Quote revision lifecycle: Draft -> Revise (R1 superseded, R2 draft) -> Send -> Accept.
    let rev = CrmEngine::revise_quote(
        &db,
        &ctx,
        "QT-1001",
        ReviseQuoteRequest {
            company: Some("US01".into()),
            lines: Some(vec![QuoteLineOverrideInput {
                item_id: Some("PART-VALVE-01".into()),
                description: "High-Pressure Check Valve (Rev B)".into(),
                qty: Decimal::new(10, 0),
                unit: Some("ea".into()),
                unit_price: Decimal::new(115, 0),
                taxable: false,
            }]),
            reason: Some("Volume discount".into()),
            ..Default::default()
        },
    )
    .expect("revise quote");
    let r2_id = rev["quote"]["id"].as_str().expect("r2 id").to_string();
    assert_eq!(r2_id, "QT-1001-R2");

    let sent = CrmEngine::send_quote(
        &db,
        &ctx,
        &r2_id,
        QuoteActionRequest {
            recipient_email: Some("orders@midwestpump.test".into()),
            ..Default::default()
        },
    )
    .expect("send r2");
    assert_eq!(sent["lifecycle_status"], "sent");

    let accepted = CrmEngine::accept_quote(&db, &ctx, &r2_id, QuoteActionRequest::default())
        .expect("accept r2");
    assert_eq!(accepted["lifecycle_status"], "accepted");

    let chain = CrmEngine::get_quote_revisions(&db, &ctx, &r2_id, Some("US01"), None).expect("revisions");
    assert_eq!(chain["total"], 2);
    assert_eq!(chain["active_revision_id"], "QT-1001-R2");

    // 6. RMA: Authorize -> Receive into StockLedger Quarantine -> Post AR Credit Memo GL Journal.
    let rma = CrmEngine::create_rma(
        &db,
        &ctx,
        CreateRmaRequest {
            company: Some("US01".into()),
            sales_order_id: Some(so_id),
            customer_id: None,
            plant_id: None,
            reason: "Damaged seal in transit".into(),
            notes: None,
            lines: vec![CreateRmaLineInput {
                line_no: None,
                item_id: "PART-VALVE-01".into(),
                description: None,
                qty_authorized: Decimal::new(2, 0),
                unit_price: None,
                unit: None,
                disposition: Some("quarantine".into()),
            }],
        },
    )
    .expect("create rma");
    let rma_id = rma["id"].as_str().expect("rma id").to_string();
    assert_eq!(rma["authorized_total"], "240.00");

    // Unreceived RMA cannot be credited without explicit non-return concession override + reason.
    assert!(matches!(
        CrmEngine::issue_rma_credit_memo(
            &db,
            &ctx,
            &dir.path().join("attachments"),
            &rma_id,
            IssueCreditMemoRequest::default(),
        ),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        CrmEngine::issue_rma_credit_memo(
            &db,
            &ctx,
            &dir.path().join("attachments"),
            &rma_id,
            IssueCreditMemoRequest {
                allow_without_receipt: true,
                adjustment_reason: Some("   ".into()),
                ..Default::default()
            },
        ),
        Err(ErpError::Validation(_))
    ));

    let received = CrmEngine::receive_rma(
        &db,
        &ctx,
        &rma_id,
        ReceiveRmaRequest {
            company: Some("US01".into()),
            plant_id: None,
            storage_location: None,
            bucket: Some("quarantine".into()),
            posting_date: Some("2026-06-20".into()),
            inspection_notes: Some("Received 2 units to RMA-QUAR".into()),
            lines: vec![ReceiveRmaLineInput {
                item_id: "PART-VALVE-01".into(),
                qty_received: Decimal::new(2, 0),
                lot_id: Some("LOT-RET-1".into()),
                unit_cost: None,
            }],
        },
    )
    .expect("receive rma");
    assert_eq!(received["rma"]["status"], "received");
    assert_eq!(received["stock_movements"][0]["bucket"], "quarantine");

    let ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("US01")).expect("ledger");
    let total_on_hand: Decimal = ledger.positions().map(|p| p.on_hand).sum();
    assert_eq!(total_on_hand, Decimal::new(2, 0));

    let credited = CrmEngine::issue_rma_credit_memo(
        &db,
        &ctx,
        &dir.path().join("attachments"),
        &rma_id,
        IssueCreditMemoRequest {
            posting_date: Some("2026-06-21".into()),
            ..Default::default()
        },
    )
    .expect("issue credit memo");
    assert_eq!(credited["credit_memo"]["credit_total"], "240.00");
    assert_eq!(credited["rma"]["status"], "credited");

    // Duplicate credit memo is rejected.
    assert!(matches!(
        CrmEngine::issue_rma_credit_memo(
            &db,
            &ctx,
            &dir.path().join("attachments"),
            &rma_id,
            IssueCreditMemoRequest::default(),
        ),
        Err(ErpError::Validation(_))
    ));

    // Non-return price concession on an unreceived RMA succeeds when explicitly justified.
    let concession_rma = CrmEngine::create_rma(
        &db,
        &ctx,
        CreateRmaRequest {
            company: Some("US01".into()),
            sales_order_id: None,
            customer_id: Some("CUST-001".into()),
            plant_id: None,
            reason: "Cosmetic scratch concession".into(),
            notes: None,
            lines: vec![CreateRmaLineInput {
                line_no: None,
                item_id: "PART-VALVE-01".into(),
                description: None,
                qty_authorized: Decimal::new(1, 0),
                unit_price: Some(Decimal::new(120, 0)),
                unit: None,
                disposition: None,
            }],
        },
    )
    .expect("create concession rma");
    let conc_id = concession_rma["id"].as_str().expect("conc id").to_string();
    let conc_cm = CrmEngine::issue_rma_credit_memo(
        &db,
        &ctx,
        &dir.path().join("attachments"),
        &conc_id,
        IssueCreditMemoRequest {
            posting_date: Some("2026-06-22".into()),
            amount: Some(Decimal::new(35, 0)),
            allow_without_receipt: true,
            adjustment_reason: Some("Agreed cosmetic allowance without return".into()),
            ..Default::default()
        },
    )
    .expect("issue concession credit memo");
    assert_eq!(conc_cm["credit_memo"]["credit_total"], "35.00");
    assert_eq!(
        conc_cm["credit_memo"]["adjustment_reason"],
        "Agreed cosmetic allowance without return"
    );
}
