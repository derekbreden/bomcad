mod common;

use axum::http::{Method, StatusCode, header::SET_COOKIE};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send, send_json};

#[tokio::test]
async fn lifecycle_controls_auth_wip_sto_jira_mrp_split_ship_and_pick_list() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    for path in [
        "/api/auth/register",
        "/api/tenants/{tenant}/members",
        "/api/tenants/{tenant}/tokens",
        "/api/tenants/{tenant}/ops/transfers/{id}/ship",
        "/api/tenants/{tenant}/ops/transfers/{id}/receive",
        "/api/tenants/{tenant}/integrations/jira/export-eco",
    ] {
        assert!(
            spec["paths"].get(path).is_some(),
            "OpenAPI spec missing route '{path}'"
        );
    }

    // 0. Public status reports needs_setup=true before the first human user registers.
    let (st, _, status_before) = send_json(
        &router,
        json_req(Method::GET, "/api/status", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{status_before}");
    assert_matches_openapi(&spec, "/api/status", Method::GET, st, &status_before);
    assert_eq!(status_before["data"]["auth_mode"], "local_single_owner");
    assert_eq!(status_before["data"]["storage_backend"], "sqlite_wal");
    assert_eq!(status_before["data"]["loopback_enabled"], true);
    assert_eq!(status_before["data"]["needs_setup"], true);

    // 1. Public registration sets an authenticated session cookie.
    let (st, hdrs, reg) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/auth/register",
            None,
            None,
            Some(json!({
                "email": "kelly.reg@controls.example",
                "display_name": "Kelly Registered",
                "password": "RegPass!2026"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{reg}");
    assert_matches_openapi(&spec, "/api/auth/register", Method::POST, st, &reg);
    let eng_user_id = reg["data"]["user"]["user_id"]
        .as_str()
        .expect("registered user_id")
        .to_string();
    assert_eq!(reg["data"]["user"]["display_name"], "Kelly Registered");
    let cookie_raw = hdrs
        .get(SET_COOKIE)
        .expect("set-cookie header")
        .to_str()
        .expect("cookie utf8");
    let eng_cookie = cookie_raw
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string();
    assert!(eng_cookie.starts_with(&format!("{SESSION_COOKIE_NAME}=")));

    let (st, _, me) = send_json(
        &router,
        json_req(Method::GET, "/api/auth/me", None, Some(&eng_cookie), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["data"]["user_id"], eng_user_id);

    let (st, _, status_after) = send_json(
        &router,
        json_req(Method::GET, "/api/status", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{status_after}");
    assert_eq!(status_after["data"]["needs_setup"], false);

    // Register a planner for MM02 governance checks.
    let planner = app
        .auth()
        .register_user("pat.plan@controls.example", "Pat Planner", "PlanPass!2026")
        .expect("register planner");
    let planner_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("pat.plan@controls.example", "PlanPass!2026")
            .expect("auth planner")
            .raw_token
    );

    // Create tenant workspace and grant non-admin roles.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "ctrl-co",
                "business_profile": "enterprise_mfg"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    for (uid, role) in [(&eng_user_id, Role::Engineer), (&planner.user_id, Role::Planner)] {
        let (st, _, body) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/ctrl-co/members",
                Some(&owner_auth),
                None,
                Some(json!({
                    "user_id": uid,
                    "roles": [role],
                    "allowed_companies": [],
                    "allowed_plants": []
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
    }

    // 2. GET /members is readable by non-admin workspace members, while mutations remain admin-only.
    let (st, _, members) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ctrl-co/members",
            None,
            Some(&eng_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{members}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/members", Method::GET, st, &members);
    assert!(
        members["data"]["members"]
            .as_array()
            .expect("members array")
            .len()
            >= 2,
        "expected seeded members: {members}"
    );

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/members",
            None,
            Some(&eng_cookie),
            Some(json!({
                "user_id": planner.user_id,
                "roles": ["admin"]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 3. Mint token supports expires_in_days and validates bounds.
    let (st, _, minted) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/tokens",
            Some(&owner_auth),
            None,
            Some(json!({
                "label": "Agent 30d",
                "is_agent": true,
                "expires_in_days": 30
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{minted}");
    assert!(minted["data"]["record"]["expires_at"].is_string());

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/tokens",
            Some(&owner_auth),
            None,
            Some(json!({
                "label": "Bad TTL",
                "is_agent": true,
                "expires_in_days": 400
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Seed company, two plants, customer, vendor, items, and BOM.
    let (st, _, co) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/companies",
            Some(&owner_auth),
            None,
            Some(json!({
                "company_code": "US01",
                "legal_name": "Controls Manufacturing LLC",
                "base_currency": "USD",
                "fiscal_year_start_month": 1,
                "business_profile": "enterprise_mfg",
                "country_iso2": "US"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{co}");

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/accounts/apply-template",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "business_profile": "enterprise_mfg"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for (pid, pname) in [("P100", "Milwaukee"), ("P200", "Austin")] {
        let (st, _, pl) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/ctrl-co/master/plants",
                Some(&owner_auth),
                None,
                Some(json!({
                    "plant_id": pid,
                    "company": "US01",
                    "name": pname,
                    "country_iso2": "US",
                    "calendar_code": "US-STD",
                    "timezone": "America/Chicago"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{pl}");
    }

    let (st, _, cust) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/customers",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "CUST-CTRL",
                "company": "US01",
                "code": "CTRL",
                "name": "Apex Robotics",
                "currency": "USD",
                "payment_terms_days": 30,
                "shipping_address": {
                    "street": "100 Main St",
                    "city": "Chicago",
                    "state": "IL",
                    "postal_code": "60601",
                    "country_iso2": "US"
                },
                "billing_address": {
                    "street": "100 Main St",
                    "city": "Chicago",
                    "state": "IL",
                    "postal_code": "60601",
                    "country_iso2": "US"
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cust}");

    let (st, _, vend) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/vendors",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "V-CTRL",
                "company": "US01",
                "code": "VCTRL",
                "name": "Midwest Alloys",
                "currency": "USD",
                "payment_terms_days": 30
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{vend}");

    let (st, _, item_comp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/items",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "COMP-BOLT",
                "company": "US01",
                "sku": "COMP-BOLT",
                "name": "M8 Hex Bolt",
                "description": "Stainless M8 bolt",
                "kind": "purchased",
                "base_unit": "ea",
                "revision": "A",
                "standard_unit_cost_6dp": "2.500000",
                "default_sell_price": "8.00",
                "plant_mrp": {
                    "P100": {
                        "lead_time_days": 5,
                        "safety_stock": "0",
                        "lot_sizing": "EX"
                    }
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{item_comp}");

    let (st, _, item_asm) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/items",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "ASM-DRIVE",
                "company": "US01",
                "sku": "ASM-DRIVE",
                "name": "Drive Unit",
                "description": "Precision drive assembly",
                "kind": "manufactured",
                "base_unit": "ea",
                "revision": "A",
                "standard_unit_cost_6dp": "40.000000",
                "default_sell_price": "120.00",
                "plant_mrp": {
                    "P100": {
                        "lead_time_days": 7,
                        "safety_stock": "0",
                        "lot_sizing": "EX"
                    }
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{item_asm}");

    let (st, _, bom) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/boms",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "BOM-DRIVE-A",
                "company": "US01",
                "plant_id": "P100",
                "parent_item_id": "ASM-DRIVE",
                "revision": "A",
                "alt_bom": "01",
                "base_qty": "1",
                "lines": [{
                    "line_no": 10,
                    "component_item_id": "COMP-BOLT",
                    "qty_per": "2",
                    "unit": "ea",
                    "component_scrap_pct": "0"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{bom}");

    // 4. Planner cannot edit item name/description/sku, but can edit plant_mrp safety_stock.
    let mut bad_item = item_comp["data"]["data"].clone();
    bad_item["name"] = json!("Tampered Name");
    let (st, _, err_body) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/ctrl-co/master/items/COMP-BOLT",
            None,
            Some(&planner_cookie),
            Some(json!({
                "expected_version": item_comp["data"]["version"],
                "data": bad_item
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_body}");
    assert!(
        err_body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("name"),
        "{err_body}"
    );

    let mut ok_item = item_comp["data"]["data"].clone();
    ok_item["plant_mrp"]["P100"]["safety_stock"] = json!("3");
    let (st, _, updated_item) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/ctrl-co/master/items/COMP-BOLT",
            None,
            Some(&planner_cookie),
            Some(json!({
                "expected_version": item_comp["data"]["version"],
                "data": ok_item
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated_item}");

    let (st, _, item_clean) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/items",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PROD-CLEAN",
                "company": "US01",
                "sku": "PROD-CLEAN",
                "name": "Servo Controller",
                "description": "Production servo controller",
                "kind": "manufactured",
                "base_unit": "ea",
                "revision": "A",
                "standard_unit_cost_6dp": "40.000000",
                "default_sell_price": "120.00"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{item_clean}");

    // Receive initial stock into P100 (WH-MKE) and P200 (WH-AUS).
    for (plant, sloc, part, qty, cost) in [
        ("P100", "WH-MKE", "COMP-BOLT", "20", "2.50"),
        ("P200", "WH-AUS", "COMP-BOLT", "30", "2.50"),
        ("P100", "WH-MKE", "PROD-CLEAN", "4", "40.00"),
    ] {
        let (st, _, mv) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/ctrl-co/ledger/movements",
                Some(&owner_auth),
                None,
                Some(json!({
                    "company": "US01",
                    "plant": plant,
                    "storage_location": sloc,
                    "movement_type": "101",
                    "part_id": part,
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": cost,
                    "posting_date": "2026-06-01"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{mv}");
    }

    // 5. Work-order WIP integrity on PUT and DELETE /master/work-orders/{id}.
    let (st, _, wo_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/ops/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-WIP-1",
                "company": "US01",
                "plant_id": "P100",
                "item_id": "ASM-DRIVE",
                "revision": "A",
                "qty_ordered": "5",
                "start_date": "2026-06-02",
                "due_date": "2026-06-10",
                "release_immediately": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wo_resp}");

    let (st, _, kit_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/ops/work-orders/WO-WIP-1/kit",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "part_id": "COMP-BOLT",
                "qty": "4",
                "unit": "ea",
                "storage_location": "WH-MKE",
                "posting_date": "2026-06-02"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{kit_resp}");

    let (st, _, wo_master) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ctrl-co/master/work-orders/WO-WIP-1",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wo_master}");
    let wo_ver = wo_master["data"]["version"].as_u64().expect("wo version");

    // Attempting to strip issued components via Master Data returns 409 Conflict.
    let mut bad_wo = wo_master["data"]["data"].clone();
    bad_wo["components"] = json!([]);
    let (st, _, wip_err) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/ctrl-co/master/work-orders/WO-WIP-1",
            Some(&owner_auth),
            None,
            Some(json!({
                "expected_version": wo_ver,
                "data": bad_wo
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{wip_err}");

    // Attempting to cancel a WO with posted WIP via Master Data returns 409 Conflict.
    let mut cancel_wo = wo_master["data"]["data"].clone();
    cancel_wo["status"] = json!("cancelled");
    let (st, _, cancel_err) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/ctrl-co/master/work-orders/WO-WIP-1",
            Some(&owner_auth),
            None,
            Some(json!({
                "expected_version": wo_ver,
                "data": cancel_wo
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{cancel_err}");

    // Archiving an active/WIP work order returns 409 Conflict.
    let (st, _, arch_err) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/ctrl-co/master/work-orders/WO-WIP-1?expected_version={wo_ver}"),
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{arch_err}");

    // 6. Inter-plant STO open -> ship -> receive lifecycle + manual 641 sync.
    let (st, _, exp_open) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/ops/transfers/expedite",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "COMP-BOLT",
                "qty": "6",
                "dispatch_now": false,
                "posting_date": "2026-06-03"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{exp_open}");
    let sto_id = exp_open["data"]["transfer_id"]
        .as_str()
        .expect("sto id")
        .to_string();
    assert_eq!(exp_open["data"]["sto"]["status"], "open");

    let (st, _, shipped) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ctrl-co/ops/transfers/{sto_id}/ship"),
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "qty": "6",
                "posting_date": "2026-06-03"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{shipped}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ops/transfers/{id}/ship",
        Method::POST,
        st,
        &shipped,
    );
    assert_eq!(shipped["data"]["status"], "in_transit");
    assert_eq!(shipped["data"]["shipped_qty"], "6");
    assert_eq!(shipped["data"]["dest_storage_location"], "WH-MKE");

    // Double-shipping returns 409 Conflict.
    let (st, _, dup_ship) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ctrl-co/ops/transfers/{sto_id}/ship"),
            Some(&owner_auth),
            None,
            Some(json!({ "company": "US01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{dup_ship}");

    let (st, _, recvd) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ctrl-co/ops/transfers/{sto_id}/receive"),
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "posting_date": "2026-06-04"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{recvd}");
    assert_eq!(recvd["data"]["status"], "received");
    assert_eq!(recvd["data"]["received_qty"], "6");

    // Manual MIGO 641 syncs an open STO row.
    let (st, _, exp_migo) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/ops/transfers/expedite",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "COMP-BOLT",
                "qty": "4",
                "dispatch_now": false
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{exp_migo}");
    let sto_migo_id = exp_migo["data"]["transfer_id"]
        .as_str()
        .expect("migo sto id")
        .to_string();

    let (st, _, migo_ship) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/ledger/movements",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "plant": "P200",
                "storage_location": "WH-AUS",
                "dest_plant": "P100",
                "dest_storage_location": "WH-MKE",
                "movement_type": "641",
                "part_id": "COMP-BOLT",
                "qty": "4",
                "unit": "ea",
                "sto_id": sto_migo_id,
                "posting_date": "2026-06-04"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{migo_ship}");
    assert_eq!(migo_ship["data"]["order_synced"], true);

    // 7. Honest Jira ECO export + CO27 pick-list PDF with pending ECO cutover notice.
    let (st, _, eco_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/ecm/ecos",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "eco_id": "ECO-CTRL-1",
                "title": "Upgrade Drive Bolt Torque Spec",
                "part_id": "ASM-DRIVE",
                "from_rev": "A",
                "to_rev": "B",
                "reason": "Customer durability update"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{eco_resp}");

    let (st, _, jira_gen) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/integrations/jira/export-eco",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "eco_id": "ECO-CTRL-1",
                "project_key": "MECH"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{jira_gen}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/integrations/jira/export-eco",
        Method::POST,
        st,
        &jira_gen,
    );
    assert_eq!(jira_gen["data"]["mode"], "payload_generated");
    assert_eq!(jira_gen["data"]["export_status"], "payload_generated");
    assert!(jira_gen["data"]["external_issue_key"].is_null());
    assert_eq!(jira_gen["data"]["stamped"], false);
    assert_eq!(jira_gen["data"]["webhook_delivered"], false);
    assert!(jira_gen["data"]["payload"]["fields"]["summary"].is_string());

    let (st, _, jira_link) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/integrations/jira/export-eco",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "eco_id": "ECO-CTRL-1",
                "project_key": "MECH",
                "jira_key": "MECH-42"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{jira_link}");
    assert_eq!(jira_link["data"]["mode"], "linked");
    assert_eq!(jira_link["data"]["external_issue_key"], "MECH-42");
    assert_eq!(jira_link["data"]["stamped"], true);
    assert_eq!(jira_link["data"]["eco"]["external_issue_key"], "MECH-42");

    // Pick-list PDF for WO-WIP-1 renders cleanly with pending ECO-CTRL-1 on ASM-DRIVE.
    let (st, _, pdf_bytes) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ctrl-co/ops/work-orders/WO-WIP-1/pick-list.pdf?company=US01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(pdf_bytes.starts_with(b"%PDF-"), "expected PDF header");

    // 8. Unapproved Draft PO stays out of firm MD04 supply until issued; past-due PLO reschedule clamps start_date >= planning_date.
    let (st, _, draft_po) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/procure/purchase-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PO-DRAFT-NET",
                "company": "US01",
                "plant_id": "P100",
                "vendor_id": "V-CTRL",
                "status": "draft",
                "expected_date": "2026-06-15",
                "lines": [{
                    "line_no": 1,
                    "item_id": "COMP-BOLT",
                    "qty_ordered": "15",
                    "unit": "ea",
                    "unit_cost": "2.50"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{draft_po}");

    let (st, _, md04_draft) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ctrl-co/mrp/md04?company=US01&plant=P100&part_id=COMP-BOLT&planning_date=2026-06-10",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{md04_draft}");
    let md04_draft_rows = md04_draft["data"]["mrp"]["md04"]["COMP-BOLT"]["rows"]
        .as_array()
        .expect("md04 rows");
    assert!(
        !md04_draft_rows
            .iter()
            .any(|r| r["reference_id"].as_str() == Some("PO-DRAFT-NET-L1")),
        "unapproved draft PO should stay excluded from firm MD04 scheduled receipts: {md04_draft}"
    );

    let (st, _, issued_po) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/procure/purchase-orders/PO-DRAFT-NET/issue",
            Some(&owner_auth),
            None,
            Some(json!({ "company": "US01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{issued_po}");

    let (st, _, md04) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ctrl-co/mrp/md04?company=US01&plant=P100&part_id=COMP-BOLT&planning_date=2026-06-10",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{md04}");
    let md04_rows = md04["data"]["mrp"]["md04"]["COMP-BOLT"]["rows"]
        .as_array()
        .expect("md04 rows");
    assert!(
        md04_rows
            .iter()
            .any(|r| r["reference_id"].as_str() == Some("PO-DRAFT-NET-L1")),
        "expected issued PO in MD04 scheduled receipts: {md04}"
    );
    assert_eq!(
        md04["data"]["active_inbound_transfers"][0]["dest_storage_location"],
        "WH-MKE"
    );

    // Create a past-due planned order and reschedule it via OMDU exception execute.
    let (st, _, past_plo) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/planned-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PLO-PAST-1",
                "company": "US01",
                "plant_id": "P100",
                "part_id": "COMP-BOLT",
                "kind": "buy",
                "qty": "10",
                "start_date": "2026-05-25",
                "due_date": "2026-05-30",
                "firmed": false,
                "status": "planned"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{past_plo}");

    let (st, _, resched_plo) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/mrp/exceptions/execute",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "reference_id": "PLO-PAST-1",
                "action": "reschedule",
                "planning_date": "2026-06-10",
                "target_date": "2026-06-12"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resched_plo}");
    let new_start = resched_plo["data"]["planned_order"]["start_date"]
        .as_str()
        .expect("new start_date");
    let new_due = resched_plo["data"]["planned_order"]["due_date"]
        .as_str()
        .expect("new due_date");
    assert!(
        new_start >= "2026-06-10",
        "expected past-due PLO start_date >= planning_date, got start={new_start}, due={new_due}"
    );
    assert!(new_due >= new_start);

    // 9. Split-line sales order partial ship + cumulative stock diagnostics + child hold inheritance.
    let (st, _, so_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-SPLIT-1",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-CTRL",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "payment_terms_days": 30,
                "status": "confirmed",
                "lines": [{
                    "line_no": 1,
                    "item_id": "PROD-CLEAN",
                    "description": "Servo Controller",
                    "qty_ordered": "10",
                    "qty_shipped": "0",
                    "unit": "ea",
                    "unit_price": "120.00"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{so_resp}");

    // Split line 1 into ship-now 4 and backorder 6.
    let (st, _, split_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/sales/orders/SO-SPLIT-1/split-line",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "line_no": 1,
                "ship_now_qty": "4",
                "backorder_date": "2026-07-01",
                "mode": "split_line"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{split_res}");

    // Diagnostics tracks cumulative available stock across split lines (4 on line 1, 0 left for line 2).
    let (st, _, diag) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ctrl-co/sales/orders/SO-SPLIT-1/diagnostics?company=US01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{diag}");
    let avail_lines = diag["data"]["line_availability"]
        .as_array()
        .expect("line availability");
    assert_eq!(avail_lines.len(), 2, "{diag}");
    assert_eq!(avail_lines[0]["available"], "4");
    assert_eq!(avail_lines[0]["shortfall"], "0");
    assert_eq!(avail_lines[1]["available"], "0");
    assert_eq!(avail_lines[1]["shortfall"], "6");

    // Partial shipment of line 1 (qty 4) succeeds even while backorder line 2 is short.
    let (st, _, ship_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/sales/orders/SO-SPLIT-1/ship",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "posting_date": "2026-06-05",
                "lines": [{
                    "line_no": 1,
                    "quantity_shipped": "4"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ship_res}");

    // Child-order split inherits parent delivery_block.
    let (st, _, so_blocked) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-HOLD-1",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-CTRL",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "payment_terms_days": 30,
                "status": "confirmed",
                "delivery_block": "credit_hold",
                "lines": [{
                    "line_no": 1,
                    "item_id": "COMP-BOLT",
                    "description": "M8 Hex Bolt",
                    "qty_ordered": "10",
                    "qty_shipped": "0",
                    "unit": "ea",
                    "unit_price": "8.00"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{so_blocked}");

    let (st, _, child_split): (StatusCode, _, Value) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ctrl-co/sales/orders/SO-HOLD-1/split-line",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "line_no": 1,
                "ship_now_qty": "4",
                "backorder_date": "2026-07-01",
                "split_to_new_order": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{child_split}");
    assert_eq!(
        child_split["data"]["child_backorder_order"]["delivery_block"],
        "credit_hold"
    );
}

#[tokio::test]
async fn static_spa_fallback_serves_web_assets_without_swallowing_api_404s() {
    let dir = tempfile::tempdir().expect("tempdir");
    let web_dir = dir.path().join("web_dist");
    std::fs::create_dir_all(&web_dir).expect("create web_dir");
    std::fs::write(web_dir.join("index.html"), "<html><body>Bomcad SPA</body></html>")
        .expect("write index.html");
    std::fs::write(web_dir.join("app.js"), "console.log('bomcad');").expect("write app.js");

    let cfg = ServerConfig::local(dir.path(), 3480).with_web_dir(Some(web_dir));
    let booted = boot_local_workspace(&cfg).expect("boot");
    let router = bomcad_server::build_router(booted.app);

    let (st, _, root_bytes) = send(
        &router,
        json_req(Method::GET, "/", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&root_bytes).contains("Bomcad SPA"));

    let (st, _, js_bytes) = send(
        &router,
        json_req(Method::GET, "/app.js", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&js_bytes).contains("bomcad"));

    let (st, _, deep_bytes) = send(
        &router,
        json_req(Method::GET, "/t/demo/engineering/ecos", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&deep_bytes).contains("Bomcad SPA"));

    let (st, _, api_404) = send_json(
        &router,
        json_req(Method::GET, "/api/does-not-exist", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{api_404}");
    assert_eq!(api_404["ok"], false);
    assert_eq!(api_404["error"]["code"], "NOT_FOUND");
}
