//! Integration tests for the unified in-process `/api/v2/*` FFI bridge (`v2.*`).
//!
//! Verifies that `Bomcad.app` talks directly to `bomcad_server::v2::v2_nested_router` via
//! `bc_call` with fail-closed auth, tenant CRUD, Books/Finance/PDF/ZIP binary base64 transport,
//! and strict path/header safety — with zero open TCP ports.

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
fn v2_bridge_enforces_fail_closed_auth_and_dispatches_json_pdf_and_zip() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let data_dir = tmp.path().join("platform-v2");

    let opts = CString::new(json!({ "cache_dir": cache }).to_string()).unwrap();
    let engine = unsafe { bc_engine_new(opts.as_ptr()) };
    assert!(!engine.is_null());

    // 1. Public health endpoint works without authentication.
    let health = call(
        engine,
        json!({
            "op": "v2.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/v2/health"
        }),
    );
    assert_eq!(health["ok"], true, "{health}");
    assert_eq!(health["result"]["status"], 200, "{health}");
    let health_json = decode_body_json(&health);
    assert_eq!(health_json["ok"], true, "{health_json}");
    assert_eq!(health_json["data"]["status"], "ok", "{health_json}");

    // 2. Fail-closed auth: omitting use_local_owner and credentials returns 401 even if legacy
    //    X-Bomcad-* spoofing headers are supplied.
    let unauth = call(
        engine,
        json!({
            "op": "v2.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/v2/tenants",
            "headers": {
                "X-Bomcad-Role": "admin",
                "X-Bomcad-Actor": "spoofed-root"
            }
        }),
    );
    assert_eq!(unauth["ok"], true, "{unauth}");
    assert_eq!(unauth["result"]["status"], 401, "{unauth}");

    // 3. Path validation rejects non-/api/v2 paths, URLs, and path traversal.
    for bad_path in [
        "/api/overview",
        "http://127.0.0.1:3480/api/v2/health",
        "/api/v2/tenants/../auth/me",
    ] {
        let bad = call(
            engine,
            json!({
                "op": "v2.request",
                "data_dir": data_dir,
                "method": "GET",
                "path": bad_path
            }),
        );
        assert_eq!(bad["ok"], false, "expected rejection for {bad_path}: {bad}");
        assert_eq!(bad["error"]["code"], "forbidden", "{bad}");
    }

    // 4. Local-owner native dispatch: /auth/me, create tenant, list tenants, master CRUD.
    let me = call(
        engine,
        json!({
            "op": "v2.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/v2/auth/me",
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
            "op": "v2.request",
            "data_dir": data_dir,
            "method": "POST",
            "path": "/api/v2/tenants",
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
            "op": "v2.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/v2/tenants",
            "use_local_owner": true
        }),
    );
    assert_eq!(listed["result"]["status"], 200, "{listed}");
    let listed_json = decode_body_json(&listed);
    let tenants = listed_json["data"]["tenants"].as_array().unwrap();
    assert_eq!(tenants.len(), 1, "{listed_json}");
    assert_eq!(tenants[0]["slug"], "acme-shop");

    // 5. Binary PDF download over base64: white-label quote PDF.
    let pdf_resp = call(
        engine,
        json!({
            "op": "v2.request",
            "data_dir": data_dir,
            "method": "POST",
            "path": "/api/v2/tenants/acme-shop/docs/quote",
            "use_local_owner": true,
            "body": json!({
                "quote_number": "QT-2026-001",
                "quote_date": "2026-06-15",
                "valid_until": "2026-07-15",
                "currency": "USD",
                "customer": {
                    "name": "Northstar Hydraulics",
                    "street": "410 Industrial Pkwy",
                    "city": "Minneapolis",
                    "state": "MN",
                    "postal_code": "55401",
                    "country_iso2": "US"
                },
                "pricing": {
                    "mode": "line_items",
                    "lines": [
                        {
                            "line_no": 1,
                            "item_code": "PM-0003",
                            "description": "CNC Machined Pump Bracket",
                            "quantity": "10",
                            "unit": "EA",
                            "unit_price": "42.50",
                            "taxable": false
                        }
                    ]
                }
            }).to_string()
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
            "op": "v2.request",
            "data_dir": data_dir,
            "method": "GET",
            "path": "/api/v2/tenants/acme-shop/exports/accountant/download?from=2026-01-01&to=2026-06-30",
            "use_local_owner": true
        }),
    );
    assert_eq!(zip_resp["result"]["status"], 200, "{zip_resp}");
    assert_eq!(zip_resp["result"]["contentType"], "application/zip");
    let zip_bytes = decode_body_bytes(&zip_resp);
    assert!(zip_bytes.starts_with(b"PK\x03\x04"), "expected ZIP archive magic header");

    // 7. v2.info never exposes raw loopback secrets; v2.close evicts cached handles.
    let info = call(engine, json!({ "op": "v2.info", "data_dir": data_dir }));
    assert_eq!(info["ok"], true, "{info}");
    assert_eq!(info["result"]["auth_mode"], "local_single_owner");
    assert_eq!(info["result"]["tenant_count"], 1);
    assert!(!info.to_string().contains("loopback_token"));

    let closed = call(engine, json!({ "op": "v2.close", "data_dir": data_dir }));
    assert_eq!(closed["ok"], true, "{closed}");
    assert_eq!(closed["result"]["closed"], 1);

    unsafe { bc_engine_free(engine) };
}
