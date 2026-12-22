use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, BooksWorkspace, CreateInvoiceRequest, InvoiceLineInput, build_finance_engine,
    create_customer_invoice, list_customer_invoices,
};
use bomcad_crm::{
    AssignCustomerOwnerRequest, BlanketLineInput, BlanketReleaseLineInput, CreateActivityRequest,
    CreateBlanketOrderRequest, CreateBlanketReleaseRequest, CreateOpportunityRequest,
    CreateRmaRequest, CreditRmaRequest, CrmContext, CrmEngine, FlexAddressInput,
    ListFollowUpsQuery, ListOpportunitiesQuery, MemberInfo, ReceiveRmaRequest,
    UpdateActivityRequest, UpdateOpportunityRequest, UpsertShipToRequest,
};
use bomcad_erp_core::{Actor, CompanyCode, ErpError, EventFilter, EventStore, Role};
use bomcad_ledger::{StockBucket, StockLedger};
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
fn crm_end_to_end_opportunities_activities_accounts_and_blankets() {
    let (db, _dir) = seed_tenant();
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
}

fn person(id: &str, role: Role) -> Actor {
    Actor {
        id: id.into(),
        display_name: id.into(),
        roles: vec![role],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![],
    }
}

fn restocks(db: &TenantDb) -> usize {
    db.query(&EventFilter {
        aggregate_type: Some("stock".into()),
        event_type: Some("stock.rma_restocked".into()),
        ..Default::default()
    })
    .expect("stock events")
    .len()
}

#[test]
fn a_return_waits_for_its_goods_restocks_once_and_credits_through_books() {
    let (db, dir) = seed_tenant();
    let company = CompanyCode::new("US01");
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        company.clone(),
        dir.path().join("attachments"),
        None,
    )
    .expect("books");
    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-1001".into(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            due_date: None,
            customer_id: "CUST-001".into(),
            customer_name: "Midwest Pump Co".into(),
            estimate_id: None,
            revenue_account: None,
            lines: vec![InvoiceLineInput {
                part_id: "PART-VALVE-01".into(),
                description: "High-Pressure Check Valve".into(),
                quantity: Decimal::new(4, 0),
                unit_price: Decimal::new(120, 0),
                is_service: false,
                ..Default::default()
            }],
            tax_amount: None,
            tax_note: String::new(),
            sign_off: ActionSignOff::owner_confirmed("u-ruth"),
            ..Default::default()
        },
    )
    .expect("invoice");

    let shari = person("u-shari", Role::SalesRep);
    let walt = person("u-walt", Role::WarehouseOperator);
    let quality = person("u-quinn", Role::QualityInspector);
    let ruth = person("u-ruth", Role::Accountant);
    let tenant = dir.path();

    let rma = CrmEngine::create_rma(
        &db,
        &CrmContext { actor: &shari, members: &[] },
        serde_json::from_value::<CreateRmaRequest>(json!({
            "company": "US01", "customer_id": "CUST-001", "reason": "Seals leak",
            "lines": [{ "item_id": "PART-VALVE-01", "qty_authorized": "3", "destination": "fg" }]
        }))
        .unwrap(),
    )
    .expect("authorize before the goods arrive");
    let id = rma["id"].as_str().unwrap().to_string();
    assert_eq!(rma["status"], "authorized");
    assert_eq!(rma["authorized_total"], "360.00");

    let credit = |actor: &Actor, credit_id: &str| {
        CrmEngine::credit_rma(
            &db,
            &CrmContext { actor, members: &[] },
            tenant,
            &id,
            serde_json::from_value::<CreditRmaRequest>(json!({
                "company": "US01", "credit_id": credit_id, "date": "2026-06-12",
                "apply_to_invoice_id": "INV-1001"
            }))
            .unwrap(),
        )
    };
    assert!(credit(&ruth, "CR-1").unwrap_err().to_string().contains("Receive the goods"));

    let receive = |actor: &Actor, body: serde_json::Value| {
        CrmEngine::receive_rma(
            &db,
            &CrmContext { actor, members: &[] },
            tenant,
            &id,
            serde_json::from_value::<ReceiveRmaRequest>(body).unwrap(),
        )
    };
    let two = json!({ "company": "US01", "posting_date": "2026-06-10",
        "lines": [{ "item_id": "PART-VALVE-01", "qty_received": "2", "unit_cost": "45" }] });
    assert!(matches!(receive(&quality, two.clone()), Err(ErpError::Unauthorized { .. })));
    let partial = receive(&walt, two).expect("receive part of the return");
    assert_eq!(partial["rma"]["status"], "partially_received");
    assert_eq!(partial["goods"][0]["plant"], "US-01");
    assert_eq!(partial["goods"][0]["storage_location"], "MAIN");
    assert_eq!(partial["goods"][0]["destination"], "fg");
    assert_eq!(partial["goods"][0]["value"].as_str().unwrap().parse::<Decimal>().unwrap(), Decimal::new(90, 0));

    let too_many = json!({ "company": "US01",
        "lines": [{ "item_id": "PART-VALVE-01", "qty_received": "2", "unit_cost": "45" }] });
    assert!(receive(&walt, too_many).unwrap_err().to_string().contains("expects 1 more"));
    let last = receive(&walt, json!({ "company": "US01", "posting_date": "2026-06-11",
        "lines": [{ "item_id": "PART-VALVE-01", "qty_received": "1", "unit_cost": "45",
                    "destination": "scrap" }] }))
    .expect("scrap the last one");
    assert_eq!(last["rma"]["status"], "received");
    assert_eq!(last["rma"]["received_total"], "360.00");

    let stock = StockLedger::project(db.as_ref(), &company).expect("ledger");
    let shelf = stock
        .positions()
        .find(|p| p.key.bucket == StockBucket::Unrestricted && !p.on_hand.is_zero())
        .expect("back in stock");
    assert_eq!(shelf.key.storage_location.as_str(), "MAIN");
    assert_eq!(shelf.on_hand, Decimal::new(2, 0));
    assert_eq!(
        stock.positions().map(|p| p.on_hand).sum::<Decimal>(),
        Decimal::new(2, 0)
    );
    assert_eq!(restocks(&db), 2);

    assert!(matches!(credit(&walt, "CR-1"), Err(ErpError::Unauthorized { .. })));
    let credited = credit(&ruth, "CR-1").expect("credit the received goods");
    assert_eq!(credited["rma"]["status"], "credited");
    assert_eq!(credited["rma"]["credit_id"], "CR-1");
    assert_eq!(credited["rma"]["credit_total"], "360.00");
    assert_eq!(credited["credit"]["rma_id"], id.as_str());
    assert_eq!(credited["credit"]["status"], "applied");
    assert_eq!(restocks(&db), 2, "the credit does not shelve the goods again");
    assert_eq!(credit(&ruth, "CR-1").expect("the same credit again")["credit"]["invoice_id"], "CR-1");
    assert!(credit(&ruth, "CR-2").unwrap_err().to_string().contains("was credited on CR-1"));
    assert!(
        receive(&walt, json!({ "company": "US01",
            "lines": [{ "item_id": "PART-VALVE-01", "qty_received": "1", "unit_cost": "45" }] }))
        .unwrap_err()
        .to_string()
        .contains("was credited on CR-1")
    );

    let money_in = list_customer_invoices(&ws, chrono::NaiveDate::from_ymd_opt(2026, 6, 30).unwrap())
        .expect("money in");
    let memo = money_in.invoices.iter().find(|i| i.invoice_id == "CR-1").expect("credit in Money In");
    assert_eq!(memo.rma_id.as_deref(), Some(id.as_str()));
    assert_eq!(memo.grand_total, Decimal::new(-360, 0));
    assert_eq!(memo.lines[0].part_id, "PART-VALVE-01");
    assert_eq!(memo.lines[0].quantity, Decimal::new(3, 0));
    let invoice = money_in.invoices.iter().find(|i| i.invoice_id == "INV-1001").unwrap();
    assert_eq!(invoice.open_amount, Decimal::new(120, 0));
    assert!(money_in.reconciles_to_gl);

    let tb = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), &company, chrono::NaiveDate::from_ymd_opt(2026, 6, 30).unwrap())
        .unwrap();
    assert_eq!(tb.account_debit_minus_credit("1320"), Decimal::new(90, 0));
    assert_eq!(tb.account_debit_minus_credit("5000"), Decimal::new(-135, 0));
    assert_eq!(tb.account_debit_minus_credit("2110"), Decimal::ZERO);
    assert_eq!(tb.account_debit_minus_credit("1200"), Decimal::new(120, 0));
    let journals = db
        .query(&EventFilter {
            aggregate_type: Some("journal".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(journals.iter().all(|j| !j.aggregate_id.starts_with("JE-CM")));
}
