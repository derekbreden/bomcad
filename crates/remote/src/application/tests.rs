use super::*;
use bomcad_books::BooksWorkspace;
use bomcad_server::ServerConfig;
use std::sync::Arc;

fn summary(scope: Value) -> ApplicationSummary {
    ApplicationSummary {
        device_id: "test-device".into(),
        connection_id: "test-session".into(),
        project: "open-project".into(),
        scope: serde_json::from_value(scope).unwrap(),
    }
}

#[test]
fn only_named_application_actions_are_routable() {
    for action in [
        "request", "create", "correct", "update", "withdraw", "approve", "reject",
    ] {
        assert!(
            operations_permission(
                "POST",
                "/api/engineering/revisions",
                &json!({"action":action})
            )
            .unwrap()
        );
    }
    assert!(
        operations_permission(
            "POST",
            "/api/engineering/revisions",
            &json!({"action":"propose"})
        )
        .is_err()
    );
    for path in [
        "/api/events",
        "/api/engineering/print",
        "/api/docs/pdf/po",
        "/api/parts/PM-0003/360",
    ] {
        assert!(!operations_permission("GET", path, &Value::Null).unwrap());
    }
    for path in [
        "/api/finance/journal",
        "/api/copilots/proposals/id1/approve",
        "/api/wms/scan",
    ] {
        assert!(operations_permission("POST", path, &Value::Null).unwrap());
    }
    for path in [
        "/api/events",
        "/api/migrate/graduate",
        "/api/copilots/proposals/../approve",
        "/api/copilots/proposals/id 1/approve",
        "/api/finance/journal/JE 1/reverse",
        "/shell",
    ] {
        assert!(operations_permission("POST", path, &Value::Null).is_err());
    }
    for path in [
        "/api/docs/pdf/other",
        "/api/parts/../360",
        "/api/parts/PM 0003/360",
        "/api/books/vault/download",
        "/cad/other.mesh",
        "/api/stream",
    ] {
        assert!(operations_permission("GET", path, &Value::Null).is_err());
    }
    assert!(valid_request_id("review-01"));
    assert!(valid_request_id("c1b8c81b-840c-4fa9-bc41-701d2c3ba153"));
    for bad in [
        "short",
        "has space",
        "has\ttab01",
        "has\nline1",
        " leadingsp",
        "trailings ",
        "bad..dots",
        &"x".repeat(129),
    ] {
        assert!(!valid_request_id(bad), "should reject request_id: {bad:?}");
    }
}

#[test]
fn reply_cache_handles_large_payloads_and_lru_eviction_without_clearing() {
    let mut cache = ReplyCache::default();
    let big_key = sha256(b"big-key");
    let big_fp = sha256(b"big-fp");
    let big_val = json!({"status": 200, "body": {"blob": "a".repeat(65_536)}});
    cache.insert(big_key, big_fp, big_val.clone(), 65_600);
    assert_eq!(cache.get(&big_key), Some((big_fp, big_val.clone())));

    // More than 128 inserts must NOT clear the cache or drop recent entries.
    for i in 0u32..140 {
        let k = sha256(&i.to_be_bytes());
        let fp = sha256(&(i + 1000).to_be_bytes());
        cache.insert(k, fp, json!({"status": 200, "i": i}), 64);
    }
    let recent = sha256(&139u32.to_be_bytes());
    assert_eq!(
        cache.get(&recent),
        Some((sha256(&1139u32.to_be_bytes()), json!({"status": 200, "i": 139})))
    );
    assert_eq!(cache.get(&big_key), Some((big_fp, big_val)));

    // Exceeding MAX_REPLY_CACHE_ENTRIES evicts only the LRU oldest entry.
    for i in 140u32..270 {
        let k = sha256(&i.to_be_bytes());
        let fp = sha256(&(i + 1000).to_be_bytes());
        cache.insert(k, fp, json!({"status": 200, "i": i}), 64);
    }
    assert!(cache.entries.len() <= MAX_REPLY_CACHE_ENTRIES);
    assert!(cache.get(&sha256(&0u32.to_be_bytes())).is_none());
    assert!(cache.get(&sha256(&269u32.to_be_bytes())).is_some());

    // Mutations separates duplicate_request vs conflict and supports release on 4xx.
    let mutations = Mutations::default();
    let k = sha256(b"mut-key");
    let fp1 = sha256(b"fp-1");
    let fp2 = sha256(b"fp-2");
    mutations.reserve(k, fp1).unwrap();
    assert_eq!(mutations.reserve(k, fp1).unwrap_err().code, "duplicate_request");
    assert_eq!(mutations.reserve(k, fp2).unwrap_err().code, "conflict");
    mutations.release(&k);
    mutations.reserve(k, fp2).unwrap();
}

#[tokio::test]
async fn grants_isolate_vaults_and_write_once_under_the_authenticated_device() {
    let nonce = crate::crypto::hex_encode(&crate::crypto::random_bytes::<16>().unwrap());
    let root = std::env::temp_dir().join(format!("bomcad-grant-{nonce}"));
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let lifetime = Arc::new(());
    let mut snapshot = json!(bomcad_server::ErpStateSnapshot::default());
    snapshot["companies"] = json!(["AAA", "BBB"].map(|code| json!({
        "code":code, "legal_name":format!("Test {code}"), "country_iso2":"US",
        "functional_currency":"USD", "tax_id":"", "fiscal_year_start_month":1, "erp_origin":"native"
    })));
    fs::create_dir(root.join("state")).unwrap();
    fs::write(
        root.join("state/erp_state.json"),
        serde_json::to_vec(&snapshot).unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("parts.json"),
        serde_json::to_vec(&json!({
            "schema": 1,
            "roots": ["PM-0001"],
            "parts": [
                {"id": "PM-0001", "name": "Pump mount", "kind": "assembly"},
                {"id": "PM-0003", "name": "Bracket", "kind": "made"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let state = AppState::open_embedded(ServerConfig::new(&root)).unwrap();
    assert_eq!(state.mode(), WorkspaceMode::BareReadOnly);
    let create = |slug: &str| {
        let path = root.join(".bomcad/books-vaults").join(slug);
        let request = serde_json::from_value(
            json!({"company_code":slug, "legal_name":format!("Test {slug}")}),
        )
        .unwrap();
        BooksWorkspace::create_blank(path, request).unwrap();
    };
    create("AAA");
    create("BBB");
    assert_eq!(
        application_choices(&state)["vaults"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let make = |scope| {
        Grant::new(
            summary(scope),
            state.clone(),
            (&root, Arc::downgrade(&lifetime)),
        )
    };
    for scope in [
        json!({}),
        json!({"operations":"admin"}),
        json!({"operations":"buyer,admin"}),
        json!({"books":"accountant","vault":"."}),
        json!({"books":"auditor","vault":"../BBB"}),
        json!({"books":"auditor","vault":"unknown"}),
        json!({"books":"auditor","vault":"BBB","companies":["AAA"]}),
        json!({"operations":"buyer","companies":["bad"]}),
    ] {
        assert!(make(scope).is_err());
    }
    let edits = Mutations::default();
    let read = make(json!({"books":"auditor","vault":"AAA"})).unwrap();
    let shared = make(json!({"books":"accountant","vault":"AAA"})).unwrap();
    let get = |path| json!({"project":"open-project","method":"GET","path":path});
    let limited = make(json!({"operations":"auditor","companies":["AAA"]})).unwrap();
    let partial_engineer = make(json!({"operations":"engineer","companies":["AAA"]})).unwrap();
    let all_companies_engineer =
        make(json!({"operations":"engineer","companies":["AAA","BBB"]})).unwrap();
    let engineer = make(json!({"operations":"engineer"})).unwrap();
    assert_eq!(limited.access()["revisions"], json!(false));
    assert_eq!(partial_engineer.access()["revisions"], json!(false));
    assert_eq!(read.access()["revisions"], json!(false));
    assert_eq!(all_companies_engineer.access()["revisions"], json!(true));
    assert_eq!(engineer.access()["revisions"], json!(true));
    let revisions = get("/api/engineering/revisions?part=PM-0001");
    assert!(
        partial_engineer
            .request(revisions.clone(), &edits)
            .await
            .is_err()
    );
    assert!(limited.request(revisions.clone(), &edits).await.is_err());
    let initial_rev = engineer.request(revisions, &edits).await.unwrap();
    assert_eq!(initial_rev["status"], 200, "{initial_rev}");
    assert_eq!(initial_rev["body"]["data"]["applies_changes"], json!(false));

    // BareReadOnly CAD projects permit engineering revisions (confined to .bomcad/revisions.sqlite)
    // while keeping ERP mutations fail-closed.
    let create_rev = json!({
        "project":"open-project","method":"POST","request_id":"review-01",
        "path":"/api/engineering/revisions",
        "body":{"action":"create","part":"PM-0003","prompt":"Thicken bracket foot to 6 mm"}
    });
    let created = engineer.request(create_rev.clone(), &edits).await.unwrap();
    assert_eq!(created["status"], 200, "{created}");
    assert_eq!(created["body"]["ok"], json!(true));
    assert_eq!(created["body"]["data"]["applies_changes"], json!(false));
    assert_eq!(created["body"]["data"]["request"]["status"], "pending");
    assert!(root.join(".bomcad/revisions.sqlite").is_file());
    // Exact retry returns cached reply.
    assert_eq!(engineer.request(create_rev, &edits).await.unwrap(), created);
    let rev_id = created["body"]["data"]["request"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Failed 4xx mutating POST (CAS conflict) releases request_id so retrying with corrected
    // expected_version is not misclassified as duplicate_request.
    let stale_update = json!({
        "project":"open-project","method":"POST","request_id":"review-02",
        "path":"/api/engineering/revisions",
        "body":{"action":"update","part":"PM-0003","id":rev_id,"expected_version":99,"prompt":"Updated prompt"}
    });
    let cas_fail = engineer.request(stale_update, &edits).await.unwrap();
    assert_eq!(cas_fail["status"], 409, "{cas_fail}");
    let fixed_update = json!({
        "project":"open-project","method":"POST","request_id":"review-02",
        "path":"/api/engineering/revisions",
        "body":{"action":"update","part":"PM-0003","id":rev_id,"expected_version":1,"prompt":"Updated prompt"}
    });
    let updated = engineer.request(fixed_update, &edits).await.unwrap();
    assert_eq!(updated["status"], 200, "{updated}");
    assert_eq!(updated["body"]["data"]["request"]["version"], 2);

    // Non-revision ERP mutations stay blocked on BareReadOnly workspaces.
    let bare_erp_write = json!({
        "project":"open-project","method":"POST","request_id":"journal-01",
        "path":"/api/finance/journal",
        "body":{"company":"AAA","posting_date":"2026-06-01","description":"Blocked","currency":"USD","lines":[]}
    });
    assert_eq!(
        engineer.request(bare_erp_write, &edits).await.unwrap_err().code,
        "forbidden"
    );

    // Read-only POSTs succeed without request_id, still validate request_id format when supplied,
    // and mutating POSTs still reject missing or whitespace-containing request_ids.
    let what_if = json!({
        "project":"open-project","method":"POST","path":"/api/mrp/what-if","body":{}
    });
    let what_if_res = limited.request(what_if, &edits).await.unwrap();
    assert_eq!(what_if_res["status"], 404, "{what_if_res}");
    assert!(
        what_if_res["body"]["error"]
            .as_str()
            .unwrap_or("")
            .contains("mrp_input"),
        "read-only POST without request_id must reach bomcad-server handler: {what_if_res}"
    );
    let bad_readonly_id = json!({
        "project":"open-project","method":"POST","path":"/api/mrp/what-if",
        "request_id":"bad id 01","body":{}
    });
    assert_eq!(
        limited.request(bad_readonly_id, &edits).await.unwrap_err().code,
        "bad_request"
    );
    let missing_mut_id = json!({
        "project":"open-project","method":"POST","path":"/api/engineering/revisions",
        "body":{"action":"request","part":"PM-0003","prompt":"Missing id"}
    });
    assert_eq!(
        engineer.request(missing_mut_id, &edits).await.unwrap_err().code,
        "bad_request"
    );
    let space_mut_id = json!({
        "project":"open-project","method":"POST","path":"/api/engineering/revisions",
        "request_id":"review 03",
        "body":{"action":"request","part":"PM-0003","prompt":"Bad whitespace id"}
    });
    assert_eq!(
        engineer.request(space_mut_id, &edits).await.unwrap_err().code,
        "bad_request"
    );

    assert_eq!(limited.access()["available_companies"], json!(["AAA"]));
    let full = make(json!({"operations":"auditor"})).unwrap();
    assert_eq!(full.access()["available_companies"], json!(["AAA", "BBB"]));
    assert_eq!(full.access()["revisions"], json!(false));
    assert_eq!(
        limited
            .request(get("/api/engineering"), &edits)
            .await
            .unwrap()["status"],
        403
    );
    assert_eq!(
        full.request(get("/api/engineering"), &edits).await.unwrap()["status"],
        200
    );
    assert_eq!(
        limited
            .request(get("/api/events?company=BBB"), &edits)
            .await
            .unwrap()["status"],
        403
    );
    for p in [
        "/api/overview",
        "/api/books/vault/download?vault=AAA",
        "/api/books/invoice/I1/pdf?vault=BBB",
        "http://external/api/books/vaults",
        "/api/books/vaults?role=admin",
    ] {
        assert!(read.request(get(p), &edits).await.is_err(), "{p}");
    }
    let list = get("/api/books/vaults");
    let before = read.request(list.clone(), &edits).await.unwrap();
    assert_eq!(before["status"], 200, "{before}");
    assert_eq!(before["body"]["data"]["count"], 1);
    assert_eq!(before["body"]["data"]["vaults"][0]["slug"], "AAA");
    assert!(!before.to_string().contains("BBB"));
    assert!(
        !before
            .to_string()
            .contains(&root.to_string_lossy().to_string())
    );
    // Read-only Books POSTs succeed without request_id (and reject invalid request_id if supplied).
    let books_dash = json!({
        "project":"open-project","method":"POST","path":"/api/books/op/books.dashboard",
        "body":{"vault":"AAA"}
    });
    assert_eq!(read.request(books_dash, &edits).await.unwrap()["status"], 200);
    let books_bad_id = json!({
        "project":"open-project","method":"POST","path":"/api/books/op/books.accounts.list",
        "request_id":"short","body":{"vault":"AAA"}
    });
    assert_eq!(
        read.request(books_bad_id, &edits).await.unwrap_err().code,
        "bad_request"
    );

    // Books `accounts.create` allows top-level domain AccountRole `"role"` while preserving
    // identity/sign-off spoofing rejections across nested objects and other endpoints.
    let create_account = json!({
        "project":"open-project","method":"POST","path":"/api/books/op/books.accounts.create",
        "request_id":"acct-create-01",
        "body":{
            "vault":"AAA","confirmed":true,"code":"6410","name":"Shop Tools",
            "account_type":"expense","role":"expense"
        }
    });
    assert!(read.request(create_account.clone(), &edits).await.is_err());
    let mut nested_role = create_account.clone();
    nested_role["body"]["extra"] = json!({"role": "admin"});
    assert!(shared.request(nested_role, &edits).await.is_err());
    let mut obj_role = create_account.clone();
    obj_role["body"]["role"] = json!({"role": "admin"});
    assert!(shared.request(obj_role, &edits).await.is_err());
    let mut acct_sign_off = create_account.clone();
    acct_sign_off["body"]["sign_off"] = json!({"role": "admin"});
    assert!(shared.request(acct_sign_off, &edits).await.is_err());
    let created_acct = shared.request(create_account, &edits).await.unwrap();
    assert_eq!(created_acct["status"], 200, "{created_acct}");
    assert_eq!(created_acct["body"]["ok"], json!(true));
    assert_eq!(created_acct["body"]["data"]["code"], "6410");
    assert_eq!(created_acct["body"]["data"]["role"], "expense");

    let post = json!({
        "project":"open-project","method":"POST","path":"/api/books/op/books.opening.record","request_id":"test-0001",
        "body":{"vault":"AAA","confirmed":true,"entry_id":"OPEN-1","date":"2026-06-01","memo":"Opening balance",
            "lines":[{"account":"1100","amount":"10.00"},{"account":"3000","amount":"10.00"}]}
    });
    assert!(read.request(post.clone(), &edits).await.is_err());
    for (field, value) in [
        ("vault", json!("BBB")),
        ("role", json!("expense")),
        ("sign_off", json!({"role":"admin"})),
        ("actor_id", json!("owner")),
        ("vault_path", json!("/tmp/vault")),
        ("confirmed", json!(false)),
    ] {
        let mut invalid = post.clone();
        invalid["body"][field] = value;
        assert!(shared.request(invalid, &edits).await.is_err());
    }
    let mut impersonate = post.clone();
    impersonate["headers"] = json!({"X-Bomcad-Role":"admin"});
    assert!(shared.request(impersonate, &edits).await.is_err());
    let first = shared.request(post.clone(), &edits).await.unwrap();
    assert_eq!(first["status"], 200, "{first}");
    assert_eq!(shared.request(post.clone(), &edits).await.unwrap(), first);
    let mut conflict = post.clone();
    conflict["body"]["entry_id"] = json!("OPEN-2");
    assert_eq!(
        shared.request(conflict, &edits).await.unwrap_err().code,
        "conflict"
    );
    let reissued = make(json!({"books":"accountant","vault":"AAA"})).unwrap();
    assert_eq!(
        reissued.request(post, &edits).await.unwrap_err().code,
        "duplicate_request"
    );
    let after = read.request(list.clone(), &edits).await.unwrap();
    let events = |v: &Value| {
        v["body"]["data"]["vaults"][0]["summary"]["event_count"]
            .as_u64()
            .unwrap()
    };
    assert!(events(&after) > events(&before));
    let meta = root.join(".bomcad/books-vaults/AAA/vault.json");
    fs::copy(root.join(".bomcad/books-vaults/BBB/vault.json"), meta).unwrap();
    assert!(shared.request(list, &edits).await.is_err());
    drop(lifetime);
    assert!(!read.active());
    fs::remove_dir_all(root).unwrap();
}
