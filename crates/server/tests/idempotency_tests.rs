//! Integration, restart-replay, concurrency-storm, and randomized `proptest` suites
//! verifying atomic SQLite-backed HTTP `Idempotency-Key` enforcement on mutating tenant routes.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::{HeaderValue, Method, StatusCode};
use bomcad_server::idempotency::{HEADER_IDEMPOTENCY_KEY, HEADER_IDEMPOTENCY_REPLAYED};
use bomcad_server::{ServerConfig, boot_local_workspace, build_router};
use proptest::prelude::*;
use serde_json::{Value, json};
use tokio::sync::Barrier;

use common::{json_req, send_json};

fn req_with_idem(
    method: Method,
    uri: &str,
    auth: Option<&str>,
    idem_key: Option<&str>,
    body: Option<Value>,
) -> axum::http::Request<axum::body::Body> {
    let mut req = json_req(method, uri, auth, None, body);
    if let Some(key) = idem_key {
        req.headers_mut()
            .insert(HEADER_IDEMPOTENCY_KEY, HeaderValue::from_str(key).unwrap());
    }
    req
}

async fn setup_shop(dir: &std::path::Path) -> (bomcad_server::BootedServer, axum::Router, String) {
    let booted = boot_local_workspace(&ServerConfig::local(dir, 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let router = build_router(booted.app.clone());
    let (st, _, body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "shop",
                "legal_name": "Idempotent Shop LLC",
                "company_code": "SH01",
                "business_profile": "smb_general",
                "currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    (booted, router, owner_auth)
}

fn journal_body(amount: &str, memo: &str) -> Value {
    json!({
        "company": "SH01",
        "date": "2026-03-15",
        "memo": memo,
        "lines": [
            { "account": "1000", "debit": amount, "credit": "0.00" },
            { "account": "4000", "debit": "0.00", "credit": amount }
        ]
    })
}

async fn tenant_event_count(router: &axum::Router, auth: &str) -> u64 {
    let (st, _, body) = send_json(
        router,
        json_req(Method::GET, "/api/tenants/shop", Some(auth), None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    body["data"]["event_count"].as_u64().unwrap()
}

#[tokio::test]
async fn idempotency_key_replays_across_restart_rejects_mismatch_and_guards_auth() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (booted, router, auth) = setup_shop(dir.path()).await;
    let base_count = tenant_event_count(&router, &auth).await;

    // 1. Unauthorized caller cannot touch idempotency store.
    let (st, _, _) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            None,
            Some("key-unauth"),
            Some(journal_body("100.00", "unauth")),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(tenant_event_count(&router, &auth).await, base_count);

    // 2. Empty / overlong Idempotency-Key returns 400 Bad Request with zero writes.
    let (st, _, _) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&auth),
            Some("   "),
            Some(journal_body("100.00", "blank")),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let long_key = "k".repeat(257);
    let (st, _, _) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&auth),
            Some(&long_key),
            Some(journal_body("100.00", "long")),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(tenant_event_count(&router, &auth).await, base_count);

    // 3. First POST commits exactly one journal and stamps Idempotency-Replayed: false.
    let payload = journal_body("250.00", "Customer deposit");
    let (st1, hdr1, body1) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&auth),
            Some("pay-2026-0001"),
            Some(payload.clone()),
        ),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "{body1}");
    assert_eq!(
        hdr1.get(&HEADER_IDEMPOTENCY_REPLAYED).and_then(|v| v.to_str().ok()),
        Some("false")
    );
    let seq_after_first = tenant_event_count(&router, &auth).await;
    assert_eq!(seq_after_first, base_count + 1);
    let entry_id_1 = body1["data"]["entry"]["id"].as_str().unwrap().to_string();

    // 4. Identical retry replays cached response with Idempotency-Replayed: true and zero writes.
    let (st2, hdr2, body2) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&auth),
            Some("pay-2026-0001"),
            Some(payload.clone()),
        ),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED, "{body2}");
    assert_eq!(
        hdr2.get(&HEADER_IDEMPOTENCY_REPLAYED).and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(body2["data"]["entry"]["id"].as_str().unwrap(), entry_id_1);
    assert_eq!(tenant_event_count(&router, &auth).await, seq_after_first);

    // 5. Reusing same key with different payload returns 409 Conflict and zero writes.
    let (st_mis, _, body_mis) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&auth),
            Some("pay-2026-0001"),
            Some(journal_body("999.00", "Tampered amount")),
        ),
    )
    .await;
    assert_eq!(st_mis, StatusCode::CONFLICT, "{body_mis}");
    assert_eq!(body_mis["error"]["code"], "IDEMPOTENCY_PAYLOAD_MISMATCH");
    assert_eq!(tenant_event_count(&router, &auth).await, seq_after_first);

    // 6. Full server restart still replays from persisted workspace.sqlite without double-posting.
    drop(router);
    drop(booted);
    let rebooted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("reboot");
    let reboot_auth = format!("Bearer {}", rebooted.loopback_token);
    let reboot_router = build_router(rebooted.app.clone());
    let (st3, hdr3, body3) = send_json(
        &reboot_router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&reboot_auth),
            Some("pay-2026-0001"),
            Some(payload),
        ),
    )
    .await;
    assert_eq!(st3, StatusCode::CREATED, "{body3}");
    assert_eq!(
        hdr3.get(&HEADER_IDEMPOTENCY_REPLAYED).and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(body3["data"]["entry"]["id"].as_str().unwrap(), entry_id_1);
    assert_eq!(tenant_event_count(&reboot_router, &reboot_auth).await, seq_after_first);
}

#[tokio::test]
async fn concurrent_retry_storm_with_same_idempotency_key_posts_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (booted, router, auth) = setup_shop(dir.path()).await;
    let base_count = tenant_event_count(&router, &auth).await;
    let barrier = Arc::new(Barrier::new(8));
    let payload = journal_body("475.50", "Flaky Wi-Fi retry storm");

    let mut handles = Vec::with_capacity(8);
    for _ in 0..8 {
        let r = router.clone();
        let a = auth.clone();
        let p = payload.clone();
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            send_json(
                &r,
                req_with_idem(
                    Method::POST,
                    "/api/tenants/shop/finance/journal",
                    Some(&a),
                    Some("storm-key-1"),
                    Some(p),
                ),
            )
            .await
        }));
    }

    let mut created_fresh = 0usize;
    let mut created_replayed = 0usize;
    let mut in_flight_conflicts = 0usize;
    let mut entry_ids = std::collections::BTreeSet::new();

    for h in handles {
        let (st, hdrs, body) = h.await.unwrap();
        match st {
            StatusCode::CREATED => {
                let replayed = hdrs
                    .get(&HEADER_IDEMPOTENCY_REPLAYED)
                    .and_then(|v| v.to_str().ok());
                if replayed == Some("true") {
                    created_replayed += 1;
                } else {
                    created_fresh += 1;
                }
                entry_ids.insert(body["data"]["entry"]["id"].as_str().unwrap().to_string());
            }
            StatusCode::CONFLICT => {
                assert_eq!(body["error"]["code"], "IDEMPOTENCY_KEY_IN_FLIGHT", "{body}");
                in_flight_conflicts += 1;
            }
            other => panic!("unexpected status in retry storm: {other} ({body})"),
        }
    }

    assert_eq!(created_fresh, 1, "exactly one caller executes the write");
    assert_eq!(created_fresh + created_replayed + in_flight_conflicts, 8);
    assert_eq!(entry_ids.len(), 1, "all 201 replies share the same entry id");

    assert_eq!(tenant_event_count(&router, &auth).await, base_count + 1, "exactly one journal committed");
    drop(booted);
}

#[derive(Debug, Clone)]
struct RetryStep {
    key_slot: u8,
    amount_cents: u32,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(10))]

    #[test]
    fn random_http_retry_and_collision_schedule_never_double_posts(
        steps in prop::collection::vec((0u8..5, 100u32..=9999u32), 4..=14),
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let steps: Vec<RetryStep> = steps
            .into_iter()
            .map(|(key_slot, amount_cents)| RetryStep { key_slot, amount_cents })
            .collect();

        rt.block_on(async move {
            let dir = tempfile::tempdir().unwrap();
            let (_booted, router, auth) = setup_shop(dir.path()).await;
            let base_count = tenant_event_count(&router, &auth).await;

            // Model maps key -> (committed_amount_cents, returned_entry_id)
            let mut committed: BTreeMap<u8, (u32, String)> = BTreeMap::new();

            for step in steps {
                let key = format!("prop-key-{}", step.key_slot);
                let amt = rust_decimal::Decimal::new(step.amount_cents as i64, 2).to_string();
                let before_seq = tenant_event_count(&router, &auth).await;
                let (st, hdrs, body) = send_json(
                    &router,
                    req_with_idem(
                        Method::POST,
                        "/api/tenants/shop/finance/journal",
                        Some(&auth),
                        Some(&key),
                        Some(journal_body(&amt, &format!("slot-{}", step.key_slot))),
                    ),
                )
                .await;
                let after_seq = tenant_event_count(&router, &auth).await;

                match committed.get(&step.key_slot) {
                    None => {
                        assert_eq!(st, StatusCode::CREATED, "{body}");
                        assert_eq!(
                            hdrs.get(&HEADER_IDEMPOTENCY_REPLAYED).and_then(|v| v.to_str().ok()),
                            Some("false")
                        );
                        assert_eq!(after_seq, before_seq + 1);
                        let eid = body["data"]["entry"]["id"].as_str().unwrap().to_string();
                        committed.insert(step.key_slot, (step.amount_cents, eid));
                    }
                    Some((orig_cents, orig_eid)) if *orig_cents == step.amount_cents => {
                        assert_eq!(st, StatusCode::CREATED, "{body}");
                        assert_eq!(
                            hdrs.get(&HEADER_IDEMPOTENCY_REPLAYED).and_then(|v| v.to_str().ok()),
                            Some("true")
                        );
                        assert_eq!(body["data"]["entry"]["id"].as_str().unwrap(), orig_eid);
                        assert_eq!(after_seq, before_seq);
                    }
                    Some(_) => {
                        assert_eq!(st, StatusCode::CONFLICT, "{body}");
                        assert_eq!(body["error"]["code"], "IDEMPOTENCY_PAYLOAD_MISMATCH");
                        assert_eq!(after_seq, before_seq);
                    }
                }
            }

            assert_eq!(tenant_event_count(&router, &auth).await, base_count + committed.len() as u64);
        });
    }
}

#[tokio::test]
async fn failed_response_save_never_double_posts_and_replays_original_journal_across_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (booted, router, auth) = setup_shop(dir.path()).await;
    let base_count = tenant_event_count(&router, &auth).await;
    let db_path = dir.path().join(".bomcad/tenants/shop/workspace.sqlite");
    let db = bomcad_platform_db::TenantDb::open(&db_path).expect("shop db");

    // Force only the final status='completed' HTTP response save to abort after the journal commits.
    db.with_writer_tx(|tx| {
        tx.execute_batch(
            "CREATE TRIGGER fail_idem_complete BEFORE UPDATE ON http_idempotency
             WHEN NEW.status = 'completed'
             BEGIN SELECT RAISE(ABORT, 'simulated response-save failure'); END;",
        )?;
        Ok(())
    })
    .expect("install trigger");

    let payload = journal_body("250.00", "cedar retry probe");
    let (st1, _, body1) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&auth),
            Some("cedar-fault-key-1"),
            Some(payload.clone()),
        ),
    )
    .await;
    assert_eq!(st1, StatusCode::INTERNAL_SERVER_ERROR, "{body1}");
    assert_eq!(
        tenant_event_count(&router, &auth).await,
        base_count + 1,
        "journal committed once even though completed-response save aborted"
    );

    // Backdate created_at beyond the 300s in-flight lease and reboot the server to prove
    // committed rows are never reclaimed as stale in_flight claims on restart.
    db.with_writer_tx(|tx| {
        tx.execute_batch(
            "DROP TRIGGER fail_idem_complete;
             UPDATE http_idempotency SET created_at = '2020-01-01T00:00:00+00:00';",
        )?;
        Ok(())
    })
    .expect("drop trigger & backdate");
    drop(db);
    drop(router);
    drop(booted);

    let rebooted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("reboot");
    let reboot_auth = format!("Bearer {}", rebooted.loopback_token);
    let reboot_router = build_router(rebooted.app.clone());

    let (st2, hdrs2, body2) = send_json(
        &reboot_router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&reboot_auth),
            Some("cedar-fault-key-1"),
            Some(payload.clone()),
        ),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED, "{body2}");
    assert_eq!(
        hdrs2
            .get(&HEADER_IDEMPOTENCY_REPLAYED)
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    let recovered_id = body2["data"]["entry"]["id"]
        .as_str()
        .expect("recovered journal entry id");
    assert_eq!(recovered_id, "JE-000001");
    assert_eq!(
        tenant_event_count(&reboot_router, &reboot_auth).await,
        base_count + 1,
        "retry after interrupted response save must never post a duplicate journal"
    );

    // Subsequent retry now replays from the completed cache with the exact same journal ID.
    let (st3, hdrs3, body3) = send_json(
        &reboot_router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/finance/journal",
            Some(&reboot_auth),
            Some("cedar-fault-key-1"),
            Some(payload),
        ),
    )
    .await;
    assert_eq!(st3, StatusCode::CREATED, "{body3}");
    assert_eq!(
        hdrs3
            .get(&HEADER_IDEMPOTENCY_REPLAYED)
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(body3["data"]["entry"]["id"].as_str(), Some("JE-000001"));
    assert_eq!(
        tenant_event_count(&reboot_router, &reboot_auth).await,
        base_count + 1
    );
}

#[tokio::test]
async fn books_op_crash_recovery_returns_200_domain_deposit_record_without_double_posting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (booted, router, auth) = setup_shop(dir.path()).await;
    let db_path = dir.path().join(".bomcad/tenants/shop/workspace.sqlite");
    let db = bomcad_platform_db::TenantDb::open(&db_path).expect("shop db");

    db.with_writer_tx(|tx| {
        tx.execute_batch(
            "CREATE TRIGGER fail_idem_complete BEFORE UPDATE ON http_idempotency
             WHEN NEW.status = 'completed'
             BEGIN SELECT RAISE(ABORT, 'simulated books op response-save failure'); END;",
        )?;
        Ok(())
    })
    .expect("install trigger");

    let dep_payload = json!({
        "deposit_id": "D22",
        "date": "2026-01-15",
        "customer_id": "CUST-CEDAR",
        "customer_name": "Cedar Pump Buyer",
        "amount": "1500.00",
        "deposit_account": "1100",
        "description": "Custom pump deposit"
    });
    let (st1, _, body1) = send_json(
        &router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/books/op/books.deposits.record",
            Some(&auth),
            Some("cedar-dep-key-1"),
            Some(dep_payload.clone()),
        ),
    )
    .await;
    assert_eq!(st1, StatusCode::INTERNAL_SERVER_ERROR, "{body1}");
    let after_first = tenant_event_count(&router, &auth).await;

    db.with_writer_tx(|tx| {
        tx.execute_batch("DROP TRIGGER fail_idem_complete;")?;
        Ok(())
    })
    .expect("drop trigger");
    drop(db);
    drop(router);
    drop(booted);

    let rebooted = boot_local_workspace(&ServerConfig::local(dir.path(), 3481)).expect("reboot");
    let reboot_auth = format!("Bearer {}", rebooted.loopback_token);
    let reboot_router = build_router(rebooted.app.clone());

    let (st2, hdrs2, body2) = send_json(
        &reboot_router,
        req_with_idem(
            Method::POST,
            "/api/tenants/shop/books/op/books.deposits.record",
            Some(&reboot_auth),
            Some("cedar-dep-key-1"),
            Some(dep_payload),
        ),
    )
    .await;
    assert_eq!(st2, StatusCode::OK, "{body2}");
    assert_eq!(
        hdrs2
            .get(&HEADER_IDEMPOTENCY_REPLAYED)
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(body2["data"]["deposit_id"].as_str(), Some("D22"));
    assert_eq!(body2["data"]["remaining_amount"].as_str(), Some("1500.00"));
    assert_eq!(body2["data"]["status"].as_str(), Some("open"));
    assert_eq!(
        tenant_event_count(&reboot_router, &reboot_auth).await,
        after_first
    );
}
