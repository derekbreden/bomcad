mod common;

use axum::http::{Method, StatusCode};
use bomcad_http::routes::build_http_router;
use bomcad_http::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::json;

use common::{assert_matches_openapi, json_req, send_json};

#[tokio::test]
async fn end_to_end_hana_sandbox_import_domains_simulate_and_reset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let router = build_http_router(booted.app);
    let spec = openapi_json(&route_table());

    // Create a clean tenant vault for HANA sandbox ingestion.
    let (st, _, created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({ "slug": "hana-bkq", "business_profile": "manufacturing" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    // Mint an agent bearer token to verify read access vs human-only write gates.
    let (st, _, tok) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/tokens",
            Some(&owner_auth),
            None,
            Some(json!({ "label": "hana-agent", "is_agent": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{tok}");
    let agent_auth = format!("Bearer {}", tok["data"]["token"].as_str().expect("token"));

    // Agent cannot invoke POST /hana/import.
    let (st, _, denied) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/hana/import",
            Some(&agent_auth),
            None,
            Some(json!({ "source_kind": "bkq_fixture" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied}");

    // Host-path traversal and out-of-bounds paths fail closed before opening any file.
    let (st, _, trav) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/hana/import",
            Some(&owner_auth),
            None,
            Some(json!({
                "source_kind": "sqlite",
                "source_path": "../../etc/passwd"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{trav}");

    let (st, _, oob) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/hana/import",
            Some(&owner_auth),
            None,
            Some(json!({
                "source_kind": "sqlite",
                "source_path": "/etc/hosts"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{oob}");

    // Human admin imports the BKQ S/4HANA reference fixture.
    let (st, _, imported) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/hana/import",
            Some(&owner_auth),
            None,
            Some(json!({ "source_kind": "bkq_fixture", "mandt": "100", "mask_pii": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{imported}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/import",
        Method::POST,
        st,
        &imported,
    );
    assert!(
        imported["data"]["scorecard"]["tables_imported"]
            .as_u64()
            .unwrap_or(0)
            > 20,
        "expected BKQ tables imported: {imported}"
    );

    // Coverage scorecard & custom table pagination.
    let (st, _, cov) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/hana-bkq/hana/coverage",
            Some(&agent_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cov}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/coverage",
        Method::GET,
        st,
        &cov,
    );
    let custom_table_name = cov["data"]["custom_tables"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|entry| entry["sap_table"].as_str())
        .expect("at least one preserved custom table in BKQ")
        .to_string();

    let (st, _, page) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/hana-bkq/hana/custom-tables/{custom_table_name}?limit=10&offset=0"),
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/custom-tables/{table}",
        Method::GET,
        st,
        &page,
    );
    assert_eq!(page["data"]["sap_table"], custom_table_name);

    // Search extensions & lineage lookup.
    let (st, _, ext) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/hana-bkq/hana/search-extensions?q=ZZ&limit=20",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ext}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/search-extensions",
        Method::GET,
        st,
        &ext,
    );
    assert!(ext["data"]["total_matches"].as_u64().unwrap_or(0) > 0);

    let (st, _, lin) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/hana-bkq/hana/lineage/table/MARA",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{lin}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/lineage/{entity}/{id}",
        Method::GET,
        st,
        &lin,
    );
    assert!(lin["data"]["record_count"].as_u64().unwrap_or(0) > 0);

    // Sales orders + human-only simulate-release.
    let (st, _, sales) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/hana-bkq/hana/sales/orders",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sales}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/sales/orders",
        Method::GET,
        st,
        &sales,
    );
    let order_id = sales["data"]["orders"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|o| o["credit_blocked"] == true)
                .or_else(|| arr.first())
        })
        .and_then(|o| o["order_id"].as_str())
        .expect("at least one BKQ sales order")
        .to_string();

    let (st, _, denied_sim) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/hana-bkq/hana/sales/orders/{order_id}/simulate-release"),
            Some(&agent_auth),
            None,
            Some(json!({ "release": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied_sim}");

    let (st, _, sim) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/hana-bkq/hana/sales/orders/{order_id}/simulate-release"),
            Some(&owner_auth),
            None,
            Some(json!({ "release": true, "note": "Credit review approved in sandbox" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sim}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/sales/orders/{id}/simulate-release",
        Method::POST,
        st,
        &sim,
    );
    assert_eq!(sim["data"]["sandbox_only"], true);
    assert_eq!(sim["data"]["credit_released"], true);

    // Supply chain: special stock, MRP plan, procurement orders.
    for (uri, tmpl) in [
        (
            "/api/tenants/hana-bkq/hana/mrp/special-stock",
            "/api/tenants/{tenant}/hana/mrp/special-stock",
        ),
        (
            "/api/tenants/hana-bkq/hana/mrp/plan",
            "/api/tenants/{tenant}/hana/mrp/plan",
        ),
        (
            "/api/tenants/hana-bkq/hana/procure/orders",
            "/api/tenants/{tenant}/hana/procure/orders",
        ),
        (
            "/api/tenants/hana-bkq/hana/finance/ledgers",
            "/api/tenants/{tenant}/hana/finance/ledgers",
        ),
        (
            "/api/tenants/hana-bkq/hana/finance/gr-ir",
            "/api/tenants/{tenant}/hana/finance/gr-ir",
        ),
        (
            "/api/tenants/hana-bkq/hana/finance/controlling",
            "/api/tenants/{tenant}/hana/finance/controlling",
        ),
        (
            "/api/tenants/hana-bkq/hana/finance/treasury",
            "/api/tenants/{tenant}/hana/finance/treasury",
        ),
        (
            "/api/tenants/hana-bkq/hana/finance/change-audit?limit=25",
            "/api/tenants/{tenant}/hana/finance/change-audit",
        ),
        (
            "/api/tenants/hana-bkq/hana/ops/wm-pm-qm",
            "/api/tenants/{tenant}/hana/ops/wm-pm-qm",
        ),
    ] {
        let (st, _, resp) = send_json(
            &router,
            json_req(Method::GET, uri, Some(&owner_auth), None, None),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "GET {uri} failed: {resp}");
        assert_matches_openapi(&spec, tmpl, Method::GET, st, &resp);
    }

    // Engineering PLM & validate-order (allowed and blocked T141 status check).
    let (st, _, plm) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/hana-bkq/hana/engineering/plm",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plm}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/engineering/plm",
        Method::GET,
        st,
        &plm,
    );

    let blocked_mat = plm["data"]["material_plant_statuses"]
        .as_array()
        .and_then(|arr| arr.iter().find(|s| !s["mmsta"].as_str().unwrap_or("").is_empty()))
        .cloned();
    if let Some(bm) = blocked_mat {
        let (st, _, val_resp) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/hana-bkq/hana/engineering/validate-order",
                Some(&owner_auth),
                None,
                Some(json!({
                    "material": bm["matnr"],
                    "plant": bm["werks"],
                    "order_type": "PO"
                })),
            ),
        )
        .await;
        assert!(
            st == StatusCode::OK || st == StatusCode::UNPROCESSABLE_ENTITY,
            "unexpected status {st}: {val_resp}"
        );
    }

    // Compare-source (GET & POST) reports live zero-variance parity plus our 1 local delta.
    let (st, _, cmp_get) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/hana-bkq/hana/compare-source",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cmp_get}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/compare-source",
        Method::GET,
        st,
        &cmp_get,
    );
    assert_eq!(cmp_get["data"]["ingestion_variance_zero"], true);
    assert_eq!(cmp_get["data"]["local_delta_count"], 1);

    let (st, _, cmp_post) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/hana/compare-source",
            Some(&agent_auth),
            None,
            Some(json!({ "source_kind": "bkq_fixture" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cmp_post}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/compare-source",
        Method::POST,
        st,
        &cmp_post,
    );
    assert_eq!(cmp_post["data"]["live_source_queried"], true);

    // Reset snapshot reverts the local delta cleanly (human-only).
    let (st, _, denied_reset) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/hana/reset-snapshot",
            Some(&agent_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied_reset}");

    let (st, _, reset) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/hana-bkq/hana/reset-snapshot",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reset}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/hana/reset-snapshot",
        Method::POST,
        st,
        &reset,
    );
    assert_eq!(reset["data"]["reset"], true);
    assert_eq!(reset["data"]["reverted_delta_count"], 1);
    assert_eq!(reset["data"]["local_delta_count"], 0);
}
