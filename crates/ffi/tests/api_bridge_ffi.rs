//! Integration tests for the in-process `/api/*` FFI bridge (`api.*`).
//!
//! Verifies that `Bomcad.app` talks directly to `bomcad_server::InProcessServer` via `bc_call`
//! with fail-closed auth, tenant CRUD, PDF/ZIP binary base64 transport, and strict path/header
//! safety without opening a TCP port.

use std::ffi::{CStr, CString};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bomcad_ffi::{BCEngine, bc_call, bc_engine_free, bc_engine_new, bc_free};
use serde_json::{Value, json};

fn call(engine: *mut BCEngine, request: Value) -> Value {
    let raw = CString::new(request.to_string()).unwrap();
    let reply = unsafe { bc_call(engine, raw.as_ptr()) };
    assert!(!reply.is_null(), "bc_call returned null for {request}");
    let text = unsafe { CStr::from_ptr(reply) }.to_str().unwrap().to_owned();
    unsafe { bc_free(reply) };
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON reply {text}: {e}"))
}

fn decode_body_bytes(reply: &Value) -> Vec<u8> {
    let b64 = reply["result"]["body"]
        .as_str()
        .unwrap_or_else(|| panic!("missing base64 body in {reply}"));
    STANDARD.decode(b64).expect("valid base64 response body")
}

fn decode_body_json(reply: &Value) -> Value {
    let bytes = decode_body_bytes(reply);
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("expected JSON body, got {}: {e}", String::from_utf8_lossy(&bytes)))
}

#[test]
fn api_bridge_enforces_fail_closed_auth_and_dispatches_json_pdf_and_zip() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let data_dir = tmp.path().join("platform-data");

    let opts = CString::new(json!({ "cache_dir": cache }).to_string()).unwrap();
    let engine = unsafe { bc_engine_new(opts.as_ptr()) };
    assert!(!engine.is_null());

    // 1. Public status endpoint works without authentication.
    let status = call(
        engine,
        json!({
            "op": "api.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/status"
        }),
    );
    assert_eq!(status["ok"], true, "{status}");
    assert_eq!(status["result"]["status"], 200, "{status}");
    let status_json = decode_body_json(&status);
    assert_eq!(status_json["ok"], true, "{status_json}");
    assert_eq!(status_json["data"]["status"], "ok", "{status_json}");

    // 2. Fail-closed auth: omitting use_local_owner and credentials returns 401 even if
    //    X-Bomcad-* spoofing headers are supplied.
    let unauth = call(
        engine,
        json!({
            "op": "api.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/tenants",
            "headers": {
                "X-Bomcad-Role": "admin",
                "X-Bomcad-Actor": "spoofed-root"
            }
        }),
    );
    assert_eq!(unauth["ok"], true, "{unauth}");
    assert_eq!(unauth["result"]["status"], 401, "{unauth}");

    // 3. Path validation rejects non-/api paths, URLs, and path traversal.
    for bad_path in [
        "/overview",
        "http://127.0.0.1:3480/api/status",
        "/api/tenants/../auth/me",
    ] {
        let bad = call(
            engine,
            json!({
                "op": "api.request",
                "data_dir": data_dir,
                "method": "GET",
                "path": bad_path
            }),
        );
        assert_eq!(bad["ok"], false, "expected rejection for {bad_path}: {bad}");
        assert_eq!(bad["error"]["code"], "forbidden", "{bad}");
    }

    // 4. Local-owner native dispatch: /auth/me, create tenant, list tenants.
    let me = call(
        engine,
        json!({
            "op": "api.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/auth/me",
            "use_local_owner": true
        }),
    );
    assert_eq!(me["result"]["status"], 200, "{me}");
    let me_json = decode_body_json(&me);
    assert_eq!(me_json["data"]["auth_method"], "loopback_token", "{me_json}");
    assert_eq!(me_json["data"]["user_id"], "local-owner", "{me_json}");

    let created = call(
        engine,
        json!({
            "op": "api.request",
            "data_dir": data_dir,
            "method": "POST",
            "path": "/api/tenants",
            "use_local_owner": true,
            "body": json!({
                "slug": "acme-shop",
                "legal_name": "Acme Precision Shop LLC",
                "company_code": "US01",
                "business_profile": "cnc_job_shop",
                "currency": "USD",
                "fiscal_year_start_month": 1,
                "country_iso2": "US"
            }).to_string()
        }),
    );
    assert_eq!(created["result"]["status"], 201, "{created}");

    let listed = call(
        engine,
        json!({
            "op": "api.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/tenants",
            "use_local_owner": true
        }),
    );
    assert_eq!(listed["result"]["status"], 200, "{listed}");
    let listed_json = decode_body_json(&listed);
    let tenants = listed_json["data"]["tenants"].as_array().unwrap();
    assert_eq!(tenants.len(), 1, "{listed_json}");
    assert_eq!(tenants[0]["slug"], "acme-shop");

    // 5. Binary PDF download over base64: the check printer's VOID alignment specimen.
    let pdf_resp = call(
        engine,
        json!({
            "op": "api.request",
            "data_dir": data_dir,
            "method": "POST",
            "path": "/api/tenants/acme-shop/docs/checks/alignment-test",
            "use_local_owner": true,
            "body": json!({ "offset_x_mm": 1.0 }).to_string()
        }),
    );
    assert_eq!(pdf_resp["result"]["status"], 200, "{pdf_resp}");
    assert_eq!(pdf_resp["result"]["contentType"], "application/pdf");
    assert!(pdf_resp["result"]["sha256"].as_str().is_some_and(|s| s.len() == 64));
    let pdf_bytes = decode_body_bytes(&pdf_resp);
    assert!(pdf_bytes.starts_with(b"%PDF-"), "expected PDF header bytes");

    // 6. Binary ZIP download over base64: CPA Accountant export package.
    let zip_resp = call(
        engine,
        json!({
            "op": "api.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/tenants/acme-shop/exports/accountant/download?from=2026-01-01&to=2026-06-30",
            "use_local_owner": true
        }),
    );
    assert_eq!(zip_resp["result"]["status"], 200, "{zip_resp}");
    assert_eq!(zip_resp["result"]["contentType"], "application/zip");
    let zip_bytes = decode_body_bytes(&zip_resp);
    assert!(zip_bytes.starts_with(b"PK\x03\x04"), "expected ZIP archive magic header");

    // 7. api.info exposes no raw loopback secrets; api.close evicts cached handles.
    let info = call(engine, json!({ "op": "api.info", "data_dir": data_dir }));
    assert_eq!(info["ok"], true, "{info}");
    assert_eq!(info["result"]["auth_mode"], "local_single_owner");
    assert_eq!(info["result"]["tenant_count"], 1);
    assert!(!info.to_string().contains("loopback_token"));

    let closed = call(engine, json!({ "op": "api.close", "data_dir": data_dir }));
    assert_eq!(closed["ok"], true, "{closed}");
    assert_eq!(closed["result"]["closed"], 1);

    unsafe { bc_engine_free(engine) };
}

#[test]
fn api_bridge_opens_a_project_workspace_but_not_a_books_company() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("pump-mount");
    let company = tmp.path().join("acme-books");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&company).unwrap();
    std::fs::write(company.join("books-company.json"), "{}").unwrap();

    let opts = CString::new(json!({ "cache_dir": tmp.path().join("cache") }).to_string()).unwrap();
    let engine = unsafe { bc_engine_new(opts.as_ptr()) };
    assert!(!engine.is_null());

    let opened = call(engine, json!({ "op": "api.info", "workspace": project }));
    assert_eq!(opened["ok"], true, "{opened}");

    let refused = call(engine, json!({ "op": "api.info", "workspace": company }));
    assert_eq!(refused["error"]["code"], "forbidden", "{refused}");
    let message = refused["error"]["message"].as_str();
    assert_eq!(message, Some("Open this company in Books."), "{refused}");
    assert!(!company.join(".bomcad").exists());

    unsafe { bc_engine_free(engine) };
}
