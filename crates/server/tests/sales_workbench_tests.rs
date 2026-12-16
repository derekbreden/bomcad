mod common;

use axum::http::{Method, StatusCode};
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::json;

use common::{assert_matches_openapi, json_req, send_json};

#[tokio::test]
async fn end_to_end_configurator_and_sales_workbench_routes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let auth = app.auth();
    let spec = openapi_json(&route_table());

    // Create a VoltTrack-aligned tenant so scoped built-in family matching can be tested alongside
    // custom families and full sales workbench flows.
    let (st, _, created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({ "slug": "volttrack-sales", "business_profile": "manufacturing" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    // Register a real SalesRep user and a real Accountant user so blocker ownership and RBAC
    // approval staging (SalesRep -> 202, Admin -> 200) are exercised cleanly.
    let sales_user = auth
        .register_user("maya.sales@volttrack.test", "Maya Chen", "sales-pass-123")
        .expect("register sales rep");
    auth.grant_membership(
        &sales_user.user_id,
        "volttrack-sales",
        vec![bomcad_erp_core::Role::SalesRep],
        vec![],
        vec![],
    )
    .expect("grant sales rep");
    let sales_tok = auth
        .mint_api_token(
            &sales_user.user_id,
            "volttrack-sales",
            "sales-wb",
            vec![bomcad_erp_core::Role::SalesRep],
            vec![],
            vec![],
            None,
        )
        .expect("sales token");
    let sales_auth = format!("Bearer {}", sales_tok.raw_token);

    let fin_user = auth
        .register_user("david.fin@volttrack.test", "David Patel", "fin-pass-123")
        .expect("register accountant");
    auth.grant_membership(
        &fin_user.user_id,
        "volttrack-sales",
        vec![bomcad_erp_core::Role::Accountant],
        vec![],
        vec![],
    )
    .expect("grant accountant");

    // Seed company, plants, items, customer, and sales order via master routes.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/master/companies",
            Some(&owner_auth),
            None,
            Some(json!({
                "company_code": "VT01",
                "legal_name": "VoltTrack Systems Inc.",
                "business_profile": "enterprise_mfg",
                "country_iso2": "US",
                "base_currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    for (plant_id, name) in [("US-01", "Austin Main"), ("US-02", "Detroit Overflow")] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/volttrack-sales/master/plants",
                Some(&owner_auth),
                None,
                Some(json!({
                    "plant_id": plant_id,
                    "company": "VT01",
                    "name": name,
                    "country_iso2": "US",
                    "timezone": "America/Chicago",
                    "calendar_code": "US"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    for (id, name, cost, price) in [
        ("ITEM-PRIMARY", "Heavy Duty Cable Drum", "120.000000", "200.00"),
        ("ITEM-SUB", "Reinforced Cable Drum Rev B", "110.000000", "210.00"),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/volttrack-sales/master/items",
                Some(&owner_auth),
                None,
                Some(json!({
                    "id": id,
                    "company": "VT01",
                    "sku": id,
                    "name": name,
                    "kind": "manufactured",
                    "base_unit": "ea",
                    "standard_unit_cost_6dp": cost,
                    "default_sell_price": price
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/master/customers",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "CUST-VT-01",
                "company": "VT01",
                "code": "ACME-IND",
                "name": "Acme Industrial Power",
                "customer_tier": "distributor",
                "credit_limit": "5000.00",
                "payment_terms_days": 30,
                "billing_address": {
                    "street": "100 Main St",
                    "city": "Austin",
                    "state": "TX",
                    "postal_code": "78701",
                    "country_iso2": "US"
                },
                "shipping_address": {
                    "street": "100 Main St",
                    "city": "Austin",
                    "state": "TX",
                    "postal_code": "78701",
                    "country_iso2": "US"
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    // ------------------------------------------------------------------------
    // 1. Configurator families, custom family CRUD, domains, configure/evaluate
    // ------------------------------------------------------------------------
    let (st, _, fams) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/configurator/families?company=VT01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fams}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/configurator/families",
        Method::GET,
        st,
        &fams,
    );
    let fam_ids: Vec<&str> = fams["data"]["families"]
        .as_array()
        .expect("families array")
        .iter()
        .filter_map(|f| f["family_id"].as_str())
        .collect();
    assert!(fam_ids.contains(&"VT-MCR"), "expected VT-MCR in {fam_ids:?}");
    assert!(
        !fam_ids.contains(&"HSM-CFG"),
        "non-matching HSM-CFG should stay hidden without include_samples=true"
    );

    let (st, _, all_fams) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/configurator/families?company=VT01&include_samples=true",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{all_fams}");
    let all_ids: Vec<&str> = all_fams["data"]["families"]
        .as_array()
        .expect("all families")
        .iter()
        .filter_map(|f| f["family_id"].as_str())
        .collect();
    assert!(all_ids.contains(&"VT-MCR") && all_ids.contains(&"HSM-CFG"));

    // Create, list, get, update, configure, and delete a custom product family.
    let custom_payload = json!({
        "company": "VT01",
        "family_code": "VT-JBX",
        "name": "Custom Junction Box",
        "description": "Industrial NEMA junction box",
        "plant": "US-01",
        "base_price": "450.00",
        "characteristics": [
            {
                "name": "enclosure",
                "label": "Enclosure",
                "type": "enum",
                "options": ["NEMA4", "NEMA4X"],
                "default": "NEMA4"
            },
            {
                "name": "voltage",
                "label": "Voltage",
                "type": "enum",
                "options": ["240V", "480V"],
                "default": "240V"
            }
        ],
        "compatibility_rules": [
            {
                "id": "R-480-4X",
                "kind": "forbid",
                "when": { "voltage": "480V" },
                "then": { "enclosure": "NEMA4" },
                "message": "480V requires NEMA4X enclosure"
            }
        ]
    });
    let (st, _, cf_created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/configurator/custom-families",
            Some(&owner_auth),
            None,
            Some(custom_payload),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cf_created}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/configurator/custom-families",
        Method::POST,
        st,
        &cf_created,
    );

    let (st, _, cf_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/configurator/custom-families?company=VT01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cf_list}");
    assert_eq!(cf_list["data"]["count"], 1);

    let (st, _, cf_get) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/configurator/custom-families/VT-JBX?company=VT01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cf_get}");
    assert_eq!(cf_get["data"]["family"]["family_code"], "VT-JBX");

    let (st, _, cf_upd) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/volttrack-sales/configurator/custom-families/VT-JBX",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "VT01",
                "name": "Custom Junction Box Rev 2",
                "plant": "US-01",
                "base_price": "475.00",
                "characteristics": [
                    {
                        "name": "enclosure",
                        "label": "Enclosure",
                        "type": "enum",
                        "options": ["NEMA4", "NEMA4X"],
                        "default": "NEMA4"
                    },
                    {
                        "name": "voltage",
                        "label": "Voltage",
                        "type": "enum",
                        "options": ["240V", "480V"],
                        "default": "240V"
                    }
                ],
                "compatibility_rules": [
                    {
                        "id": "R-480-4X",
                        "kind": "forbid",
                        "when": { "voltage": "480V" },
                        "then": { "enclosure": "NEMA4" },
                        "message": "480V requires NEMA4X enclosure"
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cf_upd}");
    assert_eq!(cf_upd["data"]["family"]["name"], "Custom Junction Box Rev 2");

    // Domains endpoint prunes NEMA4 when 480V is selected.
    let (st, _, doms) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/configurator/domains",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "family_id": "VT-JBX",
                "selections": { "voltage": "480V" }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{doms}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/configurator/domains",
        Method::POST,
        st,
        &doms,
    );
    assert!(
        !doms["data"]["pruned_options"]
            .as_array()
            .expect("pruned_options")
            .is_empty(),
        "expected NEMA4 to be pruned under 480V: {doms}"
    );

    // Configure & evaluate routes on VT-MCR built-in 3D family.
    let vt_selections = json!({
        "drum_diameter_mm": 600,
        "motor_frame": "IEC100",
        "bracket_profile": "Standard",
        "travel_length_m": 60,
        "voltage": "400V",
        "slip_ring_poles": 4
    });
    let cfg_body = json!({
        "company": "VT01",
        "family_id": "VT-MCR",
        "customer_id": "CUST-VT-01",
        "qty": "2",
        "selections": vt_selections
    });
    let (st, _, cfg) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/configurator/configure",
            Some(&sales_auth),
            None,
            Some(cfg_body),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cfg}");
    assert_eq!(cfg["data"]["valid"], true, "{cfg}");
    assert!(cfg["data"]["configured_sku"].as_str().is_some());

    let (st, _, cf_del) = send_json(
        &router,
        json_req(
            Method::DELETE,
            "/api/tenants/volttrack-sales/configurator/custom-families/VT-JBX?company=VT01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cf_del}");
    assert_eq!(cf_del["data"]["deleted"], true);

    // ------------------------------------------------------------------------
    // 2. Price Lists (VK11) & Margin-Floor Price Lookup
    // ------------------------------------------------------------------------
    let (st, _, pl_created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/price-lists",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "VT01",
                "id": "PL-STD-2026",
                "name": "Standard Industrial 2026",
                "currency": "USD",
                "entries": [
                    {
                        "part_id": "ITEM-PRIMARY",
                        "base_unit_price": "200.00",
                        "max_discount_pct": "15",
                        "volume_tiers": [
                            { "min_qty": "10", "unit_price": "180.00" }
                        ]
                    }
                ],
                "discount_rules": [
                    {
                        "name": "Distributor Tier",
                        "customer_tier": "distributor",
                        "discount_pct": "5"
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{pl_created}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/price-lists",
        Method::POST,
        st,
        &pl_created,
    );

    let (st, _, pls) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/sales/price-lists?company=VT01",
            Some(&sales_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{pls}");
    assert_eq!(pls["data"]["count"], 1);

    let (st, _, lookup) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/price-lookup",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "customer_id": "CUST-VT-01",
                "part_id": "ITEM-PRIMARY",
                "qty": "12",
                "proposed_unit_price": "130.00"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{lookup}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/price-lookup",
        Method::POST,
        st,
        &lookup,
    );
    assert_eq!(lookup["data"]["below_margin_floor"], true, "{lookup}");
    assert_eq!(lookup["data"]["requires_pricing_approval"], true, "{lookup}");

    // ------------------------------------------------------------------------
    // 3. Sales Order Diagnostics, Readiness Summary, Blocks (202 vs 200), Pricing Approval
    // ------------------------------------------------------------------------
    let (st, _, so_created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-WB-1001",
                "company": "VT01",
                "plant_id": "US-01",
                "customer_id": "CUST-VT-01",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "status": "confirmed",
                "credit_status": "blocked",
                "delivery_block": "CREDIT_HOLD",
                "lines": [
                    {
                        "line_no": 10,
                        "item_id": "ITEM-PRIMARY",
                        "description": "Heavy Duty Cable Drum",
                        "qty_ordered": "10",
                        "unit": "ea",
                        "unit_price": "130.00",
                        "requested_date": "2026-06-15"
                    },
                    {
                        "line_no": 20,
                        "item_id": "VT-MCR",
                        "description": "VoltTrack Cable Reel",
                        "qty_ordered": "2",
                        "unit": "ea",
                        "unit_price": "1500.00",
                        "is_configured_mto": true,
                        "configuration_json": { "family_id": "VT-MCR" }
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{so_created}");

    let (st, _, summary) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/sales/orders/readiness-summary?company=VT01",
            Some(&sales_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{summary}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/orders/readiness-summary",
        Method::GET,
        st,
        &summary,
    );
    assert_eq!(summary["data"]["open_orders"], 1);
    assert!(
        summary["data"]["by_order"]["SO-WB-1001"]["blocker_departments"]
            .as_array()
            .is_some(),
        "expected blocker_departments in readiness summary: {summary}"
    );

    let (st, _, diag) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/diagnostics?company=VT01",
            Some(&sales_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{diag}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/orders/{id}/diagnostics",
        Method::GET,
        st,
        &diag,
    );
    assert_eq!(diag["data"]["can_ship"], false);
    // Finance blockers resolve to our real tenant Accountant member "David Patel".
    let finance_blocker = diag["data"]["blockers"]
        .as_array()
        .expect("blockers")
        .iter()
        .find(|b| b["department"] == "Finance")
        .expect("finance blocker");
    assert_eq!(finance_blocker["owner_name"], "David Patel");

    // SalesRep requesting credit/delivery release -> 202 Accepted (staged proposal).
    let (st, _, staged_blocks) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/blocks",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "credit_status": "released",
                "delivery_block": null,
                "reason": "Customer wired deposit"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{staged_blocks}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/orders/{id}/blocks",
        Method::POST,
        st,
        &staged_blocks,
    );
    assert_eq!(staged_blocks["data"]["staged_for_approval"], true);

    // Admin directly releasing blocks -> 200 OK.
    let (st, _, released_blocks) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/blocks",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "VT01",
                "credit_status": "released",
                "delivery_block": null,
                "reason": "Finance confirmed wire"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{released_blocks}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/orders/{id}/blocks",
        Method::POST,
        st,
        &released_blocks,
    );

    // Request pricing approval -> 202 Accepted.
    let (st, _, pricing_req) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/request-pricing-approval",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "line_no": 10,
                "reason": "Strategic volume commitment"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{pricing_req}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/orders/{id}/request-pricing-approval",
        Method::POST,
        st,
        &pricing_req,
    );

    // ------------------------------------------------------------------------
    // 4. Order Rescue: Split Line, Swap SKU, Override Plant, Reconfigure Line
    // ------------------------------------------------------------------------
    let (st, _, split) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/split-line",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "line_no": 10,
                "ship_now_qty": "4",
                "backorder_requested_date": "2026-06-30"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{split}");
    assert_eq!(split["data"]["split_summary"]["backorder_qty"], "6");

    let (st, _, swapped) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/lines/10/swap-sku",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "substitute_item_id": "ITEM-SUB",
                "reason": "Customer approved Rev B substitute"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{swapped}");
    assert_eq!(swapped["data"]["swapped_to"], "ITEM-SUB");

    let (st, _, plant_ov) = send_json(
        &router,
        json_req(
            Method::PATCH,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/lines/10/plant",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "fulfillment_plant_id": "US-02",
                "reason": "Ship from Detroit overflow"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plant_ov}");
    assert_eq!(plant_ov["data"]["fulfillment_plant_id"], "US-02");

    let (st, _, reconf) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/lines/20/reconfigure",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "family_id": "VT-MCR",
                "selections": vt_selections,
                "reason": "Refresh variant pricing and 3D fit"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reconf}");
    assert_eq!(reconf["data"]["fit_verified"], true, "{reconf}");

    // ------------------------------------------------------------------------
    // 5. Notes, Escalations Queue, Customer 360, Multi-Plant ATP & Rescue STO
    // ------------------------------------------------------------------------
    let (st, _, note_created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/notes",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "department": "operations",
                "kind": "escalation",
                "priority": "high",
                "body": "Expedite shipment from US-02"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{note_created}");
    let note_id = note_created["data"]["note"]["id"]
        .as_str()
        .expect("note id")
        .to_string();

    let (st, _, note_patched) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/notes/{note_id}"),
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "status": "in_progress",
                "assignee": "US-02 Planner"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{note_patched}");
    assert_eq!(note_patched["data"]["note"]["status"], "in_progress");

    let (st, _, escalations) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/sales/escalations?company=VT01&status=unresolved",
            Some(&sales_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{escalations}");
    assert!(escalations["data"]["open_count"].as_u64().unwrap_or(0) >= 1);

    let (st, _, note_resolved) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volttrack-sales/sales/orders/SO-WB-1001/notes/{note_id}/resolve"),
            Some(&sales_auth),
            None,
            Some(json!({ "company": "VT01", "resolved": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{note_resolved}");
    assert_eq!(note_resolved["data"]["note"]["resolved"], true);

    let (st, _, c360) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack-sales/sales/customers/CUST-VT-01/360?company=VT01",
            Some(&sales_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c360}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/customers/{id}/360",
        Method::GET,
        st,
        &c360,
    );
    assert_eq!(c360["data"]["customer"]["id"], "CUST-VT-01");
    assert_eq!(c360["data"]["orders"].as_array().expect("orders").len(), 1);

    let (st, _, atp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack-sales/sales/atp",
            Some(&sales_auth),
            None,
            Some(json!({
                "company": "VT01",
                "part_id": "ITEM-SUB",
                "requested_plant": "US-01",
                "qty_requested": "4"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{atp}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/atp",
        Method::POST,
        st,
        &atp,
    );

    let request_transfer = |due: Option<&str>| json_req(
        Method::POST,
        "/api/tenants/volttrack-sales/sales/atp/stage-rescue-sto",
        Some(&sales_auth),
        None,
        Some(json!({
            "company": "VT01", "from_plant": "US-02", "to_plant": "US-01",
            "part_id": "ITEM-SUB", "qty": "4", "sales_order_id": "SO-WB-1001",
            "due_date": due,
        })),
    );
    let (st, _, no_stock) = send_json(&router, request_transfer(None)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{no_stock}");
    let (st, _, receipt) = send_json(&router, json_req(
        Method::POST, "/api/tenants/volttrack-sales/ledger/movements",
        Some(&owner_auth), None,
        Some(json!({
            "company": "VT01", "plant": "US-02", "storage_location": "FG01",
            "movement_type": "101", "part_id": "ITEM-SUB", "qty": "40", "unit": "ea",
            "unit_cost": "110.00", "posting_date": "2026-06-01",
        })),
    )).await;
    assert_eq!(st, StatusCode::CREATED, "{receipt}");
    let (st, _, too_soon) = send_json(&router, request_transfer(Some("2000-01-01"))).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{too_soon}");
    let (st, _, sto) = send_json(&router, request_transfer(None)).await;
    assert_eq!(st, StatusCode::CREATED, "{sto}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/atp/stage-rescue-sto",
        Method::POST,
        st,
        &sto,
    );
    assert!(sto["data"]["proposal_id"].as_str().is_some());
}

#[tokio::test]
async fn customer_360_handler_resolves_tenant_member_actor_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3495)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let auth = app.auth();

    let (st, _, created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({ "slug": "c360-names", "business_profile": "manufacturing" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    let diane = auth
        .register_user("diane@c360.test", "Diane Accountant", "acct-pass-123")
        .expect("register accountant");
    auth.grant_membership(&diane.user_id, "c360-names", vec![Role::Accountant], vec![], vec![])
        .expect("grant accountant");
    let diane_tok = auth
        .mint_api_token(
            &diane.user_id,
            "c360-names",
            "diane-token",
            vec![Role::Accountant],
            vec![],
            vec![],
            None,
        )
        .expect("diane token");
    let diane_auth = format!("Bearer {}", diane_tok.raw_token);

    let shari = auth
        .register_user("shari@c360.test", "Shari Sales", "sales-pass-123")
        .expect("register sales rep");
    auth.grant_membership(&shari.user_id, "c360-names", vec![Role::SalesRep], vec![], vec![])
        .expect("grant sales rep");
    let shari_tok = auth
        .mint_api_token(
            &shari.user_id,
            "c360-names",
            "shari-token",
            vec![Role::SalesRep],
            vec![],
            vec![],
            None,
        )
        .expect("shari token");
    let shari_auth = format!("Bearer {}", shari_tok.raw_token);

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/c360-names/master/companies",
            Some(&owner_auth),
            None,
            Some(json!({
                "company_code": "US01",
                "legal_name": "Midwest Hydraulic Components Inc.",
                "business_profile": "enterprise_mfg",
                "country_iso2": "US",
                "base_currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/c360-names/master/plants",
            Some(&owner_auth),
            None,
            Some(json!({
                "plant_id": "P100",
                "company": "US01",
                "name": "Milwaukee Plant",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/c360-names/master/customers",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "CUST-HTTP-360",
                "company": "US01",
                "code": "C360",
                "name": "Northstar Heavy Equipment",
                "billing_address": {
                    "street": "500 Commerce Dr",
                    "city": "Green Bay",
                    "state": "WI",
                    "postal_code": "54301",
                    "country_iso2": "US"
                },
                "shipping_address": {
                    "street": "880 Assembly Way",
                    "city": "Appleton",
                    "state": "WI",
                    "postal_code": "54911",
                    "country_iso2": "US"
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/c360-names/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-HTTP-360",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-HTTP-360",
                "order_date": "2026-06-10",
                "requested_date": "2026-06-25",
                "currency": "USD",
                "status": "confirmed",
                "credit_status": "blocked",
                "lines": [{
                    "line_no": 1,
                    "item_id": "VALVE-100",
                    "description": "Hydraulic Valve",
                    "qty_ordered": "2",
                    "unit": "ea",
                    "unit_price": "400.00"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, released) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/c360-names/sales/orders/SO-HTTP-360/blocks",
            Some(&diane_auth),
            None,
            Some(json!({
                "company": "US01",
                "credit_status": "released",
                "reason": "Wire transfer confirmed"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{released}");

    let (st, _, c360) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/c360-names/sales/customers/CUST-HTTP-360/360?company=US01",
            Some(&shari_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c360}");

    let history = c360["data"]["credit_history"]
        .as_array()
        .expect("credit_history array");
    let diane_ev = history
        .iter()
        .find(|ev| ev["actor_id"] == diane.user_id)
        .expect("diane audit event");
    assert_eq!(diane_ev["actor_name"], "Diane Accountant");
}
